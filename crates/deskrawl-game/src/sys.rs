//! 本 crate 中唯一调用 Win32 API 的模块。
//!
//! 常驻连接只读：打开进程时只申请 `PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION`。
//! M7 的锁定写入（`docs/write-spec.md` 1.1）另开带 [`PROCESS_WRITE_ACCESS`] 的句柄，只用于
//! `WriteProcessMemory` 写单个字节，用完立即关闭。不调用任何分配、远程线程、调试或挂起相关的 API。
#![allow(unsafe_code)]

#[cfg(not(all(windows, target_arch = "x86_64")))]
compile_error!("deskrawl-game 仅支持 Windows x86_64");

use std::ffi::OsString;
use std::iter;
use std::mem;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::ptr;

use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_FILES, ERROR_SUCCESS,
    GetLastError, HANDLE, INVALID_HANDLE_VALUE, STILL_ACTIVE,
};
use windows_sys::Win32::System::Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
    PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    PAGE_WRITECOPY, VirtualQueryEx,
};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE, QueryFullProcessImageNameW,
};

/// 打开游戏进程时申请的全部权限。
pub(crate) const PROCESS_READ_ACCESS: u32 = PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION;
/// 写入时另开句柄申请的全部权限（`WriteProcessMemory` 需要 `VM_WRITE | VM_OPERATION`）。
pub(crate) const PROCESS_WRITE_ACCESS: u32 =
    PROCESS_VM_READ | PROCESS_VM_WRITE | PROCESS_VM_OPERATION | PROCESS_QUERY_LIMITED_INFORMATION;

const MAX_IMAGE_PATH: usize = 32 * 1024;

/// 进程列表中的一项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProcessEntry {
    pub(crate) pid: u32,
    pub(crate) exe_name: OsString,
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: 句柄由本模块的 Win32 调用返回且有效，只在这里关闭一次。
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// 列出当前全部进程（PID 与可执行文件名）。失败时返回 Win32 错误码。
pub(crate) fn list_processes() -> Result<Vec<ProcessEntry>, u32> {
    // SAFETY: 无指针参数；返回的句柄在下面检查有效性后交给 OwnedHandle 关闭。
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        // SAFETY: 无参数，读取本线程的最后错误码。
        return Err(unsafe { GetLastError() });
    }
    let snapshot = OwnedHandle(snapshot);
    // SAFETY: PROCESSENTRY32W 是只含整数与数组的 C 结构体，全零是合法值。
    let mut entry: PROCESSENTRY32W = unsafe { mem::zeroed() };
    entry.dwSize = mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut out = Vec::new();
    // SAFETY: 句柄有效；entry 指向本函数持有、dwSize 已正确设置的结构体。
    let mut ok = unsafe { Process32FirstW(snapshot.0, &mut entry) };
    while ok != 0 {
        let name = &entry.szExeFile;
        let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        out.push(ProcessEntry {
            pid: entry.th32ProcessID,
            exe_name: OsString::from_wide(&name[..end]),
        });
        // SAFETY: 同上。
        ok = unsafe { Process32NextW(snapshot.0, &mut entry) };
    }
    // SAFETY: 无参数，读取本线程的最后错误码。
    let last = unsafe { GetLastError() };
    if last != ERROR_NO_MORE_FILES && out.is_empty() {
        return Err(last);
    }
    Ok(out)
}

/// 进程句柄；权限由打开它的函数决定。
pub(crate) struct ProcessHandle {
    handle: OwnedHandle,
}

// SAFETY: 进程句柄是内核对象引用，可在线程间转移；本类型调用的 Win32 API 都是线程安全的。
unsafe impl Send for ProcessHandle {}
// SAFETY: 同上，所有方法都不修改句柄本身。
unsafe impl Sync for ProcessHandle {}

impl std::fmt::Debug for ProcessHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProcessHandle").finish_non_exhaustive()
    }
}

