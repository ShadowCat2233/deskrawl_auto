//! `Arm` 的进程内核对（`docs/executor-spike.md` 第 4.3 节第 2–5 步，`docs/executor-spec.md` 第 7 节）。
//!
//! 错误文本只写检查项与逻辑名，不含地址、token 或摘要的值：它会进入响应的异常文本，
//! 再由宿主写入回执，而回执不得含地址与偏移。

use std::fmt;

use deskrawl_exec_proto::{
    ActionKey, ArmPayload, CODE_DIGEST_LEN, ExecutorEntry, FieldKey, M14ArmPayload, M14MethodKey,
    M14SingletonKey, M16MethodKey, M16SingletonKey, ManagedArmPayload, ManagedKey,
    ManagedMethodMode, MoveKey, Reads, SingletonKey, code_digest_hex,
};

use crate::runtime::{Il2cppRuntime, Platform, SaveBusyRule};
use crate::state::{
    ArmedSet, M14ArmedSet, M16ArmedSet, ManagedArmedSet, ResolvedEntry, ResolvedM14Field,
    ResolvedM14Method, ResolvedM14Singleton, ResolvedManagedField, ResolvedManagedMethod,
    ResolvedManagedSingleton, ResolvedMove, ResolvedReceiver,
};

/// 搬运条目（`actions.json` 的可选 `moves`）核对失败的具体检查项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveCheckError {
    /// 搬运条目的逻辑名未知（载荷已校验过，正常不会出现）。
    UnknownKey,
    /// 声明类型找不到。
    ClassNotFound(MoveKey),
    /// 类上没有该 token 的方法。
    MethodNotFound(MoveKey),
    /// 运行时报告的 token 与请求的不同。
    TokenMismatch(MoveKey),
    /// 静态/实例属性不符。
    StaticMismatch(MoveKey),
    /// 参数个数不符。
    ParamCount(MoveKey),
    /// 参数类型名不符。
    ParamTypes(MoveKey),
    /// 返回类型名不符。
    ReturnType(MoveKey),
    /// 基址加 RVA 溢出。
    AddressOverflow(MoveKey),
    /// 方法代码地址不等于基址加 RVA。
    CodeAddress(MoveKey),
    /// 入口代码读取失败。
    CodeUnreadable(MoveKey),
    /// 入口代码摘要不符。
    CodeDigest(MoveKey),
    /// 接收对象的类找不到。
    ReceiverClassNotFound(MoveKey),
    /// 接收对象的静态字段不存在。
    ReceiverFieldMissing(MoveKey),
    /// 接收对象的静态字段类型不是声明类型自身。
    ReceiverFieldType(MoveKey),
}

impl MoveCheckError {
    /// 出错的条目逻辑名。
    pub fn key(self) -> Option<MoveKey> {
        match self {
            Self::UnknownKey => None,
            Self::ClassNotFound(k)
            | Self::MethodNotFound(k)
            | Self::TokenMismatch(k)
            | Self::StaticMismatch(k)
            | Self::ParamCount(k)
            | Self::ParamTypes(k)
            | Self::ReturnType(k)
            | Self::AddressOverflow(k)
            | Self::CodeAddress(k)
            | Self::CodeUnreadable(k)
            | Self::CodeDigest(k)
            | Self::ReceiverClassNotFound(k)
            | Self::ReceiverFieldMissing(k)
            | Self::ReceiverFieldType(k) => Some(k),
        }
    }

    fn check(self) -> &'static str {
        match self {
            Self::UnknownKey => "搬运条目逻辑名未知",
            Self::ClassNotFound(_) => "声明类型找不到",
            Self::MethodNotFound(_) => "按 token 找不到方法",
            Self::TokenMismatch(_) => "方法 token 不符",
            Self::StaticMismatch(_) => "静态性不符",
            Self::ParamCount(_) => "参数个数不符",
            Self::ParamTypes(_) => "参数类型不符",
            Self::ReturnType(_) => "返回类型不符",
            Self::AddressOverflow(_) => "基址加 RVA 溢出",
            Self::CodeAddress(_) => "代码地址与 RVA 不符",
            Self::CodeUnreadable(_) => "入口代码不可读",
            Self::CodeDigest(_) => "入口代码摘要不符",
            Self::ReceiverClassNotFound(_) => "接收对象类型找不到",
            Self::ReceiverFieldMissing(_) => "接收对象静态字段不存在",
            Self::ReceiverFieldType(_) => "接收对象静态字段类型不是声明类型自身",
        }
    }
}

impl fmt::Display for MoveCheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.key() {
            Some(k) => write!(f, "{}：{}", k.as_str(), self.check()),
            None => f.write_str(self.check()),
        }
    }
}

impl std::error::Error for MoveCheckError {}

