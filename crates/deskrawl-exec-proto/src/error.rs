use crate::State;

/// 共享内存编解码与状态转换的错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProtoError {
    /// 魔数不是 `DKEXEC02`。
    #[error("魔数不符")]
    BadMagic,
    /// 协议版本不受支持。
    #[error("协议版本 {0} 不受支持")]
    UnsupportedVersion(u32),
    /// 保留区在给定偏移处不为 0。
    #[error("保留区偏移 {offset} 不为 0")]
    NonZeroReserved {
        /// 第一个非零字节的偏移。
        offset: usize,
    },
    /// 未知的状态值。
    #[error("未知状态值 {0}")]
    UnknownState(u32),
    /// 未知的命令种类。
    #[error("未知命令种类 {0}")]
    UnknownKind(u32),
    /// 命令参数不合法（分解的品质超出 0–3，或其他命令的参数不为 0）。
    #[error("命令种类 {kind} 的参数 {arg} 不合法")]
    InvalidArg {
        /// 命令种类原始值。
        kind: u32,
        /// 参数原始值。
        arg: u32,
    },
    /// 搬运命令的字段值不合法（数量为 0）。
    #[error("搬运命令字段 {field} 的值 {value} 不合法")]
    InvalidMoveValue {
        /// 字段名。
        field: &'static str,
        /// 原始值。
        value: u32,
    },
    /// 命令参数区（`p0..p3`）取值超出该命令允许范围或禁用的参数非 0。
    #[error("命令种类 {kind} 的参数字段 {field} 值 {value} 不合法")]
    InvalidParam {
        /// 命令种类原始值。
        kind: u32,
        /// 参数字段名。
        field: &'static str,
        /// 原始值。
        value: u32,
    },
    /// `map_id` 长度、字符集或尾部填充不符合规则。
    #[error("map_id 不合法：{0}")]
    InvalidMapId(String),
    /// `ActionsFile` 缺少 `managed` 段，无法构造 `ManagedArmPayload`。
    #[error("actions.json 缺少 managed 段")]
    MissingManagedActions,
    /// 状态与命令种类的组合不合法（例如空闲时有命令，或非空闲时没有命令）。
    #[error("状态 {state} 与命令种类 {kind} 的组合不合法")]
    InvalidState {
        /// 状态原始值。
        state: u32,
        /// 命令种类原始值。
        kind: u32,
    },
    /// 空闲状态下请求区在给定偏移处不为 0。
    #[error("空闲状态下请求区偏移 {offset} 不为 0")]
    IdleNotEmpty {
        /// 第一个非零字节的偏移。
        offset: usize,
    },
    /// 序号与状态不一致。
    #[error("序号不一致：状态 {state:?}，request_seq {request_seq}，done_seq {done_seq}")]
    SeqOrder {
        /// 当前状态。
        state: State,
        /// 请求序号。
        request_seq: u64,
        /// 已处理序号。
        done_seq: u64,
    },
    /// 非完成状态下响应区不为 0。
    #[error("状态 {state:?} 下响应区偏移 {offset} 不为 0")]
    UnexpectedResponse {
        /// 当前状态。
        state: State,
        /// 第一个非零字节的偏移。
        offset: usize,
    },
    /// 未知的结果码。
    #[error("未知结果码 {0}")]
    UnknownOutcome(u32),
    /// 原因码与结果码不匹配。
    #[error("结果码 {outcome} 的原因码 {reason} 不合法")]
    InvalidReason {
        /// 结果码原始值。
        outcome: u32,
        /// 原因码原始值。
        reason: u32,
    },
    /// 响应标志含未定义的位。
    #[error("响应标志含未定义的位：{0:#x}")]
    UnknownFlags(u32),
    /// 异常文本长度超过 128 个 UTF-16 代码单元。
    #[error("异常文本长度 {0} 超过上限")]
    ExceptionTooLong(u32),
    /// 异常标志与异常文本区不一致（没有异常却有长度或文本，或长度之后仍有非零单元）。
    #[error("异常标志与异常文本不一致")]
    ExceptionMismatch,
    /// 异常文本不是合法的 UTF-16。
    #[error("异常文本不是合法的 UTF-16")]
    InvalidExceptionText,
    /// 结果标志与结果长度/文本区不一致，或结果文本不是合法 UTF-8。
    #[error("结果标志与结果文本区不一致或结果文本不是合法 UTF-8")]
    ResultMismatch,
    /// `ActionsFile` 缺少 `m14` 段，无法构造 `M14ArmPayload`。
    #[error("actions.json 缺少 m14 段")]
    MissingM14Actions,
    /// `ActionsFile` 缺少 `m16` 段，无法构造 `M16ArmPayload`。
    #[error("actions.json 缺少 m16 段")]
    MissingM16Actions,
    /// 载荷超过载荷区容量。
    #[error("载荷 {len} 字节超过上限 {max} 字节")]
    PayloadTooLarge {
        /// 载荷 JSON 的字节数。
        len: usize,
        /// 上限。
        max: usize,
    },
    /// 载荷区在给定偏移处有不应出现的非零字节（非 `Arm` 命令，或 JSON 之后的剩余部分）。
    #[error("载荷区偏移 {offset} 不为 0")]
    NonZeroPayload {
        /// 第一个非零字节的偏移。
        offset: usize,
    },
    /// 载荷 JSON 无法解析为 `ArmPayload`。
    #[error("载荷 JSON 无效：{0}")]
    PayloadJson(String),
    /// 适配包标识不合法。
    #[error("适配包标识不合法：{0}")]
    InvalidAdapterId(String),
    /// `GameAssembly.dll` 大小为 0。
    #[error("GameAssembly.dll 大小不能为 0")]
    InvalidAssemblySize,
    /// 请求头中的适配包标识摘要与 `Arm` 载荷中的标识不符。
    #[error("适配包标识摘要与载荷不符")]
    AdapterDigestMismatch,
    /// 载荷中的执行器条目不合格。
    #[error("载荷中的执行器条目不合格：{0}")]
    Actions(#[from] ActionsError),
    /// 当前状态下没有请求。
    #[error("没有请求")]
    NoRequest,
    /// 当前状态下没有响应。
    #[error("没有响应")]
    NoResponse,
    /// 请求序号已到上限，不能再开始请求（序号不回绕）。
    #[error("请求序号已到上限")]
    SeqExhausted,
    /// 状态转换不合法。
    #[error("状态 {from:?} 下不能执行“{action}”")]
    InvalidTransition {
        /// 当前状态。
        from: State,
        /// 转换名称。
        action: &'static str,
    },
    /// 请求已被宿主撤销，组件不得执行。
    #[error("请求 {seq} 已撤销")]
    Cancelled {
        /// 被撤销的请求序号。
        seq: u64,
    },
    /// 请求已处理过（重复投递），组件不重复执行。
    #[error("请求 {request_seq} 已处理（done_seq {done_seq}）")]
    AlreadyDone {
        /// 请求序号。
        request_seq: u64,
        /// 已处理序号。
        done_seq: u64,
    },
}

