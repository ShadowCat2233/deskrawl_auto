use crate::ProtoError;
use crate::layout::{
    EXCEPTION_MAX_UNITS, FLAG_ARMED, FLAG_EXCEPTION_PRESENT, FLAG_M14_ARMED, FLAG_M16_ARMED,
    FLAG_MAIN_THREAD_OK, FLAG_MANAGED_ARMED, FLAG_RESULT_PRESENT, FLAGS_KNOWN, LEN_RESERVED_568,
    OFF_AFTER_SIGNATURE, OFF_BEFORE_SIGNATURE, OFF_CALLBACK_TID, OFF_COMPONENT_VERSION,
    OFF_ELAPSED_US, OFF_EXCEPTION_LEN, OFF_EXCEPTION_TEXT, OFF_FLAGS, OFF_OUTCOME, OFF_REASON,
    OFF_RESERVED_568, OFF_RESPONSE, OFF_RESULT_LEN, OFF_RESULT_TEXT, OFF_RETURNED_A,
    OFF_RETURNED_B, OFF_WINDOW_TID, RESPONSE_END, RESULT_MAX_JSON, ShmBuf, first_nonzero, read_i32,
    read_u32, read_u64, write_i32, write_u32, write_u64, zero,
};

/// 组件在前置检查时拒绝执行的原因（结果码 `Refused` 的原因码）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RefusedReason {
    /// 1：尚未 `Arm`。
    NotArmed = 1,
    /// 2：回调线程不是窗口线程或不是 IL2CPP 主线程。
    ThreadMismatch = 2,
    /// 3：存档系统“忙”。
    SaveBusy = 3,
    /// 4：接收对象为空或原生对象已销毁。
    ReceiverMissing = 4,
    /// 5：背包摘要与请求不符。
    SignatureMismatch = 5,
    /// 6：`Arm` 的进程内核对失败。
    ArmCheckFailed = 6,
    /// 7：请求已过截止时间。
    Expired = 7,
    /// 8：重入。
    Reentrant = 8,
    /// 9：命令不在白名单内或品质不在 `args` 内。
    UnknownCommand = 9,
    /// 10：难度为负、超过当前可用难度上限或难度配置不存在。
    DifficultyLocked = 10,
    /// 11：游戏状态或区域不满足该原语要求。
    WrongGameStateOrArea = 11,
    /// 12：切图忙字节为 1、云请求未决为 true 或已有传送读条中。
    SceneBusy = 12,
    /// 13：进图前发现地面掉落列表非空，要求先拾取。
    UnclaimedLoot = 13,
    /// 14：地图不可用、前置/材料/首领配额/层数解锁未通过。
    EntryRequirementsFailed = 14,
    /// 15：源格锁定、神圣装备、黑雾未揭示、戒指冲突或等级/职业/部位/槽位不满足。
    LockedOrProtected = 15,
    /// 16：源格为空/越界、`map_id` 解析不出地图或重连目标角色槽位记录为空。
    ItemNotFound = 16,
    /// 17：原生冷却/未就绪安全拒绝（如开箱返回 false、非死亡态恢复、会话未就绪）。
    CooldownOrNotReady = 17,
}

impl RefusedReason {
    /// 编码值。
    pub fn code(self) -> u32 {
        self as u32
    }

    /// 从编码值解析。
    pub fn from_code(v: u32) -> Option<Self> {
        Some(match v {
            1 => Self::NotArmed,
            2 => Self::ThreadMismatch,
            3 => Self::SaveBusy,
            4 => Self::ReceiverMissing,
            5 => Self::SignatureMismatch,
            6 => Self::ArmCheckFailed,
            7 => Self::Expired,
            8 => Self::Reentrant,
            9 => Self::UnknownCommand,
            10 => Self::DifficultyLocked,
            11 => Self::WrongGameStateOrArea,
            12 => Self::SceneBusy,
            13 => Self::UnclaimedLoot,
            14 => Self::EntryRequirementsFailed,
            15 => Self::LockedOrProtected,
            16 => Self::ItemNotFound,
            17 => Self::CooldownOrNotReady,
            _ => return None,
        })
    }
}

/// 调用已开始但失败的原因（结果码 `Failed` 的原因码）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FailureReason {
    /// 1：游戏方法抛出托管异常，文本见响应的异常字段。
    ManagedException = 1,
    /// 2：组件内部错误（例如被捕获的 panic）。
    Internal = 2,
    /// 3：原生方法已调用但同回调内核验未生效。
    NativeRejected = 3,
    /// 4：换装链中途旧装清格/放回背包未完成，需立即暂停人工核对。
    PartialEquip = 4,
}

