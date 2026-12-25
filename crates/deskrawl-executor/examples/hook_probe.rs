//! 宿主侧实机验收（`docs/executor-spec.md` 第 4.5 节与第 7 节）：只做 `Probe`、`Arm` 与安装卸载，
//! 不调用任何游戏批量方法。
//!
//! ```text
//! cargo run -p deskrawl-executor --example hook_probe -- --pid <游戏进程编号> --dll <deskrawl_executor.dll 路径> probe
//! cargo run -p deskrawl-executor --example hook_probe -- --pid <游戏进程编号> --dll <路径> install-uninstall
//! cargo run -p deskrawl-executor --example hook_probe -- --pid <游戏进程编号> --dll <路径> arm --actions <actions.json> --adapter-id <包 ID>
//! ```
//!
//! 流程：本进程加载组件 DLL 取回调地址；创建只允许当前用户访问的共享内存；按进程编号找游戏主窗口与
//! 窗口线程；`SetWindowsHookExW(WH_GETMESSAGE)`；写请求并 `PostMessageW` 注册消息；轮询状态；
//! 打印响应；`Unload`；`UnhookWindowsHookEx`；用 Toolhelp 只读枚举确认游戏进程中该模块已消失。
//! `arm` 依次发送 `Probe` 与 `Arm`，打印启用结果（失败时组件给出的检查项文本），然后照常卸载。
//! 命令行只接受 `probe`、`install-uninstall` 与 `arm`，不存在发送批量命令的入口。

use std::fmt;
use std::path::PathBuf;
use std::process::ExitCode;
use std::thread::sleep;
use std::time::{Duration, Instant, UNIX_EPOCH};

use deskrawl_exec_proto::{
    ActionsFile, ArmPayload, Command, ComponentVersion, Outcome, ProtoError, Request, Response,
    SHM_SIZE, ShmBuf, State, adapter_digest, host_begin, host_init,
};
use deskrawl_executor::{COMPONENT_VERSION, DLL_FILE_NAME, HOOK_MESSAGE_NAME, shm_name};

/// 游戏可执行文件名（`docs/game-spec.md`）。
const GAME_EXE: &str = "Deskrawl.exe";
/// 组件核对指纹的游戏模块名。
const GAME_ASSEMBLY: &str = "GameAssembly.dll";
/// 投递后等待组件领取的时间（`executor-spike.md` 第 4.4 节）。
const CLAIM_TIMEOUT: Duration = Duration::from_secs(2);
/// 领取后等待完成的时间。
const EXEC_TIMEOUT: Duration = Duration::from_secs(10);
/// 卸载后等待模块从游戏进程消失的时间。
const UNLOAD_WAIT: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Probe,
    InstallUninstall,
    Arm {
        actions: PathBuf,
        adapter_id: String,
    },
}

#[derive(Debug)]
struct Args {
    pid: u32,
    dll: PathBuf,
    mode: Mode,
}

#[derive(Debug)]
enum ProbeError {
    Usage(String),
    NotGame(u32),
    Win32 { what: &'static str, code: u32 },
    WindowNotFound(u32),
    VersionMismatch { dll: u32, expected: u32 },
    ModuleAlreadyLoaded,
    Proto(ProtoError),
    ActionsFile { path: PathBuf, reason: String },
    AssemblyNotFound,
    AssemblyMetadata(String),
}

impl fmt::Display for ProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage(m) => write!(
                f,
                "{m}\n用法：hook_probe --pid <游戏进程编号> --dll <deskrawl_executor.dll 路径> <probe|install-uninstall|arm --actions <actions.json> --adapter-id <包 ID>>"
            ),
            Self::ActionsFile { path, reason } => {
                write!(f, "读取 {} 失败：{reason}", path.display())
            }
            Self::AssemblyNotFound => write!(f, "游戏进程中找不到 {GAME_ASSEMBLY}"),
            Self::AssemblyMetadata(reason) => {
                write!(f, "读取 {GAME_ASSEMBLY} 的大小与修改时间失败：{reason}")
            }
            Self::NotGame(pid) => write!(f, "进程 {pid} 不是 {GAME_EXE}"),
            Self::Win32 { what, code } => write!(f, "{what} 失败（Win32 错误 {code}）"),
            Self::WindowNotFound(pid) => write!(f, "进程 {pid} 没有可见的顶层窗口"),
            Self::VersionMismatch { dll, expected } => write!(
                f,
                "组件版本 {:?} 与示例版本 {:?} 不一致",
                ComponentVersion::from_u32(*dll),
                ComponentVersion::from_u32(*expected)
            ),
            Self::ModuleAlreadyLoaded => {
                write!(f, "游戏进程中已经有 {DLL_FILE_NAME}，拒绝重复安装")
            }
            Self::Proto(e) => write!(f, "协议错误：{e}"),
        }
    }
}

