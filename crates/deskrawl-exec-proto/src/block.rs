//! 请求、整块解码与纯函数状态转换（`docs/executor-spec.md` 第 3.2、3.3 节）。

use sha2::{Digest, Sha256};

use crate::layout::{
    LEN_MOVE_FIELDS, LEN_RESERVED_112, MAGIC, OFF_ADAPTER_DIGEST, OFF_ARG, OFF_DEADLINE_MS,
    OFF_DONE_SEQ, OFF_EXPECTED_SIGNATURE, OFF_HOST_PID, OFF_KIND, OFF_MAGIC, OFF_MOVE_COUNT,
    OFF_MOVE_DIR, OFF_MOVE_FROM, OFF_MOVE_TO, OFF_PAYLOAD, OFF_REQUEST_SEQ, OFF_RESERVED_44,
    OFF_RESERVED_112, OFF_RESPONSE, OFF_STATE, OFF_VERSION, PAYLOAD_CAPACITY, PAYLOAD_MAX_JSON,
    PROTOCOL_VERSION, RESPONSE_END, SHM_SIZE, ShmBuf, first_nonzero, read_u32, read_u64, write_u32,
    write_u64, zero,
};
use crate::{ArmPayload, Command, CommandKind, MoveDirection, ProtoError, Rarity, Response};

/// 共享内存中的状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    /// 0：空闲，初始化后尚未有过请求。
    Idle = 0,
    /// 1：宿主已写入请求。
    Requested = 1,
    /// 2：组件已领取，正在执行。
    Executing = 2,
    /// 3：组件已写响应。
    Done = 3,
    /// 4：宿主在组件领取前撤销了请求。
    Cancelled = 4,
}

impl State {
    /// 编码值。
    pub fn code(self) -> u32 {
        self as u32
    }

    /// 从编码值解析。
    pub fn from_code(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Idle),
            1 => Some(Self::Requested),
            2 => Some(Self::Executing),
            3 => Some(Self::Done),
            4 => Some(Self::Cancelled),
            _ => None,
        }
    }
}

/// 适配包标识摘要：标识文本 UTF-8 字节的 SHA-256。
pub fn adapter_digest(adapter_id: &str) -> [u8; 32] {
    Sha256::digest(adapter_id.as_bytes()).into()
}

/// 宿主写入的请求（序号与状态由转换函数管理，不在本结构中）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// 命令。
    pub command: Command,
    /// 适配包标识摘要；`Arm` 时必须等于 `adapter_digest(payload.adapter_id)`。
    pub adapter_digest: [u8; 32],
    /// 宿主计划时的背包摘要。
    pub expected_signature: u64,
    /// 截止时间（毫秒，单调时钟）。
    pub deadline_ms: u64,
}

impl Request {
    /// 把请求字段（种类、参数、摘要、截止时间与载荷区）写入缓冲区。
    ///
    /// 先完成全部校验再写入，出错时缓冲区不变。不修改魔数、序号、状态与响应区；
    /// 完整的“开始请求”转换见 [`host_begin`]。
    pub fn encode(&self, buf: &mut ShmBuf) -> Result<(), ProtoError> {
        let payload = match &self.command {
            Command::Arm(p) => {
                let json = p.encode()?;
                if adapter_digest(&p.adapter_id) != self.adapter_digest {
                    return Err(ProtoError::AdapterDigestMismatch);
                }
                Some(json)
            }
            _ => None,
        };
        write_u32(buf, OFF_KIND, self.command.kind().code());
        write_u32(buf, OFF_ARG, self.command.arg());
        write_u32(buf, OFF_RESERVED_44, 0);
        buf[OFF_ADAPTER_DIGEST..OFF_ADAPTER_DIGEST + 32].copy_from_slice(&self.adapter_digest);
        write_u64(buf, OFF_EXPECTED_SIGNATURE, self.expected_signature);
        write_u64(buf, OFF_DEADLINE_MS, self.deadline_ms);
        // 搬运参数区：仅 MoveSlot 写入，其余命令清 0，保证“解码后再编码”逐字节一致。
        match &self.command {
            Command::MoveSlot {
                direction,
                from,
                to,
                count,
            } => {
                write_u32(buf, OFF_MOVE_DIR, direction.code());
                write_u32(buf, OFF_MOVE_FROM, *from);
                write_u32(buf, OFF_MOVE_TO, *to);
                write_u32(buf, OFF_MOVE_COUNT, *count);
            }
            _ => zero(buf, OFF_MOVE_DIR, OFF_MOVE_DIR + LEN_MOVE_FIELDS),
        }
        zero(buf, OFF_RESERVED_112, OFF_RESERVED_112 + LEN_RESERVED_112);
        zero(buf, OFF_PAYLOAD, SHM_SIZE);
        if let Some(json) = payload {
            // encode 已保证长度不超过 3068，转换为 u32 不会丢位。
            write_u32(buf, OFF_PAYLOAD, json.len() as u32);
            buf[OFF_PAYLOAD + 4..OFF_PAYLOAD + 4 + json.len()].copy_from_slice(&json);
        }
        Ok(())
    }