impl FailureReason {
    /// 编码值。
    pub fn code(self) -> u32 {
        self as u32
    }

    /// 从编码值解析。
    pub fn from_code(v: u32) -> Option<Self> {
        match v {
            1 => Some(Self::ManagedException),
            2 => Some(Self::Internal),
            3 => Some(Self::NativeRejected),
            4 => Some(Self::PartialEquip),
            _ => None,
        }
    }
}

/// 命令结果；拒绝与失败带原因，调用方不需要解析裸数字。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Outcome {
    /// 0：成功。
    Ok,
    /// 1：成功但没有任何物品被处理。
    NoOp,
    /// 2：未开始。
    NotStarted,
    /// 3：失败。
    Failed(FailureReason),
    /// 4：结果未知。
    Unknown,
    /// 5：组件在前置检查时拒绝。
    Refused(RefusedReason),
}

impl Outcome {
    /// 结果码。
    pub fn code(self) -> u32 {
        match self {
            Self::Ok => 0,
            Self::NoOp => 1,
            Self::NotStarted => 2,
            Self::Failed(_) => 3,
            Self::Unknown => 4,
            Self::Refused(_) => 5,
        }
    }

    /// 原因码；没有原因时为 0。
    pub fn reason_code(self) -> u32 {
        match self {
            Self::Failed(r) => r.code(),
            Self::Refused(r) => r.code(),
            _ => 0,
        }
    }

    /// 从结果码与原因码解析。
    pub fn from_codes(outcome: u32, reason: u32) -> Result<Self, ProtoError> {
        let bad = ProtoError::InvalidReason { outcome, reason };
        // 没有原因的结果必须带 0，避免同一个结果出现多种编码。
        let plain = |o: Outcome| if reason == 0 { Ok(o) } else { Err(bad.clone()) };
        match outcome {
            0 => plain(Self::Ok),
            1 => plain(Self::NoOp),
            2 => plain(Self::NotStarted),
            3 => FailureReason::from_code(reason)
                .map(Self::Failed)
                .ok_or(bad.clone()),
            4 => plain(Self::Unknown),
            5 => RefusedReason::from_code(reason)
                .map(Self::Refused)
                .ok_or(bad.clone()),
            other => Err(ProtoError::UnknownOutcome(other)),
        }
    }
}

/// 组件版本，编码为 `major<<16 | minor<<8 | patch`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct ComponentVersion {
    /// 主版本。
    pub major: u16,
    /// 次版本。
    pub minor: u8,
    /// 修订号。
    pub patch: u8,
}

impl ComponentVersion {
    /// 编码。
    pub fn to_u32(self) -> u32 {
        (u32::from(self.major) << 16) | (u32::from(self.minor) << 8) | u32::from(self.patch)
    }

    /// 解码；任何 32 位值都对应唯一的版本。
    pub fn from_u32(v: u32) -> Self {
        Self {
            major: (v >> 16) as u16,
            minor: (v >> 8) as u8,
            patch: v as u8,
        }
    }
}

/// 组件写回的响应（共享内存偏移 256–1023）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    /// 结果与原因。
    pub outcome: Outcome,
    /// 分解件数或存入格数，没有则 0。
    pub returned_a: i32,
    /// 存入时未放入的格数，没有则 0。
    pub returned_b: i32,
    /// 回调线程与窗口线程一致且是 IL2CPP 主线程。
    pub main_thread_ok: bool,
    /// 原批量组件槽处于已启用状态。
    pub armed: bool,
    /// M13 托管原生动作槽处于已启用状态。
    pub managed_armed: bool,
    /// M14 白名单槽处于已启用状态。
    pub m14_armed: bool,
    /// M16 白名单槽处于已启用状态。
    pub m16_armed: bool,
    /// 钩子回调线程编号。
    pub callback_thread_id: u32,
    /// 游戏窗口线程编号。
    pub window_thread_id: u32,
    /// 执行耗时（微秒）。
    pub elapsed_us: u32,
    /// 组件版本。
    pub component_version: ComponentVersion,
    /// 执行前背包摘要。
    pub before_signature: u64,
    /// 执行后背包摘要。
    pub after_signature: u64,
    /// 异常文本；编码时超过 128 个 UTF-16 代码单元的部分在字符边界截断。
    pub exception: Option<String>,
    /// M14 只读查询/轮询回传的紧凑 JSON；超长时编码回退为固定短 JSON 保证编码唯一。
    pub result: Option<String>,
}

