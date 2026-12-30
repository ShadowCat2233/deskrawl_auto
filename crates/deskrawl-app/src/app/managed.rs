//! 托管模式的应用层（`docs/managed-spec.md`、`docs/executor-spec.md` 第 8 节）：
//! `managed` 文档、驱动任务、真实后端、执行器编排与接口数据。
//!
//! 加锁顺序：托管驱动锁（`managed_tick_lock`）→ 托管状态机（`managed`）→ 应用内部状态（`inner`）。
//! `managed_tick()` 在调用慢速后端（尤其是 `perform()`）时不持有 `managed` 锁，避免阻塞暂停/停止接口。
//! `state_json` 只读托管摘要（单独的锁），从不在持有内部状态时取托管状态机的锁。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use deskrawl_core::EnumKind;
use deskrawl_exec_proto::{
    ActionKey, ActionsFile, ArmPayload, Command as ExecCommand, Outcome as ProtoOutcome, Rarity,
    Request as ExecRequest, adapter_digest,
};
use deskrawl_managed::{
    BulkAction, BulkMode, BulkOutcome, BulkRequest, BulkResult, Command, CommandError,
    ExecutorStatus, LockRecord, LockRequest, LockResult, MANAGED_SCHEMA, MAX_LOCKS_PER_ROUND,
    Machine, MachineState, ManagedBackend, ManagedDocument, ManagedError, ManagedSettings, Now,
    Observation, Report, Status, StopOutcome, UnavailableReason, button_label, inventory_signature,
    make_plan, readiness, restore_state, slot_locked,
};
use deskrawl_store::{DocumentKind, Loaded, Store, StoreError};
use serde_json::{Value, json};

use super::{App, GameState, blocking, effective_language, lock, receipt_entry};
use crate::backend::assembly_fingerprint;
use crate::error::AppError;
use crate::executor::{
    CLAIM_TIMEOUT, DONE_TIMEOUT, EXEC_RECEIPT_SCHEMA, ExecBackupInfo, ExecCheck, ExecGameInfo,
    ExecReceipt, SendOutcome,
};
use crate::revision::DocStatus;

/// 状态改变后下一次推进的间隔（连续完成多个转换）。
const TICK_AFTER_CHANGE: Duration = Duration::from_millis(100);
/// 城镇整理/逐格加解锁阶段的推进间隔（避免每锁/解 1 格干等 2 秒）。
const TICK_TOWN_FAST: Duration = Duration::from_millis(120);
/// 切场稳定确认阶段的采样间隔（对齐 `STABILIZE_INTERVAL_MS = 500ms`）。
const TICK_STABILIZING: Duration = Duration::from_millis(500);
/// 等待中（观察、等待用户、战斗中）的轮询间隔。
const TICK_POLL: Duration = Duration::from_secs(2);
/// 未运行时的等待（命令会唤醒）。
const IDLE_WAIT: Duration = Duration::from_secs(3600);
/// `GET /api/v1/managed` 返回的最近轮次回执数。
const RECENT_RECEIPTS: usize = 10;
/// `Arm` 命令的等待超时。
pub(super) const ARM_TIMEOUT: Duration = Duration::from_secs(5);
/// `Probe` 命令的等待超时。
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// 托管状态机与 `managed` 文档的状态。
pub(super) struct ManagedSlot {
    machine: Machine,
    status: DocStatus,
    /// 每次收到用户控制命令（开始/暂停/停止/重置）时单调递增。
    control_gen: u64,
    /// 每次运行中修改托管设置或规则时单调递增，与控制命令区分避免热更新丢失状态跃迁。
    config_gen: u64,
}

impl ManagedSlot {
    pub(super) fn machine(&self) -> &Machine {
        &self.machine
    }
}

fn now() -> Now {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    Now {
        ms,
        text: deskrawl_adapt::time::now_rfc3339(),
    }
}

/// 读取 `managed` 文档并恢复状态（运行中或暂停 → 暂停，其余 → 未运行）。文档损坏或版本过新时
/// 以默认值运行，不覆盖文件。
pub(super) fn load(store: &Store) -> Result<ManagedSlot, AppError> {
    let (doc, status, present) = match store.load(DocumentKind::Managed) {
        Ok(Loaded::Missing) => (ManagedDocument::default(), DocStatus::Ok, false),
        Ok(Loaded::Present(doc)) => match doc.deserialize::<ManagedDocument>() {
            Ok(mut doc) => {
                doc.settings.deep.equip_upgrade.migrate_legacy_slot_keys();
                if doc.settings.validate().is_ok() {
                    (doc, DocStatus::Ok, true)
                } else {
                    (ManagedDocument::default(), DocStatus::Corrupt, true)
                }
            }
            _ => (ManagedDocument::default(), DocStatus::Corrupt, true),
        },
        Err(StoreError::Corrupt { .. } | StoreError::Migration { .. }) => {
            (ManagedDocument::default(), DocStatus::Corrupt, true)
        }
        Err(StoreError::TooNew { .. }) => (ManagedDocument::default(), DocStatus::TooNew, true),
        Err(other) => return Err(AppError::from_store(other)),
    };
    let restored = restore_state(doc.state.clone(), &now().text);
    if present && status == DocStatus::Ok && restored.status != doc.state.status {
        let next = ManagedDocument {
            state: restored.clone(),
            ..doc.clone()
        };
        store.save_managed_as(&next)?;
    }
    Ok(ManagedSlot {
        machine: Machine::new(doc.settings, restored),
        status,
        control_gen: 0,
        config_gen: 0,
    })
}

/// 托管摘要（`state` 的 `managed` 字段与 `managed` 事件）。
pub(super) fn summary(machine: &Machine) -> Value {
    let state = &machine.state;
    json!({
        "state": state.status,
        "round": state.round.as_ref().map_or(state.rounds, |r| r.number),
        "step": machine.step_text(),
        "reason": state.reason,
        "cycles": state.cycles,
    })
}

fn command_error(error: CommandError) -> AppError {
    match error {
        CommandError::Conflict(message) => AppError::Conflict(message),
        CommandError::Invalid(errors) => AppError::InvalidRequest(errors.join("；")),
    }
}

/// 经应用状态与 [`crate::GameBackend`] 实现的托管后端。
struct LiveBackend<'a> {
    app: &'a Arc<App>,
}

