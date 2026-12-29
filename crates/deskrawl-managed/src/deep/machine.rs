//! M13 深度托管状态机（组合式纯逻辑循环，挂在 `Machine::tick` 在 `deep.enabled` 时分流调用）。
//!
//! 硬约束：
//! - `deep.enabled == false` 时完全不进入本模块（旧状态机 100% 不变）。
//! - 每个 `tick` 至多调用一次 `perform_native` 或一次 `set_lock`/`perform`；`pending_native`
//!   存在期间只读回读核验，绝不重发原生动作。
//! - 换装 `partial_equip`、`Unknown` 或半程失败一律立即 `Paused`，不重试。

use std::sync::atomic::{AtomicU64, Ordering};

use deskrawl_core::EnumKind;

use crate::backend::{
    BulkOutcome, LockOutcome, LockRequest, ManagedBackend, ManagedError, Now, Observation,
};
use crate::machine::{Command, CommandError, Machine, Report, Status, StopOutcome};
use crate::plan::{PLAYING_STATE, TOWN_AREA, inventory, inventory_signature};
use crate::round::RoundOutcome;

use super::bucket::{BucketStep, step_disposition};
use super::equip::{plan_equip_upgrades, relocate_candidate_index};
use super::observe::{observe_gain, observe_snapshot};
use super::settings::FullBag;
use super::settings::{DeathPolicy, FarmPriority, FarmStrategy, ObserveMissAction, OverflowPolicy};
use super::target::{DIFFICULTY_RETRY_COOLDOWN_MS, PRIORITY_RETRY_COOLDOWN_MS, choose_next_target};
use super::types::{
    DeepRuntime, NativeAction, NativeRequest, NativeResult, PendingNative, PendingTarget,
    TargetDecision, TownAfterIntent,
};

static REQ_SEQ: AtomicU64 = AtomicU64::new(1);

const HOLD_GRACE_MS: u64 = 30_000;
const STABILIZE_INTERVAL_MS: u64 = 500;
const RETURN_TOWN_RETRY_INTERVAL_MS: u64 = 2_000;
const RETURN_TOWN_INTERRUPTED_MS: u64 = 6_000;
const RETURN_TOWN_MAX_RETRIES: u32 = 3;
const FIELD_PICKUP_BATCH: u32 = 32;
const TOWN_PICKUP_MAX_BATCHES: u32 = 8;
const ENTRY_FAIL_BACKOFF_MS: u64 = 30_000;
const ENTRY_FAIL_MAX_RETRIES: u32 = 3;
const MYTHIC_RETRY_DELAY_MS: u64 = 3_000;
const MYTHIC_MAX_RETRIES: u32 = 3;
const RECONNECT_BACKOFF_CAP_MS: u64 = 60_000;
const RECONNECT_LOAD_TIMEOUT_MS: u64 = 60_000;

/// 是否属于 M13 深度托管专属状态（用于 `restore_state` 与路由判断）。
pub(crate) fn is_deep_status(s: Status) -> bool {
    matches!(
        s,
        Status::Stabilizing
            | Status::EnteringMap
            | Status::InCombat
            | Status::AdvancingMythic
            | Status::RecoveringDeath
            | Status::ReturningTown
            | Status::TownNativePrep
            | Status::UnlockingBatch
            | Status::Reconnecting
    )
}

fn set_status(m: &mut Machine, s: Status, now: &Now, report: &mut Report) {
    m.set(s, now, report);
}

fn pause(m: &mut Machine, reason: impl Into<String>, now: &Now, report: &mut Report) {
    m.state.deep.pending_native = None;
    m.state.deep.mythic_advance_sent = false;
    m.state.deep.recover_sent = false;
    m.pause(reason.into(), now, report);
}

fn character_mode_name(obs: &Observation) -> Option<&'static str> {
    match obs.save.as_ref().ok() {
        Some(s) if s.online => Some("Online"),
        Some(_) => Some("Local"),
        None => None,
    }
}

fn reconnect_backoff_ms(attempts: u32, base_seconds: u32) -> u64 {
    let n = attempts.max(1).saturating_sub(1).min(16);
    let base_ms = u64::from(base_seconds).saturating_mul(1000);
    base_ms
        .saturating_mul(2u64.saturating_pow(n))
        .min(RECONNECT_BACKOFF_CAP_MS)
}

fn native_deadline_ms(action: &NativeAction, now_ms: u64) -> u64 {
    let window = match action {
        NativeAction::EnterMap { .. } => 45_000,
        NativeAction::ReturnTown { .. } => 40_000,
        NativeAction::SetDifficulty { .. } | NativeAction::SetAutoRunMode { .. } => 5_000,
        NativeAction::PickupGround { .. }
        | NativeAction::CarriageCollect { .. }
        | NativeAction::OpenNextChest { .. } => 8_000,
        NativeAction::EquipItem { .. } => 8_000,
        NativeAction::MythicAdvance { .. } => 20_000,
        NativeAction::RecoverDeath { .. } => 45_000,
        NativeAction::ReconnectSlot { .. } => RECONNECT_LOAD_TIMEOUT_MS,
    };
    now_ms.saturating_add(window)
}

// ---- 命令与状态恢复 ----

pub(crate) fn command_deep(
    m: &mut Machine,
    command: Command,
    now: &Now,
) -> Result<Report, CommandError> {
    let mut report = Report::default();
    let status = m.state.status;
    match command {
        Command::Run => match status {
            Status::Idle => {
                m.settings.validate().map_err(CommandError::Invalid)?;
                let rounds = m.state.rounds;
                let last_plan = m.state.last_plan.take();
                m.state = crate::machine::MachineState {
                    rounds,
                    last_plan,
                    run_started_at: Some(now.text.clone()),
                    run_started_ms: Some(now.ms),
                    game_build: None,
                    status: Status::Checking,
                    ..crate::machine::MachineState::default()
                };
                m.state.deep.settle_intent_after_town = Some(TownAfterIntent::EnterTarget);
                set_status(m, Status::Checking, now, &mut report);
                report.note("run", "开始深度托管".to_owned());
            }
            Status::Paused => {
                m.settings.validate().map_err(CommandError::Invalid)?;
                if let Some(next) = m.state.pending_settings.take() {
                    m.settings = next;
                }
                m.state.pending_replan = false;
                m.state.reason = None;
                m.state.deep.pending_native = None;
                m.state.deep.bucket = None;
                m.state.deep.legacy_awaiting = false;
                m.state.deep.recover_sent = false;
                m.state.deep.mythic_advance_sent = false;
                m.state.deep.stable_count = 0;
                m.state.deep.last_stability_key = None;
                m.state.deep.return_town_issued = false;
                m.state.deep.enter_map_issued = false;
                m.state.deep.auto_run_suppressed = false;
                m.state.deep.town_pile_batches = 0;
                m.state.deep.town_cargo_batches = 0;
                m.state.deep.dispo_initialized = false;
                m.state.deep.equip_initialized = false;
                // 继续运行重新走 Checking 做安全检查与现状评估。
                m.state.status = Status::Checking;
                set_status(m, Status::Checking, now, &mut report);
                report.note("run", "继续深度托管".to_owned());
            }
            Status::Stopped => {
                return Err(CommandError::Conflict("托管已停止，请先重置".to_owned()));
            }
            _ => return Err(CommandError::Conflict("托管已在运行".to_owned())),
        },
        Command::Pause => {
            if !status.is_active() || status == Status::RollingBack {
                return Err(CommandError::Conflict(format!(
                    "当前状态（{}）不能暂停",
                    status.label()
                )));
            }
            m.state.deep.pending_native = None;
            m.state.deep.bucket = None;
            m.state.deep.legacy_awaiting = false;
            m.pause("用户暂停".to_owned(), now, &mut report);
        }
        Command::Stop { rollback } => {
            if !(status.is_active() || status == Status::Paused) || status == Status::RollingBack {
                return Err(CommandError::Conflict(format!(
                    "当前状态（{}）不能停止",
                    status.label()
                )));
            }
            m.state.deep.pending_native = None;
            m.state.deep.legacy_awaiting = false;
            if rollback
                && m.state.round.as_ref().is_some_and(|r| !r.locked.is_empty())
                && m.state.deep.bucket.as_ref().is_none_or(|b| {
                    matches!(
                        b.phase,
                        super::types::BucketPhase::Locking
                            | super::types::BucketPhase::CheckingExposed
                    )
                })
            {
                // 尚未提交点前的临时锁：进入回滚清理（每个 tick 解 1 件）。
                m.set(Status::RollingBack, now, &mut report);
                report.note("rollback", "开始回滚本轮临时锁定".to_owned());
            } else {
                m.state.deep.bucket = None;
                m.stop(
                    StopOutcome::UserStopped,
                    RoundOutcome::Stopped,
                    "用户停止".to_owned(),
                    now,
                    &mut report,
                );
            }
        }
        Command::Reset => {
            if !matches!(status, Status::Stopped | Status::Paused) {
                return Err(CommandError::Conflict(format!(
                    "当前状态（{}）不能重置",
                    status.label()
                )));
            }
            m.state = crate::machine::MachineState::default();
            m.set(Status::Idle, now, &mut report);
            report.note("reset", "重置托管状态".to_owned());
        }
        Command::ReturnTownAndStop => {
            m.state.deep.stop_after_town_intent = true;
            m.state.deep.settle_intent_after_town = Some(TownAfterIntent::StopAfterSort);
            if matches!(status, Status::Stopped | Status::RollingBack) {
                return Err(CommandError::Conflict(
                    "当前状态不能请求回城后停止".to_owned(),
                ));
            }
            if status == Status::Idle || status == Status::Paused {
                m.state.run_started_ms = Some(now.ms);
                m.state.run_started_at = Some(now.text.clone());
            }
            m.state.deep.pending_native = None;
            m.state.deep.return_town_issued = false;
            m.state.deep.return_town_started_ms = None;
            m.set(Status::ReturningTown, now, &mut report);
            report.note("return_stop", "已请求回城整理后停止".to_owned());
        }
    }
    Ok(report)
}

// ---- 统一安全门投递（所有 perform_native 都经过此函数） ----

/// 返回 `None` 表示本地安全门已拒绝并直接暂停托管（或 `partial_equip` 已立即暂停），调用方应立即返回 report。
fn dispatch_once(
    m: &mut Machine,
    backend: &mut dyn ManagedBackend,
    obs: &Observation,
    action: NativeAction,
    expected_signature: Option<u64>,
    now: &Now,
    report: &mut Report,
) -> Option<NativeResult> {
    // 第 0.3 节五级总安全门（组件与后端仍各自再查一次，此处为状态机层拦截）。
    let mut gate_fail = None;
    if !m.settings.deep.enabled {
        gate_fail = Some("深度托管总开关未开启，拒绝原生动作".to_owned());
    } else if !m.settings.auto_execute {
        gate_fail = Some("深度托管需要开启 auto_execute（自动执行），拒绝原生动作".to_owned());
    } else if !backend.drag_confirmed() {
        gate_fail = Some("尚未在界面确认“没有在拖拽物品”，拒绝原生动作".to_owned());
    }
    if gate_fail.is_none()
        && let Some(msg) = online_gate_blocked(obs, backend)
    {
        gate_fail = Some(msg);
    }
    // 在线写入门禁在拿到 obs 后由 action 投递前再核对一次（此处仅在已知安全状态时检查）。
    if let Some(reason) = gate_fail {
        pause(m, reason, now, report);
        return None;
    }

    let seq = REQ_SEQ.fetch_add(1, Ordering::Relaxed);
    let kind_label = action.label().to_owned();
    let req = NativeRequest {
        action,
        request_id: format!("deep-{seq}-{}", now.ms),
        expected_signature,
        kind_label: kind_label.clone(),
    };
    let res = match backend.perform_native(&req) {
        Ok(r) => r,
        Err(e) => NativeResult {
            outcome: BulkOutcome::Failed,
            detail: Some(format!("原生投递返回错误：{e}")),
            ..NativeResult::default()
        },
    };
    if res.refusal_kind.as_deref() == Some("safety_gate") {
        let detail = res
            .detail
            .clone()
            .unwrap_or_else(|| "宿主安全门拒绝原生写入".to_owned());
        pause(m, detail, now, report);
        return None;
    }
    if res.partial_equip {
        let receipt = if res.receipt.is_empty() {
            "无".to_owned()
        } else {
            res.receipt.clone()
        };
        pause(
            m,
            format!(
                "换装部分完成或结果未知（PartialEquip），请检查角色装备与背包（回执编号 {receipt}）"
            ),
            now,
            report,
        );
        report.note("native_check_game", format!("换装半途失败，回执 {receipt}"));
        return None;
    }
    Some(res)
}

fn online_gate_blocked(obs: &Observation, backend: &dyn ManagedBackend) -> Option<String> {
    let online = obs.save.as_ref().ok().is_some_and(|s| s.online);
    if online && !backend.writes_allow_online() {
        Some("当前为在线角色且未开启 writes.allow_online，已拒绝在线原生写入".to_owned())
    } else {
        None
    }
}

