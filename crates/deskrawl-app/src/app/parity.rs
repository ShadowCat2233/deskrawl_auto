//! 对照原工具 v2.0.2 补齐的背包/仓库批处理与记录能力（M15）：
//! 批量范围、一键全部解锁、导出清单、新增装备持续监控自动锁定、物品流转台账。

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use deskrawl_core::{Action, ContainerKind, Outcome, Preview, Snapshot, preview};
use deskrawl_game::uid_digest;
use serde_json::{Value, json};

use super::writes::{MAX_BATCH, WriteMode, WriteRequest, WriteSource, WriteTarget};
use super::{App, lock};
use crate::error::AppError;

/// 台账最多保留条数。
pub const LEDGER_CAP: usize = 2000;

/// 批量范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// 背包 + 仓库。
    All,
    /// 仅背包。
    Inventory,
    /// 仅仓库。
    Storage,
}

impl Scope {
    /// 解析请求中的 `scope`（缺省 `all`）。
    pub fn parse(value: Option<&str>) -> Result<Self, AppError> {
        match value.unwrap_or("all") {
            "all" => Ok(Self::All),
            "inventory" => Ok(Self::Inventory),
            "storage" => Ok(Self::Storage),
            other => Err(AppError::InvalidRequest(format!(
                "scope 应为 all、inventory 或 storage，实际为 {other}"
            ))),
        }
    }

    /// 是否包含某容器。
    pub fn contains(self, kind: ContainerKind) -> bool {
        match self {
            Self::All => true,
            Self::Inventory => kind == ContainerKind::Inventory,
            Self::Storage => kind == ContainerKind::Storage,
        }
    }
}

/// 单个格子在某快照中的轻量摘要（用于台账差分）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct SlotLite {
    uid: Option<String>,
    asset: Option<String>,
    count: i32,
    locked: bool,
}

impl SlotLite {
    fn item_name(&self) -> Option<&str> {
        self.asset.as_deref().or(self.uid.as_deref())
    }
}

fn slot_map(snapshot: &Snapshot) -> HashMap<String, SlotLite> {
    let mut out = HashMap::new();
    for container in &snapshot.containers {
        for slot in &container.slots {
            let (count, asset) = match &slot.item {
                Some(def) => (slot.count, def.asset.clone()),
                None => (slot.count, None),
            };
            out.insert(
                format!("{}:{}", container.kind.as_str(), slot.index),
                SlotLite {
                    uid: slot.uid.clone(),
                    asset,
                    count,
                    locked: slot.is_locked(),
                },
            );
        }
    }
    out
}

/// 台账与持续监控的运行状态（只在内存缓存，台账追加写入磁盘）。
#[derive(Default)]
pub struct ParityState {
    /// 最近若干条台账记录。
    pub ledger: VecDeque<Value>,
    /// 上一次观测到的格子状态。
    prev: Option<HashMap<String, SlotLite>>,
    /// 上一次观测到的格子本地化显示名（供移除事件保留中文名）。
    prev_labels: HashMap<String, String>,
    /// 持续监控已见过的物品 uid。
    known_uids: HashSet<String>,
    /// 持续监控基线所属连接会话。
    watcher_session: u64,
    /// 台账文件路径。
    ledger_path: Option<PathBuf>,
}

impl ParityState {
    /// 从数据目录加载台账历史（缺失或损坏行忽略）。
    pub fn load(path: PathBuf) -> Self {
        let mut ledger = VecDeque::new();
        if let Ok(text) = std::fs::read_to_string(&path) {
            for line in text.lines() {
                if let Ok(v) = serde_json::from_str::<Value>(line) {
                    ledger.push_back(v);
                }
            }
            while ledger.len() > LEDGER_CAP {
                ledger.pop_front();
            }
        }
        Self {
            ledger,
            prev: None,
            prev_labels: HashMap::new(),
            known_uids: HashSet::new(),
            watcher_session: 0,
            ledger_path: Some(path),
        }
    }

    fn append(&mut self, entry: Value) {
        if let Some(path) = &self.ledger_path {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                && let Ok(line) = serde_json::to_string(&entry)
            {
                let _ = writeln!(file, "{line}");
            }
        }
        self.ledger.push_back(entry);
        while self.ledger.len() > LEDGER_CAP {
            self.ledger.pop_front();
        }
    }

