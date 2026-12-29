//! 本 crate 中唯一调用 Win32 API 与 IL2CPP 导出的模块。
//!
//! - `DllMain` 只对 `DLL_PROCESS_ATTACH` 调用 `DisableThreadLibraryCalls`；
//! - 导出 `deskrawl_executor_hook_proc`（`WH_GETMESSAGE` 的 `GetMsgProc`）与 `deskrawl_executor_version`；
//! - 共享内存只读写映射宿主创建的 `Local\deskrawl_auto.executor.<宿主进程编号>`；
//! - IL2CPP 只经 `GameAssembly.dll` 的公开导出与字段句柄访问；数组元素仅在核对数组头与元素步长后读取。
//!
//! 不创建线程，不写游戏内存，不修改游戏文件、注册表或 PlayerPrefs。
#![allow(unsafe_code)]

#[cfg(not(all(windows, target_arch = "x86_64")))]
compile_error!("deskrawl-executor 仅支持 Windows x86_64");

use std::ffi::{CStr, CString, c_char, c_void};
use std::iter;
use std::mem;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};

use std::sync::{Mutex, Once, OnceLock, TryLockError};
use std::time::{Instant, UNIX_EPOCH};

use deskrawl_exec_proto::layout::{OFF_HOST_PID, OFF_STATE};
use deskrawl_exec_proto::{SHM_SIZE, ShmBuf, State};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, GetLastError, HANDLE, HINSTANCE, HMODULE, HWND, LPARAM,
    LRESULT, STILL_ACTIVE, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::{
    DisableThreadLibraryCalls, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_PIN, GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW,
    GetProcAddress,
};
use windows_sys::Win32::System::Memory::{
    FILE_MAP_READ, FILE_MAP_WRITE, MEM_COMMIT, MEM_IMAGE, MEM_PRIVATE, MEMORY_BASIC_INFORMATION,
    MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW, PAGE_EXECUTE, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS, PAGE_READONLY,
    PAGE_READWRITE, PAGE_WRITECOPY, UnmapViewOfFile, VirtualQuery,
};

fn safe_read_mbi(addr: usize) -> Option<MEMORY_BASIC_INFORMATION> {
    if !(0x10000..0x0000_8000_0000_0000usize).contains(&addr) {
        return None;
    }
    // SAFETY: mbi 为全整数/指针 C 布局结构体，全零是合法初始位模式。
    let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { mem::zeroed() };
    // SAFETY: mbi 为有效可写局部结构体；VirtualQuery 仅查询属性不访问目标内容。
    let n = unsafe {
        VirtualQuery(
            addr as *const c_void,
            &mut mbi,
            mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    if n == 0 || mbi.State != MEM_COMMIT || mbi.Protect & (PAGE_GUARD | PAGE_NOACCESS) != 0 {
        return None;
    }
    if mbi.Protect
        & (PAGE_READONLY
            | PAGE_READWRITE
            | PAGE_WRITECOPY
            | PAGE_EXECUTE_READ
            | PAGE_EXECUTE_READWRITE
            | PAGE_EXECUTE_WRITECOPY)
        == 0
    {
        return None;
    }
    Some(mbi)
}

fn safe_read_bytes<const N: usize>(addr: usize) -> Option<[u8; N]> {
    let mbi = safe_read_mbi(addr)?;
    let end = (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize);
    if end < addr.checked_add(N)? {
        return None;
    }
    let mut out = [0u8; N];
    // SAFETY: 已核实 [addr, addr + N) 位于已提交可读区域内部，按字节拷贝无对齐假设。
    unsafe { ptr::copy_nonoverlapping(addr as *const u8, out.as_mut_ptr(), N) };
    Some(out)
}

fn safe_read_u64(addr: usize) -> Option<usize> {
    safe_read_bytes::<8>(addr).map(|b| u64::from_le_bytes(b) as usize)
}

fn safe_read_i32(addr: usize) -> Option<i32> {
    safe_read_bytes::<4>(addr).map(i32::from_le_bytes)
}

fn safe_read_u8(addr: usize) -> Option<u8> {
    safe_read_bytes::<1>(addr).map(|b| b[0])
}
use windows_sys::Win32::System::ProcessStatus::{K32GetModuleInformation, MODULEINFO};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::SystemServices::{DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, GetExitCodeProcess, OpenProcess,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, EnumWindows, GW_OWNER, GetClassNameW, GetWindow, GetWindowThreadProcessId,
    IsWindowVisible, MSG, PM_REMOVE, RegisterWindowMessageW, WM_NULL,
};
use windows_sys::core::BOOL;

use crate::bridge::{
    self, Action3Layout, BridgeListingData, KIND_AUCTION_LIST, KIND_AUCTION_UPLOAD, KIND_CUBE,
    MAX_PRED_UNITS,
};
use crate::handler::{COMPONENT_VERSION, HandleReport, handle_request};
use crate::runtime::{
    Arg, ClassHandle, DelegateRef, FieldHandle, Il2cppRuntime, InvokeResult, ManagedObject,
    MethodHandle, MethodInfo, ModuleInfo, ObjectHandle, Platform, ReturnKind, StaticFieldRead,
    Value,
};
use crate::state::{ExecutorState, ReentryFlag};
use crate::{GAME_ASSEMBLY_MODULE, HOOK_MESSAGE_NAME, shm_name};

/// 处理期间再进入的回调直接放行。
static REENTRY: ReentryFlag = ReentryFlag::new();
/// 当前会话：宿主进程编号、共享内存映射、组件状态与运行时缓存。
static SESSION: Mutex<Option<Session>> = Mutex::new(None);
/// 注册消息号；0 表示尚未注册成功。
static MESSAGE_ID: AtomicU32 = AtomicU32::new(0);
/// 只设置一次的静默 panic 钩子。
static QUIET_PANICS: Once = Once::new();
/// 高精度时钟的起点。
static CLOCK_START: OnceLock<Instant> = OnceLock::new();

/// DLL 入口。加载器锁下尽量不做工作：附加时关闭线程通知，动态卸载时安全释放共享内存映射。
#[unsafe(no_mangle)]
#[allow(non_snake_case)]
pub extern "system" fn DllMain(module: HINSTANCE, reason: u32, reserved: *mut c_void) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        // SAFETY: module 是加载器传入的本模块句柄；DisableThreadLibraryCalls 在 DllMain 中调用是
        // 文档允许的，不获取其他锁。失败只意味着仍会收到线程通知，按设计忽略。
        unsafe { DisableThreadLibraryCalls(module as HMODULE) };
    } else if reason == DLL_PROCESS_DETACH && reserved.is_null() {
        // 仅在动态卸载（reserved 为空）时尝试释放共享内存视图与句柄；使用 try_lock 避免在
        // 加载器锁下阻塞，并捕获任何 panic 防止跨越 FFI 边界。
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let dropped = match SESSION.try_lock() {
                Ok(mut guard) => guard.take(),
                Err(TryLockError::Poisoned(p)) => p.into_inner().take(),
                Err(TryLockError::WouldBlock) => None,
            };
            drop(dropped);
        }));
    }
    1
}

/// 组件版本（`major<<16 | minor<<8 | patch`），宿主加载后核对。
#[unsafe(no_mangle)]
pub extern "system" fn deskrawl_executor_version() -> u32 {
    COMPONENT_VERSION.to_u32()
}

/// `WH_GETMESSAGE` 钩子回调（`GetMsgProc`）。
///
/// 只处理 `PM_REMOVE` 取出的本组件注册消息：把消息改成 `WM_NULL` 后处理共享内存中的请求；
/// 其他消息与 `code < 0` 一律原样交给下一个钩子。任何 panic 都在这里被截住，不跨越 FFI 边界。
#[unsafe(no_mangle)]
pub extern "system" fn deskrawl_executor_hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 && wparam == PM_REMOVE as usize && lparam != 0 {
        let _ = catch_unwind(AssertUnwindSafe(|| on_message(lparam)));
    }
    // SAFETY: CallNextHookEx 的第一个参数会被忽略，可以为空；其余参数原样转交。
    unsafe { CallNextHookEx(ptr::null_mut(), code, wparam, lparam) }
}

fn message_id() -> Option<u32> {
    let cached = MESSAGE_ID.load(Ordering::Relaxed);
    if cached != 0 {
        return Some(cached);
    }
    let name = to_wide(HOOK_MESSAGE_NAME);
    // SAFETY: name 是本函数持有的以 NUL 结尾的 UTF-16 缓冲区，调用期间有效。
    let id = unsafe { RegisterWindowMessageW(name.as_ptr()) };
    if id == 0 {
        return None;
    }
    MESSAGE_ID.store(id, Ordering::Relaxed);
    Some(id)
}

fn on_message(lparam: LPARAM) {
    let Some(id) = message_id() else {
        return;
    };
    // SAFETY: WH_GETMESSAGE 回调的 lParam 指向系统传入的 MSG，回调返回前有效且可写（文档允许修改）。
    let msg = unsafe { &mut *(lparam as *mut MSG) };
    if msg.message != id {
        return;
    }
    // 改成 WM_NULL，游戏的窗口过程只会看到一条空消息（即使重入也先吞掉注册消息）。
    msg.message = WM_NULL;
    // 嵌套进入时不再处理：外层处理结束前不碰共享内存与运行时。
    let Some(_token) = REENTRY.try_enter() else {
        return;
    };
    let Ok(host_pid) = u32::try_from(msg.lParam) else {
        return;
    };
    if host_pid == 0 {
        return;
    }
    // 组件自己的 std 有独立的 panic 钩子；静默它，避免 panic 文本经标准错误进入游戏日志。
    QUIET_PANICS.call_once(|| std::panic::set_hook(Box::new(|_| {})));
    process(host_pid);
}

fn pid_alive(pid: u32) -> bool {
    // SAFETY: 只申请 PROCESS_QUERY_LIMITED_INFORMATION 查询进程退出码，不修改目标进程。
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        // SAFETY: 读取刚失败的 Win32 错误码；因权限拒绝无法打开时保守视为仍在运行，防跨完整性级别会话劫持。
        return unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
    }
    let mut code = 0u32;
    // SAFETY: handle 有效且在本函数内关闭，code 指向局部变量。
    let ok = unsafe { GetExitCodeProcess(handle, &mut code) };
    // SAFETY: handle 由上方 OpenProcess 返回，只关闭一次。
    unsafe { CloseHandle(handle) };
    ok != 0 && code == STILL_ACTIVE as u32
}

fn process(host_pid: u32) {
    let mut guard = match SESSION.try_lock() {
        Ok(g) => g,
        // 上次处理 panic 过：状态由 handle_request 自己保证一致，继续使用。
        Err(TryLockError::Poisoned(p)) => p.into_inner(),
        Err(TryLockError::WouldBlock) => return,
    };
    if let Some(active_pid) = guard.as_ref().map(|s| s.host_pid)
        && active_pid != host_pid
    {
        // 当前宿主仍在运行时，绝不被陌生 lParam 顶掉会话或重置序号，防止本地会话劫持与 DoS。
        if pid_alive(active_pid) {
            return;
        }
        *guard = None;
    }
    if guard.is_none() {
        match SharedView::open(host_pid) {
            Ok(view) => {
                *guard = Some(Session {
                    host_pid,
                    view,
                    state: ExecutorState::new(),
                    runtime: ProcessRuntime::new(),
                });
            }
            Err(_) => return,
        }
    }
    let release = match guard.as_mut() {
        Some(session) => session.run(),
        None => false,
    };
    if release {
        // Unload（或共享内存不再可信）：丢弃会话即解除映射、清空缓存。
        *guard = None;
    }
}

struct Session {
    host_pid: u32,
    view: SharedView,
    state: ExecutorState,
    runtime: ProcessRuntime,
}

impl Session {
    /// 处理一次请求；返回是否应释放会话。
    fn run(&mut self) -> bool {
        // 先用原子比较交换把“已请求”改成“执行中”：宿主同时撤销时只有一方成功，
        // 撤销成功则组件不执行；领取成功后宿主按协议不再写共享内存。
        if !self.view.try_claim() {
            return false;
        }
        // RAII 守卫：若 publish 前任何路径发生 panic，自动释放 Executing 状态避免共享内存永久卡死。
        struct ClaimGuard<'a> {
            view: &'a SharedView,
            armed: bool,
        }
        impl Drop for ClaimGuard<'_> {
            fn drop(&mut self) {
                if self.armed {
                    self.view.release_claim();
                }
            }
        }
        let mut claim = ClaimGuard {
            view: &self.view,
            armed: true,
        };
        let mut local: ShmBuf = [0u8; SHM_SIZE];
        claim.view.copy_out(&mut local);
        // 核对共享内存头部的 host_pid 与本会话绑定的宿主 PID 一致。
        let claimed_pid = u32::from_le_bytes([
            local[OFF_HOST_PID],
            local[OFF_HOST_PID + 1],
            local[OFF_HOST_PID + 2],
            local[OFF_HOST_PID + 3],
        ]);
        if claimed_pid != self.host_pid {
            return false;
        }
        // 本地副本恢复为“已请求”，由 handle_request 按 proto 的状态转换再领取并校验一次。
        local[OFF_STATE..OFF_STATE + 4].copy_from_slice(&State::Requested.code().to_le_bytes());
        let report = handle_request(
            &mut local,
            &mut self.runtime,
            &ProcessPlatform,
            &mut self.state,
        );
        match report {
            HandleReport::Responded { unload, .. } => {
                claim.armed = false;
                claim.view.publish(&local);
                unload
            }
            HandleReport::Skipped(_) => false,
            HandleReport::RespondFailed(_) => true,
        }
    }
}

