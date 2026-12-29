//! 组件跨回调保留的状态（`docs/executor-spec.md` 第 4.3 节）。

use std::sync::atomic::{AtomicBool, Ordering};

use deskrawl_exec_proto::{
    ActionKey, FieldKey, M14Actions, M14ArmPayload, M14Constants, M14MethodKey, M14SingletonKey,
    M16ArmPayload, M16Constants, M16MethodKey, M16SingletonKey, ManagedArmPayload,
    ManagedConstants, ManagedKey, ManagedMethodMode, MoveKey, Reads, SingletonKey,
};

use crate::runtime::{ClassHandle, FieldHandle, MethodInfo, SaveBusyRule};

/// 接收对象的位置：声明类型与静态字段名。只缓存位置，不缓存对象本身。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedReceiver {
    /// 单例所在的类。
    pub class: ClassHandle,
    /// 静态字段名。
    pub field: String,
}

/// `Arm` 时核对通过的一个条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedEntry {
    /// 逻辑名。
    pub key: ActionKey,
    /// 解析出的方法。
    pub method: MethodInfo,
    /// 接收对象；静态方法为 `None`。
    pub receiver: Option<ResolvedReceiver>,
    /// 允许的分解品质值；其他条目为空。
    pub args: Vec<u32>,
}

/// `Arm` 时核对通过的一个搬运条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedMove {
    /// 逻辑名。
    pub key: MoveKey,
    /// 解析出的方法。
    pub method: MethodInfo,
    /// 接收对象（搬运方法都是实例方法，必有）。
    pub receiver: Option<ResolvedReceiver>,
}

/// 已启用的三个条目，以及启用时的适配包标识摘要与原始条目（供 `Probe` 重新核对）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArmedSet {
    /// 适配包标识摘要；之后的请求必须携带同一个摘要。
    pub adapter_digest: [u8; 32],
    /// `GameAssembly.dll` 的大小与修改时间。
    pub assembly: (u64, i64),
    /// 原始条目，`Probe` 用它重新做一次进程内核对。
    pub entries: Vec<deskrawl_exec_proto::ExecutorEntry>,
    /// 核对通过的三个条目，顺序与 `entries` 无关，按逻辑名查找。
    pub resolved: Vec<ResolvedEntry>,
    /// 原始搬运条目（`actions.json` 未提供 `moves` 时为空）。
    pub move_entries: Vec<deskrawl_exec_proto::ExecutorEntry>,
    /// 核对通过的搬运条目（可为空）。
    pub resolved_moves: Vec<ResolvedMove>,
    /// 原始读取规则，`Probe` 用它重新核对。
    pub reads: deskrawl_exec_proto::Reads,
    /// 核对通过的存档系统“忙”标志读取规则。
    pub save_busy: SaveBusyRule,
}

impl ArmedSet {
    /// 按逻辑名取已核对的条目。
    pub fn get(&self, key: ActionKey) -> Option<&ResolvedEntry> {
        self.resolved.iter().find(|e| e.key == key)
    }

    /// 按搬运逻辑名取已核对的条目；未提供 `moves` 或未启用时为 `None`。
    pub fn get_move(&self, key: MoveKey) -> Option<&ResolvedMove> {
        self.resolved_moves.iter().find(|e| e.key == key)
    }
}

/// `ArmManaged` 时核对通过的一个托管方法条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedManagedMethod {
    /// 逻辑名。
    pub key: ManagedKey,
    /// 接收模式（决定调用时如何取接收者）。
    pub mode: ManagedMethodMode,
    /// 解析出的方法。
    pub method: MethodInfo,
    /// 单例接收者位置（仅 `Singleton` 模式有值）。
    pub receiver: Option<ResolvedReceiver>,
}

/// `ArmManaged` 时核对通过的一个单例位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedManagedSingleton {
    /// 单例逻辑名。
    pub key: SingletonKey,
    /// 单例声明类。
    pub class: ClassHandle,
    /// 自类型静态字段名。
    pub static_field: String,
}

/// `ArmManaged` 时核对通过的一个字段位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedManagedField {
    /// 字段逻辑名。
    pub key: FieldKey,
    /// 字段句柄。
    pub field: FieldHandle,
    /// 是否静态字段。
    pub is_static: bool,
}

/// `ArmManaged` 核对通过后原子替换的托管启用集合；与 `ArmedSet` 独立共存。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedArmedSet {
    /// 适配包标识摘要。
    pub adapter_digest: [u8; 32],
    /// 原始 `ArmManaged` 载荷（供 `Probe` 完整重核对）。
    pub payload: ManagedArmPayload,
    /// 核对通过的 31 个方法。
    pub resolved_methods: Vec<ResolvedManagedMethod>,
    /// 核对通过的 8 个单例位置。
    pub singletons: Vec<ResolvedManagedSingleton>,
    /// 核对通过的 29 个字段。
    pub fields: Vec<ResolvedManagedField>,
    /// 13 个枚举/状态常量。
    pub constants: ManagedConstants,
    /// 核对通过的存档系统“忙”标志读取规则。
    pub save_busy: SaveBusyRule,
}