/// 核对失败的具体检查项；带逻辑名的变体指出是哪个条目。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArmCheckError {
    /// 进程中没有加载 `GameAssembly.dll`。
    AssemblyMissing,
    /// 加载的 `GameAssembly.dll` 大小与载荷不符。
    AssemblySize,
    /// 加载的 `GameAssembly.dll` 修改时间与载荷不符。
    AssemblyMtime,
    /// 条目的逻辑名未知（载荷已校验过，正常不会出现）。
    UnknownKey,
    /// 声明类型找不到。
    ClassNotFound(ActionKey),
    /// 类上没有该 token 的方法。
    MethodNotFound(ActionKey),
    /// 运行时报告的 token 与请求的不同。
    TokenMismatch(ActionKey),
    /// 静态/实例属性不符。
    StaticMismatch(ActionKey),
    /// 参数个数不符。
    ParamCount(ActionKey),
    /// 参数类型名不符。
    ParamTypes(ActionKey),
    /// 返回类型名不符。
    ReturnType(ActionKey),
    /// 基址加 RVA 溢出。
    AddressOverflow(ActionKey),
    /// 方法代码地址不等于基址加 RVA。
    CodeAddress(ActionKey),
    /// 入口代码读取失败。
    CodeUnreadable(ActionKey),
    /// 入口代码摘要不符。
    CodeDigest(ActionKey),
    /// 接收对象的类找不到。
    ReceiverClassNotFound(ActionKey),
    /// 接收对象的静态字段不存在。
    ReceiverFieldMissing(ActionKey),
    /// 接收对象的静态字段类型不是声明类型自身。
    ReceiverFieldType(ActionKey),
    /// 载荷没有 `reads`：组件无法自己确认存档系统不忙。
    ReadsMissing,
    /// 存档系统类型找不到。
    SaveBusyClassNotFound,
    /// 存档系统的单例静态字段不存在。
    SaveBusyFieldMissing,
    /// 存档系统的单例静态字段类型不是声明类型自身。
    SaveBusyFieldType,
    /// 偏移处没有存档系统自身声明的布尔实例字段。
    SaveBusyFlagMissing,
    /// 单例非空，但“忙”标志读不出合法的布尔值。
    SaveBusyUnreadable,
    /// 搬运条目核对失败。
    Move(MoveCheckError),
}

impl From<MoveCheckError> for ArmCheckError {
    fn from(value: MoveCheckError) -> Self {
        Self::Move(value)
    }
}

impl ArmCheckError {
    /// 出错的条目；与单个条目无关的检查为 `None`。
    pub fn key(self) -> Option<ActionKey> {
        match self {
            Self::AssemblyMissing
            | Self::AssemblySize
            | Self::AssemblyMtime
            | Self::UnknownKey
            | Self::ReadsMissing
            | Self::SaveBusyClassNotFound
            | Self::SaveBusyFieldMissing
            | Self::SaveBusyFieldType
            | Self::SaveBusyFlagMissing
            | Self::SaveBusyUnreadable
            | Self::Move(_) => None,
            Self::ClassNotFound(k)
            | Self::MethodNotFound(k)
            | Self::TokenMismatch(k)
            | Self::StaticMismatch(k)
            | Self::ParamCount(k)
            | Self::ParamTypes(k)
            | Self::ReturnType(k)
            | Self::AddressOverflow(k)
            | Self::CodeAddress(k)
            | Self::CodeUnreadable(k)
            | Self::CodeDigest(k)
            | Self::ReceiverClassNotFound(k)
            | Self::ReceiverFieldMissing(k)
            | Self::ReceiverFieldType(k) => Some(k),
        }
    }

    fn check(self) -> &'static str {
        match self {
            Self::AssemblyMissing => "进程中没有加载 GameAssembly.dll",
            Self::AssemblySize => "GameAssembly.dll 大小与载荷不符",
            Self::AssemblyMtime => "GameAssembly.dll 修改时间与载荷不符",
            Self::UnknownKey => "条目逻辑名未知",
            Self::ClassNotFound(_) => "声明类型找不到",
            Self::MethodNotFound(_) => "按 token 找不到方法",
            Self::TokenMismatch(_) => "方法 token 不符",
            Self::StaticMismatch(_) => "静态性不符",
            Self::ParamCount(_) => "参数个数不符",
            Self::ParamTypes(_) => "参数类型不符",
            Self::ReturnType(_) => "返回类型不符",
            Self::AddressOverflow(_) => "基址加 RVA 溢出",
            Self::CodeAddress(_) => "代码地址与 RVA 不符",
            Self::CodeUnreadable(_) => "入口代码不可读",
            Self::CodeDigest(_) => "入口代码摘要不符",
            Self::ReceiverClassNotFound(_) => "接收对象类型找不到",
            Self::ReceiverFieldMissing(_) => "接收对象静态字段不存在",
            Self::ReceiverFieldType(_) => "接收对象静态字段类型不是声明类型自身",
            Self::ReadsMissing => "缺少保存忙读取规则",
            Self::SaveBusyClassNotFound => "保存忙读取：存档系统类型找不到",
            Self::SaveBusyFieldMissing => "保存忙读取：单例静态字段不存在",
            Self::SaveBusyFieldType => "保存忙读取：单例静态字段类型不是声明类型自身",
            Self::SaveBusyFlagMissing => "保存忙读取：偏移处没有布尔实例字段",
            Self::SaveBusyUnreadable => "保存忙读取：单例非空但忙标志不可读",
            Self::Move(_) => "搬运条目核对失败",
        }
    }
}

impl ArmCheckError {
    /// 只含静态检查说明的原因文本（不含逻辑键之外的动态数据）。
    pub fn reason_text(self) -> &'static str {
        self.check()
    }
}

impl fmt::Display for ArmCheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Move(e) => e.fmt(f),
            _ => match self.key() {
                Some(k) => write!(f, "{}：{}", k.as_str(), self.check()),
                None => f.write_str(self.check()),
            },
        }
    }
}

impl std::error::Error for ArmCheckError {}

