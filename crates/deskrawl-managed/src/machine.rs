//! 状态机（`docs/managed-spike.md` 第 5.2 节，按 `docs/managed-spec.md` 的决定调整）。
//!
//! 每次 [`Machine::tick`] 读取一次观察并至多写入一项，因此暂停、停止等命令总在两步之间生效。
//! 提交点是进入 `AwaitingUser`：之前的锁定都可以回滚，之后只能停止。

use serde::{Deserialize, Serialize};

use crate::backend::{LockOutcome, LockRequest, ManagedBackend, ManagedError, Now, Observation};
use crate::plan::{
    StepOutcome, inventory, inventory_signature, make_plan, read_problem, readiness, slot_locked,
    static_checks,
};
use crate::round::{
    Commit, LockRecord, Note, ROUND_RECEIPT_SCHEMA, RollbackEntry, Round, RoundOutcome,
    RoundReceipt, Verification,
};
use crate::settings::{MAX_LOCKS_PER_ROUND, ManagedSettings};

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
    /// 核验。
    Verifying,
    /// 暂停。
    Paused,
    /// 回滚本轮的托管锁。
    RollingBack,
    /// 本次运行结束。
    Stopped,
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
            Self::Verifying => "核验中",
            Self::Paused => "已暂停",
            Self::RollingBack => "回滚中",
            Self::Stopped => "已停止",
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
    /// 最近一次改变的时间。
    pub updated_at: Option<String>,
}

/// 程序启动时恢复状态：运行中或暂停一律恢复为 `Paused`，其余为 `Idle`；不会自动继续。
pub fn restore_state(mut state: MachineState, now: &str) -> MachineState {
    state.waiting = None;
    state.waiting_since_ms = None;
    if state.status.is_active() || state.status == Status::Paused {
        let reason = "程序重启后暂停：点击“继续”会重新检查并重新计划".to_owned();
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
    fn note(&mut self, event: &'static str, message: String) {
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
                format!(
                    "请在游戏中按“{}”（预计处理至多 {} 件）",
                    c.button, c.affected
                )
            }),
            Status::RollingBack => {
                round.map(|r| format!("回滚第 {}/{} 件", r.rollback.len() + 1, r.locked.len()))
            }
            _ => self.state.waiting.clone(),
        }
    }

    /// 修改设置：运行中拒绝。
    pub fn set_settings(&mut self, settings: ManagedSettings) -> Result<(), CommandError> {
        if self.state.status.is_active() {
            return Err(CommandError::Conflict(
                "托管运行中不能修改设置，请先暂停".to_owned(),
            ));
        }
        settings.validate().map_err(CommandError::Invalid)?;
        self.settings = settings;
        Ok(())
    }

    // ---- 状态转换的公共部分 ----

    fn set(&mut self, status: Status, now: &Now, report: &mut Report) {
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
            mode: "live",
            game_build: self.state.game_build.clone(),
            round,
            written_at: now.text.clone(),
        })
    }

    fn emit_receipt(&self, now: &Now, report: &mut Report) {
        if let Some(receipt) = self.receipt(now) {
            report.receipts.push(receipt);
        }
    }

    fn pause(&mut self, reason: String, now: &Now, report: &mut Report) {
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

    fn stop(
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
                self.set(Status::Idle, now, &mut report);
            }
        }
        Ok(report)
    }

    // ---- 推进 ----

    /// 推进一步：读取一次观察，至多写入一项。不在运行时什么也不做。
    pub fn tick(&mut self, backend: &mut dyn ManagedBackend) -> Report {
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
            Status::Checking => self.check(&obs, &now, &mut report),
            Status::Observing => self.observe(&obs, backend, &now, &mut report),
            Status::Planning => self.plan(&obs, backend, &now, &mut report),
            Status::Executing => self.execute(&obs, backend, &now, &mut report),
            Status::AwaitingUser => self.await_user(&obs, &now, &mut report),
            Status::Verifying => self.verify(&obs, &now, &mut report),
            Status::RollingBack => self.roll_back(&obs, backend, &now, &mut report),
            Status::Idle | Status::Paused | Status::Stopped => {}
        }
        report
    }

    fn over_budget(&self, now: &Now) -> bool {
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

    fn check(&mut self, obs: &Observation, now: &Now, report: &mut Report) {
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
        let round = self.state.round.as_mut().filter(|r| r.outcome.is_none());
        let next = match round {
            Some(r) => match &mut r.commit {
                Some(commit) => {
                    commit.since_ms = now.ms;
                    Status::AwaitingUser
                }
                None => Status::Planning,
            },
            None => {
                self.state.round = None;
                Status::Observing
            }
        };
        self.set(next, now, report);
    }

    fn observe(
        &mut self,
        obs: &Observation,
        backend: &mut dyn ManagedBackend,
        now: &Now,
        report: &mut Report,
    ) {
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
            self.commit(signature, now, report);
        }
    }

    /// 计划中的锁定全部完成：没有可处理的物品时结束本轮，否则进入提交点等待用户。
    fn commit(&mut self, signature: String, now: &Now, report: &mut Report) {
        let Some(plan) = self.state.round.as_ref().and_then(|r| r.plan.clone()) else {
            self.set(Status::Observing, now, report);
            return;
        };
        if plan.affected.is_empty() {
            self.finish_round(RoundOutcome::NothingToDo, signature, now, report);
            return;
        }
        let commit = Commit {
            at: now.text.clone(),
            since_ms: now.ms,
            signature,
            button: plan.button.clone(),
            action: plan.action,
            affected: u32::try_from(plan.affected.len()).unwrap_or(u32::MAX),
        };
        report.note(
            "commit",
            format!(
                "提交点：请在游戏中按“{}”，预计处理至多 {} 件",
                commit.button, commit.affected
            ),
        );
        if let Some(round) = &mut self.state.round {
            round.commit = Some(commit);
        }
        self.state.step = None;
        self.set(Status::AwaitingUser, now, report);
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
        let index = self.state.step.unwrap_or(0) as usize;
        let Some(round) = &mut self.state.round else {
            self.set(Status::Observing, now, report);
            return;
        };
        let Some(step) = round.plan.as_mut().and_then(|p| p.locks.get_mut(index)) else {
            self.after_steps(signature, now, report);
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
            self.after_steps(signature, now, report);
        }
    }

    fn after_steps(&mut self, signature: String, now: &Now, report: &mut Report) {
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
        self.commit(signature, now, report);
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
        round.verification = Some(Verification {
            at: now.text.clone(),
            checked: u32::try_from(round.locked.len()).unwrap_or(u32::MAX),
            missing,
            processed: u32::try_from(processed).unwrap_or(u32::MAX),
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