impl ManagedArmedSet {
    /// 按逻辑名取托管方法。
    pub fn get_method(&self, key: ManagedKey) -> Option<&ResolvedManagedMethod> {
        self.resolved_methods.iter().find(|m| m.key == key)
    }

    /// 按逻辑名取单例位置。
    pub fn get_singleton(&self, key: SingletonKey) -> Option<&ResolvedManagedSingleton> {
        self.singletons.iter().find(|s| s.key == key)
    }

    /// 按逻辑名取字段句柄。
    pub fn get_field(&self, key: FieldKey) -> Option<FieldHandle> {
        self.fields.iter().find(|f| f.key == key).map(|f| f.field)
    }

    /// 原始 `reads` 规则。
    pub fn reads(&self) -> &Reads {
        &self.payload.managed.reads
    }
}

/// `ArmM14` 时核对通过的一个方法条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedM14Method {
    /// 逻辑键。
    pub key: M14MethodKey,
    /// 接收模式（静态或单例）。
    pub mode: ManagedMethodMode,
    /// 解析出的方法。
    pub method: MethodInfo,
    /// 单例接收者位置（仅单例模式有值）。
    pub receiver: Option<ResolvedReceiver>,
}

/// `ArmM14` 时核对通过的单例位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedM14Singleton {
    /// 单例逻辑键。
    pub key: M14SingletonKey,
    /// 声明类句柄。
    pub class: ClassHandle,
    /// 自类型静态字段名。
    pub static_field: String,
}

/// `ArmM14` 时核对通过的字段位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedM14Field {
    /// 字段逻辑键文本。
    pub key: String,
    /// 字段句柄。
    pub field: FieldHandle,
}

/// `ArmM14` 核对通过后原子替换的启用集合；与 `managed` 槽相互独立。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M14ArmedSet {
    /// 适配包标识摘要。
    pub adapter_digest: [u8; 32],
    /// 原始 `ArmM14` 载荷（供 `Probe` 完整重核对）。
    pub payload: M14ArmPayload,
    /// 核对通过的 19 个方法。
    pub resolved_methods: Vec<ResolvedM14Method>,
    /// 核对通过的 8 个单例位置。
    pub singletons: Vec<ResolvedM14Singleton>,
    /// 核对通过的 48 个字段句柄。
    pub fields: Vec<ResolvedM14Field>,
    /// 3 个枚举常量。
    pub constants: M14Constants,
    /// 核对通过的存档系统“忙”标志读取规则。
    pub save_busy: SaveBusyRule,
}

impl M14ArmedSet {
    /// 按逻辑键取 M14 方法。
    pub fn get_method(&self, key: M14MethodKey) -> Option<&ResolvedM14Method> {
        self.resolved_methods.iter().find(|m| m.key == key)
    }

    /// 按逻辑键取 M14 单例位置。
    pub fn get_singleton(&self, key: M14SingletonKey) -> Option<&ResolvedM14Singleton> {
        self.singletons.iter().find(|s| s.key == key)
    }

    /// 按字段键文本取字段句柄。
    pub fn get_field(&self, key: &str) -> Option<FieldHandle> {
        self.fields.iter().find(|f| f.key == key).map(|f| f.field)
    }

    /// 原始 `M14Actions` 描述。
    pub fn actions(&self) -> &M14Actions {
        &self.payload.m14
    }
}

/// `ArmM16` 核对通过的一个方法条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedM16Method {
    /// 逻辑键。
    pub key: M16MethodKey,
    /// 接收模式。
    pub mode: ManagedMethodMode,
    /// 解析出的方法。
    pub method: MethodInfo,
    /// 单例接收者位置（仅 `Singleton` 模式有值）。
    pub receiver: Option<ResolvedReceiver>,
}

/// `ArmM16` 核对通过的一个单例位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedM16Singleton {
    /// 单例逻辑键。
    pub key: M16SingletonKey,
    /// 声明类。
    pub class: ClassHandle,
    /// 自类型静态字段名。
    pub static_field: String,
}

/// `ArmM16` 核对通过的一个字段位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedM16Field {
    /// 字段逻辑键文本。
    pub key: String,
    /// 字段句柄。
    pub field: FieldHandle,
}

/// `ArmM16` 核对通过后原子替换的启用集合；与 `managed`、`m14` 槽相互独立。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M16ArmedSet {
    /// 适配包标识摘要。
    pub adapter_digest: [u8; 32],
    /// 原始 `ArmM16` 载荷（供 `Probe` 完整重核对）。
    pub payload: M16ArmPayload,
    /// 核对通过的 11 个方法。
    pub resolved_methods: Vec<ResolvedM16Method>,
    /// 核对通过的 5 个单例位置。
    pub singletons: Vec<ResolvedM16Singleton>,
    /// 核对通过的 18 个字段句柄。
    pub fields: Vec<ResolvedM16Field>,
    /// 3 个枚举常量。
    pub constants: M16Constants,
    /// 核对通过的存档系统“忙”标志读取规则。
    pub save_busy: SaveBusyRule,
    /// `RecipeData` 类句柄（`recipe_ingredients` 字段声明类，Arm 时核对类名为 `RecipeData`）。
    pub recipe_class: ClassHandle,
    /// `DialogueInteractable` 类句柄（`di_merchant_stock` 字段声明类，Arm 时核对类名，仅缓存类元数据句柄）。
    pub dialogue_class: ClassHandle,
}