/// 核对 `GameAssembly.dll` 指纹、三个条目与读取规则，全部通过才返回可启用的集合。
pub fn check_payload(
    payload: &ArmPayload,
    adapter_digest: [u8; 32],
    rt: &mut dyn Il2cppRuntime,
    platform: &dyn Platform,
) -> Result<ArmedSet, ArmCheckError> {
    let module = platform
        .game_assembly()
        .ok_or(ArmCheckError::AssemblyMissing)?;
    // 第 2 步：进程中加载的文件必须就是被哈希锁定的那个文件。
    if module.size != payload.assembly_size {
        return Err(ArmCheckError::AssemblySize);
    }
    if module.mtime_unix != payload.assembly_mtime_unix {
        return Err(ArmCheckError::AssemblyMtime);
    }
    let resolved = check_entries(&payload.entries, module.base, rt)?;
    // 搬运条目是可选的：提供时必须三条都通过核对，缺失时只禁用搬运命令。
    let (move_entries, resolved_moves) = match &payload.moves {
        Some(moves) => (moves.clone(), check_move_entries(moves, module.base, rt)?),
        None => (Vec::new(), Vec::new()),
    };
    // 分解与存入自己不检查“忙”标志（D-023/D-024），没有读取规则就不能启用。
    let reads = payload.reads.clone().ok_or(ArmCheckError::ReadsMissing)?;
    let save_busy = check_reads(&reads, rt)?;
    Ok(ArmedSet {
        adapter_digest,
        assembly: (payload.assembly_size, payload.assembly_mtime_unix),
        entries: payload.entries.clone(),
        resolved,
        move_entries,
        resolved_moves,
        reads,
        save_busy,
    })
}

/// 逐条核对；`Probe` 也用它确认已启用的方法仍可解析且未变化。
pub fn check_entries(
    entries: &[ExecutorEntry],
    base: usize,
    rt: &mut dyn Il2cppRuntime,
) -> Result<Vec<ResolvedEntry>, ArmCheckError> {
    entries
        .iter()
        .map(|entry| check_entry(entry, base, rt))
        .collect()
}

/// 逐条核对搬运条目；`Probe` 也用它确认已启用的搬运方法仍可解析且未变化。
pub fn check_move_entries(
    entries: &[ExecutorEntry],
    base: usize,
    rt: &mut dyn Il2cppRuntime,
) -> Result<Vec<ResolvedMove>, MoveCheckError> {
    entries
        .iter()
        .map(|entry| check_move_entry(entry, base, rt))
        .collect()
}

fn check_move_entry(
    entry: &ExecutorEntry,
    base: usize,
    rt: &mut dyn Il2cppRuntime,
) -> Result<ResolvedMove, MoveCheckError> {
    let key = entry.move_action().ok_or(MoveCheckError::UnknownKey)?;
    let class = rt
        .resolve_class(
            &entry.class.image,
            &entry.class.namespace,
            &entry.class.name,
        )
        .ok_or(MoveCheckError::ClassNotFound(key))?;
    let method = rt
        .find_method_by_token(class, entry.method.token)
        .ok_or(MoveCheckError::MethodNotFound(key))?;
    if method.token != entry.method.token {
        return Err(MoveCheckError::TokenMismatch(key));
    }
    if method.is_static != entry.method.is_static {
        return Err(MoveCheckError::StaticMismatch(key));
    }
    let expected_count = entry.method.params.len();
    if method.param_count as usize != expected_count || method.param_types.len() != expected_count {
        return Err(MoveCheckError::ParamCount(key));
    }
    if method.param_types != entry.method.params {
        return Err(MoveCheckError::ParamTypes(key));
    }
    if method.return_type != entry.method.returns {
        return Err(MoveCheckError::ReturnType(key));
    }
    let expected_address = base
        .checked_add(entry.rva as usize)
        .ok_or(MoveCheckError::AddressOverflow(key))?;
    if method.code_address != expected_address {
        return Err(MoveCheckError::CodeAddress(key));
    }
    let code = rt
        .read_code_bytes(expected_address, CODE_DIGEST_LEN)
        .ok_or(MoveCheckError::CodeUnreadable(key))?;
    let digest = code_digest_hex(&code).ok_or(MoveCheckError::CodeUnreadable(key))?;
    if digest != entry.code_sha256_16 {
        return Err(MoveCheckError::CodeDigest(key));
    }
    let r = entry
        .receiver
        .as_ref()
        .ok_or(MoveCheckError::ReceiverFieldMissing(key))?;
    let rclass = rt
        .resolve_class(&r.class.image, &r.class.namespace, &r.class.name)
        .ok_or(MoveCheckError::ReceiverClassNotFound(key))?;
    if !rt.is_subclass_or_same(rclass, class) {
        return Err(MoveCheckError::ReceiverFieldType(key));
    }
    let read = rt
        .static_field_object(rclass, &r.static_field)
        .ok_or(MoveCheckError::ReceiverFieldMissing(key))?;
    if !read.self_typed {
        return Err(MoveCheckError::ReceiverFieldType(key));
    }
    Ok(ResolvedMove {
        key,
        method,
        receiver: Some(ResolvedReceiver {
            class: rclass,
            field: r.static_field.clone(),
        }),
    })
}

/// 核对存档系统“忙”标志的读取规则：类存在、单例静态字段存在且类型为自身、偏移处是该类自身
/// 声明的布尔实例字段；单例此刻非空时还要能读出合法的布尔值。
pub fn check_reads(
    reads: &Reads,
    rt: &mut dyn Il2cppRuntime,
) -> Result<SaveBusyRule, ArmCheckError> {
    let r = &reads.save_busy;
    let class = rt
        .resolve_class(&r.class.image, &r.class.namespace, &r.class.name)
        .ok_or(ArmCheckError::SaveBusyClassNotFound)?;
    let read = rt
        .static_field_object(class, &r.static_field)
        .ok_or(ArmCheckError::SaveBusyFieldMissing)?;
    if !read.self_typed {
        return Err(ArmCheckError::SaveBusyFieldType);
    }
    // 按偏移在运行时字段表里找字段并核对类型，而不是直接按偏移读内存：偏移错了只会找不到字段。
    let field = rt
        .instance_bool_field(class, r.field_offset)
        .ok_or(ArmCheckError::SaveBusyFlagMissing)?;
    // 单例为空（例如还没进入角色）时只核对结构，执行前每次再读；非空时现在就确认能读。
    if let Some(object) = read.object
        && rt.read_bool_field(object.handle, class, field).is_none()
    {
        return Err(ArmCheckError::SaveBusyUnreadable);
    }
    Ok(SaveBusyRule {
        class,
        static_field: r.static_field.clone(),
        field,
    })
}