impl Response {
    /// 只带结果、其余字段为零的响应。
    pub fn with_outcome(outcome: Outcome) -> Self {
        Self {
            outcome,
            returned_a: 0,
            returned_b: 0,
            main_thread_ok: false,
            armed: false,
            managed_armed: false,
            m14_armed: false,
            m16_armed: false,
            callback_thread_id: 0,
            window_thread_id: 0,
            elapsed_us: 0,
            component_version: ComponentVersion::default(),
            before_signature: 0,
            after_signature: 0,
            exception: None,
            result: None,
        }
    }

    /// 把响应写入响应区（偏移 256–1023）与结果区（偏移 49152 起），其余区域不动。
    ///
    /// 只写字段，不修改状态与序号；完整的“写响应”转换见 [`crate::component_respond`]。
    pub fn encode(&self, buf: &mut ShmBuf) {
        zero(buf, OFF_RESPONSE, RESPONSE_END);
        zero(buf, OFF_RESULT_LEN, OFF_RESULT_LEN + RESULT_MAX_JSON + 4);
        write_u32(buf, OFF_OUTCOME, self.outcome.code());
        write_u32(buf, OFF_REASON, self.outcome.reason_code());
        write_i32(buf, OFF_RETURNED_A, self.returned_a);
        write_i32(buf, OFF_RETURNED_B, self.returned_b);
        let result_bytes: Option<&[u8]> = self.result.as_deref().map(|text| {
            let raw = text.as_bytes();
            if raw.len() > RESULT_MAX_JSON {
                b"{\"error\":\"result_too_large\"}".as_slice()
            } else {
                raw
            }
        });
        let mut flags = 0;
        if self.main_thread_ok {
            flags |= FLAG_MAIN_THREAD_OK;
        }
        if self.exception.is_some() {
            flags |= FLAG_EXCEPTION_PRESENT;
        }
        if self.armed {
            flags |= FLAG_ARMED;
        }
        if self.managed_armed {
            flags |= FLAG_MANAGED_ARMED;
        }
        if self.m14_armed {
            flags |= FLAG_M14_ARMED;
        }
        if self.m16_armed {
            flags |= FLAG_M16_ARMED;
        }
        if result_bytes.is_some() {
            flags |= FLAG_RESULT_PRESENT;
        }
        write_u32(buf, OFF_FLAGS, flags);
        write_u32(buf, OFF_CALLBACK_TID, self.callback_thread_id);
        write_u32(buf, OFF_WINDOW_TID, self.window_thread_id);
        write_u32(buf, OFF_ELAPSED_US, self.elapsed_us);
        write_u32(buf, OFF_COMPONENT_VERSION, self.component_version.to_u32());
        write_u64(buf, OFF_BEFORE_SIGNATURE, self.before_signature);
        write_u64(buf, OFF_AFTER_SIGNATURE, self.after_signature);
        if let Some(text) = &self.exception {
            let units = truncate_utf16(text);
            // 长度不超过 128，转换不会丢位。
            write_u32(buf, OFF_EXCEPTION_LEN, units.len() as u32);
            for (i, u) in units.iter().enumerate() {
                let off = OFF_EXCEPTION_TEXT + i * 2;
                buf[off..off + 2].copy_from_slice(&u.to_le_bytes());
            }
        }
        if let Some(bytes) = result_bytes {
            write_u32(buf, OFF_RESULT_LEN, bytes.len() as u32);
            buf[OFF_RESULT_TEXT..OFF_RESULT_TEXT + bytes.len()].copy_from_slice(bytes);
        }
    }

    /// 解码整个缓冲区并取出响应；只有状态为“完成”时才有响应。
    pub fn decode(buf: &ShmBuf) -> Result<Self, ProtoError> {
        crate::Block::decode(buf)?
            .response
            .ok_or(ProtoError::NoResponse)
    }