impl ManagedBackend for LiveBackend<'_> {
    fn now(&self) -> Now {
        now()
    }

    fn observe(&mut self) -> Result<Observation, ManagedError> {
        self.app.managed_observe()
    }

    fn set_lock(&mut self, request: &LockRequest) -> Result<LockResult, ManagedError> {
        self.app
            .managed_lock(
                &request.round_id,
                request.index,
                request.uid_digest.clone(),
                request.value,
            )
            .map_err(|error| match error {
                AppError::Busy => ManagedError::Busy,
                AppError::NotConnected => ManagedError::NotConnected,
                other => ManagedError::Read(other.to_string()),
            })
    }

    fn new_round_id(&mut self) -> Result<String, ManagedError> {
        self.app
            .store
            .new_receipt_id()
            .map_err(|e| ManagedError::Read(e.to_string()))
    }

    fn item_name(&self, asset: &str) -> Option<String> {
        let inner = self.app.inner();
        let language = effective_language(&inner)?;
        inner
            .item_catalog
            .as_ref()
            .and_then(|c| c.item_name(asset, &language))
            .map(str::to_owned)
    }

    fn button_label(&self, action: BulkAction, rarity: Option<&str>) -> String {
        let inner = self.app.inner();
        let language = effective_language(&inner);
        button_label(
            inner.item_catalog.as_ref(),
            language.as_deref(),
            action,
            rarity,
        )
    }

    fn executor_status(&mut self) -> ExecutorStatus {
        self.app.executor_status()
    }

    fn perform(&mut self, request: &BulkRequest) -> Result<BulkResult, ManagedError> {
        let op = self.app.begin("executor").map_err(|err| match err {
            AppError::Busy => ManagedError::Busy,
            other => ManagedError::Read(other.to_string()),
        })?;
        struct OpGuard<'a> {
            app: &'a App,
            id: String,
            finished: bool,
        }
        impl Drop for OpGuard<'_> {
            fn drop(&mut self) {
                if !self.finished {
                    self.app
                        .finish(&self.id, Err("托管批量执行异常中断".to_owned()));
                }
            }
        }
        let mut guard = OpGuard {
            app: self.app,
            id: op.id.clone(),
            finished: false,
        };
        let outcome = self.app.execute_bulk(request);
        guard.finished = true;
        match &outcome {
            Ok(res) => self.app.finish(
                &guard.id,
                Ok(res
                    .detail
                    .clone()
                    .unwrap_or_else(|| "托管批量执行完成".to_owned())),
            ),
            Err(err) => self.app.finish(&guard.id, Err(err.to_string())),
        }
        outcome
    }

    fn drag_confirmed(&self) -> bool {
        self.app.drag_confirmed.load(Ordering::SeqCst)
    }

    fn writes_allow_online(&self) -> bool {
        self.app.inner().settings.writes.allow_online
    }

    fn bulk_applied_before(&self) -> bool {
        self.app.bulk_applied_before().unwrap_or(false)
    }

    fn perform_native(
        &mut self,
        request: &deskrawl_managed::NativeRequest,
    ) -> Result<deskrawl_managed::NativeResult, ManagedError> {
        self.app.execute_native(request)
    }

    fn equipment_summary(
        &mut self,
    ) -> Result<Option<deskrawl_managed::EquippedSummary>, ManagedError> {
        self.app.managed_equipment_summary()
    }
}

/// 已就绪的执行器运行前提。
pub(super) struct ReadyExecutor {
    pub(super) pid: u32,
    #[allow(dead_code)]
    pub(super) game_build: Option<String>,
    pub(super) adapter_id: String,
    pub(super) actions: ActionsFile,
    pub(super) assembly_size: u64,
    pub(super) assembly_mtime: i64,
    pub(super) dll_path: PathBuf,
}

impl App {
    /// 启动托管驱动任务；服务退出时结束。
    pub(super) fn spawn_managed(self: &Arc<Self>) {
        let app = Arc::clone(self);
        tokio::spawn(async move {
            let mut wait = Duration::ZERO;
            loop {
                tokio::select! {
                    () = app.shutdown.triggered() => break,
                    () = app.managed_wake.notified() => {}
                    () = tokio::time::sleep(wait) => {}
                }
                let worker = Arc::clone(&app);
                wait = match blocking(move || Ok(worker.managed_tick())).await {
                    Ok(Some(delay)) => delay,
                    Ok(None) | Err(_) => IDLE_WAIT,
                };
            }
        });
    }

    /// 推进一次；未运行时返回 `None`，否则返回下一次推进前的等待时长。
    ///
    /// 在克隆的状态机副本上无锁执行 `tick`（`perform()` 最多耗时 12 秒以上），完成后再短锁合并，
    /// 保证暂停/停止/查询接口不会被长时间阻塞。使用单调递增的 `command_gen` 判断期间是否收到
    /// 任何用户命令，避免状态值恰好相同导致的 ABA 覆盖。
    fn managed_tick(self: &Arc<Self>) -> Option<Duration> {
        let _tick_guard = lock(&self.managed_tick_lock);
        let (mut machine_copy, before_control, before_config) = {
            let slot = lock(&self.managed);
            if !slot.machine.state.status.is_active() {
                return None;
            }
            (slot.machine.clone(), slot.control_gen, slot.config_gen)
        };
        let report = machine_copy.tick(&mut LiveBackend { app: self });
        let changed = report.changed;
        let mut slot = lock(&self.managed);
        if slot.control_gen == before_control {
            if slot.config_gen == before_config {
                // 期间没有收到任何用户命令或配置热更新，直接采用新状态。
                slot.machine = machine_copy;
            } else {
                // 期间仅发生热更新（修改规则或托管设置），绝不丢弃本轮 tick 的状态跃迁与终态停止；
                // 完整采纳新状态并保留新排队的待生效配置。
                let queued_settings = slot.machine.state.pending_settings.take();
                let queued_replan = slot.machine.state.pending_replan;
                slot.machine = machine_copy;
                if let Some(next_settings) = queued_settings {
                    if slot.machine.state.status.is_active() {
                        slot.machine.state.pending_settings = Some(next_settings);
                    } else {
                        slot.machine.settings = next_settings;
                    }
                }
                if queued_replan {
                    slot.machine.state.pending_replan = true;
                }
            }
        } else {
            // 期间用户发出了暂停/停止/重置等控制命令：保留用户控制意图，
            // 同时完整合并本次 tick 已对外生效的轮次事实与终态结果。
            merge_tick_facts(&mut slot.machine.state, &machine_copy.state);
        }
        if let Err(error) = self.apply_managed_report(&mut slot, report, false) {
            self.log(
                "managed",
                "save_failed",
                format!("托管状态保存失败：{error}"),
                json!({}),
            );
        }
        let status = slot.machine.state.status;
        if !status.is_active() {
            return None;
        }
        let next_wait = if changed {
            TICK_AFTER_CHANGE
        } else if matches!(
            status,
            Status::TownNativePrep
                | Status::UnlockingBatch
                | Status::Executing
                | Status::RollingBack
        ) {
            TICK_TOWN_FAST
        } else if status == Status::Stabilizing {
            TICK_STABILIZING
        } else {
            TICK_POLL
        };
        Some(next_wait)
    }

    /// 保存文档与轮次回执、写日志、推送 `managed` 与 `state` 事件。
    fn apply_managed_report(
        &self,
        slot: &mut ManagedSlot,
        report: Report,
        explicit: bool,
    ) -> Result<(), AppError> {
        let state = &slot.machine.state;
        let round = state.round.as_ref().map_or(state.rounds, |r| r.number);
        for note in &report.notes {
            self.log(
                "managed",
                note.event,
                note.message.clone(),
                json!({ "status": state.status, "round": round }),
            );
        }
        for receipt in &report.receipts {
            let value = serde_json::to_value(receipt).unwrap_or(Value::Null);
            if let Err(error) = self.store.write_receipt(&receipt.id, &value) {
                self.log(
                    "managed",
                    "receipt_failed",
                    format!("轮次回执 {} 保存失败：{error}", receipt.id),
                    json!({ "receipt": receipt.id }),
                );
            }
        }
        if !(report.changed || explicit) {
            return Ok(());
        }
        let saved = self.persist_managed(slot, explicit);
        let summary = summary(&slot.machine);
        *lock(&self.managed_summary) = summary.clone();
        self.emit("managed", summary.to_string());
        self.publish_state();
        saved
    }

    /// 保存 `managed` 文档。文档损坏或版本过新时只在用户明确保存（`explicit`）时写盘：损坏的
    /// 文件先由存储层备份，版本过新的文件被拒绝。
    fn persist_managed(&self, slot: &mut ManagedSlot, explicit: bool) -> Result<(), AppError> {
        let doc = ManagedDocument {
            schema: MANAGED_SCHEMA,
            settings: slot.machine.settings.clone(),
            state: slot.machine.state.clone(),
        };
        if slot.status == DocStatus::Ok {
            self.store.save_managed_as(&doc)?;
        } else if explicit {
            self.store.save_as(DocumentKind::Managed, &doc)?;
            slot.status = DocStatus::Ok;
        }
        Ok(())
    }

