//! 写操作编排（`docs/write-spec.md`）：模式、批次、前置检查、备份、回执与持久化观察。
//!
//! 游戏内存的读写经 [`GameBackend`] 的窄接口完成；本模块只决定写什么、何时写、写前写后核对什么。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use deskrawl_core::{Action, ContainerKind, Outcome, preview};
use deskrawl_game::{ByteOutcome, LockField, SaveState, uid_digest};
use deskrawl_managed::{LockOutcome, LockResult};
use deskrawl_store::Store;
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::{App, Inner, blocking, lock};
use crate::backend::GameBackend;
use crate::error::AppError;

/// 单次请求的最大项数。
pub const MAX_BATCH: usize = 50;
/// 回执 schema。
pub const RECEIPT_SCHEMA: u32 = 1;
/// 持久化观察的最长时间。
const PERSIST_WATCH: Duration = Duration::from_secs(90);
/// 持久化观察的轮询间隔。
const PERSIST_POLL: Duration = Duration::from_secs(1);

/// 写操作模式（`docs/write-spec.md` 1.4）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteMode {
    /// 只做意图与前置检查。
    DryRun,
    /// 对恰好一项写入、读回并恢复原值。
    Test,
    /// 完整流程。
    Apply,
}

impl WriteMode {
    /// 解析请求中的 `mode`。
    pub fn parse(text: &str) -> Result<Self, AppError> {
        match text {
            "dry_run" => Ok(Self::DryRun),
            "test" => Ok(Self::Test),
            "apply" => Ok(Self::Apply),
            other => Err(AppError::InvalidRequest(format!(
                "mode 应为 dry_run、test 或 apply，实际为 {other}"
            ))),
        }
    }
}

/// 一项写入意图的目标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteTarget {
    /// 容器。
    pub container: ContainerKind,
    /// 格子下标。
    pub index: u64,
    /// 发起时看到的 uid 摘要；没有 uid 时为 `None`。
    pub uid_digest: Option<String>,
}

/// 批次来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteSource {
    /// 背包页的手动锁定或解锁。
    Manual,
    /// 规则驱动的锁定计划。
    Rules,
    /// 托管模式（一项一批，同一轮共用一次存档备份）。
    Managed,
}

/// 一次写操作请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteRequest {
    /// 模式。
    pub mode: WriteMode,
    /// 来源。
    pub source: WriteSource,
    /// 目标锁定值（锁定为 `true`）。
    pub target: bool,
    /// 目标格子。
    pub items: Vec<WriteTarget>,
    /// 规则计划超出单批上限而未包含的项数。
    pub truncated: usize,
}

/// 解析请求中的 `items`：1–[`MAX_BATCH`] 项，不得重复。
pub fn parse_items(value: Option<&Value>) -> Result<Vec<WriteTarget>, AppError> {
    let invalid = |reason: String| AppError::InvalidRequest(reason);
    let list = value
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("items 应为数组".to_owned()))?;
    if list.is_empty() || list.len() > MAX_BATCH {
        return Err(invalid(format!(
            "items 应为 1–{MAX_BATCH} 项，实际 {} 项",
            list.len()
        )));
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(list.len());
    for (n, item) in list.iter().enumerate() {
        let map = item
            .as_object()
            .ok_or_else(|| invalid(format!("items[{n}] 应为对象")))?;
        let container = match map.get("container").and_then(Value::as_str) {
            Some("inventory") => ContainerKind::Inventory,
            Some("storage") => ContainerKind::Storage,
            _ => {
                return Err(invalid(format!(
                    "items[{n}].container 应为 inventory 或 storage"
                )));
            }
        };
        let index = map
            .get("index")
            .and_then(Value::as_u64)
            .ok_or_else(|| invalid(format!("items[{n}].index 应为非负整数")))?;
        let uid_digest = match map.get("uid_digest") {
            None | Some(Value::Null) => None,
            Some(Value::String(text))
                if text.len() == 16 && text.bytes().all(|b| b.is_ascii_hexdigit()) =>
            {
                Some(text.to_ascii_lowercase())
            }
            Some(_) => {
                return Err(invalid(format!(
                    "items[{n}].uid_digest 应为 16 位十六进制或 null"
                )));
            }
        };
        if !seen.insert((container, index)) {
            return Err(invalid(format!("items[{n}] 与前面的项重复")));
        }
        out.push(WriteTarget {
            container,
            index,
            uid_digest,
        });
    }
    Ok(out)
}

