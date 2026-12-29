//! 请求处理（`docs/executor-spec.md` 第 4.3 节）：纯安全 Rust，只经 trait 接触系统与运行时。

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};

use deskrawl_exec_proto::{
    ActionKey, Block, Claimed, Command, ComponentVersion, FailureReason, MoveDirection, MoveKey,
    Outcome, ProtoError, RefusedReason, Response, ShmBuf, State, component_claim,
    component_respond,
};

use crate::arm::{
    ArmCheckError, check_entries, check_m14_payload, check_m16_payload, check_managed_payload,
    check_move_entries, check_payload, check_reads,
};
use crate::bridge;
use crate::m14::run_m14;
use crate::m16::run_m16;
use crate::managed::run_native;
use crate::runtime::{Arg, Il2cppRuntime, InvokeResult, Platform, ReturnKind, Value};
use crate::state::{ExecutorState, ThreadRecord};

/// 组件版本，取自 crate 版本号；宿主加载后用 `deskrawl_executor_version` 核对。
pub const COMPONENT_VERSION: ComponentVersion = ComponentVersion {
    major: parse_version_part(env!("CARGO_PKG_VERSION_MAJOR")) as u16,
    minor: parse_version_part(env!("CARGO_PKG_VERSION_MINOR")) as u8,
    patch: parse_version_part(env!("CARGO_PKG_VERSION_PATCH")) as u8,
};

const fn parse_version_part(s: &str) -> u32 {
    let bytes = s.as_bytes();
    let mut value = 0u32;
    let mut i = 0;
    while i < bytes.len() {
        // Cargo 保证版本号各段是十进制数字；饱和运算避免编译期溢出。
        value = value
            .saturating_mul(10)
            .saturating_add((bytes[i] - b'0') as u32);
        i += 1;
    }
    value
}

/// 没有处理（也没有修改缓冲区）的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    /// 上一次处理尚未结束（嵌套的消息泵再次进入）。
    Reentrant,
    /// 请求序号不大于本组件上次领取的序号（缓冲区被回退或重复投递）。
    Replayed {
        /// 缓冲区中的请求序号。
        seq: u64,
    },
    /// 宿主已撤销该请求。
    Cancelled {
        /// 被撤销的序号。
        seq: u64,
    },
    /// 请求已处理过。
    AlreadyDone {
        /// 请求序号。
        request_seq: u64,
        /// 已处理序号。
        done_seq: u64,
    },
    /// 缓冲区不合法或状态不允许领取。
    Invalid(ProtoError),
}

/// 一次处理的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandleReport {
    /// 已领取并写入响应。
    Responded {
        /// 请求序号。
        seq: u64,
        /// 写入的结果。
        outcome: Outcome,
        /// 命令是 `Unload`：调用方应在返回后释放共享内存映射。
        unload: bool,
    },
    /// 没有领取，缓冲区未被修改。
    Skipped(SkipReason),
    /// 已领取但写响应失败（缓冲区在处理期间被改写）；调用方不应再信任这块共享内存。
    RespondFailed(ProtoError),
}

/// RAII 守卫：离开作用域时无条件清除 `in_progress`，避免异常或早退路径卡死重入保护。
struct InProgressGuard<'a>(&'a mut ExecutorState);

impl<'a> InProgressGuard<'a> {
    fn enter(state: &'a mut ExecutorState) -> Self {
        state.in_progress = true;
        Self(state)
    }
}

impl Drop for InProgressGuard<'_> {
    fn drop(&mut self) {
        self.0.in_progress = false;
    }
}

