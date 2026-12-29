//! 本 crate 中唯一调用 Win32 API 的模块。
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::io;
use std::iter;
use std::mem;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::Duration;

use deskrawl_exec_proto::layout::OFF_STATE;
use deskrawl_exec_proto::{SHM_SIZE, ShmBuf, State};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_BAD_LENGTH, FreeLibrary, GetLastError, HANDLE,
    HMODULE, HWND, INVALID_HANDLE_VALUE, LPARAM, LRESULT, LocalFree, WAIT_FAILED, WAIT_OBJECT_0,
    WAIT_TIMEOUT, WPARAM,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, TH32CS_SNAPMODULE,
    TH32CS_SNAPMODULE32,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    PAGE_READWRITE, UnmapViewOfFile,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, GetCurrentProcess, OpenEventW, OpenProcessToken, SetEvent,
    WaitForSingleObject,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetClassNameW, GetWindow, GetWindowThreadProcessId, HHOOK,
    IsWindowVisible, MB_ICONERROR, MB_OK, MessageBoxW, PostMessageW, RegisterWindowMessageW,
    SetWindowsHookExW, UnhookWindowsHookEx, WH_GETMESSAGE, WM_CLOSE,
};
use windows_sys::core::BOOL;

/// 鼠标左键虚拟键码（`VK_LBUTTON`）。
const VK_LBUTTON: u16 = 0x01;
/// 协议约定的窗口消息名（与 `deskrawl-executor` 的 `HOOK_MESSAGE_NAME` 一致；协议 v4）。
pub const EXECUTOR_HOOK_MESSAGE: &str = "deskrawl_auto.executor.v4";
/// 进程内执行器共享内存名前缀。
pub const EXECUTOR_SHM_PREFIX: &str = "Local\\deskrawl_auto.executor.";
/// 组件导出的回调符号名。
const HOOK_PROC_SYMBOL: &[u8] = b"deskrawl_executor_hook_proc\0";
/// 组件导出的版本符号名。
const VERSION_SYMBOL: &[u8] = b"deskrawl_executor_version\0";

/// 虚拟键当前是否按下（组合键捕获用；只读取状态，不拦截按键）。
pub fn key_down(vk: u16) -> bool {
    // SAFETY: GetAsyncKeyState 没有指针参数，任何虚拟键码都是合法输入；最高位表示当前按下。
    let state = unsafe { GetAsyncKeyState(i32::from(vk)) };
    state < 0
}

/// 鼠标左键当前是否按下（拖拽状态信号找到前的保护，D-023）。
pub fn mouse_left_down() -> bool {
    key_down(VK_LBUTTON)
}

/// 系统范围的单调毫秒时钟（`GetTickCount64`，与进程内组件读到的是同一个时钟）。
pub fn monotonic_ms() -> u64 {
    // SAFETY: 无参数，不访问内存。
    unsafe { GetTickCount64() }
}

/// 游戏主窗口与所属线程编号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowTarget {
    /// 窗口句柄（原始数值，不暴露裸指针）。
    pub hwnd: usize,
    /// 窗口所属线程编号。
    pub thread_id: u32,
}

/// Unity 主窗口类名（游戏隐藏到系统托盘时仍保持该顶层窗口与主线程消息循环）。
const UNITY_WND_CLASS: [u16; 13] = [
    b'U' as u16,
    b'n' as u16,
    b'i' as u16,
    b't' as u16,
    b'y' as u16,
    b'W' as u16,
    b'n' as u16,
    b'd' as u16,
    b'C' as u16,
    b'l' as u16,
    b'a' as u16,
    b's' as u16,
    b's' as u16,
];

fn is_unity_main_window(hwnd: HWND) -> bool {
    let mut buf = [0u16; 32];
    // SAFETY: hwnd 来自 EnumWindows，buf 为有效可写缓冲区且传入精确长度。
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    len as usize == UNITY_WND_CLASS.len() && buf[..UNITY_WND_CLASS.len()] == UNITY_WND_CLASS
}

struct WindowSearch {
    pid: u32,
    found: Option<WindowTarget>,
    fallback: Option<WindowTarget>,
}