/// `actions.json` 的解析或校验错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ActionsError {
    /// JSON 无法解析（含未知字段、缺少字段、重复字段、类型不符）；serde 的说明中带字段名。
    #[error("actions.json 无法解析：{0}")]
    Json(String),
    /// `schema` 不是 1。
    #[error("schema：必须为 1，实际 {0}")]
    Schema(u32),
    /// `executor` 不是恰好三个条目。
    #[error("executor：必须恰好 3 个条目，实际 {0}")]
    EntryCount(usize),
    /// `moves` 不是恰好三个条目。
    #[error("moves：必须恰好 3 个条目，实际 {0}")]
    MoveCount(usize),
    /// 搬运条目的 `key` 出现了不止一次。
    #[error("moves[{entry}].key：{key} 重复")]
    MoveDuplicateKey {
        /// 条目序号。
        entry: usize,
        /// 重复的 key。
        key: String,
    },
    /// 某个必需的搬运 `key` 没有出现。
    #[error("moves：缺少 key {0}")]
    MoveMissingKey(&'static str),
    /// 搬运条目字段不合格。
    #[error("moves[{entry}]（{key}）.{field}：{message}")]
    MoveField {
        /// 条目序号。
        entry: usize,
        /// 条目的 key 原文。
        key: String,
        /// 字段路径，如 `method.params`。
        field: &'static str,
        /// 简体中文说明。
        message: String,
    },
    /// 某个 `key` 出现了不止一次。
    #[error("executor[{entry}].key：{key} 重复")]
    DuplicateKey {
        /// 条目序号。
        entry: usize,
        /// 重复的 key。
        key: String,
    },
    /// 某个必需的 `key` 没有出现。
    #[error("executor：缺少 key {0}")]
    MissingKey(&'static str),
    /// 条目字段不合格。
    #[error("executor[{entry}]（{key}）.{field}：{message}")]
    Field {
        /// 条目序号。
        entry: usize,
        /// 条目的 key 原文。
        key: String,
        /// 字段路径，如 `method.params`。
        field: &'static str,
        /// 简体中文说明。
        message: String,
    },
    /// `managed` 段校验不合格。
    #[error("{field}：{message}")]
    Managed {
        /// 字段路径，如 `managed.methods[3].method.params`。
        field: String,
        /// 简体中文说明。
        message: String,
    },
    /// `reads` 中的字段不合格。
    #[error("{field}：{message}")]
    Reads {
        /// 字段路径，如 `reads.save_busy.field_offset`。
        field: &'static str,
        /// 简体中文说明。
        message: String,
    },
}

impl ActionsError {
    /// 出错的字段路径；不针对单个字段的错误返回顶层字段名。
    pub fn field(&self) -> &str {
        match self {
            Self::Json(_) => "$",
            Self::Schema(_) => "schema",
            Self::EntryCount(_) | Self::MissingKey(_) => "executor",
            Self::MoveCount(_) | Self::MoveMissingKey(_) => "moves",
            Self::MoveDuplicateKey { .. } => "key",
            Self::MoveField { field, .. } => field,
            Self::DuplicateKey { .. } => "key",
            Self::Field { field, .. } | Self::Reads { field, .. } => field,
            Self::Managed { field, .. } => field.as_str(),
        }
    }
}