/// 宿主创建的共享内存的读写视图。
struct SharedView {
    handle: HANDLE,
    view: *mut u8,
}

// SAFETY: 视图指针与句柄只在持有 SESSION 互斥锁时使用；映射在进程内任何线程都有效。
unsafe impl Send for SharedView {}

impl SharedView {
    fn open(host_pid: u32) -> Result<Self, u32> {
        let name = to_wide(&shm_name(host_pid));
        // SAFETY: name 是以 NUL 结尾的 UTF-16 缓冲区；只申请读写映射权限，句柄不可继承。
        let handle = unsafe { OpenFileMappingW(FILE_MAP_READ | FILE_MAP_WRITE, 0, name.as_ptr()) };
        if handle.is_null() {
            // SAFETY: 无参数，读取本线程的最后错误码。
            return Err(unsafe { GetLastError() });
        }
        // SAFETY: handle 是刚打开的有效映射句柄；映射长度为协议固定的 SHM_SIZE。
        let view = unsafe { MapViewOfFile(handle, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, SHM_SIZE) };
        if view.Value.is_null() {
            // SAFETY: 无参数，读取本线程的最后错误码。
            let err = unsafe { GetLastError() };
            // SAFETY: handle 有效且只在这里关闭一次。
            unsafe { CloseHandle(handle) };
            return Err(err);
        }
        let out = Self {
            handle,
            view: view.Value.cast::<u8>(),
        };
        // 宿主创建的映射小于协议长度时，后面的读写会越过视图：先确认整段已提交。
        if region_len(out.view.cast_const()) < SHM_SIZE {
            return Err(0);
        }
        Ok(out)
    }

    fn state(&self) -> &AtomicU32 {
        // SAFETY: 视图按页对齐、长度至少 SHM_SIZE（open 已核对），OFF_STATE 是 4 的倍数，
        // 因此该地址对 AtomicU32 对齐且在视图内；宿主进程对该字段同样只做 32 位原子访问。
        unsafe { &*self.view.add(OFF_STATE).cast::<AtomicU32>() }
    }

    fn try_claim(&self) -> bool {
        self.state()
            .compare_exchange(
                State::Requested.code(),
                State::Executing.code(),
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    fn release_claim(&self) {
        let _ = self.state().compare_exchange(
            State::Executing.code(),
            State::Requested.code(),
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    /// 分段读取共享内存，避开 `OFF_STATE` 改用原子 Acquire 加载，消除与宿主撤销 CAS 的数据竞争。
    fn copy_out(&self, local: &mut ShmBuf) {
        // SAFETY: 两段范围都在视图内且与状态字段不重叠；状态字段单独通过 AtomicU32::load(Acquire) 读取。
        unsafe {
            ptr::copy_nonoverlapping(self.view.cast_const(), local.as_mut_ptr(), OFF_STATE);
            ptr::copy_nonoverlapping(
                self.view.add(OFF_STATE + 4).cast_const(),
                local.as_mut_ptr().add(OFF_STATE + 4),
                SHM_SIZE - OFF_STATE - 4,
            );
        }
        let state = self.state().load(Ordering::Acquire);
        local[OFF_STATE..OFF_STATE + 4].copy_from_slice(&state.to_le_bytes());
    }

    /// 写回除状态以外的全部字节，最后以 Release 顺序发布状态，宿主看到“完成”时响应一定已完整。
    fn publish(&self, local: &ShmBuf) {
        // SAFETY: 两段范围都在视图内且与状态字段不重叠；领取期间宿主不写共享内存。
        unsafe {
            ptr::copy_nonoverlapping(local.as_ptr(), self.view, OFF_STATE);
            ptr::copy_nonoverlapping(
                local.as_ptr().add(OFF_STATE + 4),
                self.view.add(OFF_STATE + 4),
                SHM_SIZE - OFF_STATE - 4,
            );
        }
        let mut state = [0u8; 4];
        state.copy_from_slice(&local[OFF_STATE..OFF_STATE + 4]);
        self.state()
            .store(u32::from_le_bytes(state), Ordering::Release);
    }
}

impl Drop for SharedView {
    fn drop(&mut self) {
        // SAFETY: view 与 handle 由 open 取得且有效，只在这里各释放一次。
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.view.cast::<c_void>(),
            });
            CloseHandle(self.handle);
        }
    }
}

/// `address` 所在已提交可读区域从 `address` 起的可访问长度；不可访问时为 0。
fn region_len(address: *const u8) -> usize {
    let Some(info) = safe_read_mbi(address as usize) else {
        return 0;
    };
    let end = (info.BaseAddress as usize).saturating_add(info.RegionSize);
    end.saturating_sub(address as usize)
}

/// Win32 实现的 [`Platform`]。
struct ProcessPlatform;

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
    thread: Option<u32>,
    fallback: Option<u32>,
}

unsafe extern "system" fn find_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: lparam 是 window_thread_id 传入的 WindowSearch 指针，EnumWindows 返回前一直有效，
        // 且只在本线程同步访问。
        let search = unsafe { &mut *(lparam as *mut WindowSearch) };
        let mut pid = 0u32;
        // SAFETY: hwnd 由 EnumWindows 提供；pid 指向本函数的局部变量。
        let tid = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid != search.pid || tid == 0 {
            return 1;
        }
        // SAFETY: hwnd 由 EnumWindows 提供，两个查询都只读窗口属性。
        let visible = unsafe { IsWindowVisible(hwnd) } != 0;
        // SAFETY: 同上。
        let owned = !unsafe { GetWindow(hwnd, GW_OWNER) }.is_null();
        if !owned {
            if visible {
                search.thread = Some(tid);
                // 返回 0 停止枚举：取第一个可见、无所有者的顶层窗口。
                return 0;
            }
            if search.fallback.is_none() && is_unity_main_window(hwnd) {
                search.fallback = Some(tid);
            }
        }
        1
    }))
    .unwrap_or(0)
}

impl Platform for ProcessPlatform {
    fn current_thread_id(&self) -> u32 {
        // SAFETY: 无参数。
        unsafe { GetCurrentThreadId() }
    }

    fn window_thread_id(&self) -> Option<u32> {
        let mut search = WindowSearch {
            // SAFETY: 无参数。
            pid: unsafe { GetCurrentProcessId() },
            thread: None,
            fallback: None,
        };
        // SAFETY: 回调签名符合 WNDENUMPROC；lparam 指向本函数的局部变量，EnumWindows 同步返回。
        // 回调提前停止时返回值为 0，按设计忽略。
        unsafe {
            EnumWindows(
                Some(find_window_proc),
                &mut search as *mut WindowSearch as LPARAM,
            )
        };
        search.thread.or(search.fallback)
    }

    fn monotonic_ms(&self) -> u64 {
        // 系统范围的开机毫秒数：宿主与游戏两个进程读到的是同一个时钟。
        // SAFETY: 无参数。
        unsafe { GetTickCount64() }
    }

    fn monotonic_us(&self) -> u64 {
        let start = CLOCK_START.get_or_init(Instant::now);
        u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX)
    }

    fn game_assembly(&self) -> Option<ModuleInfo> {
        let module = game_assembly_handle()?;
        let mut buf = vec![0u16; 32 * 1024];
        // SAFETY: module 是本进程已加载模块的句柄；buf 长度如实传入。
        let len = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) };
        let len = len as usize;
        if len == 0 || len >= buf.len() {
            return None;
        }
        let path = PathBuf::from(String::from_utf16(&buf[..len]).ok()?);
        let meta = std::fs::metadata(&path).ok()?;
        let modified = meta.modified().ok()?;
        let mtime_unix = match modified.duration_since(UNIX_EPOCH) {
            Ok(d) => i64::try_from(d.as_secs()).ok()?,
            Err(e) => -i64::try_from(e.duration().as_secs()).ok()?,
        };
        Some(ModuleInfo {
            base: module as usize,
            path,
            size: meta.len(),
            mtime_unix,
        })
    }
}

fn game_assembly_handle() -> Option<HMODULE> {
    let name = to_wide(GAME_ASSEMBLY_MODULE);
    // SAFETY: name 是以 NUL 结尾的 UTF-16 缓冲区；GetModuleHandleW 不增加引用计数，
    // GameAssembly.dll 在游戏进程存续期间不会卸载。
    let module = unsafe { GetModuleHandleW(name.as_ptr()) };
    (!module.is_null()).then_some(module)
}

/// 声明 IL2CPP 导出，并在加载时逐个按名称解析；缺少的导出为 `None`，只影响用到它的操作。
macro_rules! il2cpp_exports {
    ($( $name:ident : fn($($arg:ty),*) -> $ret:ty; )*) => {
        #[allow(non_snake_case)]
        #[derive(Clone, Copy)]
        struct Exports {
            $( $name: Option<unsafe extern "C" fn($($arg),*) -> $ret>, )*
        }

        impl Exports {
            fn load(module: HMODULE) -> Self {
                Self {
                    $( $name: {
                        let symbol = concat!(stringify!($name), "\0");
                        // SAFETY: module 是已加载的 GameAssembly.dll；symbol 以 NUL 结尾。
                        let proc = unsafe { GetProcAddress(module, symbol.as_ptr()) };
                        // SAFETY: 导出的签名按 IL2CPP 公开头文件 il2cpp-api-functions.h 声明；
                        // x64 上 "C" 与 "system" 调用约定相同，函数指针之间按位转换。
                        proc.map(|f| unsafe {
                            mem::transmute::<
                                unsafe extern "system" fn() -> isize,
                                unsafe extern "C" fn($($arg),*) -> $ret,
                            >(f)
                        })
                    }, )*
                }
            }
        }
    };
}

type Ptr = *mut c_void;
type CPtr = *const c_void;

il2cpp_exports! {
    il2cpp_domain_get: fn() -> Ptr;
    il2cpp_domain_get_assemblies: fn(CPtr, *mut usize) -> *const CPtr;
    il2cpp_assembly_get_image: fn(CPtr) -> CPtr;
    il2cpp_image_get_name: fn(CPtr) -> *const c_char;
    il2cpp_class_from_name: fn(CPtr, *const c_char, *const c_char) -> Ptr;
    il2cpp_class_get_methods: fn(Ptr, *mut Ptr) -> CPtr;
    il2cpp_class_is_valuetype: fn(CPtr) -> u8;
    il2cpp_class_is_enum: fn(CPtr) -> u8;
    il2cpp_class_enum_basetype: fn(CPtr) -> CPtr;
    il2cpp_class_is_subclass_of: fn(Ptr, Ptr, u8) -> u8;
    il2cpp_class_from_type: fn(CPtr) -> Ptr;
    il2cpp_method_get_class: fn(CPtr) -> Ptr;
    il2cpp_method_get_token: fn(CPtr) -> u32;
    il2cpp_method_get_param_count: fn(CPtr) -> u32;
    il2cpp_method_get_param: fn(CPtr, u32) -> CPtr;
    il2cpp_method_get_return_type: fn(CPtr) -> CPtr;
    il2cpp_method_get_flags: fn(CPtr, *mut u32) -> u32;
    il2cpp_type_get_name: fn(CPtr) -> *mut c_char;
    il2cpp_free: fn(Ptr) -> ();
    il2cpp_class_get_field_from_name: fn(Ptr, *const c_char) -> Ptr;
    il2cpp_field_get_flags: fn(Ptr) -> i32;
    il2cpp_field_get_type: fn(Ptr) -> CPtr;
    il2cpp_field_static_get_value: fn(Ptr, Ptr) -> ();
    il2cpp_field_get_value: fn(Ptr, Ptr, Ptr) -> ();
    il2cpp_class_get_fields: fn(Ptr, *mut Ptr) -> Ptr;
    il2cpp_field_get_offset: fn(Ptr) -> usize;
    il2cpp_type_get_type: fn(CPtr) -> i32;
    il2cpp_object_get_class: fn(Ptr) -> Ptr;
    il2cpp_runtime_invoke: fn(CPtr, Ptr, *mut Ptr, *mut Ptr) -> Ptr;
    il2cpp_object_unbox: fn(Ptr) -> Ptr;
    il2cpp_format_exception: fn(CPtr, *mut c_char, i32) -> ();
    il2cpp_is_vm_thread: fn(Ptr) -> u8;
    il2cpp_thread_current: fn() -> Ptr;
    il2cpp_string_new: fn(*const c_char) -> Ptr;
    il2cpp_array_length: fn(Ptr) -> u32;
    il2cpp_offset_of_array_length_in_array_object_header: fn() -> u32;
    il2cpp_array_element_size: fn(CPtr) -> i32;
    il2cpp_array_new: fn(Ptr, usize) -> Ptr;
    il2cpp_object_new: fn(Ptr) -> Ptr;
    il2cpp_gchandle_new: fn(Ptr, u8) -> usize;
    il2cpp_gchandle_free: fn(usize) -> ();
    il2cpp_class_get_element_class: fn(Ptr) -> Ptr;
    il2cpp_string_length: fn(CPtr) -> i32;
    il2cpp_string_chars: fn(CPtr) -> *const u16;
    il2cpp_string_new_len: fn(*const c_char, u32) -> Ptr;
}

