//! 游戏进程的访问（`docs/game-spec.md` 第 3.1 节）：按可执行文件名查找进程、以只读权限打开、
//! 核对进程与模块路径、经 PEB 列出已加载模块，以及带范围与长度检查的内存读取。
//!
//! M7 的锁定写入另开 [`ProcessWriter`]（`docs/write-spec.md` 1.1），用完立即丢弃；常驻的
//! [`GameProcess`] 始终只读。

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::error::GameError;
use crate::install::{GAME_ASSEMBLY, GAME_EXE};
use crate::sys;

/// 单次读取的长度上限（64 MiB）。
pub const MAX_READ: u64 = 64 * 1024 * 1024;
/// 用户态地址下界（Windows 不映射最低的 64 KiB）。
pub const USER_SPACE_START: u64 = 0x1_0000;
/// 用户态地址上界（不含），x64 Windows 用户态最高地址为 `0x7FFF_FFFE_FFFF`。
pub const USER_SPACE_END: u64 = 0x7FFF_FFFF_0000;

const ERROR_ACCESS_DENIED: u32 = 5;
const MAX_MODULES: usize = 4096;
const MAX_MODULE_PATH_BYTES: u16 = 2 * 1024;

// 以下为 winternl.h 中公开的 x64 结构布局：PEB.Ldr、PEB_LDR_DATA.InMemoryOrderModuleList、
// LDR_DATA_TABLE_ENTRY 的 InMemoryOrderLinks/DllBase/FullDllName。
const PEB_LDR: u64 = 0x18;
const LDR_IN_MEMORY_ORDER_LIST: u64 = 0x20;
const ENTRY_IN_MEMORY_ORDER_LINKS: u64 = 0x10;
const ENTRY_DLL_BASE: u64 = 0x30;
const ENTRY_FULL_DLL_NAME: u64 = 0x48;

/// 按地址读取另一个进程（或测试替身）的内存。
///
/// 实现者只负责把 `buf.len()` 字节完整读入 `buf`，读不全必须返回错误。地址范围与长度上限由
/// [`read_bytes`] 等辅助函数统一检查。
pub trait MemoryReader {
    /// 读取 `address` 起的 `buf.len()` 字节。
    fn read_raw(&self, address: u64, buf: &mut [u8]) -> Result<(), GameError>;
}

impl<T: MemoryReader + ?Sized> MemoryReader for &T {
    fn read_raw(&self, address: u64, buf: &mut [u8]) -> Result<(), GameError> {
        (**self).read_raw(address, buf)
    }
}

/// 按地址写入另一个进程（或测试替身）的内存。只用于单字节锁定写入。
pub trait MemoryWriter {
    /// 把 `bytes` 完整写入 `address`；写不全必须返回错误。
    fn write_raw(&self, address: u64, bytes: &[u8]) -> Result<(), GameError>;
}

impl<T: MemoryWriter + ?Sized> MemoryWriter for &T {
    fn write_raw(&self, address: u64, bytes: &[u8]) -> Result<(), GameError> {
        (**self).write_raw(address, bytes)
    }
}

/// 检查读取范围：位于用户态，长度不超过 [`MAX_READ`]。
pub fn check_range(address: u64, len: u64) -> Result<(), GameError> {
    if len > MAX_READ {
        return Err(GameError::ReadTooLarge { len, max: MAX_READ });
    }
    let end = address.checked_add(len);
    if address < USER_SPACE_START || end.is_none_or(|end| end > USER_SPACE_END) {
        return Err(GameError::InvalidAddress { address, len });
    }
    Ok(())
}

/// 读取 `len` 字节。
pub fn read_bytes(
    reader: &(impl MemoryReader + ?Sized),
    address: u64,
    len: u64,
) -> Result<Vec<u8>, GameError> {
    check_range(address, len)?;
    let mut buf = vec![0u8; len as usize];
    reader.read_raw(address, &mut buf)?;
    Ok(buf)
}

