//! `Arm` 的进程内核对（`docs/executor-spike.md` 第 4.3 节第 2–5 步，`docs/executor-spec.md` 第 7 节）。
//!
//! 错误文本只写检查项与逻辑名，不含地址、token 或摘要的值：它会进入响应的异常文本，
//! 再由宿主写入回执，而回执不得含地址与偏移。

use std::fmt;

use deskrawl_exec_proto::{
    ActionKey, ArmPayload, CODE_DIGEST_LEN, ExecutorEntry, MoveKey, Reads, code_digest_hex,
};

use crate::runtime::{Il2cppRuntime, Platform, SaveBusyRule};
use crate::state::{ArmedSet, ResolvedEntry, ResolvedMove, ResolvedReceiver};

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