/// ECMA-335 `MethodAttributes.Static`。
const METHOD_ATTRIBUTE_STATIC: u32 = 0x0010;
/// ECMA-335 `FieldAttributes.Static`。
const FIELD_ATTRIBUTE_STATIC: i32 = 0x0010;
/// ECMA-335 `ELEMENT_TYPE_BOOLEAN`（`il2cpp_type_get_type` 的返回值）。
const ELEMENT_TYPE_BOOLEAN: i32 = 0x02;
/// ECMA-335 `ELEMENT_TYPE_I4`。
const ELEMENT_TYPE_I4: i32 = 0x08;
/// `List<T>` 长度与数组元素读取的安全上限。
const MAX_ARRAY_LEN: u32 = 65_536;
/// 类字段迭代的安全上限，防止损坏的元数据造成死循环。
const MAX_CLASS_FIELDS: usize = 512;
/// `ArmManaged` 参数槽：先全部填充到定容 Vec 再生成参数指针数组，避免重分配导致指针悬空。
enum ParamSlot {
    I32(i32),
    Bool(u8),
}
/// ECMA-335 `ELEMENT_TYPE_U4`。
const ELEMENT_TYPE_U4: i32 = 0x09;
/// Unity 引擎对象所在的映像、命名空间、类型与原生指针字段（Unity 公开 API 结构，不是游戏数据）。
const UNITY_OBJECT: (&str, &str, &str) = ("UnityEngine.CoreModule.dll", "UnityEngine", "Object");
const UNITY_NATIVE_PTR_FIELD: &str = "m_CachedPtr";
/// 托管异常文本缓冲区字节数。
const EXCEPTION_BUF: usize = 1024;

/// 经 IL2CPP 导出实现的 [`Il2cppRuntime`]。只缓存导出与运行时元数据指针，从不缓存托管对象。
struct ProcessRuntime {
    exports: Option<Exports>,
    unity_object: Option<(Ptr, Ptr)>,
}

// SAFETY: 只保存函数指针与运行时元数据指针（进程存续期间有效），只在持有 SESSION 锁时于主线程使用。
unsafe impl Send for ProcessRuntime {}

impl ProcessRuntime {
    fn new() -> Self {
        Self {
            exports: None,
            unity_object: None,
        }
    }

    fn exports(&mut self) -> Option<&Exports> {
        if self.exports.is_none() {
            self.exports = Some(Exports::load(game_assembly_handle()?));
        }
        self.exports.as_ref()
    }

    fn type_name(&mut self, ty: CPtr) -> Option<String> {
        if ty.is_null() {
            return None;
        }
        let ex = self.exports()?;
        let (get_name, free) = (ex.il2cpp_type_get_name?, ex.il2cpp_free?);
        // SAFETY: ty 是运行时返回的有效类型指针；返回的字符串由运行时分配，读取后用 il2cpp_free 释放。
        unsafe {
            let raw = get_name(ty);
            if raw.is_null() {
                return None;
            }
            let name = CStr::from_ptr(raw).to_str().ok().map(str::to_owned);
            free(raw.cast::<c_void>());
            name
        }
    }

    /// `UnityEngine.Object` 类与其原生指针字段（运行时元数据，缓存）。
    fn unity_object(&mut self) -> Option<(Ptr, Ptr)> {
        if let Some(v) = self.unity_object {
            return Some(v);
        }
        let (image, ns, name) = UNITY_OBJECT;
        let class = self.resolve_class(image, ns, name)?.0 as Ptr;
        let field_name = CString::new(UNITY_NATIVE_PTR_FIELD).ok()?;
        let get_field = self.exports()?.il2cpp_class_get_field_from_name?;
        // SAFETY: class 是运行时返回的有效类指针，field_name 以 NUL 结尾。
        let field = unsafe { get_field(class, field_name.as_ptr()) };
        if field.is_null() {
            return None;
        }
        self.unity_object = Some((class, field));
        Some((class, field))
    }

    /// 对象的原生对象是否存活：只对 `UnityEngine.Object` 的子类有意义，其他托管对象视为存活。
    fn alive(&mut self, field_class: Ptr, object: Ptr) -> bool {
        let Some((unity_class, cached_ptr)) = self.unity_object() else {
            return false;
        };
        let Some(ex) = self.exports() else {
            return false;
        };
        let (Some(is_subclass), Some(get_value)) =
            (ex.il2cpp_class_is_subclass_of, ex.il2cpp_field_get_value)
        else {
            return false;
        };
        // SAFETY: 两个类指针都由运行时返回；最后一个参数为 false（不检查接口）。
        let unity =
            field_class == unity_class || unsafe { is_subclass(field_class, unity_class, 0) } != 0;
        if !unity {
            return true;
        }
        let mut native: usize = 0;
        // SAFETY: object 是该字段声明类型（UnityEngine.Object 的子类）的非空实例，cached_ptr 是
        // UnityEngine.Object 的指针大小实例字段；运行时把字段值写入 native（usize，大小一致）。
        unsafe {
            get_value(
                object,
                cached_ptr,
                (&mut native as *mut usize).cast::<c_void>(),
            )
        };
        native != 0
    }

    fn field_flags_of(&mut self, field: Ptr) -> Option<i32> {
        if field.is_null() {
            return None;
        }
        let f = self.exports()?.il2cpp_field_get_flags?;
        // SAFETY: field 非空且来自 IL2CPP 字段查询导出。
        Some(unsafe { f(field) })
    }

    fn field_type_name_of(&mut self, field: Ptr) -> Option<String> {
        if field.is_null() {
            return None;
        }
        let ty = self.exports()?.il2cpp_field_get_type?;
        // SAFETY: field 非空；返回的类型指针非空时交 type_name 处理。
        let t = unsafe { ty(field) };
        self.type_name(t)
    }

    fn field_is_valuetype_ptr(&mut self, field: Ptr) -> bool {
        let Some(ex) = self.exports() else {
            return true;
        };
        let (Some(get_type), Some(from_type), Some(is_vt)) = (
            ex.il2cpp_field_get_type,
            ex.il2cpp_class_from_type,
            ex.il2cpp_class_is_valuetype,
        ) else {
            return true;
        };
        // SAFETY: field 非空来自运行时；依次查询字段类型与底层类。
        unsafe {
            let ty = get_type(field);
            if ty.is_null() {
                return true;
            }
            let cls = from_type(ty);
            !cls.is_null() && is_vt(cls) != 0
        }
    }

    /// 按类迭代自身声明字段，收集满足谓词的字段（最多 MAX_CLASS_FIELDS 个）。
    fn find_fields_where(&mut self, class: Ptr, mut pred: impl FnMut(Ptr) -> bool) -> Vec<Ptr> {
        let ex = match self.exports() {
            Some(e) => *e,
            None => return Vec::new(),
        };
        find_fields_where_raw(&ex, class, &mut pred)
    }
}

fn find_fields_where_raw(ex: &Exports, class: Ptr, pred: &mut dyn FnMut(Ptr) -> bool) -> Vec<Ptr> {
    let mut out = Vec::new();
    if class.is_null() {
        return out;
    }
    let Some(get_fields) = ex.il2cpp_class_get_fields else {
        return out;
    };
    let mut iter: Ptr = ptr::null_mut();
    // SAFETY: class 非空为运行时类指针；返回字段指针只传给运行时查询导出。
    unsafe {
        for _ in 0..MAX_CLASS_FIELDS {
            let f = get_fields(class, &mut iter);
            if f.is_null() {
                break;
            }
            if pred(f) {
                out.push(f);
            }
        }
    }
    out
}

fn self_field_is_static_raw(ex: &Exports, field: Ptr) -> bool {
    let Some(flags_fn) = ex.il2cpp_field_get_flags else {
        return true;
    };
    // SAFETY: field 来自运行时字段迭代器，非空有效。
    unsafe { flags_fn(field) & FIELD_ATTRIBUTE_STATIC != 0 }
}

fn field_is_i32_or_enum_raw(ex: &Exports, field: Ptr) -> bool {
    let (Some(get_type), Some(type_kind)) = (ex.il2cpp_field_get_type, ex.il2cpp_type_get_type)
    else {
        return false;
    };
    // SAFETY: field 非空且来自已核对的字段句柄；仅查询类型元数据。
    unsafe {
        let ty = get_type(field);
        if ty.is_null() {
            return false;
        }
        let kind = type_kind(ty);
        if kind == ELEMENT_TYPE_I4 || kind == ELEMENT_TYPE_U4 {
            return true;
        }
        let (Some(from_type), Some(is_enum), Some(enum_base)) = (
            ex.il2cpp_class_from_type,
            ex.il2cpp_class_is_enum,
            ex.il2cpp_class_enum_basetype,
        ) else {
            return false;
        };
        let cls = from_type(ty);
        if cls.is_null() || is_enum(cls) == 0 {
            return false;
        }
        let base = enum_base(cls);
        !base.is_null() && matches!(type_kind(base), ELEMENT_TYPE_I4 | ELEMENT_TYPE_U4)
    }
}

impl Il2cppRuntime for ProcessRuntime {
    fn resolve_class(&mut self, image: &str, namespace: &str, name: &str) -> Option<ClassHandle> {
        let ns = CString::new(namespace).ok()?;
        let cname = CString::new(name).ok()?;
        let ex = self.exports()?;
        let domain_get = ex.il2cpp_domain_get?;
        let assemblies = ex.il2cpp_domain_get_assemblies?;
        let get_image = ex.il2cpp_assembly_get_image?;
        let image_name = ex.il2cpp_image_get_name?;
        let from_name = ex.il2cpp_class_from_name?;
        // SAFETY: 以下调用都只传入运行时返回的指针或本函数持有的 C 字符串；程序集数组由运行时
        // 拥有，长度由 count 给出，只在本函数内读取。
        unsafe {
            let domain = domain_get();
            if domain.is_null() {
                return None;
            }
            let mut count = 0usize;
            let list = assemblies(domain, &mut count);
            if list.is_null() {
                return None;
            }
            for i in 0..count {
                let assembly = *list.add(i);
                if assembly.is_null() {
                    continue;
                }
                let img = get_image(assembly);
                if img.is_null() {
                    continue;
                }
                let n = image_name(img);
                if n.is_null() || CStr::from_ptr(n).to_bytes() != image.as_bytes() {
                    continue;
                }
                let class = from_name(img, ns.as_ptr(), cname.as_ptr());
                return (!class.is_null()).then_some(ClassHandle(class as usize));
            }
        }
        None
    }

    fn find_method_by_token(&mut self, class: ClassHandle, token: u32) -> Option<MethodInfo> {
        let ex = self.exports()?;
        let get_methods = ex.il2cpp_class_get_methods?;
        let get_token = ex.il2cpp_method_get_token?;
        let param_count = ex.il2cpp_method_get_param_count?;
        let get_param = ex.il2cpp_method_get_param?;
        let get_return = ex.il2cpp_method_get_return_type?;
        let get_flags = ex.il2cpp_method_get_flags?;
        // 调用所需的导出缺一不可：否则即使核对通过也无法执行，不能让 Arm 成功。
        if ex.il2cpp_runtime_invoke.is_none()
            || ex.il2cpp_object_unbox.is_none()
            || ex.il2cpp_format_exception.is_none()
        {
            return None;
        }
        let mut found: CPtr = ptr::null();
        let mut iter: Ptr = ptr::null_mut();
        // SAFETY: class 是 resolve_class 返回的类指针；迭代器状态由运行时维护，返回空指针表示结束。
        unsafe {
            loop {
                let m = get_methods(class.0 as Ptr, &mut iter);
                if m.is_null() {
                    break;
                }
                if get_token(m) == token {
                    found = m;
                    break;
                }
            }
        }
        if found.is_null() {
            return None;
        }
        // SAFETY: found 是运行时返回的有效方法信息指针。
        let (count, ret_ty, flags) = unsafe {
            let mut iflags = 0u32;
            (
                param_count(found),
                get_return(found),
                get_flags(found, &mut iflags),
            )
        };
        let mut params = Vec::with_capacity(count as usize);
        for i in 0..count {
            // SAFETY: i 小于运行时报告的参数个数。
            let ty = unsafe { get_param(found, i) };
            params.push(self.type_name(ty)?);
        }
        let return_type = self.type_name(ret_ty)?;
        // IL2CPP 的 MethodInfo 第一个字段是方法代码指针（公开头文件 il2cpp-class-internals.h）；
        // 这是运行时元数据而不是托管对象，没有对应的导出函数，只能读这一个字段。
        // SAFETY: found 指向运行时的 MethodInfo，至少有一个指针大小的首字段，按指针对齐。
        let code_address = unsafe { ptr::read(found.cast::<usize>()) };
        Some(MethodInfo {
            handle: MethodHandle(found as usize),
            token,
            is_static: flags & METHOD_ATTRIBUTE_STATIC != 0,
            param_count: count,
            param_types: params,
            return_type,
            code_address,
        })
    }