/// 确保游戏原生自动推进已压为 Off（组件内部写后回读核对）。
/// 返回 `true` 表示安全门或执行失败已直接暂停托管，调用方应立即返回本 tick。
fn ensure_auto_run_suppressed(
    m: &mut Machine,
    backend: &mut dyn ManagedBackend,
    obs: &Observation,
    now: &Now,
    report: &mut Report,
) -> bool {
    let res = dispatch_once(
        m,
        backend,
        obs,
        NativeAction::SetAutoRunMode { mode: 0 },
        None,
        now,
        report,
    );
    match res {
        None => true,
        Some(r) if matches!(r.outcome, BulkOutcome::Ok | BulkOutcome::NoOp) => {
            m.state.deep.auto_run_suppressed = true;
            report.note(
                "auto_run_off",
                "已关闭游戏原生自动推进（AutoRunMode=Off），避免连续跳图干扰托管与回城".to_owned(),
            );
            false
        }
        Some(r) => {
            let detail = r
                .detail
                .or(r.exception)
                .unwrap_or_else(|| format!("结果 {:?}", r.outcome));
            pause(
                m,
                format!(
                    "关闭游戏原生自动推进（AutoRunMode）失败：{detail}，已暂停托管以避免连续跳图"
                ),
                now,
                report,
            );
            true
        }
    }
}

// ---- pending_native 回读核验与超时 ----

fn target_confirmed(
    target: &PendingTarget,
    obs: &Observation,
    backend: &mut dyn ManagedBackend,
) -> bool {
    match target {
        PendingTarget::EnterMap {
            map_id,
            mythic_tier,
        } => {
            obs.status.game_state.as_deref() == Some(PLAYING_STATE)
                && obs.status.area.as_deref() == Some("Combat")
                && obs.status.active_map_key.as_deref() == Some(map_id.as_str())
                && (*mythic_tier == 0 || obs.status.mythic_target_tier == Some(*mythic_tier as i32))
        }
        PendingTarget::ReturnTown { .. } => {
            obs.status.area.as_deref() == Some(TOWN_AREA)
                && obs.status.portal_casting == Some(false)
        }
        PendingTarget::Difficulty { expected } => obs
            .status
            .selected_difficulty
            .as_ref()
            .and_then(|name| obs.world_difficulties.iter().find(|(n, _)| n == name))
            .is_some_and(|(_, v)| *v == i64::from(*expected)),
        PendingTarget::Mythic { .. } => {
            obs.status.map_completion_shown == Some(false)
                && obs.status.completion_shown != Some(true)
        }
        PendingTarget::DeathRecover { .. } => {
            obs.status.player.as_deref().is_some_and(|s| s != "Dead")
        }
        PendingTarget::Reconnect { mode, .. } => {
            obs.status.game_state.as_deref() == Some(PLAYING_STATE)
                && obs
                    .save
                    .as_ref()
                    .ok()
                    .is_some_and(|s| s.character_mode == i64::from(*mode))
        }
        PendingTarget::Pickup {
            before_drops,
            prev_inv_sig,
        } => {
            let drops_down = before_drops
                .zip(obs.status.ground_drops)
                .is_some_and(|(before, now)| now < before);
            let sig_changed = prev_inv_sig.as_ref().is_some_and(|prev| {
                inventory(obs)
                    .ok()
                    .is_some_and(|inv| &inventory_signature(inv) != prev)
            });
            drops_down || sig_changed
        }
        PendingTarget::Carriage {
            before_items,
            prev_inv_sig,
        } => {
            let items_down = before_items
                .zip(obs.status.carriage_items)
                .is_some_and(|(before, now)| now < before);
            let sig_changed = prev_inv_sig.as_ref().is_some_and(|prev| {
                inventory(obs)
                    .ok()
                    .is_some_and(|inv| &inventory_signature(inv) != prev)
            });
            items_down || sig_changed
        }
        PendingTarget::Chest { before_uid, .. } => before_uid.as_ref().is_none_or(|prev| {
            inventory(obs)
                .ok()
                .is_none_or(|inv| &inventory_signature(inv) != prev)
        }),
        PendingTarget::Equip {
            equip_slot_id,
            expected_uid_digest,
            expected_uid,
            ..
        } => backend
            .equipment_summary()
            .ok()
            .flatten()
            .or_else(|| obs.equipment.clone())
            .and_then(|es| {
                es.slots
                    .into_iter()
                    .find(|s| s.slot_value == (*equip_slot_id as i32))
                    .map(|s| (s.uid, s.slot_value))
            })
            .is_some_and(|(uid, _)| {
                if let Some(want) = expected_uid {
                    uid.as_deref() == Some(want.as_str())
                } else {
                    uid.as_deref()
                        .is_some_and(|u| deskrawl_game::uid_digest(u) == *expected_uid_digest)
                }
            }),
    }
}

/// 返回 `true` 表示本 tick 已被 `pending_native` 占用（调用方立即结束本 tick，不再做任何写动作）。
fn step_pending(
    m: &mut Machine,
    backend: &mut dyn ManagedBackend,
    obs: &Observation,
    now: &Now,
    report: &mut Report,
) -> bool {
    let Some(p) = m.state.deep.pending_native.clone() else {
        return false;
    };
    let confirmed = target_confirmed(&p.target, obs, backend);
    if confirmed {
        m.state.deep.pending_native = None;
        if matches!(p.target, PendingTarget::Equip { .. }) {
            m.state.deep.equip_confirmed = true;
        }
        return false; // 已确认清除，让当前状态继续流转（本 tick 状态只流转不再发新写）。
    }

    if now.ms < p.deadline_ms {
        if matches!(p.target, PendingTarget::ReturnTown { .. })
            && now.ms.saturating_sub(p.sent_ms) >= RETURN_TOWN_INTERRUPTED_MS
            && try_retry_return_town(m, obs, now, report, "回城传送疑似中断")
        {
            return true;
        }
        return true; // 未超时：只读等待，绝不重发。
    }

    // 超时处理。
    m.state.deep.pending_native = None;
    match p.target {
        PendingTarget::Equip { .. } => {
            // 最后核对一次已做；仍不符则暂停人工检查。
            pause(
                m,
                "换装结果回读超时且目标装备槽与预期不符，请检查角色装备与背包后手动处理".to_owned(),
                now,
                report,
            );
            true
        }
        PendingTarget::EnterMap {
            map_id,
            mythic_tier,
        } => {
            // 入图超时：进入只读稳定观察裁决，绝不直接重投同一入图动作。
            enter_stabilizing(
                m,
                "Combat",
                Some(map_id),
                (mythic_tier > 0).then_some(mythic_tier as i32),
                now,
                report,
            );
            true
        }
        PendingTarget::ReturnTown { .. } => {
            if !try_retry_return_town(m, obs, now, report, "回城回读超时") {
                enter_stabilizing(m, TOWN_AREA, None, None, now, report);
            }
            true
        }
        PendingTarget::Difficulty { .. } => {
            pause(
                m,
                "切换难度后未读到预期难度值，已暂停".to_owned(),
                now,
                report,
            );
            true
        }
        PendingTarget::Mythic { .. } => {
            pause(
                m,
                "神话结算推进回读超时，未确认新一局开始，已暂停".to_owned(),
                now,
                report,
            );
            true
        }
        PendingTarget::DeathRecover { retreat } => {
            m.state.deep.recover_sent = false;
            m.state.deep.recover_retries = m.state.deep.recover_retries.saturating_add(1);
            if m.state.deep.recover_retries >= 3 {
                pause(m, "死亡恢复多次超时未生效，已暂停".to_owned(), now, report);
            } else {
                m.state.deep.last_attempt_ms = now.ms;
                m.state.deep.recover_retreat = retreat;
            }
            true
        }
        PendingTarget::Reconnect { .. } => {
            register_reconnect_fail(m, now);
            true
        }
        PendingTarget::Pickup { .. } => {
            // 拾取超时无进展：标记零进展（城镇步骤据此防死循环推进到下一步）。
            m.state.deep.overflow_detected = true;
            false
        }
        PendingTarget::Carriage { .. } => {
            m.state.deep.town_cargo_batches = TOWN_PICKUP_MAX_BATCHES;
            false
        }
        PendingTarget::Chest { .. } => {
            m.state.deep.chest_failures = m.state.deep.chest_failures.saturating_add(1);
            m.state.deep.next_chest_ms = now.ms.saturating_add(1_000);
            false
        }
    }
}

fn register_reconnect_fail(m: &mut Machine, now: &Now) {
    m.state.deep.reconnect_attempts = m.state.deep.reconnect_attempts.saturating_add(1);
    let delay = reconnect_backoff_ms(
        m.state.deep.reconnect_attempts,
        m.settings.deep.reconnect_base_delay_seconds,
    );
    m.state.deep.next_reconnect_ms = now.ms.saturating_add(delay);
    m.state.deep.reconnect_first_ms = Some(now.ms);
}

// ---- 通用辅助状态转移 ----

fn enter_stabilizing(
    m: &mut Machine,
    area: &str,
    map_id: Option<String>,
    mythic_tier: Option<i32>,
    now: &Now,
    report: &mut Report,
) {
    m.state.deep.stabilize_target_area = area.to_owned();
    m.state.deep.stabilize_map_id = map_id;
    m.state.deep.stabilize_mythic_tier = mythic_tier;
    m.state.deep.stable_count = 0;
    m.state.deep.last_stability_key = None;
    m.state.deep.last_stable_sample_ms = 0;
    m.state.deep.stabilizing_since_ms = Some(now.ms);
    m.state.deep.cancel_tried = false;
    set_status(m, Status::Stabilizing, now, report);
}

fn can_retry_return_town(m: &Machine, obs: &Observation) -> bool {
    m.state.deep.return_town_retries < RETURN_TOWN_MAX_RETRIES
        && obs.status.game_state.as_deref() == Some(PLAYING_STATE)
        && obs.status.area.as_deref() == Some("Combat")
        && obs.status.portal_casting == Some(false)
        && obs.status.scene_switch_busy == Some(false)
        && obs.status.cloud_pending == Some(false)
}

fn try_retry_return_town(
    m: &mut Machine,
    obs: &Observation,
    now: &Now,
    report: &mut Report,
    reason: &str,
) -> bool {
    if !can_retry_return_town(m, obs) {
        return false;
    }
    m.state.deep.return_town_retries = m.state.deep.return_town_retries.saturating_add(1);
    m.state.deep.pending_native = None;
    m.state.deep.return_town_issued = false;
    m.state.deep.stabilizing_since_ms = None;
    m.state.deep.last_attempt_ms = now.ms;
    report.note(
        "retry_return_town",
        format!(
            "{reason}（仍在战斗区且未在读条），自动重试回城（第 {}/{} 次）",
            m.state.deep.return_town_retries, RETURN_TOWN_MAX_RETRIES
        ),
    );
    set_status(m, Status::ReturningTown, now, report);
    true
}

fn start_returning_town(m: &mut Machine, intent: TownAfterIntent, now: &Now, report: &mut Report) {
    m.state.deep.pending_native = None;
    m.state.deep.return_town_issued = false;
    m.state.deep.return_town_retries = 0;
    m.state.deep.return_town_started_ms = None;
    m.state.deep.stabilizing_since_ms = None;
    m.state.deep.settle_intent_after_town = Some(intent);
    set_status(m, Status::ReturningTown, now, report);
}

fn reset_town_prep_counters(d: &mut DeepRuntime) {
    d.town_prep_step = 0;
    d.chests_done = 0;
    d.chest_failures = 0;
    d.next_chest_ms = 0;
    d.equip_queue.clear();
    d.equip_index = 0;
    d.equip_initialized = false;
    d.dispo_buckets.clear();
    d.dispo_index = 0;
    d.dispo_initialized = false;
    d.bucket = None;
    d.legacy_awaiting = false;
    d.town_pile_batches = 0;
    d.town_cargo_batches = 0;
    d.ground_stall_key = None;
    d.cargo_stall_key = None;
    d.overflow_detected = false;
}

// ---- 主循环入口 ----