fn read_array<const N: usize>(
    reader: &(impl MemoryReader + ?Sized),
    address: u64,
) -> Result<[u8; N], GameError> {
    check_range(address, N as u64)?;
    let mut buf = [0u8; N];
    reader.read_raw(address, &mut buf)?;
    Ok(buf)
}

/// 读取小端 `u64`。
pub fn read_u64(reader: &(impl MemoryReader + ?Sized), address: u64) -> Result<u64, GameError> {
    read_array(reader, address).map(u64::from_le_bytes)
}

/// 读取小端 `u32`。
pub fn read_u32(reader: &(impl MemoryReader + ?Sized), address: u64) -> Result<u32, GameError> {
    read_array(reader, address).map(u32::from_le_bytes)
}

/// 读取小端 `u16`。
pub fn read_u16(reader: &(impl MemoryReader + ?Sized), address: u64) -> Result<u16, GameError> {
    read_array(reader, address).map(u16::from_le_bytes)
}

/// 读取以 NUL 结尾的字节串（不含 NUL），最长 `max` 字节。按小块读取，避免跨入不可读页。
pub fn read_c_string(
    reader: &(impl MemoryReader + ?Sized),
    address: u64,
    max: usize,
) -> Result<Vec<u8>, GameError> {
    const CHUNK: u64 = 64;
    let mut out = Vec::new();
    let mut at = address;
    while out.len() < max {
        // 块不跨越 4 KiB 页边界，使字符串末尾之后的不可读页不影响读取。
        let to_page_end = 0x1000 - (at & 0xFFF);
        let chunk = read_bytes(reader, at, CHUNK.min(to_page_end))?;
        if let Some(end) = chunk.iter().position(|&b| b == 0) {
            if out.len() + end > max {
                break;
            }
            out.extend_from_slice(&chunk[..end]);
            return Ok(out);
        }
        out.extend_from_slice(&chunk);
        at += chunk.len() as u64;
    }
    Err(GameError::InvalidObject {
        reason: format!("地址 0x{address:X} 处的字符串超过 {max} 字节仍未结束"),
    })
}

/// 已加载模块。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleInfo {
    /// 模块完整路径。
    pub path: PathBuf,
    /// 基址。
    pub base: u64,
}

impl ModuleInfo {
    /// 文件名部分。
    pub fn file_name(&self) -> Option<&OsStr> {
        self.path.file_name()
    }
}

/// 从 PEB 出发遍历加载器的模块链表（按内存顺序）。
pub fn list_modules(
    reader: &(impl MemoryReader + ?Sized),
    peb: u64,
) -> Result<Vec<ModuleInfo>, GameError> {
    let ldr = read_u64(reader, peb + PEB_LDR)?;
    let head = ldr + LDR_IN_MEMORY_ORDER_LIST;
    let mut link = read_u64(reader, head)?;
    let mut modules = Vec::new();
    while link != head {
        if modules.len() >= MAX_MODULES {
            return Err(GameError::InvalidObject {
                reason: format!("模块链表超过 {MAX_MODULES} 项，可能已损坏"),
            });
        }
        let entry = link
            .checked_sub(ENTRY_IN_MEMORY_ORDER_LINKS)
            .ok_or_else(|| GameError::InvalidObject {
                reason: format!("模块链表指针 0x{link:X} 无效"),
            })?;
        let base = read_u64(reader, entry + ENTRY_DLL_BASE)?;
        let name_len = read_u16(reader, entry + ENTRY_FULL_DLL_NAME)?;
        let name_ptr = read_u64(reader, entry + ENTRY_FULL_DLL_NAME + 8)?;
        if name_len > 0 && name_len <= MAX_MODULE_PATH_BYTES && name_len % 2 == 0 {
            let raw = read_bytes(reader, name_ptr, u64::from(name_len))?;
            let wide: Vec<u16> = raw
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            modules.push(ModuleInfo {
                path: PathBuf::from(String::from_utf16_lossy(&wide)),
                base,
            });
        }
        link = read_u64(reader, link)?;
    }
    Ok(modules)
}