impl M16ArmedSet {
    /// 按逻辑键取方法。
    pub fn get_method(&self, key: M16MethodKey) -> Option<&ResolvedM16Method> {
        self.resolved_methods.iter().find(|m| m.key == key)
    }

    /// 按逻辑键取单例位置。
    pub fn get_singleton(&self, key: M16SingletonKey) -> Option<&ResolvedM16Singleton> {
        self.singletons.iter().find(|s| s.key == key)
    }

    /// 按字段键文本取字段句柄。
    pub fn get_field(&self, key: &str) -> Option<FieldHandle> {
        self.fields.iter().find(|f| f.key == key).map(|f| f.field)
    }
}

/// 第一次处理时记录的线程编号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadRecord {
    /// 钩子回调线程。
    pub callback: u32,
    /// 游戏窗口线程。
    pub window: u32,
}

/// 组件状态。
#[derive(Debug, Default)]
pub struct ExecutorState {
    pub(crate) armed: Option<ArmedSet>,
    pub(crate) managed: Option<ManagedArmedSet>,
    pub(crate) m14: Option<M14ArmedSet>,
    pub(crate) m16: Option<M16ArmedSet>,
    pub(crate) threads: Option<ThreadRecord>,
    pub(crate) in_progress: bool,
    pub(crate) last_seq: u64,
}

impl ExecutorState {
    /// 新状态：未启用、未记录线程。
    pub fn new() -> Self {
        Self::default()
    }

    /// 是否已启用。
    pub fn is_armed(&self) -> bool {
        self.armed.is_some()
    }

    /// 已启用的条目。
    pub fn armed(&self) -> Option<&ArmedSet> {
        self.armed.as_ref()
    }

    /// 托管槽是否已启用。
    pub fn is_managed_armed(&self) -> bool {
        self.managed.is_some()
    }

    /// 已启用的托管集合。
    pub fn managed(&self) -> Option<&ManagedArmedSet> {
        self.managed.as_ref()
    }

    /// M14 槽是否已启用。
    pub fn is_m14_armed(&self) -> bool {
        self.m14.is_some()
    }

    /// 已启用的 M14 集合。
    pub fn m14(&self) -> Option<&M14ArmedSet> {
        self.m14.as_ref()
    }

    /// M16 槽是否已启用。
    pub fn is_m16_armed(&self) -> bool {
        self.m16.is_some()
    }

    /// 已启用的 M16 集合。
    pub fn m16(&self) -> Option<&M16ArmedSet> {
        self.m16.as_ref()
    }

    /// 记录的线程编号。
    pub fn threads(&self) -> Option<ThreadRecord> {
        self.threads
    }

    /// 上次领取的请求序号。
    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    /// 是否正在处理一个请求（用于检测重入）。
    pub fn in_progress(&self) -> bool {
        self.in_progress
    }

    /// 标记正在处理（测试用来模拟嵌套进入）。
    pub fn set_in_progress(&mut self, value: bool) {
        self.in_progress = value;
    }

    /// 清除启用状态与全部缓存（`Unload`，或宿主进程编号变化后换了一块共享内存）。
    pub fn clear(&mut self) {
        self.armed = None;
        self.managed = None;
        self.m14 = None;
        self.m16 = None;
        self.threads = None;
        self.last_seq = 0;
    }
}

/// 模块级重入标志：处理期间再进入的回调直接放行不处理。
///
/// 游戏主线程在执行托管代码时可能泵消息（模态对话框、覆盖层），钩子回调会被嵌套调用；
/// 嵌套的调用不能再碰共享内存与运行时，否则会在一次批量调用中途开始另一次。
#[derive(Debug)]
pub struct ReentryFlag(AtomicBool);

impl ReentryFlag {
    /// 未进入状态。
    pub const fn new() -> Self {
        Self(AtomicBool::new(false))
    }

    /// 尝试进入；已在处理中时返回 `None`。返回的令牌被丢弃时自动退出。
    pub fn try_enter(&self) -> Option<ReentryToken<'_>> {
        self.0
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| ReentryToken(&self.0))
    }

    /// 当前是否在处理中。
    pub fn is_entered(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

impl Default for ReentryFlag {
    fn default() -> Self {
        Self::new()
    }
}

/// 进入令牌；丢弃时（包括 panic 展开时）清除标志。
#[derive(Debug)]
pub struct ReentryToken<'a>(&'a AtomicBool);

impl Drop for ReentryToken<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