unsafe extern "system" fn find_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam 是 find_window 传入的局部 WindowSearch 指针，EnumWindows 同步返回前有效。
    let search = unsafe { &mut *(lparam as *mut WindowSearch) };
    let mut pid = 0u32;
    // SAFETY: hwnd 由 EnumWindows 提供；pid 指向局部变量。
    let tid = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid != search.pid || tid == 0 {
        return 1;
    }
    // SAFETY: hwnd 由 EnumWindows 提供，两个查询都只读窗口属性。
    let visible = unsafe { IsWindowVisible(hwnd) } != 0;
    // SAFETY: 同上。
    let owned = !unsafe { GetWindow(hwnd, GW_OWNER) }.is_null();
    if !owned {
        let target = WindowTarget {
            hwnd: hwnd as usize,
            thread_id: tid,
        };
        if visible {
            search.found = Some(target);
            return 0;
        }
        if search.fallback.is_none() && is_unity_main_window(hwnd) {
            search.fallback = Some(target);
        }
    }
    1
}

/// 查找指定进程第一个可见、无所有者的顶层窗口（托盘隐藏时回退匹配 `UnityWndClass` 主窗口）。
pub fn find_window(pid: u32) -> Result<WindowTarget, String> {
    let mut search = WindowSearch {
        pid,
        found: None,
        fallback: None,
    };
    // SAFETY: 回调签名符合 WNDENUMPROC；lparam 指向局部变量且同步返回。
    unsafe {
        EnumWindows(
            Some(find_window_proc),
            &mut search as *mut WindowSearch as LPARAM,
        )
    };
    search
        .found
        .or(search.fallback)
        .ok_or_else(|| format!("进程 {pid} 没有可用的顶层游戏窗口"))
}

/// 向指定进程主窗口发送正常关闭消息 `WM_CLOSE`（绝不使用 `TerminateProcess` 破坏存档）。
pub fn send_wm_close(pid: u32) -> Result<(), String> {
    let target = find_window(pid)?;
    // SAFETY: target.hwnd 来自 EnumWindows，仅向该窗口投递标准 WM_CLOSE 消息。
    let ok = unsafe { PostMessageW(target.hwnd as HWND, WM_CLOSE, 0, 0) };
    if ok == 0 {
        // SAFETY: 读取刚失败的 Win32 错误码。
        let code = unsafe { GetLastError() };
        return Err(format!(
            "向游戏窗口发送 WM_CLOSE 失败：{}",
            io::Error::from_raw_os_error(code as i32)
        ));
    }
    Ok(())
}

/// Toolhelp 模块枚举遇到瞬态 `ERROR_BAD_LENGTH`（例如目标进程正在卸载 DLL）时的最大重试次数与间隔。
const SNAPSHOT_RETRIES: usize = 16;
const SNAPSHOT_RETRY_DELAY: Duration = Duration::from_millis(10);

/// 用只读 Toolhelp 快照检查指定进程是否已加载某模块（不区分大小写）。
pub fn module_present(pid: u32, module_name: &str) -> Result<bool, String> {
    let mut snap = INVALID_HANDLE_VALUE;
    for attempt in 0..SNAPSHOT_RETRIES {
        // SAFETY: 只读枚举目标进程的模块列表；失败返回 INVALID_HANDLE_VALUE。
        snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) };
        if snap != INVALID_HANDLE_VALUE && !snap.is_null() {
            break;
        }
        // SAFETY: 无参数，读取刚失败的 Win32 调用错误码。
        let code = unsafe { GetLastError() };
        if code == ERROR_BAD_LENGTH && attempt + 1 < SNAPSHOT_RETRIES {
            thread::sleep(SNAPSHOT_RETRY_DELAY);
            continue;
        }
        return Err(format!(
            "无法枚举进程 {pid} 的模块：{}",
            io::Error::from_raw_os_error(code as i32)
        ));
    }
    if snap == INVALID_HANDLE_VALUE || snap.is_null() {
        return Err(format!("无法枚举进程 {pid} 的模块：快照重试耗尽"));
    }
    let _guard = OwnedHandle(snap);
    // SAFETY: MODULEENTRY32W 只含整数与定长数组，全零是合法初值。
    let mut entry: MODULEENTRY32W = unsafe { mem::zeroed() };
    entry.dwSize = mem::size_of::<MODULEENTRY32W>() as u32;
    // SAFETY: snap 有效，entry.dwSize 已设置为结构体大小。
    let mut ok = unsafe { Module32FirstW(snap, &mut entry) };
    let target = module_name.to_ascii_lowercase();
    while ok != 0 {
        let len = entry
            .szModule
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szModule.len());
        let name = String::from_utf16_lossy(&entry.szModule[..len]).to_ascii_lowercase();
        if name == target {
            return Ok(true);
        }
        // SAFETY: 同上。
        ok = unsafe { Module32NextW(snap, &mut entry) };
    }
    Ok(false)
}