fn check_entry(
    entry: &ExecutorEntry,
    base: usize,
    rt: &mut dyn Il2cppRuntime,
) -> Result<ResolvedEntry, ArmCheckError> {
    let key = entry.action().ok_or(ArmCheckError::UnknownKey)?;
    // 第 3 步：类名与 token 解析方法，再逐项核对签名。
    let class = rt
        .resolve_class(
            &entry.class.image,
            &entry.class.namespace,
            &entry.class.name,
        )
        .ok_or(ArmCheckError::ClassNotFound(key))?;
    let method = rt
        .find_method_by_token(class, entry.method.token)
        .ok_or(ArmCheckError::MethodNotFound(key))?;
    if method.token != entry.method.token {
        return Err(ArmCheckError::TokenMismatch(key));
    }
    if method.is_static != entry.method.is_static {
        return Err(ArmCheckError::StaticMismatch(key));
    }
    // 运行时报告的个数与类型列表长度都要与条目一致，防止运行时只返回了部分参数类型。
    let expected_count = entry.method.params.len();
    if method.param_count as usize != expected_count || method.param_types.len() != expected_count {
        return Err(ArmCheckError::ParamCount(key));
    }
    // 类型名逐字比较：生成器按 il2cpp_type_get_name 的 IL 名称格式写入（gap-spec 第 8 节）。
    if method.param_types != entry.method.params {
        return Err(ArmCheckError::ParamTypes(key));
    }
    if key == ActionKey::SalvageAllByRarity && !rt.param_is_i32_or_enum(method.handle, 0) {
        return Err(ArmCheckError::ParamTypes(key));
    }
    if method.return_type != entry.method.returns {
        return Err(ArmCheckError::ReturnType(key));
    }
    // 第 4 步：代码指针必须正好是基址加 RVA，且入口代码摘要一致（与生成器共用 proto 的算法）。
    let expected_address = base
        .checked_add(entry.rva as usize)
        .ok_or(ArmCheckError::AddressOverflow(key))?;
    if method.code_address != expected_address {
        return Err(ArmCheckError::CodeAddress(key));
    }
    let code = rt
        .read_code_bytes(expected_address, CODE_DIGEST_LEN)
        .ok_or(ArmCheckError::CodeUnreadable(key))?;
    let digest = code_digest_hex(&code).ok_or(ArmCheckError::CodeUnreadable(key))?;
    if digest != entry.code_sha256_16 {
        return Err(ArmCheckError::CodeDigest(key));
    }
    // 第 5 步：接收对象的静态字段存在且类型为声明类型自身。对象此刻可以为空
    // （例如商人面板从未激活），是否非空且存活在每次执行前再检查。
    let receiver = match &entry.receiver {
        None => None,
        Some(r) => {
            let rclass = rt
                .resolve_class(&r.class.image, &r.class.namespace, &r.class.name)
                .ok_or(ArmCheckError::ReceiverClassNotFound(key))?;
            if !rt.is_subclass_or_same(rclass, class) {
                return Err(ArmCheckError::ReceiverFieldType(key));
            }
            let read = rt
                .static_field_object(rclass, &r.static_field)
                .ok_or(ArmCheckError::ReceiverFieldMissing(key))?;
            if !read.self_typed {
                return Err(ArmCheckError::ReceiverFieldType(key));
            }
            Some(ResolvedReceiver {
                class: rclass,
                field: r.static_field.clone(),
            })
        }
    };
    Ok(ResolvedEntry {
        key,
        method,
        receiver,
        args: if key == ActionKey::SalvageAllByRarity {
            entry.args.clone()
        } else {
            Vec::new()
        },
    })
}

/// `ArmManaged` 进程内核对失败：只写检查项与逻辑键名，绝不包含地址、token 或偏移数值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedArmError {
    item: String,
    check: &'static str,
}

impl ManagedArmError {
    fn new(item: impl Into<String>, check: &'static str) -> Self {
        Self {
            item: item.into(),
            check,
        }
    }

    /// 转为写入响应的中文说明文本（已确保无地址与偏移数值）。
    pub fn detail(&self) -> String {
        if self.item.is_empty() {
            self.check.to_owned()
        } else {
            format!("{}：{}", self.item, self.check)
        }
    }
}

impl fmt::Display for ManagedArmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.detail())
    }
}

impl std::error::Error for ManagedArmError {}

fn m_check_key(key: ManagedKey, check: &'static str) -> ManagedArmError {
    ManagedArmError::new(key.as_str(), check)
}

fn is_value_param_type(name: &str) -> bool {
    matches!(
        name,
        "System.Int32"
            | "System.Boolean"
            | "EquipSlotId"
            | "WorldDifficulty"
            | "CharacterMode"
            | "AutoRunMode"
    )
}