    fn read_code_bytes(&mut self, address: usize, len: usize) -> Option<Vec<u8>> {
        let module = game_assembly_handle()?;
        let mut info = MODULEINFO {
            lpBaseOfDll: ptr::null_mut(),
            SizeOfImage: 0,
            EntryPoint: ptr::null_mut(),
        };
        // SAFETY: 伪句柄 GetCurrentProcess 无需关闭；info 是本函数持有的结构体，长度如实传入。
        let ok = unsafe {
            K32GetModuleInformation(
                GetCurrentProcess(),
                module,
                &mut info,
                mem::size_of::<MODULEINFO>() as u32,
            )
        };
        if ok == 0 {
            return None;
        }
        // 只读 GameAssembly.dll 映像范围内、且整段已提交可读的字节，任何越界都返回 None 而不是访问。
        let base = info.lpBaseOfDll as usize;
        let end = base.checked_add(info.SizeOfImage as usize)?;
        let last = address.checked_add(len)?;
        if address < base || last > end {
            return None;
        }
        if region_len(address as *const u8) < len {
            return None;
        }
        let mut out = vec![0u8; len];
        // SAFETY: [address, address + len) 在模块映像内且整段已提交、可读（上面已核对）。
        unsafe { ptr::copy_nonoverlapping(address as *const u8, out.as_mut_ptr(), len) };
        Some(out)
    }

    fn static_field_object(&mut self, class: ClassHandle, field: &str) -> Option<StaticFieldRead> {
        let fname = CString::new(field).ok()?;
        let ex = self.exports()?;
        let get_field = ex.il2cpp_class_get_field_from_name?;
        let field_flags = ex.il2cpp_field_get_flags?;
        let field_type = ex.il2cpp_field_get_type?;
        let from_type = ex.il2cpp_class_from_type?;
        let is_valuetype = ex.il2cpp_class_is_valuetype?;
        let static_get = ex.il2cpp_field_static_get_value?;
        let class_ptr = class.0 as Ptr;
        // SAFETY: class 是运行时返回的类指针，fname 以 NUL 结尾。
        let f = unsafe { get_field(class_ptr, fname.as_ptr()) };
        if f.is_null() {
            return None;
        }
        // SAFETY: f 是运行时返回的有效字段信息指针。
        let (flags, ty, valuetype) =
            unsafe { (field_flags(f), field_type(f), is_valuetype(class_ptr) != 0) };
        if ty.is_null() {
            return None;
        }
        // SAFETY: 已确认 ty 非空，是运行时返回的有效类型指针。
        let fclass = unsafe { from_type(ty) };
        if flags & FIELD_ATTRIBUTE_STATIC == 0 {
            return None;
        }
        // 只有引用类型的“自身类型”字段才是单例；值类型字段的值可能大于一个指针，不能按指针读。
        let self_typed = fclass == class_ptr && !valuetype;
        if !self_typed {
            return Some(StaticFieldRead {
                self_typed: false,
                object: None,
            });
        }
        let mut value: Ptr = ptr::null_mut();
        // SAFETY: 字段是静态的引用类型字段，运行时把一个对象指针写入 value（指针大小）。
        unsafe { static_get(f, (&mut value as *mut Ptr).cast::<c_void>()) };
        let object = if value.is_null() {
            None
        } else {
            Some(ManagedObject {
                handle: ObjectHandle(value as usize),
                alive: self.alive(fclass, value),
            })
        };
        Some(StaticFieldRead { self_typed, object })
    }

    fn is_subclass_or_same(&mut self, sub: ClassHandle, sup: ClassHandle) -> bool {
        if sub == sup {
            return true;
        }
        let Some(ex) = self.exports() else {
            return false;
        };
        let Some(is_sub) = ex.il2cpp_class_is_subclass_of else {
            return false;
        };
        // SAFETY: sub 与 sup 均为 resolve_class 返回的运行时类指针。
        unsafe { is_sub(sub.0 as Ptr, sup.0 as Ptr, 0) != 0 }
    }

    fn param_is_i32_or_enum(&mut self, method: MethodHandle, index: u32) -> bool {
        let Some(ex) = self.exports() else {
            return false;
        };
        let (Some(get_param), Some(type_kind), Some(class_from_type)) = (
            ex.il2cpp_method_get_param,
            ex.il2cpp_type_get_type,
            ex.il2cpp_class_from_type,
        ) else {
            return false;
        };
        // SAFETY: method 为 Arm 时核对的 MethodInfo 指针，index 在参数数量范围内。
        let ty = unsafe { get_param(method.0 as CPtr, index) };
        if ty.is_null() {
            return false;
        }
        // SAFETY: ty 非空且由 IL2CPP 运行时返回。
        let kind = unsafe { type_kind(ty) };
        if kind == ELEMENT_TYPE_I4 || kind == ELEMENT_TYPE_U4 {
            return true;
        }
        let (Some(is_enum), Some(enum_base)) =
            (ex.il2cpp_class_is_enum, ex.il2cpp_class_enum_basetype)
        else {
            return false;
        };
        // SAFETY: ty 非空，依次查询其类、是否枚举以及枚举底层类型。
        unsafe {
            let cls = class_from_type(ty);
            if cls.is_null() || is_enum(cls) == 0 {
                return false;
            }
            let base = enum_base(cls);
            if base.is_null() {
                return false;
            }
            matches!(type_kind(base), ELEMENT_TYPE_I4 | ELEMENT_TYPE_U4)
        }
    }

    fn invoke(
        &mut self,
        method: &MethodInfo,
        receiver: Option<ObjectHandle>,
        args: &[Arg],
        ret: ReturnKind,
    ) -> InvokeResult {
        let Some(ex) = self.exports() else {
            return InvokeResult::ManagedException("调用所需的 IL2CPP 导出缺失".to_owned());
        };
        let (Some(invoke), Some(unbox)) = (ex.il2cpp_runtime_invoke, ex.il2cpp_object_unbox) else {
            return InvokeResult::ManagedException("调用所需的 IL2CPP 导出缺失".to_owned());
        };
        let this = receiver.map_or(ptr::null_mut(), |o| o.0 as Ptr);
        if !this.is_null() {
            let (Some(method_class), Some(obj_class), Some(is_sub)) = (
                ex.il2cpp_method_get_class,
                ex.il2cpp_object_get_class,
                ex.il2cpp_class_is_subclass_of,
            ) else {
                return InvokeResult::ManagedException("缺少类型核对所需的 IL2CPP 导出".to_owned());
            };
            // SAFETY: method 与 this 均已核对非空，调用前验证 this 的实际类等于或继承自声明类。
            let compatible = unsafe {
                let decl = method_class(method.handle.0 as CPtr);
                let actual = obj_class(this);
                !decl.is_null()
                    && !actual.is_null()
                    && (actual == decl || is_sub(actual, decl, 0) != 0)
            };
            if !compatible {
                return InvokeResult::ManagedException(
                    "接收对象的运行时类型与方法声明类不匹配，已拒绝调用".to_owned(),
                );
            }
        }
        if args.len() != method.param_count as usize {
            return InvokeResult::ManagedException("参数个数不匹配".to_owned());
        }
        if !method.is_static && this.is_null() {
            return InvokeResult::ManagedException("实例方法缺少非空接收对象".to_owned());
        }
        let format = ex.il2cpp_format_exception;
        let mut slots: Vec<ParamSlot> = Vec::with_capacity(args.len());
        for a in args {
            match a {
                Arg::Int32(v) => slots.push(ParamSlot::I32(*v)),
                Arg::Bool(b) => slots.push(ParamSlot::Bool(u8::from(*b))),
                Arg::Ref(_) => {}
            }
        }
        // IL2CPP RuntimeInvoker 反汇编核对（m13 实机崩溃定位证据）：
        // 值类型参数槽是“指向值字节缓冲的指针”（invoker 内 mov eax,[reg] 解引用一次）；
        // 引用类型参数槽直接就是 Il2CppObject* 对象指针本身（invoker 内 mov rdx,[params+8*i] 直接送进方法参数寄存器，不再解引用）。
        // 若给引用槽传 &obj_ptr，方法会把栈上地址当成托管对象指针解引用导致跳转到空函数指针。
        let mut params: Vec<Ptr> = Vec::with_capacity(args.len());
        let mut slot_idx = 0usize;
        for a in args {
            match a {
                Arg::Int32(_) => {
                    params.push(match &mut slots[slot_idx] {
                        ParamSlot::I32(v) => (v as *mut i32).cast::<c_void>(),
                        ParamSlot::Bool(_) => unreachable!(),
                    });
                    slot_idx += 1;
                }
                Arg::Bool(_) => {
                    params.push(match &mut slots[slot_idx] {
                        ParamSlot::Bool(v) => (v as *mut u8).cast::<c_void>(),
                        ParamSlot::I32(_) => unreachable!(),
                    });
                    slot_idx += 1;
                }
                Arg::Ref(h) => params.push(h.0 as Ptr),
            }
        }
        let params_ptr = if params.is_empty() {
            ptr::null_mut()
        } else {
            params.as_mut_ptr()
        };
        let mut exc: Ptr = ptr::null_mut();
        // SAFETY: method 是 Arm 时核对过签名的方法信息；参数个数与类型由核对保证；
        // receiver 是本次回调内刚读取、非空且存活的对象（静态方法为空）；托管异常经 exc 返回。
        let result = unsafe { invoke(method.handle.0 as CPtr, this, params_ptr, &mut exc) };
        if !exc.is_null() {
            return InvokeResult::ManagedException(format_exception(format, exc));
        }
        let get_class = ex.il2cpp_object_get_class;
        let is_valuetype = ex.il2cpp_class_is_valuetype;
        let value = match ret {
            ReturnKind::Void => Value::Void,
            ReturnKind::Object => Value::Object(ObjectHandle(if result.is_null() {
                0
            } else {
                result as usize
            })),
            _ if result.is_null() => Value::Void,
            ReturnKind::Int32 => {
                if !is_boxed_valuetype(get_class, is_valuetype, result) {
                    return InvokeResult::ManagedException("返回值不是值类型，拒绝拆箱".to_owned());
                }
                // SAFETY: 返回值是装箱的值类型（签名与运行时类均已核对），拆箱得到指向 4 字节整数的指针。
                let p = unsafe { unbox(result) };
                if p.is_null() {
                    Value::Void
                } else {
                    // SAFETY: p 指向装箱对象中的 Int32。
                    Value::Int32(unsafe { ptr::read_unaligned(p.cast::<i32>()) })
                }
            }
            ReturnKind::Bool => {
                if !is_boxed_valuetype(get_class, is_valuetype, result) {
                    return InvokeResult::ManagedException("返回值不是值类型，拒绝拆箱".to_owned());
                }
                // SAFETY: 返回值是装箱的 System.Boolean（签名与运行时类均已核对），拆箱得到 1 字节布尔值。
                let p = unsafe { unbox(result) };
                if p.is_null() {
                    Value::Void
                } else {
                    // SAFETY: p 指向装箱对象中的布尔字节。
                    Value::Bool(unsafe { ptr::read_unaligned(p.cast::<u8>()) } != 0)
                }
            }
            ReturnKind::Int32Pair => {
                if !is_boxed_valuetype(get_class, is_valuetype, result) {
                    return InvokeResult::ManagedException("返回值不是值类型，拒绝拆箱".to_owned());
                }
                // SAFETY: 返回值是装箱的 ValueTuple<Int32, Int32>（签名与运行时类均已核对），两个字段顺序排列共 8 字节。
                let p = unsafe { unbox(result) };
                if p.is_null() {
                    Value::Void
                } else {
                    // SAFETY: p 指向装箱对象中的两个连续 Int32。
                    let (a, b) = unsafe {
                        (
                            ptr::read_unaligned(p.cast::<i32>()),
                            ptr::read_unaligned(p.cast::<i32>().add(1)),
                        )
                    };
                    Value::Int32Pair(a, b)
                }
            }
        };
        InvokeResult::Ok(value)
    }