/// 自动关闭的 Win32 句柄。
struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: 句柄由本对象独占持有，只在这里关闭一次。
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// 自动以 `LocalFree` 释放的 Win32 堆内存守卫（保证 `panic = "unwind"` 时也不泄漏）。
struct LocalMem(*mut c_void);

impl Drop for LocalMem {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: 指针由 Win32 LocalAlloc 家族 API 分配，只在这里释放一次。
            unsafe { LocalFree(self.0) };
        }
    }
}

/// 只授予当前用户 SID 访问权限的安全描述符（受保护的 DACL）。
struct UserOnlyDescriptor(LocalMem);

impl UserOnlyDescriptor {
    fn new() -> Result<Self, String> {
        let mut token: HANDLE = ptr::null_mut();
        // SAFETY: 伪句柄 GetCurrentProcess 无需关闭；token 成功后交由 OwnedHandle 管理。
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(format!(
                "OpenProcessToken 失败：{}",
                io::Error::last_os_error()
            ));
        }
        let token = OwnedHandle(token);
        let mut needed = 0u32;
        // SAFETY: 首次调用只查询所需长度，缓冲区为空指针。
        unsafe { GetTokenInformation(token.0, TokenUser, ptr::null_mut(), 0, &mut needed) };
        if needed == 0 {
            return Err(format!(
                "GetTokenInformation 未返回所需长度：{}",
                io::Error::last_os_error()
            ));
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        // SAFETY: buf 按 8 字节对齐且长度足够。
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
            return Err(format!(
                "GetTokenInformation 失败：{}",
                io::Error::last_os_error()
            ));
        }
        // SAFETY: 成功返回后 buf 开头是 TOKEN_USER，其 SID 指针指向 buf 内部。
        let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        let mut sid_text: *mut u16 = ptr::null_mut();
        // SAFETY: sid 有效；输出文本由系统分配，交由 LocalMem 在任何退出路径自动释放。
        if unsafe { ConvertSidToStringSidW(sid, &mut sid_text) } == 0 {
            return Err(format!(
                "ConvertSidToStringSidW 失败：{}",
                io::Error::last_os_error()
            ));
        }
        let _sid_guard = LocalMem(sid_text.cast::<c_void>());
        // SAFETY: sid_text 是以 NUL 结尾的 UTF-16 字符串，_sid_guard 保证本作用域内有效。
        let sid_string = unsafe {
            let len = (0..).take_while(|&i| *sid_text.add(i) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(sid_text, len))
        };
        let sddl = to_wide(&format!("D:P(A;;GA;;;{sid_string})"));
        let mut sd: *mut c_void = ptr::null_mut();
        // SAFETY: sddl 以 NUL 结尾；描述符在 Drop 中经 LocalMem::drop 释放。
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(format!(
                "ConvertStringSecurityDescriptorToSecurityDescriptorW 失败：{}",
                io::Error::last_os_error()
            ));
        }
        Ok(Self(LocalMem(sd)))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0.0
    }
}

/// 宿主创建的共享内存（只允许当前用户访问）。
pub struct HostShm {
    handle: HANDLE,
    view: *mut u8,
}

// SAFETY: 映射指针在进程存续期间有效，只在独占 `&self`/`&mut self` 同步使用。
unsafe impl Send for HostShm {}

impl HostShm {
    /// 创建 `Local\deskrawl_auto.executor.<host_pid>`；若同名映射已存在（上次会话未干净释放），
    /// 返回错误而不是静默复用。
    pub fn create_new(host_pid: u32) -> Result<Self, String> {
        let name = format!("{EXECUTOR_SHM_PREFIX}{host_pid}");
        Self::create_named(&name)
    }

