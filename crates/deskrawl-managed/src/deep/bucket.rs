//! 品质分桶桶执行器与旧 `make_plan` 单批量执行器（`docs/m13-spec.md` 7.4.B 与 7.5 第 4 步）。
//!
//! 每个 `tick` 至多调用一次 `set_lock` 或一次 `perform`；只把本桶真正新写入的锁记录进 `round.locked`
//! （已锁定物品记 `AlreadyLocked` 不进 `round.locked`），清理阶段只解 `round.locked` 中的记录，
//! 绝不解除用户原本手动锁定的物品。

use deskrawl_core::EnumKind;

use crate::backend::{
    BulkMode, BulkOutcome, BulkRequest, LockOutcome, LockRequest, ManagedBackend, Now,
};
use crate::machine::{Machine, Report, Status};
use crate::plan::{Plan, StepOutcome, inventory, inventory_signature, make_plan};
use crate::protection::{action_requires_protection, unprotected_hard_items};
use crate::round::{Commit, LockRecord, Note, Round, RoundOutcome};
use crate::settings::{BulkAction, MAX_LOCKS_PER_ROUND};

use super::disposition::{DEEP_BUCKET_MAX_LOCKS, make_disposition_plan, unlocked_outside_affected};
use super::settings::DispositionAction;
use super::types::{BucketPhase, BucketRuntime};

/// 桶阶段推进一步的结果（交给外层 `TownNativePrep` 决定继续/进入第 5 步/暂停）。
#[derive(Debug)]
pub(crate) enum BucketStep {
    /// 继续工作（留在当前状态，下一 tick 推进）。
    Working,
    /// 第 4 步全部完成，进入第 5 步完成裁决。
    AdvanceStep,
    /// 暂停托管（附中文原因）。
    Pause(String),
}

fn bulk_action_of(d: DispositionAction) -> BulkAction {
    match d {
        DispositionAction::Keep => BulkAction::Deposit,
        DispositionAction::Sell => BulkAction::Sell,
        DispositionAction::Salvage => BulkAction::Salvage,
        DispositionAction::Deposit => BulkAction::Deposit,
    }
}

/// 驱动 `TownNativePrep` 第 4 步（品质分桶或旧 `make_plan` 单批量流程）。
pub(crate) fn step_disposition(
    m: &mut Machine,
    obs: &crate::backend::Observation,
    backend: &mut dyn ManagedBackend,
    now: &Now,
    report: &mut Report,
) -> BucketStep {
    let legacy = !m.settings.deep.disposition.enabled;
    if m.state.deep.bucket.is_none() {
        if legacy {
            if m.state.deep.dispo_initialized {
                // 上一轮旧批量已结束并复位标记，直接进第 5 步。
                m.state.deep.dispo_initialized = false;
                return BucketStep::AdvanceStep;
            }
            let action = m.settings.action;
            let rarity = m.settings.salvage_rarity.clone();
            let button = backend.button_label(action, rarity.as_deref());
            let names = |asset: &str| backend.item_name(asset);
            let plan_res = make_plan(
                obs,
                &m.settings,
                MAX_LOCKS_PER_ROUND,
                &now.text,
                &names,
                button,
            );
            let plan = match plan_res {
                Ok(p) => p,
                Err(e) => return BucketStep::Pause(format!("生成批量计划失败：{e}")),
            };
            if plan.affected.is_empty() {
                m.state.deep.dispo_initialized = true;
                m.state.round = None;
                return BucketStep::AdvanceStep;
            }
            m.state.deep.dispo_initialized = true;
            if let Err(e) =
                init_round_and_bucket(m, backend, plan, "legacy".to_owned(), action, true, now)
            {
                return BucketStep::Pause(e);
            }
            return run_current_bucket(m, obs, backend, now, report);
        }

        // 品质分桶：初始化桶队列。
        if !m.state.deep.dispo_initialized {
            let d = m.settings.deep.disposition;
            let deposit_only = matches!(
                d.overflow_policy,
                crate::deep::settings::OverflowPolicy::DepositOnly
            );
            let mut buckets = Vec::new();
            for name in ["Common", "Uncommon", "Rare", "Legendary", "Divine"] {
                let act = d.action_for(name);
                if matches!(act, DispositionAction::Keep) {
                    continue;
                }
                if deposit_only && !matches!(act, DispositionAction::Deposit) {
                    continue;
                }
                buckets.push(name.to_owned());
            }
            m.state.deep.dispo_buckets = buckets;
            m.state.deep.dispo_index = 0;
            m.state.deep.dispo_initialized = true;
        }

        // 跳过无目标物品的桶（纯计算循环，不写任何锁），最多遍历剩余桶数 + 1 次。
        let total = m.state.deep.dispo_buckets.len();
        for _ in 0..=total {
            if m.state.deep.dispo_index >= m.state.deep.dispo_buckets.len() {
                m.state.deep.dispo_initialized = false;
                m.state.round = None;
                return BucketStep::AdvanceStep;
            }
            let rarity_name = m.state.deep.dispo_buckets[m.state.deep.dispo_index].clone();
            let act = bulk_action_of(m.settings.deep.disposition.action_for(&rarity_name));
            // 加锁前检查自动执行前提，避免加了半批锁却不能执行。
            if !m.settings.auto_execute {
                return BucketStep::Pause(
                    "按品质分桶自动处置需要开启 auto_execute（自动执行），未开始加锁".to_owned(),
                );
            }
            if let Some(w) = &obs.write_refusal {
                return BucketStep::Pause(format!("当前环境不允许写入锁定：{w}"));
            }
            if !backend.drag_confirmed() {
                return BucketStep::Pause(
                    "自动处置前需要先在界面确认“没有在拖拽物品”，未开始加锁".to_owned(),
                );
            }
            let names = |asset: &str| backend.item_name(asset);
            let plan_res = make_disposition_plan(
                obs,
                act,
                &rarity_name,
                DEEP_BUCKET_MAX_LOCKS,
                &now.text,
                &names,
            );
            let plan = match plan_res {
                Ok(p) => p,
                Err(e) => return BucketStep::Pause(e),
            };
            if plan.affected.is_empty() {
                m.state.deep.dispo_index += 1;
                continue;
            }
            if let Err(e) = init_round_and_bucket(m, backend, plan, rarity_name, act, false, now) {
                return BucketStep::Pause(e);
            }
            return run_current_bucket(m, obs, backend, now, report);
        }
        // 防御兜底（循环上界内必返回）。
        m.state.deep.dispo_initialized = false;
        BucketStep::AdvanceStep
    } else {
        run_current_bucket(m, obs, backend, now, report)
    }
}