impl From<ProtoError> for ProbeError {
    fn from(e: ProtoError) -> Self {
        Self::Proto(e)
    }
}

fn parse_args() -> Result<Args, ProbeError> {
    let mut pid = None;
    let mut dll = None;
    let mut mode = None;
    let mut arm = false;
    let mut actions = None;
    let mut adapter_id = None;
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--actions" => {
                actions =
                    Some(PathBuf::from(it.next().ok_or_else(|| {
                        ProbeError::Usage("--actions 缺少值".into())
                    })?));
            }
            "--adapter-id" => {
                adapter_id = Some(
                    it.next()
                        .ok_or_else(|| ProbeError::Usage("--adapter-id 缺少值".into()))?,
                );
            }
            "arm" => arm = true,
            "--pid" => {
                let v = it
                    .next()
                    .ok_or_else(|| ProbeError::Usage("--pid 缺少值".into()))?;
                pid = Some(
                    v.parse::<u32>()
                        .map_err(|_| ProbeError::Usage(format!("--pid 不是数字：{v}")))?,
                );
            }
            "--dll" => {
                dll = Some(PathBuf::from(
                    it.next()
                        .ok_or_else(|| ProbeError::Usage("--dll 缺少值".into()))?,
                ));
            }
            "probe" => mode = Some(Mode::Probe),
            "install-uninstall" => mode = Some(Mode::InstallUninstall),
            other => return Err(ProbeError::Usage(format!("未知参数：{other}"))),
        }
    }
    // --actions 与 --adapter-id 只属于 arm；混用说明调用方意图不清，直接拒绝。
    if arm {
        if mode.is_some() {
            return Err(ProbeError::Usage("只能给一个子命令".into()));
        }
        mode = Some(Mode::Arm {
            actions: actions.ok_or_else(|| ProbeError::Usage("arm 缺少 --actions".into()))?,
            adapter_id: adapter_id
                .ok_or_else(|| ProbeError::Usage("arm 缺少 --adapter-id".into()))?,
        });
    } else if actions.is_some() || adapter_id.is_some() {
        return Err(ProbeError::Usage(
            "--actions 与 --adapter-id 只能与 arm 一起使用".into(),
        ));
    }
    Ok(Args {
        pid: pid.ok_or_else(|| ProbeError::Usage("缺少 --pid".into()))?,
        dll: dll.ok_or_else(|| ProbeError::Usage("缺少 --dll".into()))?,
        mode: mode.ok_or_else(|| ProbeError::Usage("缺少子命令".into()))?,
    })
}

/// 一次请求的结果。
#[derive(Debug)]
enum SendResult {
    Responded(Response),
    /// 2 秒内没有被领取，已撤销。
    NotStarted,
    /// 领取后 10 秒内没有完成。
    Unknown,
}

fn send(
    shm: &sys::SharedMemory,
    window: &sys::GameWindow,
    message: u32,
    host_pid: u32,
    digest: [u8; 32],
    command: Command,
) -> Result<SendResult, ProbeError> {
    let mut local = shm.snapshot();
    // expected_signature 为 0：本示例不发批量命令，背包一致性按 D-024 由宿主核对。
    let request = Request {
        command,
        adapter_digest: digest,
        expected_signature: 0,
        deadline_ms: sys::tick_ms() + CLAIM_TIMEOUT.as_millis() as u64,
    };
    let seq = host_begin(&mut local, &request)?;
    shm.publish(&local);
    sys::post(window.hwnd, message, host_pid)?;
    let posted = Instant::now();
    let mut claimed_at = None;
    loop {
        match State::from_code(shm.state()) {
            Some(State::Done) => {
                let snap = shm.snapshot();
                let response = Response::decode(&snap)?;
                let block = deskrawl_exec_proto::Block::decode(&snap)?;
                if block.done_seq == seq {
                    return Ok(SendResult::Responded(response));
                }
            }
            Some(State::Requested) if posted.elapsed() > CLAIM_TIMEOUT => {
                // 撤销与组件领取用同一个原子比较交换竞争：撤销成功则组件不会执行。
                if shm.cancel() {
                    return Ok(SendResult::NotStarted);
                }
            }
            Some(State::Executing) => {
                let at = *claimed_at.get_or_insert_with(Instant::now);
                if at.elapsed() > EXEC_TIMEOUT {
                    return Ok(SendResult::Unknown);
                }
            }
            _ => {}
        }
        sleep(POLL);
    }
}