pub(crate) fn tick_deep(m: &mut Machine, backend: &mut dyn ManagedBackend) -> Report {
    let mut report = Report::default();
    let status = m.state.status;
    if !status.is_active() {
        return report;
    }
    let now = backend.now();

    // 停止回滚临时锁（用户请求 rollback 且未过提交点）。
    if status == Status::RollingBack {
        step_rollback_transient(m, backend, &now, &mut report);
        return report;
    }

    // 时间预算到达：转入“回城整理后停止”（不在战斗图立即 Stopped）。
    if m.over_budget(&now)
        && !matches!(
            m.state.deep.settle_intent_after_town,
            Some(TownAfterIntent::StopAfterSort)
        )
        && !m.state.deep.stop_after_town_intent
        && status != Status::ReturningTown
        && status != Status::TownNativePrep
        && status != Status::UnlockingBatch
        && status != Status::Reconnecting
    {
        m.state.deep.stop_after_town_intent = true;
        start_returning_town(m, TownAfterIntent::StopAfterSort, &now, &mut report);
        report.note("budget", "已达运行时间上限，回城整理后停止".to_owned());
        return report;
    }

    let obs = match backend.observe() {
        Ok(o) => o,
        Err(ManagedError::Busy) => {
            m.state.waiting = Some("等待其他操作结束".to_owned());
            return report;
        }
        Err(e) => {
            if m.state.waiting_since_ms.is_none() {
                m.state.waiting_since_ms = Some(now.ms);
            }
            let since = m.state.waiting_since_ms.unwrap_or(now.ms);
            if now.ms.saturating_sub(since) >= HOLD_GRACE_MS {
                pause(
                    m,
                    format!("读取游戏状态连续失败超时：{e}"),
                    &now,
                    &mut report,
                );
            } else {
                m.state.waiting = Some(format!("读取游戏失败，等待恢复：{e}"));
            }
            return report;
        }
    };
    m.state.waiting = None;
    m.state.waiting_since_ms = None;

    if status == Status::AwaitingUser && m.state.deep.legacy_awaiting {
        step_legacy_awaiting(m, backend, &obs, &now, &mut report);
        return report;
    }

    // 记录最近角色模式（防误登核验），只在 Playing 时更新，避免主菜单缓存值覆盖断线前角色模式。
    if obs.status.game_state.as_deref() == Some(PLAYING_STATE)
        && let Some(cm) = character_mode_name(&obs)
    {
        m.state.deep.last_character_mode = Some(cm.to_owned());
    }

    // 全局 1：主菜单 / 断线检查。
    if obs.status.game_state.as_deref() == Some("MainMenu") && status != Status::Reconnecting {
        handle_main_menu(m, backend, &obs, &now, &mut report);
        return report;
    }

    // 全局 2：死亡优先分支。
    let player_dead = obs.status.player.as_deref() == Some("Dead");
    if obs.status.game_state.as_deref() == Some(PLAYING_STATE)
        && player_dead
        && !matches!(
            status,
            Status::RecoveringDeath | Status::ReturningTown | Status::Stabilizing
        )
    {
        m.state.deep.pending_native = None;
        m.state.deep.deaths_in_map = m.state.deep.deaths_in_map.saturating_add(1);
        let retreat = match m.settings.deep.death_policy {
            DeathPolicy::RetreatTown => true,
            DeathPolicy::ReviveInPlace => {
                m.state.deep.deaths_in_map >= m.settings.deep.max_deaths_per_map
            }
            DeathPolicy::ReviveThenTown => {
                m.state.deep.deaths_in_map >= m.settings.deep.max_deaths_per_map
            }
        };
        // 首次死亡计数为 1：max_deaths_per_map = 3 时第 1/2 次原地复活、第 3 次回城恢复。
        m.state.deep.recover_retreat = retreat;
        m.state.deep.recover_sent = false;
        m.state.deep.recover_retries = 0;
        m.set(Status::RecoveringDeath, &now, &mut report);
        return report;
    }

    // 全局 3：pending_native 回读/超时处理（`Stabilizing` 自行统一核验读条与目标条件）。
    if m.state.deep.pending_native.is_some() && status != Status::Stabilizing {
        if step_pending(m, backend, &obs, &now, &mut report) {
            return report;
        }
        // 若状态已在 `pending_native` 确认后被其他流程改过，仍继续当前状态分派；若变为非活动态则直接返回。
        if !m.state.status.is_active() {
            return report;
        }
    }

    // 当前状态分派。
    match m.state.status {
        Status::Checking => step_checking(m, backend, &obs, &now, &mut report),
        Status::ReturningTown => step_returning_town(m, backend, &obs, &now, &mut report),
        Status::Stabilizing => step_stabilizing(m, backend, &obs, &now, &mut report),
        Status::EnteringMap => step_entering_map(m, backend, &obs, &now, &mut report),
        Status::InCombat => step_in_combat(m, backend, &obs, &now, &mut report),
        Status::AdvancingMythic => step_advancing_mythic(m, backend, &obs, &now, &mut report),
        Status::RecoveringDeath => step_recovering_death(m, backend, &obs, &now, &mut report),
        Status::TownNativePrep | Status::UnlockingBatch => {
            step_town_prep(m, backend, &obs, &now, &mut report)
        }
        Status::Reconnecting => step_reconnecting(m, backend, &obs, &now, &mut report),
        _ => {
            // 深度开启时若遇到旧批量状态（例如刚开启 deep 开关），安全切到 Checking 重新评估。
            m.set(Status::Checking, &now, &mut report);
        }
    }
    report
}

fn handle_main_menu(
    m: &mut Machine,
    backend: &dyn ManagedBackend,
    obs: &Observation,
    now: &Now,
    report: &mut Report,
) {
    let d = &m.settings.deep;
    if !d.auto_reconnect {
        pause(
            m,
            "游戏回到主菜单（掉线或角色未进入），未开启自动重连".to_owned(),
            now,
            report,
        );
        return;
    }
    if d.reconnect_mode
        .as_deref()
        .is_none_or(|s| !matches!(s, "Local" | "Online"))
        || d.reconnect_slot_index.is_none_or(|v| v >= 16)
    {
        pause(
            m,
            "自动重连配置缺少合法的 reconnect_mode 或 reconnect_slot_index".to_owned(),
            now,
            report,
        );
        return;
    }
    if let (Some(prev), Some(want)) = (
        m.state.deep.last_character_mode.as_deref(),
        d.reconnect_mode.as_deref(),
    ) && prev != want
    {
        pause(
            m,
            format!(
                "当前角色模式（{prev}）与配置的断线重连模式（{want}）不一致，已停止自动重连以防误登其他模式角色"
            ),
            now,
            report,
        );
        return;
    }
    if d.reconnect_mode.as_deref() == Some("Online") && !backend.writes_allow_online() {
        pause(
            m,
            "在线模式自动重连需要开启 writes.allow_online（允许对在线角色写入）".to_owned(),
            now,
            report,
        );
        return;
    }
    let _ = obs;
    m.state.deep.pending_native = None;
    m.state.deep.reconnect_first_ms = Some(now.ms);
    // 首次进入重连：给连接门禁留观察窗口；允许 0 延迟立即尝试（next_reconnect_ms 设为 now 由连接门禁通过后立即投递）。
    m.state.deep.next_reconnect_ms = now.ms;
    m.set(Status::Reconnecting, now, report);
}

// ---- 各深度状态处理函数 ----

fn step_rollback_transient(
    m: &mut Machine,
    backend: &mut dyn ManagedBackend,
    now: &Now,
    report: &mut Report,
) {
    let obs = backend.observe().ok();
    loop {
        let last = m
            .state
            .round
            .as_ref()
            .and_then(|r| r.locked.last())
            .cloned();
        let Some(rec) = last else { break };
        let need_unlock = match &obs {
            Some(o) => inventory(o)
                .ok()
                .and_then(|c| {
                    c.slots
                        .iter()
                        .find(|s| s.index == rec.item.index && rec.item.same_as(s))
                        .map(|s| s.is_locked())
                })
                .unwrap_or(false),
            None => true,
        };
        if !need_unlock {
            if let Some(r) = &mut m.state.round {
                r.locked.pop();
            }
            continue;
        }
        let req = LockRequest {
            round_id: m
                .state
                .round
                .as_ref()
                .map(|r| r.id.clone())
                .unwrap_or_default(),
            index: rec.item.index,
            uid_digest: rec.item.uid_digest.clone(),
            value: false,
        };
        let ok = backend
            .set_lock(&req)
            .ok()
            .is_some_and(|lr| matches!(lr.outcome, LockOutcome::Written | LockOutcome::NoOp));
        if ok && let Some(r) = &mut m.state.round {
            r.locked.pop();
        }
        // 每 tick 最多写一次锁定。
        return;
    }
    m.state.round = None;
    m.stop(
        StopOutcome::RolledBack,
        RoundOutcome::RolledBack,
        "已回滚临时锁定后停止".to_owned(),
        now,
        report,
    );
}

fn step_checking(
    m: &mut Machine,
    backend: &mut dyn ManagedBackend,
    obs: &Observation,
    now: &Now,
    report: &mut Report,
) {
    if let Err(errs) = m.settings.deep.validate() {
        pause(
            m,
            format!("深度托管设置无效：{}", errs.join("；")),
            now,
            report,
        );
        return;
    }
    if let Some(msg) = online_gate_blocked(obs, backend)
        && !obs.save.as_ref().ok().is_none_or(|s| !s.online)
    {
        // 在线且未允许在线写入：若自动重连在线也已另查，普通原生动作需暂停提示。
        // 注意：只读稳定与观察不写入；只有开启深度托管自动写入时（auto_execute 为 true）需要在线写权限。
        if m.settings.auto_execute {
            pause(m, msg, now, report);
            return;
        }
    }
    if obs.status.game_state.as_deref() != Some(PLAYING_STATE) {
        // MainMenu 已在全局分支处理；其他非 Playing 状态暂停。
        pause(
            m,
            "当前游戏状态不是 Playing，无法开始深度托管".to_owned(),
            now,
            report,
        );
        return;
    }
    if obs.status.area.as_deref() == Some(TOWN_AREA) {
        m.state.deep.settle_intent_after_town = Some(if m.state.deep.stop_after_town_intent {
            TownAfterIntent::StopAfterSort
        } else {
            TownAfterIntent::EnterTarget
        });
        reset_town_prep_counters(&mut m.state.deep);
        enter_stabilizing(m, TOWN_AREA, None, None, now, report);
    } else {
        // 在战斗图：先回城从干净状态开始规划。
        deep_current_map(m, obs);
        start_returning_town(m, TownAfterIntent::EnterTarget, now, report);
    }
}

fn deep_current_map(m: &mut Machine, obs: &Observation) {
    if let Some(k) = &obs.status.active_map_key {
        m.state.deep.current_map_id = Some(k.clone());
    }
}

fn step_returning_town(
    m: &mut Machine,
    backend: &mut dyn ManagedBackend,
    obs: &Observation,
    now: &Now,
    report: &mut Report,
) {
    if m.state.deep.pending_native.is_some() {
        return;
    }
    if m.state.deep.return_town_issued {
        enter_stabilizing(m, TOWN_AREA, None, None, now, report);
        return;
    }

    // 节流：两次尝试间隔至少 2000ms。
    if m.state.deep.last_attempt_ms != 0
        && now.ms.saturating_sub(m.state.deep.last_attempt_ms) < RETURN_TOWN_RETRY_INTERVAL_MS
    {
        return;
    }

    let Some(res) = dispatch_once(
        m,
        backend,
        obs,
        NativeAction::ReturnTown { cancel: false },
        None,
        now,
        report,
    ) else {
        return;
    };

    match res.outcome {
        BulkOutcome::Ok | BulkOutcome::NoOp => {
            m.state.deep.return_town_issued = true;
            m.state.deep.last_attempt_ms = now.ms;
            let after_death = m.state.deep.pending_after_death_retreat;
            m.state.deep.pending_native = Some(PendingNative {
                action_label: "主动回城".to_owned(),
                sent_ms: now.ms,
                deadline_ms: native_deadline_ms(
                    &NativeAction::ReturnTown { cancel: false },
                    now.ms,
                ),
                kind_tag: "return_town".to_owned(),
                param_summary: String::new(),
                target: PendingTarget::ReturnTown { after_death },
            });
            let prev_rt = m.state.deep.return_town_issued;
            enter_stabilizing(m, TOWN_AREA, None, None, now, report);
            m.state.deep.return_town_issued = prev_rt;
        }
        BulkOutcome::NotStarted | BulkOutcome::Refused
            if matches!(
                res.refusal_kind.as_deref(),
                Some("scene_busy" | "cooldown_or_not_ready") | None
            ) =>
        {
            if matches!(res.outcome, BulkOutcome::NotStarted)
                || matches!(
                    res.refusal_kind.as_deref(),
                    Some("scene_busy" | "cooldown_or_not_ready")
                )
            {
                m.state.deep.last_attempt_ms = now.ms;
                let started = m.state.deep.return_town_started_ms.get_or_insert(now.ms);
                let grace = u64::from(m.settings.deep.return_town_timeout_seconds) * 1000;
                if now.ms.saturating_sub(*started) >= grace {
                    pause(
                        m,
                        "回城发起多次被拒（场景忙或冷却），宽限超时已暂停",
                        now,
                        report,
                    );
                }
                return;
            }
            // 其他 Refused 落到下方统一暂停分支。
            pause(
                m,
                format!(
                    "回城请求被拒绝：{}",
                    res.detail.unwrap_or_else(|| "未给出原因".to_owned())
                ),
                now,
                report,
            );
        }
        BulkOutcome::Unknown => {
            // 结果未知：不直接重投，转稳定观察裁决。
            m.state.deep.return_town_issued = false;
            enter_stabilizing(m, TOWN_AREA, None, None, now, report);
        }
        _ => {
            pause(
                m,
                format!(
                    "回城请求失败：{}",
                    res.detail
                        .or(res.exception)
                        .unwrap_or_else(|| res.outcome.name().to_owned())
                ),
                now,
                report,
            );
        }
    }
}