/// 处理共享内存中的一个请求：领取 → 校验截止时间与序号 → 执行 → 写响应。
///
/// 执行部分用 `catch_unwind` 包住：任何 panic 都转成 `Failed/Internal` 响应并清除启用状态，
/// 缓冲区仍是合法的“完成”状态。
pub fn handle_request(
    buf: &mut ShmBuf,
    rt: &mut dyn Il2cppRuntime,
    platform: &dyn Platform,
    state: &mut ExecutorState,
) -> HandleReport {
    if state.in_progress {
        return HandleReport::Skipped(SkipReason::Reentrant);
    }
    // 先只读解码一次，序号回退时不领取，避免把旧请求改成“执行中”。
    match Block::decode(buf) {
        Ok(block) => {
            if block.state == State::Requested
                && block.request_seq > block.done_seq
                && block.request_seq <= state.last_seq
            {
                return HandleReport::Skipped(SkipReason::Replayed {
                    seq: block.request_seq,
                });
            }
        }
        Err(e) => return HandleReport::Skipped(SkipReason::Invalid(e)),
    }
    let claimed = match component_claim(buf) {
        Ok(c) => c,
        Err(ProtoError::Cancelled { seq }) => {
            return HandleReport::Skipped(SkipReason::Cancelled { seq });
        }
        Err(ProtoError::AlreadyDone {
            request_seq,
            done_seq,
        }) => {
            return HandleReport::Skipped(SkipReason::AlreadyDone {
                request_seq,
                done_seq,
            });
        }
        Err(e) => return HandleReport::Skipped(SkipReason::Invalid(e)),
    };
    state.last_seq = claimed.seq;
    let guard = InProgressGuard::enter(state);

    let unload = matches!(claimed.request.command, Command::Unload);
    let executed = catch_unwind(AssertUnwindSafe(|| {
        execute(&claimed, &mut *rt, platform, &mut *guard.0)
    }));
    let response = match executed {
        Ok(r) => r,
        Err(payload) => {
            // 执行到一半的状态不可信：清除全部启用状态并关闭原生委托桥，之后必须重新 Arm。
            bridge::release_all(rt);
            guard.0.armed = None;
            guard.0.managed = None;
            guard.0.m14 = None;
            guard.0.m16 = None;
            panic_response(&payload, guard.0.threads)
        }
    };
    if unload {
        bridge::release_all(rt);
        guard.0.clear();
    }
    drop(guard);

    match component_respond(buf, &response) {
        Ok(seq) => HandleReport::Responded {
            seq,
            outcome: response.outcome,
            unload,
        },
        Err(e) => HandleReport::RespondFailed(e),
    }
}

fn panic_response(payload: &Box<dyn Any + Send>, threads: Option<ThreadRecord>) -> Response {
    let detail = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_default();
    let mut r = Response::with_outcome(Outcome::Failed(FailureReason::Internal));
    r.component_version = COMPONENT_VERSION;
    if let Some(t) = threads {
        r.callback_thread_id = t.callback;
        r.window_thread_id = t.window;
    }
    r.exception = Some(if detail.is_empty() {
        "组件内部错误".to_owned()
    } else {
        format!("组件内部错误：{detail}")
    });
    r
}

/// 线程核对结果。
#[derive(Debug, Clone, Copy)]
struct ThreadCheck {
    callback: u32,
    window: u32,
    ok: bool,
}

/// 第一次处理时记录回调线程与窗口线程，此后每次核对；同时要求是 IL2CPP 的 VM 线程且已附加。
fn check_threads(
    rt: &mut dyn Il2cppRuntime,
    platform: &dyn Platform,
    state: &mut ExecutorState,
) -> ThreadCheck {
    let callback = platform.current_thread_id();
    let Some(window) = platform.window_thread_id() else {
        return ThreadCheck {
            callback,
            window: 0,
            ok: false,
        };
    };
    let same = match state.threads {
        Some(record) => {
            callback == window && record.callback == callback && record.window == window
        }
        None => callback == window,
    };
    // 两个运行时查询都执行，便于诊断；只有全部为真才算主线程。
    let vm = rt.is_vm_thread();
    let attached = rt.thread_attached();
    let ok = same && vm && attached;
    // 仅在匹配成功后缓存线程对，避免首次偶发不匹配（如窗口尚未就绪）永久锁死会话。
    if ok && state.threads.is_none() {
        state.threads = Some(ThreadRecord { callback, window });
    }
    ThreadCheck {
        callback,
        window,
        ok,
    }
}