fn init_round_and_bucket(
    m: &mut Machine,
    backend: &mut dyn ManagedBackend,
    plan: Plan,
    rarity_name: String,
    action: BulkAction,
    legacy_plan: bool,
    now: &Now,
) -> Result<(), String> {
    let id = backend
        .new_round_id()
        .map_err(|e| format!("分配轮次 ID 失败：{e}"))?;
    let number = m.state.rounds.saturating_add(1);
    m.state.rounds = number;
    let mut round = Round::new(id, number, &now.text);
    round.plan = Some(plan);
    m.state.round = Some(round);
    m.state.deep.bucket = Some(BucketRuntime {
        rarity_name,
        action,
        phase: BucketPhase::Locking,
        step_index: 0,
        unlock_fails: 0,
        notes: Vec::new(),
        fail_after_unlock: None,
        last_result: None,
        legacy_plan,
        manual_completed: false,
        manual_since_ms: 0,
    });
    m.state.status = Status::TownNativePrep;
    let _ = now;
    Ok(())
}

fn run_current_bucket(
    m: &mut Machine,
    obs: &crate::backend::Observation,
    backend: &mut dyn ManagedBackend,
    now: &Now,
    report: &mut Report,
) -> BucketStep {
    let phase = m.state.deep.bucket.as_ref().map(|b| b.phase);
    match phase {
        None => BucketStep::Working,
        Some(BucketPhase::Locking) => step_locking(m, obs, backend, now),
        Some(BucketPhase::CheckingExposed) => step_checking_exposed(m, obs, now),
        Some(BucketPhase::Performing) => step_performing(m, obs, backend, now, report),
        Some(BucketPhase::Unlocking) => step_unlocking(m, obs, backend, now, report),
    }
}