    /// 解码整个缓冲区并取出请求；空闲状态没有请求。
    pub fn decode(buf: &ShmBuf) -> Result<Self, ProtoError> {
        Block::decode(buf)?.request.ok_or(ProtoError::NoRequest)
    }

    /// 是否已过截止时间（`now_ms` 与 `deadline_ms` 取自同一单调时钟）。
    pub fn is_expired(&self, now_ms: u64) -> bool {
        now_ms > self.deadline_ms
    }

    /// 解码请求区；调用方已确认种类非 0。
    fn decode_region(buf: &ShmBuf, kind_code: u32) -> Result<Self, ProtoError> {
        let kind = CommandKind::from_code(kind_code).ok_or(ProtoError::UnknownKind(kind_code))?;
        let arg = read_u32(buf, OFF_ARG);
        let mut adapter = [0u8; 32];
        adapter.copy_from_slice(&buf[OFF_ADAPTER_DIGEST..OFF_ADAPTER_DIGEST + 32]);
        let bad_arg = ProtoError::InvalidArg {
            kind: kind_code,
            arg,
        };
        let command = match kind {
            CommandKind::SalvageAll => Command::SalvageAll {
                rarity: Rarity::from_value(arg).ok_or(bad_arg)?,
            },
            // 搬运命令的 arg 是方向编码，不能落入“其余命令 arg 必须为 0”的检查。
            CommandKind::MoveSlot => {
                let direction = MoveDirection::from_code(arg).ok_or(bad_arg)?;
                let from = read_u32(buf, OFF_MOVE_FROM);
                let to = read_u32(buf, OFF_MOVE_TO);
                let count = read_u32(buf, OFF_MOVE_COUNT);
                // 数量 0 没有意义：不做隐式归一化，直接拒绝，避免“请求数量”与“执行数量”不一致。
                if count == 0 {
                    return Err(ProtoError::InvalidMoveValue {
                        field: "count",
                        value: count,
                    });
                }
                Command::MoveSlot {
                    direction,
                    from,
                    to,
                    count,
                }
            }
            _ if arg != 0 => return Err(bad_arg),
            CommandKind::Arm => {
                let payload = decode_payload(buf)?;
                // 头部摘要与载荷不一致说明请求被部分改写，组件不能据此启用。
                if adapter_digest(&payload.adapter_id) != adapter {
                    return Err(ProtoError::AdapterDigestMismatch);
                }
                Command::Arm(payload)
            }
            CommandKind::Probe => Command::Probe,
            CommandKind::SellAll => Command::SellAll,
            CommandKind::DepositAll => Command::DepositAll,
            CommandKind::Unload => Command::Unload,
        };
        // 非搬运命令的搬运参数区必须为 0（搬运命令的字段已整体解码）。
        if kind != CommandKind::MoveSlot
            && let Some(offset) = first_nonzero(buf, OFF_MOVE_DIR, LEN_MOVE_FIELDS)
        {
            return Err(ProtoError::NonZeroReserved { offset });
        }
        if kind != CommandKind::Arm
            && let Some(offset) = first_nonzero(buf, OFF_PAYLOAD, PAYLOAD_CAPACITY)
        {
            return Err(ProtoError::NonZeroPayload { offset });
        }
        Ok(Self {
            command,
            adapter_digest: adapter,
            expected_signature: read_u64(buf, OFF_EXPECTED_SIGNATURE),
            deadline_ms: read_u64(buf, OFF_DEADLINE_MS),
        })
    }
}