fn execute(
    claimed: &Claimed,
    rt: &mut dyn Il2cppRuntime,
    platform: &dyn Platform,
    state: &mut ExecutorState,
) -> Response {
    let started = platform.monotonic_us();
    let threads = check_threads(rt, platform, state);
    let mut response = Response::with_outcome(Outcome::Ok);
    response.component_version = COMPONENT_VERSION;
    response.callback_thread_id = threads.callback;
    response.window_thread_id = threads.window;
    response.main_thread_ok = threads.ok;

    let request = &claimed.request;
    let outcome = if request.is_expired(platform.monotonic_ms()) {
        Outcome::Refused(RefusedReason::Expired)
    } else {
        match &request.command {
            Command::Probe => probe(rt, platform, state, threads),
            Command::Arm(payload) => {
                // 任何一次 Arm 尝试都先清除旧的启用状态：失败时不能沿用旧条目。
                state.armed = None;
                if !threads.ok {
                    Outcome::Refused(RefusedReason::ThreadMismatch)
                } else {
                    match check_payload(payload, request.adapter_digest, rt, platform) {
                        Ok(set) => {
                            state.armed = Some(set);
                            Outcome::Ok
                        }
                        Err(e) => {
                            response.exception = Some(e.to_string());
                            Outcome::Refused(RefusedReason::ArmCheckFailed)
                        }
                    }
                }
            }
            Command::SalvageAll { rarity } => bulk(
                ActionKey::SalvageAllByRarity,
                Some(rarity.value()),
                claimed,
                rt,
                state,
                threads,
                &mut response,
            ),
            Command::SellAll => bulk(
                ActionKey::MerchantSellAll,
                None,
                claimed,
                rt,
                state,
                threads,
                &mut response,
            ),
            Command::DepositAll => bulk(
                ActionKey::StorageDepositAll,
                None,
                claimed,
                rt,
                state,
                threads,
                &mut response,
            ),
            Command::ArmManaged(payload) => {
                if !threads.ok {
                    Outcome::Refused(RefusedReason::ThreadMismatch)
                } else {
                    // 原子替换：只有完整核对通过才替换 state.managed；失败保持原集合不变。
                    match check_managed_payload(payload, request.adapter_digest, rt, platform) {
                        Ok(set) => {
                            state.managed = Some(set);
                            Outcome::Ok
                        }
                        Err(e) => {
                            response.exception = Some(e.to_string());
                            Outcome::Refused(RefusedReason::ArmCheckFailed)
                        }
                    }
                }
            }
            Command::ArmM14(payload) => {
                if !threads.ok {
                    Outcome::Refused(RefusedReason::ThreadMismatch)
                } else {
                    // 原子替换：完整核对通过才替换 state.m14；失败保持旧 M14 集合不变。
                    match check_m14_payload(payload, request.adapter_digest, rt, platform) {
                        Ok(set) => {
                            state.m14 = Some(set);
                            Outcome::Ok
                        }
                        Err(e) => {
                            response.exception = Some(e.to_string());
                            Outcome::Refused(RefusedReason::ArmCheckFailed)
                        }
                    }
                }
            }
            Command::ArmM16(payload) => {
                if !threads.ok {
                    Outcome::Refused(RefusedReason::ThreadMismatch)
                } else {
                    match check_m16_payload(payload, request.adapter_digest, rt, platform) {
                        Ok(set) => {
                            state.m16 = Some(set);
                            Outcome::Ok
                        }
                        Err(e) => {
                            response.exception = Some(e.to_string());
                            Outcome::Refused(RefusedReason::ArmCheckFailed)
                        }
                    }
                }
            }
            Command::M16Query { .. }
            | Command::M16CraftRecipe { .. }
            | Command::M16EquipSkill { .. }
            | Command::M16MerchantBuy { .. } => match state.m16.clone() {
                Some(set) => run_m16(
                    &request.command,
                    request.adapter_digest,
                    rt,
                    platform,
                    &set,
                    threads.ok,
                    &mut response,
                ),
                None => Outcome::Refused(RefusedReason::NotArmed),
            },
            Command::M14Query { .. }
            | Command::CubeTransmute { .. }
            | Command::AuctionUploadStart { .. }
            | Command::AuctionLocalRemove { .. }
            | Command::TalentAddPoint { .. }
            | Command::LifeSkillLearn { .. } => match state.m14.clone() {
                Some(set) => run_m14(
                    &request.command,
                    request.adapter_digest,
                    rt,
                    platform,
                    &set,
                    threads.ok,
                    &mut response,
                ),
                None => Outcome::Refused(RefusedReason::NotArmed),
            },
            // 卸载不调用游戏方法；状态由调用方在写响应前清除，映射在返回后释放。
            Command::Unload => Outcome::Ok,
            Command::MoveSlot {
                direction,
                from,
                to,
                count,
            } => move_slot(
                *direction,
                (*from, *to, *count),
                claimed,
                rt,
                state,
                threads,
                &mut response,
            ),
            Command::PickupGround { .. }
            | Command::CarriageCollect { .. }
            | Command::OpenNextChest { .. }
            | Command::ReturnTown { .. }
            | Command::EnterMap { .. }
            | Command::SetDifficulty { .. }
            | Command::EquipItem { .. }
            | Command::MythicAdvance { .. }
            | Command::RecoverDeath { .. }
            | Command::ReconnectSlot { .. }
            | Command::SetAutoRun { .. } => {
                managed_native(&request.command, claimed, rt, state, threads, &mut response)
            }
        }
    };
    response.outcome = outcome;
    response.armed = state.armed.is_some() && !matches!(request.command, Command::Unload);
    response.managed_armed = state.managed.is_some() && !matches!(request.command, Command::Unload);
    response.m14_armed = state.m14.is_some() && !matches!(request.command, Command::Unload);
    response.m16_armed = state.m16.is_some() && !matches!(request.command, Command::Unload);
    let elapsed = platform.monotonic_us().saturating_sub(started);
    response.elapsed_us = u32::try_from(elapsed).unwrap_or(u32::MAX);
    response
}