fn step_locking(
    m: &mut Machine,
    obs: &crate::backend::Observation,
    backend: &mut dyn ManagedBackend,
    now: &Now,
) -> BucketStep {
    let Some(step_idx) = m.state.deep.bucket.as_ref().map(|b| b.step_index) else {
        return BucketStep::Working;
    };
    let step_info = m
        .state
        .round
        .as_ref()
        .and_then(|r| r.plan.as_ref())
        .and_then(|p| p.locks.get(step_idx))
        .map(|ls| (ls.item.clone(), ls.unknown));

    let Some((item_ref, _)) = step_info else {
        if let Some(b) = &mut m.state.deep.bucket {
            b.phase = BucketPhase::CheckingExposed;
        }
        return BucketStep::Working;
    };

    // 已不在原格或已被用户锁定则不发写入（AlreadyLocked 不记入 round.locked）。
    let slot_status = inventory(obs).ok().and_then(|c| {
        c.slots.iter().find(|s| s.index == item_ref.index).map(|s| {
            let same = item_ref.same_as(s);
            (same, s.is_locked())
        })
    });
    match slot_status {
        Some((true, false)) => {}
        Some((true, true)) => {
            if let Some(r) = &mut m.state.round
                && let Some(ls) = r.plan.as_mut().and_then(|p| p.locks.get_mut(step_idx))
            {
                ls.outcome = StepOutcome::AlreadyLocked;
            }
            if let Some(b) = &mut m.state.deep.bucket {
                b.step_index += 1;
            }
            return BucketStep::Working;
        }
        _ => {
            // 目标已变化或消失：进入清理并暂停，不在不确定状态下继续提交。
            if let Some(r) = &mut m.state.round
                && let Some(ls) = r.plan.as_mut().and_then(|p| p.locks.get_mut(step_idx))
            {
                ls.outcome = StepOutcome::Changed;
            }
            if let Some(b) = &mut m.state.deep.bucket {
                b.fail_after_unlock =
                    Some("加锁过程中目标格子内容变化，已取消本桶并清理临时锁".to_owned());
                b.phase = BucketPhase::Unlocking;
                b.step_index = 0;
                b.unlock_fails = 0;
            }
            return BucketStep::Working;
        }
    }

    let req = LockRequest {
        round_id: m
            .state
            .round
            .as_ref()
            .map(|r| r.id.clone())
            .unwrap_or_default(),
        index: item_ref.index,
        uid_digest: item_ref.uid_digest.clone(),
        value: true,
    };
    let res = backend.set_lock(&req);
    match res {
        Ok(lr) => {
            if let Some(r) = &mut m.state.round
                && let Some(ls) = r.plan.as_mut().and_then(|p| p.locks.get_mut(step_idx))
            {
                ls.outcome = match lr.outcome {
                    LockOutcome::Written => StepOutcome::Locked,
                    LockOutcome::NoOp => StepOutcome::AlreadyLocked,
                    LockOutcome::Refused => StepOutcome::Refused,
                    LockOutcome::Failed | LockOutcome::RolledBack => StepOutcome::Failed,
                };
                ls.receipt = lr.receipt.clone();
            }
            match lr.outcome {
                LockOutcome::Written => {
                    if let Some(r) = &mut m.state.round {
                        r.locked.push(LockRecord {
                            item: item_ref,
                            receipt: lr.receipt,
                            at: now.text.clone(),
                        });
                    }
                    if let Some(b) = &mut m.state.deep.bucket {
                        b.step_index += 1;
                    }
                }
                LockOutcome::NoOp => {
                    if let Some(b) = &mut m.state.deep.bucket {
                        b.step_index += 1;
                    }
                }
                _ => {
                    if let Some(b) = &mut m.state.deep.bucket {
                        b.fail_after_unlock = Some(format!(
                            "临时锁定失败（{}），已取消本桶并清理已加临时锁",
                            lr.detail.unwrap_or_else(|| "未知原因".to_owned())
                        ));
                        b.phase = BucketPhase::Unlocking;
                        b.step_index = 0;
                        b.unlock_fails = 0;
                    }
                }
            }
        }
        Err(e) => {
            if let Some(b) = &mut m.state.deep.bucket {
                b.fail_after_unlock =
                    Some(format!("临时锁定调用失败：{e}，已取消本桶并清理临时锁"));
                b.phase = BucketPhase::Unlocking;
                b.step_index = 0;
                b.unlock_fails = 0;
            }
        }
    }
    BucketStep::Working
}