    fn create_named(name: &str) -> Result<Self, String> {
        let sd = UserOnlyDescriptor::new()?;
        let attrs = SECURITY_ATTRIBUTES {
            nLength: mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.as_ptr(),
            bInheritHandle: 0,
        };
        let wide = to_wide(name);
        // SAFETY: 页面文件支持的命名映射；attrs 与 wide 在调用期间有效；长度为协议固定的 SHM_SIZE。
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
            return Err(format!(
                "CreateFileMappingW 失败：{}",
                io::Error::last_os_error()
            ));
        }
        // SAFETY: 读取本线程刚调用 CreateFileMappingW 后的错误码。
        let last = unsafe { GetLastError() };
        if last == ERROR_ALREADY_EXISTS {
            // SAFETY: handle 有效且只在这里关闭一次；绝不复用可能仍有组件映射的旧共享内存。
            unsafe { CloseHandle(handle) };
            return Err("执行器共享内存已存在（上一次会话可能尚未完全卸载）".to_owned());
        }
        // SAFETY: handle 是刚创建的独占映射句柄，映射长度等于协议固定的 SHM_SIZE。
        let view = unsafe { MapViewOfFile(handle, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, SHM_SIZE) };
        if view.Value.is_null() {
            let err = io::Error::last_os_error();
            // SAFETY: handle 有效且只在这里关闭一次。
            unsafe { CloseHandle(handle) };
            return Err(format!("MapViewOfFile 失败：{err}"));
        }
        Ok(Self {
            handle,
            view: view.Value.cast::<u8>(),
        })
    }

    fn state_atomic(&self) -> &AtomicU32 {
        // SAFETY: 视图按页对齐且至少 SHM_SIZE 字节，OFF_STATE 是 4 的倍数；
        // 两端对该字段均只做 32 位原子访问。
        unsafe { &*self.view.add(OFF_STATE).cast::<AtomicU32>() }
    }

    /// 原子读取当前状态码。
    pub fn state(&self) -> u32 {
        self.state_atomic().load(Ordering::Acquire)
    }

    /// 分段读取整块共享内存，避开 `OFF_STATE` 改用原子 Acquire 加载，消除数据竞争。
    pub fn snapshot(&self) -> ShmBuf {
        let mut out = [0u8; SHM_SIZE];
        // SAFETY: 两段范围都在视图内且与状态字段不重叠；状态字段单独原子读取。
        unsafe {
            ptr::copy_nonoverlapping(self.view.cast_const(), out.as_mut_ptr(), OFF_STATE);
            ptr::copy_nonoverlapping(
                self.view.add(OFF_STATE + 4).cast_const(),
                out.as_mut_ptr().add(OFF_STATE + 4),
                SHM_SIZE - OFF_STATE - 4,
            );
        }
        let s = self.state_atomic().load(Ordering::Acquire);
        out[OFF_STATE..OFF_STATE + 4].copy_from_slice(&s.to_le_bytes());
        out
    }

    /// 写入除状态以外的全部字节，最后以 Release 顺序发布状态。
    pub fn publish(&self, local: &ShmBuf) {
        // SAFETY: 两段范围都在视图内且不与状态字段重叠；只在组件不写时调用。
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

    /// 尝试把状态从“已请求”改为“已撤销”；组件已领取时返回 `false`。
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

impl Drop for HostShm {
    fn drop(&mut self) {
        // SAFETY: view 与 handle 由 create_named 取得且有效，只在这里各释放一次。
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.view.cast::<c_void>(),
            });
            CloseHandle(self.handle);
        }
    }
}

type HookProc = unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT;
type VersionFn = unsafe extern "system" fn() -> u32;

/// 宿主加载的执行器 DLL 句柄；丢弃时调用 `FreeLibrary`。
pub struct ExecutorLibrary {
    module: HMODULE,
    hook_proc: HookProc,
    version: u32,
    message_id: u32,
}

// SAFETY: 模块句柄、函数指针与消息号在模块加载期间不变，可安全跨线程移交。
unsafe impl Send for ExecutorLibrary {}