    /// 执行托管命令，返回 `GET /api/v1/managed` 的内容。
    pub async fn managed_command(self: &Arc<Self>, command: Command) -> Result<Value, AppError> {
        let app = Arc::clone(self);
        blocking(move || {
            if matches!(command, Command::Stop { .. } | Command::Reset) {
                app.drag_confirmed.store(false, Ordering::SeqCst);
            }
            if matches!(
                command,
                Command::Pause | Command::Stop { .. } | Command::Reset
            ) {
                app.close_cached_native_session();
            }
            let mut slot = lock(&app.managed);
            let report = slot
                .machine
                .command(command, &now())
                .map_err(command_error)?;
            slot.control_gen = slot.control_gen.wrapping_add(1);
            app.apply_managed_report(&mut slot, report, false)
        })
        .await?;
        self.managed_wake.notify_one();
        self.managed_json().await
    }

    /// 设置本次托管会话“没有在拖拽物品”的确认标志（D-023）。
    pub async fn set_drag_confirmed(self: &Arc<Self>, confirmed: bool) -> Result<Value, AppError> {
        self.drag_confirmed.store(confirmed, Ordering::SeqCst);
        self.log(
            "managed",
            "drag_confirm",
            if confirmed {
                "用户已确认本次会话没有在拖拽物品"
            } else {
                "用户已撤销拖拽确认"
            }
            .to_owned(),
            json!({ "confirmed": confirmed }),
        );
        self.managed_json().await
    }

    /// 修改托管设置（M10b 支持运行中热更新）并立即原子落盘。将 `auto_execute` 从 `false` 改为 `true` 时，
    /// 强制要求 `confirm_risk == true`。
    pub async fn managed_set_settings(
        self: &Arc<Self>,
        value: Value,
        confirm_risk: bool,
    ) -> Result<Value, AppError> {
        let settings = ManagedSettings::from_value(&value)
            .map_err(|errors| AppError::InvalidRequest(errors.join("；")))?;
        let allow_online = self.inner().settings.writes.allow_online;
        let tables = self.native_game_enum_tables();
        settings
            .deep
            .validate_with_catalog(&tables, allow_online)
            .map_err(|errors| AppError::InvalidRequest(errors.join("；")))?;
        let deep_risky = settings.deep.enabled
            && (settings.auto_execute
                || settings.deep.auto_reconnect
                || settings.deep.auto_open_chests
                || settings.deep.disposition.enabled
                || settings.deep.equip_upgrade.enabled);
        if deep_risky && !confirm_risk {
            return Err(AppError::InvalidRequest(
                "开启深度托管原生动作需要确认风险（confirm_risk: true）：开启后将自动调用游戏函数执行拾取、回城入图、开箱、换装、按品质处置或重连等操作，每次真实写入前会自动完整备份存档目录；换装与开箱请先在城镇小步验证"
                    .to_owned(),
            ));
        }
        let app = Arc::clone(self);
        blocking(move || {
            if !settings.deep.enabled {
                app.close_cached_native_session();
            }
            let mut slot = lock(&app.managed);
            let effective_auto = slot
                .machine
                .state
                .pending_settings
                .as_ref()
                .map_or(slot.machine.settings.auto_execute, |s| s.auto_execute);
            let enabling_auto = !effective_auto && settings.auto_execute;
            if enabling_auto && !confirm_risk {
                return Err(AppError::InvalidRequest(
                    "开启自动执行需要确认风险（confirm_risk: true）".to_owned(),
                ));
            }
            let applied_now = slot
                .machine
                .set_settings(settings.clone())
                .map_err(command_error)?;
            slot.config_gen = slot.config_gen.wrapping_add(1);
            if enabling_auto {
                app.log(
                    "managed",
                    "auto_execute_enabled",
                    "用户确认风险（D-022）并开启了自动执行批量动作".to_owned(),
                    json!({ "confirm_risk": true }),
                );
            }
            let suffix = if applied_now {
                ""
            } else {
                "（已暂存，待当前动作核验完成后生效）"
            };
            app.log(
                "managed",
                "settings_changed",
                format!(
                    "托管设置：{}，自动执行={}，等待超时 {} 分钟，最多 {} 轮，运行时间上限 {} 分钟{suffix}",
                    settings.action.label(),
                    settings.auto_execute,
                    settings.await_timeout_minutes,
                    settings.max_cycles,
                    settings.time_budget_minutes
                ),
                json!({ "settings": settings, "applied_now": applied_now }),
            );
            app.apply_managed_report(&mut slot, Report::default(), true)
        })
        .await?;
        self.managed_json().await
    }

    /// 规则更新后通知托管状态机在下一安全规划点生效（不打断在途动作）。
    pub(super) fn notify_managed_rules_changed(&self) {
        let mut slot = lock(&self.managed);
        if slot.machine.state.status.is_active() || slot.machine.state.status == Status::Paused {
            slot.machine.notify_rules_changed();
            slot.config_gen = slot.config_gen.wrapping_add(1);
            let summary = summary(&slot.machine);
            *lock(&self.managed_summary) = summary.clone();
            self.emit("managed", summary.to_string());
            self.log(
                "managed",
                "rules_queued",
                "规则已更新，将在当前动作核验完成后按新规则重新规划".to_owned(),
                json!({ "status": slot.machine.state.status }),
            );
        }
    }

    /// `GET /api/v1/managed` 的内容：设置、状态、执行器状态、只读预览与最近的轮次回执。
    pub async fn managed_json(self: &Arc<Self>) -> Result<Value, AppError> {
        let app = Arc::clone(self);
        blocking(move || app.managed_view()).await
    }

    fn managed_view(self: &Arc<Self>) -> Result<Value, AppError> {
        let (settings, state, status, step) = {
            let slot = lock(&self.managed);
            (
                slot.machine.settings.clone(),
                slot.machine.state.clone(),
                slot.status,
                slot.machine.step_text(),
            )
        };
        let settings_pending = state.pending_settings.is_some();
        let replan_pending = state.pending_replan;
        let preview = self.managed_preview(&settings);
        let executor_status = self.executor_status();
        let drag_confirmed = self.drag_confirmed.load(Ordering::SeqCst);
        let bulk_applied_before = self.bulk_applied_before().unwrap_or(false);
        let receipts: Vec<Value> = self
            .store
            .list_managed_receipts(RECENT_RECEIPTS, None)?
            .iter()
            .map(receipt_entry)
            .collect();
        Ok(json!({
            "document_status": status,
            "settings": settings,
            "settings_pending": settings_pending,
            "replan_pending": replan_pending,
            "state": state,
            "step": step,
            "executor_status": executor_status,
            "drag_confirmed": drag_confirmed,
            "bulk_applied_before": bulk_applied_before,
            "preview": preview,
            "receipts": receipts,
            "limits": {
                "max_locks_per_round": MAX_LOCKS_PER_ROUND,
                "await_timeout_minutes": [
                    deskrawl_managed::AWAIT_TIMEOUT_RANGE.start(),
                    deskrawl_managed::AWAIT_TIMEOUT_RANGE.end()
                ],
                "max_cycles": deskrawl_managed::MAX_CYCLES_LIMIT,
                "time_budget_minutes": deskrawl_managed::MAX_TIME_BUDGET_MINUTES,
            },
        }))
    }

