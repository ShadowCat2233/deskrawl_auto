//! 状态机（`docs/managed-spike.md` 第 5.2 节，按 `docs/managed-spec.md` 的决定调整）。
//!
//! 每次 [`Machine::tick`] 读取一次观察并至多写入一项，因此暂停、停止等命令总在两步之间生效。
//! 提交点是进入 `AwaitingUser` 或 `ExecutingBulk`：之前的锁定都可以回滚，之后只能停止。
//! `ExecutingBulk`（`docs/executor-spec.md` 第 6 节）每次推进至多调用一次 `perform`。

use serde::{Deserialize, Serialize};

use crate::backend::{
    BulkMode, BulkOutcome, BulkRequest, ExecutorStatus, LockOutcome, LockRequest, ManagedBackend,
    ManagedError, Now, Observation,
};
use crate::bulk::{BulkAttempt, MAX_NOT_STARTED, ManualReason};
use crate::plan::{
    StepOutcome, inventory, inventory_signature, make_plan, read_problem, readiness, slot_locked,
    static_checks,
};
use crate::protection::unprotected_hard_items;
use crate::round::{
    Commit, LockRecord, Note, ROUND_RECEIPT_SCHEMA, RollbackEntry, Round, RoundOutcome,
    RoundReceipt, Verification,
};
use crate::settings::{BulkAction, MAX_LOCKS_PER_ROUND, ManagedSettings};

/// 短暂条件（正在保存、其他操作在运行、读取失败等）最多等待的时间，超过后暂停。
const HOLD_GRACE_MS: u64 = 30_000;

/// 状态。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// 未运行。
    #[default]
    Idle,
    /// 前置检查。
    Checking,
    /// 等待处理时机（在城镇且背包有变化）。
    Observing,
    /// 生成计划。
    Planning,
    /// 执行锁定步骤。
    Executing,
    /// 等待用户在游戏中执行批量操作。
    AwaitingUser,
    /// 由执行器自动执行批量操作。
    ExecutingBulk,
    /// 核验。
    Verifying,
    /// 暂停。
    Paused,
    /// 回滚本轮的托管锁。
    RollingBack,
    /// 本次运行结束。
    Stopped,
    /// 切场稳定确认中（M13）。
    Stabilizing,
    /// 进入目标关卡中（M13）。
    EnteringMap,
    /// 刷图进行中（M13）。
    InCombat,
    /// 神话裂隙推进中（M13）。
    AdvancingMythic,
    /// 死亡恢复中（M13）。
    RecoveringDeath,
    /// 主动回城中（M13）。
    ReturningTown,
    /// 回城原生整理中（M13）。
    TownNativePrep,
    /// 清理批次临时锁定中（M13）。
    UnlockingBatch,
    /// 断线自动重连中（M13）。
    Reconnecting,
}

impl Status {
    /// 是否在运行（会被 [`Machine::tick`] 推进）。
    pub fn is_active(self) -> bool {
        !matches!(self, Self::Idle | Self::Paused | Self::Stopped)
    }

    /// 中文名。
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "未运行",
            Self::Checking => "前置检查",
            Self::Observing => "观察中",
            Self::Planning => "规划中",
            Self::Executing => "锁定中",
            Self::AwaitingUser => "等待用户",
            Self::ExecutingBulk => "自动执行中",
            Self::Verifying => "核验中",
            Self::Paused => "已暂停",
            Self::RollingBack => "回滚中",
            Self::Stopped => "已停止",
            Self::Stabilizing => "切场稳定确认中",
            Self::EnteringMap => "进入目标关卡中",
            Self::InCombat => "刷图进行中",
            Self::AdvancingMythic => "神话裂隙推进中",
            Self::RecoveringDeath => "死亡恢复中",
            Self::ReturningTown => "主动回城中",
            Self::TownNativePrep => "回城原生整理中",
            Self::UnlockingBatch => "清理批次临时锁定中",
            Self::Reconnecting => "断线自动重连中",
        }
    }
}

/// 停止的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopOutcome {
    /// 达到 `max_cycles`。
    CycleLimit,
    /// 达到 `time_budget_minutes`。
    TimeBudget,
    /// 用户停止。
    UserStopped,
    /// 已回滚。
    RolledBack,
    /// 回滚未完成。
    RollbackIncomplete,
    /// 严重错误：托管锁定的物品丢失。
    Critical,
    /// 不可恢复的错误（例如游戏版本变化）。
    Failed,
    /// 执行器连续多次未开始执行。
    ExecutorNotStarted,
    /// 自动执行失败，或调用执行器出错。
    ExecutorFailed,
    /// 执行器在调用前拒绝。
    ExecutorRefused,
    /// 自动执行结果未知：需要用户在游戏中检查。
    ExecutorUnknown,
    /// 已回城并完成整理后停止（M13）。
    ReturnedToTown,
}

/// 持久化的状态机状态。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MachineState {
    /// 当前状态。
    pub status: Status,
    /// 暂停或停止的原因。
    pub reason: Option<String>,
    /// 停止的结果。
    pub stop: Option<StopOutcome>,
    /// `Executing` 中的步骤序号（自 0 起）。
    pub step: Option<u32>,
    /// 本次运行完成的轮数。
    pub cycles: u64,
    /// 累计开始的轮数（轮次序号）。
    pub rounds: u64,
    /// 本次运行的开始时间。
    pub run_started_at: Option<String>,
    /// 本次运行开始的 Unix 毫秒。
    pub run_started_ms: Option<u64>,
    /// 本次运行开始时的游戏版本。
    pub game_build: Option<String>,
    /// 进行中的一轮（停止后保留到重置）。
    pub round: Option<Round>,
    /// 最近一次计划。
    pub last_plan: Option<crate::plan::Plan>,
    /// 上一轮结束时的背包摘要。
    pub baseline: Option<String>,
    /// 正在等待的短暂条件。
    pub waiting: Option<String>,
    /// 开始等待的 Unix 毫秒。
    pub waiting_since_ms: Option<u64>,
    /// 最近一次提交点没有自动执行的原因（供界面显示）。
    pub manual: Option<ManualReason>,
    /// 执行器连续“未开始执行”的次数；成功执行后清零。
    pub not_started: u32,
    /// 运行中保存的待生效托管设置（M10b）：当前动作核验完成后自动切换。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_settings: Option<ManagedSettings>,
    /// 运行中规则或设置已变更、待下一安全规划点重新规划（M10b）。
    #[serde(default)]
    pub pending_replan: bool,
    /// 重启或暂停前是否正处于回滚中：恢复后点击继续应完成回滚，而非重新规划。
    #[serde(default)]
    pub rolling_back: bool,
    /// 最近一次改变的时间。
    pub updated_at: Option<String>,
    /// M13 深度托管运行时状态（仅 `settings.deep.enabled` 时使用）。
    #[serde(default)]
    pub deep: crate::deep::types::DeepRuntime,
}