impl ExecutorLibrary {
    /// 加载已校验 SHA-256 的执行器 DLL，解析并核对导出符号与注册消息。
    pub fn load(dll_path: &Path) -> Result<Self, String> {
        let wide = path_to_wide(dll_path);
        // SAFETY: 调用方已严格校验 dll_path 位于程序旁且 SHA-256 匹配随包清单。
        let module = unsafe { LoadLibraryW(wide.as_ptr()) };
        if module.is_null() {
            return Err(format!(
                "无法加载执行器组件：{}",
                io::Error::last_os_error()
            ));
        }
        // 下面若解析失败，把 module 放进临时 guard 确保 FreeLibrary。
        let result = (|| {
            // SAFETY: module 是刚加载的有效 DLL 句柄；符号名以 NUL 结尾。
            let raw_version = unsafe { GetProcAddress(module, VERSION_SYMBOL.as_ptr()) }
                .ok_or_else(|| "执行器组件缺少 deskrawl_executor_version 导出".to_owned())?;
            // SAFETY: 符号签名与 deskrawl-executor 的导出一致。
            let version_fn: VersionFn = unsafe { mem::transmute(raw_version) };
            // SAFETY: 无参数，只返回编译期常量版本。
            let version = unsafe { version_fn() };

            // SAFETY: 同上。
            let raw_proc = unsafe { GetProcAddress(module, HOOK_PROC_SYMBOL.as_ptr()) }
                .ok_or_else(|| "执行器组件缺少 deskrawl_executor_hook_proc 导出".to_owned())?;
            // SAFETY: 符号签名符合 HOOKPROC（GetMsgProc）。
            let hook_proc: HookProc = unsafe { mem::transmute(raw_proc) };

            let msg_name = to_wide(EXECUTOR_HOOK_MESSAGE);
            // SAFETY: msg_name 以 NUL 结尾且在调用期间有效。
            let message_id = unsafe { RegisterWindowMessageW(msg_name.as_ptr()) };
            if message_id == 0 {
                return Err(format!(
                    "RegisterWindowMessageW 失败：{}",
                    io::Error::last_os_error()
                ));
            }
            Ok((hook_proc, version, message_id))
        })();
        match result {
            Ok((hook_proc, version, message_id)) => Ok(Self {
                module,
                hook_proc,
                version,
                message_id,
            }),
            Err(err) => {
                // SAFETY: 加载成功但解析失败，立即释放引用计数。
                unsafe { FreeLibrary(module) };
                Err(err)
            }
        }
    }

    /// 组件导出的打包版本号。
    pub fn version(&self) -> u32 {
        self.version
    }

    /// 在目标窗口线程上安装 `WH_GETMESSAGE` 钩子。
    pub fn install_hook(&self, target: WindowTarget) -> Result<HookHandle, String> {
        // SAFETY: hook_proc 是本库导出的 GetMsgProc，module 是包含它的 DLL；只挂在目标窗口线程。
        let hook = unsafe {
            SetWindowsHookExW(
                WH_GETMESSAGE,
                Some(self.hook_proc),
                self.module,
                target.thread_id,
            )
        };
        if hook.is_null() {
            return Err(format!(
                "SetWindowsHookExW 失败：{}",
                io::Error::last_os_error()
            ));
        }
        Ok(HookHandle {
            hook,
            hwnd: target.hwnd,
            message_id: self.message_id,
        })
    }
}

impl Drop for ExecutorLibrary {
    fn drop(&mut self) {
        // SAFETY: module 由 LoadLibraryW 取得且只在这里释放一次。
        unsafe { FreeLibrary(self.module) };
    }
}

/// 已安装的 `WH_GETMESSAGE` 钩子；丢弃时自动调用 `UnhookWindowsHookEx`。
pub struct HookHandle {
    hook: HHOOK,
    hwnd: usize,
    message_id: u32,
}

// SAFETY: HHOOK 与 HWND 可跨线程传给 UnhookWindowsHookEx 与 PostMessageW。
unsafe impl Send for HookHandle {}

impl HookHandle {
    /// 向目标窗口投递注册消息，`lParam` 携带宿主进程编号。
    pub fn post(&self, host_pid: u32) -> Result<(), String> {
        // SAFETY: hwnd 与 message_id 由 find_window 与 RegisterWindowMessageW 取得；异步投递。
        let ok = unsafe { PostMessageW(self.hwnd as HWND, self.message_id, 0, host_pid as LPARAM) };
        if ok == 0 {
            return Err(format!("PostMessageW 失败：{}", io::Error::last_os_error()));
        }
        Ok(())
    }
}

impl Drop for HookHandle {
    fn drop(&mut self) {
        // SAFETY: hook 由 SetWindowsHookExW 返回，只移除一次。
        unsafe { UnhookWindowsHookEx(self.hook) };
    }
}

/// 标准输出不可用时（Release 构建为 windows 子系统、由控制台直接启动）附着到父进程的控制台。
/// 父进程没有控制台时什么也不做。
pub fn attach_parent_console() {
    // SAFETY: GetStdHandle 只读取进程参数块中的句柄值，没有指针参数。
    let handle = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
        return;
    }
    // SAFETY: AttachConsole 没有指针参数；失败（父进程无控制台或已附着）时返回 0，按设计忽略。
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

/// 显示一个只有“确定”按钮的错误对话框，阻塞到用户关闭。
pub fn error_box(caption: &str, text: &str) {
    let caption = to_wide(caption);
    let text = to_wide(text);
    // SAFETY: 两个指针都指向本函数持有的、以 NUL 结尾的 UTF-16 缓冲区，调用期间有效；
    // 父窗口为空表示无所有者。
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
}

