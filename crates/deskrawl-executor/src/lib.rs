//! deskrawl_auto 的进程内执行器组件（`docs/executor-spec.md` 第 4 节）。
//!
//! 宿主（`deskrawl_auto`）用 `SetWindowsHookExW(WH_GETMESSAGE, …, 游戏窗口线程)` 让 Windows 把本
//! DLL 加载进游戏进程；宿主写好共享内存中的请求后向游戏窗口投递注册消息，组件在钩子回调
//! （即游戏窗口线程的消息泵）中处理它，结果写回同一块共享内存。
//!
//! - [`handle_request`]：纯安全 Rust 的请求处理，只经 [`Platform`] 与 [`Il2cppRuntime`] 接触外界；
//! - [`check_payload`]：`Arm` 的进程内逐项核对；
//! - `sys` 模块：`DllMain`、导出的钩子回调与版本函数、共享内存映射、Win32 与 IL2CPP 的生产实现，
//!   是本 crate 唯一允许 `unsafe` 的位置。
//!
//! 组件不创建线程，`DllMain` 不做任何工作，不写游戏内存，不修改游戏文件、注册表或 PlayerPrefs。
//! 回调中的 panic 在 FFI 边界被捕获并转成 `Failed/Internal` 响应（因此工作区发布配置为
//! `panic = "unwind"`，见 `docs/architecture.md`）。

mod arm;
pub mod bridge;
mod handler;
mod m14;
mod m16;
mod managed;
pub mod runtime;
mod state;
mod sys;

pub use arm::{
    ArmCheckError, ManagedArmError, MoveCheckError, check_entries, check_m14_payload,
    check_m16_payload, check_managed_payload, check_move_entries, check_payload, check_reads,
};
pub use handler::{COMPONENT_VERSION, HandleReport, SkipReason, handle_request};
pub use runtime::{
    Arg, ClassHandle, DelegateRef, FieldHandle, Il2cppRuntime, InvokeResult, ManagedObject,
    MethodHandle, MethodInfo, ModuleInfo, ObjectHandle, Platform, ReturnKind, SaveBusyRule,
    StaticFieldRead, Value,
};
pub use state::{
    ArmedSet, ExecutorState, M14ArmedSet, M16ArmedSet, ManagedArmedSet, ReentryFlag, ReentryToken,
    ResolvedEntry, ResolvedM14Field, ResolvedM14Method, ResolvedM14Singleton, ResolvedM16Field,
    ResolvedM16Method, ResolvedM16Singleton, ResolvedManagedField, ResolvedManagedMethod,
    ResolvedManagedSingleton, ResolvedMove, ResolvedReceiver, ThreadRecord,
};
pub use sys::{deskrawl_executor_hook_proc, deskrawl_executor_version};

/// 注册窗口消息的名称；名称含协议版本，协议升级后新旧组件不会响应对方的消息。
pub const HOOK_MESSAGE_NAME: &str = "deskrawl_auto.executor.v4";

/// 共享内存名称前缀，后接宿主进程编号。
pub const SHM_NAME_PREFIX: &str = "Local\\deskrawl_auto.executor.";

/// 钩子回调的导出名。
pub const HOOK_PROC_SYMBOL: &str = "deskrawl_executor_hook_proc";

/// 版本函数的导出名。
pub const VERSION_SYMBOL: &str = "deskrawl_executor_version";

/// 组件 DLL 的文件名（`cargo build` 的 cdylib 输出）。
pub const DLL_FILE_NAME: &str = "deskrawl_executor.dll";

/// 游戏进程中 IL2CPP 运行时所在的模块。
pub const GAME_ASSEMBLY_MODULE: &str = "GameAssembly.dll";

/// 宿主进程 `host_pid` 的共享内存名称。
pub fn shm_name(host_pid: u32) -> String {
    format!("{SHM_NAME_PREFIX}{host_pid}")
}