/// 程序启动时恢复状态：运行中或暂停一律恢复为 `Paused`，其余为 `Idle`；不会自动继续。
pub fn restore_state(mut state: MachineState, now: &str) -> MachineState {
    state.waiting = None;
    state.waiting_since_ms = None;
    state.deep.pending_native = None;
    if crate::deep::is_deep_status(state.status) || state.deep.bucket.is_some() {
        state.deep.bucket = None;
        state.deep.stable_count = 0;
        state.deep.stabilizing_since_ms = None;
        state.deep.return_town_issued = false;
        state.deep.enter_map_issued = false;
        state.deep.equip_queue.clear();
        state.deep.equip_initialized = false;
        state.deep.equip_index = 0;
        state.deep.bucket = None;
        state.status = Status::Paused;
        state.reason = Some("应用重启，已安全暂停，请确认游戏状态后点击继续".to_owned());
        state.updated_at = Some(now.to_owned());
        return state;
    }
    if state.status.is_active() || state.status == Status::Paused {
        if state.status == Status::RollingBack {
            state.rolling_back = true;
        }
        // 重启前可能正在执行（`perform` 已返回但状态未保存）：继续时 `ExecutingBulk` 会先比对背包，
        // 背包已变化就直接核验，不会再次调用执行器。
        let reason = if state.status == Status::ExecutingBulk {
            "程序重启时正在自动执行：继续时会先读回背包，背包已变化就直接核验，不会重复执行"
                .to_owned()
        } else if state.rolling_back {
            "程序重启时正在回滚托管锁：点击“继续”将继续完成剩余回滚".to_owned()
        } else {
            "程序重启后暂停：点击“继续”会重新检查并重新计划".to_owned()
        };
        if let Some(round) = &mut state.round {
            round.pauses.push(Note {
                at: now.to_owned(),
                reason: reason.clone(),
            });
        }
        state.status = Status::Paused;
        state.reason = Some(reason);
    } else {
        state.status = Status::Idle;
        state.reason = None;
        state.stop = None;
        state.step = None;
        state.round = None;
        state.run_started_at = None;
        state.run_started_ms = None;
        state.game_build = None;
        state.rolling_back = false;
    }
    state.updated_at = Some(now.to_owned());
    state
}

/// 控制命令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// 开始（`Idle`）或继续（`Paused`）。
    Run,
    /// 暂停。
    Pause,
    /// 停止；`rollback` 为真时先回滚本轮的托管锁（只在提交点之前）。
    Stop {
        /// 是否回滚。
        rollback: bool,
    },
    /// 回到 `Idle`。
    Reset,
    /// 回城并完成整理后停止（M13）。
    ReturnTownAndStop,
}

/// 命令被拒绝。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommandError {
    /// 当前状态不允许。
    #[error("{0}")]
    Conflict(String),
    /// 设置无效。
    #[error("设置无效：{}", .0.join("；"))]
    Invalid(Vec<String>),
}

/// 一条日志。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogNote {
    /// 事件名。
    pub event: &'static str,
    /// 中文说明。
    pub message: String,
}

/// 一次推进或命令的结果。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    /// 状态是否改变（需要保存文档并推送事件）。
    pub changed: bool,
    /// 需要写出的轮次回执（同一 ID 覆盖）。
    pub receipts: Vec<RoundReceipt>,
    /// 日志。
    pub notes: Vec<LogNote>,
}

impl Report {
    pub(crate) fn note(&mut self, event: &'static str, message: String) {
        self.notes.push(LogNote { event, message });
    }
}

/// 状态机。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Machine {
    /// 设置。
    pub settings: ManagedSettings,
    /// 状态。
    pub state: MachineState,
}

impl Machine {
    /// 由文档内容创建（调用方负责先 [`restore_state`]）。
    pub fn new(settings: ManagedSettings, state: MachineState) -> Self {
        Self { settings, state }
    }

    /// 当前步骤的中文说明（`managed` 事件的 `step`）。
    pub fn step_text(&self) -> Option<String> {
        let round = self.state.round.as_ref();
        let plan = round.and_then(|r| r.plan.as_ref());
        match self.state.status {
            Status::Executing => {
                let total = plan.map_or(0, |p| p.locks.len());
                let n = self.state.step.map_or(0, |s| s as usize) + 1;
                Some(format!("锁定第 {n}/{total} 件"))
            }
            Status::AwaitingUser => round.and_then(|r| r.commit.as_ref()).map(|c| {
                let mut text = format!(
                    "请在游戏中按“{}”（预计处理至多 {} 件）",
                    c.button, c.affected
                );
                // 未打开自动执行时保持 M8 的原文；打开了却没有执行时说明原因。
                if let Some(reason) = self
                    .state
                    .manual
                    .as_ref()
                    .filter(|r| **r != ManualReason::AutoExecuteOff)
                {
                    text.push_str(&format!("；未自动执行：{}", reason.text()));
                }
                text
            }),
            Status::ExecutingBulk => round
                .and_then(|r| r.commit.as_ref())
                .map(|c| format!("自动执行“{}”（预计处理至多 {} 件）", c.button, c.affected)),
            Status::RollingBack => {
                round.map(|r| format!("回滚第 {}/{} 件", r.rollback.len() + 1, r.locked.len()))
            }
            _ => self.state.waiting.clone(),
        }
    }

    /// 修改设置（M10b）：
    /// - 未运行、暂停或已停止时立即生效；
    /// - 运行中时暂存为 `pending_settings`，绝不中途打断在途动作，待核验完成或回到
    ///   `Observing`/`Planning` 安全点后自动切换并保留轮次与统计。
    ///
    /// 返回 `Ok(true)` 表示已立即生效，`Ok(false)` 表示已暂存等待当前动作核验完成后生效。
    pub fn set_settings(&mut self, settings: ManagedSettings) -> Result<bool, CommandError> {
        settings.validate().map_err(CommandError::Invalid)?;
        if self.state.status.is_active() {
            self.state.pending_settings = Some(settings);
            self.state.pending_replan = true;
            return Ok(false);
        }
        self.settings = settings;
        self.state.pending_settings = None;
        if self.state.status == Status::Paused {
            self.state.pending_replan = true;
        }
        Ok(true)
    }

    /// 通知规则已变更（M10b）：运行中记录待重新规划标志，绝不打断在途动作。
    pub fn notify_rules_changed(&mut self) {
        if self.state.status.is_active() || self.state.status == Status::Paused {
            self.state.pending_replan = true;
        }
    }