fn step_checking_exposed(
    m: &mut Machine,
    obs: &crate::backend::Observation,
    now: &Now,
) -> BucketStep {
    let mut fail_reason = None;
    let legacy = m.state.deep.bucket.as_ref().is_some_and(|b| b.legacy_plan);
    let mut commit_info = None;

    if let Some(r) = &m.state.round
        && let Some(plan) = &r.plan
    {
        let inv = inventory(obs);
        match inv {
            Err(e) => fail_reason = Some(format!("提交前无法读取背包：{e}")),
            Ok(inv_c) => {
                let exposed = if legacy {
                    Vec::new()
                } else {
                    unlocked_outside_affected(inv_c, &plan.affected)
                };
                if !exposed.is_empty() {
                    fail_reason = Some(format!(
                        "提交前发现 {} 个非本桶物品未锁定（白名单外暴露检查），已取消本桶提交",
                        exposed.len()
                    ));
                } else {
                    let rar_val =
                        if action_requires_protection(plan.action) {
                            m.state.deep.bucket.as_ref().and_then(|b| {
                                obs.catalog.value_of(EnumKind::Rarity, &b.rarity_name)
                            })
                        } else {
                            None
                        };
                    let hard_open = unprotected_hard_items(
                        inv_c,
                        plan.action,
                        rar_val.or_else(|| {
                            plan.rarity
                                .as_ref()
                                .and_then(|n| obs.catalog.value_of(EnumKind::Rarity, n))
                        }),
                        &obs.catalog,
                        obs.item_catalog.as_ref(),
                    );
                    if !hard_open.is_empty() {
                        fail_reason = Some("提交前硬保护物品未锁定，已取消本桶提交".to_owned());
                    } else if inventory_signature(inv_c) != plan.plan_signature {
                        fail_reason = Some("加锁期间背包内容发生变化，已取消本桶提交".to_owned());
                    } else {
                        let affected_n = u32::try_from(plan.affected.len()).unwrap_or(u32::MAX);
                        commit_info = Some((
                            plan.button.clone(),
                            plan.action,
                            plan.plan_signature.clone(),
                            affected_n,
                        ));
                    }
                }
            }
        }
    }

    if let Some(b) = &mut m.state.deep.bucket {
        if let Some(reason) = fail_reason {
            b.fail_after_unlock = Some(reason);
            b.phase = BucketPhase::Unlocking;
            b.step_index = 0;
            b.unlock_fails = 0;
        } else {
            b.phase = BucketPhase::Performing;
            if let (Some(r), Some((button, action, sig, affected))) =
                (&mut m.state.round, commit_info)
            {
                r.commit = Some(Commit {
                    at: now.text.clone(),
                    since_ms: now.ms,
                    signature: sig,
                    button,
                    action,
                    affected,
                    auto: true,
                    manual: None,
                });
            }
        }
    }
    BucketStep::Working
}

fn step_performing(
    m: &mut Machine,
    obs: &crate::backend::Observation,
    backend: &mut dyn ManagedBackend,
    now: &Now,
    _report: &mut Report,
) -> BucketStep {
    // 人工旧批量模式：不走执行器，切到 AwaitingUser 等用户在游戏中按按钮。
    let legacy_manual =
        m.state.deep.bucket.as_ref().is_some_and(|b| b.legacy_plan) && !m.settings.auto_execute;

    if legacy_manual {
        if let Some(b) = &mut m.state.deep.bucket {
            b.phase = BucketPhase::Unlocking;
            b.manual_since_ms = now.ms;
        }
        if let Some(r) = &mut m.state.round
            && let Some(c) = &mut r.commit
        {
            c.auto = false;
        }
        m.state.deep.legacy_awaiting = true;
        m.set(Status::AwaitingUser, now, _report);
        return BucketStep::Working;
    }

    let req = m.state.round.as_ref().and_then(|r| {
        r.plan.as_ref().map(|p| BulkRequest {
            round_id: r.id.clone(),
            action: p.action,
            rarity: p.rarity.clone(),
            mode: BulkMode::Apply,
            expected_signature: p.plan_signature.clone(),
        })
    });

    let Some(req) = req else {
        if let Some(b) = &mut m.state.deep.bucket {
            b.fail_after_unlock = Some("缺少批量执行计划，已取消并清理临时锁".to_owned());
            b.phase = BucketPhase::Unlocking;
        }
        return BucketStep::Working;
    };

    match backend.perform(&req) {
        Ok(res) => {
            if let Some(r) = &mut m.state.round {
                r.bulk.push(crate::bulk::BulkAttempt::from_result(
                    &now.text,
                    req.action,
                    req.rarity.clone(),
                    BulkMode::Apply,
                    &res,
                ));
            }
            if let Some(b) = &mut m.state.deep.bucket {
                if res.outcome == BulkOutcome::Unknown {
                    b.fail_after_unlock = Some(
                        "批量执行结果未知（Unknown），已停止后续自动操作并清理临时锁，请进游戏检查背包与装备".to_owned(),
                    );
                }
                b.last_result = Some(res);
                b.phase = BucketPhase::Unlocking;
                b.step_index = 0;
                b.unlock_fails = 0;
            }
        }
        Err(e) => {
            if let Some(r) = &mut m.state.round {
                r.bulk.push(crate::bulk::BulkAttempt::from_error(
                    &now.text,
                    req.action,
                    req.rarity.clone(),
                    BulkMode::Apply,
                    e.to_string(),
                ));
            }
            if let Some(b) = &mut m.state.deep.bucket {
                b.fail_after_unlock = Some(format!("批量执行返回错误：{e}，已清理临时锁"));
                b.phase = BucketPhase::Unlocking;
                b.step_index = 0;
                b.unlock_fails = 0;
            }
        }
    }
    let _ = obs;
    BucketStep::Working
}