fn print_result(label: &str, result: &SendResult) {
    match result {
        SendResult::Responded(r) => {
            println!("{label}：结果 {:?}", r.outcome);
            println!(
                "  回调线程 {}，组件看到的窗口线程 {}",
                r.callback_thread_id, r.window_thread_id
            );
            println!(
                "  main_thread_ok {}，armed {}，组件版本 {:?}，耗时 {} 微秒",
                r.main_thread_ok, r.armed, r.component_version, r.elapsed_us
            );
            if let Some(e) = &r.exception {
                println!("  文本：{e}");
            }
        }
        SendResult::NotStarted => println!("{label}：2 秒内未被领取，已撤销（not_started）"),
        SendResult::Unknown => println!("{label}：领取后 10 秒内未完成（unknown）"),
    }
}

fn wait_module(
    pid: u32,
    window: &sys::GameWindow,
    present: bool,
    limit: Duration,
) -> Result<bool, ProbeError> {
    let start = Instant::now();
    loop {
        if sys::process_has_module(pid, DLL_FILE_NAME)? == present {
            return Ok(true);
        }
        if start.elapsed() > limit {
            return Ok(false);
        }
        // 空消息让窗口线程走一次消息泵：系统在这时加载或卸载钩子模块。
        let _ = sys::post_null(window.hwnd);
        sleep(Duration::from_millis(200));
    }
}

/// 与组件相同的算法取 `GameAssembly.dll` 的字节数与修改时间（Unix 秒）：两端不一致时组件拒绝启用。
fn assembly_fingerprint(pid: u32) -> Result<(u64, i64), ProbeError> {
    let path = sys::module_path(pid, GAME_ASSEMBLY)?.ok_or(ProbeError::AssemblyNotFound)?;
    let meta = std::fs::metadata(&path).map_err(|e| ProbeError::AssemblyMetadata(e.to_string()))?;
    let modified = meta
        .modified()
        .map_err(|e| ProbeError::AssemblyMetadata(e.to_string()))?;
    let overflow = || ProbeError::AssemblyMetadata("修改时间超出范围".into());
    let mtime = match modified.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).map_err(|_| overflow())?,
        Err(e) => -i64::try_from(e.duration().as_secs()).map_err(|_| overflow())?,
    };
    Ok((meta.len(), mtime))
}

/// 读取并校验 `actions.json`，组装 `Arm` 载荷（只在本进程内完成，不接触游戏）。
fn arm_payload(pid: u32, actions: &PathBuf, adapter_id: &str) -> Result<ArmPayload, ProbeError> {
    let file_error = |reason: String| ProbeError::ActionsFile {
        path: actions.clone(),
        reason,
    };
    let bytes = std::fs::read(actions).map_err(|e| file_error(e.to_string()))?;
    let parsed = ActionsFile::parse(&bytes).map_err(|e| file_error(e.to_string()))?;
    let (size, mtime) = assembly_fingerprint(pid)?;
    let payload = ArmPayload::from_actions(adapter_id, size, mtime, &parsed)?;
    // 只报告有没有 reads，不打印其中的类型名与偏移。
    println!(
        "actions.json：{} 个执行器入口，reads {}",
        payload.entries.len(),
        if payload.reads.is_some() {
            "存在"
        } else {
            "缺失（组件会拒绝启用）"
        }
    );
    Ok(payload)
}

