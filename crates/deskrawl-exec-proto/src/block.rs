//! 请求、整块解码与纯函数状态转换（`docs/executor-spec.md` 第 3.2、3.3 节、`docs/m13-spec.md` 第 1 节）。

use sha2::{Digest, Sha256};

use serde::de::DeserializeOwned;

use crate::layout::{
    LEN_RESERVED_180, MAGIC, MAP_ID_CAPACITY, OFF_ADAPTER_DIGEST, OFF_ARG, OFF_DEADLINE_MS,
    OFF_DONE_SEQ, OFF_EXPECTED_SIGNATURE, OFF_HOST_PID, OFF_KIND, OFF_MAGIC, OFF_MAP_ID,
    OFF_MAP_ID_LEN, OFF_PARAM_0, OFF_PARAM_1, OFF_PARAM_2, OFF_PARAM_3, OFF_PAYLOAD,
    OFF_REQUEST_SEQ, OFF_RESERVED_44, OFF_RESERVED_180, OFF_RESPONSE, OFF_RESULT_LEN, OFF_STATE,
    OFF_VERSION, PAYLOAD_MAX_JSON, PROTOCOL_VERSION, RESPONSE_END, SHM_SIZE, ShmBuf, first_nonzero,
    read_u32, read_u64, write_u32, write_u64, zero,
};
use crate::{
    ArmPayload, AuctionLocalRemoveParams, AuctionUploadParams, Command, CommandKind,
    CubeTransmuteParams, LifeSkillLearnParams, M14ArmPayload, M14QueryKind, M16ArmPayload,
    M16CraftParams, M16EquipSkillParams, M16MerchantBuyParams, M16QueryKind, ManagedArmPayload,
    MoveDirection, ProtoError, Rarity, Response, TalentAddPointParams,
};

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
    /// 适配包标识摘要；`Arm` 与 `ArmManaged` 时必须等于 `adapter_digest(payload.adapter_id)`。
    pub adapter_digest: [u8; 32],
    /// 宿主计划时的背包摘要（`0` 表示组件不核对）。
    pub expected_signature: u64,
    /// 截止时间（毫秒，单调时钟）。
    pub deadline_ms: u64,
}