fn step_unlocking(
    m: &mut Machine,
    obs: &crate::backend::Observation,
    backend: &mut dyn ManagedBackend,
    now: &Now,
    report: &mut Report,
) -> BucketStep {
    // 人工旧批量的等待阶段在 `machine.rs` 的 `step_legacy_awaiting` 处理；此处只处理清理。
    m.state.status = if m.state.deep.legacy_awaiting {
        Status::AwaitingUser
    } else {
        Status::UnlockingBatch
    };

    let round_id = m
        .state
        .round
        .as_ref()
        .map(|r| r.id.clone())
        .unwrap_or_default();
    let locked_len = m.state.round.as_ref().map_or(0, |r| r.locked.len());
    let mut idx = m.state.deep.bucket.as_ref().map_or(0, |b| b.step_index);

    // 跳过无需写入的项（格子已不在原位或已未锁定），循环有界于 locked_len。
    for _ in 0..=locked_len {
        if idx >= locked_len {
            break;
        }
        let item_ref = m
            .state
            .round
            .as_ref()
            .and_then(|r| r.locked.get(idx))
            .map(|lr| lr.item.clone());
        let Some(item_ref) = item_ref else {
            idx += 1;
            continue;
        };
        let need_write = match inventory(obs) {
            Ok(inv_c) => inv_c
                .slots
                .iter()
                .find(|s| s.index == item_ref.index)
                .filter(|s| item_ref.same_as(s))
                .is_some_and(|s| s.is_locked()),
            Err(_) => true, // 读不出背包时尝试按 uid_digest 发一次解锁请求（后端自行校验身份）。
        };
        if !need_write {
            idx += 1;
            if let Some(b) = &mut m.state.deep.bucket {
                b.step_index = idx;
                b.unlock_fails = 0;
            }
            continue;
        }

        let req = LockRequest {
            round_id: round_id.clone(),
            index: item_ref.index,
            uid_digest: item_ref.uid_digest.clone(),
            value: false,
        };
        let res = backend.set_lock(&req);
        let failed = match &res {
            Ok(lr) => !matches!(lr.outcome, LockOutcome::Written | LockOutcome::NoOp),
            Err(_) => true,
        };
        if failed {
            let tries = m
                .state
                .deep
                .bucket
                .as_ref()
                .map_or(0, |b| b.unlock_fails)
                .saturating_add(1);
            if let Some(b) = &mut m.state.deep.bucket {
                b.unlock_fails = tries;
            }
            if tries < 3 {
                // 本 tick 已调用 1 次 set_lock，重试也放到后续 tick（保持每 tick 最多 1 次写）。
                return BucketStep::Working;
            }
            let warn = format!(
                "背包第 {} 格临时锁解锁连续失败，已跳过并继续清理其余临时锁",
                item_ref.index + 1
            );
            if let Some(b) = &mut m.state.deep.bucket {
                b.notes.push(warn.clone());
            }
            if let Some(r) = &mut m.state.round {
                r.pauses.push(Note {
                    at: now.text.clone(),
                    reason: warn,
                });
            }
        }
        idx += 1;
        if let Some(b) = &mut m.state.deep.bucket {
            b.step_index = idx;
            b.unlock_fails = 0;
        }
        return BucketStep::Working;
    }

    // 本桶所有 round.locked 清理完成：结算桶结果并决定推进或暂停。
    finish_bucket(m, obs, now, report)
}