    fn is_vm_thread(&mut self) -> bool {
        let Some(f) = self.exports().and_then(|e| e.il2cpp_is_vm_thread) else {
            return false;
        };
        // SAFETY: 按规范传入空指针（查询当前线程）。
        unsafe { f(ptr::null_mut()) != 0 }
    }

    fn thread_attached(&mut self) -> bool {
        let Some(f) = self.exports().and_then(|e| e.il2cpp_thread_current) else {
            return false;
        };
        // SAFETY: 无参数，只返回当前线程的运行时线程对象或空。
        !unsafe { f() }.is_null()
    }

    fn instance_bool_field(&mut self, class: ClassHandle, offset: u32) -> Option<FieldHandle> {
        let ex = self.exports()?;
        let get_fields = ex.il2cpp_class_get_fields?;
        let get_offset = ex.il2cpp_field_get_offset?;
        let field_flags = ex.il2cpp_field_get_flags?;
        let field_type = ex.il2cpp_field_get_type?;
        let type_kind = ex.il2cpp_type_get_type?;
        let mut found = Vec::new();
        let mut iter: Ptr = ptr::null_mut();
        // SAFETY: class 是 resolve_class 返回的类指针；迭代器状态由运行时维护，返回空指针表示结束；
        // 每个字段信息指针只交回运行时的查询导出，不解引用。il2cpp_class_get_fields 只列出该类
        // 自身声明的字段，与生成器按存档系统自身字段识别的口径一致。
        unsafe {
            loop {
                let f = get_fields(class.0 as Ptr, &mut iter);
                if f.is_null() {
                    break;
                }
                if field_flags(f) & FIELD_ATTRIBUTE_STATIC != 0 {
                    continue;
                }
                if get_offset(f) != offset as usize {
                    continue;
                }
                let ty = field_type(f);
                if !ty.is_null() && type_kind(ty) == ELEMENT_TYPE_BOOLEAN {
                    found.push(f);
                }
            }
        }
        // 同一偏移上只能有一个布尔字段；多于一个说明运行时布局与预期不同，不能挑一个用。
        match found.as_slice() {
            [one] => Some(FieldHandle(*one as usize)),
            _ => None,
        }
    }