/// 以 [`PROCESS_READ_ACCESS`] 打开进程。失败时返回 Win32 错误码。
pub(crate) fn open_process_for_read(pid: u32) -> Result<ProcessHandle, u32> {
    open_process(pid, PROCESS_READ_ACCESS)
}

/// 以 [`PROCESS_WRITE_ACCESS`] 打开进程。失败时返回 Win32 错误码。调用方用完应立即丢弃。
pub(crate) fn open_process_for_write(pid: u32) -> Result<ProcessHandle, u32> {
    open_process(pid, PROCESS_WRITE_ACCESS)
}

fn open_process(pid: u32, access: u32) -> Result<ProcessHandle, u32> {
    // SAFETY: 无指针参数；返回空句柄表示失败。
    let handle = unsafe { OpenProcess(access, 0, pid) };
    if handle.is_null() {
        // SAFETY: 无参数，读取本线程的最后错误码。
        return Err(unsafe { GetLastError() });
    }
    Ok(ProcessHandle {
        handle: OwnedHandle(handle),
    })
}

/// 读取失败：Win32 错误码与已读取的字节数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReadFailure {
    pub(crate) code: u32,
    pub(crate) read: usize,
}

/// `PROCESS_BASIC_INFORMATION` 的 x64 布局（只用到 PEB 地址）。
#[repr(C)]
struct BasicInformation {
    exit_status: i32,
    peb_base_address: usize,
    affinity_mask: usize,
    base_priority: i32,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
}

impl ProcessHandle {
    /// 枚举已提交、私有（`MEM_PRIVATE`）且可读的地址区域 `(起始地址, 字节长度)`；纯查询（`VirtualQueryEx`），不读取或修改内存内容。
    pub(crate) fn readable_regions(&self) -> Vec<(u64, u64)> {
        let mut out = Vec::new();
        let mut addr: usize = 0x10000;
        while addr < 0x0000_8000_0000_0000usize {
            // SAFETY: MEMORY_BASIC_INFORMATION 为全整数/指针的 C 布局结构体，全零是合法初始位模式。
            let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { mem::zeroed() };
            // SAFETY: mbi 为有效可写的局部结构体；仅查询地址属性，不解引用目标进程内存。
            let n = unsafe {
                VirtualQueryEx(
                    self.handle.0,
                    addr as *const core::ffi::c_void,
                    &mut mbi,
                    mem::size_of::<MEMORY_BASIC_INFORMATION>(),
                )
            };
            if n == 0 {
                break;
            }
            let protect = mbi.Protect;
            let readable = mbi.Type == MEM_PRIVATE
                && mbi.State == MEM_COMMIT
                && protect & PAGE_NOACCESS == 0
                && protect & PAGE_GUARD == 0
                && (protect
                    & (PAGE_READONLY
                        | PAGE_READWRITE
                        | PAGE_WRITECOPY
                        | PAGE_EXECUTE_READ
                        | PAGE_EXECUTE_READWRITE
                        | PAGE_EXECUTE_WRITECOPY))
                    != 0;
            if readable && mbi.RegionSize > 0 {
                out.push((mbi.BaseAddress as u64, mbi.RegionSize as u64));
            }
            let Some(next) = (mbi.BaseAddress as usize).checked_add(mbi.RegionSize) else {
                break;
            };
            if next <= addr {
                break;
            }
            addr = next;
        }
        out
    }