fn probe(
    rt: &mut dyn Il2cppRuntime,
    platform: &dyn Platform,
    state: &mut ExecutorState,
    threads: ThreadCheck,
) -> Outcome {
    if !threads.ok {
        return Outcome::Refused(RefusedReason::ThreadMismatch);
    }
    // 托管槽独立复核：存在时完整重核对，失败清除托管槽。
    if let Some(m) = state.managed.as_ref() {
        let payload = m.payload.clone();
        let digest = m.adapter_digest;
        match check_managed_payload(&payload, digest, rt, platform) {
            Ok(set) => state.managed = Some(set),
            Err(_) => {
                state.managed = None;
                return Outcome::Refused(RefusedReason::ArmCheckFailed);
            }
        }
    }
    // M14 槽独立复核：存在时完整重核对，失败清除 M14 槽并释放桥资源。
    if let Some(m) = state.m14.as_ref() {
        let payload = m.payload.clone();
        let digest = m.adapter_digest;
        match check_m14_payload(&payload, digest, rt, platform) {
            Ok(set) => state.m14 = Some(set),
            Err(_) => {
                state.m14 = None;
                bridge::release_all(rt);
                return Outcome::Refused(RefusedReason::ArmCheckFailed);
            }
        }
    }
    // M16 槽独立复核：存在时完整重核对，失败清除 M16 槽。
    if let Some(m) = state.m16.as_ref() {
        let payload = m.payload.clone();
        let digest = m.adapter_digest;
        match check_m16_payload(&payload, digest, rt, platform) {
            Ok(set) => state.m16 = Some(set),
            Err(_) => {
                state.m16 = None;
                return Outcome::Refused(RefusedReason::ArmCheckFailed);
            }
        }
    }
    let Some(armed) = &state.armed else {
        return Outcome::Ok;
    };
    // 已启用时重新核对：游戏热更新或模块被替换后，旧的解析结果不能再用。
    let reads = armed.reads.clone();
    let recheck = match platform.game_assembly() {
        None => Err(ArmCheckError::AssemblyMissing),
        Some(m) if m.size != armed.assembly.0 => Err(ArmCheckError::AssemblySize),
        Some(m) if m.mtime_unix != armed.assembly.1 => Err(ArmCheckError::AssemblyMtime),
        Some(m) => check_entries(&armed.entries, m.base, rt)
            .and_then(|resolved| check_reads(&reads, rt).map(|busy| (resolved, busy)))
            .and_then(|(resolved, busy)| {
                let moves = if armed.move_entries.is_empty() {
                    Vec::new()
                } else {
                    check_move_entries(&armed.move_entries, m.base, rt)?
                };
                Ok((resolved, moves, busy))
            }),
    };
    match recheck {
        Ok((resolved, moves, save_busy)) => {
            if let Some(a) = state.armed.as_mut() {
                a.resolved = resolved;
                a.resolved_moves = moves;
                a.save_busy = save_busy;
            }
            Outcome::Ok
        }
        Err(_) => {
            state.armed = None;
            Outcome::Refused(RefusedReason::ArmCheckFailed)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn bulk(
    key: ActionKey,
    rarity: Option<u32>,
    claimed: &Claimed,
    rt: &mut dyn Il2cppRuntime,
    state: &mut ExecutorState,
    threads: ThreadCheck,
    response: &mut Response,
) -> Outcome {
    let request = &claimed.request;
    // 适配包标识不同说明宿主换了适配包：旧的启用结果不适用于新请求。
    let Some((entry, save_busy)) = state
        .armed
        .as_ref()
        .filter(|a| a.adapter_digest == request.adapter_digest)
        .and_then(|a| a.get(key).map(|e| (e.clone(), a.save_busy.clone())))
    else {
        return Outcome::Refused(RefusedReason::NotArmed);
    };
    let args: Vec<Arg> = match rarity {
        Some(v) => {
            // 品质只允许适配包记录的四个按钮值之一。
            if !entry.args.contains(&v) {
                return Outcome::Refused(RefusedReason::UnknownCommand);
            }
            match i32::try_from(v) {
                Ok(i) => vec![Arg::Int32(i)],
                Err(_) => return Outcome::Refused(RefusedReason::UnknownCommand),
            }
        }
        None => Vec::new(),
    };
    if !threads.ok {
        return Outcome::Refused(RefusedReason::ThreadMismatch);
    }
    // 分解与存入自己不检查“忙”标志（D-023），读不到时也不能确认不忙，一律拒绝。
    if rt.save_system_busy(&save_busy) != Some(false) {
        return Outcome::Refused(RefusedReason::SaveBusy);
    }
    // 游戏状态读不到时由宿主外部只读检查，组件不额外拒绝；明确不允许时拒绝。
    // 协议没有专门的“游戏状态”原因码，归入 SaveBusy（“游戏当前不接受该操作”）。
    if rt.game_state_allows() == Some(false) {
        return Outcome::Refused(RefusedReason::SaveBusy);
    }
    // 接收对象每次重新读取，从不跨回调缓存托管对象。
    let receiver = match &entry.receiver {
        None => None,
        Some(r) => match rt.static_field_object(r.class, &r.field) {
            Some(read) if read.self_typed => match read.object {
                Some(obj) if obj.alive => Some(obj.handle),
                _ => return Outcome::Refused(RefusedReason::ReceiverMissing),
            },
            _ => return Outcome::Refused(RefusedReason::ReceiverMissing),
        },
    };
    // expected_signature 为 0 表示背包一致性由宿主在投递前后只读核对（D-024），组件不核对；
    // 非 0 时仍按原接口要求相等，读不到背包就无法证明相等，拒绝。
    let before = if request.expected_signature == 0 {
        rt.inventory_digest().unwrap_or(0)
    } else {
        match rt.inventory_digest() {
            Some(sig) if sig == request.expected_signature => sig,
            _ => return Outcome::Refused(RefusedReason::SignatureMismatch),
        }
    };
    response.before_signature = before;

    let ret = match key {
        ActionKey::SalvageAllByRarity => ReturnKind::Int32,
        ActionKey::MerchantSellAll => ReturnKind::Void,
        ActionKey::StorageDepositAll => ReturnKind::Int32Pair,
    };
    // 只调用一次，不重试：批量方法不可逆。
    let result = rt.invoke(&entry.method, receiver, &args, ret);
    // 执行后摘要读不到时写 0，宿主据此知道需要自己读回。
    let after = rt.inventory_digest();
    response.after_signature = after.unwrap_or(0);

    match result {
        InvokeResult::ManagedException(text) => {
            response.exception = Some(text);
            Outcome::Failed(FailureReason::ManagedException)
        }
        InvokeResult::Ok(value) => match (ret, value) {
            (ReturnKind::Int32, Value::Int32(n)) => {
                response.returned_a = n;
                count_outcome(n)
            }
            (ReturnKind::Int32Pair, Value::Int32Pair(a, b)) => {
                response.returned_a = a;
                response.returned_b = b;
                count_outcome(a)
            }
            (ReturnKind::Void, Value::Void) => match after {
                Some(sig) if sig == before => Outcome::NoOp,
                _ => Outcome::Ok,
            },
            // 方法已被调用但返回值形状不符：不能断定发生了什么，交给宿主读回核对。
            _ => Outcome::Unknown,
        },
    }
}

/// 单件搬运（`docs/m11b-spec.md` 第 4.3 节）：与批量相同的前置检查与只读摘要，
/// 调用 `actions.json` 的搬运条目一次，不重试。
#[allow(clippy::too_many_arguments)]
fn move_slot(
    direction: MoveDirection,
    slots: (u32, u32, u32),
    claimed: &Claimed,
    rt: &mut dyn Il2cppRuntime,
    state: &mut ExecutorState,
    threads: ThreadCheck,
    response: &mut Response,
) -> Outcome {
    let (from, to, count) = slots;
    let (key, ret) = match direction {
        MoveDirection::InventoryToStorage => (MoveKey::InventoryToStorage, ReturnKind::Bool),
        MoveDirection::StorageToInventory => (MoveKey::StorageToInventory, ReturnKind::Bool),
        MoveDirection::StorageToStorage => (MoveKey::StorageToStorage, ReturnKind::Void),
    };
    let request = &claimed.request;
    let Some((entry, save_busy)) = state
        .armed
        .as_ref()
        .filter(|a| a.adapter_digest == request.adapter_digest)
        .and_then(|a| a.get_move(key).map(|e| (e.clone(), a.save_busy.clone())))
    else {
        return Outcome::Refused(RefusedReason::NotArmed);
    };
    if !threads.ok {
        return Outcome::Refused(RefusedReason::ThreadMismatch);
    }
    // 搬运方法内部虽也检查忙标志，但读不到时不能确认不忙，组件先在主线程拒绝。
    if rt.save_system_busy(&save_busy) != Some(false) {
        return Outcome::Refused(RefusedReason::SaveBusy);
    }
    if rt.game_state_allows() == Some(false) {
        return Outcome::Refused(RefusedReason::SaveBusy);
    }
    let receiver = match &entry.receiver {
        None => None,
        Some(r) => match rt.static_field_object(r.class, &r.field) {
            Some(read) if read.self_typed => match read.object {
                Some(obj) if obj.alive => Some(obj.handle),
                _ => return Outcome::Refused(RefusedReason::ReceiverMissing),
            },
            _ => return Outcome::Refused(RefusedReason::ReceiverMissing),
        },
    };
    let before = if request.expected_signature == 0 {
        rt.inventory_digest().unwrap_or(0)
    } else {
        match rt.inventory_digest() {
            Some(sig) if sig == request.expected_signature => sig,
            _ => return Outcome::Refused(RefusedReason::SignatureMismatch),
        }
    };
    response.before_signature = before;
    let args = match (i32::try_from(from), i32::try_from(to), i32::try_from(count)) {
        (Ok(f), Ok(t), Ok(c)) => vec![Arg::Int32(f), Arg::Int32(t), Arg::Int32(c)],
        _ => return Outcome::Refused(RefusedReason::UnknownCommand),
    };
    let result = rt.invoke(&entry.method, receiver, &args, ret);
    let after = rt.inventory_digest();
    response.after_signature = after.unwrap_or(0);
    match result {
        InvokeResult::ManagedException(text) => {
            response.exception = Some(text);
            Outcome::Failed(FailureReason::ManagedException)
        }
        InvokeResult::Ok(value) => match (ret, value) {
            // 背包 ↔ 仓库搬运：返回假表示游戏拒绝（未搬运），不能当作成功。
            (ReturnKind::Bool, Value::Bool(true)) => Outcome::Ok,
            (ReturnKind::Bool, Value::Bool(false)) => Outcome::NoOp,
            // 仓库内搬运无返回值，调用正常返回即视为已执行；是否生效由宿主读回仓库核对。
            (ReturnKind::Void, Value::Void) => Outcome::Ok,
            _ => Outcome::Unknown,
        },
    }
}

fn count_outcome(n: i32) -> Outcome {
    match n {
        0 => Outcome::NoOp,
        n if n > 0 => Outcome::Ok,
        _ => Outcome::Unknown,
    }
}

/// M13 托管原生命令统一入口：未启用托管槽返回 `NotArmed`。
fn managed_native(
    command: &Command,
    claimed: &Claimed,
    rt: &mut dyn Il2cppRuntime,
    state: &ExecutorState,
    threads: ThreadCheck,
    response: &mut Response,
) -> Outcome {
    let request = &claimed.request;
    let Some(set) = state.managed.as_ref() else {
        return Outcome::Refused(RefusedReason::NotArmed);
    };
    run_native(
        command,
        request.adapter_digest,
        request.expected_signature,
        rt,
        set,
        threads.ok,
        response,
    )
}