fn check_managed_method(
    key: ManagedKey,
    entry: &ExecutorEntry,
    base: usize,
    rt: &mut dyn Il2cppRuntime,
) -> Result<ResolvedManagedMethod, ManagedArmError> {
    let class = rt
        .resolve_class(
            &entry.class.image,
            &entry.class.namespace,
            &entry.class.name,
        )
        .ok_or_else(|| m_check_key(key, "声明类型找不到"))?;
    let method = rt
        .find_method_by_token(class, entry.method.token)
        .ok_or_else(|| m_check_key(key, "按 token 找不到方法"))?;
    if method.token != entry.method.token {
        return Err(m_check_key(key, "方法 token 不符"));
    }
    if method.is_static != entry.method.is_static {
        return Err(m_check_key(key, "方法静态性不符"));
    }
    let expected_count = entry.method.params.len();
    if method.param_count as usize != expected_count || method.param_types.len() != expected_count {
        return Err(m_check_key(key, "参数个数不符"));
    }
    if method.param_types != entry.method.params {
        return Err(m_check_key(key, "参数类型名不符"));
    }
    for (i, ty) in method.param_types.iter().enumerate() {
        let want_ref = !is_value_param_type(ty);
        if rt.param_is_reference(method.handle, i as u32) != want_ref {
            return Err(m_check_key(key, "参数引用/值类型属性不符"));
        }
    }
    if key == ManagedKey::OpenChest && !rt.param_is_reference(method.handle, 2) {
        return Err(m_check_key(key, "开箱第三参数必须为引用类型"));
    }
    if method.return_type != entry.method.returns {
        return Err(m_check_key(key, "返回类型名不符"));
    }
    let expected_address = base
        .checked_add(entry.rva as usize)
        .ok_or_else(|| m_check_key(key, "方法地址计算溢出"))?;
    if method.code_address != expected_address {
        return Err(m_check_key(key, "方法代码地址与 RVA 不符"));
    }
    let code = rt
        .read_code_bytes(expected_address, CODE_DIGEST_LEN)
        .ok_or_else(|| m_check_key(key, "入口代码不可读"))?;
    let digest = code_digest_hex(&code).ok_or_else(|| m_check_key(key, "入口代码不可读"))?;
    if digest != entry.code_sha256_16 {
        return Err(m_check_key(key, "入口代码摘要不符"));
    }

    let mode = key.mode();
    let receiver = match mode {
        ManagedMethodMode::Static | ManagedMethodMode::Dynamic => None,
        ManagedMethodMode::Singleton => {
            let r = entry
                .receiver
                .as_ref()
                .ok_or_else(|| m_check_key(key, "缺少单例接收者字段"))?;
            let rclass = rt
                .resolve_class(&r.class.image, &r.class.namespace, &r.class.name)
                .ok_or_else(|| m_check_key(key, "接收者声明类找不到"))?;
            if !rt.is_subclass_or_same(rclass, class) {
                return Err(m_check_key(key, "接收者类与方法声明类不一致"));
            }
            let info = rt
                .field_static_info(rclass, &r.static_field)
                .ok_or_else(|| m_check_key(key, "单例静态字段不存在"))?;
            if !info.0 || !info.1 {
                return Err(m_check_key(key, "单例静态字段不是自类型静态字段"));
            }
            // 单例对象当前可以为空（例如尚未进入主菜单），只核对元数据，不读对象值判空。
            Some(ResolvedReceiver {
                class: rclass,
                field: r.static_field.clone(),
            })
        }
    };
    Ok(ResolvedManagedMethod {
        key,
        mode,
        method,
        receiver,
    })
}

/// 完整核对 `ArmManaged` 载荷并构造可启用的托管集合；调用方负责核对全部通过后原子替换旧集合。
pub fn check_managed_payload(
    payload: &ManagedArmPayload,
    adapter_digest: [u8; 32],
    rt: &mut dyn Il2cppRuntime,
    platform: &dyn Platform,
) -> Result<ManagedArmedSet, ManagedArmError> {
    payload
        .validate()
        .map_err(|_| ManagedArmError::new("payload", "托管载荷离线校验未通过"))?;
    let module = platform
        .game_assembly()
        .ok_or_else(|| ManagedArmError::new("", "进程中没有加载 GameAssembly.dll"))?;
    if module.size != payload.assembly_size {
        return Err(ManagedArmError::new("", "GameAssembly.dll 大小与载荷不符"));
    }
    if module.mtime_unix != payload.assembly_mtime_unix {
        return Err(ManagedArmError::new(
            "",
            "GameAssembly.dll 修改时间与载荷不符",
        ));
    }
    let base = module.base;

    let mut resolved_methods = Vec::with_capacity(ManagedKey::ALL.len());
    for key in ManagedKey::ALL {
        let entry = payload
            .managed
            .method_entry(key)
            .ok_or_else(|| m_check_key(key, "缺少托管方法条目"))?;
        resolved_methods.push(check_managed_method(key, entry, base, rt)?);
    }

    let mut singletons = Vec::with_capacity(SingletonKey::ALL.len());
    for sk in SingletonKey::ALL {
        let s = payload
            .managed
            .singleton(sk)
            .ok_or_else(|| ManagedArmError::new(sk.as_str(), "缺少单例描述"))?;
        let class = rt
            .resolve_class(&s.class.image, &s.class.namespace, &s.class.name)
            .ok_or_else(|| ManagedArmError::new(sk.as_str(), "单例类找不到"))?;
        let info = rt
            .field_static_info(class, &s.static_field)
            .ok_or_else(|| ManagedArmError::new(sk.as_str(), "单例静态字段找不到"))?;
        if !info.0 || !info.1 {
            return Err(ManagedArmError::new(
                sk.as_str(),
                "单例静态字段不是自类型静态字段",
            ));
        }
        singletons.push(ResolvedManagedSingleton {
            key: sk,
            class,
            static_field: s.static_field.clone(),
        });
    }

    let mut fields = Vec::with_capacity(FieldKey::ALL.len());
    for fk in FieldKey::ALL {
        let f = payload
            .managed
            .field(fk)
            .ok_or_else(|| ManagedArmError::new(fk.as_str(), "缺少字段描述"))?;
        let class = rt
            .resolve_class(&f.class.image, &f.class.namespace, &f.class.name)
            .ok_or_else(|| ManagedArmError::new(fk.as_str(), "字段声明类找不到"))?;
        let handle = rt
            .find_field_at_offset(class, f.field_offset, f.is_static)
            .ok_or_else(|| ManagedArmError::new(fk.as_str(), "按偏移找不到字段"))?;
        if rt.field_is_static(handle) != f.is_static {
            return Err(ManagedArmError::new(fk.as_str(), "字段静态属性不符"));
        }
        if rt.field_type_name(handle).as_deref() != Some(f.value_type.as_str()) {
            return Err(ManagedArmError::new(fk.as_str(), "字段类型全名不符"));
        }
        fields.push(ResolvedManagedField {
            key: fk,
            field: handle,
            is_static: f.is_static,
        });
    }
    let sel = fields
        .iter()
        .find(|x| x.key == FieldKey::SelectedDifficulty)
        .map(|x| x.field);
    let max = fields
        .iter()
        .find(|x| x.key == FieldKey::MaxDifficulty)
        .map(|x| x.field);
    if sel.is_none() || max.is_none() || sel == max {
        return Err(ManagedArmError::new(
            "selected_difficulty/max_difficulty",
            "两个难度字段必须存在且不是同一个字段",
        ));
    }

    let save_busy = check_reads(&payload.managed.reads, rt)
        .map_err(|e| ManagedArmError::new("save_busy", e.reason_text()))?;

    Ok(ManagedArmedSet {
        adapter_digest,
        payload: payload.clone(),
        resolved_methods,
        singletons,
        fields,
        constants: payload.managed.constants.clone(),
        save_busy,
    })
}