    /// 进程映像的完整 Win32 路径。
    pub(crate) fn image_path(&self) -> Result<OsString, u32> {
        let mut buffer = vec![0u16; 1024];
        loop {
            let mut size = buffer.len() as u32;
            // SAFETY: lpexename 指向长度为 size 个 UTF-16 单元的可写缓冲区，lpdwsize 指向局部变量；
            // 成功时系统写入 size 个字符（不含 NUL）。
            let ok = unsafe {
                QueryFullProcessImageNameW(
                    self.handle.0,
                    PROCESS_NAME_WIN32,
                    buffer.as_mut_ptr(),
                    &mut size,
                )
            };
            if ok != 0 {
                let len = (size as usize).min(buffer.len());
                return Ok(OsString::from_wide(&buffer[..len]));
            }
            // SAFETY: 无参数，读取本线程的最后错误码。
            let code = unsafe { GetLastError() };
            if buffer.len() >= MAX_IMAGE_PATH
                || code != windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER
            {
                return Err(code);
            }
            buffer.resize(buffer.len() * 4, 0);
        }
    }

    /// 读取 `address` 起的 `buf.len()` 字节，必须完整读取。
    pub(crate) fn read(&self, address: u64, buf: &mut [u8]) -> Result<(), ReadFailure> {
        let mut read: usize = 0;
        // SAFETY: lpbuffer 指向长度为 buf.len() 的可写切片，系统最多写入 nsize 字节；
        // lpnumberofbytesread 指向局部变量。目标地址只在游戏进程中被读取，不会在本进程解引用。
        let ok = unsafe {
            ReadProcessMemory(
                self.handle.0,
                address as usize as *const core::ffi::c_void,
                buf.as_mut_ptr().cast(),
                buf.len(),
                &mut read,
            )
        };
        if ok == 0 || read != buf.len() {
            let code = if ok == 0 {
                // SAFETY: 无参数，读取本线程的最后错误码。
                unsafe { GetLastError() }
            } else {
                0
            };
            return Err(ReadFailure { code, read });
        }
        Ok(())
    }

    /// 把 `bytes` 写入 `address`，必须完整写入。句柄须以 [`open_process_for_write`] 打开。
    pub(crate) fn write(&self, address: u64, bytes: &[u8]) -> Result<(), ReadFailure> {
        let mut written: usize = 0;
        // SAFETY: lpbuffer 指向长度为 bytes.len() 的只读切片，系统最多读取 nsize 字节；
        // lpnumberofbyteswritten 指向局部变量。目标地址只在游戏进程中被写入，不会在本进程解引用。
        let ok = unsafe {
            WriteProcessMemory(
                self.handle.0,
                address as usize as *const core::ffi::c_void,
                bytes.as_ptr().cast(),
                bytes.len(),
                &mut written,
            )
        };
        if ok == 0 || written != bytes.len() {
            let code = if ok == 0 {
                // SAFETY: 无参数，读取本线程的最后错误码。
                unsafe { GetLastError() }
            } else {
                0
            };
            return Err(ReadFailure {
                code,
                read: written,
            });
        }
        Ok(())
    }

    /// 进程环境块（PEB）的地址。失败时返回 NTSTATUS。
    pub(crate) fn peb_address(&self) -> Result<u64, i32> {
        // SAFETY: BasicInformation 只含整数，全零是合法值。
        let mut info: BasicInformation = unsafe { mem::zeroed() };
        let mut returned: u32 = 0;
        // SAFETY: 输出缓冲区指向本函数持有的、大小正确的 repr(C) 结构体；returnlength 指向局部变量。
        // ProcessBasicInformation 只需 PROCESS_QUERY_LIMITED_INFORMATION。
        let status = unsafe {
            NtQueryInformationProcess(
                self.handle.0,
                ProcessBasicInformation,
                (&mut info as *mut BasicInformation).cast(),
                mem::size_of::<BasicInformation>() as u32,
                &mut returned,
            )
        };
        if status < 0 {
            return Err(status);
        }
        Ok(info.peb_base_address as u64)
    }

    /// 进程是否仍在运行。
    pub(crate) fn is_running(&self) -> bool {
        let mut code: u32 = 0;
        // SAFETY: lpexitcode 指向局部变量；该 API 只需 PROCESS_QUERY_LIMITED_INFORMATION。
        let ok = unsafe { GetExitCodeProcess(self.handle.0, &mut code) };
        ok != 0 && code == STILL_ACTIVE as u32
    }
}