fn run() -> Result<bool, ProbeError> {
    let args = parse_args()?;
    if !sys::is_game_process(args.pid, GAME_EXE)? {
        return Err(ProbeError::NotGame(args.pid));
    }
    if sys::process_has_module(args.pid, DLL_FILE_NAME)? {
        return Err(ProbeError::ModuleAlreadyLoaded);
    }
    // 先在本进程内准备好载荷：文件或指纹有问题时根本不安装钩子。
    let (arm, digest) = match &args.mode {
        Mode::Arm {
            actions,
            adapter_id,
        } => (
            Some(arm_payload(args.pid, actions, adapter_id)?),
            adapter_digest(adapter_id),
        ),
        Mode::Probe | Mode::InstallUninstall => (None, [0; 32]),
    };
    let window = sys::find_main_window(args.pid)?;
    println!(
        "游戏进程 {}：主窗口线程 {}，响应 {}",
        args.pid,
        window.thread_id,
        sys::responsive(window.hwnd)
    );

    let library = sys::Library::load(&args.dll)?;
    let version = library.version()?;
    if version != COMPONENT_VERSION.to_u32() {
        return Err(ProbeError::VersionMismatch {
            dll: version,
            expected: COMPONENT_VERSION.to_u32(),
        });
    }
    println!("组件版本 {:?}", ComponentVersion::from_u32(version));
    let message = sys::register_message(HOOK_MESSAGE_NAME)?;
    let host_pid = std::process::id();
    let shm = sys::SharedMemory::create(&shm_name(host_pid))?;
    let mut init: ShmBuf = [0u8; SHM_SIZE];
    host_init(&mut init, host_pid);
    shm.publish(&init);

    let hook = sys::Hook::install(&library, window.thread_id)?;
    println!("钩子已安装到线程 {}", window.thread_id);

    let mut thread_ok = None;
    let mut installed = None;
    let mut arm_ok = None;
    let outcome: Result<(), ProbeError> = (|| {
        match &args.mode {
            Mode::Probe | Mode::Arm { .. } => {
                let r = send(&shm, &window, message, host_pid, digest, Command::Probe)?;
                print_result("Probe", &r);
                if let SendResult::Responded(resp) = &r {
                    let same = resp.callback_thread_id == window.thread_id
                        && resp.window_thread_id == window.thread_id;
                    thread_ok = Some(same && resp.main_thread_ok);
                    println!(
                        "回调线程 == 窗口线程：{}；il2cpp_is_vm_thread 与 il2cpp_thread_current（由 main_thread_ok 体现）：{}",
                        same, resp.main_thread_ok
                    );
                }
                installed = Some(sys::process_has_module(args.pid, DLL_FILE_NAME)?);
                // 线程假设不成立时不发 Arm：直接卸载。
                if let (Some(payload), Some(true)) = (&arm, thread_ok) {
                    let r = send(
                        &shm,
                        &window,
                        message,
                        host_pid,
                        digest,
                        Command::Arm(payload.clone()),
                    )?;
                    print_result("Arm", &r);
                    let ok = matches!(&r, SendResult::Responded(resp)
                        if resp.outcome == Outcome::Ok && resp.armed);
                    println!("启用成功：{ok}");
                    arm_ok = Some(ok);
                } else if arm.is_some() {
                    arm_ok = Some(false);
                }
            }
            Mode::InstallUninstall => {
                installed = Some(wait_module(
                    args.pid,
                    &window,
                    true,
                    Duration::from_secs(5),
                )?);
            }
        }
        println!("组件已进入游戏进程：{installed:?}");
        let r = send(&shm, &window, message, host_pid, digest, Command::Unload)?;
        print_result("Unload", &r);
        Ok(())
    })();

    // 无论上面是否出错都移除钩子并释放本进程的资源。
    drop(hook);
    println!("钩子已移除");
    drop(shm);
    drop(library);
    outcome?;

    let gone = wait_module(args.pid, &window, false, UNLOAD_WAIT)?;
    println!("卸载后模块已从游戏进程消失：{gone}");
    let alive = sys::is_game_process(args.pid, GAME_EXE)?;
    let responsive = sys::responsive(window.hwnd);
    println!("游戏进程仍在运行：{alive}；窗口响应：{responsive}");
    if thread_ok == Some(false) {
        println!("线程假设不成立：停止，不要继续任何实机动作。");
    }
    Ok(gone && alive && responsive && thread_ok != Some(false) && arm_ok != Some(false))
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(2),
        Err(e) => {
            eprintln!("错误：{e}");
            ExitCode::FAILURE
        }
    }
}

/// 示例中唯一调用 Win32 API 的模块（与 `deskrawl-app` 的约定相同）。
mod sys {
    #![allow(unsafe_code)]