fn m14_err(key: &str, check: &'static str) -> ManagedArmError {
    ManagedArmError::new(key, check)
}

fn m14_is_value_param_type(name: &str) -> bool {
    matches!(name, "System.Int32" | "System.Boolean")
}

fn check_m14_method(
    key: M14MethodKey,
    entry: &ExecutorEntry,
    base: usize,
    rt: &mut dyn Il2cppRuntime,
) -> Result<ResolvedM14Method, ManagedArmError> {
    let label = key.as_str();
    let class = rt
        .resolve_class(
            &entry.class.image,
            &entry.class.namespace,
            &entry.class.name,
        )
        .ok_or_else(|| m14_err(label, "声明类型找不到"))?;
    let method = rt
        .find_method_by_token(class, entry.method.token)
        .ok_or_else(|| m14_err(label, "按 token 找不到方法"))?;
    if method.token != entry.method.token {
        return Err(m14_err(label, "方法 token 不符"));
    }
    if method.is_static != entry.method.is_static {
        return Err(m14_err(label, "方法静态性不符"));
    }
    let expected_count = entry.method.params.len();
    if method.param_count as usize != expected_count || method.param_types.len() != expected_count {
        return Err(m14_err(label, "参数个数不符"));
    }
    if method.param_types != entry.method.params {
        return Err(m14_err(label, "参数类型名不符"));
    }
    for (i, ty) in method.param_types.iter().enumerate() {
        let want_ref = !m14_is_value_param_type(ty);
        if rt.param_is_reference(method.handle, i as u32) != want_ref {
            return Err(m14_err(label, "参数引用/值类型属性不符"));
        }
    }
    if method.return_type != entry.method.returns {
        return Err(m14_err(label, "返回类型名不符"));
    }
    let expected_address = base
        .checked_add(entry.rva as usize)
        .ok_or_else(|| m14_err(label, "方法地址计算溢出"))?;
    if method.code_address != expected_address {
        return Err(m14_err(label, "方法代码地址与 RVA 不符"));
    }
    let code = rt
        .read_code_bytes(expected_address, CODE_DIGEST_LEN)
        .ok_or_else(|| m14_err(label, "入口代码不可读"))?;
    let digest = code_digest_hex(&code).ok_or_else(|| m14_err(label, "入口代码不可读"))?;
    if digest != entry.code_sha256_16 {
        return Err(m14_err(label, "入口代码摘要不符"));
    }

    let mode = key.mode();
    let receiver = match mode {
        ManagedMethodMode::Static | ManagedMethodMode::Dynamic => None,
        ManagedMethodMode::Singleton => {
            let r = entry
                .receiver
                .as_ref()
                .ok_or_else(|| m14_err(label, "缺少单例接收者字段"))?;
            let rclass = rt
                .resolve_class(&r.class.image, &r.class.namespace, &r.class.name)
                .ok_or_else(|| m14_err(label, "接收者声明类找不到"))?;
            if !rt.is_subclass_or_same(rclass, class) {
                return Err(m14_err(label, "接收者类与方法声明类不一致"));
            }
            let info = rt
                .field_static_info(rclass, &r.static_field)
                .ok_or_else(|| m14_err(label, "单例静态字段不存在"))?;
            if !info.0 || !info.1 {
                return Err(m14_err(label, "单例静态字段不是自类型静态字段"));
            }
            Some(ResolvedReceiver {
                class: rclass,
                field: r.static_field.clone(),
            })
        }
    };
    Ok(ResolvedM14Method {
        key,
        mode,
        method,
        receiver,
    })
}