fn stability_key(obs: &Observation) -> String {
    format!(
        "{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
        obs.status.game_state,
        obs.status.area,
        obs.status.active_map_key,
        obs.status.portal_casting,
        obs.status.scene_switch_busy,
        obs.status.cloud_pending,
        obs.status.selected_difficulty,
        obs.status.mythic_target_tier
    )
}

fn step_stabilizing(
    m: &mut Machine,
    backend: &mut dyn ManagedBackend,
    obs: &Observation,
    now: &Now,
    report: &mut Report,
) {
    let is_town_target = m.state.deep.stabilize_target_area == TOWN_AREA;
    let area_str = if is_town_target { TOWN_AREA } else { "Combat" };
    let conds_ok = obs.status.game_state.as_deref() == Some(PLAYING_STATE)
        && obs.status.area.as_deref() == Some(area_str)
        && obs.status.portal_casting == Some(false)
        && obs.status.scene_switch_busy == Some(false)
        && obs.status.cloud_pending == Some(false)
        && (is_town_target
            || m.state
                .deep
                .stabilize_map_id
                .as_ref()
                .is_none_or(|mid| obs.status.active_map_key.as_deref() == Some(mid.as_str())))
        && m.state
            .deep
            .stabilize_mythic_tier
            .is_none_or(|t| obs.status.mythic_target_tier == Some(t));

    if conds_ok {
        let key = stability_key(obs);
        if m.state.deep.last_stability_key.as_deref() == Some(key.as_str())
            && now.ms.saturating_sub(m.state.deep.last_stable_sample_ms) >= STABILIZE_INTERVAL_MS
        {
            m.state.deep.stable_count = m.state.deep.stable_count.saturating_add(1);
        } else {
            m.state.deep.stable_count = 1;
        }
        m.state.deep.last_stability_key = Some(key);
        m.state.deep.last_stable_sample_ms = now.ms;

        if m.state.deep.stable_count >= m.settings.deep.stabilize_samples {
            m.state.deep.pending_native = None;
            m.state.deep.return_town_issued = false;
            m.state.deep.return_town_retries = 0;
            m.state.deep.enter_map_issued = false;
            m.state.deep.stabilizing_since_ms = None;
            m.state.deep.cancel_tried = false;
            m.state.deep.last_attempt_ms = 0;
            if is_town_target {
                reset_town_prep_counters(&mut m.state.deep);
                if m.state.deep.pending_after_death_retreat {
                    m.state.deep.force_pickup_once = true;
                    m.state.deep.pending_after_death_retreat = false;
                }
                m.set(Status::TownNativePrep, now, report);
            } else {
                m.state.deep.map_started_ms = Some(now.ms);
                m.state.deep.map_progress_fingerprint = None;
                m.state.deep.map_progress_changed_ms = Some(now.ms);
                m.state.deep.field_pickup_count = 0;
                m.state.deep.field_pickup_last_drops = None;
                m.state.deep.mythic_retries = 0;
                m.state.deep.base_entry_failures = 0;
                m.state.deep.base_entry_next_ms = 0;
                m.state.deep.current_map_id = m
                    .state
                    .deep
                    .stabilize_map_id
                    .clone()
                    .or_else(|| obs.status.active_map_key.clone());
                if m.settings.deep.observe_stars {
                    m.state.deep.observe_baseline =
                        Some(observe_snapshot(obs, &m.settings.deep.observe_categories));
                    m.state.deep.observe_pickup_rounds = 0;
                } else {
                    m.state.deep.observe_baseline = None;
                }
                set_status(m, Status::InCombat, now, report);
            }
        }
        return;
    }

    // 当前采样不满足目标条件：重置连续计数，但绝不立即暂停（等超时窗口）。
    m.state.deep.stable_count = 0;
    m.state.deep.last_stability_key = None;

    if is_town_target
        && let Some(since) = m.state.deep.stabilizing_since_ms
        && now.ms.saturating_sub(since) >= RETURN_TOWN_INTERRUPTED_MS
        && try_retry_return_town(m, obs, now, report, "回城传送疑似中断")
    {
        return;
    }

    let base_timeout_ms =
        u64::from(m.settings.deep.return_town_timeout_seconds).saturating_mul(1000);
    let limit_ms = if is_town_target {
        base_timeout_ms
    } else {
        45_000u64.max(base_timeout_ms.saturating_mul(2))
    };
    if let Some(since) = m.state.deep.stabilizing_since_ms
        && now.ms.saturating_sub(since) >= limit_ms
    {
        if is_town_target && obs.status.portal_casting == Some(true) && !m.state.deep.cancel_tried {
            // 卡读条超时：投递一次取消读条恢复（只一次），重置观察窗口。
            let Some(_res) = dispatch_once(
                m,
                backend,
                obs,
                NativeAction::ReturnTown { cancel: true },
                None,
                now,
                report,
            ) else {
                return;
            };
            m.state.deep.cancel_tried = true;
            m.state.deep.stabilizing_since_ms = Some(now.ms);
            m.state.deep.pending_native = None;
            report.note(
                "cancel_portal",
                "传送读条超时，已尝试取消一次读条".to_owned(),
            );
            return;
        }
        if is_town_target && try_retry_return_town(m, obs, now, report, "切场稳定确认超时")
        {
            return;
        }
        pause(
            m,
            format!("切场稳定确认超时（目标区域 {area_str}），请检查游戏场景状态"),
            now,
            report,
        );
    }
}

fn step_entering_map(
    m: &mut Machine,
    backend: &mut dyn ManagedBackend,
    obs: &Observation,
    now: &Now,
    report: &mut Report,
) {
    if m.state.deep.pending_native.is_some() {
        return;
    }

    if m.settings.deep.full_bag != FullBag::Ignore
        && !m.state.deep.enter_map_issued
        && obs.status.area.as_deref() == Some(TOWN_AREA)
        && bag_full(obs)
    {
        pause(m, "背包已满，请先清出空格再继续刷图", now, report);
        return;
    }

    // 跨难度回退后的难度切换已确认 → 重置计数、冷却并回 TownNativePrep 第 5 步重新选目标。
    if m.state.deep.rollback_pending_replan {
        m.state.deep.rollback_pending_replan = false;
        m.state.deep.diff_stage_runs = 0;
        m.state.deep.pending_enter_map_id = None;
        m.state.deep.enter_map_issued = false;
        m.state.deep.settle_intent_after_town = Some(TownAfterIntent::EnterTarget);
        m.state.deep.town_prep_step = 5;
        m.set(Status::TownNativePrep, now, report);
        return;
    }

    // 执行难度回退 SetDifficulty。
    if let Some(old_v) = m.state.deep.rollback_diff_to {
        let Some(res) = dispatch_once(
            m,
            backend,
            obs,
            NativeAction::SetDifficulty { difficulty: old_v },
            None,
            now,
            report,
        ) else {
            return;
        };
        match res.outcome {
            BulkOutcome::Ok | BulkOutcome::NoOp => {
                m.state.deep.rollback_diff_to = None;
                m.state.deep.rollback_pending_replan = true;
                m.state.deep.pending_native = Some(PendingNative {
                    action_label: "回退难度".to_owned(),
                    sent_ms: now.ms,
                    deadline_ms: native_deadline_ms(
                        &NativeAction::SetDifficulty { difficulty: old_v },
                        now.ms,
                    ),
                    kind_tag: "set_difficulty".to_owned(),
                    param_summary: format!("{old_v}"),
                    target: PendingTarget::Difficulty { expected: old_v },
                });
            }
            _ => pause(
                m,
                "跨难度入图失败后回退原难度被拒绝，已暂停".to_owned(),
                now,
                report,
            ),
        }
        return;
    }

    // 执行跨难度升难度 SetDifficulty。
    if let Some(diff) = m.state.deep.diff_target_diff {
        let Some(res) = dispatch_once(
            m,
            backend,
            obs,
            NativeAction::SetDifficulty { difficulty: diff },
            None,
            now,
            report,
        ) else {
            return;
        };
        match res.outcome {
            BulkOutcome::Ok | BulkOutcome::NoOp => {
                m.state.deep.diff_target_diff = None;
                m.state.deep.diff_stage_runs = 0;
                m.state.deep.pending_native = Some(PendingNative {
                    action_label: "切换难度".to_owned(),
                    sent_ms: now.ms,
                    deadline_ms: native_deadline_ms(
                        &NativeAction::SetDifficulty { difficulty: diff },
                        now.ms,
                    ),
                    kind_tag: "set_difficulty".to_owned(),
                    param_summary: format!("{diff}"),
                    target: PendingTarget::Difficulty { expected: diff },
                });
            }
            _ => {
                // SetDifficulty 被拒（如超上限）：回退冷却不再尝试超上限难度，继续刷当前难度。
                m.state.deep.diff_target_diff = None;
                m.state.deep.diff_stage_runs = 0;
                m.state.deep.difficulty_switch_back_to = None;
                m.state.deep.difficulty_cooldown_until_ms =
                    now.ms.saturating_add(DIFFICULTY_RETRY_COOLDOWN_MS);
                m.state.deep.settle_intent_after_town = Some(TownAfterIntent::EnterTarget);
                m.state.deep.town_prep_step = 5;
                m.set(Status::TownNativePrep, now, report);
                report.note(
                    "difficulty_refused",
                    "难度切换被拒，已回退冷却并继续当前难度".to_owned(),
                );
            }
        }
        return;
    }

    // 入图前需先清一次地面掉落（UnclaimedLoot 后重进）。
    if m.state.deep.reenter_pickup_pending {
        m.state.deep.reenter_pickup_pending = false;
        let _ = dispatch_once(
            m,
            backend,
            obs,
            NativeAction::PickupGround {
                max_pickups: FIELD_PICKUP_BATCH,
            },
            None,
            now,
            report,
        );
        return;
    }

    // `EnterMap` 已被确认（`pending_native` 由 step_pending 清除）→ 转 Combat 稳定确认。
    if m.state.deep.enter_map_issued {
        m.state.deep.enter_map_issued = false;
        let map_id = m
            .state
            .deep
            .pending_enter_map_id
            .clone()
            .or_else(|| m.state.deep.stabilize_map_id.clone());
        let mt =
            (m.state.deep.pending_enter_tier > 0).then_some(m.state.deep.pending_enter_tier as i32);
        m.state.deep.difficulty_switch_back_to = None; // 成功进入新难度图，无需再回退难度。
        enter_stabilizing(m, "Combat", map_id, mt, now, report);
        return;
    }

    // 决定目标 (map_id, mythic_tier)：优先用已存目标，否则现场 choose_next_target。
    let target_pair = match &m.state.deep.pending_enter_map_id {
        Some(id) => Some((id.clone(), m.state.deep.pending_enter_tier)),
        None => match choose_next_target(&m.settings.deep, obs, &m.state.deep, now.ms) {
            TargetDecision::DifficultyStep { difficulty, .. } => {
                let cur_v = obs
                    .status
                    .selected_difficulty
                    .as_ref()
                    .and_then(|name| obs.world_difficulties.iter().find(|(n, _)| n == name))
                    .map(|(_, v)| *v as u32);
                m.state.deep.difficulty_switch_back_to = cur_v;
                m.state.deep.diff_target_diff = Some(difficulty);
                return;
            }
            TargetDecision::Target {
                map_id,
                mythic_tier,
                from_priority,
                ..
            } => {
                m.state.deep.pending_enter_map_id = Some(map_id.clone());
                m.state.deep.pending_enter_tier = mythic_tier;
                m.state.deep.entering_from_priority = from_priority.is_some();
                Some((map_id, mythic_tier))
            }
            TargetDecision::NoTarget(reason) => {
                pause(m, reason, now, report);
                return;
            }
        },
    };

    let Some((map_id, mythic_tier)) = target_pair else {
        return;
    };

    if now.ms < m.state.deep.base_entry_next_ms {
        return;
    }

    // 入图前先把游戏自带 AutoRunMode 压为 Off，防止其结算倒计时与深度托管争抢地图控制权。
    if !m.state.deep.auto_run_suppressed && ensure_auto_run_suppressed(m, backend, obs, now, report)
    {
        return;
    }

    let enter_action = NativeAction::EnterMap {
        map_id: map_id.clone(),
        mythic_tier,
        require_town: true,
    };
    let Some(res) = dispatch_once(m, backend, obs, enter_action.clone(), None, now, report) else {
        return;
    };

    match res.outcome {
        BulkOutcome::Ok | BulkOutcome::NoOp => {
            m.state.deep.enter_map_issued = true;
            m.state.deep.base_entry_failures = 0;
            m.state.deep.unclaimed_retries = 0;
            m.state.deep.pending_native = Some(PendingNative {
                action_label: enter_action.label().to_owned(),
                sent_ms: now.ms,
                deadline_ms: native_deadline_ms(&enter_action, now.ms),
                kind_tag: "enter_map".to_owned(),
                param_summary: format!("{map_id}@{mythic_tier}"),
                target: PendingTarget::EnterMap {
                    map_id,
                    mythic_tier,
                },
            });
        }
        BulkOutcome::Refused => {
            let rk = res.refusal_kind.as_deref().unwrap_or("");
            if rk == "unclaimed_loot" {
                if m.state.deep.unclaimed_retries < 2 {
                    m.state.deep.unclaimed_retries += 1;
                    m.state.deep.reenter_pickup_pending = true;
                } else {
                    pause(
                        m,
                        "地图存在未拾取掉落且多次清理后仍无法入图，已暂停",
                        now,
                        report,
                    );
                }
                return;
            }
            if rk == "entry_requirements_failed" {
                if let Some(old_v) = m.state.deep.difficulty_switch_back_to.take() {
                    m.state.deep.rollback_diff_to = Some(old_v);
                    m.state.deep.pending_enter_map_id = None;
                    m.state.deep.enter_map_issued = false;
                    m.state.deep.difficulty_cooldown_until_ms =
                        now.ms.saturating_add(DIFFICULTY_RETRY_COOLDOWN_MS);
                    return;
                }
                if m.state.deep.entering_from_priority {
                    m.state.deep.priority_cooldown_until_ms =
                        now.ms.saturating_add(PRIORITY_RETRY_COOLDOWN_MS);
                    m.state.deep.entering_from_priority = false;
                    m.state.deep.pending_enter_map_id = None;
                    m.state.deep.settle_intent_after_town = Some(TownAfterIntent::EnterTarget);
                    m.state.deep.town_prep_step = 5;
                    m.set(Status::TownNativePrep, now, report);
                    return;
                }
                m.state.deep.base_entry_failures =
                    m.state.deep.base_entry_failures.saturating_add(1);
                if m.state.deep.base_entry_failures >= ENTRY_FAIL_MAX_RETRIES {
                    pause(
                        m,
                        "目标关卡材料不足或前置未完成（连续 3 次入场资格被拒），已暂停",
                        now,
                        report,
                    );
                } else {
                    m.state.deep.base_entry_next_ms = now.ms.saturating_add(ENTRY_FAIL_BACKOFF_MS);
                    report.note(
                        "entry_retry",
                        "目标图入场资格未满足，30 秒后重试".to_owned(),
                    );
                }
                return;
            }
            if rk == "cooldown_or_not_ready" {
                m.state.deep.base_entry_failures =
                    m.state.deep.base_entry_failures.saturating_add(1);
                if m.state.deep.base_entry_failures >= ENTRY_FAIL_MAX_RETRIES {
                    pause(m, "入图多次处于冷却/未就绪状态，已暂停", now, report);
                } else {
                    m.state.deep.base_entry_next_ms = now.ms.saturating_add(5_000);
                }
                return;
            }
            pause(
                m,
                format!("入图请求被拒绝（{rk}）：{}", res.detail.unwrap_or_default()),
                now,
                report,
            );
        }
        BulkOutcome::Unknown => {
            // 未生效未知：转稳定观察裁决，绝不直接重投。
            enter_stabilizing(
                m,
                "Combat",
                Some(map_id.clone()),
                (mythic_tier > 0).then_some(mythic_tier as i32),
                now,
                report,
            );
            m.state.deep.enter_map_issued = false;
        }
        _ => {
            pause(
                m,
                format!(
                    "入图失败：{}",
                    res.detail.or(res.exception).unwrap_or_default()
                ),
                now,
                report,
            );
        }
    }
}