    /// 只校验并解码响应区本身（不看状态）。
    pub(crate) fn decode_region(buf: &ShmBuf) -> Result<Self, ProtoError> {
        if let Some(offset) = first_nonzero(buf, OFF_RESERVED_568, LEN_RESERVED_568) {
            return Err(ProtoError::NonZeroReserved { offset });
        }
        let outcome = Outcome::from_codes(read_u32(buf, OFF_OUTCOME), read_u32(buf, OFF_REASON))?;
        let flags = read_u32(buf, OFF_FLAGS);
        if flags & !FLAGS_KNOWN != 0 {
            return Err(ProtoError::UnknownFlags(flags));
        }
        let len = read_u32(buf, OFF_EXCEPTION_LEN);
        let exception = if flags & FLAG_EXCEPTION_PRESENT != 0 {
            Some(decode_exception(buf, len)?)
        } else {
            // 没有异常时长度与文本区都必须为 0，保证编码唯一。
            if len != 0 || first_nonzero(buf, OFF_EXCEPTION_TEXT, EXCEPTION_MAX_UNITS * 2).is_some()
            {
                return Err(ProtoError::ExceptionMismatch);
            }
            None
        };
        let result = decode_result(buf, flags)?;
        Ok(Self {
            outcome,
            returned_a: read_i32(buf, OFF_RETURNED_A),
            returned_b: read_i32(buf, OFF_RETURNED_B),
            main_thread_ok: flags & FLAG_MAIN_THREAD_OK != 0,
            armed: flags & FLAG_ARMED != 0,
            managed_armed: flags & FLAG_MANAGED_ARMED != 0,
            m14_armed: flags & FLAG_M14_ARMED != 0,
            m16_armed: flags & FLAG_M16_ARMED != 0,
            callback_thread_id: read_u32(buf, OFF_CALLBACK_TID),
            window_thread_id: read_u32(buf, OFF_WINDOW_TID),
            elapsed_us: read_u32(buf, OFF_ELAPSED_US),
            component_version: ComponentVersion::from_u32(read_u32(buf, OFF_COMPONENT_VERSION)),
            before_signature: read_u64(buf, OFF_BEFORE_SIGNATURE),
            after_signature: read_u64(buf, OFF_AFTER_SIGNATURE),
            exception,
            result,
        })
    }
}

/// 把文本转为至多 128 个 UTF-16 代码单元；只在字符边界截断，避免留下孤立的代理项。
pub fn truncate_utf16(text: &str) -> Vec<u16> {
    let mut out = Vec::with_capacity(EXCEPTION_MAX_UNITS);
    let mut tmp = [0u16; 2];
    for ch in text.chars() {
        let units = ch.encode_utf16(&mut tmp);
        if out.len() + units.len() > EXCEPTION_MAX_UNITS {
            break;
        }
        out.extend_from_slice(units);
    }
    out
}

fn decode_exception(buf: &ShmBuf, len: u32) -> Result<String, ProtoError> {
    let n = len as usize;
    if n > EXCEPTION_MAX_UNITS {
        return Err(ProtoError::ExceptionTooLong(len));
    }
    let tail_start = OFF_EXCEPTION_TEXT + n * 2;
    let tail_len = (EXCEPTION_MAX_UNITS - n) * 2;
    if first_nonzero(buf, tail_start, tail_len).is_some() {
        return Err(ProtoError::ExceptionMismatch);
    }
    let units = (0..n).map(|i| {
        let off = OFF_EXCEPTION_TEXT + i * 2;
        u16::from_le_bytes([buf[off], buf[off + 1]])
    });
    char::decode_utf16(units)
        .collect::<Result<String, _>>()
        .map_err(|_| ProtoError::InvalidExceptionText)
}

fn decode_result(buf: &ShmBuf, flags: u32) -> Result<Option<String>, ProtoError> {
    let len = read_u32(buf, OFF_RESULT_LEN) as usize;
    if flags & FLAG_RESULT_PRESENT != 0 {
        if len > RESULT_MAX_JSON
            || first_nonzero(buf, OFF_RESULT_TEXT + len, RESULT_MAX_JSON - len).is_some()
        {
            return Err(ProtoError::ResultMismatch);
        }
        let text = std::str::from_utf8(&buf[OFF_RESULT_TEXT..OFF_RESULT_TEXT + len])
            .map_err(|_| ProtoError::ResultMismatch)?;
        Ok(Some(text.to_owned()))
    } else {
        if len != 0 || first_nonzero(buf, OFF_RESULT_TEXT, RESULT_MAX_JSON).is_some() {
            return Err(ProtoError::ResultMismatch);
        }
        Ok(None)
    }
}