    fn read_bool_field(
        &mut self,
        object: ObjectHandle,
        class: ClassHandle,
        field: FieldHandle,
    ) -> Option<bool> {
        let ex = self.exports()?;
        let get_class = ex.il2cpp_object_get_class?;
        let is_subclass = ex.il2cpp_class_is_subclass_of?;
        let get_value = ex.il2cpp_field_get_value?;
        if object.0 == 0 {
            return None;
        }
        let object_ptr = object.0 as Ptr;
        let class_ptr = class.0 as Ptr;
        // SAFETY: object 是本次回调内刚从静态字段读到的非空托管对象；class 是运行时类指针；
        // 最后一个参数为 false（不检查接口）。只有对象确是该类或其子类的实例，字段才属于它。
        let matches = unsafe {
            let actual = get_class(object_ptr);
            !actual.is_null() && (actual == class_ptr || is_subclass(actual, class_ptr, 0) != 0)
        };
        if !matches {
            return None;
        }
        let mut byte: u8 = 0xFF;
        // SAFETY: field 是 instance_bool_field 在 class 上找到的 System.Boolean 实例字段，
        // object 是该类的实例；运行时把 1 字节的布尔值写入 byte。
        unsafe {
            get_value(
                object_ptr,
                field.0 as Ptr,
                (&mut byte as *mut u8).cast::<c_void>(),
            )
        };
        // 只接受 0 与 1：其他值说明读到的不是布尔字段（偏移或类型判断有误）。
        match byte {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    fn find_field_at_offset(
        &mut self,
        class: ClassHandle,
        offset: u32,
        is_static: bool,
    ) -> Option<FieldHandle> {
        let ex = self.exports()?;
        let get_offset = ex.il2cpp_field_get_offset?;
        let get_flags = ex.il2cpp_field_get_flags?;
        let matches = self.find_fields_where(class.0 as Ptr, |f| {
            // SAFETY: f 来自该类字段迭代器；先核静态标志避免静态块偏移与实例偏移数值碰撞。
            let fl = unsafe { get_flags(f) };
            if (fl & FIELD_ATTRIBUTE_STATIC != 0) != is_static {
                return false;
            }
            // SAFETY: f 为上方同一字段迭代器给出的有效句柄，get_offset 只读偏移。
            unsafe { get_offset(f) == offset as usize }
        });
        match matches.as_slice() {
            [one] => Some(FieldHandle(*one as usize)),
            _ => None,
        }
    }

    fn field_type_name(&mut self, field: FieldHandle) -> Option<String> {
        self.field_type_name_of(field.0 as Ptr)
    }

    fn field_is_static(&mut self, field: FieldHandle) -> bool {
        self.field_flags_of(field.0 as Ptr)
            .is_some_and(|fl| fl & FIELD_ATTRIBUTE_STATIC != 0)
    }

    fn param_is_reference(&mut self, method: MethodHandle, index: u32) -> bool {
        let Some(ex) = self.exports() else {
            return false;
        };
        let (Some(get_param), Some(type_kind), Some(from_type), Some(is_vt), Some(is_enum)) = (
            ex.il2cpp_method_get_param,
            ex.il2cpp_type_get_type,
            ex.il2cpp_class_from_type,
            ex.il2cpp_class_is_valuetype,
            ex.il2cpp_class_is_enum,
        ) else {
            return false;
        };
        // SAFETY: method 为已解析的 MethodInfo 句柄；仅查询类型元数据。
        unsafe {
            let ty = get_param(method.0 as CPtr, index);
            if ty.is_null() {
                return false;
            }
            let kind = type_kind(ty);
            if matches!(
                kind,
                ELEMENT_TYPE_BOOLEAN | ELEMENT_TYPE_I4 | ELEMENT_TYPE_U4
            ) {
                return false;
            }
            let cls = from_type(ty);
            if cls.is_null() {
                return false;
            }
            !(is_vt(cls) != 0 || is_enum(cls) != 0)
        }
    }

    fn field_static_info(
        &mut self,
        class: ClassHandle,
        static_field: &str,
    ) -> Option<(bool, bool)> {
        let fname = CString::new(static_field).ok()?;
        let ex = self.exports()?;
        let get_field = ex.il2cpp_class_get_field_from_name?;
        let class_ptr = class.0 as Ptr;
        // SAFETY: class_ptr 来自 resolve_class，fname 以 NUL 结尾。
        let f = unsafe { get_field(class_ptr, fname.as_ptr()) };
        if f.is_null() {
            return None;
        }
        let flags = self.field_flags_of(f)?;
        let is_static = flags & FIELD_ATTRIBUTE_STATIC != 0;
        let ex = self.exports()?;
        let (Some(get_type), Some(from_type), Some(is_vt)) = (
            ex.il2cpp_field_get_type,
            ex.il2cpp_class_from_type,
            ex.il2cpp_class_is_valuetype,
        ) else {
            return None;
        };
        // SAFETY: f 非空字段指针；仅做类型元数据核对，不读取字段值（单例对象为 null 同样通过）。
        let self_typed = unsafe {
            let ty = get_type(f);
            if ty.is_null() {
                false
            } else {
                let fclass = from_type(ty);
                fclass == class_ptr && is_vt(class_ptr) == 0
            }
        };
        Some((self_typed, is_static))
    }

    fn object_alive(&mut self, object: ObjectHandle) -> bool {
        if object.0 == 0 {
            return false;
        }
        let Some(ex) = self.exports() else {
            return false;
        };
        let Some(get_class) = ex.il2cpp_object_get_class else {
            return false;
        };
        let ptr = object.0 as Ptr;
        // SAFETY: ptr 非空托管对象句柄；只查询其运行时类与原生指针存活状态。
        let cls = unsafe { get_class(ptr) };
        if cls.is_null() {
            return false;
        }
        self.alive(cls, ptr)
    }

    fn read_bool(&mut self, object: ObjectHandle, field: FieldHandle) -> Option<bool> {
        if !self.object_alive(object) || self.field_is_static(field) {
            return None;
        }
        let f = field.0 as Ptr;
        let ex = self.exports()?;
        let type_kind = ex.il2cpp_type_get_type?;
        let get_type = ex.il2cpp_field_get_type?;
        // SAFETY: f 非空字段指针。
        let kind = unsafe {
            let ty = get_type(f);
            if ty.is_null() { -1 } else { type_kind(ty) }
        };
        if kind != ELEMENT_TYPE_BOOLEAN {
            return None;
        }
        let get_value = ex.il2cpp_field_get_value?;
        let mut byte: u8 = 0xFF;
        // SAFETY: object 非空存活、field 为非静态布尔字段；运行时写入 1 字节。
        unsafe { get_value(object.0 as Ptr, f, (&mut byte as *mut u8).cast::<c_void>()) };
        match byte {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    fn read_i32(&mut self, object: ObjectHandle, field: FieldHandle) -> Option<i32> {
        if !self.object_alive(object) || self.field_is_static(field) {
            return None;
        }
        let ex = *self.exports()?;
        if !field_is_i32_or_enum_raw(&ex, field.0 as Ptr) {
            return None;
        }
        let get_value = ex.il2cpp_field_get_value?;
        let mut v: i32 = 0;
        // SAFETY: object 非空存活、field 为非静态 4 字节整数或枚举字段；写入 4 字节。
        unsafe {
            get_value(
                object.0 as Ptr,
                field.0 as Ptr,
                (&mut v as *mut i32).cast::<c_void>(),
            )
        };
        Some(v)
    }

    fn read_ref(&mut self, object: ObjectHandle, field: FieldHandle) -> Option<ObjectHandle> {
        if !self.object_alive(object)
            || self.field_is_static(field)
            || self.field_is_valuetype_ptr(field.0 as Ptr)
        {
            return None;
        }
        let get_value = self.exports()?.il2cpp_field_get_value?;
        let mut v: usize = 0;
        // SAFETY: 已排除值类型字段与非静态字段；引用字段占指针宽度。
        unsafe {
            get_value(
                object.0 as Ptr,
                field.0 as Ptr,
                (&mut v as *mut usize).cast::<c_void>(),
            )
        };
        Some(ObjectHandle(v))
    }

    fn read_static_bool(&mut self, field: FieldHandle) -> Option<bool> {
        if !self.field_is_static(field) {
            return None;
        }
        let f = field.0 as Ptr;
        let ex = self.exports()?;
        let (type_kind, get_type, static_get) = (
            ex.il2cpp_type_get_type?,
            ex.il2cpp_field_get_type?,
            ex.il2cpp_field_static_get_value?,
        );
        // SAFETY: f 非空静态字段指针。
        let kind = unsafe {
            let ty = get_type(f);
            if ty.is_null() { -1 } else { type_kind(ty) }
        };
        if kind != ELEMENT_TYPE_BOOLEAN {
            return None;
        }
        let mut byte: u8 = 0xFF;
        // SAFETY: f 为静态布尔字段，运行时写入 1 字节。
        unsafe { static_get(f, (&mut byte as *mut u8).cast::<c_void>()) };
        match byte {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    fn read_static_i32(&mut self, field: FieldHandle) -> Option<i32> {
        if !self.field_is_static(field) {
            return None;
        }
        let ex = *self.exports()?;
        if !field_is_i32_or_enum_raw(&ex, field.0 as Ptr) {
            return None;
        }
        let static_get = ex.il2cpp_field_static_get_value?;
        let mut v: i32 = 0;
        // SAFETY: 静态 4 字节整数或枚举字段；写入 4 字节。
        unsafe { static_get(field.0 as Ptr, (&mut v as *mut i32).cast::<c_void>()) };
        Some(v)
    }

    fn array_len(&mut self, array: ObjectHandle) -> Option<u32> {
        if array.0 == 0 {
            return None;
        }
        let f = self.exports()?.il2cpp_array_length?;
        // SAFETY: array 为数组对象句柄（调用方只传数组类型字段或 List 内部数组字段）；只读长度字段。
        Some(unsafe { f(array.0 as Ptr) })
    }

    fn array_ref_at(&mut self, array: ObjectHandle, index: u32) -> Option<ObjectHandle> {
        let len = self.array_len(array)?;
        if index >= len || len > MAX_ARRAY_LEN {
            return None;
        }
        let ex = self.exports()?;
        let get_class = ex.il2cpp_object_get_class?;
        let elem_size_fn = ex.il2cpp_array_element_size?;
        let len_off_fn = ex.il2cpp_offset_of_array_length_in_array_object_header?;
        // SAFETY: array 非空且已确认是数组（长度可读）；类指针非空时查询元素步长。
        let cls = unsafe { get_class(array.0 as Ptr) };
        if cls.is_null() {
            return None;
        }
        // SAFETY: cls 为数组的运行时类。
        let elem_size = unsafe { elem_size_fn(cls) };
        if elem_size as usize != mem::size_of::<usize>() {
            return None;
        }
        // SAFETY: 无参查询数组头中长度字段的字节偏移。
        let len_off = unsafe { len_off_fn() } as usize;
        // 本机 IL2CPP 64 位数组头：bounds 指针在 0x10、length 在 0x18，元素区 8 字节对齐从 0x20 开始，
        // 即 len_off + 8 后向下/向上 8 字节对齐（24 + 8 = 32）。元素步长已核对为指针宽度。
        let data_off = (len_off + 8) & !7usize;
        let byte_off = data_off.checked_add(index as usize * mem::size_of::<usize>())?;
        let base = array.0 as *const u8;
        // SAFETY: index < len 且 len 合法，数组对象内存覆盖完整元素区；按未对齐安全读取指针值。
        let value = unsafe { ptr::read_unaligned(base.add(byte_off) as *const usize) };
        Some(ObjectHandle(value))
    }

    fn list_snapshot(&mut self, list: ObjectHandle) -> Option<(ObjectHandle, u32)> {
        if !self.object_alive(list) {
            return None;
        }
        let ex = *self.exports()?;
        let get_class = ex.il2cpp_object_get_class?;
        let get_value = ex.il2cpp_field_get_value?;
        let get_offset = ex.il2cpp_field_get_offset?;
        let get_type = ex.il2cpp_field_get_type?;
        let type_kind = ex.il2cpp_type_get_type?;
        let list_ptr = list.0 as Ptr;
        // SAFETY: list 非空存活托管对象。
        let cls = unsafe { get_class(list_ptr) };
        if cls.is_null() {
            return None;
        }
        // 找 List<T> 的底层数组字段（类型名以 [] 结尾的非静态字段）。
        let instance_fields =
            find_fields_where_raw(&ex, cls, &mut |f| !self_field_is_static_raw(&ex, f));
        let mut arr_fields: Vec<Ptr> = Vec::new();
        for f in instance_fields {
            if self
                .field_type_name_of(f)
                .is_some_and(|n| n.ends_with("[]"))
            {
                arr_fields.push(f);
            }
        }
        let [arr_field] = arr_fields.as_slice() else {
            return None;
        };
        let mut arr_ptr: usize = 0;
        // SAFETY: arr_field 为引用类型实例字段，list 为对应实例。
        unsafe {
            get_value(
                list_ptr,
                *arr_field,
                (&mut arr_ptr as *mut usize).cast::<c_void>(),
            )
        };
        if arr_ptr == 0 {
            return None;
        }
        let arr_handle = ObjectHandle(arr_ptr);
        let arr_len = self.array_len(arr_handle)?;
        if arr_len > MAX_ARRAY_LEN {
            return None;
        }
        // 收集满足 0 <= size <= arr_len 的 Int32 候选字段，选偏移最小者（List<T> 中 _size 声明在 _version 前）。
        let candidates = find_fields_where_raw(&ex, cls, &mut |f| {
            // SAFETY: f 来自类字段迭代器。
            unsafe {
                if self_field_is_static_raw(&ex, f) {
                    return false;
                }
                let ty = get_type(f);
                !ty.is_null() && type_kind(ty) == ELEMENT_TYPE_I4
            }
        });
        let mut best: Option<(usize, i32)> = None;
        for cf in candidates {
            let mut v: i32 = -1;
            // SAFETY: cf 为该类 Int32 实例字段，list 为该实例。
            unsafe { get_value(list_ptr, cf, (&mut v as *mut i32).cast::<c_void>()) };
            if v < 0 || v as u32 > arr_len {
                continue;
            }
            // SAFETY: cf 为有效字段句柄。
            let off = unsafe { get_offset(cf) };
            match best {
                Some((bo, _)) if bo <= off => {}
                _ => best = Some((off, v)),
            }
        }
        best.map(|(_, size)| (arr_handle, size as u32))
    }

    fn string_new_ascii(&mut self, text: &str) -> Option<ObjectHandle> {
        let bytes = text.as_bytes();
        if !(1..=64).contains(&bytes.len())
            || !bytes
                .iter()
                .all(|b| matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
        {
            return None;
        }
        let new_fn = self.exports()?.il2cpp_string_new?;
        let mut buf = [0u8; 65];
        buf[..bytes.len()].copy_from_slice(bytes);
        // SAFETY: buf 有 65 字节且第 bytes.len() 字节为 0（零初始化未覆盖），满足 C 字符串 NUL 结尾。
        let s = unsafe { new_fn(buf.as_ptr() as *const c_char) };
        if s.is_null() {
            return None;
        }
        Some(ObjectHandle(s as usize))
    }

    fn game_state_allows(&mut self) -> Option<bool> {
        // 规范允许：本轮无法从 IL2CPP 导出可靠取得游戏状态，交给宿主外部只读检查。
        None
    }

    fn inventory_digest(&mut self) -> Option<u64> {
        // 背包格子的读取规则不在 Arm 载荷中，组件无法在进程内可靠枚举；返回 None，
        // 批量动作因此以 SignatureMismatch 拒绝，而不是在不核对背包的情况下执行。
        None
    }

    fn array_header_offsets(&mut self) -> Option<(u32, u32)> {
        let f = self
            .exports()?
            .il2cpp_offset_of_array_length_in_array_object_header?;
        // SAFETY: 无参查询 IL2CPP 数组头中长度字段的字节偏移。
        let len_off = unsafe { f() };
        let data_off = (len_off as usize + 8) & !7usize;
        Some((len_off, u32::try_from(data_off).ok()?))
    }

    fn field_offset_of(&mut self, field: FieldHandle) -> Option<u32> {
        if self.field_is_static(field) {
            return None;
        }
        let get_offset = self.exports()?.il2cpp_field_get_offset?;
        // SAFETY: field 为已核对的非静态 FieldInfo 句柄。
        let off = unsafe { get_offset(field.0 as Ptr) };
        u32::try_from(off).ok()
    }

    fn read_f32(&mut self, object: ObjectHandle, field: FieldHandle) -> Option<f32> {
        if !self.object_alive(object) || self.field_is_static(field) {
            return None;
        }
        let ex = self.exports()?;
        let (Some(get_type), Some(type_kind), Some(get_value)) = (
            ex.il2cpp_field_get_type,
            ex.il2cpp_type_get_type,
            ex.il2cpp_field_get_value,
        ) else {
            return None;
        };
        // SAFETY: f 为有效字段句柄；仅查询类型 kind 并读取 4 字节 Single。
        unsafe {
            let ty = get_type(field.0 as Ptr);
            if ty.is_null() || type_kind(ty) != 0x0c {
                return None;
            }
            let mut v: f32 = 0.0;
            get_value(
                object.0 as Ptr,
                field.0 as Ptr,
                (&mut v as *mut f32).cast::<c_void>(),
            );
            Some(v)
        }
    }

    fn string_new_utf8(&mut self, text: &str) -> Option<ObjectHandle> {
        let bytes = text.as_bytes();
        if bytes.is_empty() || bytes.len() > 1024 || bytes.contains(&0) {
            return None;
        }
        let new_len = self.exports()?.il2cpp_string_new_len?;
        // SAFETY: bytes 非空、长度 <= 1024 且不含内嵌 NUL；new_len 按显式字节长度读取。
        let s = unsafe { new_len(bytes.as_ptr() as *const c_char, bytes.len() as u32) };
        if s.is_null() {
            return None;
        }
        Some(ObjectHandle(s as usize))
    }

    fn read_string(&mut self, s: ObjectHandle) -> Option<String> {
        if s.0 == 0 {
            return None;
        }
        let ex = self.exports()?;
        let (Some(len_fn), Some(chars_fn)) = (ex.il2cpp_string_length, ex.il2cpp_string_chars)
        else {
            return None;
        };
        // SAFETY: s 为调用方保证的托管 String 对象句柄；长度经范围校验后才读取字符缓冲。
        unsafe {
            let len = len_fn(s.0 as CPtr);
            if !(0..=65536).contains(&len) {
                return None;
            }
            if len == 0 {
                return Some(String::new());
            }
            let chars = chars_fn(s.0 as CPtr);
            if chars.is_null() {
                return None;
            }
            String::from_utf16(std::slice::from_raw_parts(chars, len as usize)).ok()
        }
    }

    fn string_array_new(
        &mut self,
        method: &MethodInfo,
        param_index: u32,
        items: &[ObjectHandle],
    ) -> Option<ObjectHandle> {
        if param_index >= method.param_count || items.len() > 4096 {
            return None;
        }
        let ex = self.exports()?;
        let (Some(get_param), Some(from_type), Some(elem_class), Some(arr_new)) = (
            ex.il2cpp_method_get_param,
            ex.il2cpp_class_from_type,
            ex.il2cpp_class_get_element_class,
            ex.il2cpp_array_new,
        ) else {
            return None;
        };
        // SAFETY: method 为已核对方法；param_index 在参数范围内；参数声明类型为 String[]。
        unsafe {
            let ty = get_param(method.handle.0 as CPtr, param_index);
            if ty.is_null() {
                return None;
            }
            let arr_cls = from_type(ty);
            if arr_cls.is_null() {
                return None;
            }
            let str_cls = elem_class(arr_cls);
            if str_cls.is_null() {
                return None;
            }
            let arr = arr_new(str_cls, items.len());
            if arr.is_null() {
                return None;
            }
            let (Some(get_obj_cls), Some(elem_size_fn), Some(len_off_fn)) = (
                ex.il2cpp_object_get_class,
                ex.il2cpp_array_element_size,
                ex.il2cpp_offset_of_array_length_in_array_object_header,
            ) else {
                return None;
            };
            let arr_cls_rt = get_obj_cls(arr);
            if arr_cls_rt.is_null() || elem_size_fn(arr_cls_rt) as usize != mem::size_of::<usize>()
            {
                return None;
            }
            let len_off = len_off_fn() as usize;
            let data_off = (len_off + 8) & !7usize;
            for (i, item) in items.iter().enumerate() {
                let slot = (arr.cast::<u8>()).add(data_off + i * mem::size_of::<usize>());
                ptr::write_unaligned(slot.cast::<usize>(), item.0);
            }
            Some(ObjectHandle(arr as usize))
        }
    }

    fn safe_ref_handle(&mut self, h: ObjectHandle) -> bool {
        const EXEC_MASK: u32 =
            PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY;
        let obj = h.0;
        if obj == 0 || obj & 7 != 0 {
            return false;
        }
        // 对象头至少 16 字节可读
        if safe_read_u64(obj + 8).is_none() {
            return false;
        }
        let Some(k) = safe_read_u64(obj) else {
            return false;
        };
        if k == 0 || k & 7 != 0 {
            return false;
        }
        let Some(km) = safe_read_mbi(k) else {
            return false;
        };
        if km.Protect & EXEC_MASK != 0 {
            return false;
        }
        // Il2CppClass.image 指针非空且在非可执行可读区
        let Some(img) = safe_read_u64(k) else {
            return false;
        };
        if img == 0 || img & 7 != 0 {
            return false;
        }
        let Some(im) = safe_read_mbi(img) else {
            return false;
        };
        if im.Protect & EXEC_MASK != 0 {
            return false;
        }
        // Il2CppClass.name 指针指向 ASCII 类名（前 3 字节可打印 ASCII）
        let Some(name_ptr) = safe_read_u64(k + 0x10) else {
            return false;
        };
        let Some(nm) = safe_read_mbi(name_ptr) else {
            return false;
        };
        if (nm.BaseAddress as usize).saturating_add(nm.RegionSize) < name_ptr + 4 {
            return false;
        }
        for i in 0..3usize {
            // SAFETY: 已核实 name_ptr..name_ptr+4 位于已提交可读区域内。
            let b = unsafe { ptr::read_volatile((name_ptr + i) as *const u8) };
            if !(0x20..=0x7e).contains(&b) {
                return false;
            }
        }
        true
    }

    fn instances_of_class(&mut self, class: ClassHandle, max: usize) -> Vec<ObjectHandle> {
        if class.0 == 0 || max == 0 {
            return Vec::new();
        }
        const CHUNK: usize = 1024 * 1024;
        let klass_val = class.0 as u64;
        let upper: usize = 0x0000_8000_0000_0000usize;

        // 仅按“内存 qword 等于类指针”匹配会命中类元数据表、哈希表桶与栈引用等假对象；
        // 真 UnityEngine.Object 托管实例满足：16 字节对齐、m_CachedPtr(+0x10) 指向可读原生实例，
        // 且原生实例首 8 字节 vtable 位于模块映像（MEM_IMAGE）的可读节内。
        let is_real_unity_obj = |obj_addr: usize| -> bool {
            if obj_addr & 0xF != 0 {
                return false;
            }
            let Some(m_cached) = safe_read_u64(obj_addr + 0x10) else {
                return false;
            };
            if m_cached == 0 {
                return false;
            }
            let Some(vtable) = safe_read_u64(m_cached) else {
                return false;
            };
            let Some(vm) = safe_read_mbi(vtable) else {
                return false;
            };
            vm.Type == MEM_IMAGE
        };

        let mut out: Vec<ObjectHandle> = Vec::new();
        // 复用单个缓冲避免扫堆时每 MiB 重复向分配器申请/释放内存。
        let mut buf: Vec<u8> = Vec::new();
        let mut addr: usize = 0x10000;
        // SAFETY: MEMORY_BASIC_INFORMATION 为纯整数与指针的 C 布局结构体，全零为合法初始位模式。
        let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { mem::zeroed() };
        while addr < upper {
            // SAFETY: mbi 为有效可写的局部结构体，VirtualQuery 只查询本进程地址空间属性。
            let n = unsafe {
                VirtualQuery(
                    addr as *const c_void,
                    &mut mbi,
                    mem::size_of::<MEMORY_BASIC_INFORMATION>(),
                )
            };
            if n == 0 {
                break;
            }
            let region_base = mbi.BaseAddress as usize;
            let region_size = mbi.RegionSize;
            if region_size == 0 {
                break;
            }
            let Some(region_end) = region_base.checked_add(region_size) else {
                break;
            };
            let protect = mbi.Protect;
            let is_rw_private = mbi.State == MEM_COMMIT
                && mbi.Type == MEM_PRIVATE
                && protect == PAGE_READWRITE
                && (protect & (PAGE_GUARD | PAGE_NOACCESS)) == 0;
            if is_rw_private {
                let mut off: usize = 0;
                while off < region_size {
                    let step = (region_size - off).min(CHUNK);
                    let read_len = (step + 32).min(region_size - off);
                    let base_ptr = (region_base + off) as *const u8;
                    buf.resize(read_len, 0);
                    // SAFETY: 区域已核实为 MEM_COMMIT 且 PAGE_READWRITE，read_len 不超出该区域末尾。
                    unsafe {
                        ptr::copy_nonoverlapping(base_ptr, buf.as_mut_ptr(), read_len);
                    }
                    for (idx, chunk) in buf.as_chunks::<8>().0.iter().enumerate() {
                        let v = u64::from_le_bytes(*chunk);
                        let obj_addr = region_base + off + idx * 8;
                        if v == klass_val
                            && obj_addr + 32 <= region_end
                            && is_real_unity_obj(obj_addr)
                        {
                            if out.iter().any(|h| h.0 == obj_addr) {
                                continue;
                            }
                            out.push(ObjectHandle(obj_addr));
                            if out.len() >= max {
                                return out;
                            }
                        }
                    }
                    off += step;
                }
            }
            // 下一区域从当前区域末尾继续（溢出保护）。
            match region_end.checked_add(0xfff).map(|v| v & !0xfff) {
                Some(next) if next > addr => addr = next.max(region_end),
                _ => break,
            }
        }
        out
    }

    fn dict_ref_entries(
        &mut self,
        dict: ObjectHandle,
    ) -> Option<Vec<(ObjectHandle, ObjectHandle)>> {
        if !self.safe_ref_handle(dict) || !self.object_alive(dict) {
            return None;
        }
        let ex = *self.exports()?;
        let get_obj_cls = ex.il2cpp_object_get_class?;
        let get_offset = ex.il2cpp_field_get_offset?;
        let elem_class_fn = ex.il2cpp_class_get_element_class?;
        let from_type = ex.il2cpp_class_from_type?;
        let elem_size_fn = ex.il2cpp_array_element_size?;
        let len_off_fn = ex.il2cpp_offset_of_array_length_in_array_object_header?;
        let get_type = ex.il2cpp_field_get_type?;
        let dict_ptr = dict.0 as Ptr;
        // SAFETY: dict 经纯内存类头校验且为存活对象；以下只读 IL2CPP 元数据与 Entry[] 数组内引用字段，
        // 数组内读取全部经过 VirtualQuery 验证可读性（safe_read_u64），不做无保护裸解引用。
        unsafe {
            let dict_cls = get_obj_cls(dict_ptr);
            if dict_cls.is_null() {
                return None;
            }
            // Dictionary 同时含 _buckets（Int32[]）与 _entries（Entry[]）两个实例数组字段，
            // 须按元素结构（恰好 2 个引用字段 key/value，其余为值类型索引字段）挑选 Entry[]。
            let arr_fields = find_fields_where_raw(&ex, dict_cls, &mut |f| {
                !self_field_is_static_raw(&ex, f) && {
                    let ty = get_type(f);
                    !ty.is_null()
                        && self
                            .field_type_name_of(f)
                            .unwrap_or_default()
                            .ends_with("[]")
                }
            });
            let mut candidates: Vec<(Ptr, usize, usize, Option<usize>, usize)> = Vec::new();
            for &arr_f in &arr_fields {
                let arr_ty = get_type(arr_f);
                if arr_ty.is_null() {
                    continue;
                }
                let entry_arr_cls = from_type(arr_ty);
                if entry_arr_cls.is_null() {
                    continue;
                }
                let entry_cls = elem_class_fn(entry_arr_cls);
                if entry_cls.is_null() {
                    continue;
                }
                let entry_fields = find_fields_where_raw(&ex, entry_cls, &mut |f| {
                    !self_field_is_static_raw(&ex, f)
                });
                // FieldInfo.offset 相对装箱头（含 16 字节对象头），Entry[] 非装箱元素内偏移需减去最小字段偏移。
                let elem_step = elem_size_fn(entry_arr_cls) as usize;
                if !(16..=256).contains(&elem_step) {
                    continue;
                }
                let mut all_offs = Vec::new();
                let mut ref_offs = Vec::new();
                let mut i32_offs = Vec::new();
                for ef in entry_fields {
                    let o = get_offset(ef);
                    if o == usize::MAX {
                        continue;
                    }
                    all_offs.push(o);
                    if !self.field_is_valuetype_ptr(ef) {
                        ref_offs.push(o);
                    } else {
                        let ty = get_type(ef);
                        if !ty.is_null()
                            && let Some(kind_fn) = ex.il2cpp_type_get_type
                            && kind_fn(ty) == ELEMENT_TYPE_I4
                        {
                            i32_offs.push(o);
                        }
                    }
                }
                ref_offs.sort_unstable();
                ref_offs.dedup();
                i32_offs.sort_unstable();
                if ref_offs.len() != 2 || all_offs.is_empty() {
                    continue;
                }
                let min_off = *all_offs.iter().min()?;
                let ko = ref_offs[0].saturating_sub(min_off);
                let vo = ref_offs[1].saturating_sub(min_off);
                let hash_off = i32_offs
                    .first()
                    .map(|o| o.saturating_sub(min_off))
                    .filter(|&ho| ho + 4 <= elem_step);
                if ko + 8 <= elem_step && vo + 8 <= elem_step {
                    candidates.push((arr_f, ko, vo, hash_off, elem_step));
                }
            }
            let [(entries_f, ko, vo, hash_off, elem_step)] = candidates.as_slice() else {
                return None;
            };
            let (entries_f, ko, vo, hash_off, elem_step) =
                (*entries_f, *ko, *vo, *hash_off, *elem_step);
            let get_value = ex.il2cpp_field_get_value?;
            let mut arr_ptr: usize = 0;
            get_value(
                dict_ptr,
                entries_f,
                (&mut arr_ptr as *mut usize).cast::<c_void>(),
            );
            if arr_ptr == 0 || !self.safe_ref_handle(ObjectHandle(arr_ptr)) {
                return None;
            }
            let arr_len = self.array_len(ObjectHandle(arr_ptr))?;
            if arr_len > MAX_ARRAY_LEN {
                return None;
            }
            const MAX_DICT_ENTRIES: usize = 16_384;
            let data_off = (len_off_fn() as usize + 8) & !7usize;
            let mut out = Vec::new();
            for i in 0..arr_len as usize {
                let base = arr_ptr + data_off + i * elem_step;
                if let Some(ho) = hash_off {
                    let Some(hash_code) = safe_read_i32(base + ho) else {
                        continue;
                    };
                    // .NET/IL2CPP Dictionary 已删除或空闲槽的 hashCode 为负数，必须跳过。
                    if hash_code < 0 {
                        continue;
                    }
                }
                let (Some(k), Some(v)) = (
                    safe_read_u64(base + ko).map(|u| u as u64),
                    safe_read_u64(base + vo).map(|u| u as u64),
                ) else {
                    continue;
                };
                if k != 0 && v != 0 {
                    // 触及上限时返回 None 而非静默截断，避免上层把不完整字典当作权威全集。
                    if out.len() >= MAX_DICT_ENTRIES {
                        return None;
                    }
                    out.push((ObjectHandle(k as usize), ObjectHandle(v as usize)));
                }
            }
            Some(out)
        }
    }

    fn find_instance_field_by_type(
        &mut self,
        class: ClassHandle,
        type_name: &str,
    ) -> Option<FieldHandle> {
        let ex = *self.exports()?;
        let non_static = find_fields_where_raw(&ex, class.0 as Ptr, &mut |f| {
            !self_field_is_static_raw(&ex, f)
        });
        let mut found = Vec::new();
        for f in non_static {
            if self.field_type_name_of(f).as_deref() == Some(type_name) {
                found.push(f);
            }
        }
        match found.as_slice() {
            [one] => Some(FieldHandle(*one as usize)),
            _ => None,
        }
    }

    fn create_action3_delegate(
        &mut self,
        method: &MethodInfo,
        cb_param_idx: u32,
        channel: u32,
        _kind: u32,
        _layout: Action3Layout,
    ) -> Option<DelegateRef> {
        bridge::set_bridge_enabled(true);
        self.alloc_native_delegate(
            method,
            cb_param_idx,
            channel,
            action3_trampoline as *const () as usize,
        )
    }

    fn create_predicate_delegate(
        &mut self,
        method: &MethodInfo,
        cb_param_idx: u32,
        channel: u32,
        target_uid: &str,
    ) -> Option<DelegateRef> {
        if !bridge::bind_predicate(channel, target_uid) {
            return None;
        }
        self.alloc_native_delegate(
            method,
            cb_param_idx,
            channel,
            predicate_trampoline as *const () as usize,
        )
    }

    fn free_gc_handle(&mut self, gc_handle: usize) {
        if gc_handle == 0 {
            return;
        }
        if let Some(f) = self.exports().and_then(|e| e.il2cpp_gchandle_free) {
            // SAFETY: gc_handle 来自 il2cpp_gchandle_new（Unity 6000.3 为 64 位句柄），释放后由 GC_TABLE 清零不会二次释放。
            unsafe { f(gc_handle) };
        }
    }
}

impl ProcessRuntime {
    /// 从宿主方法的回调参数类型取得精确闭合委托类，分配对象、填写跳板地址与通道号并建立强 GC 句柄。
    fn alloc_native_delegate(
        &mut self,
        method: &MethodInfo,
        cb_param_idx: u32,
        channel: u32,
        trampoline_addr: usize,
    ) -> Option<DelegateRef> {
        if cb_param_idx >= method.param_count || !pin_self_module(trampoline_addr) {
            return None;
        }
        let ex = self.exports()?;
        let (Some(get_param), Some(from_type), Some(obj_new), Some(gc_new)) = (
            ex.il2cpp_method_get_param,
            ex.il2cpp_class_from_type,
            ex.il2cpp_object_new,
            ex.il2cpp_gchandle_new,
        ) else {
            return None;
        };
        // SAFETY: method 与参数下标已核对；委托字段偏移 +0x10/+0x18/+0x28/+0x40 由实机反汇编确认（m14a-spike 第 2.1 节）。
        unsafe {
            let ty = get_param(method.handle.0 as CPtr, cb_param_idx);
            if ty.is_null() {
                return None;
            }
            let del_cls = from_type(ty);
            if del_cls.is_null() {
                return None;
            }
            let obj = obj_new(del_cls);
            if obj.is_null() {
                return None;
            }
            let b = obj.cast::<u8>();
            ptr::write_unaligned(b.add(0x10).cast::<usize>(), trampoline_addr);
            ptr::write_unaligned(b.add(0x18).cast::<usize>(), trampoline_addr);
            ptr::write_unaligned(b.add(0x28).cast::<usize>(), 0);
            ptr::write_unaligned(b.add(0x40).cast::<usize>(), channel as usize);
            let gc = gc_new(obj, 0);
            if gc == 0 {
                return None;
            }
            Some(DelegateRef {
                object: ObjectHandle(obj as usize),
                gc_handle: gc,
            })
        }
    }
}

/// 用 `GetModuleHandleExW` 的 `PIN` 标志把组件 DLL 永久钉在进程内，避免迟到回调跳入已卸载代码页。
fn pin_self_module(trampoline_addr: usize) -> bool {
    static PIN_ONCE: Once = Once::new();
    static PIN_RESULT: AtomicU32 = AtomicU32::new(0);
    PIN_ONCE.call_once(|| {
        let mut hmod: HMODULE = ptr::null_mut();
        // SAFETY: FROM_ADDRESS 标志下 lpmodulename 传本模块内函数地址；PIN 不需要后续 FreeLibrary。
        let ok = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
                trampoline_addr as *const u16,
                &mut hmod,
            )
        };
        if ok != 0 && !hmod.is_null() {
            PIN_RESULT.store(1, Ordering::Release);
        }
    });
    PIN_RESULT.load(Ordering::Acquire) != 0
}

/// 纯内存有界读取 IL2CPP `System.String`（不调用 IL2CPP 函数，读前经 `VirtualQuery` 校验整段可读）。
fn read_string_pure(s: Ptr, max_units: usize) -> String {
    if s.is_null() {
        return String::new();
    }
    let addr = s as usize;
    let Some(len) = addr.checked_add(0x10).and_then(safe_read_i32) else {
        return String::new();
    };
    if len <= 0 {
        return String::new();
    }
    let n = (len as usize).min(max_units);
    let Some(chars_addr) = addr.checked_add(0x14) else {
        return String::new();
    };
    let byte_len = match n.checked_mul(2) {
        Some(v) => v,
        None => return String::new(),
    };
    let Some(mbi) = safe_read_mbi(chars_addr) else {
        return String::new();
    };
    let region_end = (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize);
    if region_end < chars_addr.saturating_add(byte_len) {
        return String::new();
    }
    let mut units = Vec::with_capacity(n);
    for i in 0..n {
        // SAFETY: 已通过 VirtualQuery 核实 [chars_addr, chars_addr + n * 2) 整段已提交可读。
        let u = unsafe { ptr::read_unaligned((chars_addr + i * 2) as *const u16) };
        units.push(u);
    }
    String::from_utf16_lossy(&units)
}

fn read_ref_ptr_pure(obj: Ptr, off: u32) -> Ptr {
    if obj.is_null() || off == 0 {
        return ptr::null_mut();
    }
    (obj as usize)
        .checked_add(off as usize)
        .and_then(safe_read_u64)
        .map_or(ptr::null_mut(), |v| v as Ptr)
}

fn read_str_field_pure(obj: Ptr, off: u32, max_units: usize) -> String {
    read_string_pure(read_ref_ptr_pure(obj, off), max_units)
}

fn read_i32_pure(obj: Ptr, off: u32) -> i32 {
    if obj.is_null() || off == 0 {
        return 0;
    }
    (obj as usize)
        .checked_add(off as usize)
        .and_then(safe_read_i32)
        .unwrap_or(0)
}

fn read_bool_pure(obj: Ptr, off: u32) -> bool {
    if obj.is_null() || off == 0 {
        return false;
    }
    (obj as usize)
        .checked_add(off as usize)
        .and_then(safe_read_u8)
        .is_some_and(|b| b != 0)
}

/// `Action<Boolean,T2,T3>` 原生跳板：首参 `rcx` 来自 `del+0x40`（通道号）。
/// 只做纯内存读取与有界拷贝，任何迟到回调在桥关闭或槽不可写时被忽略。
extern "C" fn action3_trampoline(ctx: usize, ok_flag: u8, a2: *mut c_void, a3: *mut c_void) {
    if !bridge::bridge_enabled() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let channel = ctx as u32;
        let kind = bridge::with_slot(channel, |s| s.kind()).unwrap_or(0);
        let ok = ok_flag != 0;
        bridge::invoke_action3_reader(channel, |layout| {
            let mut data = crate::bridge::Action3CallbackData::default();
            match kind {
                KIND_CUBE => {
                    data.upgraded = read_bool_pure(a2, layout.cres_upgraded);
                    data.gold_cost = read_i32_pure(a2, layout.cres_gold_cost);
                    data.output_uid = read_str_field_pure(a2, layout.cres_output_uid, 96);
                    data.output_item = read_str_field_pure(a2, layout.cres_output_item, 96);
                    data.error = read_string_pure(a3, 200);
                }
                KIND_AUCTION_UPLOAD => {
                    data.mail_unclaimed = read_i32_pure(a2, layout.mail_unclaimed);
                    data.error = read_str_field_pure(a3, layout.err_error, 160);
                    data.cancel_in = read_i32_pure(a3, layout.err_cancel_in);
                }
                KIND_AUCTION_LIST => {
                    data.enabled = read_bool_pure(a2, layout.list_enabled);
                    data.error = read_string_pure(a3, 200);
                    let list_arr = read_ref_ptr_pure(a2, layout.list_listings);
                    if !list_arr.is_null()
                        && layout.array_len_off >= 16
                        && layout.array_data_off >= 16
                        && let Some(len) = (list_arr as usize)
                            .checked_add(layout.array_len_off as usize)
                            .and_then(safe_read_u64)
                        && len <= 1_000_000
                    {
                        data.total_count = len.min(i32::MAX as usize) as i32;
                        let take = len.min(bridge::LIST_COPY_MAX);
                        for i in 0..take {
                            let Some(elem_addr) = (list_arr as usize)
                                .checked_add(layout.array_data_off as usize)
                                .and_then(|p| p.checked_add(i * 8))
                            else {
                                break;
                            };
                            let Some(elem_raw) = safe_read_u64(elem_addr) else {
                                continue;
                            };
                            let elem = elem_raw as Ptr;
                            if elem.is_null() {
                                continue;
                            }
                            data.listings.push(BridgeListingData {
                                instance_id: read_str_field_pure(elem, layout.al_instance_id, 48),
                                base_item_id: read_str_field_pure(elem, layout.al_base_item, 48),
                                rarity: read_str_field_pure(elem, layout.al_rarity, 24),
                                cancel_in: read_i32_pure(elem, layout.al_cancel_in),
                                pending: read_bool_pure(elem, layout.al_pending),
                                received: read_bool_pure(elem, layout.al_received),
                            });
                        }
                    }
                }
                _ => {}
            }
            (ok, data)
        });
    }));
}

/// `Func<String,Boolean>` 谓词跳板：首参 `rcx` 为通道号，`rdx` 为待比较的 `ItemUid` 字符串。
extern "C" fn predicate_trampoline(ctx: usize, uid_ptr: *const c_void, _extra: usize) -> u8 {
    if !bridge::bridge_enabled() {
        return 0;
    }
    catch_unwind(AssertUnwindSafe(|| {
        if uid_ptr.is_null() {
            return 0;
        }
        let addr = uid_ptr as usize;
        let Some(len) = addr.checked_add(0x10).and_then(safe_read_i32) else {
            return 0;
        };
        if len <= 0 || len as usize > MAX_PRED_UNITS {
            return 0;
        }
        let n = len as usize;
        let Some(chars_addr) = addr.checked_add(0x14) else {
            return 0;
        };
        let Some(mbi) = safe_read_mbi(chars_addr) else {
            return 0;
        };
        let region_end = (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize);
        if region_end < chars_addr.saturating_add(n * 2) {
            return 0;
        }
        let mut units = Vec::with_capacity(n);
        for i in 0..n {
            // SAFETY: 已通过 VirtualQuery 核实整段 UTF-16 字符位于已提交可读区域内。
            let u = unsafe { ptr::read_unaligned((chars_addr + i * 2) as *const u16) };
            units.push(u);
        }
        u8::from(bridge::predicate_match(ctx as u32, &units))
    }))
    .unwrap_or(0)
}

fn is_boxed_valuetype(
    get_class: Option<unsafe extern "C" fn(Ptr) -> Ptr>,
    is_valuetype: Option<unsafe extern "C" fn(CPtr) -> u8>,
    object: Ptr,
) -> bool {
    let (Some(get_class), Some(is_valuetype)) = (get_class, is_valuetype) else {
        return false;
    };
    // SAFETY: object 是 il2cpp_runtime_invoke 返回的非空托管对象；类指针只交回运行时查询。
    let class = unsafe { get_class(object) };
    if class.is_null() {
        return false;
    }
    // SAFETY: class 是运行时返回的非空类指针。
    unsafe { is_valuetype(class.cast_const()) != 0 }
}

fn format_exception(
    format: Option<unsafe extern "C" fn(CPtr, *mut c_char, i32) -> ()>,
    exc: Ptr,
) -> String {
    let Some(format) = format else {
        return "托管异常（无法格式化）".to_owned();
    };
    let mut buf = [0 as c_char; EXCEPTION_BUF];
    // SAFETY: exc 是运行时返回的非空异常对象；缓冲区长度如实传入，运行时写入以 NUL 结尾的文本。
    unsafe { format(exc.cast_const(), buf.as_mut_ptr(), EXCEPTION_BUF as i32) };
    // 无论运行时是否写了结尾 NUL，都强制截断在缓冲区内。
    buf[EXCEPTION_BUF - 1] = 0;
    // SAFETY: buf 至少在最后一个字节处有 NUL。
    let text = unsafe { CStr::from_ptr(buf.as_ptr()) };
    String::from_utf8_lossy(text.to_bytes()).into_owned()
}

fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use deskrawl_exec_proto::{
        Block, Command, Outcome, RefusedReason, Request, Response, host_begin, host_cancel,
        host_init,
    };
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Memory::{CreateFileMappingW, PAGE_READWRITE};

    /// 测试进程扮演宿主：创建映射并持有句柄与视图。
    struct HostMapping {
        handle: HANDLE,
        view: *mut u8,
    }

    impl HostMapping {
        fn create(pid: u32) -> Self {
            let name = to_wide(&shm_name(pid));
            // SAFETY: 页面文件支持的映射；名称以 NUL 结尾；默认安全描述符。
            let handle = unsafe {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    ptr::null(),
                    PAGE_READWRITE,
                    0,
                    SHM_SIZE as u32,
                    name.as_ptr(),
                )
            };
            assert!(!handle.is_null());
            // SAFETY: handle 有效，映射长度为 SHM_SIZE。
            let view =
                unsafe { MapViewOfFile(handle, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, SHM_SIZE) };
            assert!(!view.Value.is_null());
            Self {
                handle,
                view: view.Value.cast::<u8>(),
            }
        }

        fn write(&self, buf: &ShmBuf) {
            // SAFETY: 视图至少 SHM_SIZE 字节，测试中没有并发访问。
            unsafe { ptr::copy_nonoverlapping(buf.as_ptr(), self.view, SHM_SIZE) };
        }

        fn read(&self) -> ShmBuf {
            let mut out = [0u8; SHM_SIZE];
            // SAFETY: 同上。
            unsafe { ptr::copy_nonoverlapping(self.view.cast_const(), out.as_mut_ptr(), SHM_SIZE) };
            out
        }
    }