fn current_map_is_mythic(m: &Machine, obs: &Observation) -> bool {
    if m.state.deep.mythic_target_tier > 0 || m.state.deep.stabilize_mythic_tier.is_some() {
        return true;
    }
    m.state
        .deep
        .current_map_id
        .as_ref()
        .and_then(|id| obs.maps.iter().find(|mp| &mp.map_id == id))
        .is_some_and(|mp| mp.map_type == "Mythic")
}

/// 只读统计背包中宝箱道具格数（需物品目录；目录缺失视为 0）。
fn chest_count_in_inventory(obs: &Observation) -> usize {
    let Some(catalog) = obs.item_catalog.as_ref() else {
        return 0;
    };
    let Ok(inv) = inventory(obs) else {
        return 0;
    };
    inv.slots
        .iter()
        .filter(|s| {
            s.item
                .as_ref()
                .and_then(|d| d.asset.as_deref())
                .and_then(|a| catalog.item_category(a))
                == Some(deskrawl_core::ItemCategory::Chest)
        })
        .count()
}

fn bag_full(obs: &Observation) -> bool {
    inventory(obs).is_ok_and(|inv| inv.slot_count > 0 && inv.slots.len() >= inv.slot_count as usize)
}

fn step_in_combat(
    m: &mut Machine,
    backend: &mut dyn ManagedBackend,
    obs: &Observation,
    now: &Now,
    report: &mut Report,
) {
    if m.state.deep.pending_native.is_some() {
        return;
    }
    // 战斗中在稳定非读条状态下再核对一次自动推进已关闭（覆盖恢复运行或外部改动场景）。
    if !m.state.deep.auto_run_suppressed
        && obs.status.game_state.as_deref() == Some(PLAYING_STATE)
        && obs.status.area.as_deref() == Some("Combat")
        && obs.status.portal_casting != Some(true)
        && ensure_auto_run_suppressed(m, backend, obs, now, report)
    {
        return;
    }
    let is_mythic = current_map_is_mythic(m, obs);

    if m.settings.deep.full_bag != FullBag::Ignore
        && obs.status.game_state.as_deref() == Some(PLAYING_STATE)
        && obs.status.area.as_deref() == Some("Combat")
        && obs.status.portal_casting != Some(true)
        && obs.status.map_completion_shown != Some(true)
        && obs.status.completion_shown != Some(true)
        && bag_full(obs)
    {
        if m.settings.deep.full_bag == FullBag::Pause {
            pause(m, "背包已满，请先整理背包再继续挂机", now, report);
        } else {
            report.note("bag_full", "背包已满，回城整理".to_owned());
            start_returning_town(m, TownAfterIntent::ContinueSameMap, now, report);
        }
        return;
    }

    // 宝箱达到阈值：回城开箱（需开启自动开箱）后继续同一地图。
    if m.settings.deep.return_on_full_chests > 0
        && m.settings.deep.auto_open_chests
        && obs.status.map_completion_shown != Some(true)
        && obs.status.completion_shown != Some(true)
    {
        let chests = chest_count_in_inventory(obs);
        if chests >= m.settings.deep.return_on_full_chests as usize {
            report.note(
                "chest_return",
                format!(
                    "背包宝箱已达 {chests} 个（阈值 {}），回城开箱后继续同一地图",
                    m.settings.deep.return_on_full_chests
                ),
            );
            start_returning_town(m, TownAfterIntent::ContinueSameMap, now, report);
            return;
        }
    }

    // max_cycles 预算达成 → 回城整理后停止。
    if m.settings.max_cycles > 0 && m.state.cycles >= u64::from(m.settings.max_cycles) {
        m.state.deep.stop_after_town_intent = true;
        start_returning_town(m, TownAfterIntent::StopAfterSort, now, report);
        return;
    }

    // 单图超时与波次停滞（仅普通图启用停滞检测）。
    let timeout_hit = m.settings.deep.map_timeout_minutes > 0
        && m.state.deep.map_started_ms.is_some_and(|st| {
            now.ms.saturating_sub(st)
                >= u64::from(m.settings.deep.map_timeout_minutes).saturating_mul(60_000)
        });
    let mut stall_hit = false;
    if !is_mythic && m.settings.deep.wave_stall_seconds > 0 {
        let fp = format!(
            "{:?}|{:?}|{:?}",
            obs.status.waves, obs.status.enemies, obs.status.run_active
        );
        if m.state.deep.map_progress_fingerprint.as_deref() != Some(fp.as_str()) {
            m.state.deep.map_progress_fingerprint = Some(fp);
            m.state.deep.map_progress_changed_ms = Some(now.ms);
        } else if m.state.deep.map_progress_changed_ms.is_some_and(|t| {
            now.ms.saturating_sub(t)
                >= u64::from(m.settings.deep.wave_stall_seconds).saturating_mul(1000)
        }) && obs.status.map_completion_shown != Some(true)
        {
            stall_hit = true;
        }
    }

    if timeout_hit || stall_hit {
        m.state.deep.deaths_in_map = m.state.deep.deaths_in_map.saturating_add(1);
        if m.state.deep.deaths_in_map >= 3 {
            pause(m, "单图超时/波次停滞回退连续达到 3 次，已暂停", now, report);
            return;
        }
        if obs.status.player.as_deref() == Some("Dead") {
            m.state.deep.recover_retreat = true;
            m.state.deep.recover_sent = false;
            m.state.deep.recover_retries = 0;
            m.set(Status::RecoveringDeath, now, report);
        } else {
            start_returning_town(m, TownAfterIntent::ContinueSameMap, now, report);
        }
        return;
    }

    // 观星：结算前若仍有地面掉落，先分批拾取，确保奖励进入背包后再判定。
    if m.settings.deep.observe_stars
        && !is_mythic
        && obs.status.ground_drops.is_some_and(|g| g > 0)
        && m.state.deep.observe_pickup_rounds < 8
    {
        if let Some(_res) = dispatch_once(
            m,
            backend,
            obs,
            NativeAction::PickupGround {
                max_pickups: FIELD_PICKUP_BATCH,
            },
            None,
            now,
            report,
        ) {
            m.state.deep.observe_pickup_rounds =
                m.state.deep.observe_pickup_rounds.saturating_add(1);
        }
        return;
    }

    let panel_done = obs.status.map_completion_shown == Some(true)
        || (obs.status.map_completion_shown.is_none() && obs.status.completion_shown == Some(true));

    // 裂隙退出战斗后可能没有结算面板。只有亲眼观察到本轮运行过才允许收尾。
    // 无法判定胜负，回城收取战利品后停止，不计胜场，也不再支付材料。
    if is_mythic && !panel_done && obs.status.completion_shown != Some(true) {
        let d = &mut m.state.deep;
        if obs.status.run_active == Some(true) {
            d.map_progress_fingerprint = Some("rift_active".into());
            d.map_progress_changed_ms = None;
        } else if d.map_progress_fingerprint.as_deref() == Some("rift_active")
            && obs.status.run_active == Some(false)
            && obs.status.waves.is_none()
            && obs.status.player.as_deref() == Some("Stopped")
            && obs.status.area.as_deref() == Some("Combat")
            && obs.status.game_state.as_deref() == Some(PLAYING_STATE)
            && obs.status.portal_casting == Some(false)
            && obs.status.scene_switch_busy == Some(false)
            && obs.status.cloud_pending == Some(false)
        {
            let since = *d.map_progress_changed_ms.get_or_insert(now.ms);
            if now.ms.saturating_sub(since) >= 12_000 {
                d.map_progress_fingerprint = Some("rift_no_panel".into());
                report.note(
                    "rift_no_panel",
                    "神话裂隙已停止且未显示结算，回城整理后停止，避免重复消耗材料".to_owned(),
                );
                start_returning_town(m, TownAfterIntent::StopAfterSort, now, report);
                return;
            }
        } else {
            d.map_progress_changed_ms = None;
        }
    }

    // 神话结算推进。
    if is_mythic && (panel_done || obs.status.completion_shown == Some(true)) {
        let cur_tier = obs
            .status
            .mythic_target_tier
            .unwrap_or(m.state.deep.mythic_target_tier.max(1) as i32)
            .max(1) as u32;
        let map_max = m
            .state
            .deep
            .current_map_id
            .as_ref()
            .and_then(|id| obs.maps.iter().find(|mp| &mp.map_id == id))
            .and_then(|mp| mp.mythic_max_unlocked_tier);
        let upper_unlocked = map_max
            .and_then(|u| u32::try_from(u).ok())
            .unwrap_or(cur_tier);
        let next_bool =
            cur_tier < m.settings.deep.mythic_max_tier && (cur_tier + 1) <= upper_unlocked;
        // 结算面板上的推进和重刷都会开始新的挑战。先判断本轮是否已到回城点。
        let cycles = m.state.cycles.saturating_add(1);
        let runs = m.state.deep.mythic_runs_since_town.saturating_add(1);
        let every = m.settings.deep.mythic_town_every_runs;
        let stop = m.settings.deep.stop_after_return_town
            || m.state.deep.stop_after_town_intent
            || (m.settings.max_cycles > 0 && cycles >= u64::from(m.settings.max_cycles));
        if stop || (every > 0 && runs >= every) {
            m.state.cycles = cycles;
            m.state.deep.mythic_runs_since_town = 0;
            let intent = if stop {
                TownAfterIntent::StopAfterSort
            } else {
                TownAfterIntent::ReenterMythic {
                    map_id: m
                        .state
                        .deep
                        .current_map_id
                        .clone()
                        .unwrap_or_else(|| m.settings.deep.primary_map_id.clone()),
                    tier: if next_bool { cur_tier + 1 } else { cur_tier },
                }
            };
            start_returning_town(m, intent, now, report);
            return;
        }
        m.state.deep.mythic_next_flag = next_bool;
        m.state.deep.mythic_last_tier = Some(cur_tier as i32);
        m.state.deep.mythic_target_tier = if next_bool { cur_tier + 1 } else { cur_tier };
        m.state.deep.mythic_advance_sent = false;
        m.set(Status::AdvancingMythic, now, report);
        return;
    }

    // 普通图完成面板显示。
    if !is_mythic && panel_done {
        // 观星：与入图基线比较，未出现新增高价值奖励则跳过本局（不计轮次、不切换双图游标）。
        if m.settings.deep.observe_stars {
            let current = observe_snapshot(obs, &m.settings.deep.observe_categories);
            let hit = m
                .state
                .deep
                .observe_baseline
                .as_ref()
                .is_none_or(|base| observe_gain(base, &current));
            if !hit {
                m.state.deep.observe_next_map = None;
                if m.settings.deep.observe_miss_action == ObserveMissAction::SwitchMap {
                    let want = if m.settings.deep.observe_switch_map_id.is_empty() {
                        m.settings.deep.secondary_map_id.clone()
                    } else {
                        m.settings.deep.observe_switch_map_id.clone()
                    };
                    let cur_id = m.state.deep.current_map_id.clone();
                    if !want.is_empty()
                        && cur_id.as_deref() != Some(want.as_str())
                        && obs.maps.iter().any(|mp| {
                            mp.map_id == want
                                && matches!(mp.map_type.as_str(), "Normal" | "Heroic")
                                && !mp.is_unavailable
                                && !mp.is_locked_in_demo
                        })
                    {
                        m.state.deep.observe_next_map = Some(want);
                    }
                }
                m.state.deep.observe_missed_runs =
                    m.state.deep.observe_missed_runs.saturating_add(1);
                report.note(
                    "observe_miss",
                    format!(
                        "观星未命中高价值奖励：本局跳过不计轮次（累计跳过 {} 次）{}",
                        m.state.deep.observe_missed_runs,
                        m.state
                            .deep
                            .observe_next_map
                            .as_ref()
                            .map_or_else(String::new, |id| format!("，下局改刷 {id}"))
                    ),
                );
                start_returning_town(m, TownAfterIntent::ContinueSameMap, now, report);
                return;
            }
        }
        m.state.cycles = m.state.cycles.saturating_add(1);
        if m.settings.deep.strategy == FarmStrategy::CrossDifficulty {
            m.state.deep.diff_stage_runs = m.state.deep.diff_stage_runs.saturating_add(1);
        }
        if m.settings.deep.strategy == FarmStrategy::DualMap {
            m.state.deep.map_cursor ^= 1;
        }
        let stop = m.settings.deep.stop_after_return_town
            || m.state.deep.stop_after_town_intent
            || (m.settings.max_cycles > 0 && m.state.cycles >= u64::from(m.settings.max_cycles));
        let intent = if stop {
            TownAfterIntent::StopAfterSort
        } else {
            TownAfterIntent::EnterTarget
        };
        start_returning_town(m, intent, now, report);
        return;
    }

    // 场中可选拾取。
    // 低于阈值时也要记录进展，否则清空后新掉落的同等数量会被视作卡住。
    if let (Some(previous), Some(current)) = (
        m.state.deep.field_pickup_last_drops,
        obs.status.ground_drops,
    ) && current < previous
    {
        m.state.deep.field_pickup_last_drops = None;
    }
    if m.settings.deep.pickup_in_field
        && obs
            .status
            .ground_drops
            .is_some_and(|g| g >= i64::from(m.settings.deep.field_pickup_threshold))
        && m.state.deep.field_pickup_count < m.settings.deep.field_pickup_max_rounds
    {
        let g = obs.status.ground_drops.unwrap_or(0);
        if m.state.deep.field_pickup_last_drops == Some(g) {
            m.state.deep.field_pickup_count = m.settings.deep.field_pickup_max_rounds;
            report.note(
                "field_pickup_stall",
                "场中拾取后掉落数未下降（背包/材料可能已满），停止本轮场中拾取".to_owned(),
            );
            return;
        }
        if let Some(res) = dispatch_once(
            m,
            backend,
            obs,
            NativeAction::PickupGround {
                max_pickups: FIELD_PICKUP_BATCH,
            },
            None,
            now,
            report,
        ) {
            match res.outcome {
                BulkOutcome::Ok => {
                    m.state.deep.field_pickup_count =
                        m.state.deep.field_pickup_count.saturating_add(1);
                    m.state.deep.field_pickup_last_drops = Some(g);
                }
                _ => {
                    m.state.deep.field_pickup_count = m.settings.deep.field_pickup_max_rounds;
                }
            }
        }
    }
}