fn finish_bucket(
    m: &mut Machine,
    obs: &crate::backend::Observation,
    now: &Now,
    report: &mut Report,
) -> BucketStep {
    let Some(b) = m.state.deep.bucket.take() else {
        return BucketStep::Working;
    };
    let manual_completed = b.manual_completed;
    let fail_reason = b.fail_after_unlock.clone();
    let legacy_plan = b.legacy_plan;
    let action = b.action;
    let notes = b.notes.clone();

    // 人工完成的旧批量不需要批量执行结果；其他情况依据 last_result / affected 留存判断满仓或 0 件处理。
    let mut pause_msg: Option<String> = None;
    let mut skip_note: Option<String> = None;
    let advance_step_after = legacy_plan;

    if let Some(reason) = fail_reason {
        pause_msg = Some(reason);
    } else if manual_completed {
        if let Some(r) = &mut m.state.round {
            r.outcome = Some(RoundOutcome::Completed);
            r.finished_at = Some(now.text.clone());
        }
    } else {
        // 检查 affected 留存与批量返回件数。
        let affected_count = m
            .state
            .round
            .as_ref()
            .and_then(|r| r.plan.as_ref())
            .map_or(0, |p| p.affected.len());
        let remaining_affected = inventory(obs)
            .ok()
            .map(|inv_c| {
                m.state
                    .round
                    .as_ref()
                    .and_then(|r| r.plan.as_ref())
                    .map(|p| {
                        p.affected
                            .iter()
                            .filter(|a| {
                                inv_c
                                    .slots
                                    .iter()
                                    .any(|s| a.index == s.index && a.same_as(s))
                            })
                            .count()
                    })
                    .unwrap_or(0)
            })
            .unwrap_or(0);

        let zero_processed = match &b.last_result {
            Some(res) => match &res.returned {
                Some((n, _)) => *n <= 0 && remaining_affected == affected_count,
                None => remaining_affected == affected_count,
            },
            None => true,
        };

        if let Some(r) = &mut m.state.round {
            r.outcome = Some(
                if b.last_result.as_ref().is_some_and(|res| {
                    res.outcome == BulkOutcome::Refused || res.outcome == BulkOutcome::Failed
                }) {
                    RoundOutcome::Stopped
                } else {
                    RoundOutcome::Completed
                },
            );
            r.finished_at = Some(now.text.clone());
        }

        if affected_count > 0 && zero_processed {
            match action {
                BulkAction::Deposit => {
                    pause_msg = Some(
                        "仓库或背包已满，本桶存入 0 件，按满仓策略暂停托管（请先清理仓库或背包后再继续）"
                            .to_owned(),
                    );
                }
                BulkAction::Sell => {
                    skip_note = Some(
                        "出售桶 0 件售出：请检查商人面板该品质开关是否打开（已跳过该桶继续）"
                            .to_owned(),
                    );
                }
                BulkAction::Salvage => {
                    skip_note = Some(
                        "分解桶 0 件分解：可能受分解面板或物品保护限制（已跳过该桶继续）"
                            .to_owned(),
                    );
                }
            }
        } else if let Some(res) = &b.last_result
            && matches!(
                res.outcome,
                BulkOutcome::Refused | BulkOutcome::Failed | BulkOutcome::NotStarted
            )
        {
            pause_msg = Some(format!(
                "批量执行未成功（{}），已清理临时锁并暂停",
                res.detail
                    .clone()
                    .unwrap_or_else(|| res.outcome.name().to_owned())
            ));
        }
    }

    if !notes.is_empty() {
        for n in &notes {
            report.note("bucket_note", n.clone());
        }
    }
    if let Some(msg) = &pause_msg {
        if let Some(r) = &mut m.state.round {
            r.outcome = Some(RoundOutcome::Stopped);
            r.finished_at = Some(now.text.clone());
        }
        m.emit_receipt(now, report);
        m.state.deep.dispo_initialized = false;
        return BucketStep::Pause(msg.clone());
    }

    m.emit_receipt(now, report);
    if let Some(note) = skip_note {
        report.note("bucket_skipped", note);
    }

    if advance_step_after {
        m.state.deep.dispo_initialized = false;
        m.state.deep.bucket = None;
        return BucketStep::AdvanceStep;
    }

    m.state.deep.dispo_index += 1;
    m.state.status = Status::TownNativePrep;
    BucketStep::Working
}