/// 找出名为 `Deskrawl.exe`（不区分大小写）的进程 PID。
///
/// `pid` 为 `Some` 时核对该进程确实是游戏；为 `None` 时要求恰好一个游戏进程。
pub fn find_game_process(pid: Option<u32>) -> Result<u32, GameError> {
    let processes = sys::list_processes().map_err(|code| GameError::ProcessList { code })?;
    let mut games: Vec<u32> = processes
        .iter()
        .filter(|p| p.exe_name.to_string_lossy().eq_ignore_ascii_case(GAME_EXE))
        .map(|p| p.pid)
        .collect();
    games.sort_unstable();
    match pid {
        Some(pid) if games.contains(&pid) => Ok(pid),
        Some(pid) => Err(GameError::ProcessNotGame { pid }),
        None => match games.as_slice() {
            [] => Err(GameError::ProcessNotFound),
            [one] => Ok(*one),
            _ => Err(GameError::ProcessAmbiguous { pids: games }),
        },
    }
}

/// 以只读权限打开的游戏进程。
#[derive(Debug)]
pub struct GameProcess {
    pid: u32,
    handle: sys::ProcessHandle,
    image_path: PathBuf,
}

impl GameProcess {
    /// 只申请 `PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION` 打开进程。
    pub fn open(pid: u32) -> Result<Self, GameError> {
        let handle = sys::open_process_for_read(pid).map_err(|code| {
            if code == ERROR_ACCESS_DENIED {
                GameError::ProcessAccessDenied { pid }
            } else {
                GameError::ProcessQuery {
                    pid,
                    operation: "打开进程",
                    code: i64::from(code),
                }
            }
        })?;
        let image_path =
            PathBuf::from(
                handle
                    .image_path()
                    .map_err(|code| GameError::ProcessQuery {
                        pid,
                        operation: "查询进程映像路径",
                        code: i64::from(code),
                    })?,
            );
        Ok(Self {
            pid,
            handle,
            image_path,
        })
    }

    /// 打开进程时申请的访问权限位。
    pub fn access_rights() -> u32 {
        sys::PROCESS_READ_ACCESS
    }

    /// PID。
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// 枚举目标进程已提交且可读的区域 `(起始地址, 字节长度)`（纯 `VirtualQueryEx` 属性查询）。
    pub fn readable_regions(&self) -> Vec<(u64, u64)> {
        self.handle.readable_regions()
    }

    /// 进程映像路径。
    pub fn image_path(&self) -> &Path {
        &self.image_path
    }

    /// 进程是否仍在运行。
    pub fn is_running(&self) -> bool {
        self.handle.is_running()
    }

    /// 已加载模块列表。
    pub fn modules(&self) -> Result<Vec<ModuleInfo>, GameError> {
        let peb = self
            .handle
            .peb_address()
            .map_err(|status| GameError::ProcessQuery {
                pid: self.pid,
                operation: "查询进程基本信息",
                code: i64::from(status),
            })?;
        list_modules(self, peb)
    }

    /// 核对进程映像位于 `game_dir`，并返回位于 `game_dir` 的 `GameAssembly.dll` 模块。
    pub fn verify_paths(&self, game_dir: &Path) -> Result<ModuleInfo, GameError> {
        ensure_in_dir("Deskrawl.exe", &self.image_path, game_dir)?;
        let module = self
            .modules()?
            .into_iter()
            .find(|m| {
                m.file_name()
                    .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(GAME_ASSEMBLY))
            })
            .ok_or_else(|| GameError::ModuleNotFound {
                name: GAME_ASSEMBLY.to_owned(),
            })?;
        ensure_in_dir(GAME_ASSEMBLY, &module.path, game_dir)?;
        Ok(module)
    }
}