fn step_advancing_mythic(
    m: &mut Machine,
    backend: &mut dyn ManagedBackend,
    obs: &Observation,
    now: &Now,
    report: &mut Report,
) {
    if m.state.deep.mythic_advance_sent {
        if m.state.deep.pending_native.is_some() {
            return;
        }
        // 推进已确认：累计局数并决定继续神话推进还是回城整理后重进。
        m.state.deep.mythic_advance_sent = false;
        m.state.deep.mythic_runs_since_town = m.state.deep.mythic_runs_since_town.saturating_add(1);
        m.state.deep.field_pickup_count = 0;
        m.state.deep.field_pickup_last_drops = None;
        m.state.cycles = m.state.cycles.saturating_add(1);
        m.state.deep.map_started_ms = Some(now.ms);
        m.state.deep.map_progress_changed_ms = Some(now.ms);
        m.state.deep.map_progress_fingerprint = None;
        m.state.deep.mythic_last_tier = Some(m.state.deep.mythic_target_tier as i32);
        m.state.deep.mythic_retries = 0;

        let town_every = m.settings.deep.mythic_town_every_runs;
        let stop_intent =
            m.state.deep.stop_after_town_intent || m.settings.deep.stop_after_return_town;
        let due_town = town_every > 0 && m.state.deep.mythic_runs_since_town >= town_every;
        if stop_intent || due_town {
            m.state.deep.mythic_runs_since_town = 0;
            let intent = if stop_intent {
                TownAfterIntent::StopAfterSort
            } else {
                let mid = m
                    .state
                    .deep
                    .current_map_id
                    .clone()
                    .or_else(|| m.state.deep.stabilize_map_id.clone())
                    .unwrap_or_else(|| m.settings.deep.mythic_map_id.clone());
                TownAfterIntent::ReenterMythic {
                    map_id: mid,
                    tier: m.state.deep.mythic_target_tier,
                }
            };
            start_returning_town(m, intent, now, report);
        } else {
            set_status(m, Status::InCombat, now, report);
        }
        return;
    }

    if now.ms < m.state.deep.mythic_next_attempt_ms {
        return;
    }
    let next_tier = m.state.deep.mythic_next_flag;
    let action = NativeAction::MythicAdvance { next_tier };
    let Some(res) = dispatch_once(m, backend, obs, action.clone(), None, now, report) else {
        return;
    };
    match res.outcome {
        BulkOutcome::Ok | BulkOutcome::NoOp => {
            m.state.deep.mythic_advance_sent = true;
            let prev = m.state.deep.mythic_last_tier.unwrap_or(1);
            m.state.deep.pending_native = Some(PendingNative {
                action_label: "神话推进".to_owned(),
                sent_ms: now.ms,
                deadline_ms: native_deadline_ms(&action, now.ms),
                kind_tag: "mythic_advance".to_owned(),
                param_summary: format!("next={next_tier}"),
                target: PendingTarget::Mythic {
                    expect_next_tier: next_tier,
                    prev_tier: prev,
                },
            });
        }
        BulkOutcome::Refused | BulkOutcome::NotStarted => {
            m.state.deep.mythic_retries = m.state.deep.mythic_retries.saturating_add(1);
            if m.state.deep.mythic_retries >= MYTHIC_MAX_RETRIES {
                pause(
                    m,
                    "神话结算推进未生效（连续冷却/未就绪 3 次），请检查神话材料、层数解锁或面板状态",
                    now,
                    report,
                );
            } else {
                m.state.deep.mythic_next_attempt_ms = now.ms.saturating_add(MYTHIC_RETRY_DELAY_MS);
            }
        }
        _ => {
            pause(
                m,
                format!(
                    "神话推进失败或结果未知：{}",
                    res.detail.or(res.exception).unwrap_or_default()
                ),
                now,
                report,
            );
        }
    }
}

fn step_recovering_death(
    m: &mut Machine,
    backend: &mut dyn ManagedBackend,
    obs: &Observation,
    now: &Now,
    report: &mut Report,
) {
    if m.state.deep.recover_sent {
        if m.state.deep.pending_native.is_some() {
            return;
        }
        // 恢复已确认。
        m.state.deep.recover_sent = false;
        if m.state.deep.recover_retreat {
            m.state.deep.pending_after_death_retreat = true;
            enter_stabilizing(m, TOWN_AREA, None, None, now, report);
        } else {
            let mid = m
                .state
                .deep
                .current_map_id
                .clone()
                .or_else(|| obs.status.active_map_key.clone());
            enter_stabilizing(m, "Combat", mid, None, now, report);
        }
        return;
    }

    if m.state.deep.last_attempt_ms != 0
        && now.ms.saturating_sub(m.state.deep.last_attempt_ms) < RETURN_TOWN_RETRY_INTERVAL_MS
    {
        return;
    }
    let retreat = m.state.deep.recover_retreat;
    let action = NativeAction::RecoverDeath { retreat };
    let Some(res) = dispatch_once(m, backend, obs, action.clone(), None, now, report) else {
        return;
    };
    match res.outcome {
        BulkOutcome::Ok | BulkOutcome::NoOp => {
            m.state.deep.recover_sent = true;
            m.state.deep.last_attempt_ms = now.ms;
            m.state.deep.recover_retries = 0;
            m.state.deep.pending_native = Some(PendingNative {
                action_label: "死亡恢复".to_owned(),
                sent_ms: now.ms,
                deadline_ms: native_deadline_ms(&action, now.ms),
                kind_tag: "recover_death".to_owned(),
                param_summary: format!("retreat={retreat}"),
                target: PendingTarget::DeathRecover { retreat },
            });
        }
        BulkOutcome::Refused if res.refusal_kind.as_deref() == Some("not_dead") => {
            // 若玩家已自行复活则直接走恢复确认；否则重试。
            if obs.status.player.as_deref().is_some_and(|s| s != "Dead") {
                m.state.deep.recover_sent = true;
            } else {
                m.state.deep.last_attempt_ms = now.ms;
            }
        }
        _ => {
            m.state.deep.recover_retries = m.state.deep.recover_retries.saturating_add(1);
            m.state.deep.last_attempt_ms = now.ms;
            if m.state.deep.recover_retries >= 3 {
                pause(m, "死亡恢复多次被拒或失败，已暂停", now, report);
            }
        }
    }
}

fn bag_free_slots(obs: &Observation) -> Option<usize> {
    inventory(obs).ok().map(|inv| {
        usize::try_from(inv.slot_count)
            .unwrap_or(0)
            .saturating_sub(inv.slots.len())
    })
}

fn step_town_prep(
    m: &mut Machine,
    backend: &mut dyn ManagedBackend,
    obs: &Observation,
    now: &Now,
    report: &mut Report,
) {
    if obs.status.area.as_deref() != Some(TOWN_AREA)
        || obs.status.game_state.as_deref() != Some(PLAYING_STATE)
    {
        let intent = m
            .state
            .deep
            .settle_intent_after_town
            .clone()
            .unwrap_or(TownAfterIntent::EnterTarget);
        start_returning_town(m, intent, now, report);
        return;
    }
    if m.state.deep.pending_native.is_some() {
        return;
    }

    match m.state.deep.town_prep_step {
        0 => step_town_ground(m, backend, obs, now, report),
        1 => step_town_carriage(m, backend, obs, now, report),
        2 => step_town_chests(m, backend, obs, now, report),
        3 => step_town_equip(m, backend, obs, now, report),
        4 => {
            if m.state.deep.overflow_detected
                && matches!(
                    m.settings.deep.disposition.overflow_policy,
                    OverflowPolicy::Pause
                )
                && bag_free_slots(obs) == Some(0)
            {
                pause(
                    m,
                    "背包已满且拾取遇到容量上限，按满仓策略暂停托管（请手动清理后继续）",
                    now,
                    report,
                );
                return;
            }
            match step_disposition(m, obs, backend, now, report) {
                BucketStep::Working => {
                    if m.state.deep.bucket.is_none() {
                        m.state.status = Status::TownNativePrep;
                    }
                }
                BucketStep::AdvanceStep => {
                    m.state.deep.dispo_initialized = false;
                    m.state.deep.town_prep_step = 5;
                    m.set(Status::TownNativePrep, now, report);
                }
                BucketStep::Pause(reason) => pause(m, reason, now, report),
            }
        }
        _ => step_finish_town(m, backend, obs, now, report),
    }
}