/// 命名的自动复位事件，丢弃时关闭句柄。
pub struct NamedEvent(HANDLE);

impl NamedEvent {
    /// 创建（或打开已存在的）同名事件，并具有等待与置位权限。
    pub fn create(name: &str) -> io::Result<Self> {
        let name = to_wide(name);
        // SAFETY: 安全属性为空表示默认安全描述符；名称指向以 NUL 结尾的 UTF-16 缓冲区，
        // 调用期间有效。bManualReset = 0 为自动复位，bInitialState = 0 为未置位。
        let handle = unsafe { CreateEventW(ptr::null(), 0, 0, name.as_ptr()) };
        Self::checked(handle)
    }

    /// 打开已存在的同名事件，只申请置位权限。
    pub fn open(name: &str) -> io::Result<Self> {
        let name = to_wide(name);
        // SAFETY: 名称指向以 NUL 结尾的 UTF-16 缓冲区，调用期间有效；句柄不可继承。
        let handle = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
        Self::checked(handle)
    }

    fn checked(handle: HANDLE) -> io::Result<Self> {
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }

    /// 置位事件。
    pub fn set(&self) -> io::Result<()> {
        // SAFETY: self.0 是本对象持有的有效事件句柄，在 Drop 之前不会关闭。
        let ok = unsafe { SetEvent(self.0) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// 最多等待 `timeout_ms` 毫秒；事件被置位时返回 `true`，超时返回 `false`。
    pub fn wait(&self, timeout_ms: u32) -> io::Result<bool> {
        // SAFETY: self.0 是本对象持有的有效事件句柄，在 Drop 之前不会关闭。
        let result = unsafe { WaitForSingleObject(self.0, timeout_ms) };
        match result {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            WAIT_FAILED => Err(io::Error::last_os_error()),
            other => Err(io::Error::other(format!(
                "等待事件返回了意外的结果 0x{other:08X}"
            ))),
        }
    }
}

impl Drop for NamedEvent {
    fn drop(&mut self) {
        // SAFETY: self.0 是本对象独占持有的有效句柄，只在这里关闭一次。
        unsafe { CloseHandle(self.0) };
    }
}

fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(iter::once(0)).collect()
}

fn path_to_wide(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(iter::once(0))
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use deskrawl_exec_proto::{Command, Request, host_begin, host_init};

    #[test]
    fn named_event_roundtrip() {
        let name = format!("Local\\deskrawl_auto-test-{}", std::process::id());
        let owner = NamedEvent::create(&name).unwrap();
        assert!(!owner.wait(0).unwrap());
        NamedEvent::open(&name).unwrap().set().unwrap();
        assert!(owner.wait(1000).unwrap());
        assert!(!owner.wait(0).unwrap(), "自动复位事件只触发一次");
    }

    #[test]
    fn open_missing_event_fails() {
        let name = format!("Local\\deskrawl_auto-missing-{}", std::process::id());
        assert!(NamedEvent::open(&name).is_err());
    }

    #[test]
    fn host_shm_rejects_already_exists_and_roundtrips() {
        let name = format!("Local\\deskrawl_auto.exec-test-{}", std::process::id());
        let shm = HostShm::create_named(&name).unwrap();
        assert!(
            HostShm::create_named(&name).is_err(),
            "同名共享内存已存在时应拒绝"
        );
        let mut local = [0u8; SHM_SIZE];
        host_init(&mut local, std::process::id());
        let req = Request {
            command: Command::Probe,
            adapter_digest: [0; 32],
            expected_signature: 0,
            deadline_ms: monotonic_ms() + 10_000,
        };
        host_begin(&mut local, &req).unwrap();
        shm.publish(&local);
        assert_eq!(shm.state(), State::Requested.code());
        assert_eq!(shm.snapshot(), local);
        assert!(shm.cancel());
        assert_eq!(shm.state(), State::Cancelled.code());
        assert!(!shm.cancel(), "已撤销不能再次撤销");
    }

    #[test]
    fn module_present_checks_current_process() {
        let pid = std::process::id();
        assert!(module_present(pid, "kernel32.dll").unwrap());
        assert!(!module_present(pid, "definitely_not_loaded_xyz.dll").unwrap());
    }

    #[test]
    fn monotonic_ms_is_non_zero_and_non_decreasing() {
        let a = monotonic_ms();
        let b = monotonic_ms();
        assert!(a > 0);
        assert!(b >= a);
    }
}