/// 完整核对 `ArmM14` 载荷并构造可启用的 M14 集合；调用方负责核对全部通过后原子替换旧集合。
pub fn check_m14_payload(
    payload: &M14ArmPayload,
    adapter_digest: [u8; 32],
    rt: &mut dyn Il2cppRuntime,
    platform: &dyn Platform,
) -> Result<M14ArmedSet, ManagedArmError> {
    payload
        .validate()
        .map_err(|_| m14_err("payload", "M14 载荷离线校验未通过"))?;
    let module = platform
        .game_assembly()
        .ok_or_else(|| m14_err("", "进程中没有加载 GameAssembly.dll"))?;
    if module.size != payload.assembly_size {
        return Err(m14_err("", "GameAssembly.dll 大小与载荷不符"));
    }
    if module.mtime_unix != payload.assembly_mtime_unix {
        return Err(m14_err("", "GameAssembly.dll 修改时间与载荷不符"));
    }
    let base = module.base;

    let mut resolved_methods = Vec::with_capacity(M14MethodKey::ALL.len());
    for key in M14MethodKey::ALL {
        let entry = payload
            .m14
            .method_entry(key)
            .ok_or_else(|| m14_err(key.as_str(), "缺少 M14 方法条目"))?;
        resolved_methods.push(check_m14_method(key, entry, base, rt)?);
    }

    let mut singletons = Vec::with_capacity(M14SingletonKey::ALL.len());
    for sk in M14SingletonKey::ALL {
        let s = payload
            .m14
            .singleton(sk)
            .ok_or_else(|| m14_err(sk.as_str(), "缺少 M14 单例描述"))?;
        let class = rt
            .resolve_class(&s.class.image, &s.class.namespace, &s.class.name)
            .ok_or_else(|| m14_err(sk.as_str(), "M14 单例类找不到"))?;
        let info = rt
            .field_static_info(class, &s.static_field)
            .ok_or_else(|| m14_err(sk.as_str(), "M14 单例静态字段找不到"))?;
        if !info.0 || !info.1 {
            return Err(m14_err(sk.as_str(), "M14 单例静态字段不是自类型静态字段"));
        }
        singletons.push(ResolvedM14Singleton {
            key: sk,
            class,
            static_field: s.static_field.clone(),
        });
    }

    let mut fields = Vec::with_capacity(payload.m14.fields.len());
    for f in &payload.m14.fields {
        let class = rt
            .resolve_class(&f.class.image, &f.class.namespace, &f.class.name)
            .ok_or_else(|| m14_err(&f.key, "M14 字段声明类找不到"))?;
        let handle = rt
            .find_field_at_offset(class, f.field_offset, false)
            .ok_or_else(|| m14_err(&f.key, "按偏移找不到 M14 实例字段"))?;
        if rt.field_is_static(handle) {
            return Err(m14_err(&f.key, "M14 字段不能为静态字段"));
        }
        if rt.field_type_name(handle).as_deref() != Some(f.value_type.as_str()) {
            return Err(m14_err(&f.key, "M14 字段类型全名不符"));
        }
        fields.push(ResolvedM14Field {
            key: f.key.clone(),
            field: handle,
        });
    }

    let save_busy =
        check_reads(&payload.m14.reads, rt).map_err(|e| m14_err("save_busy", e.reason_text()))?;

    Ok(M14ArmedSet {
        adapter_digest,
        payload: payload.clone(),
        resolved_methods,
        singletons,
        fields,
        constants: payload.m14.constants.clone(),
        save_busy,
    })
}

fn m16_err(key: &str, check: &'static str) -> ManagedArmError {
    ManagedArmError::new(key.to_owned(), check)
}

fn check_m16_method(
    key: M16MethodKey,
    entry: &ExecutorEntry,
    base: usize,
    rt: &mut dyn Il2cppRuntime,
) -> Result<crate::state::ResolvedM16Method, ManagedArmError> {
    let label = key.as_str();
    let class = rt
        .resolve_class(
            &entry.class.image,
            &entry.class.namespace,
            &entry.class.name,
        )
        .ok_or_else(|| m16_err(label, "声明类型找不到"))?;
    let method = rt
        .find_method_by_token(class, entry.method.token)
        .ok_or_else(|| m16_err(label, "按 token 找不到方法"))?;
    if method.token != entry.method.token {
        return Err(m16_err(label, "方法 token 不符"));
    }
    if method.is_static != entry.method.is_static {
        return Err(m16_err(label, "方法静态性不符"));
    }
    let expected_count = entry.method.params.len();
    if method.param_count as usize != expected_count || method.param_types.len() != expected_count {
        return Err(m16_err(label, "参数个数不符"));
    }
    if method.param_types != entry.method.params {
        return Err(m16_err(label, "参数类型名不符"));
    }
    for (i, ty) in method.param_types.iter().enumerate() {
        let want_ref = !m14_is_value_param_type(ty);
        if rt.param_is_reference(method.handle, i as u32) != want_ref {
            return Err(m16_err(label, "参数引用/值类型属性不符"));
        }
    }
    if method.return_type != entry.method.returns {
        return Err(m16_err(label, "返回类型名不符"));
    }
    let expected_address = base
        .checked_add(entry.rva as usize)
        .ok_or_else(|| m16_err(label, "方法地址计算溢出"))?;
    if method.code_address != expected_address {
        return Err(m16_err(label, "方法代码地址与 RVA 不符"));
    }
    let code = rt
        .read_code_bytes(expected_address, CODE_DIGEST_LEN)
        .ok_or_else(|| m16_err(label, "入口代码不可读"))?;
    let digest = code_digest_hex(&code).ok_or_else(|| m16_err(label, "入口代码不可读"))?;
    if digest != entry.code_sha256_16 {
        return Err(m16_err(label, "入口代码摘要不符"));
    }

    let mode = key.mode();
    let receiver = match mode {
        ManagedMethodMode::Static | ManagedMethodMode::Dynamic => None,
        ManagedMethodMode::Singleton => {
            let r = entry
                .receiver
                .as_ref()
                .ok_or_else(|| m16_err(label, "缺少单例接收者字段"))?;
            let rclass = rt
                .resolve_class(&r.class.image, &r.class.namespace, &r.class.name)
                .ok_or_else(|| m16_err(label, "接收者类与方法声明类不一致"))?;
            if !rt.is_subclass_or_same(rclass, class) {
                return Err(m16_err(label, "接收者类与方法声明类不一致"));
            }
            let info = rt
                .field_static_info(rclass, &r.static_field)
                .ok_or_else(|| m16_err(label, "单例静态字段不存在"))?;
            if !info.0 || !info.1 {
                return Err(m16_err(label, "单例静态字段不是自类型静态字段"));
            }
            Some(ResolvedReceiver {
                class: rclass,
                field: r.static_field.clone(),
            })
        }
    };
    Ok(crate::state::ResolvedM16Method {
        key,
        mode,
        method,
        receiver,
    })
}