fn decode_payload(buf: &ShmBuf) -> Result<ArmPayload, ProtoError> {
    let declared = read_u32(buf, OFF_PAYLOAD) as usize;
    // 先按声明长度检查上限再切片，任意长度值都不会越界。
    if declared > PAYLOAD_MAX_JSON {
        return Err(ProtoError::PayloadTooLarge {
            len: declared,
            max: PAYLOAD_MAX_JSON,
        });
    }
    let start = OFF_PAYLOAD + 4;
    let end = start + declared;
    if let Some(offset) = first_nonzero(buf, end, SHM_SIZE - end) {
        return Err(ProtoError::NonZeroPayload { offset });
    }
    ArmPayload::decode(&buf[start..end])
}

/// 整个共享内存块的解码结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// 宿主进程编号。
    pub host_pid: u32,
    /// 请求序号。
    pub request_seq: u64,
    /// 已处理序号。
    pub done_seq: u64,
    /// 状态。
    pub state: State,
    /// 当前（或最近一次）请求；空闲时为 `None`。
    pub request: Option<Request>,
    /// 响应；只有状态为“完成”时存在。
    pub response: Option<Response>,
}

impl Block {
    /// 校验并解码整个缓冲区。对任何输入都不 panic。
    pub fn decode(buf: &ShmBuf) -> Result<Self, ProtoError> {
        if buf[OFF_MAGIC..OFF_MAGIC + 8] != MAGIC {
            return Err(ProtoError::BadMagic);
        }
        let version = read_u32(buf, OFF_VERSION);
        if version != PROTOCOL_VERSION {
            return Err(ProtoError::UnsupportedVersion(version));
        }
        if let Some(offset) = first_nonzero(buf, OFF_RESERVED_44, 4)
            .or_else(|| first_nonzero(buf, OFF_RESERVED_112, LEN_RESERVED_112))
        {
            return Err(ProtoError::NonZeroReserved { offset });
        }
        let state_code = read_u32(buf, OFF_STATE);
        let state = State::from_code(state_code).ok_or(ProtoError::UnknownState(state_code))?;
        let kind = read_u32(buf, OFF_KIND);
        // 空闲时不应有命令，其余状态必须有命令；kind 为 0 表示“没有命令”。
        if (state == State::Idle) != (kind == 0) {
            return Err(ProtoError::InvalidState {
                state: state_code,
                kind,
            });
        }
        let request_seq = read_u64(buf, OFF_REQUEST_SEQ);
        let done_seq = read_u64(buf, OFF_DONE_SEQ);
        let seq_ok = match state {
            State::Idle => request_seq == 0 && done_seq == 0,
            // 已请求时允许 request_seq <= done_seq：这是重复或乱序投递，由领取转换拒绝。
            State::Requested => request_seq > 0,
            State::Executing | State::Cancelled => request_seq > done_seq,
            State::Done => request_seq == done_seq && request_seq > 0,
        };
        if !seq_ok {
            return Err(ProtoError::SeqOrder {
                state,
                request_seq,
                done_seq,
            });
        }
        if state != State::Done
            && let Some(offset) = first_nonzero(buf, OFF_RESPONSE, RESPONSE_END - OFF_RESPONSE)
        {
            return Err(ProtoError::UnexpectedResponse { state, offset });
        }
        let request = if state == State::Idle {
            // 空闲状态的请求区与载荷区必须全 0，保证解码结果能原样编码回去。
            // 空闲时请求参数区、搬运参数区、保留区与载荷区都必须为 0。
            if let Some(offset) = first_nonzero(buf, OFF_ARG, OFF_PAYLOAD - OFF_ARG)
                .or_else(|| first_nonzero(buf, OFF_PAYLOAD, PAYLOAD_CAPACITY))
            {
                return Err(ProtoError::IdleNotEmpty { offset });
            }
            None
        } else {
            Some(Request::decode_region(buf, kind)?)
        };
        let response = if state == State::Done {
            Some(Response::decode_region(buf)?)
        } else {
            None
        };
        Ok(Self {
            host_pid: read_u32(buf, OFF_HOST_PID),
            request_seq,
            done_seq,
            state,
            request,
            response,
        })
    }
}

/// 宿主：初始化共享内存（全部清零后写魔数、版本与进程编号，状态为空闲）。
pub fn host_init(buf: &mut ShmBuf, host_pid: u32) {
    buf.fill(0);
    buf[OFF_MAGIC..OFF_MAGIC + 8].copy_from_slice(&MAGIC);
    write_u32(buf, OFF_VERSION, PROTOCOL_VERSION);
    write_u32(buf, OFF_HOST_PID, host_pid);
    write_u32(buf, OFF_STATE, State::Idle.code());
}