    /// 在安全边界（`Checking`、`Observing`、`Planning` 或 `finish_round`）应用待生效设置，
    /// 保留本轮运行时间、轮次计数与统计。
    fn apply_pending_settings(&mut self, now: &Now, report: &mut Report) {
        if let Some(next) = self.state.pending_settings.take() {
            self.settings = next;
            self.state.pending_replan = false;
            // 清除基线，确保处于 Observing 时立即按新设置重新规划而非死等背包变化。
            self.state.baseline = None;
            self.state.updated_at = Some(now.text.clone());
            report.note(
                "settings_applied",
                "待生效的托管设置已切换生效（已保留运行时间与轮次统计）".to_owned(),
            );
            report.changed = true;
        } else if self.state.pending_replan
            && matches!(self.state.status, Status::Observing | Status::Planning)
        {
            self.state.pending_replan = false;
            self.state.baseline = None;
            report.note(
                "rules_applied",
                "新规则已生效，将按新规则重新规划（已保留运行时间与轮次统计）".to_owned(),
            );
            report.changed = true;
        }
    }

    // ---- 状态转换的公共部分 ----

    pub(crate) fn set(&mut self, status: Status, now: &Now, report: &mut Report) {
        if self.state.status != status {
            report.note(
                "transition",
                format!("{} → {}", self.state.status.label(), status.label()),
            );
        }
        self.state.status = status;
        self.state.updated_at = Some(now.text.clone());
        self.state.waiting = None;
        self.state.waiting_since_ms = None;
        report.changed = true;
    }

    fn receipt(&self, now: &Now) -> Option<RoundReceipt> {
        let round = self.state.round.clone()?;
        Some(RoundReceipt {
            schema: ROUND_RECEIPT_SCHEMA,
            id: format!("managed-{}", round.id),
            status: self.state.status,
            reason: self.state.reason.clone(),
            stop: self.state.stop,
            critical: round.outcome == Some(RoundOutcome::Critical),
            check_game: round.needs_game_check(),
            mode: "live",
            game_build: self.state.game_build.clone(),
            round,
            written_at: now.text.clone(),
        })
    }

    pub(crate) fn emit_receipt(&self, now: &Now, report: &mut Report) {
        if let Some(receipt) = self.receipt(now) {
            report.receipts.push(receipt);
        }
    }

    pub(crate) fn pause(&mut self, reason: String, now: &Now, report: &mut Report) {
        self.set(Status::Paused, now, report);
        report.note("pause", format!("暂停：{reason}"));
        if let Some(round) = &mut self.state.round {
            round.pauses.push(Note {
                at: now.text.clone(),
                reason: reason.clone(),
            });
        }
        self.state.reason = Some(reason);
        self.emit_receipt(now, report);
    }

    pub(crate) fn stop(
        &mut self,
        outcome: StopOutcome,
        round_outcome: RoundOutcome,
        reason: String,
        now: &Now,
        report: &mut Report,
    ) {
        self.set(Status::Stopped, now, report);
        report.note("stop", format!("停止：{reason}"));
        self.state.stop = Some(outcome);
        self.state.reason = Some(reason);
        self.state.step = None;
        self.state.rolling_back = false;
        let open = self
            .state
            .round
            .as_ref()
            .is_some_and(|r| r.outcome.is_none());
        if let Some(round) = self.state.round.as_mut().filter(|_| open) {
            round.outcome = Some(round_outcome);
            round.finished_at = Some(now.text.clone());
        }
        if open {
            self.emit_receipt(now, report);
        }
    }

    /// 结束本轮（完成或无事可做）并回到观察。
    fn finish_round(
        &mut self,
        outcome: RoundOutcome,
        signature: String,
        now: &Now,
        report: &mut Report,
    ) {
        if let Some(round) = &mut self.state.round {
            round.outcome = Some(outcome);
            round.finished_at = Some(now.text.clone());
        }
        self.state.baseline = Some(signature);
        self.state.step = None;
        self.state.reason = None;
        self.set(Status::Observing, now, report);
        self.apply_pending_settings(now, report);
        self.emit_receipt(now, report);
        if let Some(receipt) = report.receipts.last() {
            report.note("round", receipt.summary_text());
        }
        self.state.round = None;
    }

    /// 短暂条件：最多等待 [`HOLD_GRACE_MS`]，超过返回 `true`。
    fn hold(&mut self, reason: String, now: &Now, report: &mut Report) -> bool {
        match self.state.waiting_since_ms {
            None => {
                self.state.waiting_since_ms = Some(now.ms);
                self.state.waiting = Some(reason);
                report.changed = true;
                false
            }
            Some(since) if now.ms.saturating_sub(since) >= HOLD_GRACE_MS => true,
            Some(_) => {
                if self.state.waiting.as_deref() != Some(reason.as_str()) {
                    self.state.waiting = Some(reason);
                    report.changed = true;
                }
                false
            }
        }
    }

    fn hold_or_pause(&mut self, reason: String, now: &Now, report: &mut Report) {
        if self.hold(reason.clone(), now, report) {
            self.pause(reason, now, report);
        }
    }

    fn clear_hold(&mut self, report: &mut Report) {
        if self.state.waiting_since_ms.take().is_some() {
            self.state.waiting = None;
            report.changed = true;
        }
    }

    // ---- 命令 ----