    /// 供 API 单独触发一次 `dry_run` 或 `test` 模式的执行器调用（M8c-6 入口）。
    ///
    /// 与托管驱动锁及应用操作槽互斥，避免和活动中的托管任务或 M7 写批次争抢共享内存与存档备份。
    pub async fn run_executor_action(
        self: &Arc<Self>,
        action: BulkAction,
        rarity: Option<String>,
        mode: BulkMode,
    ) -> Result<Value, AppError> {
        if mode == BulkMode::Apply {
            return Err(AppError::InvalidRequest(
                "此接口仅允许 dry_run 或 test 模式；apply 请通过托管模式运行".to_owned(),
            ));
        }
        let app = Arc::clone(self);
        blocking(move || {
            let _tick_guard = lock(&app.managed_tick_lock);
            if lock(&app.managed).machine.state.status.is_active() {
                return Err(AppError::Busy);
            }
            let op = app.begin("executor")?;
            let outcome: Result<Value, AppError> = (|| {
                let obs = app
                    .managed_observe()
                    .map_err(|e| AppError::Game(e.to_string()))?;
                let sig = deskrawl_managed::inventory(&obs)
                    .map(inventory_signature)
                    .unwrap_or_default();
                let request = BulkRequest {
                    round_id: "manual".to_owned(),
                    action,
                    rarity,
                    mode,
                    expected_signature: sig,
                };
                let result = app
                    .execute_bulk(&request)
                    .map_err(|e| AppError::Game(e.to_string()))?;
                let receipt = app.store.read_receipt(&result.receipt)?;
                Ok(json!({
                    "result": result,
                    "receipt": receipt,
                }))
            })();
            match &outcome {
                Ok(_) => app.finish(&op.id, Ok("执行器调用完成".to_owned())),
                Err(err) => app.finish(&op.id, Err(err.to_string())),
            }
            outcome
        })
        .await
    }

    /// 只读预览：读取一次游戏状态与背包，按当前设置生成计划，不写入任何东西。
    /// 在线角色或写入不可用时计划照常生成，`summary` 以“若允许，将锁定 N 件”开头。
    fn managed_preview(self: &Arc<Self>, settings: &ManagedSettings) -> Value {
        if self.connected_session().is_none() {
            return json!({ "available": false, "error": AppError::NotConnected.to_string() });
        }
        let backend = LiveBackend { app: self };
        let obs = match self.managed_observe() {
            Ok(obs) => obs,
            Err(error) => return json!({ "available": false, "error": error.to_string() }),
        };
        let capacity = if obs.applied_before {
            MAX_LOCKS_PER_ROUND
        } else {
            1
        };
        let button = backend.button_label(settings.action, settings.salvage_rarity.as_deref());
        let names = |asset: &str| backend.item_name(asset);
        let plan = make_plan(&obs, settings, capacity, &now().text, &names, button);
        let save = obs
            .save
            .as_ref()
            .ok()
            .map(|s| json!({ "online": s.online, "playing": s.playing, "saving": s.saving }));
        json!({
            "available": true,
            "game": obs.status,
            "save": save,
            "readiness": readiness(&obs).err(),
            "write_refusal": obs.write_refusal,
            "applied_before": obs.applied_before,
            "summary": plan.as_ref().ok().map(deskrawl_managed::Plan::summary),
            "plan": plan.as_ref().ok(),
            "plan_error": plan.err(),
        })
    }

