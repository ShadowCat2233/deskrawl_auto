//! 托管模式的应用层（`docs/managed-spec.md`）：`managed` 文档、驱动任务、真实后端与接口数据。
//!
//! 加锁顺序：托管状态机 → 应用内部状态。`state_json` 只读托管摘要（单独的锁），从不在持有内部
//! 状态时取托管状态机的锁。

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use deskrawl_managed::{
    BulkAction, Command, CommandError, LockRequest, LockResult, MANAGED_SCHEMA,
    MAX_LOCKS_PER_ROUND, Machine, ManagedBackend, ManagedDocument, ManagedError, ManagedSettings,
    Now, Observation, Report, button_label, make_plan, readiness, restore_state,
};
use deskrawl_store::{DocumentKind, Loaded, Store, StoreError};
use serde_json::{Value, json};

use super::{App, GameState, blocking, effective_language, lock, receipt_entry};
use crate::error::AppError;
use crate::revision::DocStatus;

/// 状态改变后下一次推进的间隔（连续完成多个转换）。
const TICK_AFTER_CHANGE: Duration = Duration::from_millis(100);
/// 等待中（观察、等待用户）的轮询间隔。
const TICK_POLL: Duration = Duration::from_secs(2);
/// 未运行时的等待（命令会唤醒）。
const IDLE_WAIT: Duration = Duration::from_secs(3600);
/// `GET /api/v1/managed` 返回的最近轮次回执数。
const RECENT_RECEIPTS: usize = 10;

/// 托管状态机与 `managed` 文档的状态。
pub(super) struct ManagedSlot {
    machine: Machine,
    status: DocStatus,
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
            Ok(doc) if doc.settings.validate().is_ok() => (doc, DocStatus::Ok, true),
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
                    Ok(Some(true)) => TICK_AFTER_CHANGE,
                    Ok(Some(false)) => TICK_POLL,
                    Ok(None) | Err(_) => IDLE_WAIT,
                };
            }
        });
    }

    /// 推进一次；未运行时返回 `None`，否则返回状态是否改变。
    fn managed_tick(self: &Arc<Self>) -> Option<bool> {
        let mut slot = lock(&self.managed);
        if !slot.machine.state.status.is_active() {
            return None;
        }
        let report = slot.machine.tick(&mut LiveBackend { app: self });
        let changed = report.changed;
        if let Err(error) = self.apply_managed_report(&mut slot, report, false) {
            self.log(
                "managed",
                "save_failed",
                format!("托管状态保存失败：{error}"),
                json!({}),
            );
        }
        Some(changed)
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
            let mut slot = lock(&app.managed);
            let report = slot
                .machine
                .command(command, &now())
                .map_err(command_error)?;
            app.apply_managed_report(&mut slot, report, false)
        })
        .await?;
        self.managed_wake.notify_one();
        self.managed_json().await
    }

    /// 修改托管设置（运行中拒绝）并保存。
    pub async fn managed_set_settings(self: &Arc<Self>, value: Value) -> Result<Value, AppError> {
        let settings = ManagedSettings::from_value(&value)
            .map_err(|errors| AppError::InvalidRequest(errors.join("；")))?;
        let app = Arc::clone(self);
        blocking(move || {
            let mut slot = lock(&app.managed);
            slot.machine
                .set_settings(settings.clone())
                .map_err(command_error)?;
            app.log(
                "managed",
                "settings_changed",
                format!(
                    "托管设置：{}，等待超时 {} 分钟，最多 {} 轮，运行时间上限 {} 分钟",
                    settings.action.label(),
                    settings.await_timeout_minutes,
                    settings.max_cycles,
                    settings.time_budget_minutes
                ),
                json!({ "settings": settings }),
            );
            app.apply_managed_report(&mut slot, Report::default(), true)
        })
        .await?;
        self.managed_json().await
    }

    /// `GET /api/v1/managed` 的内容：设置、状态、只读预览与最近的轮次回执。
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
        let preview = self.managed_preview(&settings);
        let receipts: Vec<Value> = self
            .store
            .list_managed_receipts(RECENT_RECEIPTS, None)?
            .iter()
            .map(receipt_entry)
            .collect();
        Ok(json!({
            "document_status": status,
            "settings": settings,
            "state": state,
            "step": step,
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
        let mut inner = self.inner();
        if inner.session != session {
            return Err(ManagedError::NotConnected);
        }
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
        Ok(Observation {
            game_build,
            save,
            status,
            snapshot,
            rules: inner.rules.clone(),
            catalog,
            write_refusal,
            applied_before,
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