    use std::ffi::{OsString, c_void};
    use std::iter;
    use std::mem;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};
    use std::ptr;
    use std::sync::atomic::{AtomicU32, Ordering};

    use deskrawl_exec_proto::layout::OFF_STATE;
    use deskrawl_exec_proto::{SHM_SIZE, ShmBuf, State};
    use deskrawl_executor::{HOOK_PROC_SYMBOL, VERSION_SYMBOL};
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_BAD_LENGTH, FreeLibrary, GetLastError, HANDLE, HMODULE, HWND,
        INVALID_HANDLE_VALUE, LPARAM, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, PROCESSENTRY32W,
        Process32FirstW, Process32NextW, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS,
        MapViewOfFile, PAGE_READWRITE, UnmapViewOfFile,
    };
    use windows_sys::Win32::System::SystemInformation::GetTickCount64;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, HHOOK, IsWindowVisible,
        PostMessageW, RegisterWindowMessageW, SMTO_ABORTIFHUNG, SMTO_BLOCK, SendMessageTimeoutW,
        SetWindowsHookExW, UnhookWindowsHookEx, WH_GETMESSAGE, WM_NULL,
    };
    use windows_sys::core::BOOL;

    use super::ProbeError;

    fn last_error(what: &'static str) -> ProbeError {
        // SAFETY: 无参数，读取本线程的最后错误码。
        let code = unsafe { GetLastError() };
        ProbeError::Win32 { what, code }
    }

    fn to_wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(iter::once(0)).collect()
    }

    fn wide_eq_ignore_case(wide: &[u16], name: &str) -> bool {
        let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
        String::from_utf16_lossy(&wide[..end]).eq_ignore_ascii_case(name)
    }

    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            // SAFETY: 句柄由本模块的 Win32 调用返回且有效，只在这里关闭一次。
            unsafe { CloseHandle(self.0) };
        }
    }

    /// 系统范围的单调时钟（毫秒），与组件判断截止时间用的是同一个时钟。
    pub fn tick_ms() -> u64 {
        // SAFETY: 无参数。
        unsafe { GetTickCount64() }
    }

    /// 进程是否存在且映像名为 `exe`（只读进程快照）。
    pub fn is_game_process(pid: u32, exe: &str) -> Result<bool, ProbeError> {
        // SAFETY: 无指针参数；返回的句柄检查后交给 OwnedHandle 关闭。
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap == INVALID_HANDLE_VALUE {
            return Err(last_error("CreateToolhelp32Snapshot(进程)"));
        }
        let snap = OwnedHandle(snap);
        // SAFETY: PROCESSENTRY32W 只含整数与数组，全零合法。
        let mut entry: PROCESSENTRY32W = unsafe { mem::zeroed() };
        entry.dwSize = mem::size_of::<PROCESSENTRY32W>() as u32;
        // SAFETY: 句柄有效；entry 的 dwSize 已正确设置。
        let mut ok = unsafe { Process32FirstW(snap.0, &mut entry) };
        while ok != 0 {
            if entry.th32ProcessID == pid {
                return Ok(wide_eq_ignore_case(&entry.szExeFile, exe));
            }
            // SAFETY: 同上。
            ok = unsafe { Process32NextW(snap.0, &mut entry) };
        }
        Ok(false)
    }

    /// 游戏进程的模块列表中是否有名为 `name` 的模块（只读模块快照）。
    pub fn process_has_module(pid: u32, name: &str) -> Result<bool, ProbeError> {
        Ok(module_path(pid, name)?.is_some())
    }

    /// 游戏进程中名为 `name` 的模块的完整路径（只读模块快照）；没有该模块时为 `None`。
    pub fn module_path(pid: u32, name: &str) -> Result<Option<PathBuf>, ProbeError> {
        let snap = loop {
            // SAFETY: 无指针参数。模块快照在目标进程加载模块的瞬间可能返回 ERROR_BAD_LENGTH，按文档重试。
            let s =
                unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) };
            if s != INVALID_HANDLE_VALUE {
                break OwnedHandle(s);
            }
            // SAFETY: 无参数。
            if unsafe { GetLastError() } != ERROR_BAD_LENGTH {
                return Err(last_error("CreateToolhelp32Snapshot(模块)"));
            }
        };
        // SAFETY: MODULEENTRY32W 只含整数、指针与数组，全零合法。
        let mut entry: MODULEENTRY32W = unsafe { mem::zeroed() };
        entry.dwSize = mem::size_of::<MODULEENTRY32W>() as u32;
        // SAFETY: 句柄有效；entry 的 dwSize 已正确设置。
        let mut ok = unsafe { Module32FirstW(snap.0, &mut entry) };
        while ok != 0 {
            if wide_eq_ignore_case(&entry.szModule, name) {
                let end = entry
                    .szExePath
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExePath.len());
                return Ok(Some(PathBuf::from(OsString::from_wide(
                    &entry.szExePath[..end],
                ))));
            }
            // SAFETY: 同上。
            ok = unsafe { Module32NextW(snap.0, &mut entry) };
        }
        Ok(None)
    }

    /// 游戏主窗口与其线程。
    pub struct GameWindow {
        pub hwnd: HWND,
        pub thread_id: u32,
    }

    struct Search {
        pid: u32,
        found: Option<(HWND, u32)>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam 是 find_main_window 传入的 Search 指针，EnumWindows 返回前有效。
        let search = unsafe { &mut *(lparam as *mut Search) };
        let mut pid = 0u32;
        // SAFETY: hwnd 由 EnumWindows 提供；pid 指向局部变量。
        let tid = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        // SAFETY: 只读查询窗口属性。
        let visible = unsafe { IsWindowVisible(hwnd) } != 0;
        // SAFETY: 同上。
        let owned = !unsafe { GetWindow(hwnd, GW_OWNER) }.is_null();
        if pid == search.pid && tid != 0 && visible && !owned {
            search.found = Some((hwnd, tid));
            return 0;
        }
        1
    }

    /// 与组件相同的规则：进程中第一个可见、无所有者的顶层窗口。
    pub fn find_main_window(pid: u32) -> Result<GameWindow, ProbeError> {
        let mut search = Search { pid, found: None };
        // SAFETY: 回调符合 WNDENUMPROC；lparam 指向局部变量，EnumWindows 同步返回。
        unsafe { EnumWindows(Some(enum_proc), &mut search as *mut Search as LPARAM) };
        search
            .found
            .map(|(hwnd, thread_id)| GameWindow { hwnd, thread_id })
            .ok_or(ProbeError::WindowNotFound(pid))
    }

    /// 窗口在 2 秒内处理了一条空消息（只读健康检查，不改变游戏状态）。
    pub fn responsive(hwnd: HWND) -> bool {
        let mut result = 0usize;
        // SAFETY: WM_NULL 不携带指针；result 指向局部变量；挂起时由 SMTO_ABORTIFHUNG 立即返回。
        unsafe {
            SendMessageTimeoutW(
                hwnd,
                WM_NULL,
                0,
                0,
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                2_000,
                &mut result,
            ) != 0
        }
    }

    pub fn register_message(name: &str) -> Result<u32, ProbeError> {
        let wide = to_wide(name);
        // SAFETY: wide 以 NUL 结尾，调用期间有效。
        let id = unsafe { RegisterWindowMessageW(wide.as_ptr()) };
        if id == 0 {
            return Err(last_error("RegisterWindowMessageW"));
        }
        Ok(id)
    }

    /// 投递注册消息；lParam 携带宿主进程编号。
    pub fn post(hwnd: HWND, message: u32, host_pid: u32) -> Result<(), ProbeError> {
        // SAFETY: 参数都是数值；目标窗口属于同一用户的游戏进程。
        let ok = unsafe { PostMessageW(hwnd, message, 0, host_pid as LPARAM) };
        if ok == 0 {
            return Err(last_error("PostMessageW"));
        }
        Ok(())
    }

    /// 投递空消息，只为让窗口线程走一次消息泵。
    pub fn post_null(hwnd: HWND) -> Result<(), ProbeError> {
        // SAFETY: WM_NULL 不携带任何数据。
        let ok = unsafe { PostMessageW(hwnd, WM_NULL, 0, 0) };
        if ok == 0 {
            return Err(last_error("PostMessageW(WM_NULL)"));
        }
        Ok(())
    }

    /// 本进程加载的组件 DLL。
    pub struct Library(HMODULE);

    impl Library {
        pub fn load(path: &Path) -> Result<Self, ProbeError> {
            let wide: Vec<u16> = path
                .as_os_str()
                .encode_wide()
                .chain(iter::once(0))
                .collect();
            // SAFETY: wide 以 NUL 结尾；组件的 DllMain 只调用 DisableThreadLibraryCalls。
            let module = unsafe { LoadLibraryW(wide.as_ptr()) };
            if module.is_null() {
                return Err(last_error("LoadLibraryW"));
            }
            Ok(Self(module))
        }

        fn symbol(&self, name: &str) -> Result<unsafe extern "system" fn() -> isize, ProbeError> {
            let cname: Vec<u8> = name.bytes().chain(iter::once(0)).collect();
            // SAFETY: self.0 是已加载模块；cname 以 NUL 结尾。
            unsafe { GetProcAddress(self.0, cname.as_ptr()) }
                .ok_or_else(|| last_error("GetProcAddress"))
        }

        pub fn version(&self) -> Result<u32, ProbeError> {
            let f = self.symbol(VERSION_SYMBOL)?;
            // SAFETY: 该导出的签名是 extern "system" fn() -> u32（见 deskrawl_executor_version）。
            let f = unsafe {
                mem::transmute::<unsafe extern "system" fn() -> isize, extern "system" fn() -> u32>(
                    f,
                )
            };
            Ok(f())
        }

        fn hook_proc(
            &self,
        ) -> Result<unsafe extern "system" fn(i32, usize, isize) -> isize, ProbeError> {
            let f = self.symbol(HOOK_PROC_SYMBOL)?;
            // SAFETY: 该导出的签名是 extern "system" fn(i32, usize, isize) -> isize（GetMsgProc）。
            Ok(unsafe {
                mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    unsafe extern "system" fn(i32, usize, isize) -> isize,
                >(f)
            })
        }
    }

    impl Drop for Library {
        fn drop(&mut self) {
            // SAFETY: 模块由 LoadLibraryW 加载，只释放一次；钩子已在此之前移除。
            unsafe { FreeLibrary(self.0) };
        }
    }

    /// 安装在游戏窗口线程上的 `WH_GETMESSAGE` 钩子，丢弃时移除。
    pub struct Hook(HHOOK);

    impl Hook {
        pub fn install(library: &Library, thread_id: u32) -> Result<Self, ProbeError> {
            let proc = library.hook_proc()?;
            // SAFETY: proc 是组件导出的 GetMsgProc，模块句柄是包含它的 DLL；只挂在游戏窗口线程上。
            let hook =
                unsafe { SetWindowsHookExW(WH_GETMESSAGE, Some(proc), library.0, thread_id) };
            if hook.is_null() {
                return Err(last_error("SetWindowsHookExW"));
            }
            Ok(Self(hook))
        }
    }

    impl Drop for Hook {
        fn drop(&mut self) {
            // SAFETY: 钩子句柄由 SetWindowsHookExW 返回，只移除一次。
            unsafe { UnhookWindowsHookEx(self.0) };
        }
    }

    /// 只允许当前用户访问的安全描述符（SDDL：受保护的 DACL，只授予当前用户 SID 全部权限）。
    struct UserOnlyDescriptor(*mut c_void);

    impl UserOnlyDescriptor {
        fn new() -> Result<Self, ProbeError> {
            let mut token: HANDLE = ptr::null_mut();
            // SAFETY: 伪句柄无需关闭；token 指向局部变量，成功后交给 OwnedHandle。
            if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
                return Err(last_error("OpenProcessToken"));
            }
            let token = OwnedHandle(token);
            let mut needed = 0u32;
            // SAFETY: 第一次调用只取所需长度，缓冲区为空。
            unsafe { GetTokenInformation(token.0, TokenUser, ptr::null_mut(), 0, &mut needed) };
            // 用 u64 数组保证 TOKEN_USER 的指针对齐。
            let mut buf = vec![0u64; (needed as usize).div_ceil(8).max(1)];
            // SAFETY: buf 至少 needed 字节且按 8 字节对齐。
            if unsafe {
                GetTokenInformation(
                    token.0,
                    TokenUser,
                    buf.as_mut_ptr().cast::<c_void>(),
                    (buf.len() * 8) as u32,
                    &mut needed,
                )
            } == 0
            {
                return Err(last_error("GetTokenInformation"));
            }
            // SAFETY: 成功返回后 buf 开头是 TOKEN_USER，其中的 SID 指针指向 buf 内部。
            let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
            let mut sid_text: *mut u16 = ptr::null_mut();
            // SAFETY: sid 有效；输出字符串由系统用 LocalAlloc 分配，下面用 LocalFree 释放。
            if unsafe { ConvertSidToStringSidW(sid, &mut sid_text) } == 0 {
                return Err(last_error("ConvertSidToStringSidW"));
            }
            // SAFETY: sid_text 是以 NUL 结尾的 UTF-16 字符串。
            let sid_string = unsafe {
                let len = (0..).take_while(|&i| *sid_text.add(i) != 0).count();
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(sid_text, len));
                LocalFree(sid_text.cast::<c_void>());
                s
            };
            let sddl = to_wide(&format!("D:P(A;;GA;;;{sid_string})"));
            let mut sd: *mut c_void = ptr::null_mut();
            // SAFETY: sddl 以 NUL 结尾；描述符由系统分配，Drop 时 LocalFree。
            if unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    ptr::null_mut(),
                )
            } == 0
            {
                return Err(last_error(
                    "ConvertStringSecurityDescriptorToSecurityDescriptorW",
                ));
            }
            Ok(Self(sd))
        }
    }

    impl Drop for UserOnlyDescriptor {
        fn drop(&mut self) {
            // SAFETY: 描述符由 ConvertStringSecurityDescriptorToSecurityDescriptorW 分配，只释放一次。
            unsafe { LocalFree(self.0) };
        }
    }

    /// 宿主创建的共享内存。
    pub struct SharedMemory {
        handle: HANDLE,
        view: *mut u8,
    }

    impl SharedMemory {
        pub fn create(name: &str) -> Result<Self, ProbeError> {
            let sd = UserOnlyDescriptor::new()?;
            let attrs = SECURITY_ATTRIBUTES {
                nLength: mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd.0,
                bInheritHandle: 0,
            };
            let wide = to_wide(name);
            // SAFETY: 页面文件支持的映射；attrs 与名称在调用期间有效；长度为协议固定的 SHM_SIZE。
            let handle = unsafe {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    &attrs,
                    PAGE_READWRITE,
                    0,
                    SHM_SIZE as u32,
                    wide.as_ptr(),
                )
            };
            if handle.is_null() {
                return Err(last_error("CreateFileMappingW"));
            }
            // SAFETY: handle 是刚创建的映射句柄。
            let view =
                unsafe { MapViewOfFile(handle, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, SHM_SIZE) };
            if view.Value.is_null() {
                let err = last_error("MapViewOfFile");
                // SAFETY: handle 有效，只关闭一次。
                unsafe { CloseHandle(handle) };
                return Err(err);
            }
            Ok(Self {
                handle,
                view: view.Value.cast::<u8>(),
            })
        }

        fn state_atomic(&self) -> &AtomicU32 {
            // SAFETY: 视图按页对齐且至少 SHM_SIZE 字节，OFF_STATE 是 4 的倍数；组件对该字段同样只做原子访问。
            unsafe { &*self.view.add(OFF_STATE).cast::<AtomicU32>() }
        }

        pub fn state(&self) -> u32 {
            self.state_atomic().load(Ordering::Acquire)
        }

        /// 分段读取共享内存，避开 `OFF_STATE` 改用原子 Acquire 加载，消除数据竞争。
        pub fn snapshot(&self) -> ShmBuf {
            let mut out = [0u8; SHM_SIZE];
            // SAFETY: 两段范围都在视图内且与状态字段不重叠；状态字段单独通过原子 Acquire 读取。
            unsafe {
                ptr::copy_nonoverlapping(self.view.cast_const(), out.as_mut_ptr(), OFF_STATE);
                ptr::copy_nonoverlapping(
                    self.view.add(OFF_STATE + 4).cast_const(),
                    out.as_mut_ptr().add(OFF_STATE + 4),
                    SHM_SIZE - OFF_STATE - 4,
                );
            }
            let state = self.state_atomic().load(Ordering::Acquire);
            out[OFF_STATE..OFF_STATE + 4].copy_from_slice(&state.to_le_bytes());
            out
        }

        /// 写入除状态以外的全部字节，最后以 Release 顺序发布状态。
        pub fn publish(&self, local: &ShmBuf) {
            // SAFETY: 两段都在视图内，不与状态字段重叠；此时组件不写共享内存（空闲、完成或已撤销）。
            unsafe {
                ptr::copy_nonoverlapping(local.as_ptr(), self.view, OFF_STATE);
                ptr::copy_nonoverlapping(
                    local.as_ptr().add(OFF_STATE + 4),
                    self.view.add(OFF_STATE + 4),
                    SHM_SIZE - OFF_STATE - 4,
                );
            }
            let mut s = [0u8; 4];
            s.copy_from_slice(&local[OFF_STATE..OFF_STATE + 4]);
            self.state_atomic()
                .store(u32::from_le_bytes(s), Ordering::Release);
        }

        /// 已请求 → 已撤销；组件已领取时失败。
        pub fn cancel(&self) -> bool {
            self.state_atomic()
                .compare_exchange(
                    State::Requested.code(),
                    State::Cancelled.code(),
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
        }
    }

    impl Drop for SharedMemory {
        fn drop(&mut self) {
            // SAFETY: 视图与句柄由 create 取得，只释放一次。
            unsafe {
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.view.cast::<c_void>(),
                });
                CloseHandle(self.handle);
            }
        }
    }
}