/// 宿主：开始一个新请求，返回新的请求序号。
///
/// 只能在没有未完成请求时开始（空闲、完成或已撤销）；序号加 1，到 `u64::MAX` 时返回
/// `SeqExhausted` 而不是回绕。写入顺序为请求字段、清空响应区、序号、最后才是状态，
/// 与后续轮次在真实共享内存中“状态最后发布”的顺序一致。
pub fn host_begin(buf: &mut ShmBuf, request: &Request) -> Result<u64, ProtoError> {
    let block = Block::decode(buf)?;
    let seq = block
        .request_seq
        .checked_add(1)
        .ok_or(ProtoError::SeqExhausted)?;
    host_begin_at(buf, request, seq)
}

/// 宿主：以指定序号 `next_seq` 开始一个新请求（供长驻宿主跨会话单调递增序号使用）。
///
/// 只能在没有未完成请求时开始（空闲、完成或已撤销），且 `next_seq` 必须严格大于当前
/// `request_seq`（空闲时 `request_seq` 为 0，因此任意 `next_seq >= 1` 均合法）。
pub fn host_begin_at(
    buf: &mut ShmBuf,
    request: &Request,
    next_seq: u64,
) -> Result<u64, ProtoError> {
    let block = Block::decode(buf)?;
    if !matches!(block.state, State::Idle | State::Done | State::Cancelled) {
        return Err(ProtoError::InvalidTransition {
            from: block.state,
            action: "开始请求",
        });
    }
    if next_seq <= block.request_seq {
        return Err(ProtoError::SeqOrder {
            state: block.state,
            request_seq: next_seq,
            done_seq: block.done_seq,
        });
    }
    request.encode(buf)?;
    zero(buf, OFF_RESPONSE, RESPONSE_END);
    write_u64(buf, OFF_REQUEST_SEQ, next_seq);
    write_u32(buf, OFF_STATE, State::Requested.code());
    Ok(next_seq)
}

/// 宿主：撤销尚未被组件领取的请求。已开始执行的请求不能撤销（批量方法不可中断）。
pub fn host_cancel(buf: &mut ShmBuf) -> Result<u64, ProtoError> {
    let block = Block::decode(buf)?;
    if block.state != State::Requested {
        return Err(ProtoError::InvalidTransition {
            from: block.state,
            action: "撤销请求",
        });
    }
    write_u32(buf, OFF_STATE, State::Cancelled.code());
    Ok(block.request_seq)
}

/// 组件领取到的请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claimed {
    /// 请求序号。
    pub seq: u64,
    /// 宿主进程编号。
    pub host_pid: u32,
    /// 请求内容。
    pub request: Request,
}

/// 组件：领取请求，状态改为执行中。
///
/// 只处理 `state == 已请求` 且 `request_seq > done_seq` 的请求；已撤销返回 `Cancelled`，
/// 已处理过（重复投递）返回 `AlreadyDone`，两者都不修改缓冲区，组件据此不执行。
pub fn component_claim(buf: &mut ShmBuf) -> Result<Claimed, ProtoError> {
    let block = Block::decode(buf)?;
    match block.state {
        State::Requested => {}
        State::Cancelled => {
            return Err(ProtoError::Cancelled {
                seq: block.request_seq,
            });
        }
        State::Done => {
            return Err(ProtoError::AlreadyDone {
                request_seq: block.request_seq,
                done_seq: block.done_seq,
            });
        }
        other => {
            return Err(ProtoError::InvalidTransition {
                from: other,
                action: "领取请求",
            });
        }
    }
    if block.request_seq <= block.done_seq {
        return Err(ProtoError::AlreadyDone {
            request_seq: block.request_seq,
            done_seq: block.done_seq,
        });
    }
    let request = block.request.ok_or(ProtoError::NoRequest)?;
    write_u32(buf, OFF_STATE, State::Executing.code());
    Ok(Claimed {
        seq: block.request_seq,
        host_pid: block.host_pid,
        request,
    })
}

/// 组件：写响应，`done_seq` 置为当前请求序号，状态改为完成。只能在执行中调用。
pub fn component_respond(buf: &mut ShmBuf, response: &Response) -> Result<u64, ProtoError> {
    let block = Block::decode(buf)?;
    if block.state != State::Executing {
        return Err(ProtoError::InvalidTransition {
            from: block.state,
            action: "写响应",
        });
    }
    response.encode(buf);
    write_u64(buf, OFF_DONE_SEQ, block.request_seq);
    write_u32(buf, OFF_STATE, State::Done.code());
    Ok(block.request_seq)
}