impl Request {
    /// 把请求字段写入缓冲区。
    ///
    /// 先完成全部参数与载荷校验再写入，出错时缓冲区不变。不修改魔数、序号、状态与响应区；
    /// 完整的“开始请求”转换见 [`host_begin`]。
    pub fn encode(&self, buf: &mut ShmBuf) -> Result<(), ProtoError> {
        self.command.validate_params()?;
        let payload = match &self.command {
            Command::Arm(p) => {
                let json = p.encode()?;
                if adapter_digest(&p.adapter_id) != self.adapter_digest {
                    return Err(ProtoError::AdapterDigestMismatch);
                }
                Some(json)
            }
            Command::ArmManaged(p) => {
                let json = p.encode()?;
                if adapter_digest(&p.adapter_id) != self.adapter_digest {
                    return Err(ProtoError::AdapterDigestMismatch);
                }
                Some(json)
            }
            Command::ArmM14(p) => {
                let json = p.encode()?;
                if adapter_digest(&p.adapter_id) != self.adapter_digest {
                    return Err(ProtoError::AdapterDigestMismatch);
                }
                Some(json)
            }
            Command::ArmM16(p) => {
                let json = p.encode()?;
                if adapter_digest(&p.adapter_id) != self.adapter_digest {
                    return Err(ProtoError::AdapterDigestMismatch);
                }
                Some(json)
            }
            _ => self.command.m14_payload_json()?,
        };
        if let Some(json) = &payload
            && json.len() > PAYLOAD_MAX_JSON
        {
            return Err(ProtoError::PayloadTooLarge {
                len: json.len(),
                max: PAYLOAD_MAX_JSON,
            });
        }
        write_u32(buf, OFF_KIND, self.command.kind().code());
        write_u32(buf, OFF_ARG, self.command.arg());
        write_u32(buf, OFF_RESERVED_44, 0);
        buf[OFF_ADAPTER_DIGEST..OFF_ADAPTER_DIGEST + 32].copy_from_slice(&self.adapter_digest);
        write_u64(buf, OFF_EXPECTED_SIGNATURE, self.expected_signature);
        write_u64(buf, OFF_DEADLINE_MS, self.deadline_ms);

        let p = self.command.param_words();
        write_u32(buf, OFF_PARAM_0, p[0]);
        write_u32(buf, OFF_PARAM_1, p[1]);
        write_u32(buf, OFF_PARAM_2, p[2]);
        write_u32(buf, OFF_PARAM_3, p[3]);

        // map_id 区：先整体清零再按命令写入，保证尾部与未使用字段恒为 0。
        zero(buf, OFF_MAP_ID_LEN, OFF_RESERVED_180);
        if let Some(map_id) = self.command.map_id() {
            write_u32(buf, OFF_MAP_ID_LEN, map_id.len() as u32);
            buf[OFF_MAP_ID..OFF_MAP_ID + map_id.len()].copy_from_slice(map_id.as_bytes());
        }
        zero(buf, OFF_RESERVED_180, OFF_RESERVED_180 + LEN_RESERVED_180);
        zero(buf, OFF_PAYLOAD, OFF_RESULT_LEN);
        if let Some(json) = payload {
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
        let p = [
            read_u32(buf, OFF_PARAM_0),
            read_u32(buf, OFF_PARAM_1),
            read_u32(buf, OFF_PARAM_2),
            read_u32(buf, OFF_PARAM_3),
        ];
        let map_id_len = read_u32(buf, OFF_MAP_ID_LEN);
        if map_id_len > MAP_ID_CAPACITY as u32 {
            return Err(ProtoError::InvalidMapId(format!(
                "长度 {map_id_len} 超过 {MAP_ID_CAPACITY}"
            )));
        }
        let tail_start = OFF_MAP_ID + map_id_len as usize;
        let tail_end = OFF_MAP_ID + MAP_ID_CAPACITY;
        if let Some(offset) = first_nonzero(buf, tail_start, tail_end - tail_start) {
            return Err(ProtoError::NonZeroReserved { offset });
        }

        let mut adapter = [0u8; 32];
        adapter.copy_from_slice(&buf[OFF_ADAPTER_DIGEST..OFF_ADAPTER_DIGEST + 32]);
        let bad_arg = ProtoError::InvalidArg {
            kind: kind_code,
            arg,
        };

        let command = match kind {
            CommandKind::Arm => {
                let payload = decode_arm_payload(buf)?;
                if adapter_digest(&payload.adapter_id) != adapter {
                    return Err(ProtoError::AdapterDigestMismatch);
                }
                Command::Arm(payload)
            }
            CommandKind::ArmManaged => {
                let payload = decode_managed_payload(buf)?;
                if adapter_digest(&payload.adapter_id) != adapter {
                    return Err(ProtoError::AdapterDigestMismatch);
                }
                Command::ArmManaged(payload)
            }
            CommandKind::SalvageAll => Command::SalvageAll {
                rarity: Rarity::from_value(arg).ok_or(bad_arg)?,
            },
            CommandKind::MoveSlot => {
                let direction = MoveDirection::from_code(arg).ok_or(bad_arg)?;
                if p[0] != arg {
                    return Err(ProtoError::InvalidMoveValue {
                        field: "direction",
                        value: p[0],
                    });
                }
                Command::MoveSlot {
                    direction,
                    from: p[1],
                    to: p[2],
                    count: p[3],
                }
            }
            CommandKind::Probe => Command::Probe,
            CommandKind::SellAll => Command::SellAll,
            CommandKind::DepositAll => Command::DepositAll,
            CommandKind::Unload => Command::Unload,
            CommandKind::PickupGround => Command::PickupGround { max_pickups: p[0] },
            CommandKind::CarriageCollect => Command::CarriageCollect { max_collect: p[0] },
            CommandKind::OpenNextChest => Command::OpenNextChest {
                min_slot_plus_one: p[0],
            },
            CommandKind::ReturnTown => Command::ReturnTown { mode: p[0] },
            CommandKind::EnterMap => {
                let slice = &buf[OFF_MAP_ID..tail_start];
                let map_id = std::str::from_utf8(slice)
                    .map_err(|_| ProtoError::InvalidMapId("map_id 不是合法 UTF-8".to_owned()))?
                    .to_owned();
                Command::EnterMap {
                    map_id,
                    mythic_tier: arg,
                    require_town: p[0] != 0,
                }
            }
            CommandKind::SetDifficulty => Command::SetDifficulty { difficulty: arg },
            CommandKind::EquipItem => Command::EquipItem {
                equip_slot_id: arg,
                src_index: p[0],
            },
            CommandKind::MythicAdvance => Command::MythicAdvance {
                next_tier: p[0] != 0,
            },
            CommandKind::RecoverDeath => Command::RecoverDeath { retreat: arg != 0 },
            CommandKind::ReconnectSlot => Command::ReconnectSlot {
                mode: arg,
                slot_index: p[0],
            },
            CommandKind::SetAutoRun => Command::SetAutoRun { mode: p[0] },
            CommandKind::ArmM14 => {
                let payload = M14ArmPayload::decode(payload_slice(buf)?)?;
                if adapter_digest(&payload.adapter_id) != adapter {
                    return Err(ProtoError::AdapterDigestMismatch);
                }
                Command::ArmM14(payload)
            }
            CommandKind::M14Query => Command::M14Query {
                kind: M14QueryKind::from_code(arg).ok_or(bad_arg)?,
                channel: p[0],
            },
            CommandKind::CubeTransmute => {
                let v: CubeTransmuteParams = decode_json_payload(buf)?;
                Command::CubeTransmute {
                    slots: v.slots,
                    uids: v.uids,
                }
            }
            CommandKind::AuctionUploadStart => {
                let v: AuctionUploadParams = decode_json_payload(buf)?;
                Command::AuctionUploadStart {
                    slot_index: v.slot_index,
                    uid: v.uid,
                    instance_id: v.instance_id,
                }
            }
            CommandKind::AuctionLocalRemove => {
                let v: AuctionLocalRemoveParams = decode_json_payload(buf)?;
                Command::AuctionLocalRemove {
                    slot_index: v.slot_index,
                    uid: v.uid,
                }
            }
            CommandKind::TalentAddPoint => {
                let v: TalentAddPointParams = decode_json_payload(buf)?;
                Command::TalentAddPoint {
                    key: v.key,
                    max_points_cap: v.max_points_cap,
                }
            }
            CommandKind::LifeSkillLearn => {
                let v: LifeSkillLearnParams = decode_json_payload(buf)?;
                Command::LifeSkillLearn {
                    key: v.key,
                    max_cost: v.max_cost,
                }
            }
            CommandKind::ArmM16 => {
                let payload = M16ArmPayload::decode(payload_slice(buf)?)?;
                if adapter_digest(&payload.adapter_id) != adapter {
                    return Err(ProtoError::AdapterDigestMismatch);
                }
                Command::ArmM16(payload)
            }
            CommandKind::M16Query => Command::M16Query {
                kind: M16QueryKind::from_code(arg).ok_or(bad_arg)?,
                offset: p[0],
                limit: p[1],
            },
            CommandKind::M16CraftRecipe => {
                let v: M16CraftParams = decode_json_payload(buf)?;
                Command::M16CraftRecipe {
                    output_asset: v.output_asset,
                    ingredients: v.ingredients,
                    gold_cost: v.gold_cost,
                    count: v.count,
                }
            }
            CommandKind::M16EquipSkill => {
                let v: M16EquipSkillParams = decode_json_payload(buf)?;
                Command::M16EquipSkill {
                    slot: v.slot,
                    ability_key: v.ability_key,
                    player_level: v.player_level,
                }
            }
            CommandKind::M16MerchantBuy => {
                let v: M16MerchantBuyParams = decode_json_payload(buf)?;
                Command::M16MerchantBuy {
                    base_item_id: v.base_item_id,
                    currency_asset: v.currency_asset,
                    max_unit_price: v.max_unit_price,
                }
            }
        };

        // 规范字一致性：解码出的命令再编码必须还原同样的 arg / p0..p3 / map_id_len，
        // 这样任何禁用参数位非 0 或非规范布尔编码（例如 p0=2）都会被拒绝。
        command.validate_params()?;
        if command.arg() != arg {
            return Err(ProtoError::InvalidArg {
                kind: kind_code,
                arg,
            });
        }
        let want_p = command.param_words();
        if let Some(i) = (0..4).find(|&i| want_p[i] != p[i]) {
            const FIELDS: [&str; 4] = ["p0", "p1", "p2", "p3"];
            return Err(ProtoError::InvalidParam {
                kind: kind_code,
                field: FIELDS[i],
                value: p[i],
            });
        }
        let expected_map_len = command.map_id().map_or(0usize, str::len) as u32;
        if map_id_len != expected_map_len {
            return Err(ProtoError::InvalidMapId(format!(
                "map_id_len {map_id_len} 与命令要求的 {expected_map_len} 不符"
            )));
        }

        if !kind.allows_payload()
            && let Some(offset) = first_nonzero(buf, OFF_PAYLOAD, OFF_RESULT_LEN - OFF_PAYLOAD)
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

fn payload_slice(buf: &ShmBuf) -> Result<&[u8], ProtoError> {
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
    if let Some(offset) = first_nonzero(buf, end, OFF_RESULT_LEN - end) {
        return Err(ProtoError::NonZeroPayload { offset });
    }
    Ok(&buf[start..end])
}

fn decode_arm_payload(buf: &ShmBuf) -> Result<ArmPayload, ProtoError> {
    ArmPayload::decode(payload_slice(buf)?)
}

fn decode_managed_payload(buf: &ShmBuf) -> Result<ManagedArmPayload, ProtoError> {
    ManagedArmPayload::decode(payload_slice(buf)?)
}

fn decode_json_payload<T: DeserializeOwned>(buf: &ShmBuf) -> Result<T, ProtoError> {
    serde_json::from_slice(payload_slice(buf)?).map_err(|e| ProtoError::PayloadJson(e.to_string()))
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
            .or_else(|| first_nonzero(buf, OFF_RESERVED_180, LEN_RESERVED_180))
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
                .or_else(|| first_nonzero(buf, OFF_RESULT_LEN, SHM_SIZE - OFF_RESULT_LEN))
        {
            return Err(ProtoError::UnexpectedResponse { state, offset });
        }
        let request = if state == State::Idle {
            // 空闲状态的请求区、载荷区与结果区必须全 0，保证解码结果能原样编码回去。
            if let Some(offset) = first_nonzero(buf, OFF_ARG, OFF_PAYLOAD - OFF_ARG)
                .or_else(|| first_nonzero(buf, OFF_PAYLOAD, OFF_RESULT_LEN - OFF_PAYLOAD))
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
    zero(buf, OFF_RESULT_LEN, SHM_SIZE);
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
