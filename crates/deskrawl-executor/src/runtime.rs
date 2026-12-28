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

/// IL2CPP 字段的不透明句柄（运行时元数据，可以跨回调缓存）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FieldHandle(pub usize);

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

/// 调用参数。仅允许白名单原语使用的标量与对象引用，绝不暴露任意指针数值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arg {
    /// 32 位整数（品质枚举按其底层整数传入）。
    Int32(i32),
    /// 布尔参数（`Bool` 槽按 `u8` 传递）。
    Bool(bool),
    /// 引用类型参数（指向存放该对象指针变量的地址槽，对象句柄本身不手工取地址）。
    Ref(ObjectHandle),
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
    /// 装箱的 `Boolean`（搬运是否成功）。
    Bool,
    /// 引用类型返回值（不拆箱，直接包装对象指针；null 为 `ObjectHandle(0)`）。
    Object,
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
    /// 布尔值。
    Bool(bool),
    /// 引用类型对象句柄（`0` 表示 null）。
    Object(ObjectHandle),
}

/// 自建原生委托的对象句柄与保活它的 GC 句柄（`gc_handle` 由桥状态表统一释放）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DelegateRef {
    /// 委托托管对象句柄（作为 `Arg::Ref` 传给宿主方法）。
    pub object: ObjectHandle,
    /// `il2cpp_gchandle_new` 返回的非 0 句柄。
    pub gc_handle: usize,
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

