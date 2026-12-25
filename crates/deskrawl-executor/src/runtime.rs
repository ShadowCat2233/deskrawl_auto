//! 系统与 IL2CPP 运行时的抽象（`docs/executor-spec.md` 第 4.3 节）。
//!
//! 命令处理只经这两个 trait 接触外界：生产实现在 `sys` 模块，测试用假实现。
//! 句柄只是不透明的数值，安全代码只能原样传回运行时，不能解引用。

use std::path::PathBuf;

/// IL2CPP 类的不透明句柄（运行时元数据，进程存续期间有效，可以跨回调缓存）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClassHandle(pub usize);

/// IL2CPP 方法的不透明句柄（运行时元数据，可以跨回调缓存）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MethodHandle(pub usize);

/// 托管对象的不透明句柄。只在一次回调内使用，组件从不跨回调保存它。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ObjectHandle(pub usize);

/// 运行时报告的方法信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodInfo {
    /// 方法句柄，调用时交回运行时。
    pub handle: MethodHandle,
    /// metadata token。
    pub token: u32,
    /// 是否静态方法。
    pub is_static: bool,
    /// 运行时报告的参数个数。
    pub param_count: u32,
    /// 参数类型全名，按参数顺序。
    pub param_types: Vec<String>,
    /// 返回类型全名。
    pub return_type: String,
    /// 方法代码入口地址。
    pub code_address: usize,
}

/// 读取到的托管对象。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagedObject {
    /// 对象句柄。
    pub handle: ObjectHandle,
    /// `UnityEngine.Object` 的原生指针字段非 0（原生对象未被销毁）。
    pub alive: bool,
}

/// 读取声明类型上一个静态字段的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StaticFieldRead {
    /// 字段类型就是声明类型自身（单例字段）。
    pub self_typed: bool,
    /// 字段当前的值；为空时是 `None`。
    pub object: Option<ManagedObject>,
}

/// 调用参数。白名单里只有分解需要一个品质值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arg {
    /// 32 位整数（品质枚举按其底层整数传入）。
    Int32(i32),
}

/// 期望的返回值形状，由条目的逻辑名决定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReturnKind {
    /// 无返回值（出售）。
    Void,
    /// 装箱的 `Int32`（分解件数）。
    Int32,
    /// 装箱的 `ValueTuple<Int32, Int32>`（存入格数、未放入格数）。
    Int32Pair,
}

/// 调用返回的值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value {
    /// 没有返回值（或返回了空引用）。
    Void,
    /// 一个整数。
    Int32(i32),
    /// 两个整数。
    Int32Pair(i32, i32),
}

/// 一次调用的结果。原生错误无法捕获，不在此列。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvokeResult {
    /// 正常返回。
    Ok(Value),
    /// 游戏方法抛出托管异常，附异常文本。
    ManagedException(String),
}

/// 进程中加载的 `GameAssembly.dll`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleInfo {
    /// 模块基址。
    pub base: usize,
    /// 模块文件路径。
    pub path: PathBuf,
    /// 文件字节数。
    pub size: u64,
    /// 文件修改时间（Unix 秒）。
    pub mtime_unix: i64,
}

/// 系统信息：线程、时钟与模块。
pub trait Platform {
    /// 当前线程编号。
    fn current_thread_id(&self) -> u32;
    /// 本进程第一个可见顶层窗口所属的线程编号；找不到窗口时为 `None`。
    fn window_thread_id(&self) -> Option<u32>;
    /// 系统范围的单调时钟（毫秒），与宿主写入截止时间所用的时钟相同。
    fn monotonic_ms(&self) -> u64;
    /// 高精度单调时钟（微秒），只用于计算执行耗时。
    fn monotonic_us(&self) -> u64;
    /// 进程中加载的 `GameAssembly.dll`；没有加载时为 `None`。
    fn game_assembly(&self) -> Option<ModuleInfo>;
}

/// IL2CPP 运行时。所有方法都只能在游戏主线程调用。
pub trait Il2cppRuntime {
    /// 按映像名、命名空间与类型名查找类。
    fn resolve_class(&mut self, image: &str, namespace: &str, name: &str) -> Option<ClassHandle>;
    /// 在类上按 token 查找方法。
    fn find_method_by_token(&mut self, class: ClassHandle, token: u32) -> Option<MethodInfo>;
    /// 读取进程内 `[address, address + len)` 的代码字节；不可读或不在 `GameAssembly.dll` 内时为 `None`。
    fn read_code_bytes(&mut self, address: usize, len: usize) -> Option<Vec<u8>>;
    /// 读取类上的静态字段；字段不存在或不是静态字段时为 `None`。
    fn static_field_object(&mut self, class: ClassHandle, field: &str) -> Option<StaticFieldRead>;
    /// 调用方法，`ret` 决定如何解释返回的对象。
    fn invoke(
        &mut self,
        method: &MethodInfo,
        receiver: Option<ObjectHandle>,
        args: &[Arg],
        ret: ReturnKind,
    ) -> InvokeResult;
    /// `il2cpp_is_vm_thread(null)` 为真。
    fn is_vm_thread(&mut self) -> bool;
    /// `il2cpp_thread_current()` 非空。
    fn thread_attached(&mut self) -> bool;
    /// 存档系统“忙”标志；无法可靠读取时为 `None`（调用方视为“不能确认不忙”而拒绝）。
    fn save_system_busy(&mut self) -> Option<bool>;
    /// 游戏状态是否允许批量动作；无法可靠读取时为 `None`（调用方不额外拒绝，由宿主外部只读检查）。
    fn game_state_allows(&mut self) -> Option<bool>;
    /// 按 `deskrawl_exec_proto::inventory_signature` 计算的当前背包摘要；读不到时为 `None`。
    fn inventory_digest(&mut self) -> Option<u64>;
}