impl MemoryReader for GameProcess {
    fn read_raw(&self, address: u64, buf: &mut [u8]) -> Result<(), GameError> {
        self.handle
            .read(address, buf)
            .map_err(|failure| GameError::MemoryRead {
                address,
                len: buf.len() as u64,
                read: failure.read as u64,
                code: failure.code,
            })
    }
}

/// 以写入权限另开的进程句柄（`PROCESS_VM_READ | PROCESS_VM_WRITE | PROCESS_VM_OPERATION |
/// PROCESS_QUERY_LIMITED_INFORMATION`）；丢弃即关闭。只在单次写入期间持有。
#[derive(Debug)]
pub struct ProcessWriter {
    pid: u32,
    handle: sys::ProcessHandle,
}

impl ProcessWriter {
    /// 打开写句柄。调用方必须已持有该 PID 的只读句柄，保证 PID 未被复用。
    pub(crate) fn open(pid: u32) -> Result<Self, GameError> {
        let handle =
            sys::open_process_for_write(pid).map_err(|code| GameError::WriteOpen { pid, code })?;
        Ok(Self { pid, handle })
    }

    /// 写句柄申请的访问权限位。
    pub fn access_rights() -> u32 {
        sys::PROCESS_WRITE_ACCESS
    }

    /// PID。
    pub fn pid(&self) -> u32 {
        self.pid
    }
}

impl MemoryReader for ProcessWriter {
    fn read_raw(&self, address: u64, buf: &mut [u8]) -> Result<(), GameError> {
        self.handle
            .read(address, buf)
            .map_err(|failure| GameError::MemoryRead {
                address,
                len: buf.len() as u64,
                read: failure.read as u64,
                code: failure.code,
            })
    }
}

impl MemoryWriter for ProcessWriter {
    fn write_raw(&self, address: u64, bytes: &[u8]) -> Result<(), GameError> {
        check_range(address, bytes.len() as u64)?;
        self.handle
            .write(address, bytes)
            .map_err(|failure| GameError::MemoryWrite { code: failure.code })
    }
}

/// 规范化路径以便比较：优先使用文件系统的规范路径，统一分隔符与大小写。
fn normalize(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy().replace('/', "\\");
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    text.trim_end_matches('\\').to_lowercase()
}