    /// 本数据目录中是否已有成功的执行器 `apply`（与 M7 `applied_before()` 严格隔离，D-023）。
    pub(super) fn bulk_applied_before(&self) -> Result<bool, AppError> {
        if let Some(done) = *lock(&self.bulk_applied) {
            return Ok(done);
        }
        let mut before: Option<String> = None;
        let done = 'scan: loop {
            let page = self
                .store
                .list_receipts(deskrawl_store::MAX_RECEIPT_LIMIT, before.as_deref())?;
            let Some(last) = page.last() else {
                break false;
            };
            for file in &page {
                let Ok(value) = &file.content else { continue };
                if value["kind"] == "executor"
                    && value["mode"] == "apply"
                    && value["outcome"] == "ok"
                {
                    break 'scan true;
                }
            }
            before = Some(last.id.clone());
        };
        *lock(&self.bulk_applied) = Some(done);
        Ok(done)
    }

    /// 解析执行器使用的 `(adapter_id, ActionsFile)`：
    /// - 已加载外部适配包时严格以该包的 `actions.json` 为准，缺失或缺少 `reads` 时拒绝启用，不回退；
    /// - 本机模式（未加载外部适配包）时在内存中调用 `deskrawl_game::discover_executor_entries`（D-004）。
    pub(super) fn resolve_executor_actions_for_native(
        &self,
    ) -> Result<(String, ActionsFile), String> {
        self.resolve_executor_actions()
    }

    fn resolve_executor_actions(&self) -> Result<(String, ActionsFile), String> {
        let pkg = {
            let inner = self.inner();
            inner
                .adapt
                .package
                .as_ref()
                .map(|p| (p.id.clone(), p.actions.clone()))
        };
        let (adapter_id, actions) = match pkg {
            Some((id, Some(actions))) => (id, actions),
            Some((id, None)) => {
                return Err(format!(
                    "已加载的适配包 {id} 缺少 actions.json（不回退本机生成）"
                ));
            }
            None => {
                let actions = self.backend.local_actions()?;
                ("local".to_owned(), actions)
            }
        };
        actions
            .validate()
            .map_err(|e| format!("执行器规则 actions.json 校验失败：{e}"))?;
        if actions.reads.is_none() {
            return Err("执行器规则缺少 reads.save_busy，拒绝启用（D-024）".to_owned());
        }
        Ok((adapter_id, actions))
    }

    /// 检查执行器是否满足全部启用前条件。
    pub(super) fn check_executor_ready(&self) -> Result<ReadyExecutor, String> {
        let (pid, game_build) = {
            let inner = self.inner();
            match &inner.game {
                GameState::Connected { pid, game_build } => (*pid, game_build.clone()),
                _ => return Err("尚未连接游戏".to_owned()),
            }
        };
        let executable = self
            .executable
            .as_deref()
            .ok_or_else(|| "无法确定程序路径，不能校验执行器组件".to_owned())?;
        let (dll_path, _digest) = self
            .executor
            .verify_dll(executable)
            .map_err(|e| e.to_string())?;
        let (adapter_id, actions) = self.resolve_executor_actions()?;
        let game_dir = self
            .backend
            .game_dir()
            .ok_or_else(|| "找不到游戏安装目录".to_owned())?;
        let (assembly_size, assembly_mtime) = assembly_fingerprint(&game_dir)?;
        let save = self
            .backend
            .save_state()
            .map_err(|e| format!("无法读取存档状态：{e}"))?;
        if !save.playing {
            return Err("游戏不在游玩状态".to_owned());
        }
        if save.saving {
            return Err("存档系统正在保存".to_owned());
        }
        let status = self
            .backend
            .game_state()
            .map_err(|e| format!("无法读取游戏状态：{e}"))?;
        if status.game_state.as_deref() != Some("Playing") {
            return Err(format!(
                "游戏不在游玩状态（{}）",
                status.game_state.as_deref().unwrap_or("未知")
            ));
        }
        if status.area.as_deref() != Some("Town") {
            return Err(format!(
                "不在城镇（当前区域 {}）",
                status.area.as_deref().unwrap_or("未知")
            ));
        }
        if status.run_active == Some(true) {
            return Err("正在一局中，不能执行批量动作".to_owned());
        }
        self.executor
            .window_available(pid)
            .map_err(|e| e.to_string())?;
        Ok(ReadyExecutor {
            pid,
            game_build,
            adapter_id,
            actions,
            assembly_size,
            assembly_mtime,
            dll_path,
        })
    }

    /// 实现 `ManagedBackend::executor_status`。
    pub(super) fn executor_status(&self) -> ExecutorStatus {
        match self.check_executor_ready() {
            Ok(_) => ExecutorStatus::Available,
            Err(reason) => ExecutorStatus::Unavailable(UnavailableReason::Other(reason)),
        }
    }

    /// 完整执行一次批量请求（`docs/executor-spec.md` 第 8 节 1–6 步）。
    pub(super) fn execute_bulk(&self, request: &BulkRequest) -> Result<BulkResult, ManagedError> {
        let started_at = now().text;
        let receipt_id = self
            .store
            .new_receipt_id()
            .map_err(|e| ManagedError::Read(e.to_string()))?;
        let allow_online = self.inner().settings.writes.allow_online;
        let drag_confirmed = self.drag_confirmed.load(Ordering::SeqCst);
        let auto_execute = lock(&self.managed).machine.settings.auto_execute;
        let round_locked: Vec<LockRecord> = lock(&self.managed)
            .machine
            .state
            .round
            .as_ref()
            .filter(|r| r.id == request.round_id)
            .map_or_else(Vec::new, |r| r.locked.clone());

        let mut receipt = ExecReceipt {
            schema: EXEC_RECEIPT_SCHEMA,
            id: receipt_id.clone(),
            kind: "executor",
            source: "executor",
            round_id: (request.round_id != "manual").then(|| request.round_id.clone()),
            mode: request.mode,
            action: request.action,
            rarity: request.rarity.clone(),
            game: ExecGameInfo {
                pid: None,
                game_build: None,
                adapter_id: "unknown".to_owned(),
                character_mode: None,
                online: None,
            },
            allow_online,
            drag_confirmed,
            signature_checked_by: "host",
            backup: None,
            before_signature: None,
            after_signature: None,
            preconditions: Vec::new(),
            outcome: BulkOutcome::Refused,
            returned: None,
            exception: None,
            detail: None,
            component_version: None,
            main_thread_ok: None,
            elapsed_us: None,
            unload_ok: None,
            module_gone: None,
            check_game: false,
            started_at: started_at.clone(),
            finished_at: started_at,
        };

        let check = |name: &'static str, ok: bool, detail: Option<String>| ExecCheck {
            check: name,
            ok,
            detail,
        };

        // ---- 1. 前置检查 ----
        let ready = match self.check_executor_ready() {
            Ok(r) => {
                receipt.game.pid = Some(r.pid);
                receipt.game.game_build = r.game_build.clone();
                receipt.game.adapter_id = r.adapter_id.clone();
                receipt
                    .preconditions
                    .push(check("executor_ready", true, None));
                r
            }
            Err(reason) => {
                receipt
                    .preconditions
                    .push(check("executor_ready", false, Some(reason.clone())));
                return Ok(self.finish_exec_receipt(receipt, BulkOutcome::Refused, Some(reason)));
            }
        };

        let save = match self.backend.save_state() {
            Ok(s) => {
                receipt.game.character_mode = Some(s.character_mode);
                receipt.game.online = Some(s.online);
                s
            }
            Err(e) => {
                let reason = format!("无法读取存档状态：{e}");
                receipt
                    .preconditions
                    .push(check("save_state", false, Some(reason.clone())));
                return Ok(self.finish_exec_receipt(receipt, BulkOutcome::Refused, Some(reason)));
            }
        };

        if save.online && !allow_online {
            let reason = AppError::OnlineCharacter.to_string();
            receipt
                .preconditions
                .push(check("allow_online", false, Some(reason.clone())));
            return Ok(self.finish_exec_receipt(receipt, BulkOutcome::Refused, Some(reason)));
        }
        receipt
            .preconditions
            .push(check("allow_online", true, None));

        if request.mode == BulkMode::Apply && !auto_execute {
            let reason = "设置中未打开自动执行".to_owned();
            receipt
                .preconditions
                .push(check("auto_execute", false, Some(reason.clone())));
            return Ok(self.finish_exec_receipt(receipt, BulkOutcome::Refused, Some(reason)));
        }

        if request.mode == BulkMode::Apply
            && request.action != BulkAction::Deposit
            && !self.bulk_applied_before().unwrap_or(false)
        {
            let reason = "本数据目录首次自动执行成功前只允许全部存入，分解与出售拒绝执行（D-023）"
                .to_owned();
            receipt.preconditions.push(check(
                "first_apply_deposit_only",
                false,
                Some(reason.clone()),
            ));
            return Ok(self.finish_exec_receipt(receipt, BulkOutcome::Refused, Some(reason)));
        }

        if request.mode != BulkMode::DryRun && !drag_confirmed {
            let reason = "本次会话尚未确认“没有在拖拽物品”（D-023）".to_owned();
            receipt
                .preconditions
                .push(check("drag_confirmed", false, Some(reason.clone())));
            return Ok(self.finish_exec_receipt(receipt, BulkOutcome::Refused, Some(reason)));
        }
        receipt.preconditions.push(check(
            "drag_confirmed",
            drag_confirmed || request.mode == BulkMode::DryRun,
            None,
        ));

        if self.executor.mouse_left_down() {
            let reason = "检测到鼠标左键正在按下，可能正在拖拽物品，已拒绝执行".to_owned();
            receipt
                .preconditions
                .push(check("mouse_left_up", false, Some(reason.clone())));
            return Ok(self.finish_exec_receipt(receipt, BulkOutcome::Refused, Some(reason)));
        }
        receipt
            .preconditions
            .push(check("mouse_left_up", true, None));

        let snapshot_before = match self.backend.snapshot() {
            Ok(s) => s,
            Err(e) => {
                let reason = format!("无法读取执行前背包：{e}");
                receipt
                    .preconditions
                    .push(check("inventory_before", false, Some(reason.clone())));
                return Ok(self.finish_exec_receipt(receipt, BulkOutcome::Refused, Some(reason)));
            }
        };
        let Some(inv_before) = snapshot_before
            .containers
            .iter()
            .find(|c| c.kind == deskrawl_core::ContainerKind::Inventory && c.available)
        else {
            let reason = "执行前背包不可读".to_owned();
            receipt
                .preconditions
                .push(check("inventory_before", false, Some(reason.clone())));
            return Ok(self.finish_exec_receipt(receipt, BulkOutcome::Refused, Some(reason)));
        };
        let before_sig = inventory_signature(inv_before);
        receipt.before_signature = Some(before_sig.clone());

        if request.mode == BulkMode::Apply && before_sig != request.expected_signature {
            let reason = format!(
                "执行前背包摘要不符（期望 {}，实际 {before_sig}）",
                request.expected_signature
            );
            receipt
                .preconditions
                .push(check("signature_before", false, Some(reason.clone())));
            return Ok(self.finish_exec_receipt(receipt, BulkOutcome::Refused, Some(reason)));
        }

        // 宿主侧再次核对本轮保留物品仍在原格且保持锁定（inventory_signature 不含锁定位）。
        if request.mode == BulkMode::Apply && !round_locked.is_empty() {
            let find = |index: u32| inv_before.slots.iter().find(|s| s.index == index);
            let unlocked = round_locked
                .iter()
                .filter(|r| {
                    !find(r.item.index).is_some_and(|s| r.item.same_as(s) && slot_locked(s))
                })
                .count();
            if unlocked > 0 {
                let reason = format!("宿主复核发现 {unlocked} 件保留物品不在原格或已解锁");
                receipt
                    .preconditions
                    .push(check("locked_items", false, Some(reason.clone())));
                return Ok(self.finish_exec_receipt(receipt, BulkOutcome::Refused, Some(reason)));
            }
            receipt
                .preconditions
                .push(check("locked_items", true, None));
        }

        // test 模式仅允许存入，且背包恰有一件未锁定物品（executor-spec 第 8 节）。
        if request.mode == BulkMode::Test {
            if request.action != BulkAction::Deposit {
                let reason = "test 模式只允许全部存入".to_owned();
                receipt
                    .preconditions
                    .push(check("test_mode", false, Some(reason.clone())));
                return Ok(self.finish_exec_receipt(receipt, BulkOutcome::Refused, Some(reason)));
            }
            let unlocked_items = inv_before
                .slots
                .iter()
                .filter(|s| s.item.is_some() && !slot_locked(s))
                .count();
            if unlocked_items != 1 {
                let reason =
                    format!("test 模式要求背包恰有 1 件未锁定物品（实际 {unlocked_items} 件）");
                receipt
                    .preconditions
                    .push(check("test_mode", false, Some(reason.clone())));
                return Ok(self.finish_exec_receipt(receipt, BulkOutcome::Refused, Some(reason)));
            }
            receipt.preconditions.push(check("test_mode", true, None));
        }

        let exec_command = match request.action {
            BulkAction::Deposit => ExecCommand::DepositAll,
            BulkAction::Sell => ExecCommand::SellAll,
            BulkAction::Salvage => {
                let Some(name) = request.rarity.as_deref() else {
                    let reason = "分解动作缺少品质名称".to_owned();
                    receipt
                        .preconditions
                        .push(check("rarity", false, Some(reason.clone())));
                    return Ok(self.finish_exec_receipt(
                        receipt,
                        BulkOutcome::Refused,
                        Some(reason),
                    ));
                };
                let value = self
                    .inner()
                    .enum_catalog
                    .as_ref()
                    .and_then(|c| c.value_of(EnumKind::Rarity, name));
                let raw_value = value.and_then(|v| u32::try_from(v).ok());
                let allowed_by_actions = raw_value.is_some_and(|v| {
                    ready
                        .actions
                        .entry(ActionKey::SalvageAllByRarity)
                        .is_some_and(|e| e.args.contains(&v))
                });
                let Some(rarity) = raw_value
                    .filter(|_| allowed_by_actions)
                    .and_then(Rarity::from_value)
                else {
                    let reason = format!("分解品质 {name} 不在执行器规则允许的参数列表中");
                    receipt
                        .preconditions
                        .push(check("rarity", false, Some(reason.clone())));
                    return Ok(self.finish_exec_receipt(
                        receipt,
                        BulkOutcome::Refused,
                        Some(reason),
                    ));
                };
                ExecCommand::SalvageAll { rarity }
            }
        };

        // ---- 2. 每次 apply / test 前单独备份存档目录 ----
        if matches!(request.mode, BulkMode::Apply | BulkMode::Test) {
            let backup = self.backend.save_directories().and_then(|dirs| {
                let context = json!({
                    "executor_receipt": receipt.id,
                    "round_id": receipt.round_id,
                    "mode": request.mode,
                    "action": request.action,
                    "game_build": receipt.game.game_build,
                    "character_mode": save.character_mode,
                });
                self.store
                    .backup_game_saves(&dirs, &context)
                    .map_err(AppError::from)
            });
            match backup {
                Ok(b) => {
                    receipt.backup = Some(ExecBackupInfo {
                        id: b.id,
                        path: b.path.display().to_string(),
                        files: b.files,
                        bytes: b.bytes,
                    });
                    receipt.preconditions.push(check("backup", true, None));
                }
                Err(e) => {
                    let reason = format!("游戏存档备份失败，已取消执行：{e}");
                    receipt
                        .preconditions
                        .push(check("backup", false, Some(reason.clone())));
                    return Ok(self.finish_exec_receipt(
                        receipt,
                        BulkOutcome::Refused,
                        Some(reason),
                    ));
                }
            }
        }

        // ---- 3. 安装钩子并发送 Probe / Arm / 命令 ----
        // 先释放长驻原生会话的钩子，避免与本次批量会话双钩子冲突。
        self.close_cached_native_session();
        let mut session = match self.executor.open_session(ready.pid, &ready.dll_path) {
            Ok(s) => s,
            Err(e) => {
                let reason = format!("无法启动执行器会话：{e}");
                return Ok(self.finish_exec_receipt(
                    receipt,
                    BulkOutcome::NotStarted,
                    Some(reason),
                ));
            }
        };

        let digest = adapter_digest(&ready.adapter_id);
        let outcome_result: (BulkOutcome, Option<String>) = (|| {
            if request.mode == BulkMode::DryRun {
                let probe_req = ExecRequest {
                    command: ExecCommand::Probe,
                    adapter_digest: digest,
                    expected_signature: 0,
                    deadline_ms: self
                        .executor
                        .monotonic_ms()
                        .saturating_add(PROBE_TIMEOUT.as_millis() as u64),
                };
                return match session.send(&probe_req, CLAIM_TIMEOUT, PROBE_TIMEOUT) {
                    Ok(SendOutcome::Responded(resp)) => {
                        receipt.component_version = Some(format!(
                            "{}.{}.{}",
                            resp.component_version.major,
                            resp.component_version.minor,
                            resp.component_version.patch
                        ));
                        receipt.main_thread_ok = Some(resp.main_thread_ok);
                        receipt.elapsed_us = Some(resp.elapsed_us);
                        receipt.exception = resp.exception.clone();
                        match resp.outcome {
                            ProtoOutcome::Ok => (
                                BulkOutcome::NoOp,
                                Some("预演成功：Probe 与前置检查通过，未调用游戏方法".to_owned()),
                            ),
                            ProtoOutcome::Refused(r) => {
                                (BulkOutcome::Refused, Some(format!("Probe 被拒绝：{r:?}")))
                            }
                            other => (BulkOutcome::Failed, Some(format!("Probe 失败：{other:?}"))),
                        }
                    }
                    Ok(SendOutcome::NotClaimed) => {
                        (BulkOutcome::NotStarted, Some("Probe 未被领取".to_owned()))
                    }
                    Ok(SendOutcome::TimedOut) => {
                        (BulkOutcome::Unknown, Some("Probe 超时".to_owned()))
                    }
                    Err(e) => (BulkOutcome::Failed, Some(format!("Probe 出错：{e}"))),
                };
            }

            let arm_payload = match ArmPayload::from_actions(
                &ready.adapter_id,
                ready.assembly_size,
                ready.assembly_mtime,
                &ready.actions,
            ) {
                Ok(p) => p,
                Err(e) => {
                    return (
                        BulkOutcome::Refused,
                        Some(format!("构造 Arm 载荷失败：{e}")),
                    );
                }
            };
            let arm_req = ExecRequest {
                command: ExecCommand::Arm(arm_payload),
                adapter_digest: digest,
                expected_signature: 0,
                deadline_ms: self
                    .executor
                    .monotonic_ms()
                    .saturating_add(ARM_TIMEOUT.as_millis() as u64),
            };
            match session.send(&arm_req, CLAIM_TIMEOUT, ARM_TIMEOUT) {
                Ok(SendOutcome::Responded(resp)) => {
                    receipt.component_version = Some(format!(
                        "{}.{}.{}",
                        resp.component_version.major,
                        resp.component_version.minor,
                        resp.component_version.patch
                    ));
                    receipt.main_thread_ok = Some(resp.main_thread_ok);
                    if resp.outcome != ProtoOutcome::Ok {
                        receipt.exception = resp.exception.clone();
                        return (
                            BulkOutcome::Refused,
                            Some(
                                resp.exception
                                    .unwrap_or_else(|| format!("Arm 被拒绝：{:?}", resp.outcome)),
                            ),
                        );
                    }
                }
                Ok(SendOutcome::NotClaimed) => {
                    return (
                        BulkOutcome::NotStarted,
                        Some("Arm 请求在 2 秒内未被游戏主线程领取".to_owned()),
                    );
                }
                Ok(SendOutcome::TimedOut) => {
                    return (
                        BulkOutcome::Failed,
                        Some("Arm 请求超时（尚未发送批量命令）".to_owned()),
                    );
                }
                Err(e) => {
                    return (BulkOutcome::Failed, Some(format!("Arm 失败：{e}")));
                }
            }

            // 投递前一刻再次只读核对背包摘要与锁定标志，然后向共享内存写 expected_signature = 0（D-024）。
            if let Ok(snap_now) = self.backend.snapshot()
                && let Some(inv_now) = snap_now
                    .containers
                    .iter()
                    .find(|c| c.kind == deskrawl_core::ContainerKind::Inventory && c.available)
            {
                let sig_now = inventory_signature(inv_now);
                if sig_now != before_sig {
                    return (
                        BulkOutcome::Refused,
                        Some("Arm 后背包发生变化，已取消投递批量命令".to_owned()),
                    );
                }
                if request.mode == BulkMode::Apply && !round_locked.is_empty() {
                    let find = |index: u32| inv_now.slots.iter().find(|s| s.index == index);
                    let unlocked = round_locked
                        .iter()
                        .filter(|r| {
                            !find(r.item.index).is_some_and(|s| r.item.same_as(s) && slot_locked(s))
                        })
                        .count();
                    if unlocked > 0 {
                        return (
                            BulkOutcome::Refused,
                            Some(format!("Arm 后发现 {unlocked} 件保留物品已解锁或不在原格")),
                        );
                    }
                }
            } else {
                return (
                    BulkOutcome::Refused,
                    Some("投递前无法再次读取背包，已取消执行".to_owned()),
                );
            }

            let cmd_req = ExecRequest {
                command: exec_command,
                adapter_digest: digest,
                // D-024：背包一致性已由宿主前后只读核对，此处必须写 0。
                expected_signature: 0,
                deadline_ms: self
                    .executor
                    .monotonic_ms()
                    .saturating_add(DONE_TIMEOUT.as_millis() as u64),
            };
            match session.send(&cmd_req, CLAIM_TIMEOUT, DONE_TIMEOUT) {
                Ok(SendOutcome::Responded(resp)) => {
                    receipt.elapsed_us = Some(resp.elapsed_us);
                    receipt.main_thread_ok = Some(resp.main_thread_ok);
                    receipt.exception = resp.exception.clone();
                    match resp.outcome {
                        ProtoOutcome::Ok => {
                            receipt.returned = Some((resp.returned_a, resp.returned_b));
                            (BulkOutcome::Ok, None)
                        }
                        ProtoOutcome::NoOp => {
                            receipt.returned = Some((resp.returned_a, resp.returned_b));
                            (BulkOutcome::NoOp, Some("没有可处理的物品".to_owned()))
                        }
                        ProtoOutcome::NotStarted => {
                            (BulkOutcome::NotStarted, Some("组件未开始执行".to_owned()))
                        }
                        ProtoOutcome::Refused(r) => {
                            (BulkOutcome::Refused, Some(format!("执行器拒绝执行：{r:?}")))
                        }
                        ProtoOutcome::Failed(f) => (
                            BulkOutcome::Failed,
                            resp.exception
                                .clone()
                                .or_else(|| Some(format!("执行器失败：{f:?}"))),
                        ),
                        ProtoOutcome::Unknown => (
                            BulkOutcome::Unknown,
                            Some("组件返回结果未知，请在游戏中检查背包与仓库".to_owned()),
                        ),
                    }
                }
                Ok(SendOutcome::NotClaimed) => (
                    BulkOutcome::NotStarted,
                    Some("批量命令在 2 秒内未被领取，已撤销（未执行）".to_owned()),
                ),
                Ok(SendOutcome::TimedOut) => (
                    BulkOutcome::Unknown,
                    Some("批量命令已被领取但 10 秒内未完成：结果未知，请在游戏中检查".to_owned()),
                ),
                Err(e) => (
                    BulkOutcome::Unknown,
                    Some(format!("等待执行响应出错：{e}；请在游戏中检查")),
                ),
            }
        })();

        // ---- 4. 读回背包计算 after_signature ----
        if let Ok(snap_after) = self.backend.snapshot() {
            if let Some(inv_after) = snap_after
                .containers
                .iter()
                .find(|c| c.kind == deskrawl_core::ContainerKind::Inventory && c.available)
            {
                receipt.after_signature = Some(inventory_signature(inv_after));
            }
            let at = snap_after.captured_at.clone();
            self.inner().snapshot = Some(snap_after);
            self.publish_snapshot(&at);
        }

        // ---- 5. 无论结果如何，始终 Unload 并移除钩子 ----
        let close = session.close();
        receipt.unload_ok = Some(close.unload_ok);
        receipt.module_gone = close.module_gone;
        let mut detail = outcome_result.1;
        if let Some(close_detail) = close.detail {
            detail = Some(match detail {
                Some(d) => format!("{d}；卸载提示：{close_detail}"),
                None => format!("卸载提示：{close_detail}"),
            });
        }

        Ok(self.finish_exec_receipt(receipt, outcome_result.0, detail))
    }

    fn finish_exec_receipt(
        &self,
        mut receipt: ExecReceipt,
        outcome: BulkOutcome,
        detail: Option<String>,
    ) -> BulkResult {
        receipt.outcome = outcome;
        receipt.detail = detail;
        receipt.check_game = outcome == BulkOutcome::Unknown;
        receipt.finished_at = now().text;
        if receipt.mode == BulkMode::Apply && outcome == BulkOutcome::Ok {
            *lock(&self.bulk_applied) = Some(true);
        }
        if let Err(error) = self.store.write_receipt(&receipt.id, &receipt.to_value()) {
            self.log(
                "executor",
                "receipt_failed",
                format!("执行回执 {} 保存失败：{error}", receipt.id),
                json!({ "receipt": receipt.id }),
            );
        }
        self.log(
            "executor",
            "bulk",
            format!(
                "执行器 {}（{:?}）：{}（回执 {}）",
                receipt.action.label(),
                receipt.mode,
                outcome.name(),
                receipt.id
            ),
            json!({
                "receipt": receipt.id,
                "mode": receipt.mode,
                "action": receipt.action,
                "outcome": outcome,
                "unload_ok": receipt.unload_ok,
                "module_gone": receipt.module_gone,
                "check_game": receipt.check_game,
            }),
        );
        self.emit(
            "receipt",
            json!({ "id": receipt.id, "kind": "executor", "outcome": outcome }).to_string(),
        );
        BulkResult {
            outcome,
            returned: receipt.returned,
            before_signature: receipt.before_signature,
            after_signature: receipt.after_signature,
            exception: receipt.exception,
            detail: receipt.detail,
            receipt: receipt.id,
        }
    }

    /// 读取一次观察，并把快照与写入前置状态同步到应用状态。
    fn managed_observe(&self) -> Result<Observation, ManagedError> {
        let session = self.connected_session().ok_or(ManagedError::NotConnected)?;
        let status = self
            .backend
            .game_state()
            .map_err(|e| self.managed_read_error(session, e))?;
        let snapshot = match self.backend.snapshot() {
            Ok(snapshot) => Ok(snapshot),
            Err(error @ AppError::GameLost { .. }) => {
                return Err(self.managed_read_error(session, error));
            }
            Err(error) => Err(error.to_string()),
        };
        let blocker = self.backend.write_blocker();
        let save = self.backend.save_state().map_err(|e| e.to_string());
        let applied_before = self.applied_before().unwrap_or(false);
        let extras = self.native_obs_extras();
        let equipment = self.managed_equipment_summary().ok().flatten();
        let mut inner = self.inner();
        if inner.session != session {
            return Err(ManagedError::NotConnected);
        }
        inner.last_area.clone_from(&status.area);
        if let Ok(snapshot) = &snapshot {
            inner.snapshot = Some(snapshot.clone());
        }
        inner.write_blocker.clone_from(&blocker);
        inner.save_state = Some(save.clone());
        let catalog = inner
            .enum_catalog
            .clone()
            .ok_or_else(|| ManagedError::Read("枚举目录尚未就绪".to_owned()))?;
        let write_refusal = blocker
            .map(|reason| format!("写入功能不可用：{reason}"))
            .or_else(|| match &save {
                Ok(state) if state.online && !inner.settings.writes.allow_online => {
                    Some(AppError::OnlineCharacter.to_string())
                }
                _ => None,
            });
        let game_build = match &inner.game {
            GameState::Connected { game_build, .. } => game_build.clone(),
            _ => None,
        };
        let item_catalog = inner.item_catalog.clone();
        Ok(Observation {
            game_build,
            save,
            status,
            snapshot,
            rules: inner.rules.clone(),
            catalog,
            item_catalog,
            write_refusal,
            applied_before,
            equipment,
            maps: extras.maps,
            world_difficulties: extras.world_difficulties,
            equip_slot_ids: extras.equip_slot_ids,
            hero_classes: extras.hero_classes,
            character_modes: extras.character_modes,
        })
    }

    fn managed_read_error(&self, session: u64, error: AppError) -> ManagedError {
        match error {
            AppError::NotConnected => ManagedError::NotConnected,
            AppError::GameLost { .. } => {
                self.mark_game_lost(session, &error);
                ManagedError::Read(error.to_string())
            }
            other => ManagedError::Read(other.to_string()),
        }
    }
}