    impl Drop for HostMapping {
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

    fn request(command: Command) -> Request {
        Request {
            command,
            adapter_digest: [0; 32],
            expected_signature: 0,
            // SAFETY: 无参数。
            deadline_ms: unsafe { GetTickCount64() } + 60_000,
        }
    }

    #[test]
    fn probe_and_unload_through_real_shared_memory() {
        // 用一个不会与真实进程冲突的虚构宿主编号。
        let pid = u32::MAX - std::process::id();
        let host = HostMapping::create(pid);
        let mut local = [0u8; SHM_SIZE];
        host_init(&mut local, pid);
        host_begin(&mut local, &request(Command::Probe)).unwrap();
        host.write(&local);

        process(pid);
        let after = host.read();
        let block = Block::decode(&after).unwrap();
        assert_eq!(block.state, State::Done);
        assert_eq!(block.done_seq, 1);
        // 测试进程没有 GameAssembly.dll：线程核对不通过，但响应完整合法。
        let response = Response::decode(&after).unwrap();
        assert_eq!(
            response.outcome,
            Outcome::Refused(RefusedReason::ThreadMismatch)
        );
        assert_eq!(
            response.callback_thread_id,
            ProcessPlatform.current_thread_id()
        );

        // 重复投递同一条消息不会再次处理。
        process(pid);
        assert_eq!(host.read(), after);

        let mut local = after;
        host_begin(&mut local, &request(Command::Unload)).unwrap();
        host.write(&local);
        process(pid);
        let response = Response::decode(&host.read()).unwrap();
        assert_eq!(response.outcome, Outcome::Ok);
        assert!(
            SESSION.lock().map(|g| g.is_none()).unwrap_or(false),
            "Unload 后会话已释放"
        );
    }

    #[test]
    fn cancelled_request_in_shared_memory_is_not_claimed() {
        let pid = u32::MAX - std::process::id() - 1;
        let host = HostMapping::create(pid);
        let mut local = [0u8; SHM_SIZE];
        host_init(&mut local, pid);
        host_begin(&mut local, &request(Command::Probe)).unwrap();
        host_cancel(&mut local).unwrap();
        host.write(&local);
        let view = SharedView::open(pid).unwrap();
        assert!(!view.try_claim(), "已撤销的请求不能被领取");
        assert_eq!(host.read(), local);
    }

    #[test]
    fn opening_missing_mapping_fails() {
        assert!(SharedView::open(u32::MAX - std::process::id() - 2).is_err());
    }
}