// ---- 回执 ----

/// 单项结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemOutcome {
    /// `dry_run`：前置检查通过，将会写入。
    Planned,
    /// 已写入并读回一致（`test` 模式下已恢复原值）。
    Ok,
    /// 当前值已等于目标值，未写入。
    NoOp,
    /// 前置检查未通过，或写入前的值已被改变，未写入。
    Refused,
    /// 写入或恢复失败。
    Failed,
    /// 读回不一致，已写回原值。
    RolledBack,
    /// 前面的项失败或整批取消，未执行。
    Skipped,
}

/// 持久化状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Persistence {
    /// 未写入，或 `test` 模式。
    NotApplicable,
    /// 已写入内存并置待保存，尚未观察到保存。
    Pending,
    /// 观察到保存开始（待保存标志变回 0）。
    Persisted,
    /// 无法判断（待保存标志未核对、标记失败或游戏退出）。
    Unknown,
}

/// 整批结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchOutcome {
    /// 全部项为 `planned`、`ok` 或 `no_op`。
    Ok,
    /// 有项被拒绝（未写入）。
    Refused,
    /// 有项失败或回滚。
    Failed,
    /// 备份失败，整批取消。
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Check {
    check: &'static str,
    ok: bool,
    detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ItemAction {
    kind: &'static str,
    container: ContainerKind,
    index: u64,
    target: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Subject {
    asset: Option<String>,
    name: Option<String>,
    uid_digest: Option<String>,
    field: Option<LockField>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ItemReceipt {
    action: ItemAction,
    subject: Subject,
    preconditions: Vec<Check>,
    before: Option<bool>,
    written: Option<bool>,
    readback: Option<bool>,
    restored: Option<bool>,
    dirty_marked: Option<bool>,
    persistence: Persistence,
    outcome: ItemOutcome,
    error: Option<String>,
    started_at: String,
    finished_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct GameInfo {
    pid: Option<u32>,
    game_build: Option<String>,
    adapter_id: String,
    character_mode: Option<i64>,
    online: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct BackupInfo {
    id: String,
    path: String,
    files: usize,
    bytes: u64,
}

/// 一个批次的回执（`docs/write-spec.md` 1.6；格式见 `docs/api.md`）。不含内存地址，uid 只有摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BatchReceipt {
    schema: u32,
    id: String,
    mode: WriteMode,
    source: WriteSource,
    action: &'static str,
    game: GameInfo,
    allow_online: bool,
    backup: Option<BackupInfo>,
    /// 托管轮次 ID（仅 `managed` 来源）。
    #[serde(skip_serializing_if = "Option::is_none")]
    managed_round: Option<String>,
    items: Vec<ItemReceipt>,
    truncated: usize,
    summary: BTreeMap<&'static str, u32>,
    outcome: BatchOutcome,
    persistence: Persistence,
    persistence_checked_at: Option<String>,
    error: Option<String>,
    started_at: String,
    finished_at: String,
}

fn now() -> String {
    deskrawl_adapt::time::now_rfc3339()
}

fn outcome_name(outcome: ItemOutcome) -> &'static str {
    match outcome {
        ItemOutcome::Planned => "planned",
        ItemOutcome::Ok => "ok",
        ItemOutcome::NoOp => "no_op",
        ItemOutcome::Refused => "refused",
        ItemOutcome::Failed => "failed",
        ItemOutcome::RolledBack => "rolled_back",
        ItemOutcome::Skipped => "skipped",
    }
}

fn container_label(container: ContainerKind) -> &'static str {
    match container {
        ContainerKind::Inventory => "背包",
        ContainerKind::Storage => "仓库",
    }
}

impl BatchReceipt {
    fn new(id: String, request: &WriteRequest, game: GameInfo, allow_online: bool) -> Self {
        let started_at = now();
        Self {
            schema: RECEIPT_SCHEMA,
            id,
            mode: request.mode,
            source: request.source,
            action: if request.target { "lock" } else { "unlock" },
            game,
            allow_online,
            backup: None,
            managed_round: None,
            items: request
                .items
                .iter()
                .map(|item| ItemReceipt {
                    action: ItemAction {
                        kind: "set_lock",
                        container: item.container,
                        index: item.index,
                        target: request.target,
                    },
                    subject: Subject {
                        asset: None,
                        name: None,
                        uid_digest: item.uid_digest.clone(),
                        field: None,
                    },
                    preconditions: Vec::new(),
                    before: None,
                    written: None,
                    readback: None,
                    restored: None,
                    dirty_marked: None,
                    persistence: Persistence::NotApplicable,
                    outcome: ItemOutcome::Skipped,
                    error: None,
                    started_at: started_at.clone(),
                    finished_at: started_at.clone(),
                })
                .collect(),
            truncated: request.truncated,
            summary: BTreeMap::new(),
            outcome: BatchOutcome::Ok,
            persistence: Persistence::NotApplicable,
            persistence_checked_at: None,
            error: None,
            started_at: started_at.clone(),
            finished_at: started_at,
        }
    }

    /// 回执 ID（批次 ID）。
    pub fn id(&self) -> &str {
        &self.id
    }

    /// 整批结果。
    pub fn outcome(&self) -> BatchOutcome {
        self.outcome
    }

    /// 整批持久化状态。
    pub fn persistence(&self) -> Persistence {
        self.persistence
    }

    /// 是否有 `apply` 模式下成功写入的项。
    pub fn applied(&self) -> bool {
        self.mode == WriteMode::Apply && self.items.iter().any(|i| i.outcome == ItemOutcome::Ok)
    }

    fn finish(&mut self) {
        self.summary.clear();
        for item in &self.items {
            *self.summary.entry(outcome_name(item.outcome)).or_default() += 1;
        }
        let any = |o: ItemOutcome| self.items.iter().any(|i| i.outcome == o);
        if self.outcome != BatchOutcome::Cancelled {
            self.outcome = if any(ItemOutcome::Failed) || any(ItemOutcome::RolledBack) {
                BatchOutcome::Failed
            } else if any(ItemOutcome::Refused) {
                BatchOutcome::Refused
            } else {
                BatchOutcome::Ok
            };
        }
        let written: Vec<Persistence> = self
            .items
            .iter()
            .filter(|i| self.mode == WriteMode::Apply && i.outcome == ItemOutcome::Ok)
            .map(|i| i.persistence)
            .collect();
        self.persistence = if written.contains(&Persistence::Unknown) {
            Persistence::Unknown
        } else if written.contains(&Persistence::Pending) {
            Persistence::Pending
        } else {
            Persistence::NotApplicable
        };
        self.finished_at = now();
    }

    /// 一句中文摘要。
    pub fn summary_text(&self) -> String {
        let mode = match self.mode {
            WriteMode::DryRun => "预演",
            WriteMode::Test => "测试写入",
            WriteMode::Apply => "应用",
        };
        let action = if self.action == "lock" {
            "锁定"
        } else {
            "解锁"
        };
        let counts: Vec<String> = self
            .summary
            .iter()
            .map(|(name, count)| format!("{name} {count}"))
            .collect();
        let mut text = format!(
            "{mode}{action} {} 项：{}",
            self.items.len(),
            counts.join("，")
        );
        if let Some(error) = &self.error {
            text.push('；');
            text.push_str(error);
        }
        text
    }

    fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

// ---- 执行 ----

fn state_checks(state: &SaveState, allow_online: bool) -> Vec<Check> {
    vec![
        Check {
            check: "character_mode",
            ok: !state.online || allow_online,
            detail: state
                .online
                .then(|| "在线角色".to_owned())
                .filter(|_| !allow_online),
        },
        Check {
            check: "playing",
            ok: state.playing,
            detail: (!state.playing).then(|| "游戏不在游玩状态".to_owned()),
        },
        Check {
            check: "not_saving",
            ok: !state.saving,
            detail: state.saving.then(|| "存档系统正在保存".to_owned()),
        },
    ]
}

/// 执行一个批次（阻塞）。`backend` 的每次调用都在内部加锁，因此批次逐项顺序执行。
fn execute(
    backend: &dyn GameBackend,
    store: &Store,
    request: &WriteRequest,
    receipt: &mut BatchReceipt,
) {
    let mode = request.mode;
    let allow_online = receipt.allow_online;
    let initial = match backend.save_state() {
        Ok(state) => state,
        Err(error) => {
            receipt.error = Some(format!("无法读取游戏状态：{error}"));
            for item in &mut receipt.items {
                item.outcome = ItemOutcome::Refused;
                item.preconditions.push(Check {
                    check: "game_state",
                    ok: false,
                    detail: Some(error.to_string()),
                });
            }
            return;
        }
    };
    receipt.game.character_mode = Some(initial.character_mode);
    receipt.game.online = Some(initial.online);

    // 应用批次先核对整批共同的前置条件，通过后备份一次；备份失败则整批取消。
    // 调用方已填入备份（托管同一轮的后续批次）时不再备份。
    if mode == WriteMode::Apply
        && receipt.backup.is_none()
        && state_checks(&initial, allow_online).iter().all(|c| c.ok)
    {
        let backup = backend.save_directories().and_then(|dirs| {
            let context = json!({
                "batch": receipt.id,
                "game_build": receipt.game.game_build,
                "character_mode": initial.character_mode,
            });
            store
                .backup_game_saves(&dirs, &context)
                .map_err(AppError::from)
        });
        match backup {
            Ok(backup) => {
                receipt.backup = Some(BackupInfo {
                    id: backup.id,
                    path: backup.path.display().to_string(),
                    files: backup.files,
                    bytes: backup.bytes,
                });
            }
            Err(error) => {
                receipt.outcome = BatchOutcome::Cancelled;
                receipt.error = Some(format!("游戏存档备份失败，整批取消：{error}"));
                return;
            }
        }
    }

    let mut stopped = false;
    let mut state = Some(initial);
    for (target, item) in request.items.iter().zip(receipt.items.iter_mut()) {
        if stopped {
            continue;
        }
        item.started_at = now();
        let current = match state.take().map_or_else(|| backend.save_state(), Ok) {
            Ok(current) => current,
            Err(error) => {
                item.outcome = ItemOutcome::Refused;
                item.preconditions.push(Check {
                    check: "game_state",
                    ok: false,
                    detail: Some(error.to_string()),
                });
                item.finished_at = now();
                stopped = mode != WriteMode::DryRun;
                continue;
            }
        };
        item.preconditions = state_checks(&current, allow_online);
        let lock = match backend.lock_slot(target.container, target.index) {
            Ok(lock) => {
                item.subject.asset = lock.asset.clone();
                item.subject.field = Some(lock.field);
                item.before = Some(lock.locked);
                let same = lock.uid_digest == target.uid_digest;
                item.preconditions.push(Check {
                    check: "target",
                    ok: same,
                    detail: (!same).then(|| "格子中的物品与发起时不同（uid 摘要不符）".to_owned()),
                });
                Some(lock)
            }
            Err(error) => {
                item.preconditions.push(Check {
                    check: "target",
                    ok: false,
                    detail: Some(error.to_string()),
                });
                None
            }
        };
        let failed = item.preconditions.iter().any(|c| !c.ok);
        let Some(lock) = lock.filter(|_| !failed) else {
            item.outcome = ItemOutcome::Refused;
            item.error = item
                .preconditions
                .iter()
                .find(|c| !c.ok)
                .and_then(|c| c.detail.clone());
            item.finished_at = now();
            stopped = mode != WriteMode::DryRun;
            continue;
        };
        if lock.locked == request.target {
            item.outcome = ItemOutcome::NoOp;
            item.finished_at = now();
            continue;
        }
        if mode == WriteMode::DryRun {
            item.outcome = ItemOutcome::Planned;
            item.finished_at = now();
            continue;
        }
        match backend.write_lock(
            target.container,
            target.index,
            &lock,
            request.target,
            mode == WriteMode::Test,
        ) {
            Ok(write) => {
                item.before = Some(write.observed);
                item.written = write.written;
                item.readback = write.readback;
                item.restored = write.restored;
                item.error = write.note;
                item.outcome = match write.outcome {
                    ByteOutcome::Written | ByteOutcome::Restored => ItemOutcome::Ok,
                    ByteOutcome::Aborted => ItemOutcome::Refused,
                    ByteOutcome::RolledBack => ItemOutcome::RolledBack,
                    ByteOutcome::RollbackFailed | ByteOutcome::RestoreFailed => ItemOutcome::Failed,
                };
            }
            Err(error) => {
                item.outcome = ItemOutcome::Failed;
                item.error = Some(error.to_string());
            }
        }
        if item.outcome != ItemOutcome::Ok {
            item.finished_at = now();
            stopped = true;
            continue;
        }
        if mode == WriteMode::Apply {
            if current.dirty.is_none() {
                item.persistence = Persistence::Unknown;
                item.error = Some("待保存标志未通过代码核对，未标记；持久化状态未知".to_owned());
            } else {
                match backend.mark_save_dirty() {
                    Ok(_) => {
                        item.dirty_marked = Some(true);
                        item.persistence = Persistence::Pending;
                    }
                    Err(error) => {
                        item.dirty_marked = Some(false);
                        item.persistence = Persistence::Unknown;
                        item.error = Some(format!("标记待保存失败：{error}"));
                    }
                }
            }
        }
        item.finished_at = now();
    }
}

impl App {
    /// 本数据目录中是否已有成功的 `apply`（结果缓存）。
    pub(super) fn applied_before(&self) -> Result<bool, AppError> {
        if let Some(done) = *lock(&self.applied) {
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
                let ok = value["items"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|i| i["outcome"] == "ok"));
                // Steam 出售/撤单与执行器批量回执另行统计，不计入 M7 锁定 `applied_before`。
                if value["mode"] == "apply"
                    && value["source"] != "steam"
                    && value["source"] != "executor"
                    && value["kind"] != "executor"
                    && ok
                {
                    break 'scan true;
                }
            }
            before = Some(last.id.clone());
        };
        *lock(&self.applied) = Some(done);
        Ok(done)
    }

    /// 写操作的阻塞原因（`/api/v1/state` 的 `write_blockers`）。
    pub(super) fn write_blockers(inner: &Inner) -> Vec<String> {
        let mut blockers = Vec::new();
        if !matches!(inner.game, super::GameState::Connected { .. }) {
            blockers.push("尚未连接游戏".to_owned());
        } else {
            if let Some(reason) = &inner.write_blocker {
                blockers.push(format!("写入功能不可用：{reason}"));
            }
            match &inner.save_state {
                Some(Ok(state)) if state.online && !inner.settings.writes.allow_online => {
                    blockers.push(
                        "当前是在线角色：设置中未允许对在线角色写入（设置 → 写操作 → 允许对在线角色写入）"
                            .to_owned(),
                    );
                }
                Some(Err(error)) => blockers.push(format!("无法读取游戏状态：{error}")),
                _ => {}
            }
        }
        if let Some(catalog) = &inner.enum_catalog {
            let valid = inner
                .rules
                .compile(catalog)
                .is_ok_and(|compiled| compiled.write_allowed());
            if !valid {
                blockers.push("规则集中有无效的已启用规则".to_owned());
            }
        }
        blockers
    }

    /// 当前规则的锁定计划（`docs/write-spec.md` 1.7）：`planned`、动作为 `lock` 且结果为
    /// `Match` 的格子。超出 [`MAX_BATCH`] 的部分不包含在本批中，数量记在 `truncated`。
    pub fn lock_plan(&self, expected_snapshot: &str) -> Result<WriteRequest, AppError> {
        let inner = self.inner();
        let (Some(snapshot), Some(catalog)) = (&inner.snapshot, &inner.enum_catalog) else {
            return Err(AppError::NotConnected);
        };
        if snapshot.captured_at != expected_snapshot {
            return Err(AppError::StaleSnapshot(format!(
                "当前快照时间为 {}",
                snapshot.captured_at
            )));
        }
        let compiled = inner
            .rules
            .compile(catalog)
            .map_err(AppError::RuleInvalid)?;
        if !compiled.write_allowed() {
            return Err(AppError::Conflict(
                "规则集中有无效的已启用规则，不能执行锁定计划".to_owned(),
            ));
        }
        let result = preview(snapshot, &compiled, catalog);
        let mut items: Vec<WriteTarget> = result
            .slots
            .iter()
            .filter(|s| s.planned && s.action == Some(Action::Lock) && s.outcome == Outcome::Match)
            .map(|s| {
                let uid = snapshot
                    .containers
                    .iter()
                    .filter(|c| c.kind == s.container)
                    .flat_map(|c| c.slots.iter())
                    .find(|slot| slot.index == s.index)
                    .and_then(|slot| slot.uid.as_deref());
                WriteTarget {
                    container: s.container,
                    index: u64::from(s.index),
                    uid_digest: uid.map(uid_digest),
                }
            })
            .collect();
        if items.is_empty() {
            return Err(AppError::InvalidRequest(
                "当前锁定计划为空：没有需要锁定的格子".to_owned(),
            ));
        }
        let truncated = items.len().saturating_sub(MAX_BATCH);
        items.truncate(MAX_BATCH);
        Ok(WriteRequest {
            mode: WriteMode::DryRun,
            source: WriteSource::Rules,
            target: true,
            items,
            truncated,
        })
    }

    /// 开始一个写操作批次；返回操作 ID 与回执 ID。
    ///
    /// 同步拒绝：未连接、项数不符、写入结构不可用（`write_failed`）、在线角色未允许
    /// （`online_character`）、首次 `apply` 多于一项（`first_apply_single`）、已有操作在运行。
    pub async fn start_write(
        self: &Arc<Self>,
        request: WriteRequest,
    ) -> Result<(String, String), AppError> {
        let initial_session = self.connected_session().ok_or(AppError::NotConnected)?;
        if request.mode == WriteMode::Test && request.items.len() != 1 {
            return Err(AppError::InvalidRequest(format!(
                "test 模式只能有一项（实际 {} 项）",
                request.items.len()
            )));
        }
        if lock(&self.managed).machine().state.status.is_active() {
            return Err(AppError::Busy);
        }
        self.require_idle()?;
        let backend = Arc::clone(&self.backend);
        let state = blocking(move || {
            if let Some(reason) = backend.write_blocker() {
                return Err(AppError::WriteFailed(format!("写入功能不可用：{reason}")));
            }
            backend
                .save_state()
                .map_err(|e| AppError::WriteFailed(format!("无法读取游戏状态：{e}")))
        })
        .await?;
        let allow_online = {
            let mut inner = self.inner();
            if inner.session != initial_session
                || !matches!(inner.game, super::GameState::Connected { .. })
            {
                return Err(AppError::NotConnected);
            }
            inner.save_state = Some(Ok(state.clone()));
            inner.settings.writes.allow_online
        };
        if state.online && !allow_online {
            return Err(AppError::OnlineCharacter);
        }
        if request.mode == WriteMode::Apply && request.items.len() != 1 && !self.applied_before()? {
            return Err(AppError::FirstApplySingle(request.items.len()));
        }
        if lock(&self.managed).machine().state.status.is_active() {
            return Err(AppError::Busy);
        }
        let receipt_id = self.store.new_receipt_id()?;
        let game = self.game_info(&state);
        let op = self.begin_with_receipt("write", &receipt_id)?;
        let receipt = BatchReceipt::new(receipt_id.clone(), &request, game, allow_online);
        let app = Arc::clone(self);
        let id = op.id.clone();
        tokio::spawn(async move {
            let result = app.run_write(request, receipt).await;
            app.finish(&id, result);
        });
        Ok((op.id, receipt_id))
    }

    async fn run_write(
        self: &Arc<Self>,
        request: WriteRequest,
        mut receipt: BatchReceipt,
    ) -> Result<String, String> {
        let app = Arc::clone(self);
        let job = request.clone();
        let executed = blocking(move || {
            execute(app.backend.as_ref(), &app.store, &job, &mut receipt);
            Ok(receipt)
        })
        .await;
        let mut receipt = executed.map_err(|e| e.to_string())?;
        let saved = self.complete_receipt(&mut receipt);
        if request.mode != WriteMode::DryRun {
            // 写入后刷新快照，使界面反映新的锁定状态；失败时保留旧快照。
            let _ = self.refresh_snapshot().await;
        }
        if receipt.persistence() == Persistence::Pending {
            let app = Arc::clone(self);
            let watched = receipt.clone();
            tokio::spawn(async move { app.watch_persistence(watched).await });
        }
        let mut message = format!("{}；回执 {}", receipt.summary_text(), receipt.id());
        if let Err(error) = saved {
            message.push_str(&format!("（回执保存失败：{error}）"));
        }
        match receipt.outcome() {
            BatchOutcome::Ok => Ok(message),
            _ => Err(message),
        }
    }

    fn game_info(&self, state: &SaveState) -> GameInfo {
        let inner = self.inner();
        let (pid, game_build) = match &inner.game {
            super::GameState::Connected { pid, game_build } => (Some(*pid), game_build.clone()),
            _ => (None, None),
        };
        GameInfo {
            pid,
            game_build,
            adapter_id: inner
                .adapt
                .package
                .as_ref()
                .map_or_else(|| "local".to_owned(), |p| p.id.clone()),
            character_mode: Some(state.character_mode),
            online: Some(state.online),
        }
    }

    /// 执行后的共同步骤：附加物品名、汇总、记录首次成功写入、写日志并保存回执。
    fn complete_receipt(
        &self,
        receipt: &mut BatchReceipt,
    ) -> Result<(), deskrawl_store::StoreError> {
        {
            let inner = self.inner();
            let language = super::effective_language(&inner);
            if let (Some(catalog), Some(language)) = (&inner.item_catalog, language) {
                for item in &mut receipt.items {
                    item.subject.name = item
                        .subject
                        .asset
                        .as_deref()
                        .and_then(|asset| catalog.item_name(asset, &language))
                        .map(str::to_owned);
                }
            }
        }
        receipt.finish();
        if receipt.applied() {
            *lock(&self.applied) = Some(true);
        }
        self.log_receipt(receipt);
        self.store.write_receipt(receipt.id(), &receipt.to_value())
    }

    /// 托管模式的一项锁定或解锁（`apply`，一项一批，同步执行，只在阻塞线程中调用）。
    ///
    /// 沿用 M7 的前置检查、备份、写入、读回、待保存标记与回执；同一轮的批次共用该轮第一次写入时的
    /// 存档备份。写入不可用或在线角色未允许时返回 `refused`，不写回执。已有操作在运行时返回
    /// [`AppError::Busy`]。
    pub(super) fn managed_lock(
        self: &Arc<Self>,
        round_id: &str,
        index: u32,
        uid_digest: Option<String>,
        value: bool,
    ) -> Result<LockResult, AppError> {
        let refused = |detail: String| LockResult {
            outcome: LockOutcome::Refused,
            receipt: None,
            detail: Some(detail),
        };
        if self.connected_session().is_none() {
            return Err(AppError::NotConnected);
        }
        self.require_idle()?;
        if let Some(reason) = self.backend.write_blocker() {
            return Ok(refused(format!("写入功能不可用：{reason}")));
        }
        let state = self.backend.save_state()?;
        let allow_online = self.inner().settings.writes.allow_online;
        self.inner().save_state = Some(Ok(state.clone()));
        if state.online && !allow_online {
            return Ok(refused(AppError::OnlineCharacter.to_string()));
        }
        let request = WriteRequest {
            mode: WriteMode::Apply,
            source: WriteSource::Managed,
            target: value,
            items: vec![WriteTarget {
                container: ContainerKind::Inventory,
                index: u64::from(index),
                uid_digest,
            }],
            truncated: 0,
        };
        let receipt_id = self.store.new_receipt_id()?;
        let game = self.game_info(&state);
        let op = self.begin_with_receipt("write", &receipt_id)?;
        let mut receipt = BatchReceipt::new(receipt_id.clone(), &request, game, allow_online);
        receipt.managed_round = Some(round_id.to_owned());
        receipt.backup = lock(&self.managed_backup)
            .as_ref()
            .filter(|(round, _)| round == round_id)
            .map(|(_, backup)| backup.clone());
        execute(self.backend.as_ref(), &self.store, &request, &mut receipt);
        if let Some(backup) = &receipt.backup {
            *lock(&self.managed_backup) = Some((round_id.to_owned(), backup.clone()));
        }
        let saved = self.complete_receipt(&mut receipt);
        if let Ok(snapshot) = self.backend.snapshot() {
            let at = snapshot.captured_at.clone();
            self.inner().snapshot = Some(snapshot);
            self.publish_snapshot(&at);
        }
        if receipt.persistence() == Persistence::Pending
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let app = Arc::clone(self);
            let watched = receipt.clone();
            handle.spawn(async move { app.watch_persistence(watched).await });
        }
        let item = receipt.items.first();
        let outcome = match (receipt.outcome(), item.map(|i| i.outcome)) {
            (BatchOutcome::Cancelled, _) => LockOutcome::Refused,
            (_, Some(ItemOutcome::Ok)) => LockOutcome::Written,
            (_, Some(ItemOutcome::NoOp)) => LockOutcome::NoOp,
            (_, Some(ItemOutcome::Refused)) => LockOutcome::Refused,
            (_, Some(ItemOutcome::RolledBack)) => LockOutcome::RolledBack,
            _ => LockOutcome::Failed,
        };
        let mut detail = item
            .and_then(|i| i.error.clone())
            .or_else(|| receipt.error.clone());
        if let Err(error) = saved {
            detail = Some(format!("回执保存失败：{error}"));
        }
        let message = format!("{}；回执 {}", receipt.summary_text(), receipt.id());
        self.finish(
            &op.id,
            if outcome == LockOutcome::Written || outcome == LockOutcome::NoOp {
                Ok(message)
            } else {
                Err(message)
            },
        );
        Ok(LockResult {
            outcome,
            receipt: Some(receipt_id),
            detail,
        })
    }

    fn log_receipt(&self, receipt: &BatchReceipt) {
        for item in &receipt.items {
            self.log(
                "writes",
                "item",
                format!(
                    "{}{}#{}：{}",
                    if item.action.target {
                        "锁定 "
                    } else {
                        "解锁 "
                    },
                    container_label(item.action.container),
                    item.action.index,
                    outcome_name(item.outcome)
                ),
                json!({
                    "batch": receipt.id,
                    "mode": receipt.mode,
                    "container": item.action.container,
                    "index": item.action.index,
                    "target": item.action.target,
                    "uid_digest": item.subject.uid_digest,
                    "outcome": item.outcome,
                    "persistence": item.persistence,
                    "error": item.error,
                }),
            );
        }
        self.log(
            "writes",
            "batch",
            receipt.summary_text(),
            json!({
                "batch": receipt.id,
                "mode": receipt.mode,
                "source": receipt.source,
                "outcome": receipt.outcome,
                "summary": receipt.summary,
                "backup": receipt.backup.as_ref().map(|b| b.id.clone()),
            }),
        );
    }

    /// 观察待保存标志，最多 [`PERSIST_WATCH`]；变回 0 时记为 `persisted`，游戏断开记为 `unknown`，
    /// 超时保持 `pending`。结果写回回执并推送 `receipt` 事件。
    async fn watch_persistence(self: Arc<Self>, mut receipt: BatchReceipt) {
        let deadline = tokio::time::Instant::now() + PERSIST_WATCH;
        let mut result = Persistence::Pending;
        while tokio::time::Instant::now() < deadline {
            tokio::select! {
                () = self.shutdown.triggered() => return,
                () = tokio::time::sleep(PERSIST_POLL) => {}
            }
            let backend = Arc::clone(&self.backend);
            match blocking(move || backend.save_state()).await {
                Ok(state) if state.dirty == Some(false) => {
                    result = Persistence::Persisted;
                    break;
                }
                Ok(_) => {}
                Err(_) => {
                    result = Persistence::Unknown;
                    break;
                }
            }
        }
        receipt.persistence = result;
        receipt.persistence_checked_at = Some(now());
        for item in &mut receipt.items {
            if item.persistence == Persistence::Pending {
                item.persistence = result;
            }
        }
        let _ = self.store.write_receipt(receipt.id(), &receipt.to_value());
        let text = match result {
            Persistence::Persisted => "观察到游戏开始保存",
            Persistence::Unknown => "游戏状态无法读取，持久化状态未知",
            _ => "90 秒内未观察到保存；在城镇停留或正常退出游戏后会保存",
        };
        self.log(
            "writes",
            "persistence",
            format!("回执 {}：{text}", receipt.id()),
            json!({ "batch": receipt.id, "persistence": result }),
        );
        self.emit(
            "receipt",
            json!({ "id": receipt.id, "persistence": result }).to_string(),
        );
    }
}

/// 给快照 JSON 的每个有 uid 的格子附上 `uid_digest`（界面发起写入时回传）。
pub fn add_uid_digests(snapshot: &mut Value) {
    let Some(containers) = snapshot.get_mut("containers").and_then(Value::as_array_mut) else {
        return;
    };
    for container in containers {
        let Some(slots) = container.get_mut("slots").and_then(Value::as_array_mut) else {
            continue;
        };
        for slot in slots {
            let digest = slot.get("uid").and_then(Value::as_str).map(uid_digest);
            if let (Some(map), Some(digest)) = (slot.as_object_mut(), digest) {
                map.insert("uid_digest".to_owned(), Value::String(digest));
            }
        }
    }
}

/// 回执列表的条目：内容损坏时只给出 ID 与原因。
pub fn receipt_entry(file: &deskrawl_store::ReceiptFile) -> Value {
    match &file.content {
        Ok(value) => value.clone(),
        Err(reason) => {
            let mut map = Map::new();
            map.insert("id".to_owned(), Value::String(file.id.clone()));
            map.insert("corrupt".to_owned(), Value::String(reason.clone()));
            Value::Object(map)
        }
    }
}

#[cfg(test)]
mod tests;