/// 核对 `file` 直接位于目录 `dir` 中。
pub fn ensure_in_dir(what: &'static str, file: &Path, dir: &Path) -> Result<(), GameError> {
    let parent = file.parent().map(normalize);
    if parent.as_deref() == Some(normalize(dir).as_str()) {
        Ok(())
    } else {
        Err(GameError::PathMismatch {
            what,
            expected: dir.to_path_buf(),
            actual: file.to_path_buf(),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    type Hook = Box<dyn Fn(&FakeMemory)>;

    /// 模拟内存：若干不重叠的区域；读取必须完全落在某个区域内。
    #[derive(Default)]
    pub(crate) struct FakeMemory {
        pub(crate) regions: RefCell<BTreeMap<u64, Vec<u8>>>,
        pub(crate) reads: RefCell<usize>,
        /// 第 n 次读取（从 1 计）之后执行的修改。
        pub(crate) hooks: RefCell<Vec<(usize, Hook)>>,
        /// 经 [`MemoryWriter`] 的写入次数。
        pub(crate) writes: RefCell<usize>,
        /// 这些地址上的写入被静默忽略（模拟游戏立即改回）。
        pub(crate) frozen: RefCell<Vec<u64>>,
        /// 成功写入这么多次之后，后续写入一律失败。
        pub(crate) fail_writes_after: RefCell<Option<usize>>,
    }

    impl MemoryWriter for FakeMemory {
        fn write_raw(&self, address: u64, bytes: &[u8]) -> Result<(), GameError> {
            check_range(address, bytes.len() as u64)?;
            let done = *self.writes.borrow();
            if self.fail_writes_after.borrow().is_some_and(|n| done >= n) {
                return Err(GameError::MemoryWrite { code: 998 });
            }
            *self.writes.borrow_mut() += 1;
            if !self.frozen.borrow().contains(&address) {
                self.write(address, bytes);
            }
            Ok(())
        }
    }

    impl FakeMemory {
        pub(crate) fn map(&self, address: u64, bytes: Vec<u8>) {
            self.regions.borrow_mut().insert(address, bytes);
        }

        pub(crate) fn write(&self, address: u64, bytes: &[u8]) {
            let mut regions = self.regions.borrow_mut();
            let (start, region) = regions
                .range_mut(..=address)
                .next_back()
                .expect("写入地址未映射");
            let at = (address - *start) as usize;
            region[at..at + bytes.len()].copy_from_slice(bytes);
        }

        pub(crate) fn after_read(&self, n: usize, hook: impl Fn(&FakeMemory) + 'static) {
            self.hooks.borrow_mut().push((n, Box::new(hook)));
        }
    }

    impl MemoryReader for FakeMemory {
        fn read_raw(&self, address: u64, buf: &mut [u8]) -> Result<(), GameError> {
            let result = {
                let regions = self.regions.borrow();
                let found = regions
                    .range(..=address)
                    .next_back()
                    .and_then(|(start, r)| {
                        let at = (address - start) as usize;
                        r.get(at..at + buf.len())
                    });
                match found {
                    Some(bytes) => {
                        buf.copy_from_slice(bytes);
                        Ok(())
                    }
                    None => Err(GameError::MemoryRead {
                        address,
                        len: buf.len() as u64,
                        read: 0,
                        code: 299,
                    }),
                }
            };
            let n = {
                let mut reads = self.reads.borrow_mut();
                *reads += 1;
                *reads
            };
            let hooks: Vec<usize> = self
                .hooks
                .borrow()
                .iter()
                .enumerate()
                .filter(|(_, (at, _))| *at == n)
                .map(|(i, _)| i)
                .collect();
            for i in hooks {
                let hooks = self.hooks.borrow();
                (hooks[i].1)(self);
            }
            result
        }
    }

    #[test]
    fn range_checks() {
        assert!(check_range(USER_SPACE_START, 8).is_ok());
        assert!(matches!(
            check_range(0x100, 8),
            Err(GameError::InvalidAddress { .. })
        ));
        assert!(matches!(
            check_range(USER_SPACE_END - 4, 8),
            Err(GameError::InvalidAddress { .. })
        ));
        assert!(matches!(
            check_range(u64::MAX - 2, 8),
            Err(GameError::InvalidAddress { .. })
        ));
        assert!(matches!(
            check_range(USER_SPACE_START, MAX_READ + 1),
            Err(GameError::ReadTooLarge { .. })
        ));
        assert!(check_range(USER_SPACE_START, MAX_READ).is_ok());
    }

    #[test]
    fn typed_reads_and_strings() {
        let mem = FakeMemory::default();
        let mut bytes = vec![0u8; 0x2000];
        bytes[0..8].copy_from_slice(&0x1122_3344_5566_7788u64.to_le_bytes());
        bytes[0xFF0..0xFF5].copy_from_slice(b"hello");
        mem.map(0x10_0000, bytes);
        assert_eq!(read_u64(&mem, 0x10_0000).unwrap(), 0x1122_3344_5566_7788);
        assert_eq!(read_u32(&mem, 0x10_0004).unwrap(), 0x1122_3344);
        assert_eq!(read_u16(&mem, 0x10_0006).unwrap(), 0x1122);
        assert_eq!(read_c_string(&mem, 0x10_0FF0, 64).unwrap(), b"hello");
        assert!(read_c_string(&mem, 0x10_0FF0, 3).is_err());
        assert!(read_u64(&mem, 0x10_1FFC).is_err());
        assert!(matches!(
            read_bytes(&mem, 0x10, 4),
            Err(GameError::InvalidAddress { .. })
        ));
    }

    fn put(bytes: &mut [u8], at: usize, value: u64) {
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }

    #[test]
    fn walks_loader_module_list() {
        let mem = FakeMemory::default();
        let peb = 0x20_0000u64;
        let ldr = 0x21_0000u64;
        let e1 = 0x22_0000u64;
        let e2 = 0x23_0000u64;
        let names = 0x24_0000u64;
        let mut p = vec![0u8; 0x100];
        put(&mut p, PEB_LDR as usize, ldr);
        mem.map(peb, p);
        let head = ldr + LDR_IN_MEMORY_ORDER_LIST;
        let mut l = vec![0u8; 0x100];
        put(
            &mut l,
            LDR_IN_MEMORY_ORDER_LIST as usize,
            e1 + ENTRY_IN_MEMORY_ORDER_LINKS,
        );
        mem.map(ldr, l);
        let mut name_bytes = Vec::new();
        let paths = [r"C:\Game\Deskrawl.exe", r"C:\Game\GameAssembly.dll"];
        let mut offsets = Vec::new();
        for path in paths {
            offsets.push(name_bytes.len());
            for unit in path.encode_utf16() {
                name_bytes.extend_from_slice(&unit.to_le_bytes());
            }
        }
        mem.map(names, name_bytes);
        for (i, (entry, next)) in [(e1, e2 + ENTRY_IN_MEMORY_ORDER_LINKS), (e2, head)]
            .into_iter()
            .enumerate()
        {
            let mut e = vec![0u8; 0x100];
            put(&mut e, ENTRY_IN_MEMORY_ORDER_LINKS as usize, next);
            put(
                &mut e,
                ENTRY_DLL_BASE as usize,
                0x1_4000_0000 + i as u64 * 0x1000_0000,
            );
            let len = (paths[i].encode_utf16().count() * 2) as u16;
            e[ENTRY_FULL_DLL_NAME as usize..ENTRY_FULL_DLL_NAME as usize + 2]
                .copy_from_slice(&len.to_le_bytes());
            put(
                &mut e,
                ENTRY_FULL_DLL_NAME as usize + 8,
                names + offsets[i] as u64,
            );
            mem.map(entry, e);
        }
        let modules = list_modules(&mem, peb).unwrap();
        assert_eq!(modules.len(), 2);
        assert_eq!(modules[1].path, PathBuf::from(paths[1]));
        assert_eq!(modules[1].base, 0x1_5000_0000);
        assert_eq!(modules[1].file_name().unwrap(), "GameAssembly.dll");
    }

    #[test]
    fn path_containment_is_case_insensitive() {
        let dir = Path::new(r"Z:\Nope\Game");
        assert!(ensure_in_dir("x", Path::new(r"z:\nope\game\Deskrawl.exe"), dir).is_ok());
        assert!(ensure_in_dir("x", Path::new(r"Z:\Nope\Game\"), Path::new(r"Z:\Nope")).is_ok());
        assert!(matches!(
            ensure_in_dir("x", Path::new(r"Z:\Other\Deskrawl.exe"), dir),
            Err(GameError::PathMismatch { .. })
        ));
    }

    #[test]
    fn own_process_is_not_the_game() {
        assert!(matches!(
            find_game_process(Some(std::process::id())),
            Err(GameError::ProcessNotGame { .. })
        ));
        let me = GameProcess::open(std::process::id()).unwrap();
        assert!(me.is_running());
        assert!(!me.modules().unwrap().is_empty());
        assert_eq!(
            GameProcess::access_rights(),
            0x0010 | 0x1000,
            "只允许 PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION"
        );
        assert_eq!(
            ProcessWriter::access_rights(),
            0x0010 | 0x0020 | 0x0008 | 0x1000,
            "写句柄只多 PROCESS_VM_WRITE | PROCESS_VM_OPERATION，不含创建线程等权限"
        );
    }
}