    /// 执行命令。命令总在两次 [`Machine::tick`] 之间执行。
    pub fn command(&mut self, command: Command, now: &Now) -> Result<Report, CommandError> {
        if command == Command::ReturnTownAndStop && !self.settings.deep.enabled {
            return Err(CommandError::Conflict(
                "深度托管未开启，无法使用回城整理后停止".to_owned(),
            ));
        }
        if self.settings.deep.enabled {
            return crate::deep::command_deep(self, command, now);
        }
        let mut report = Report::default();
        let status = self.state.status;
        match command {
            Command::Run => match status {
                Status::Idle => {
                    self.settings.validate().map_err(CommandError::Invalid)?;
                    let rounds = self.state.rounds;
                    let last_plan = self.state.last_plan.take();
                    self.state = MachineState {
                        rounds,
                        last_plan,
                        run_started_at: Some(now.text.clone()),
                        run_started_ms: Some(now.ms),
                        ..MachineState::default()
                    };
                    report.note("run", "开始托管".to_owned());
                    self.set(Status::Checking, now, &mut report);
                }
                Status::Paused => {
                    self.settings.validate().map_err(CommandError::Invalid)?;
                    self.state.reason = None;
                    report.note("run", "继续托管".to_owned());
                    self.set(Status::Checking, now, &mut report);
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
                self.pause("用户暂停".to_owned(), now, &mut report);
            }
            Command::Stop { rollback } => {
                if !(status.is_active() || status == Status::Paused)
                    || status == Status::RollingBack
                {
                    return Err(CommandError::Conflict(format!(
                        "当前状态（{}）不能停止",
                        status.label()
                    )));
                }
                if rollback {
                    let round = self.state.round.as_ref().filter(|r| r.outcome.is_none());
                    match round {
                        Some(r) if r.commit.is_some() => {
                            return Err(CommandError::Conflict(
                                "本轮已过提交点（已请用户执行批量操作），不能回滚，只能停止"
                                    .to_owned(),
                            ));
                        }
                        Some(r) if !r.locked.is_empty() => {
                            report
                                .note("rollback", format!("开始回滚 {} 把托管锁", r.locked.len()));
                            self.state.reason = Some("用户请求回滚".to_owned());
                            self.state.step = None;
                            self.state.rolling_back = true;
                            self.set(Status::RollingBack, now, &mut report);
                        }
                        _ => self.stop(
                            StopOutcome::RolledBack,
                            RoundOutcome::RolledBack,
                            "本轮没有托管加的锁，无需回滚".to_owned(),
                            now,
                            &mut report,
                        ),
                    }
                } else {
                    self.stop(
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
                if status == Status::Paused {
                    self.stop(
                        StopOutcome::UserStopped,
                        RoundOutcome::Stopped,
                        "用户重置".to_owned(),
                        now,
                        &mut report,
                    );
                }
                self.state.round = None;
                self.state.reason = None;
                self.state.stop = None;
                self.state.step = None;
                self.state.run_started_at = None;
                self.state.run_started_ms = None;
                self.state.game_build = None;
                self.state.baseline = None;
                self.state.rolling_back = false;
                self.set(Status::Idle, now, &mut report);
            }
            Command::ReturnTownAndStop => {}
        }
        Ok(report)
    }

    // ---- 推进 ----

    /// 推进一步：读取一次观察，至多写入一项。不在运行时什么也不做。
    pub fn tick(&mut self, backend: &mut dyn ManagedBackend) -> Report {
        if self.settings.deep.enabled {
            return crate::deep::tick_deep(self, backend);
        }
        let mut report = Report::default();
        let status = self.state.status;
        if !status.is_active() {
            return report;
        }
        let now = backend.now();
        if status != Status::RollingBack && self.over_budget(&now) {
            self.stop(
                StopOutcome::TimeBudget,
                RoundOutcome::Stopped,
                format!(
                    "已达到运行时间上限（{} 分钟）",
                    self.settings.time_budget_minutes
                ),
                &now,
                &mut report,
            );
            return report;
        }
        let obs = match backend.observe() {
            Ok(obs) => obs,
            Err(ManagedError::Busy) => {
                self.waiting_failed("等待其他操作结束".to_owned(), &now, &mut report);
                return report;
            }
            Err(error) => {
                let reason = format!("读取游戏失败：{error}");
                if status == Status::RollingBack {
                    self.waiting_failed(reason, &now, &mut report);
                } else {
                    self.pause(reason, &now, &mut report);
                }
                return report;
            }
        };
        if status != Status::RollingBack
            && let Some(expected) = &self.state.game_build
            && obs.game_build.as_ref() != Some(expected)
        {
            let reason = format!(
                "游戏版本已变化（{expected} → {}）",
                obs.game_build.as_deref().unwrap_or("未知")
            );
            self.stop(
                StopOutcome::Failed,
                RoundOutcome::Stopped,
                reason,
                &now,
                &mut report,
            );
            return report;
        }
        match status {
            Status::Checking => self.check(&obs, backend, &now, &mut report),
            Status::Observing => self.observe(&obs, backend, &now, &mut report),
            Status::Planning => self.plan(&obs, backend, &now, &mut report),
            Status::Executing => self.execute(&obs, backend, &now, &mut report),
            Status::AwaitingUser => self.await_user(&obs, &now, &mut report),
            Status::ExecutingBulk => self.execute_bulk(&obs, backend, &now, &mut report),
            Status::Verifying => self.verify(&obs, &now, &mut report),
            Status::RollingBack => self.roll_back(&obs, backend, &now, &mut report),
            Status::Idle | Status::Paused | Status::Stopped => {}
            _ => {}
        }
        report
    }

    pub(crate) fn over_budget(&self, now: &Now) -> bool {
        let budget = u64::from(self.settings.time_budget_minutes) * 60_000;
        budget > 0
            && self
                .state
                .run_started_ms
                .is_some_and(|start| now.ms.saturating_sub(start) >= budget)
    }

    /// 短暂条件等待超时：回滚中结束为未完成，其他状态暂停。
    fn waiting_failed(&mut self, reason: String, now: &Now, report: &mut Report) {
        if !self.hold(reason.clone(), now, report) {
            return;
        }
        if self.state.status == Status::RollingBack {
            self.stop(
                StopOutcome::RollbackIncomplete,
                RoundOutcome::RollbackIncomplete,
                format!("回滚未完成：{reason}"),
                now,
                report,
            );
        } else {
            self.pause(reason, now, report);
        }
    }

    fn check(
        &mut self,
        obs: &Observation,
        backend: &mut dyn ManagedBackend,
        now: &Now,
        report: &mut Report,
    ) {
        // 若重启前正处于回滚中，优先完成剩余回滚，绝不重新进入规划。
        if self.state.rolling_back {
            if self
                .state
                .round
                .as_ref()
                .is_some_and(|r| r.outcome.is_none() && r.commit.is_none())
            {
                self.set(Status::RollingBack, now, report);
                return;
            }
            self.state.rolling_back = false;
        }
        let has_committed_round = self
            .state
            .round
            .as_ref()
            .is_some_and(|r| r.outcome.is_none() && r.commit.is_some());
        if !has_committed_round {
            self.apply_pending_settings(now, report);
        }
        if let Err(reason) = static_checks(obs, &self.settings) {
            self.pause(reason, now, report);
            return;
        }
        if let Err(reason) = &obs.save {
            self.pause(format!("无法读取存档状态：{reason}"), now, report);
            return;
        }
        if self.state.game_build.is_none() {
            self.state.game_build.clone_from(&obs.game_build);
        }
        let round = self.state.round.as_ref().filter(|r| r.outcome.is_none());
        match round {
            // 若已有 Ok/NoOp 执行记录（例如 NoOp 后在 Verifying 前重启），直接核验，避免二次调用 perform。
            Some(r)
                if r.commit.is_some()
                    && r.bulk.iter().any(|a| {
                        matches!(a.outcome, Some(BulkOutcome::Ok | BulkOutcome::NoOp))
                    }) =>
            {
                self.set(Status::Verifying, now, report);
            }
            // 已过提交点：重新判断是否自动执行（暂停期间设置或执行器状态可能变化）。
            Some(r) if r.commit.is_some() => self.route_commit(obs, backend, now, report),
            Some(_) => self.set(Status::Planning, now, report),
            None => {
                self.state.round = None;
                self.set(Status::Observing, now, report);
            }
        }
    }

    /// 是否可以自动执行；不可以时返回原因。顺序即界面显示的优先级。
    fn bulk_gate(
        &self,
        action: BulkAction,
        obs: &Observation,
        backend: &mut dyn ManagedBackend,
    ) -> Result<(), ManualReason> {
        if !self.settings.auto_execute {
            return Err(ManualReason::AutoExecuteOff);
        }
        // 读不到角色模式时按在线处理：宁可退回人工步骤，也不在未允许的在线角色上执行。
        let online = !obs.save.as_ref().is_ok_and(|s| !s.online);
        if online && !backend.writes_allow_online() {
            return Err(ManualReason::OnlineNotAllowed);
        }
        // 分解与出售不可逆：首次成功执行之前只允许可逆的存入（D-023），必须校验本轮实际提交的动作。
        if action != BulkAction::Deposit && !backend.bulk_applied_before() {
            return Err(ManualReason::FirstApplyDepositOnly);
        }
        if let ExecutorStatus::Unavailable(reason) = backend.executor_status() {
            return Err(ManualReason::ExecutorUnavailable { reason });
        }
        if !backend.drag_confirmed() {
            return Err(ManualReason::DragNotConfirmed);
        }
        Ok(())
    }

    /// 提交点之后的去向：条件全部满足时自动执行，否则等待用户按按钮。
    fn route_commit(
        &mut self,
        obs: &Observation,
        backend: &mut dyn ManagedBackend,
        now: &Now,
        report: &mut Report,
    ) {
        let action = self
            .state
            .round
            .as_ref()
            .and_then(|r| r.commit.as_ref())
            .map_or(self.settings.action, |c| c.action);
        let gate = self.bulk_gate(action, obs, backend);
        self.apply_route(gate, now, report);
    }

    fn apply_route(&mut self, gate: Result<(), ManualReason>, now: &Now, report: &mut Report) {
        let manual = gate.err();
        // 没有打开自动执行时计划保持 M8 的原样，不写执行说明。
        let execution = match &manual {
            None => Some("由执行器自动执行".to_owned()),
            Some(ManualReason::AutoExecuteOff) => None,
            Some(reason) => Some(format!("保持人工步骤：{}", reason.text())),
        };
        if let Some(round) = &mut self.state.round {
            if let Some(commit) = &mut round.commit {
                commit.since_ms = now.ms;
                commit.auto = manual.is_none();
                commit.manual.clone_from(&manual);
            }
            if let Some(plan) = &mut round.plan {
                plan.execution.clone_from(&execution);
            }
        }
        if let Some(plan) = &mut self.state.last_plan {
            plan.execution = execution;
        }
        match &manual {
            None => report.note("bulk", "提交点：由执行器自动执行".to_owned()),
            Some(ManualReason::AutoExecuteOff) => {}
            Some(reason) => report.note("bulk", format!("不自动执行：{}", reason.text())),
        }
        let next = if manual.is_none() {
            Status::ExecutingBulk
        } else {
            Status::AwaitingUser
        };
        self.state.manual = manual;
        self.set(next, now, report);
    }

    fn observe(
        &mut self,
        obs: &Observation,
        backend: &mut dyn ManagedBackend,
        now: &Now,
        report: &mut Report,
    ) {
        self.apply_pending_settings(now, report);
        if let Some(problem) = read_problem(obs) {
            self.hold_or_pause(problem, now, report);
            return;
        }
        self.state.waiting_since_ms = None;
        let signature = match readiness(obs) {
            Ok(inventory) => inventory_signature(inventory),
            Err(reason) => {
                if self.state.waiting.as_deref() != Some(reason.as_str()) {
                    self.state.waiting = Some(reason);
                    report.changed = true;
                }
                return;
            }
        };
        if self.state.round.is_some() {
            self.set(Status::Planning, now, report);
            return;
        }
        if self.state.baseline.as_deref() == Some(signature.as_str()) {
            let reason = "等待背包变化（回城卸货后开始下一轮）".to_owned();
            if self.state.waiting.as_deref() != Some(reason.as_str()) {
                self.state.waiting = Some(reason);
                report.changed = true;
            }
            return;
        }
        match backend.new_round_id() {
            Ok(id) => {
                self.state.rounds += 1;
                let round = Round::new(id, self.state.rounds, &now.text);
                report.note(
                    "round",
                    format!("开始第 {} 轮（{}）", round.number, round.id),
                );
                self.state.round = Some(round);
                self.set(Status::Planning, now, report);
            }
            Err(error) => self.pause(format!("无法分配轮次 ID：{error}"), now, report),
        }
    }

    fn plan(
        &mut self,
        obs: &Observation,
        backend: &mut dyn ManagedBackend,
        now: &Now,
        report: &mut Report,
    ) {
        self.apply_pending_settings(now, report);
        let signature = match readiness(obs) {
            Ok(inventory) => inventory_signature(inventory),
            Err(reason) => {
                self.hold_or_pause(reason, now, report);
                return;
            }
        };
        let Some(round) = &self.state.round else {
            self.set(Status::Observing, now, report);
            return;
        };
        let mut capacity = MAX_LOCKS_PER_ROUND.saturating_sub(round.locked.len());
        if !obs.applied_before {
            capacity = capacity.min(1);
        }
        let reader: &dyn ManagedBackend = &*backend;
        let button = reader.button_label(
            self.settings.action,
            self.settings.salvage_rarity.as_deref(),
        );
        let names = |asset: &str| reader.item_name(asset);
        let plan = match make_plan(obs, &self.settings, capacity, &now.text, &names, button) {
            Ok(plan) => plan,
            Err(reason) => {
                self.pause(reason, now, report);
                return;
            }
        };
        report.note("plan", plan.summary());
        self.state.last_plan = Some(plan.clone());
        let locks = plan.locks.len();
        let deferred = plan.deferred;
        let refusal = plan.write_refusal.clone();
        let limit = plan.limit.clone();
        if let Some(round) = &mut self.state.round {
            round.plan = Some(plan);
        }
        if locks > 0 {
            match refusal {
                Some(reason) => self.pause(
                    format!("锁定被拒绝：{reason}。若允许，将锁定 {locks} 件"),
                    now,
                    report,
                ),
                None => {
                    self.state.step = Some(0);
                    self.set(Status::Executing, now, report);
                }
            }
        } else if deferred > 0 {
            self.pause(
                format!(
                    "{}；本轮已锁定 {} 件，仍有 {deferred} 件要保留的物品未锁定。请先在游戏中手动锁定或调整规则，再继续",
                    limit.unwrap_or_default(),
                    MAX_LOCKS_PER_ROUND
                ),
                now,
                report,
            );
        } else {
            self.commit(signature, obs, backend, now, report);
        }
    }

    /// 计划中的锁定全部完成：没有可处理的物品时结束本轮，否则进入提交点（自动执行或等待用户）。
    fn commit(
        &mut self,
        signature: String,
        obs: &Observation,
        backend: &mut dyn ManagedBackend,
        now: &Now,
        report: &mut Report,
    ) {
        let Some(plan) = self.state.round.as_ref().and_then(|r| r.plan.clone()) else {
            self.set(Status::Observing, now, report);
            return;
        };
        if plan.affected.is_empty() {
            self.finish_round(RoundOutcome::NothingToDo, signature, now, report);
            return;
        }
        // 提交点前统一复核硬保护（无论人工等待还是自动执行），防止新入包或未锁定的高阶/不完整物品进入出售或分解。
        if let Ok(inv) = inventory(obs) {
            let salvage_val = plan
                .rarity
                .as_deref()
                .and_then(|name| obs.catalog.value_of(deskrawl_core::EnumKind::Rarity, name));
            let exposed = unprotected_hard_items(
                inv,
                plan.action,
                salvage_val,
                &obs.catalog,
                obs.item_catalog.as_ref(),
            );
            if !exposed.is_empty() {
                let (first_idx, first_reason) = exposed[0];
                self.state.step = None;
                self.pause(
                    format!(
                        "硬保护拦截：提交前发现背包中仍有 {} 件未锁定的受保护物品（如第 {} 格：{}）可能被{}触及，已暂停等待重新规划",
                        exposed.len(),
                        first_idx + 1,
                        first_reason,
                        plan.action.label()
                    ),
                    now,
                    report,
                );
                return;
            }
        }
        let commit = Commit {
            at: now.text.clone(),
            since_ms: now.ms,
            signature,
            button: plan.button.clone(),
            action: plan.action,
            affected: u32::try_from(plan.affected.len()).unwrap_or(u32::MAX),
            auto: false,
            manual: None,
        };
        report.note(
            "commit",
            format!(
                "提交点：“{}”，预计处理至多 {} 件",
                commit.button, commit.affected
            ),
        );
        if let Some(round) = &mut self.state.round {
            round.commit = Some(commit);
        }
        self.state.step = None;
        self.route_commit(obs, backend, now, report);
        self.emit_receipt(now, report);
    }

    fn execute(
        &mut self,
        obs: &Observation,
        backend: &mut dyn ManagedBackend,
        now: &Now,
        report: &mut Report,
    ) {
        let inventory = match readiness(obs) {
            Ok(inventory) => inventory,
            Err(reason) => {
                self.hold_or_pause(reason, now, report);
                return;
            }
        };
        if let Some(reason) = &obs.write_refusal {
            self.pause(format!("锁定被拒绝：{reason}"), now, report);
            return;
        }
        let signature = inventory_signature(inventory);
        let plan_signature = self
            .state
            .round
            .as_ref()
            .and_then(|r| r.plan.as_ref())
            .map(|p| p.plan_signature.as_str())
            .unwrap_or("");
        if !plan_signature.is_empty() && signature != plan_signature {
            self.state.step = None;
            self.pause(
                "锁定期间背包内容已变化（可能有新物品入包或移格），已暂停等待重新规划".to_owned(),
                now,
                report,
            );
            return;
        }
        let index = self.state.step.unwrap_or(0) as usize;
        let Some(round) = &mut self.state.round else {
            self.set(Status::Observing, now, report);
            return;
        };
        let Some(step) = round.plan.as_mut().and_then(|p| p.locks.get_mut(index)) else {
            self.after_steps(signature, obs, backend, now, report);
            return;
        };
        let slot = inventory.slots.iter().find(|s| s.index == step.item.index);
        let mut failure = None;
        match slot {
            Some(slot) if step.item.same_as(slot) => {
                if slot_locked(slot) {
                    step.outcome = StepOutcome::AlreadyLocked;
                } else {
                    let request = LockRequest {
                        round_id: round.id.clone(),
                        index: step.item.index,
                        uid_digest: step.item.uid_digest.clone(),
                        value: true,
                    };
                    match backend.set_lock(&request) {
                        Ok(result) => {
                            step.receipt = result.receipt.clone();
                            step.detail = result.detail.clone();
                            step.outcome = match result.outcome {
                                LockOutcome::Written => StepOutcome::Locked,
                                LockOutcome::NoOp => StepOutcome::AlreadyLocked,
                                LockOutcome::Refused => StepOutcome::Refused,
                                LockOutcome::Failed => StepOutcome::Failed,
                                LockOutcome::RolledBack => StepOutcome::RolledBack,
                            };
                            if step.outcome == StepOutcome::Locked {
                                round.locked.push(LockRecord {
                                    item: step.item.clone(),
                                    receipt: result.receipt,
                                    at: now.text.clone(),
                                });
                            } else if step.outcome != StepOutcome::AlreadyLocked {
                                failure = Some(format!(
                                    "锁定背包第 {} 格失败（{}）：{}",
                                    step.item.index,
                                    lock_outcome_name(result.outcome),
                                    result.detail.unwrap_or_default()
                                ));
                            }
                        }
                        Err(ManagedError::Busy) => {
                            self.waiting_failed("等待其他操作结束".to_owned(), now, report);
                            return;
                        }
                        Err(error) => {
                            step.outcome = StepOutcome::Failed;
                            step.detail = Some(error.to_string());
                            failure =
                                Some(format!("锁定背包第 {} 格时出错：{error}", step.item.index));
                        }
                    }
                }
            }
            _ => {
                step.outcome = StepOutcome::Changed;
                step.detail = Some("格子中的物品已变化".to_owned());
                failure = Some(format!(
                    "背包第 {} 格的物品已变化；继续后将重新计划",
                    step.item.index
                ));
            }
        }
        report.note(
            "step",
            format!("锁定背包第 {} 格：{}", step.item.index, step.outcome.name()),
        );
        let done = step.clone();
        round.steps.push(done);
        report.changed = true;
        self.clear_hold(report);
        if let Some(reason) = failure {
            self.pause(reason, now, report);
            return;
        }
        let next = index + 1;
        self.state.step = Some(u32::try_from(next).unwrap_or(u32::MAX));
        let total = self
            .state
            .round
            .as_ref()
            .and_then(|r| r.plan.as_ref())
            .map_or(0, |p| p.locks.len());
        if next >= total {
            self.after_steps(signature, obs, backend, now, report);
        }
    }

    fn after_steps(
        &mut self,
        signature: String,
        obs: &Observation,
        backend: &mut dyn ManagedBackend,
        now: &Now,
        report: &mut Report,
    ) {
        let plan = self.state.round.as_ref().and_then(|r| r.plan.as_ref());
        let deferred = plan.map_or(0, |p| p.deferred);
        if deferred > 0 {
            let limit = plan.and_then(|p| p.limit.clone()).unwrap_or_default();
            self.state.step = None;
            self.pause(
                format!("{limit}；请在游戏中确认锁定无误后点“继续”，将重新计划剩余 {deferred} 件"),
                now,
                report,
            );
            return;
        }
        self.commit(signature, obs, backend, now, report);
    }

    fn await_user(&mut self, obs: &Observation, now: &Now, report: &mut Report) {
        let Some(commit) = self.state.round.as_ref().and_then(|r| r.commit.clone()) else {
            self.set(Status::Observing, now, report);
            return;
        };
        match inventory(obs) {
            Ok(inventory) if inventory_signature(inventory) != commit.signature => {
                report.note("verify", "检测到背包变化，开始核验".to_owned());
                self.set(Status::Verifying, now, report);
                return;
            }
            Ok(_) => self.clear_hold(report),
            Err(reason) => {
                self.hold_or_pause(reason, now, report);
                return;
            }
        }
        let timeout = u64::from(self.settings.await_timeout_minutes) * 60_000;
        if now.ms.saturating_sub(commit.since_ms) >= timeout {
            self.pause(
                format!(
                    "等待用户超时（{} 分钟）：未检测到背包变化。按下“{}”后点“继续”",
                    self.settings.await_timeout_minutes, commit.button
                ),
                now,
                report,
            );
        }
    }

    /// 自动执行：前置检查后调用一次 `perform`，按结果转换（`docs/executor-spec.md` 第 6 节）。
    fn execute_bulk(
        &mut self,
        obs: &Observation,
        backend: &mut dyn ManagedBackend,
        now: &Now,
        report: &mut Report,
    ) {
        // 正在保存、离开城镇等是短暂条件：等待，超时后暂停，不在这些时机调用执行器。
        let inventory = match readiness(obs) {
            Ok(inventory) => inventory,
            Err(reason) => {
                self.hold_or_pause(reason, now, report);
                return;
            }
        };
        let signature = inventory_signature(inventory);
        let Some((round_id, commit, rarity, already_done, has_unknown, unlocked_count)) =
            self.state.round.as_ref().and_then(|r| {
                let rarity = r.plan.as_ref().and_then(|p| p.rarity.clone());
                let already_done = r
                    .bulk
                    .iter()
                    .any(|a| matches!(a.outcome, Some(BulkOutcome::Ok | BulkOutcome::NoOp)));
                let has_unknown = r
                    .bulk
                    .iter()
                    .any(|a| matches!(a.outcome, Some(BulkOutcome::Unknown)));
                let find = |index: u32| inventory.slots.iter().find(|s| s.index == index);
                // 执行前逐项核对保留物品仍在原格且保持锁定（inventory_signature 不含锁定位）。
                let unlocked_count = r
                    .locked
                    .iter()
                    .filter(|rec| {
                        !find(rec.item.index).is_some_and(|s| rec.item.same_as(s) && slot_locked(s))
                    })
                    .count();
                r.commit.clone().map(|c| {
                    (
                        r.id.clone(),
                        c,
                        rarity,
                        already_done,
                        has_unknown,
                        unlocked_count,
                    )
                })
            })
        else {
            self.set(Status::Observing, now, report);
            return;
        };
        // 若本轮已有结果未知（Unknown）的执行记录，绝不允许再次调用 perform，立即停止请用户核对。
        if has_unknown {
            self.stop(
                StopOutcome::ExecutorUnknown,
                RoundOutcome::Stopped,
                "本轮已有结果未知的批量执行记录：禁止重复执行，请先在游戏中检查背包".to_owned(),
                now,
                report,
            );
            return;
        }
        // 若本轮已有 Ok/NoOp 执行记录（如 NoOp 后重启），绝不二次调用 perform，直接进入核验。
        if already_done {
            report.note(
                "verify",
                "本轮已有已完成的批量执行记录：不再重复执行，直接核验".to_owned(),
            );
            self.set(Status::Verifying, now, report);
            return;
        }
        // 背包已不是提交时的样子（用户自己按了按钮，或重启前的执行已生效）：不再执行，直接核验，
        // 这样同一轮绝不会执行两次。
        if signature != commit.signature {
            report.note(
                "verify",
                "执行前背包已变化：不再自动执行，直接核验".to_owned(),
            );
            self.set(Status::Verifying, now, report);
            return;
        }
        // 任何本轮保留物品在执行前被解锁或移走，必须立即停止，防止随后的分解/出售销毁保留物品。
        if unlocked_count > 0 {
            self.stop(
                StopOutcome::Critical,
                RoundOutcome::Critical,
                format!(
                    "严重错误：执行前发现 {unlocked_count} 件托管锁定的保留物品已不在原位或已解锁，已中止批量执行"
                ),
                now,
                report,
            );
            return;
        }
        // M10b 硬保护复核：出售/分解前再次确认背包中没有未锁定的受保护高阶或不完整物品。
        let salvage_val = rarity
            .as_deref()
            .and_then(|name| obs.catalog.value_of(deskrawl_core::EnumKind::Rarity, name));
        let exposed = unprotected_hard_items(
            inventory,
            commit.action,
            salvage_val,
            &obs.catalog,
            obs.item_catalog.as_ref(),
        );
        if !exposed.is_empty() {
            let (first_idx, first_reason) = exposed[0];
            self.pause(
                format!(
                    "硬保护拦截：背包中仍有 {} 件未锁定的受保护物品（如第 {} 格：{}）可能被{}触及，已拒绝执行并暂停",
                    exposed.len(),
                    first_idx + 1,
                    first_reason,
                    commit.action.label()
                ),
                now,
                report,
            );
            return;
        }
        // 提交后条件可能变化（执行器被卸载、在线状态变化等）：不满足就退回人工步骤。
        if let Err(reason) = self.bulk_gate(commit.action, obs, backend) {
            self.apply_route(Err(reason), now, report);
            self.emit_receipt(now, report);
            return;
        }
        self.clear_hold(report);
        let request = BulkRequest {
            round_id,
            action: commit.action,
            rarity,
            mode: BulkMode::Apply,
            expected_signature: signature,
        };
        let attempt = match backend.perform(&request) {
            Ok(result) => BulkAttempt::from_result(
                &now.text,
                request.action,
                request.rarity.clone(),
                request.mode,
                &result,
            ),
            Err(error) => BulkAttempt::from_error(
                &now.text,
                request.action,
                request.rarity.clone(),
                request.mode,
                error.to_string(),
            ),
        };
        let outcome = attempt.outcome;
        let detail = attempt
            .exception
            .clone()
            .or_else(|| attempt.detail.clone())
            .unwrap_or_else(|| "没有说明".to_owned());
        report.note(
            "bulk",
            format!(
                "自动执行“{}”：{}（回执 {}）",
                commit.button,
                attempt.outcome_name(),
                attempt.receipt.as_deref().unwrap_or("无")
            ),
        );
        if let Some(round) = &mut self.state.round {
            round.bulk.push(attempt);
        }
        report.changed = true;
        match outcome {
            Some(BulkOutcome::Ok | BulkOutcome::NoOp) => {
                self.state.not_started = 0;
                self.set(Status::Verifying, now, report);
            }
            Some(BulkOutcome::NotStarted) => {
                // 没有开始执行，游戏没有变化：可以重试，但连续多次说明游戏没有处理消息，应当停止。
                self.state.not_started = self.state.not_started.saturating_add(1);
                let count = self.state.not_started;
                if count >= MAX_NOT_STARTED {
                    self.stop(
                        StopOutcome::ExecutorNotStarted,
                        RoundOutcome::Stopped,
                        format!("执行器连续 {count} 次未开始执行：{detail}"),
                        now,
                        report,
                    );
                } else {
                    self.pause(
                        format!("执行器未开始执行（连续第 {count} 次）：{detail}。点“继续”重试"),
                        now,
                        report,
                    );
                }
            }
            Some(BulkOutcome::Failed) => self.stop(
                StopOutcome::ExecutorFailed,
                RoundOutcome::Stopped,
                format!("自动执行失败：{detail}"),
                now,
                report,
            ),
            Some(BulkOutcome::Refused) => self.stop(
                StopOutcome::ExecutorRefused,
                RoundOutcome::Stopped,
                format!("执行器拒绝执行：{detail}"),
                now,
                report,
            ),
            // 可能已执行也可能没有：不能重试，也不能假定成功，必须由用户在游戏中确认。
            Some(BulkOutcome::Unknown) => self.stop(
                StopOutcome::ExecutorUnknown,
                RoundOutcome::Stopped,
                format!("自动执行结果未知（{detail}）：请在游戏中检查背包与仓库，确认后再重置"),
                now,
                report,
            ),
            None => self.stop(
                StopOutcome::ExecutorFailed,
                RoundOutcome::Stopped,
                format!("调用执行器出错：{detail}"),
                now,
                report,
            ),
        }
    }

    fn verify(&mut self, obs: &Observation, now: &Now, report: &mut Report) {
        let inventory = match inventory(obs) {
            Ok(inventory) => inventory,
            Err(reason) => {
                self.hold_or_pause(reason, now, report);
                return;
            }
        };
        let signature = inventory_signature(inventory);
        let Some(round) = &mut self.state.round else {
            self.set(Status::Observing, now, report);
            return;
        };
        let find = |index: u32| inventory.slots.iter().find(|s| s.index == index);
        let missing: Vec<_> = round
            .locked
            .iter()
            .filter(|r| !find(r.item.index).is_some_and(|s| r.item.same_as(s) && slot_locked(s)))
            .map(|r| r.item.clone())
            .collect();
        let processed = round.plan.as_ref().map_or(0, |p| {
            p.affected
                .iter()
                .filter(|item| !find(item.index).is_some_and(|s| item.same_as(s)))
                .count()
        });
        let lost = missing.len();
        let mut warnings = Vec::new();
        // 只对有件数返回值的分解与存入对照；出售没有返回值。不等只记警告（例如玩家同时操作），
        // 结论仍只由托管锁是否完好决定。
        if let Some(attempt) = round
            .bulk
            .last()
            .filter(|a| matches!(a.outcome, Some(BulkOutcome::Ok | BulkOutcome::NoOp)))
            && let (Some((count, _)), BulkAction::Salvage | BulkAction::Deposit) =
                (attempt.returned, attempt.action)
            && i64::from(count) != i64::try_from(processed).unwrap_or(i64::MAX)
        {
            warnings.push(format!(
                "执行器报告处理 {count} 件，读回中消失 {processed} 格"
            ));
        }
        for warning in &warnings {
            report.note("verify", format!("警告：{warning}"));
        }
        round.verification = Some(Verification {
            at: now.text.clone(),
            checked: u32::try_from(round.locked.len()).unwrap_or(u32::MAX),
            missing,
            processed: u32::try_from(processed).unwrap_or(u32::MAX),
            warnings,
        });
        if lost > 0 {
            self.stop(
                StopOutcome::Critical,
                RoundOutcome::Critical,
                format!("严重错误：{lost} 件托管锁定的物品已不在原位或已解锁"),
                now,
                report,
            );
            return;
        }
        self.state.cycles += 1;
        self.finish_round(RoundOutcome::Completed, signature, now, report);
        let max = u64::from(self.settings.max_cycles);
        if max > 0 && self.state.cycles >= max {
            self.stop(
                StopOutcome::CycleLimit,
                RoundOutcome::Completed,
                format!("已完成 {} 轮（max_cycles）", self.state.cycles),
                now,
                report,
            );
        }
    }

    fn roll_back(
        &mut self,
        obs: &Observation,
        backend: &mut dyn ManagedBackend,
        now: &Now,
        report: &mut Report,
    ) {
        let inventory = match readiness(obs) {
            Ok(inventory) => inventory,
            Err(reason) => {
                self.waiting_failed(reason, now, report);
                return;
            }
        };
        let Some(round) = &mut self.state.round else {
            self.stop(
                StopOutcome::RolledBack,
                RoundOutcome::RolledBack,
                "没有需要回滚的轮次".to_owned(),
                now,
                report,
            );
            return;
        };
        let Some(record) = round.locked.get(round.rollback.len()).cloned() else {
            let failed = round.rollback.iter().filter(|e| !e.ok).count();
            let (outcome, round_outcome, reason) = if failed == 0 {
                (
                    StopOutcome::RolledBack,
                    RoundOutcome::RolledBack,
                    format!("已回滚 {} 把托管锁", round.rollback.len()),
                )
            } else {
                (
                    StopOutcome::RollbackIncomplete,
                    RoundOutcome::RollbackIncomplete,
                    format!("回滚未完成：{failed} 把托管锁未能解锁"),
                )
            };
            self.stop(outcome, round_outcome, reason, now, report);
            return;
        };
        let slot = inventory
            .slots
            .iter()
            .find(|s| s.index == record.item.index);
        let mut entry = RollbackEntry {
            item: record.item.clone(),
            ok: false,
            receipt: None,
            detail: None,
            at: now.text.clone(),
        };
        match slot {
            Some(slot) if record.item.same_as(slot) => {
                if !slot_locked(slot) {
                    entry.ok = true;
                    entry.detail = Some("已是未锁定".to_owned());
                } else {
                    let request = LockRequest {
                        round_id: round.id.clone(),
                        index: record.item.index,
                        uid_digest: record.item.uid_digest.clone(),
                        value: false,
                    };
                    match backend.set_lock(&request) {
                        Ok(result) => {
                            entry.ok =
                                matches!(result.outcome, LockOutcome::Written | LockOutcome::NoOp);
                            entry.receipt = result.receipt;
                            entry.detail = result.detail;
                        }
                        Err(ManagedError::Busy) => {
                            self.waiting_failed("等待其他操作结束".to_owned(), now, report);
                            return;
                        }
                        Err(error) => entry.detail = Some(error.to_string()),
                    }
                }
            }
            _ => entry.detail = Some("格子中的物品已变化，未解锁".to_owned()),
        }
        report.note(
            "rollback",
            format!(
                "解锁背包第 {} 格：{}",
                entry.item.index,
                if entry.ok { "成功" } else { "未完成" }
            ),
        );
        round.rollback.push(entry);
        report.changed = true;
        self.clear_hold(report);
    }
}

fn lock_outcome_name(outcome: LockOutcome) -> &'static str {
    match outcome {
        LockOutcome::Written => "written",
        LockOutcome::NoOp => "no_op",
        LockOutcome::Refused => "refused",
        LockOutcome::Failed => "failed",
        LockOutcome::RolledBack => "rolled_back",
    }
}