fn advance_town_step(m: &mut Machine, step: u32) {
    m.state.deep.town_prep_step = step;
    m.state.status = Status::TownNativePrep;
    m.state.deep.pending_native = None;
}

fn step_town_ground(
    m: &mut Machine,
    backend: &mut dyn ManagedBackend,
    obs: &Observation,
    now: &Now,
    report: &mut Report,
) {
    let enabled = m.settings.deep.pickup_ground || m.state.deep.force_pickup_once;
    let drops = obs.status.ground_drops.unwrap_or(0);
    if !enabled || drops <= 0 || m.state.deep.town_pile_batches >= TOWN_PICKUP_MAX_BATCHES {
        m.state.deep.force_pickup_once = false;
        advance_town_step(m, 1);
        return;
    }

    let prev_sig = inventory(obs).ok().map(inventory_signature);
    let Some(res) = dispatch_once(
        m,
        backend,
        obs,
        NativeAction::PickupGround {
            max_pickups: FIELD_PICKUP_BATCH,
        },
        None,
        now,
        report,
    ) else {
        return;
    };
    m.state.deep.town_pile_batches = m.state.deep.town_pile_batches.saturating_add(1);
    match res.outcome {
        BulkOutcome::Ok => {
            let target = PendingTarget::Pickup {
                before_drops: Some(drops),
                prev_inv_sig: prev_sig.clone(),
            };
            // 当次投递立即做一次只读回读核验。
            if let Ok(fresh) = backend.observe()
                && target_confirmed(&target, &fresh, backend)
            {
                m.state.deep.ground_stall_key = None;
                return; // 下一 tick 视剩余 ground_drops 决定继续下一批或进下一步。
            }
            let stall_key = format!("{drops}|{}", prev_sig.unwrap_or_default());
            if m.state.deep.ground_stall_key.as_deref() == Some(stall_key.as_str()) {
                m.state.deep.overflow_detected = true;
                m.state.deep.town_pile_batches = TOWN_PICKUP_MAX_BATCHES;
                report.note(
                    "ground_stall",
                    "地面仍有掉落但拾取无进展，停止本轮地面拾取并继续后续整理".to_owned(),
                );
                advance_town_step(m, 1);
                m.state.deep.force_pickup_once = false;
                return;
            }
            m.state.deep.ground_stall_key = Some(stall_key);
            m.state.deep.pending_native = Some(PendingNative {
                action_label: "地面拾取".to_owned(),
                sent_ms: now.ms,
                deadline_ms: native_deadline_ms(
                    &NativeAction::PickupGround { max_pickups: 32 },
                    now.ms,
                ),
                kind_tag: "pickup_ground".to_owned(),
                param_summary: String::new(),
                target,
            });
        }
        BulkOutcome::NoOp => {
            m.state.deep.force_pickup_once = false;
            advance_town_step(m, 1);
        }
        _ => {
            report.note(
                "ground_skip",
                format!(
                    "地面拾取被拒或失败（{}），跳过剩余地面拾取",
                    res.outcome.name()
                ),
            );
            m.state.deep.force_pickup_once = false;
            advance_town_step(m, 1);
        }
    }
}

fn step_town_carriage(
    m: &mut Machine,
    backend: &mut dyn ManagedBackend,
    obs: &Observation,
    now: &Now,
    report: &mut Report,
) {
    let items = obs.status.carriage_items.unwrap_or(0);
    if !m.settings.deep.carriage_collect
        || items <= 0
        || m.state.deep.town_cargo_batches >= TOWN_PICKUP_MAX_BATCHES
    {
        advance_town_step(m, 2);
        return;
    }

    let prev_sig = inventory(obs).ok().map(inventory_signature);
    let Some(res) = dispatch_once(
        m,
        backend,
        obs,
        NativeAction::CarriageCollect {
            max_collect: FIELD_PICKUP_BATCH,
        },
        None,
        now,
        report,
    ) else {
        return;
    };
    m.state.deep.town_cargo_batches = m.state.deep.town_cargo_batches.saturating_add(1);
    match res.outcome {
        BulkOutcome::Ok => {
            let target = PendingTarget::Carriage {
                before_items: Some(items),
                prev_inv_sig: prev_sig.clone(),
            };
            if let Ok(fresh) = backend.observe()
                && target_confirmed(&target, &fresh, backend)
            {
                m.state.deep.cargo_stall_key = None;
                return;
            }
            let stall_key = format!("{items}|{}", prev_sig.unwrap_or_default());
            if m.state.deep.cargo_stall_key.as_deref() == Some(stall_key.as_str()) {
                m.state.deep.town_cargo_batches = TOWN_PICKUP_MAX_BATCHES;
                report.note(
                    "carriage_stall",
                    "马车仍有载货但收取无进展，保留货物在马车并继续整理".to_owned(),
                );
                advance_town_step(m, 2);
                return;
            }
            m.state.deep.cargo_stall_key = Some(stall_key);
            m.state.deep.pending_native = Some(PendingNative {
                action_label: "马车收取".to_owned(),
                sent_ms: now.ms,
                deadline_ms: native_deadline_ms(
                    &NativeAction::CarriageCollect { max_collect: 32 },
                    now.ms,
                ),
                kind_tag: "carriage_collect".to_owned(),
                param_summary: String::new(),
                target,
            });
        }
        _ => {
            advance_town_step(m, 2);
        }
    }
}

fn step_town_chests(
    m: &mut Machine,
    backend: &mut dyn ManagedBackend,
    obs: &Observation,
    now: &Now,
    report: &mut Report,
) {
    let ds = m.settings.deep.clone();
    if !ds.auto_open_chests || m.state.deep.chests_done >= ds.max_chests_per_trip {
        advance_town_step(m, 3);
        return;
    }
    if m.state.deep.chest_failures >= ds.max_chest_failures {
        report.note(
            "chest_stop",
            "开箱连续失败达上限，结束本轮开箱并继续后续整理".to_owned(),
        );
        advance_town_step(m, 3);
        return;
    }
    if now.ms < m.state.deep.next_chest_ms {
        return;
    }

    let prev_sig = inventory(obs).ok().map(inventory_signature);
    let action = NativeAction::OpenNextChest {
        min_slot_plus_one: 0,
    };
    let Some(res) = dispatch_once(m, backend, obs, action.clone(), None, now, report) else {
        return;
    };
    match res.outcome {
        BulkOutcome::Ok => {
            m.state.deep.chests_done = m.state.deep.chests_done.saturating_add(1);
            m.state.deep.chest_failures = 0;
            m.state.deep.next_chest_ms = now.ms.saturating_add(ds.chest_interval_ms);
            if res.returned.is_some() {
                m.state.deep.pending_native = Some(PendingNative {
                    action_label: "开启宝箱".to_owned(),
                    sent_ms: now.ms,
                    deadline_ms: native_deadline_ms(&action, now.ms),
                    kind_tag: "open_next_chest".to_owned(),
                    param_summary: String::new(),
                    target: PendingTarget::Chest {
                        slot_index: res.returned.map_or(-1, |r| r.0),
                        before_uid: prev_sig,
                    },
                });
                // 若立即可读已变化，当次就清掉 pending_native。
                if let Ok(fresh) = backend.observe()
                    && target_confirmed(
                        &PendingTarget::Chest {
                            slot_index: res.returned.map_or(-1, |r| r.0),
                            before_uid: None,
                        },
                        &fresh,
                        backend,
                    )
                {
                    m.state.deep.pending_native = None;
                }
            }
        }
        BulkOutcome::NoOp => {
            advance_town_step(m, 3);
        }
        _ => {
            m.state.deep.chest_failures = m.state.deep.chest_failures.saturating_add(1);
            m.state.deep.next_chest_ms = now.ms.saturating_add(ds.chest_interval_ms.max(1_000));
        }
    }
}

fn step_town_equip(
    m: &mut Machine,
    backend: &mut dyn ManagedBackend,
    obs: &Observation,
    now: &Now,
    report: &mut Report,
) {
    if m.state.deep.equip_confirmed {
        m.state.deep.equip_confirmed = false;
        m.state.deep.equip_index = m.state.deep.equip_index.saturating_add(1);
    }
    if !m.settings.deep.equip_upgrade.enabled {
        advance_town_step(m, 4);
        return;
    }

    if !m.state.deep.equip_initialized {
        let eq_summary = match backend.equipment_summary() {
            Ok(Some(es)) => Some(es),
            Ok(None) => obs.equipment.clone(),
            Err(e) => {
                pause(m, format!("读取已穿戴装备摘要失败：{e}"), now, report);
                return;
            }
        };
        let Some(eq_summary) = eq_summary else {
            pause(
                m,
                "自动换装已开启但装备摘要不可读，已暂停".to_owned(),
                now,
                report,
            );
            return;
        };
        let Ok(inv_c) = inventory(obs) else {
            pause(
                m,
                "自动换装规划无法读取背包快照，已暂停".to_owned(),
                now,
                report,
            );
            return;
        };
        let plan = plan_equip_upgrades(
            inv_c,
            &eq_summary,
            &m.settings.deep.equip_upgrade,
            &obs.catalog,
            &obs.equip_slot_ids,
            &obs.hero_classes,
        );
        m.state.deep.equip_queue = plan;
        m.state.deep.equip_index = 0;
        m.state.deep.equip_initialized = true;
    }

    // 循环跳过无效/身份已变候选（纯只读，有界），找到首个有效候选投递一次。
    for _ in 0..=m.state.deep.equip_queue.len() {
        if m.state.deep.equip_index >= m.state.deep.equip_queue.len() {
            m.state.deep.equip_queue.clear();
            m.state.deep.equip_index = 0;
            advance_town_step(m, 4);
            return;
        }
        let cand = m.state.deep.equip_queue[m.state.deep.equip_index].clone();
        let relocated = cand.uid_digest.as_ref().and_then(|d| {
            inventory(obs)
                .ok()
                .and_then(|inv| relocate_candidate_index(inv, d))
        });
        let Some(src_idx) = relocated else {
            m.state.deep.equip_index += 1;
            continue;
        };
        let valid = inventory(obs)
            .ok()
            .and_then(|inv| {
                inv.slots.iter().find(|s| s.index == src_idx).map(|s| {
                    let divine =
                        s.instance.instance().and_then(|i| {
                            obs.catalog.name_of(EnumKind::Rarity, i64::from(i.rarity))
                        }) == Some("Divine");
                    !s.is_locked() && s.count == 1 && s.issues.is_empty() && !divine
                })
            })
            .unwrap_or(false);
        if !valid {
            m.state.deep.equip_index += 1;
            continue;
        }

        // 有效候选：投递一次 EquipItem。
        let action = NativeAction::EquipItem {
            equip_slot_id: cand.equip_slot_id,
            src_index: src_idx,
        };
        let Some(res) = dispatch_once(m, backend, obs, action, None, now, report) else {
            return;
        };
        match res.outcome {
            BulkOutcome::Ok => {
                // 当次立即只读核对目标槽 uid；不符则保留 pending_native 到后续 tick 核验。
                let expect_uid = cand.expected_uid.clone();
                let expect_digest = cand.uid_digest.clone().unwrap_or_default();
                let ok_now = backend
                    .equipment_summary()
                    .ok()
                    .flatten()
                    .and_then(|es| {
                        es.slots
                            .into_iter()
                            .find(|s| s.slot_value == cand.equip_slot_id as i32)
                    })
                    .is_some_and(|s| match (&expect_uid, &s.uid) {
                        (Some(w), Some(g)) => w == g,
                        _ => false,
                    });
                if ok_now {
                    m.state.deep.equip_index += 1;
                    return;
                }
                m.state.deep.pending_native = Some(PendingNative {
                    action_label: "单件换装".to_owned(),
                    sent_ms: now.ms,
                    deadline_ms: native_deadline_ms(
                        &NativeAction::EquipItem {
                            equip_slot_id: cand.equip_slot_id,
                            src_index: src_idx,
                        },
                        now.ms,
                    ),
                    kind_tag: "equip_item".to_owned(),
                    param_summary: format!("slot={}", cand.equip_slot_id),
                    target: PendingTarget::Equip {
                        equip_slot_id: cand.equip_slot_id,
                        src_index: src_idx,
                        expected_uid_digest: expect_digest,
                        old_uid_digest: cand.old_uid_digest.clone(),
                        expected_uid: expect_uid,
                    },
                });
                return;
            }
            BulkOutcome::Refused | BulkOutcome::NoOp => {
                // 源格状态已变化等：跳过该候选继续下一候选。
                m.state.deep.equip_index += 1;
                return;
            }
            BulkOutcome::Unknown | BulkOutcome::Failed | BulkOutcome::NotStarted => {
                let receipt = if res.receipt.is_empty() {
                    "无".to_owned()
                } else {
                    res.receipt.clone()
                };
                pause(
                    m,
                    format!("换装失败或结果未知，请检查角色装备与背包（回执编号 {receipt}）"),
                    now,
                    report,
                );
                return;
            }
        }
    }
    // 兜底推进到第 4 步。
    advance_town_step(m, 4);
}