    /// 按类别（前缀）与条数查询最近记录（按时间倒序返回）。
    pub fn query(&self, kind: Option<&str>, limit: usize) -> Vec<Value> {
        let limit = limit.clamp(1, LEDGER_CAP);
        self.ledger
            .iter()
            .rev()
            .filter(|entry| match kind {
                None | Some("") | Some("all") => true,
                Some(want) => entry["kind"].as_str() == Some(want),
            })
            .take(limit)
            .cloned()
            .collect()
    }
}

impl App {
    /// 带批量范围的规则锁定计划（`scope` 缺省 `all`）。
    pub fn lock_plan_scoped(
        &self,
        expected_snapshot: &str,
        scope: Scope,
    ) -> Result<WriteRequest, AppError> {
        if scope == Scope::All {
            return self.lock_plan(expected_snapshot);
        }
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
            .filter(|s| {
                scope.contains(s.container)
                    && s.planned
                    && s.action == Some(Action::Lock)
                    && s.outcome == Outcome::Match
            })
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

    /// 一键全部解锁计划：范围内所有已锁定格子（含背包与仓库），最多 `MAX_BATCH` 项。
    pub fn unlock_all_plan(
        &self,
        expected_snapshot: &str,
        scope: Scope,
    ) -> Result<WriteRequest, AppError> {
        let inner = self.inner();
        let snapshot = inner.snapshot.as_ref().ok_or(AppError::NotConnected)?;
        if snapshot.captured_at != expected_snapshot {
            return Err(AppError::StaleSnapshot(format!(
                "当前快照时间为 {}",
                snapshot.captured_at
            )));
        }
        let mut items: Vec<WriteTarget> = Vec::new();
        for container in &snapshot.containers {
            if !scope.contains(container.kind) {
                continue;
            }
            for slot in &container.slots {
                if slot.is_locked() {
                    items.push(WriteTarget {
                        container: container.kind,
                        index: u64::from(slot.index),
                        uid_digest: slot.uid.as_deref().map(uid_digest),
                    });
                }
            }
        }
        if items.is_empty() {
            return Err(AppError::InvalidRequest(
                "当前范围内没有已锁定的格子".to_owned(),
            ));
        }
        let truncated = items.len().saturating_sub(MAX_BATCH);
        items.truncate(MAX_BATCH);
        Ok(WriteRequest {
            mode: WriteMode::DryRun,
            source: WriteSource::Manual,
            target: false,
            items,
            truncated,
        })
    }

    /// 导出当前背包/仓库物品清单：`format` 为 `json` 或 `csv`。
    pub fn export_items(&self, scope: Scope, format: &str) -> Result<(String, String), AppError> {
        let inner = self.inner();
        let snapshot = inner.snapshot.as_ref().ok_or(AppError::NotConnected)?;
        let preview = super::labelled_preview(&inner, &inner.rules)?;
        let verdict_of =
            |container: ContainerKind, index: u32| -> Option<&deskrawl_core::SlotPreview> {
                preview
                    .slots
                    .iter()
                    .find(|s| s.container == container && s.index == index)
            };
        let mut rows: Vec<Value> = Vec::new();
        for container in &snapshot.containers {
            if !scope.contains(container.kind) {
                continue;
            }
            for slot in &container.slots {
                let Some(item) = &slot.item else {
                    continue;
                };
                let view = verdict_of(container.kind, slot.index);
                let instance = slot.instance.instance();
                rows.push(json!({
                    "container": container.kind.as_str(),
                    "index": slot.index,
                    "uid": slot.uid,
                    "asset": item.asset,
                    "name": view.and_then(|v| v.name.clone()),
                    "item_type": item.item_type,
                    "equip_slot": item.equip_slot,
                    "count": slot.count,
                    "item_level": instance.map(|i| i.item_level),
                    "rarity": instance.map(|i| i.rarity).unwrap_or(item.base_rarity),
                    "upgrade_level": instance.and_then(|i| i.upgrade_level),
                    "is_ancient": instance.and_then(|i| i.is_ancient),
                    "is_black_mist": instance.and_then(|i| i.is_black_mist),
                    "locked": slot.is_locked(),
                    "verdict": view.map(|v| format!("{:?}", v.outcome).to_lowercase()),
                    "rule_id": view.and_then(|v| v.rule_id.clone()),
                    "category": view.and_then(|v| v.category).map(|c| c.as_str()),
                }));
            }
        }
        match format {
            "json" => Ok((
                "application/json; charset=utf-8".to_owned(),
                serde_json::to_string_pretty(&json!({
                    "captured_at": snapshot.captured_at,
                    "scope": match scope { Scope::All => "all", Scope::Inventory => "inventory", Scope::Storage => "storage" },
                    "count": rows.len(),
                    "items": rows,
                }))
                .map_err(|e| AppError::Internal(e.to_string()))?,
            )),
            "csv" => {
                let mut out = String::from(
                    "container,index,uid,asset,name,item_type,equip_slot,count,item_level,rarity,upgrade_level,is_ancient,is_black_mist,locked,verdict,rule_id,category\n",
                );
                for r in &rows {
                    let cell = |key: &str| -> String {
                        let text = match &r[key] {
                            Value::Null => String::new(),
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        };
                        if text.contains([',', '"', '\n', '\r']) {
                            format!("\"{}\"", text.replace('"', "\"\""))
                        } else {
                            text
                        }
                    };
                    let cols = [
                        "container",
                        "index",
                        "uid",
                        "asset",
                        "name",
                        "item_type",
                        "equip_slot",
                        "count",
                        "item_level",
                        "rarity",
                        "upgrade_level",
                        "is_ancient",
                        "is_black_mist",
                        "locked",
                        "verdict",
                        "rule_id",
                        "category",
                    ];
                    out.push_str(&cols.iter().map(|c| cell(c)).collect::<Vec<_>>().join(","));
                    out.push('\n');
                }
                Ok(("text/csv; charset=utf-8".to_owned(), out))
            }
            other => Err(AppError::InvalidRequest(format!(
                "format 应为 json 或 csv，实际为 {other}"
            ))),
        }
    }

    /// 查询物品流转台账（从新到旧）。
    pub fn ledger_query(&self, kind: Option<&str>, limit: usize) -> Value {
        let state = lock(&self.parity);
        json!({
            "total": state.ledger.len(),
            "entries": state.query(kind, limit),
        })
    }

    /// 快照刷新后的观察：更新物品流转台账，并在开启持续监控时投递自动锁定。
    pub(crate) async fn parity_after_refresh(self: &Arc<Self>) {
        let plan = {
            let inner = self.inner();
            let Some(snapshot) = inner.snapshot.clone() else {
                return;
            };
            let catalog = inner.enum_catalog.clone();
            let rules = inner.rules.clone();
            let item_catalog = inner.item_catalog.clone();
            let auto_lock = inner.settings.monitor.auto_lock_new;
            let session = inner.session;
            let connected = matches!(inner.game, super::GameState::Connected { .. });
            drop(inner);

            let preview_result: Option<Preview> = catalog.as_ref().and_then(|cat| {
                let compiled = rules.compile(cat).ok()?;
                Some(match &item_catalog {
                    Some(items) => deskrawl_core::label_preview(
                        preview(&snapshot, &compiled, cat),
                        items,
                        None,
                    ),
                    None => preview(&snapshot, &compiled, cat),
                })
            });
            let labels: HashMap<String, String> = preview_result
                .as_ref()
                .map(|p| {
                    p.slots
                        .iter()
                        .filter_map(|s| {
                            s.name
                                .clone()
                                .map(|n| (format!("{}:{}", s.container.as_str(), s.index), n))
                        })
                        .collect()
                })
                .unwrap_or_default();
            drop(catalog);
            drop(rules);
            drop(item_catalog);

            let current = slot_map(&snapshot);
            let mut state = lock(&self.parity);
            if state.watcher_session != session {
                state.watcher_session = session;
                state.prev = None;
                state.prev_labels.clear();
                state.known_uids.clear();
            }
            let entries = if let Some(prev) = &state.prev {
                diff_slots(
                    prev,
                    &current,
                    &state.prev_labels,
                    &labels,
                    &snapshot.captured_at,
                )
            } else {
                Vec::new()
            };
            let first_observe = state.prev.is_none();
            for entry in entries {
                state.append(entry);
            }
            let mut plan: Option<WriteRequest> = None;
            if auto_lock && connected {
                let current_uids: HashSet<String> = current
                    .values()
                    .filter_map(|s| s.uid.clone())
                    .filter(|u| !u.is_empty())
                    .collect();
                if first_observe || state.known_uids.is_empty() {
                    state.known_uids = current_uids;
                } else {
                    let new_uids: HashSet<String> = current_uids
                        .difference(&state.known_uids)
                        .cloned()
                        .collect();
                    if !new_uids.is_empty() {
                        let mut items: Vec<WriteTarget> = Vec::new();
                        if let Some(p) = &preview_result {
                            for sp in &p.slots {
                                if sp.planned
                                    && sp.action == Some(Action::Lock)
                                    && sp.outcome == Outcome::Match
                                {
                                    let Some(container) =
                                        snapshot.containers.iter().find(|c| c.kind == sp.container)
                                    else {
                                        continue;
                                    };
                                    let Some(slot) =
                                        container.slots.iter().find(|s| s.index == sp.index)
                                    else {
                                        continue;
                                    };
                                    if slot.is_locked() {
                                        continue;
                                    }
                                    let Some(uid) = slot.uid.as_deref() else {
                                        continue;
                                    };
                                    if new_uids.contains(uid) {
                                        items.push(WriteTarget {
                                            container: sp.container,
                                            index: u64::from(sp.index),
                                            uid_digest: Some(uid_digest(uid)),
                                        });
                                    }
                                }
                            }
                        }
                        if !items.is_empty() {
                            // 首次写入只允许一格：其余新增 uid 不进入 baseline，下一轮继续处理。
                            let before = self.applied_before().unwrap_or(false);
                            let first_only = !before && items.len() > 1;
                            let mut truncated = items.len().saturating_sub(MAX_BATCH);
                            if items.len() > MAX_BATCH {
                                items.truncate(MAX_BATCH);
                            }
                            if first_only {
                                truncated += items.len() - 1;
                                items.truncate(1);
                            }
                            let processed: HashSet<String> = items
                                .iter()
                                .filter_map(|t| {
                                    snapshot
                                        .containers
                                        .iter()
                                        .find(|c| c.kind == t.container)
                                        .and_then(|c| {
                                            c.slots.iter().find(|s| u64::from(s.index) == t.index)
                                        })
                                        .and_then(|s| s.uid.clone())
                                })
                                .collect();
                            let keep: HashSet<String> = current_uids
                                .difference(&new_uids)
                                .cloned()
                                .chain(processed)
                                .collect();
                            state.known_uids = keep;
                            plan = Some(WriteRequest {
                                mode: WriteMode::Apply,
                                source: WriteSource::Rules,
                                target: true,
                                items,
                                truncated,
                            });
                        } else {
                            state.known_uids.extend(new_uids);
                        }
                    }
                }
            }
            state.prev = Some(current);
            state.prev_labels = labels;
            plan
        };
        if let Some(request) = plan
            && self.require_idle().is_ok()
        {
            match self.start_write(request).await {
                Ok((_, receipt)) => {
                    self.log(
                        "monitor",
                        "auto_lock_new",
                        format!("持续监控：新装备命中规则，已自动锁定（回执 {receipt}）"),
                        json!({ "receipt": receipt }),
                    );
                }
                Err(error) => {
                    self.log(
                        "monitor",
                        "auto_lock_new_failed",
                        format!("持续监控：自动锁定未执行：{error}"),
                        json!({ "error": error.to_string() }),
                    );
                }
            }
        }
    }
}

fn diff_slots(
    prev: &HashMap<String, SlotLite>,
    current: &HashMap<String, SlotLite>,
    prev_labels: &HashMap<String, String>,
    labels: &HashMap<String, String>,
    captured_at: &str,
) -> Vec<Value> {
    let mut out = Vec::new();
    let mut keys: Vec<&String> = prev.keys().chain(current.keys()).collect();
    keys.sort();
    keys.dedup();
    for key in keys {
        let (container, index) = key.split_once(':').unwrap_or((key.as_str(), ""));
        let name_of = |lite: &SlotLite, table: &HashMap<String, String>| -> String {
            table
                .get(key)
                .cloned()
                .or_else(|| lite.item_name().map(str::to_owned))
                .unwrap_or_default()
        };
        let (p, c) = (prev.get(key), current.get(key));
        let mut push = |kind: &str, item: String, count: i64, target: Value, result: &str| {
            out.push(json!({
                "time": captured_at,
                "kind": kind,
                "item": item,
                "count": count,
                "source": { "container": container, "index": index.parse::<u32>().unwrap_or(0) },
                "target": target,
                "result": result,
            }));
        };
        match (p, c) {
            (None, Some(cur)) if cur.item_name().is_some() && cur.count > 0 => {
                push(
                    "gain",
                    name_of(cur, labels),
                    i64::from(cur.count),
                    Value::Null,
                    "observed",
                );
            }
            (Some(old), None) if old.item_name().is_some() && old.count > 0 => {
                push(
                    "remove",
                    name_of(old, prev_labels),
                    i64::from(old.count),
                    Value::Null,
                    "observed",
                );
            }
            (Some(old), Some(cur)) => {
                let old_uid = old.uid.as_deref().unwrap_or("");
                let cur_uid = cur.uid.as_deref().unwrap_or("");
                if old_uid != cur_uid || old.asset != cur.asset {
                    if old.item_name().is_some() && old.count > 0 {
                        push(
                            "remove",
                            name_of(old, prev_labels),
                            i64::from(old.count),
                            Value::Null,
                            "observed",
                        );
                    }
                    if cur.item_name().is_some() && cur.count > 0 {
                        push(
                            "gain",
                            name_of(cur, labels),
                            i64::from(cur.count),
                            Value::Null,
                            "observed",
                        );
                    }
                } else if old.count != cur.count {
                    let delta = i64::from(cur.count) - i64::from(old.count);
                    push(
                        if delta > 0 { "gain" } else { "consume" },
                        name_of(cur, labels),
                        delta.abs(),
                        Value::Null,
                        "observed",
                    );
                }
                if old.locked != cur.locked {
                    push(
                        if cur.locked { "lock" } else { "unlock" },
                        name_of(cur, labels),
                        1,
                        Value::Null,
                        "observed",
                    );
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_parse_and_contains() {
        assert_eq!(Scope::parse(None).ok(), Some(Scope::All));
        assert_eq!(Scope::parse(Some("inventory")).ok(), Some(Scope::Inventory));
        assert_eq!(Scope::parse(Some("storage")).ok(), Some(Scope::Storage));
        assert!(Scope::parse(Some("bag")).is_err());
        assert!(Scope::Inventory.contains(ContainerKind::Inventory));
        assert!(!Scope::Inventory.contains(ContainerKind::Storage));
        assert!(Scope::All.contains(ContainerKind::Storage));
    }

    fn lite(uid: Option<&str>, asset: Option<&str>, count: i32, locked: bool) -> SlotLite {
        SlotLite {
            uid: uid.map(str::to_owned),
            asset: asset.map(str::to_owned),
            count,
            locked,
        }
    }

    #[test]
    fn diff_detects_gain_remove_count_and_lock() {
        let mut prev = HashMap::new();
        prev.insert(
            "inventory:1".to_owned(),
            lite(Some("u1"), Some("A"), 1, false),
        );
        prev.insert(
            "inventory:2".to_owned(),
            lite(Some("u2"), Some("B"), 3, false),
        );
        prev.insert("storage:5".to_owned(), lite(None, Some("C"), 2, true));
        let mut cur = HashMap::new();
        cur.insert(
            "inventory:2".to_owned(),
            lite(Some("u2"), Some("B"), 1, true),
        );
        cur.insert("storage:5".to_owned(), lite(None, Some("C"), 2, true));
        cur.insert(
            "storage:6".to_owned(),
            lite(Some("u9"), Some("D"), 4, false),
        );
        let mut prev_labels = HashMap::new();
        prev_labels.insert("inventory:1".to_owned(), "旧护腿".to_owned());
        let entries = diff_slots(
            &prev,
            &cur,
            &prev_labels,
            &HashMap::new(),
            "2026-01-01T00:00:00Z",
        );
        let kinds: Vec<&str> = entries.iter().filter_map(|e| e["kind"].as_str()).collect();
        assert!(kinds.contains(&"remove"));
        assert!(kinds.contains(&"consume"));
        assert!(kinds.contains(&"lock"));
        assert!(kinds.contains(&"gain"));
        let removed = entries
            .iter()
            .find(|e| e["kind"] == "remove" && e["source"]["index"] == 1)
            .unwrap();
        assert_eq!(removed["item"], "旧护腿");
        let consumed = entries
            .iter()
            .find(|e| e["kind"] == "consume" && e["source"]["index"] == 2)
            .unwrap();
        assert_eq!(consumed["count"], 2);
        let gained = entries
            .iter()
            .find(|e| e["kind"] == "gain" && e["source"]["index"] == 6)
            .unwrap();
        assert_eq!(gained["count"], 4);
    }

    #[test]
    fn ledger_query_filters_and_reverses() {
        let mut state = ParityState::default();
        state.append(json!({"kind":"gain","item":"a"}));
        state.append(json!({"kind":"lock","item":"b"}));
        state.append(json!({"kind":"gain","item":"c"}));
        let all = state.query(None, 10);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0]["item"], "c");
        let gains = state.query(Some("gain"), 10);
        assert_eq!(gains.len(), 2);
        assert_eq!(gains[0]["item"], "c");
        assert_eq!(state.query(Some("gain"), 1).len(), 1);
        assert!(state.query(Some("nope"), 10).is_empty());
    }
}