/// `Arm` 时核对通过的存档系统“忙”标志读取规则。只缓存类、静态字段名与字段句柄，不缓存对象。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveBusyRule {
    /// 存档系统类。
    pub class: ClassHandle,
    /// 单例静态字段名。
    pub static_field: String,
    /// “忙”布尔实例字段。
    pub field: FieldHandle,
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
    /// 类自身声明的、对象内偏移等于 `offset` 的 `System.Boolean` 实例字段；没有时为 `None`。
    fn instance_bool_field(&mut self, class: ClassHandle, offset: u32) -> Option<FieldHandle>;
    /// 读取 `object`（必须是 `class` 或其子类的实例）上的布尔字段；对象类型不符、读取失败或
    /// 字节不是 0/1 时为 `None`。
    fn read_bool_field(
        &mut self,
        object: ObjectHandle,
        class: ClassHandle,
        field: FieldHandle,
    ) -> Option<bool>;
    /// 核对 `sub` 是否与 `sup` 相同或是其子类（默认返回 `true`，生产运行时查 IL2CPP 继承关系）。
    fn is_subclass_or_same(&mut self, _sub: ClassHandle, _sup: ClassHandle) -> bool {
        true
    }
    /// 核对方法第 `index` 个参数是否为 32 位整数或 32 位底层枚举（默认返回 `true`，生产运行时查 IL2CPP 类型）。
    fn param_is_i32_or_enum(&mut self, _method: MethodHandle, _index: u32) -> bool {
        true
    }
    /// 在类（仅自身声明字段表）中查找静态属性匹配且运行时偏移等于 `offset` 的字段句柄。
    /// 静态字段的 `il2cpp_field_get_offset` 是静态块相对偏移，会与实例字段偏移数值重叠，必须按 `is_static` 过滤。
    fn find_field_at_offset(
        &mut self,
        class: ClassHandle,
        offset: u32,
        is_static: bool,
    ) -> Option<FieldHandle>;
    /// 字段类型全名（`il2cpp_type_get_name`）。
    fn field_type_name(&mut self, field: FieldHandle) -> Option<String>;
    /// 字段是否为静态字段（`FieldAttributes.Static`）。
    fn field_is_static(&mut self, field: FieldHandle) -> bool;
    /// 方法第 `index` 个参数是否为引用类型（非值类型）；默认保守返回 `false`。
    fn param_is_reference(&mut self, _method: MethodHandle, _index: u32) -> bool {
        false
    }
    /// 静态字段元数据核对：返回 `(self_typed, is_static)`，不要求单例对象当前非空。
    /// 默认实现借助 `static_field_object`（对象为空时同样能给出 `self_typed`）。
    fn field_static_info(
        &mut self,
        class: ClassHandle,
        static_field: &str,
    ) -> Option<(bool, bool)> {
        let read = self.static_field_object(class, static_field)?;
        Some((read.self_typed, true))
    }
    /// 对象是否有效存活：非空句柄；若为 `UnityEngine.Object` 子类还要求 `m_CachedPtr != 0`。
    fn object_alive(&mut self, object: ObjectHandle) -> bool;
    /// 读取实例布尔字段（`object` 必须非空存活，`field` 非静态）；读取失败或字节非 0/1 返回 `None`。
    fn read_bool(&mut self, object: ObjectHandle, field: FieldHandle) -> Option<bool>;
    /// 读取实例 `Int32`/枚举字段（4 字节）。
    fn read_i32(&mut self, object: ObjectHandle, field: FieldHandle) -> Option<i32>;
    /// 读取实例引用字段；`Some(ObjectHandle(0))` 表示 null 引用，`None` 表示读取失败。
    fn read_ref(&mut self, object: ObjectHandle, field: FieldHandle) -> Option<ObjectHandle>;
    /// 读取静态布尔字段（`field` 必须静态）。
    fn read_static_bool(&mut self, field: FieldHandle) -> Option<bool>;
    /// 读取静态 `Int32`/枚举字段（`field` 必须静态）。
    fn read_static_i32(&mut self, field: FieldHandle) -> Option<i32>;
    /// 引用类型数组长度；非数组或读取失败返回 `None`。
    fn array_len(&mut self, array: ObjectHandle) -> Option<u32>;
    /// 读取引用类型数组第 `index` 个元素（越界返回 `None`；该元素为 null 时返回 `ObjectHandle(0)`）。
    fn array_ref_at(&mut self, array: ObjectHandle, index: u32) -> Option<ObjectHandle>;
    /// 读取 `List<T>` 的底层数组与元素数（严格核对 `0 <= size <= array_len <= 65536`）。
    fn list_snapshot(&mut self, list: ObjectHandle) -> Option<(ObjectHandle, u32)>;
    /// 构造托管 `System.String`（仅允许 `[A-Za-z0-9_-]`，长度 `1..=64`）。
    fn string_new_ascii(&mut self, text: &str) -> Option<ObjectHandle>;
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
    /// 引用数组对象头内长度字段字节偏移与元素区起始字节偏移。
    fn array_header_offsets(&mut self) -> Option<(u32, u32)> {
        None
    }
    /// 字段在所属对象内的字节偏移（仅非静态字段；`il2cpp_field_get_offset`）。
    fn field_offset_of(&mut self, _field: FieldHandle) -> Option<u32> {
        None
    }
    /// 读取 `System.Single`（4 字节浮点）实例字段。
    fn read_f32(&mut self, _object: ObjectHandle, _field: FieldHandle) -> Option<f32> {
        None
    }
    /// 构造任意非空 UTF-8 托管字符串（内部白名单方法用，不受 `string_new_ascii` 字符集限制）。
    fn string_new_utf8(&mut self, _text: &str) -> Option<ObjectHandle> {
        None
    }
    /// 读取托管 `System.String` 文本；null 或读取失败返回 `None`（空字符串返回 `Some("")`）。
    fn read_string(&mut self, _s: ObjectHandle) -> Option<String> {
        None
    }
    /// 按方法第 `param_index` 个参数声明的 `String[]` 类型创建字符串数组并填入元素。
    fn string_array_new(
        &mut self,
        _method: &MethodInfo,
        _param_index: u32,
        _items: &[ObjectHandle],
    ) -> Option<ObjectHandle> {
        None
    }
    /// 枚举 `Dictionary<string, T>`（T 为引用类型）的键值对引用句柄；最多返回 2048 项。
    fn dict_ref_entries(
        &mut self,
        _dict: ObjectHandle,
    ) -> Option<Vec<(ObjectHandle, ObjectHandle)>> {
        None
    }
    /// 只读扫描本进程 IL2CPP 私有堆，返回首字段（对象头类指针）等于 `class` 的候选托管对象句柄
    ///（最多 `max` 个）。只用于在当前回调内按内容签名进一步过滤，调用方仍需核对字段合法性。
    fn instances_of_class(&mut self, _class: ClassHandle, _max: usize) -> Vec<ObjectHandle> {
        Vec::new()
    }
    /// 纯内存（不调任何 IL2CPP 函数）校验一个引用句柄是否像合法托管对象：
    /// 类指针可读、类含可读 `image` 与 ASCII `name` 指针。返回 `false` 时绝不应对其调用 IL2CPP 导出。
    fn safe_ref_handle(&mut self, h: ObjectHandle) -> bool {
        h.0 != 0
    }
    /// 在类自身声明的非静态字段中按运行时字段类型全名找唯一字段句柄。
    fn find_instance_field_by_type(
        &mut self,
        _class: ClassHandle,
        _type_name: &str,
    ) -> Option<FieldHandle> {
        None
    }
    /// 为宿主方法第 `cb_param_idx` 个参数创建闭合 `Action<Boolean,T2,T3>` 原生委托并绑定异步通道。
    fn create_action3_delegate(
        &mut self,
        _method: &MethodInfo,
        _cb_param_idx: u32,
        _channel: u32,
        _kind: u32,
        _layout: crate::bridge::Action3Layout,
    ) -> Option<DelegateRef> {
        None
    }
    /// 为宿主方法第 `cb_param_idx` 个参数创建闭合 `Func<String,Boolean>` 谓词委托并绑定目标 UID。
    fn create_predicate_delegate(
        &mut self,
        _method: &MethodInfo,
        _cb_param_idx: u32,
        _channel: u32,
        _target_uid: &str,
    ) -> Option<DelegateRef> {
        None
    }
    /// 释放 `il2cpp_gchandle_new` 返回的强引用 GC 句柄。
    fn free_gc_handle(&mut self, _gc_handle: usize) {}
    /// 按 `Arm` 时核对过的规则读取存档系统“忙”标志；单例为空、原生对象已销毁或读取失败时为
    /// `None`（调用方视为“不能确认不忙”而拒绝）。
    ///
    /// 默认实现只组合上面的运行时原语，生产实现与假实现共用同一段判断逻辑。
    fn save_system_busy(&mut self, rule: &SaveBusyRule) -> Option<bool> {
        let read = self.static_field_object(rule.class, &rule.static_field)?;
        if !read.self_typed {
            return None;
        }
        // 每次重新读单例，从不跨回调缓存托管对象；原生对象已销毁说明存档系统不在正常状态。
        let object = read.object.filter(|o| o.alive)?;
        self.read_bool_field(object.handle, rule.class, rule.field)
    }
    /// 游戏状态是否允许批量动作；无法可靠读取时为 `None`（调用方不额外拒绝，由宿主外部只读检查）。
    fn game_state_allows(&mut self) -> Option<bool>;
    /// 按 `deskrawl_exec_proto::inventory_signature` 计算的当前背包摘要；读不到时为 `None`。
    fn inventory_digest(&mut self) -> Option<u64>;
}