/// 完整核对 `ArmM16` 载荷并构造可启用的 M16 集合；调用方负责核对全部通过后原子替换旧集合。
pub fn check_m16_payload(
    payload: &deskrawl_exec_proto::M16ArmPayload,
    adapter_digest: [u8; 32],
    rt: &mut dyn Il2cppRuntime,
    platform: &dyn Platform,
) -> Result<M16ArmedSet, ManagedArmError> {
    payload
        .validate()
        .map_err(|_| m16_err("payload", "M16 载荷离线校验未通过"))?;
    let module = platform
        .game_assembly()
        .ok_or_else(|| m16_err("", "进程中没有加载 GameAssembly.dll"))?;
    if module.size != payload.assembly_size {
        return Err(m16_err("", "GameAssembly.dll 大小与载荷不符"));
    }
    if module.mtime_unix != payload.assembly_mtime_unix {
        return Err(m16_err("", "GameAssembly.dll 修改时间与载荷不符"));
    }
    let base = module.base;

    let mut resolved_methods = Vec::with_capacity(M16MethodKey::ALL.len());
    for key in M16MethodKey::ALL {
        let entry = payload
            .m16
            .method_entry(key)
            .ok_or_else(|| m16_err(key.as_str(), "缺少 M16 方法条目"))?;
        resolved_methods.push(check_m16_method(key, entry, base, rt)?);
    }

    let mut singletons = Vec::with_capacity(M16SingletonKey::ALL.len());
    for sk in M16SingletonKey::ALL {
        let s = payload
            .m16
            .singleton(sk)
            .ok_or_else(|| m16_err(sk.as_str(), "缺少 M16 单例描述"))?;
        let class = rt
            .resolve_class(&s.class.image, &s.class.namespace, &s.class.name)
            .ok_or_else(|| m16_err(sk.as_str(), "M16 单例类找不到"))?;
        let info = rt
            .field_static_info(class, &s.static_field)
            .ok_or_else(|| m16_err(sk.as_str(), "M16 单例静态字段找不到"))?;
        if !info.0 || !info.1 {
            return Err(m16_err(sk.as_str(), "M16 单例静态字段不是自类型静态字段"));
        }
        singletons.push(crate::state::ResolvedM16Singleton {
            key: sk,
            class,
            static_field: s.static_field.clone(),
        });
    }

    let mut fields = Vec::with_capacity(payload.m16.fields.len());
    for f in &payload.m16.fields {
        let class = rt
            .resolve_class(&f.class.image, &f.class.namespace, &f.class.name)
            .ok_or_else(|| m16_err(&f.key, "M16 字段声明类找不到"))?;
        let handle = rt
            .find_field_at_offset(class, f.field_offset, false)
            .ok_or_else(|| m16_err(&f.key, "按偏移找不到 M16 实例字段"))?;
        if rt.field_is_static(handle) {
            return Err(m16_err(&f.key, "M16 字段不能为静态字段"));
        }
        if rt.field_type_name(handle).as_deref() != Some(f.value_type.as_str()) {
            return Err(m16_err(&f.key, "M16 字段类型全名不符"));
        }
        fields.push(crate::state::ResolvedM16Field {
            key: f.key.clone(),
            field: handle,
        });
    }

    let recipe_field_cls = &payload
        .m16
        .field("recipe_ingredients")
        .ok_or_else(|| m16_err("recipe_ingredients", "缺少配方材料字段"))?
        .class;
    if recipe_field_cls.name != "RecipeData" {
        return Err(m16_err("recipe_ingredients", "声明类名不是 RecipeData"));
    }
    let recipe_class = rt
        .resolve_class(
            &recipe_field_cls.image,
            &recipe_field_cls.namespace,
            &recipe_field_cls.name,
        )
        .ok_or_else(|| m16_err("recipe_ingredients", "RecipeData 类解析失败"))?;

    let save_busy =
        check_reads(&payload.m16.reads, rt).map_err(|e| m16_err("save_busy", e.reason_text()))?;

    let di_field_cls = &payload
        .m16
        .field("di_merchant_stock")
        .ok_or_else(|| m16_err("di_merchant_stock", "缺少 NPC 商品数组字段"))?
        .class;
    if di_field_cls.name != "DialogueInteractable" {
        return Err(m16_err(
            "di_merchant_stock",
            "NPC 商品数组字段声明类名不是 DialogueInteractable",
        ));
    }
    let dialogue_class = rt
        .resolve_class(
            &di_field_cls.image,
            &di_field_cls.namespace,
            &di_field_cls.name,
        )
        .ok_or_else(|| m16_err("di_merchant_stock", "DialogueInteractable 类解析失败"))?;

    Ok(M16ArmedSet {
        adapter_digest,
        payload: payload.clone(),
        resolved_methods,
        singletons,
        fields,
        constants: payload.m16.constants.clone(),
        save_busy,
        recipe_class,
        dialogue_class,
    })
}