/// 无锁 `tick` 期间收到了用户控制命令（暂停/停止/重置等）时，将本次 `tick` 对外部已生效的轮次事实
/// 与不可掩盖的终态结果合并回当前状态，避免丢失刚完成的锁定、回滚、提交、执行或核验记录。
fn merge_tick_facts(dst: &mut MachineState, src: &MachineState) {
    if dst.status == Status::Idle {
        // 用户已重置，不把旧轮次写回。
        return;
    }
    let escalate_stop = matches!(
        src.stop,
        Some(
            StopOutcome::Critical
                | StopOutcome::ExecutorUnknown
                | StopOutcome::ExecutorFailed
                | StopOutcome::ExecutorRefused
                | StopOutcome::ExecutorNotStarted
                | StopOutcome::Failed
        )
    );
    match (dst.round.as_mut(), src.round.as_ref()) {
        (Some(dst_r), Some(src_r)) if dst_r.id == src_r.id => {
            if dst_r.plan.is_none() && src_r.plan.is_some() {
                dst_r.plan = src_r.plan.clone();
            }
            if src_r.steps.len() > dst_r.steps.len() {
                dst_r.steps = src_r.steps.clone();
                if dst.step.is_some() {
                    dst.step = src.step;
                }
            }
            if src_r.locked.len() > dst_r.locked.len() {
                dst_r.locked = src_r.locked.clone();
            }
            if dst_r.commit.is_none() && src_r.commit.is_some() {
                dst_r.commit = src_r.commit.clone();
                // 若并发触发了“停止并回滚”，但本轮刚刚越过提交点，绝不能再解锁已提交轮次。
                if dst.status == Status::RollingBack {
                    dst.status = Status::Stopped;
                    dst.stop = Some(StopOutcome::UserStopped);
                    dst.rolling_back = false;
                    dst.reason = Some(
                        "本轮已越过提交点，已改为停止而不回滚（请在游戏内确认状态）".to_owned(),
                    );
                }
            }
            if src_r.bulk.len() > dst_r.bulk.len() {
                dst_r.bulk = src_r.bulk.clone();
            }
            if dst_r.verification.is_none() && src_r.verification.is_some() {
                dst_r.verification = src_r.verification.clone();
            }
            if src_r.rollback.len() > dst_r.rollback.len() {
                dst_r.rollback = src_r.rollback.clone();
            }
            dst.not_started = src.not_started;
            // 若 tick 检测到严重或执行器终态异常，绝不能被并发暂停掩盖。
            if escalate_stop && dst.status != Status::Stopped {
                dst.status = Status::Stopped;
                dst.stop = src.stop;
                dst.rolling_back = false;
                dst.reason = src.reason.clone();
            }
        }
        // tick 刚刚完成了整轮核验并清空了 round：保留完成计数与基线，避免下次恢复后重复核验。
        (Some(_), None) if src.cycles > dst.cycles || src.baseline != dst.baseline => {
            dst.cycles = dst.cycles.max(src.cycles);
            dst.baseline = src.baseline.clone();
            dst.round = None;
            dst.step = None;
            if escalate_stop && dst.status != Status::Stopped {
                dst.status = Status::Stopped;
                dst.stop = src.stop;
                dst.rolling_back = false;
                dst.reason = src.reason.clone();
            }
        }
        (None, Some(src_r))
            if dst.status == Status::Paused
                && src_r.outcome.is_none()
                && (!src_r.locked.is_empty() || src_r.plan.is_some()) =>
        {
            dst.round = Some(src_r.clone());
            dst.rounds = dst.rounds.max(src.rounds);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use deskrawl_managed::{Commit, ItemRef, RollbackEntry, Round};

    fn sample_round(id: &str) -> Round {
        Round::new(id.to_owned(), 1, "2026-12-25T00:00:00Z")
    }

    fn sample_lock(index: u32) -> LockRecord {
        LockRecord {
            item: ItemRef {
                index,
                uid_digest: Some("abcd".to_owned()),
                asset: Some("Sword".to_owned()),
                name: Some("剑".to_owned()),
                rarity: None,
            },
            receipt: Some(format!("r-{index}")),
            at: "2026-12-25T00:00:01Z".to_owned(),
        }
    }

    #[test]
    fn merge_tick_facts_preserves_locks_rollbacks_and_commit_on_concurrent_pause() {
        let mut dst = MachineState {
            status: Status::Paused,
            round: Some(sample_round("m-1")),
            ..MachineState::default()
        };
        let mut src_round = sample_round("m-1");
        src_round.locked.push(sample_lock(0));
        src_round.locked.push(sample_lock(3));
        src_round.commit = Some(Commit {
            at: "2026-12-25T00:00:02Z".to_owned(),
            since_ms: 2000,
            signature: "sig-1".to_owned(),
            button: "全部存入".to_owned(),
            action: BulkAction::Deposit,
            affected: 2,
            auto: true,
            manual: None,
        });
        src_round.rollback.push(RollbackEntry {
            item: sample_lock(0).item,
            receipt: Some("rb-0".to_owned()),
            ok: true,
            detail: None,
            at: "2026-12-25T00:00:03Z".to_owned(),
        });
        let src = MachineState {
            status: Status::AwaitingUser,
            round: Some(src_round),
            not_started: 2,
            ..MachineState::default()
        };

        merge_tick_facts(&mut dst, &src);
        assert_eq!(dst.status, Status::Paused, "保留用户的暂停指令");
        let r = dst.round.as_ref().unwrap();
        assert_eq!(r.locked.len(), 2, "并发暂停不得丢失 tick 中刚写入的锁记录");
        assert!(r.commit.is_some(), "并发暂停不得丢失提交点");
        assert_eq!(r.rollback.len(), 1, "并发暂停不得丢失回滚记录");
        assert_eq!(dst.not_started, 2);
    }

    #[test]
    fn merge_tick_facts_escalates_critical_stop_and_respects_reset() {
        let mut dst = MachineState {
            status: Status::Paused,
            round: Some(sample_round("m-2")),
            ..MachineState::default()
        };
        let src = MachineState {
            status: Status::Stopped,
            stop: Some(StopOutcome::Critical),
            reason: Some("保留物品丢失".to_owned()),
            round: Some(sample_round("m-2")),
            ..MachineState::default()
        };
        merge_tick_facts(&mut dst, &src);
        assert_eq!(dst.status, Status::Stopped);
        assert_eq!(dst.stop, Some(StopOutcome::Critical));

        // Reset（Idle）后绝不把旧轮次合并回来。
        let mut idle = MachineState {
            status: Status::Idle,
            round: None,
            ..MachineState::default()
        };
        merge_tick_facts(&mut idle, &src);
        assert!(idle.round.is_none());
        assert_eq!(idle.status, Status::Idle);
    }
}