/// 读取 `HKEY_CURRENT_USER\<subkey>` 下的字符串值。值不存在时返回 `Ok(None)`，
/// 其他失败返回 Win32 错误码。
pub(crate) fn read_current_user_string(subkey: &str, value: &str) -> Result<Option<OsString>, u32> {
    let subkey: Vec<u16> = wide(subkey);
    let value: Vec<u16> = wide(value);
    // 值可能在两次调用之间变长，最多重试几次。
    for _ in 0..4 {
        let mut bytes: u32 = 0;
        // SAFETY: 两个字符串指针指向本函数持有的、以 NUL 结尾的 UTF-16 缓冲区；pvdata 为空、
        // pcbdata 指向局部变量，表示只查询所需字节数。
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut bytes,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status != ERROR_SUCCESS {
            return Err(status);
        }
        let mut buffer = vec![0u16; (bytes as usize).div_ceil(2).max(1)];
        let mut size = (buffer.len() * 2) as u32;
        // SAFETY: pvdata 指向长度为 size 字节的可写缓冲区，pcbdata 指向局部变量并给出该长度；
        // 系统写入不超过 size 字节，并在 size 中返回实际写入的字节数（含结尾 NUL）。
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        match status {
            ERROR_SUCCESS => {
                let len = (size as usize / 2).min(buffer.len());
                let text = &buffer[..len];
                let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
                return Ok(Some(OsString::from_wide(&text[..end])));
            }
            ERROR_MORE_DATA => continue,
            ERROR_FILE_NOT_FOUND => return Ok(None),
            other => return Err(other),
        }
    }
    Err(ERROR_MORE_DATA)
}

fn wide(text: &str) -> Vec<u16> {
    std::ffi::OsStr::new(text)
        .encode_wide()
        .chain(iter::once(0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_value_is_none() {
        let value = read_current_user_string("Software\\deskrawl-auto-test-missing", "Nope");
        assert_eq!(value, Ok(None));
    }

    #[test]
    fn lists_and_reads_own_process() {
        let pid = std::process::id();
        let processes = list_processes().unwrap();
        assert!(processes.iter().any(|p| p.pid == pid));
        let handle = open_process_for_read(pid).unwrap();
        assert!(handle.is_running());
        let path = std::path::PathBuf::from(handle.image_path().unwrap());
        assert_eq!(path, std::env::current_exe().unwrap());
        let value: u64 = 0x1122_3344_5566_7788;
        let mut buf = [0u8; 8];
        handle
            .read(&value as *const u64 as usize as u64, &mut buf)
            .unwrap();
        assert_eq!(u64::from_le_bytes(buf), value);
        assert!(handle.read(0x10, &mut buf).is_err());
        assert_ne!(handle.peb_address().unwrap(), 0);
    }

    #[test]
    fn writes_own_process_memory() {
        // 经 UnsafeCell 声明该字节可能被外部修改。
        let target = Box::new(std::cell::UnsafeCell::new(0u8));
        let address = target.get() as usize as u64;
        let reader = open_process_for_read(std::process::id()).unwrap();
        assert!(reader.write(address, &[1]).is_err(), "只读句柄不能写入");
        let writer = open_process_for_write(std::process::id()).unwrap();
        writer.write(address, &[1]).unwrap();
        let mut buf = [0u8; 1];
        writer.read(address, &mut buf).unwrap();
        assert_eq!(buf, [1]);
        assert!(writer.write(0x10, &[1]).is_err());
        assert_eq!(PROCESS_WRITE_ACCESS, 0x0010 | 0x0020 | 0x0008 | 0x1000);
    }

    #[test]
    fn reads_existing_value() {
        // 每个 Windows 用户都有该值。
        let value = read_current_user_string("Control Panel\\International", "sShortDate")
            .unwrap()
            .unwrap();
        assert!(!value.is_empty());
    }
}