fn step_finish_town(
    m: &mut Machine,
    _backend: &mut dyn ManagedBackend,
    obs: &Observation,
    now: &Now,
    report: &mut Report,
) {
    let ds = m.settings.deep.clone();
    // 从城镇整理后即将开始新一轮入图（非原地复活继续）→ 重置本图死亡计数。
    m.state.deep.deaths_in_map = 0;
    if (m.settings.deep.stop_after_return_town && m.state.deep.map_started_ms.is_some())
        || m.state.deep.stop_after_town_intent
        || matches!(
            m.state.deep.settle_intent_after_town,
            Some(TownAfterIntent::StopAfterSort)
        )
    {
        m.state.deep.stop_after_town_intent = false;
        m.state.deep.pending_native = None;
        m.stop(
            StopOutcome::ReturnedToTown,
            RoundOutcome::Stopped,
            "已回城并完成整理后停止".to_owned(),
            now,
            report,
        );
        return;
    }

    let intent = m.state.deep.settle_intent_after_town.clone();
    match intent {
        Some(TownAfterIntent::ReenterMythic { map_id, tier }) => {
            m.state.deep.settle_intent_after_town = Some(TownAfterIntent::EnterTarget);
            m.state.deep.pending_enter_map_id = Some(map_id.clone());
            m.state.deep.pending_enter_tier = tier;
            m.state.deep.mythic_target_tier = tier;
            m.state.deep.stabilize_mythic_tier = Some(tier as i32);
            m.state.deep.enter_map_issued = false;
            m.state.deep.entering_from_priority = false;
            m.set(Status::EnteringMap, now, report);
        }
        Some(TownAfterIntent::ContinueSameMap) => {
            // 观星未命中切图：改刷指定地图（仅普通图；未知地图回退重进当前图）。
            if let Some(id) = m.state.deep.observe_next_map.take() {
                let tier = obs
                    .maps
                    .iter()
                    .find(|mp| mp.map_id == id && mp.map_type == "Mythic")
                    .map(|_| m.state.deep.mythic_target_tier.max(ds.mythic_start_tier))
                    .unwrap_or(0);
                m.state.deep.settle_intent_after_town = Some(TownAfterIntent::EnterTarget);
                m.state.deep.pending_enter_map_id = Some(id);
                m.state.deep.pending_enter_tier = tier;
                m.state.deep.enter_map_issued = false;
                m.state.deep.entering_from_priority = false;
                m.set(Status::EnteringMap, now, report);
                return;
            }
            if let Some(cur_id) = m.state.deep.current_map_id.clone() {
                let tier = obs
                    .maps
                    .iter()
                    .find(|mp| mp.map_id == cur_id && mp.map_type == "Mythic")
                    .map(|_| m.state.deep.mythic_target_tier.max(ds.mythic_start_tier))
                    .unwrap_or(0);
                m.state.deep.settle_intent_after_town = Some(TownAfterIntent::EnterTarget);
                m.state.deep.pending_enter_map_id = Some(cur_id);
                m.state.deep.pending_enter_tier = tier;
                m.state.deep.enter_map_issued = false;
                m.set(Status::EnteringMap, now, report);
                return;
            }
            choose_and_queue(m, obs, now, report);
        }
        _ => choose_and_queue(m, obs, now, report),
    }
}

fn choose_and_queue(m: &mut Machine, obs: &Observation, now: &Now, report: &mut Report) {
    m.state.deep.observe_next_map = None;
    match choose_next_target(&m.settings.deep, obs, &m.state.deep, now.ms) {
        TargetDecision::DifficultyStep { difficulty, label } => {
            let cur_v = obs
                .status
                .selected_difficulty
                .as_ref()
                .and_then(|name| obs.world_difficulties.iter().find(|(n, _)| n == name))
                .map(|(_, v)| *v as u32);
            m.state.deep.difficulty_switch_back_to = cur_v;
            m.state.deep.diff_target_diff = Some(difficulty);
            m.state.deep.pending_enter_map_id = None;
            m.state.deep.enter_map_issued = false;
            m.state.deep.pending_after_diff_map = m.settings.deep.primary_map_id_nonempty();
            m.set(Status::EnteringMap, now, report);
            report.note("difficulty_step", format!("跨难度推进：切换到 {label}"));
        }
        TargetDecision::Target {
            map_id,
            mythic_tier,
            from_priority,
            ..
        } => {
            // 若配置了优先策略但本次回退基础策略且当前不在冷却期，写入 10 分钟冷却。
            if m.settings.deep.priority != FarmPriority::None
                && from_priority.is_none()
                && now.ms >= m.state.deep.priority_cooldown_until_ms
            {
                m.state.deep.priority_cooldown_until_ms =
                    now.ms.saturating_add(PRIORITY_RETRY_COOLDOWN_MS);
            }
            m.state.deep.pending_enter_map_id = Some(map_id);
            m.state.deep.pending_enter_tier = mythic_tier;
            m.state.deep.mythic_target_tier = mythic_tier;
            m.state.deep.stabilize_mythic_tier = (mythic_tier > 0).then_some(mythic_tier as i32);
            m.state.deep.entering_from_priority = from_priority.is_some();
            m.state.deep.enter_map_issued = false;
            m.state.deep.unclaimed_retries = 0;
            m.set(Status::EnteringMap, now, report);
        }
        TargetDecision::NoTarget(reason) => pause(m, reason, now, report),
    }
}

trait PrimaryMapExt {
    fn primary_map_id_nonempty(&self) -> Option<String>;
}

impl PrimaryMapExt for crate::deep::settings::DeepSettings {
    fn primary_map_id_nonempty(&self) -> Option<String> {
        (!self.primary_map_id.is_empty()).then(|| self.primary_map_id.clone())
    }
}

fn step_legacy_awaiting(
    m: &mut Machine,
    _backend: &mut dyn ManagedBackend,
    obs: &Observation,
    now: &Now,
    report: &mut Report,
) {
    let commit_sig = m
        .state
        .round
        .as_ref()
        .and_then(|r| r.commit.as_ref())
        .map(|c| c.signature.clone());
    let since_ms = m
        .state
        .round
        .as_ref()
        .and_then(|r| r.commit.as_ref())
        .map_or(now.ms, |c| c.since_ms);
    let changed = match (&commit_sig, inventory(obs).ok()) {
        (Some(sig), Some(inv_c)) => inventory_signature(inv_c) != *sig,
        _ => false,
    };
    if changed {
        m.state.deep.legacy_awaiting = false;
        if let Some(b) = &mut m.state.deep.bucket {
            b.phase = super::types::BucketPhase::Unlocking;
            b.manual_completed = true;
            b.step_index = 0;
            b.unlock_fails = 0;
        }
        m.set(Status::UnlockingBatch, now, report);
        return;
    }
    let timeout_ms = u64::from(m.settings.await_timeout_minutes).saturating_mul(60_000);
    if now.ms.saturating_sub(since_ms) >= timeout_ms {
        pause(
            m,
            "等待用户在游戏中按批量按钮超时，已暂停（临时锁保留在轮次记录中供核对）".to_owned(),
            now,
            report,
        );
    }
}

fn step_reconnecting(
    m: &mut Machine,
    backend: &mut dyn ManagedBackend,
    obs: &Observation,
    now: &Now,
    report: &mut Report,
) {
    let Some(mode_str) = m
        .settings
        .deep
        .reconnect_mode
        .clone()
        .filter(|s| matches!(s.as_str(), "Local" | "Online"))
    else {
        pause(
            m,
            "自动重连 reconnect_mode 无效，已暂停".to_owned(),
            now,
            report,
        );
        return;
    };
    let Some(slot_index) = m.settings.deep.reconnect_slot_index.filter(|v| *v < 16) else {
        pause(
            m,
            "自动重连 reconnect_slot_index 无效，已暂停".to_owned(),
            now,
            report,
        );
        return;
    };

    // 防误登核验。
    if let Some(prev) = m.state.deep.last_character_mode.as_deref()
        && prev != mode_str
    {
        pause(
            m,
            format!(
                "当前角色模式（{prev}）与配置的断线重连模式（{mode_str}）不一致，已停止自动重连以防误登"
            ),
            now,
            report,
        );
        return;
    }

    if obs.status.game_state.as_deref() == Some(PLAYING_STATE) {
        // 已进入游戏：核对角色模式并做 2 次稳定采样。
        if character_mode_name(obs) != Some(mode_str.as_str()) {
            pause(
                m,
                "重连后角色模式与配置不一致，已停止托管以防误登".to_owned(),
                now,
                report,
            );
            return;
        }
        let key = format!(
            "{:?}|{:?}|{:?}",
            obs.status.area,
            obs.status.selected_difficulty,
            character_mode_name(obs)
        );
        if m.state.deep.last_stability_key.as_deref() == Some(key.as_str())
            && now.ms.saturating_sub(m.state.deep.last_stable_sample_ms) >= STABILIZE_INTERVAL_MS
        {
            m.state.deep.stable_count = m.state.deep.stable_count.saturating_add(1);
        } else {
            m.state.deep.stable_count = 1;
        }
        m.state.deep.last_stability_key = Some(key);
        m.state.deep.last_stable_sample_ms = now.ms;
        if m.state.deep.stable_count >= 2 {
            m.state.deep.reconnect_attempts = 0;
            m.state.deep.next_reconnect_ms = 0;
            m.state.deep.reconnect_first_ms = None;
            m.state.deep.stable_count = 0;
            m.state.deep.last_stability_key = None;
            m.state.deep.pending_native = None;
            m.set(Status::Checking, now, report);
            report.note(
                "reconnect_ok",
                "断线重连成功，已重新进入游戏角色，重新稳定确认".to_owned(),
            );
        }
        return;
    }

    // 尚未进入游戏（仍在主菜单）。
    m.state.deep.stable_count = 0;
    m.state.deep.last_stability_key = None;
    if m.state.deep.pending_native.is_some() {
        return; // step_pending 在 tick_deep 中已处理回读与超时。
    }

    if m.state.deep.reconnect_attempts >= m.settings.deep.max_reconnect_attempts {
        pause(
            m,
            format!(
                "断线自动重连已达最大尝试次数（{} 次），请手动确认游戏后恢复托管",
                m.settings.deep.max_reconnect_attempts
            ),
            now,
            report,
        );
        return;
    }

    // 在线连接门禁：cloud_session_ready 为 true、无未决云请求、非保存忙。
    if mode_str == "Online" {
        let ready = obs.status.cloud_session_ready == Some(true)
            && obs.status.cloud_pending != Some(true)
            && !obs.save.as_ref().ok().is_none_or(|s| s.saving);
        if !ready {
            let first = m.state.deep.reconnect_first_ms.get_or_insert(now.ms);
            let grace = u64::from(m.settings.deep.return_town_timeout_seconds) * 1000;
            if now.ms.saturating_sub(*first) >= grace {
                register_reconnect_fail(m, now);
            }
            return;
        }
    }

    if now.ms < m.state.deep.next_reconnect_ms {
        return;
    }

    let Some(mode_val) = obs
        .character_modes
        .iter()
        .find(|(n, _)| n == &mode_str)
        .and_then(|(_, v)| i32::try_from(*v).ok())
    else {
        pause(
            m,
            format!("CharacterMode 常量表缺少 {mode_str}，无法重连"),
            now,
            report,
        );
        return;
    };

    let action = NativeAction::ReconnectSlot {
        mode: mode_val,
        slot_index,
    };
    let Some(res) = dispatch_once(m, backend, obs, action.clone(), None, now, report) else {
        return;
    };
    match res.outcome {
        BulkOutcome::Refused
            if matches!(
                res.refusal_kind.as_deref(),
                Some("item_not_found" | "unknown_command")
            ) =>
        {
            pause(
                m,
                "配置的角色槽位不存在或重连命令不支持，请核对断线重连角色序号",
                now,
                report,
            );
        }
        BulkOutcome::Ok | BulkOutcome::NoOp => {
            m.state.deep.pending_native = Some(PendingNative {
                action_label: "加载角色槽位".to_owned(),
                sent_ms: now.ms,
                deadline_ms: native_deadline_ms(&action, now.ms),
                kind_tag: "reconnect_slot".to_owned(),
                param_summary: format!("mode={mode_str},slot={slot_index}"),
                target: PendingTarget::Reconnect {
                    mode: mode_val,
                    slot_index,
                },
            });
            m.state.deep.reconnect_first_ms = Some(now.ms);
        }
        _ => {
            register_reconnect_fail(m, now);
        }
    }
}
