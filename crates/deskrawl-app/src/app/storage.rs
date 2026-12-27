//! 仓库搬运的宿主端接入（`docs/m11b-spec.md` 第 5 节 M11b-3 第一步）：
//! 经执行器客户端投递 `MoveSlot`，每次投递前后各读一次只读快照，按搬运计划核对源格与目标格的变化。
//!
//! 本模块只做单步搬运与读回核对；分区配置、搬运计划接口、确认、备份、回执与前端在后续步骤接入。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use deskrawl_core::transfer::{
    Direction as TransferDirection, PageInfo, PlanRequest, SlotCategory, SlotItem, TransferPlan,
    plan_transfer,
};
use deskrawl_core::{
    Container, ContainerKind, EnumCatalog, EnumKind, ItemCategory, Slot, Snapshot,
};
use deskrawl_exec_proto::{
    ArmPayload, Command as ExecCommand, MoveDirection, Outcome as ProtoOutcome,
    Request as ExecRequest, Response as ExecResponse, adapter_digest,
};
use deskrawl_game::StorageState;
use deskrawl_store::MAX_RECEIPT_LIMIT;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::managed::{ARM_TIMEOUT, ReadyExecutor};
use super::{App, blocking, lock};
use crate::error::AppError;
use crate::executor::{
    CLAIM_TIMEOUT, CloseReport, DONE_TIMEOUT, ExecCheck, ExecSession, SendOutcome,
};

/// 单次搬运请求（方向 + 源格 + 目标格 + 数量）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageMoveSpec {
    /// 搬运方向。
    pub direction: MoveDirection,
    /// 源格下标。
    pub from: u32,
    /// 目标格下标。
    pub to: u32,
    /// 搬移件数（必须大于 0）。
    pub count: u32,
}

impl StorageMoveSpec {
    /// 校验请求本身的取值范围（不涉及游戏内格子内容）。
    pub fn validate(&self) -> Result<(), String> {
        if self.count == 0 {
            return Err("搬移数量必须大于 0".to_owned());
        }
        if self.direction == MoveDirection::StorageToStorage && self.from == self.to {
            return Err("仓库内搬运的源格与目标格不能相同".to_owned());
        }
        Ok(())
    }
}

/// `MoveDirection` 的接口/日志取值（短横线形式）。
pub fn direction_label(direction: MoveDirection) -> &'static str {
    match direction {
        MoveDirection::InventoryToStorage => "inventory-to-storage",
        MoveDirection::StorageToInventory => "storage-to-inventory",
        MoveDirection::StorageToStorage => "storage-to-storage",
    }
}

/// 解析接口传入的方向字符串。
pub fn parse_direction(text: &str) -> Option<MoveDirection> {
    match text {
        "inventory-to-storage" => Some(MoveDirection::InventoryToStorage),
        "storage-to-inventory" => Some(MoveDirection::StorageToInventory),
        "storage-to-storage" => Some(MoveDirection::StorageToStorage),
        _ => None,
    }
}

/// 宿主看到的搬运结果（与执行器响应和读回核对综合后的分类）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MoveOutcome {
    /// 组件返回 `Boolean true` 或 `Void`，并以读回核对为准。
    Ok,
    /// 组件返回 `Boolean false`（游戏拒绝搬运）。
    NoOp,
    /// 命令未被领取或未开始。
    NotStarted,
    /// 前置检查或 `Arm` 拒绝，命令未投递。
    Refused,
    /// 调用失败或 `Arm` 超时。
    Failed,
    /// 结果未知，需要检查游戏内状态。
    Unknown,
}

impl MoveOutcome {
    fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::NoOp => "no_op",
            Self::NotStarted => "not_started",
            Self::Refused => "refused",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
        }
    }

    fn text(self) -> &'static str {
        match self {
            Self::Ok => "成功",
            Self::NoOp => "未执行",
            Self::NotStarted => "未开始",
            Self::Refused => "已拒绝",
            Self::Failed => "失败",
            Self::Unknown => "结果未知",
        }
    }
}

/// 执行后只读核对的状态。
#[derive(Debug)]
struct Verification {
    state: &'static str,
    detail: Option<String>,
}

impl Verification {
    fn ok() -> Self {
        Self {
            state: "ok",
            detail: None,
        }
    }

    fn unchanged() -> Self {
        Self {
            state: "unchanged",
            detail: None,
        }
    }

    fn mismatch(detail: String) -> Self {
        Self {
            state: "mismatch",
            detail: Some(detail),
        }
    }

    fn unavailable(detail: String) -> Self {
        Self {
            state: "unavailable",
            detail: Some(detail),
        }
    }

    fn not_checked() -> Self {
        Self {
            state: "not_checked",
            detail: None,
        }
    }

    fn to_json(&self) -> Value {
        json!({ "state": self.state, "detail": self.detail })
    }
}

/// 组件响应里记录的版本与线程信息。
#[derive(Debug, Default)]
struct ComponentNote {
    version: Option<String>,
    main_thread_ok: Option<bool>,
    elapsed_us: Option<u32>,
    exception: Option<String>,
}

impl ComponentNote {
    fn fill(&mut self, response: &ExecResponse) {
        self.version = Some(format!(
            "{}.{}.{}",
            response.component_version.major,
            response.component_version.minor,
            response.component_version.patch
        ));
        self.main_thread_ok = Some(response.main_thread_ok);
        self.elapsed_us = Some(response.elapsed_us);
        self.exception = response.exception.clone();
    }

    fn to_json(&self) -> Value {
        if self.version.is_none()
            && self.main_thread_ok.is_none()
            && self.elapsed_us.is_none()
            && self.exception.is_none()
        {
            return Value::Null;
        }
        json!({
            "version": self.version,
            "main_thread_ok": self.main_thread_ok,
            "elapsed_us": self.elapsed_us,
            "exception": self.exception,
        })
    }
}

/// 一次搬运的完整报告（转为接口 JSON）。
struct MoveReport {
    outcome: MoveOutcome,
    detail: Option<String>,
    checks: Vec<ExecCheck>,
    verification: Verification,
    component: ComponentNote,
    close: Option<CloseReport>,
    changes: Vec<Value>,
    truncated: bool,
}

impl MoveReport {
    fn new() -> Self {
        Self {
            outcome: MoveOutcome::Refused,
            detail: None,
            checks: Vec::new(),
            verification: Verification::not_checked(),
            component: ComponentNote::default(),
            close: None,
            changes: Vec::new(),
            truncated: false,
        }
    }

    fn json(&self, spec: &StorageMoveSpec) -> Value {
        json!({
            "outcome": self.outcome.name(),
            "detail": self.detail,
            "direction": direction_label(spec.direction),
            "from": spec.from,
            "to": spec.to,
            "count": spec.count,
            "preconditions": &self.checks,
            "verified": self.verification.to_json(),
            "component": self.component.to_json(),
            "close": self.close.as_ref().map(|close| json!({
                "unload_ok": close.unload_ok,
                "module_gone": close.module_gone,
                "detail": close.detail,
            })),
            "changes": &self.changes,
            "changes_truncated": self.truncated,
            "check_game": self.outcome == MoveOutcome::Unknown,
        })
    }
}

fn checked(checks: &mut Vec<ExecCheck>, name: &'static str, ok: bool, detail: Option<String>) {
    checks.push(ExecCheck {
        check: name,
        ok,
        detail,
    });
}

fn kind_name(kind: ContainerKind) -> &'static str {
    match kind {
        ContainerKind::Inventory => "背包",
        ContainerKind::Storage => "仓库",
    }
}

/// 两个容器的非空格子（下标 → 格子）与容量。
#[derive(Debug, Clone, PartialEq)]
struct Containers {
    inventory: BTreeMap<u32, Slot>,
    storage: BTreeMap<u32, Slot>,
    inventory_capacity: u32,
    storage_capacity: u32,
}

impl Containers {
    fn from_snapshot(snapshot: &Snapshot) -> Result<Self, String> {
        let (inventory, inventory_capacity) = container_map(snapshot, ContainerKind::Inventory)?;
        let (storage, storage_capacity) = container_map(snapshot, ContainerKind::Storage)?;
        Ok(Self {
            inventory,
            storage,
            inventory_capacity,
            storage_capacity,
        })
    }

    fn map(&self, kind: ContainerKind) -> &BTreeMap<u32, Slot> {
        match kind {
            ContainerKind::Inventory => &self.inventory,
            ContainerKind::Storage => &self.storage,
        }
    }

    fn map_mut(&mut self, kind: ContainerKind) -> &mut BTreeMap<u32, Slot> {
        match kind {
            ContainerKind::Inventory => &mut self.inventory,
            ContainerKind::Storage => &mut self.storage,
        }
    }

    fn capacity(&self, kind: ContainerKind) -> u32 {
        match kind {
            ContainerKind::Inventory => self.inventory_capacity,
            ContainerKind::Storage => self.storage_capacity,
        }
    }
}

fn container_map(
    snapshot: &Snapshot,
    kind: ContainerKind,
) -> Result<(BTreeMap<u32, Slot>, u32), String> {
    let container = snapshot
        .containers
        .iter()
        .find(|c| c.kind == kind && c.available)
        .ok_or_else(|| format!("{}不可读", kind_name(kind)))?;
    let map = container
        .slots
        .iter()
        .map(|slot| (slot.index, slot.clone()))
        .collect();
    Ok((map, container.slot_count))
}

/// 接收方向对应的源容器与目标容器。
fn containers_of(direction: MoveDirection) -> (ContainerKind, ContainerKind) {
    match direction {
        MoveDirection::InventoryToStorage => (ContainerKind::Inventory, ContainerKind::Storage),
        MoveDirection::StorageToInventory => (ContainerKind::Storage, ContainerKind::Inventory),
        MoveDirection::StorageToStorage => (ContainerKind::Storage, ContainerKind::Storage),
    }
}

/// 可堆叠口径与计划一致：`max_stack > 1` 且没有 uid。
fn is_stackable(slot: &Slot, item: &deskrawl_core::ItemDef) -> bool {
    item.max_stack > 1 && slot.uid.is_none()
}

/// 计划中的单步结果：预期搬运后的两个容器与发生变化的格子。
struct ExpectedMove {
    after: Containers,
    changed: Vec<(ContainerKind, u32)>,
}

/// 按执行前快照校验单步搬运并计算预期结果；任何不合法的搬运都在投递前拒绝。
fn plan_single_move(spec: &StorageMoveSpec, before: &Containers) -> Result<ExpectedMove, String> {
    spec.validate()?;
    let (source_kind, target_kind) = containers_of(spec.direction);
    let source_capacity = before.capacity(source_kind);
    if spec.from >= source_capacity {
        return Err(format!(
            "源格 {} 超出{}格位范围（容量 {source_capacity}）",
            spec.from,
            kind_name(source_kind)
        ));
    }
    let target_capacity = before.capacity(target_kind);
    if spec.to >= target_capacity {
        return Err(format!(
            "目标格 {} 超出{}格位范围（容量 {target_capacity}）",
            spec.to,
            kind_name(target_kind)
        ));
    }
    let source = before
        .map(source_kind)
        .get(&spec.from)
        .ok_or_else(|| format!("{}格 {} 为空", kind_name(source_kind), spec.from))?;
    let item = source
        .item
        .as_ref()
        .ok_or_else(|| format!("{}格 {} 没有物品定义", kind_name(source_kind), spec.from))?;
    let source_count = u32::try_from(source.count).map_err(|_| {
        format!(
            "{}格 {} 数量无效（{}）",
            kind_name(source_kind),
            spec.from,
            source.count
        )
    })?;
    if source_count < spec.count {
        return Err(format!(
            "{}格 {} 数量不足（有 {source_count} 件，要搬 {} 件）",
            kind_name(source_kind),
            spec.from,
            spec.count
        ));
    }
    let stackable = is_stackable(source, item);
    if !stackable && spec.count != 1 {
        return Err(format!(
            "{}格 {} 的物品不可堆叠，一次只能搬移 1 件",
            kind_name(source_kind),
            spec.from
        ));
    }
    if let Some(target) = before.map(target_kind).get(&spec.to) {
        let target_item = target
            .item
            .as_ref()
            .ok_or_else(|| format!("{}格 {} 没有物品定义", kind_name(target_kind), spec.to))?;
        if !stackable || !is_stackable(target, target_item) || item != target_item {
            return Err(format!(
                "{}格 {} 已有不同物品或不接受堆叠",
                kind_name(target_kind),
                spec.to
            ));
        }
        let target_count = u32::try_from(target.count).map_err(|_| {
            format!(
                "{}格 {} 数量无效（{}）",
                kind_name(target_kind),
                spec.to,
                target.count
            )
        })?;
        let max_stack = u32::try_from(target_item.max_stack).unwrap_or(0);
        let sum = target_count
            .checked_add(spec.count)
            .ok_or_else(|| format!("{}格 {} 堆叠数量溢出", kind_name(target_kind), spec.to))?;
        if max_stack <= 1 || sum > max_stack {
            return Err(format!(
                "{}格 {} 堆叠已满（{target_count} + {} 超过上限 {max_stack}）",
                kind_name(target_kind),
                spec.to,
                spec.count
            ));
        }
    }

    let mut after = before.clone();
    let remaining = source_count - spec.count;
    if remaining == 0 {
        after.map_mut(source_kind).remove(&spec.from);
    } else if let Some(slot) = after.map_mut(source_kind).get_mut(&spec.from) {
        slot.count = i32::try_from(remaining).map_err(|_| "剩余数量超出范围".to_owned())?;
    }

    if let Some(slot) = after.map_mut(target_kind).get_mut(&spec.to) {
        let target_count = u32::try_from(slot.count).map_err(|_| "目标格数量无效".to_owned())?;
        let sum = target_count
            .checked_add(spec.count)
            .ok_or_else(|| "目标格堆叠数量溢出".to_owned())?;
        slot.count = i32::try_from(sum).map_err(|_| "目标格堆叠数量超出范围".to_owned())?;
    } else {
        after.map_mut(target_kind).insert(
            spec.to,
            Slot {
                index: spec.to,
                count: i32::try_from(spec.count).map_err(|_| "搬移数量超出范围".to_owned())?,
                uid: source.uid.clone(),
                slot_locked: false,
                item: Some(item.clone()),
                instance: source.instance.clone(),
                issues: Vec::new(),
            },
        );
    }

    let mut changed = vec![(source_kind, spec.from), (target_kind, spec.to)];
    changed.sort();
    changed.dedup();
    Ok(ExpectedMove { after, changed })
}

/// 变化格子的核心内容（物品定义、数量、实例），不比较 uid 与格子锁定标志。
fn same_core(left: &Slot, right: &Slot) -> bool {
    left.item == right.item && left.count == right.count && left.instance == right.instance
}

/// 核对执行后的读回是否与计划一致：变化格子按核心内容比较，其余格子必须完全不变。
fn verify_expected(expected: &ExpectedMove, after: &Containers) -> Result<(), String> {
    for kind in [ContainerKind::Inventory, ContainerKind::Storage] {
        let want_map = expected.after.map(kind);
        let got_map = after.map(kind);
        let changed = |index: u32| expected.changed.contains(&(kind, index));
        for (index, want) in want_map {
            match got_map.get(index) {
                None => {
                    return Err(format!(
                        "{}格 {index} 预期仍有物品，读回为空",
                        kind_name(kind)
                    ));
                }
                Some(got) => {
                    if changed(*index) {
                        if !same_core(want, got) {
                            return Err(format!(
                                "{}格 {index} 与计划不一致（预期 {} 件，实际 {} 件{}）",
                                kind_name(kind),
                                want.count,
                                got.count,
                                item_diff_note(want, got)
                            ));
                        }
                    } else if want != got {
                        return Err(format!("{}格 {index} 发生了计划外的变化", kind_name(kind)));
                    }
                }
            }
        }
        for index in got_map.keys() {
            if !want_map.contains_key(index) {
                return Err(format!("{}格 {index} 出现了计划外的物品", kind_name(kind)));
            }
        }
    }
    Ok(())
}

fn item_diff_note(want: &Slot, got: &Slot) -> String {
    if want.item != got.item {
        let left = want
            .item
            .as_ref()
            .and_then(|i| i.asset.as_deref())
            .unwrap_or("?");
        let right = got
            .item
            .as_ref()
            .and_then(|i| i.asset.as_deref())
            .unwrap_or("?");
        format!("，物品 {left} → {right}")
    } else {
        String::new()
    }
}

const MAX_CHANGES: usize = 100;

fn slot_view(slot: Option<&Slot>) -> Value {
    match slot {
        None => Value::Null,
        Some(slot) => json!({
            "asset": slot.item.as_ref().and_then(|item| item.asset.clone()),
            "item_type": slot.item.as_ref().map(|item| item.item_type),
            "count": slot.count,
            "has_uid": slot.uid.is_some(),
            "slot_locked": slot.slot_locked,
        }),
    }
}

/// 前后快照的差异（仅输出变化格子；超过上限时截断并标记）。
fn diff_containers(before: &Containers, after: &Containers) -> (Vec<Value>, bool) {
    let mut changes = Vec::new();
    let mut truncated = false;
    for kind in [ContainerKind::Inventory, ContainerKind::Storage] {
        let old = before.map(kind);
        let new = after.map(kind);
        let mut indices: Vec<u32> = old.keys().chain(new.keys()).copied().collect();
        indices.sort_unstable();
        indices.dedup();
        for index in indices {
            let left = old.get(&index);
            let right = new.get(&index);
            if left == right {
                continue;
            }
            if changes.len() >= MAX_CHANGES {
                truncated = true;
                break;
            }
            changes.push(json!({
                "container": kind.as_str(),
                "index": index,
                "before": slot_view(left),
                "after": slot_view(right),
            }));
        }
    }
    (changes, truncated)
}

impl App {
    /// `POST /api/v1/storage/move`：宿主接入 `MoveSlot` 的单步搬运（强制备份存档并写回执）。
    ///
    /// 前置检查、单步校验、存档备份、`Arm`、投递前后只读快照核对、卸载与回执落盘都在阻塞线程中完成；
    /// 与托管驱动和应用操作槽互斥。
    pub async fn storage_move(self: &Arc<Self>, spec: StorageMoveSpec) -> Result<Value, AppError> {
        spec.validate().map_err(AppError::InvalidRequest)?;
        if self.connected_session().is_none() {
            return Err(AppError::NotConnected);
        }
        let app = Arc::clone(self);
        blocking(move || {
            let _tick_guard = lock(&app.managed_tick_lock);
            if lock(&app.managed).machine().state.status.is_active() {
                return Err(AppError::Busy);
            }
            let receipt_id = app.store.new_receipt_id()?;
            let op = app.begin_with_receipt("storage", &receipt_id)?;
            let outcome = app
                .storage_move_blocking_inner(spec, None, true, Some(&receipt_id))
                .map(|(value, _)| value);
            match &outcome {
                Ok(value) => {
                    let summary = value["detail"]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| "搬运已完成".to_owned());
                    app.finish(&op.id, Ok(summary));
                }
                Err(err) => app.finish(&op.id, Err(err.to_string())),
            }
            outcome
        })
        .await
    }

    fn storage_move_blocking_inner(
        &self,
        spec: StorageMoveSpec,
        expected_before: Option<&Containers>,
        create_backup_and_receipt: bool,
        receipt_id: Option<&str>,
    ) -> Result<(Value, Option<Containers>), AppError> {
        let mut report = MoveReport::new();
        let finalize_standalone = |mut value: Value| -> Result<Value, AppError> {
            if create_backup_and_receipt && let Some(id) = receipt_id {
                if let Some(obj) = value.as_object_mut() {
                    obj.insert("schema".to_owned(), json!(TRANSFER_RECEIPT_SCHEMA));
                    obj.insert("kind".to_owned(), json!("storage_move"));
                    obj.insert("id".to_owned(), json!(id));
                    obj.insert(
                        "finished_at".to_owned(),
                        json!(deskrawl_adapt::time::now_rfc3339()),
                    );
                }
                self.store.write_receipt(id, &value)?;
                self.emit("receipt", json!({ "id": id }).to_string());
            }
            Ok(value)
        };

        // 1. 存档状态与在线角色限制。
        let save = match self.backend.save_state() {
            Ok(save) => save,
            Err(err) => {
                let reason = format!("无法读取存档状态：{err}");
                checked(
                    &mut report.checks,
                    "save_state",
                    false,
                    Some(reason.clone()),
                );
                report.detail = Some(reason);
                return Ok((finalize_standalone(report.json(&spec))?, None));
            }
        };
        checked(&mut report.checks, "save_state", true, None);
        let allow_online = self.inner().settings.writes.allow_online;
        if save.online && !allow_online {
            return Err(AppError::OnlineCharacter);
        }
        checked(&mut report.checks, "allow_online", true, None);

        // 2. 执行器就绪条件（连接、DLL、actions、存档不忙、城镇、窗口等）。
        let ready = match self.check_executor_ready() {
            Ok(ready) => {
                checked(&mut report.checks, "executor_ready", true, None);
                ready
            }
            Err(reason) => {
                checked(
                    &mut report.checks,
                    "executor_ready",
                    false,
                    Some(reason.clone()),
                );
                report.detail = Some(reason);
                return Ok((finalize_standalone(report.json(&spec))?, None));
            }
        };

        // 3. 搬运条目必须存在（缺失时组件会以 NotArmed 拒绝，宿主在启用前就拒绝）。
        if ready.actions.moves.is_none() {
            let reason = "执行器规则 actions.json 缺少搬运条目（moves），无法执行搬运".to_owned();
            checked(&mut report.checks, "moves", false, Some(reason.clone()));
            report.detail = Some(reason);
            return Ok((finalize_standalone(report.json(&spec))?, None));
        }
        checked(&mut report.checks, "moves", true, None);

        // 4. 拖拽确认与鼠标左键（D-023）。
        let drag_confirmed = self.drag_confirmed.load(Ordering::SeqCst);
        if !drag_confirmed {
            let reason = "本次会话尚未确认“没有在拖拽物品”（D-023）".to_owned();
            checked(
                &mut report.checks,
                "drag_confirmed",
                false,
                Some(reason.clone()),
            );
            report.detail = Some(reason);
            return Ok((finalize_standalone(report.json(&spec))?, None));
        }
        checked(&mut report.checks, "drag_confirmed", true, None);
        if self.executor.mouse_left_down() {
            let reason = "检测到鼠标左键正在按下，可能正在拖拽物品，已拒绝执行".to_owned();
            checked(
                &mut report.checks,
                "mouse_left_up",
                false,
                Some(reason.clone()),
            );
            report.detail = Some(reason);
            return Ok((finalize_standalone(report.json(&spec))?, None));
        }
        checked(&mut report.checks, "mouse_left_up", true, None);

        // 5. 执行前只读快照、连续性校验与单步校验。
        let before_snapshot = match self.backend.snapshot() {
            Ok(snapshot) => snapshot,
            Err(err) => {
                let reason = format!("无法读取执行前快照：{err}");
                checked(
                    &mut report.checks,
                    "snapshot_before",
                    false,
                    Some(reason.clone()),
                );
                report.detail = Some(reason);
                return Ok((finalize_standalone(report.json(&spec))?, None));
            }
        };
        let before = match Containers::from_snapshot(&before_snapshot) {
            Ok(containers) => {
                checked(&mut report.checks, "snapshot_before", true, None);
                containers
            }
            Err(reason) => {
                checked(
                    &mut report.checks,
                    "snapshot_before",
                    false,
                    Some(reason.clone()),
                );
                report.detail = Some(reason);
                return Ok((finalize_standalone(report.json(&spec))?, None));
            }
        };
        if let Some(expected_containers) = expected_before
            && &before != expected_containers
        {
            let reason =
                "执行前检测到背包或仓库内容与计划/上一步核验结果不一致，已立即停止搬运".to_owned();
            checked(
                &mut report.checks,
                "snapshot_continuity",
                false,
                Some(reason.clone()),
            );
            report.detail = Some(reason);
            return Ok((finalize_standalone(report.json(&spec))?, None));
        }
        let expected = match plan_single_move(&spec, &before) {
            Ok(expected) => {
                checked(&mut report.checks, "slot_state", true, None);
                expected
            }
            Err(reason) => {
                checked(
                    &mut report.checks,
                    "slot_state",
                    false,
                    Some(reason.clone()),
                );
                report.detail = Some(reason);
                return Ok((finalize_standalone(report.json(&spec))?, None));
            }
        };

        // 5.5 独立调用 /storage/move 时，打开执行器前先完整备份游戏存档。
        let mut standalone_backup = Value::Null;
        if create_backup_and_receipt {
            let backup_res = self.backend.save_directories().and_then(|dirs| {
                self.store
                    .backup_game_saves(
                        &dirs,
                        &json!({
                            "receipt": receipt_id,
                            "kind": "storage_move",
                            "direction": direction_label(spec.direction),
                        }),
                    )
                    .map_err(AppError::from)
            });
            match backup_res {
                Ok(backup) => {
                    checked(&mut report.checks, "backup", true, None);
                    standalone_backup = json!({
                        "id": backup.id,
                        "path": backup.path.display().to_string(),
                        "files": backup.files,
                        "bytes": backup.bytes,
                    });
                }
                Err(err) => {
                    let reason = format!("存档备份失败，已取消单步搬运：{err}");
                    checked(&mut report.checks, "backup", false, Some(reason.clone()));
                    report.detail = Some(reason);
                    return Ok((finalize_standalone(report.json(&spec))?, None));
                }
            }
        }

        // 6. 打开会话并投递 Arm / MoveSlot。
        let digest = adapter_digest(&ready.adapter_id);
        // 开新会话前关闭缓存的长驻原生会话，避免双钩子冲突。
        self.close_cached_native_session();
        let mut session = match self.executor.open_session(ready.pid, &ready.dll_path) {
            Ok(session) => session,
            Err(err) => {
                report.outcome = MoveOutcome::NotStarted;
                report.detail = Some(format!("无法启动执行器会话：{err}"));
                let mut out = report.json(&spec);
                if create_backup_and_receipt && let Some(obj) = out.as_object_mut() {
                    obj.insert("backup".to_owned(), standalone_backup);
                }
                return Ok((finalize_standalone(out)?, None));
            }
        };
        let (outcome, detail) =
            self.run_move_session(&mut *session, &ready, &spec, &before, digest, &mut report);
        let close = session.close();
        report.close = Some(close);
        report.outcome = outcome;
        report.detail = detail;

        // 7. 无论结果如何，读回快照并核对。
        let after_snapshot = self.backend.snapshot().ok();
        let mut after_containers = None;
        if let Some(snapshot) = &after_snapshot {
            let at = snapshot.captured_at.clone();
            self.inner().snapshot = Some(snapshot.clone());
            self.publish_snapshot(&at);
        }
        match &after_snapshot {
            Some(snapshot) => match Containers::from_snapshot(snapshot) {
                Ok(after) => {
                    let (changes, truncated) = diff_containers(&before, &after);
                    report.changes = changes;
                    report.truncated = truncated;
                    report.verification = match report.outcome {
                        MoveOutcome::Ok => match verify_expected(&expected, &after) {
                            Ok(()) => Verification::ok(),
                            Err(reason) => Verification::mismatch(reason),
                        },
                        MoveOutcome::NoOp => {
                            if after == before {
                                Verification::unchanged()
                            } else {
                                Verification::mismatch(
                                    "游戏返回未执行，但读回的背包或仓库发生了变化".to_owned(),
                                )
                            }
                        }
                        _ => Verification::not_checked(),
                    };
                    after_containers = Some(after);
                }
                Err(reason) => report.verification = Verification::unavailable(reason),
            },
            None => {
                if matches!(report.outcome, MoveOutcome::Ok | MoveOutcome::NoOp) {
                    report.verification =
                        Verification::unavailable("执行后无法读取快照".to_owned());
                }
            }
        }

        if report.outcome == MoveOutcome::Ok
            && report.verification.state == "mismatch"
            && let Some(reason) = &report.verification.detail
        {
            let note = format!("执行器报告成功，但读回与计划不一致：{reason}");
            report.detail = Some(match report.detail.take() {
                Some(detail) => format!("{detail}；{note}"),
                None => note,
            });
        }
        if let Some(close_detail) = report
            .close
            .as_ref()
            .and_then(|close| close.detail.as_ref())
        {
            let note = format!("卸载提示：{close_detail}");
            report.detail = Some(match report.detail.take() {
                Some(detail) => format!("{detail}；{note}"),
                None => note,
            });
        }

        self.log(
            "storage",
            "move",
            format!(
                "仓库搬运（{} {}→{} ×{}）：{}（读回 {}）",
                direction_label(spec.direction),
                spec.from,
                spec.to,
                spec.count,
                report.outcome.text(),
                report.verification.state
            ),
            json!({
                "outcome": report.outcome.name(),
                "verified": report.verification.state,
                "direction": direction_label(spec.direction),
                "from": spec.from,
                "to": spec.to,
                "count": spec.count,
                "detail": report.detail,
            }),
        );
        let mut out = report.json(&spec);
        if create_backup_and_receipt && let Some(obj) = out.as_object_mut() {
            obj.insert("backup".to_owned(), standalone_backup);
        }
        Ok((finalize_standalone(out)?, after_containers))
    }

    /// 在已打开的会话中执行 `Arm` → 投递前复核 → `MoveSlot`；不负责关闭会话。
    fn run_move_session(
        &self,
        session: &mut dyn ExecSession,
        ready: &ReadyExecutor,
        spec: &StorageMoveSpec,
        before: &Containers,
        digest: [u8; 32],
        report: &mut MoveReport,
    ) -> (MoveOutcome, Option<String>) {
        let arm_payload = match ArmPayload::from_actions(
            &ready.adapter_id,
            ready.assembly_size,
            ready.assembly_mtime,
            &ready.actions,
        ) {
            Ok(payload) => payload,
            Err(err) => {
                let detail = format!("构造 Arm 载荷失败：{err}");
                checked(&mut report.checks, "arm", false, Some(detail.clone()));
                return (MoveOutcome::Refused, Some(detail));
            }
        };
        let arm_request = ExecRequest {
            command: ExecCommand::Arm(arm_payload),
            adapter_digest: digest,
            expected_signature: 0,
            deadline_ms: self
                .executor
                .monotonic_ms()
                .saturating_add(ARM_TIMEOUT.as_millis() as u64),
        };
        match session.send(&arm_request, CLAIM_TIMEOUT, ARM_TIMEOUT) {
            Ok(SendOutcome::Responded(response)) => {
                report.component.fill(&response);
                if response.outcome != ProtoOutcome::Ok {
                    let detail = response
                        .exception
                        .clone()
                        .unwrap_or_else(|| format!("Arm 被拒绝：{:?}", response.outcome));
                    checked(&mut report.checks, "arm", false, Some(detail.clone()));
                    return (MoveOutcome::Refused, Some(detail));
                }
                checked(&mut report.checks, "arm", true, None);
            }
            Ok(SendOutcome::NotClaimed) => {
                let detail = "Arm 请求在 2 秒内未被游戏主线程领取".to_owned();
                checked(&mut report.checks, "arm", false, Some(detail.clone()));
                return (MoveOutcome::NotStarted, Some(detail));
            }
            Ok(SendOutcome::TimedOut) => {
                let detail = "Arm 请求超时（尚未发送搬运命令）".to_owned();
                checked(&mut report.checks, "arm", false, Some(detail.clone()));
                return (MoveOutcome::Failed, Some(detail));
            }
            Err(err) => {
                let detail = format!("Arm 失败：{err}");
                checked(&mut report.checks, "arm", false, Some(detail.clone()));
                return (MoveOutcome::Failed, Some(detail));
            }
        }

        // Arm 后再次只读核对：背包与仓库必须与执行前完全一致。
        let unchanged = self
            .backend
            .snapshot()
            .ok()
            .and_then(|snapshot| Containers::from_snapshot(&snapshot).ok())
            .map(|now| now == *before);
        match unchanged {
            Some(true) => checked(&mut report.checks, "unchanged_after_arm", true, None),
            Some(false) => {
                let detail = "Arm 后背包或仓库发生变化，已取消搬运".to_owned();
                checked(
                    &mut report.checks,
                    "unchanged_after_arm",
                    false,
                    Some(detail.clone()),
                );
                return (MoveOutcome::Refused, Some(detail));
            }
            None => {
                let detail = "Arm 后无法再次读取背包与仓库，已取消搬运".to_owned();
                checked(
                    &mut report.checks,
                    "unchanged_after_arm",
                    false,
                    Some(detail.clone()),
                );
                return (MoveOutcome::Refused, Some(detail));
            }
        }

        let move_request = ExecRequest {
            command: ExecCommand::MoveSlot {
                direction: spec.direction,
                from: spec.from,
                to: spec.to,
                count: spec.count,
            },
            adapter_digest: digest,
            // D-024：背包与仓库的一致性已由宿主前后只读核对，此处必须写 0。
            expected_signature: 0,
            deadline_ms: self
                .executor
                .monotonic_ms()
                .saturating_add(DONE_TIMEOUT.as_millis() as u64),
        };
        match session.send(&move_request, CLAIM_TIMEOUT, DONE_TIMEOUT) {
            Ok(SendOutcome::Responded(response)) => {
                report.component.fill(&response);
                let (outcome, detail) = match response.outcome {
                    ProtoOutcome::Ok => {
                        checked(&mut report.checks, "command", true, None);
                        (MoveOutcome::Ok, None)
                    }
                    ProtoOutcome::NoOp => {
                        checked(&mut report.checks, "command", true, None);
                        (
                            MoveOutcome::NoOp,
                            Some("游戏未执行搬运（返回 false：目标不可用或条件不满足）".to_owned()),
                        )
                    }
                    ProtoOutcome::NotStarted => {
                        let detail = "组件未开始执行".to_owned();
                        checked(&mut report.checks, "command", false, Some(detail.clone()));
                        (MoveOutcome::NotStarted, Some(detail))
                    }
                    ProtoOutcome::Refused(reason) => {
                        let detail = format!("执行器拒绝执行：{reason:?}");
                        checked(&mut report.checks, "command", false, Some(detail.clone()));
                        (MoveOutcome::Refused, Some(detail))
                    }
                    ProtoOutcome::Failed(reason) => {
                        let detail = response
                            .exception
                            .clone()
                            .unwrap_or_else(|| format!("执行器失败：{reason:?}"));
                        checked(&mut report.checks, "command", false, Some(detail.clone()));
                        (MoveOutcome::Failed, Some(detail))
                    }
                    ProtoOutcome::Unknown => {
                        let detail = "组件返回结果未知，请在游戏中检查背包与仓库".to_owned();
                        checked(&mut report.checks, "command", false, Some(detail.clone()));
                        (MoveOutcome::Unknown, Some(detail))
                    }
                };
                (outcome, detail)
            }
            Ok(SendOutcome::NotClaimed) => {
                let detail = "搬运命令在 2 秒内未被领取，已撤销（未执行）".to_owned();
                checked(&mut report.checks, "command", false, Some(detail.clone()));
                (MoveOutcome::NotStarted, Some(detail))
            }
            Ok(SendOutcome::TimedOut) => {
                let detail =
                    "搬运命令已被领取但 10 秒内未完成：结果未知，请在游戏中检查".to_owned();
                checked(&mut report.checks, "command", false, Some(detail.clone()));
                (MoveOutcome::Unknown, Some(detail))
            }
            Err(err) => {
                let detail = format!("等待执行响应出错：{err}；请在游戏中检查");
                checked(&mut report.checks, "command", false, Some(detail.clone()));
                (MoveOutcome::Unknown, Some(detail))
            }
        }
    }
}

// ---- 分区配置、预演与批量执行（M11b-3 第 5.2 节） ----

/// 单次搬运计划允许的最大选中源格数（格下标仍须小于容器格数）。
pub const MAX_TRANSFER_INDICES: usize = 4096;
/// 搬运回执 schema。
pub const TRANSFER_RECEIPT_SCHEMA: u32 = 1;
/// 搬运回执种类标记（区别于 M7 锁定与托管执行器回执）。
pub const TRANSFER_RECEIPT_KIND: &str = "storage_transfer";

/// 一次批量搬运请求（方向、选中的源格下标、是否包含锁定格）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferSpec {
    /// 计划方向（`deposit`、`withdraw`、`reshelve`）。
    pub direction: TransferDirection,
    /// 选中的源格下标（顺序即处理顺序，不重复）。
    pub indices: Vec<u32>,
    /// 手动选择是否允许包含锁定格（`false` 时锁定格被跳过并列入 `skipped_locked`）。
    pub include_locked: bool,
}

/// 解析批量搬运方向字符串。
pub fn parse_transfer_direction(text: &str) -> Option<TransferDirection> {
    match text {
        "deposit" => Some(TransferDirection::Deposit),
        "withdraw" => Some(TransferDirection::Withdraw),
        "reshelve" => Some(TransferDirection::Reshelve),
        _ => None,
    }
}

/// 解析 `indices` 数组（1–[`MAX_TRANSFER_INDICES`] 个非负整数且互不重复）。
pub fn parse_transfer_indices(value: &Value) -> Result<Vec<u32>, AppError> {
    let list = value
        .as_array()
        .ok_or_else(|| AppError::InvalidRequest("indices 应为数组".to_owned()))?;
    if list.is_empty() || list.len() > MAX_TRANSFER_INDICES {
        return Err(AppError::InvalidRequest(format!(
            "indices 应为 1–{MAX_TRANSFER_INDICES} 项，实际 {} 项",
            list.len()
        )));
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(list.len());
    for item in list {
        let index = item
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| AppError::InvalidRequest("indices 元素应为非负整数".to_owned()))?;
        if !seen.insert(index) {
            return Err(AppError::InvalidRequest(format!(
                "indices 中格子序号 {index} 重复"
            )));
        }
        out.push(index);
    }
    Ok(out)
}

/// 计划方向对应的 `MoveSlot` 协议方向。
pub fn move_direction_for(direction: TransferDirection) -> MoveDirection {
    match direction {
        TransferDirection::Deposit => MoveDirection::InventoryToStorage,
        TransferDirection::Withdraw => MoveDirection::StorageToInventory,
        TransferDirection::Reshelve => MoveDirection::StorageToStorage,
    }
}

fn snapshot_container(snapshot: &Snapshot, kind: ContainerKind) -> Result<&Container, AppError> {
    snapshot
        .containers
        .iter()
        .find(|container| container.kind == kind && container.available)
        .ok_or_else(|| AppError::Game(format!("{}不可读", kind_name(kind))))
}

fn slot_plan_item(slot: &Slot, enums: Option<&EnumCatalog>) -> Result<SlotItem, AppError> {
    let item = slot
        .item
        .as_ref()
        .ok_or_else(|| AppError::InvalidRequest(format!("格子 {} 缺少物品定义", slot.index)))?;
    let count = u32::try_from(slot.count)
        .ok()
        .filter(|count| *count > 0)
        .ok_or_else(|| {
            AppError::InvalidRequest(format!("格子 {} 数量无效（{}）", slot.index, slot.count))
        })?;
    let max_stack = u32::try_from(item.max_stack)
        .ok()
        .filter(|max| *max > 0)
        .ok_or_else(|| AppError::InvalidRequest(format!("格子 {} 堆叠上限无效", slot.index)))?;
    let category = enums
        .and_then(|catalog| catalog.name_of(EnumKind::ItemType, i64::from(item.item_type)))
        .and_then(SlotCategory::from_item_type_name)
        .or_else(|| SlotCategory::from_item_type(item.item_type))
        .ok_or_else(|| {
            AppError::InvalidRequest(format!(
                "格子 {} 的物品类型 {} 不属于可分区搬运的类别",
                slot.index, item.item_type
            ))
        })?;
    // 缺少资源名时不能确认与其它格是同一物品，保守设为不可合并，避免不同物品误合并。
    let stackable = max_stack > 1 && slot.uid.is_none() && item.asset.is_some();
    let base_key = item.asset.clone().unwrap_or_else(|| {
        format!(
            "t{}:s{}:r{}",
            item.item_type, item.equip_slot, item.base_rarity
        )
    });
    let key = if stackable {
        base_key
    } else {
        format!("{base_key}@{}", slot.index)
    };
    Ok(SlotItem {
        index: slot.index,
        count,
        max_stack,
        stackable,
        key,
        category,
    })
}

/// 目标容器中无法解析的无关格降级为不可堆叠占位，保留占格信息而不阻断整批搬运。
fn destination_plan_item(slot: &Slot, enums: Option<&EnumCatalog>) -> SlotItem {
    slot_plan_item(slot, enums).unwrap_or_else(|_| SlotItem {
        index: slot.index,
        count: u32::try_from(slot.count)
            .ok()
            .filter(|&c| c > 0)
            .unwrap_or(1),
        max_stack: 1,
        stackable: false,
        key: format!("unreadable@{}", slot.index),
        category: SlotCategory::Material,
    })
}

struct BuiltPlan {
    plan: TransferPlan,
    skipped_locked: Vec<u32>,
    zones_used: BTreeMap<SlotCategory, u32>,
}

/// 由实时快照与仓库页布局组装 `plan_transfer` 输入；不写游戏。
fn build_transfer_plan(
    spec: &TransferSpec,
    snapshot: &Snapshot,
    layout: Option<&StorageState>,
    zones: &BTreeMap<SlotCategory, u32>,
    enums: Option<&EnumCatalog>,
) -> Result<BuiltPlan, AppError> {
    if spec.indices.is_empty() {
        return Err(AppError::InvalidRequest("indices 不能为空".to_owned()));
    }
    let source_kind = match spec.direction {
        TransferDirection::Deposit => ContainerKind::Inventory,
        TransferDirection::Withdraw | TransferDirection::Reshelve => ContainerKind::Storage,
    };
    let source_container = snapshot_container(snapshot, source_kind)?;
    let mut source = Vec::with_capacity(spec.indices.len());
    let mut skipped_locked = Vec::new();
    for index in &spec.indices {
        if *index >= source_container.slot_count {
            return Err(AppError::InvalidRequest(format!(
                "源格 {index} 超出{}格位范围（容量 {}）",
                kind_name(source_kind),
                source_container.slot_count
            )));
        }
        let slot = source_container
            .slots
            .iter()
            .find(|slot| slot.index == *index)
            .ok_or_else(|| {
                AppError::InvalidRequest(format!(
                    "{}格 {index} 为空或不存在",
                    kind_name(source_kind)
                ))
            })?;
        // 统一检查装备 Instance.locked 与非装备 slot_locked，避免跳过锁定格对装备失效。
        if !spec.include_locked && slot.is_locked() {
            skipped_locked.push(*index);
            continue;
        }
        let source_item = slot_plan_item(slot, enums)?;
        // `plan_transfer` 对不可堆叠物品按整格数量生成单步，而 `plan_single_move` 仅允许每次 1 件；
        // 实机符文存在静态 max_stack=1 但格内 count=2 的情况，选为源格时必须提前拒绝以免中途 partial。
        // 仅检查所选源格，目标容器中已有此类格子不影响搬运到空格或合并。
        if !source_item.stackable && source_item.count > 1 {
            return Err(AppError::InvalidRequest(format!(
                "格子 {} 的物品定义不可堆叠（max_stack={}）但格内数量为 {}，单步执行仅允许每次 1 件；请用单步接口按每次 1 件处理该格",
                slot.index, source_item.max_stack, source_item.count
            )));
        }
        source.push(source_item);
    }
    if source.is_empty() {
        return Err(AppError::InvalidRequest(
            "所选格子全部被锁定跳过，没有可搬运的物品".to_owned(),
        ));
    }

    let (destination_capacity, page_size, destination_slots, pages, zones_used) =
        if spec.direction == TransferDirection::Withdraw {
            let target = snapshot_container(snapshot, ContainerKind::Inventory)?;
            if target.slot_count == 0 {
                return Err(AppError::Game("背包容量为 0，无法取出物品".to_owned()));
            }
            let items = target
                .slots
                .iter()
                .map(|slot| destination_plan_item(slot, enums))
                .collect();
            (
                target.slot_count,
                target.slot_count,
                items,
                vec![PageInfo {
                    index: 0,
                    unlocked: true,
                }],
                BTreeMap::new(),
            )
        } else {
            let layout = layout
                .ok_or_else(|| AppError::Game("缺少仓库页布局，无法生成仓库方向计划".to_owned()))?;
            if layout.capacity == 0 || layout.pages.is_empty() {
                return Err(AppError::Game(format!(
                    "仓库页布局不可用：{}",
                    layout.issues.join("；")
                )));
            }
            let target = snapshot_container(snapshot, ContainerKind::Storage)?;
            if target.slot_count != layout.capacity {
                return Err(AppError::InvalidRequest(
                    "仓库页布局容量与快照不一致，请刷新快照后重试".to_owned(),
                ));
            }
            let items = target
                .slots
                .iter()
                .map(|slot| destination_plan_item(slot, enums))
                .collect();
            let pages = layout
                .pages
                .iter()
                .map(|page| PageInfo {
                    index: page.index,
                    unlocked: page.unlocked,
                })
                .collect();
            (
                layout.capacity,
                layout.page_size,
                items,
                pages,
                zones.clone(),
            )
        };

    let request = PlanRequest {
        direction: spec.direction,
        source,
        destination_capacity,
        page_size,
        destination_slots,
        pages,
        zones: zones_used.clone(),
    };
    let plan = plan_transfer(&request)
        .map_err(|error| AppError::InvalidRequest(format!("无法生成搬运计划：{error}")))?;
    Ok(BuiltPlan {
        plan,
        skipped_locked,
        zones_used,
    })
}

fn plan_hash(plan: &TransferPlan) -> String {
    let bytes = serde_json::to_vec(&json!({
        "direction": plan.direction,
        "moves": plan.moves,
        "leftovers": plan.leftovers,
    }))
    .unwrap_or_default();
    Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn plan_json(plan: &TransferPlan) -> Value {
    json!({
        "direction": plan.direction,
        "moves": plan.moves,
        "leftovers": plan.leftovers,
        "moved_count": plan.moved_count,
        "move_steps": plan.moves.len(),
    })
}

fn refused_transfer_receipt(
    receipt_id: String,
    spec: &TransferSpec,
    zones: &BTreeMap<SlotCategory, u32>,
    detail: String,
) -> Value {
    let now = deskrawl_adapt::time::now_rfc3339();
    json!({
        "schema": TRANSFER_RECEIPT_SCHEMA,
        "kind": TRANSFER_RECEIPT_KIND,
        "id": receipt_id,
        "created_at": now,
        "finished_at": now,
        "direction": spec.direction,
        "move_direction": direction_label(move_direction_for(spec.direction)),
        "zones": zones,
        "plan_hash": Value::Null,
        "planned_steps": 0,
        "completed_steps": 0,
        "planned_count": 0,
        "moved_count": 0,
        "skipped_steps": 0,
        "moves": [],
        "leftovers": [],
        "steps": [],
        "backup": Value::Null,
        "outcome": "refused",
        "pause_reason": Value::Null,
        "detail": detail,
        "check_game": false,
    })
}

impl App {
    /// `GET /api/v1/storage`：仓库页布局、分区配置与当前搬运门禁状态。
    pub fn storage_json(&self) -> Result<Value, AppError> {
        if self.connected_session().is_none() {
            return Err(AppError::NotConnected);
        }
        let layout = self.backend.storage_state()?;
        let revision =
            crate::revision::current_revision(&self.store, deskrawl_store::DocumentKind::Settings)?;
        let inner = self.inner();
        let online = inner
            .save_state
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .map(|state| state.online);
        Ok(json!({
            "layout": layout,
            "zones": inner.settings.storage.zones,
            "revision": revision,
            "online": online,
            "allow_online": inner.settings.writes.allow_online,
            "drag_confirmed": self.drag_confirmed.load(Ordering::SeqCst),
        }))
    }

    /// `PUT /api/v1/storage/zones`：校验页号存在后合并更新分区配置并持久化。
    pub fn update_storage_zones(
        &self,
        zones: BTreeMap<SlotCategory, u32>,
        expected_revision: Option<&str>,
    ) -> Result<Value, AppError> {
        if self.connected_session().is_none() {
            return Err(AppError::NotConnected);
        }
        if zones.is_empty() {
            return Err(AppError::InvalidRequest("zones 不能为空".to_owned()));
        }
        let layout = self.backend.storage_state()?;
        if layout.page_count == 0 || layout.pages.is_empty() {
            return Err(AppError::Game(
                "无法读取仓库页布局，不能校验分区页号".to_owned(),
            ));
        }
        for (category, page) in &zones {
            if !layout.pages.iter().any(|info| info.index == *page) {
                return Err(AppError::InvalidRequest(format!(
                    "类别 {} 的目标页 {} 不存在（当前共 {} 页）",
                    category.as_str(),
                    page,
                    layout.page_count
                )));
            }
        }
        let (settings, revision) = self.update_settings(expected_revision, true, |settings| {
            for (category, page) in &zones {
                settings.storage.zones.insert(*category, *page);
            }
            Ok(())
        })?;
        self.log(
            "storage",
            "zones_updated",
            format!("已更新 {} 项仓库分区配置", zones.len()),
            json!({ "zones": settings.storage.zones }),
        );
        Ok(json!({
            "zones": settings.storage.zones,
            "revision": revision,
        }))
    }

    /// `POST /api/v1/storage/transfer/preview`：读取实时快照生成搬运计划（不写游戏）。
    pub fn storage_transfer_preview(&self, spec: &TransferSpec) -> Result<Value, AppError> {
        if self.connected_session().is_none() {
            return Err(AppError::NotConnected);
        }
        let snapshot = self.backend.snapshot()?;
        let layout = if spec.direction == TransferDirection::Withdraw {
            None
        } else {
            Some(self.backend.storage_state()?)
        };
        let (zones, enums) = {
            let inner = self.inner();
            (
                inner.settings.storage.zones.clone(),
                inner.enum_catalog.clone(),
            )
        };
        let built = build_transfer_plan(spec, &snapshot, layout.as_ref(), &zones, enums.as_ref())?;
        Ok(json!({
            "direction": spec.direction,
            "move_direction": direction_label(move_direction_for(spec.direction)),
            "captured_at": snapshot.captured_at,
            "zones": built.zones_used,
            "plan": plan_json(&built.plan),
            "skipped_locked": built.skipped_locked,
            "plan_hash": plan_hash(&built.plan),
        }))
    }

    /// `GET /api/v1/storage/receipts`：最近的搬运回执（新到旧，只含 `storage_transfer`）。
    pub fn storage_transfer_receipts(&self, limit: usize) -> Result<Vec<Value>, AppError> {
        let mut out = Vec::with_capacity(limit.min(50));
        let mut before: Option<String> = None;
        while out.len() < limit {
            let page = self
                .store
                .list_receipts(MAX_RECEIPT_LIMIT, before.as_deref())?;
            let Some(last) = page.last() else {
                break;
            };
            for file in &page {
                let is_transfer = file
                    .content
                    .as_ref()
                    .ok()
                    .is_some_and(|value| value["kind"] == TRANSFER_RECEIPT_KIND);
                if is_transfer {
                    out.push(super::writes::receipt_entry(file));
                    if out.len() >= limit {
                        break;
                    }
                }
            }
            before = Some(last.id.clone());
        }
        Ok(out)
    }

    /// 本数据目录中是否已有一步以上成功并核对一致的仓库搬运（结果缓存，不持锁扫盘）。
    fn transfer_done_before(&self) -> Result<bool, AppError> {
        if let Some(done) = *lock(&self.transfer_done) {
            return Ok(done);
        }
        let mut before: Option<String> = None;
        let done = 'scan: loop {
            let page = self
                .store
                .list_receipts(MAX_RECEIPT_LIMIT, before.as_deref())?;
            let Some(last) = page.last() else {
                break false;
            };
            for file in &page {
                let Ok(value) = &file.content else {
                    continue;
                };
                if value["kind"] == TRANSFER_RECEIPT_KIND
                    && value["completed_steps"].as_u64().unwrap_or(0) > 0
                {
                    break 'scan true;
                }
            }
            before = Some(last.id.clone());
        };
        *lock(&self.transfer_done) = Some(done);
        Ok(done)
    }

    /// 后台自动整理一次：宝石/符文（未锁定）与背包剩余空格 ≤ 阈值时按范围的装备存入各自分区页。
    /// 返回 `Ok(Some(说明))` 表示提交了一条搬运回执；无可整理项或前置未满足返回 `Ok(None)`。
    pub async fn auto_organize_once(self: &Arc<Self>) -> Result<Option<String>, AppError> {
        if self.connected_session().is_none() {
            return Ok(None);
        }
        let (cfg, item_catalog, enum_catalog) = {
            let inner = self.inner();
            (
                inner.settings.storage.clone(),
                inner.item_catalog.clone(),
                inner.enum_catalog.clone(),
            )
        };
        if !cfg.auto_organize {
            return Ok(None);
        }
        let snapshot = self.backend.snapshot()?;
        let Some(inv) = snapshot
            .containers
            .iter()
            .find(|c| c.kind == ContainerKind::Inventory && c.available)
        else {
            return Ok(None);
        };
        let free_slots = (inv.slot_count as usize).saturating_sub(inv.slots.len());
        let mut indices: Vec<u32> = Vec::new();
        let mut include_locked = false;
        for slot in &inv.slots {
            let Some(def) = &slot.item else { continue };
            let category = def
                .asset
                .as_deref()
                .and_then(|a| item_catalog.as_ref().and_then(|c| c.item_category(a)))
                .or_else(|| {
                    enum_catalog.as_ref().and_then(|ec| {
                        ec.name_of(EnumKind::ItemType, i64::from(def.item_type))
                            .map(ItemCategory::from_item_type_name)
                    })
                })
                .unwrap_or(ItemCategory::Other);
            let locked = slot.is_locked();
            match category {
                ItemCategory::Gem | ItemCategory::Rune => {
                    if !locked {
                        indices.push(slot.index);
                    }
                }
                ItemCategory::Equipment
                    if cfg.equip_free_threshold > 0
                        && free_slots <= cfg.equip_free_threshold as usize =>
                {
                    let take = match cfg.equip_scope.as_str() {
                        "locked" => locked,
                        "unlocked" => !locked,
                        _ => true,
                    };
                    if take {
                        if locked {
                            include_locked = true;
                        }
                        indices.push(slot.index);
                    }
                }
                _ => {}
            }
        }
        indices.sort_unstable();
        indices.dedup();
        if indices.is_empty() {
            return Ok(None);
        }
        let spec = TransferSpec {
            direction: TransferDirection::Deposit,
            indices,
            include_locked,
        };
        let preview = self.storage_transfer_preview(&spec)?;
        let moves = preview
            .pointer("/plan/move_steps")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if moves == 0 {
            return Ok(None);
        }
        let hash = preview
            .get("plan_hash")
            .and_then(Value::as_str)
            .ok_or_else(|| AppError::Internal("搬运预演缺少 plan_hash".to_owned()))?
            .to_owned();
        let receipt = self.storage_transfer_execute(spec, hash, true).await?;
        let id = receipt
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        Ok(Some(format!(
            "后台自动整理已提交搬运（{moves} 步，回执 {id}）"
        )))
    }

    /// 手动上架前置：把指定仓库格（未锁定）取回背包，返回搬运回执；仅当全部步骤成功时成功。
    pub(super) fn withdraw_storage_for_auction(
        &self,
        indices: Vec<u32>,
    ) -> Result<Value, AppError> {
        if indices.is_empty() || indices.len() > MAX_TRANSFER_INDICES {
            return Err(AppError::InvalidRequest("indices 数量无效".to_owned()));
        }
        let spec = TransferSpec {
            direction: TransferDirection::Withdraw,
            indices,
            include_locked: false,
        };
        let preview = self.storage_transfer_preview(&spec)?;
        let moves = preview
            .pointer("/plan/move_steps")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if moves == 0 {
            return Err(AppError::Conflict(
                "没有可自动取回的仓库物品（可能已锁定或仓库内容已变化）".to_owned(),
            ));
        }
        let hash = preview
            .get("plan_hash")
            .and_then(Value::as_str)
            .ok_or_else(|| AppError::Internal("搬运预演缺少 plan_hash".to_owned()))?
            .to_owned();
        let _tick_guard = lock(&self.managed_tick_lock);
        if lock(&self.managed).machine().state.status.is_active() {
            return Err(AppError::Busy);
        }
        let receipt = self.storage_transfer_execute_blocking(spec, &hash)?;
        let outcome = receipt.get("outcome").and_then(Value::as_str).unwrap_or("");
        if outcome != "ok" {
            return Err(AppError::Conflict(format!(
                "自动取回仓库物品未全部成功（outcome={outcome}，回执 {}）：{}",
                receipt.get("id").and_then(Value::as_str).unwrap_or(""),
                receipt.get("detail").and_then(Value::as_str).unwrap_or("")
            )));
        }
        Ok(receipt)
    }

    /// `POST /api/v1/storage/transfer/execute`：预演复核 → 确认 → 存档备份 → 逐步搬运并核对 → 回执。
    pub async fn storage_transfer_execute(
        self: &Arc<Self>,
        spec: TransferSpec,
        expected_plan_hash: String,
        confirm: bool,
    ) -> Result<Value, AppError> {
        if !confirm {
            return Err(AppError::InvalidRequest("必须传 confirm: true".to_owned()));
        }
        if expected_plan_hash.len() != 64
            || !expected_plan_hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(AppError::InvalidRequest(
                "plan_hash 应为 64 位十六进制".to_owned(),
            ));
        }
        if self.connected_session().is_none() {
            return Err(AppError::NotConnected);
        }
        let app = Arc::clone(self);
        blocking(move || {
            let _tick_guard = lock(&app.managed_tick_lock);
            if lock(&app.managed).machine().state.status.is_active() {
                return Err(AppError::Busy);
            }
            app.storage_transfer_execute_blocking(spec, &expected_plan_hash)
        })
        .await
    }

    fn storage_transfer_execute_blocking(
        &self,
        spec: TransferSpec,
        expected_plan_hash: &str,
    ) -> Result<Value, AppError> {
        self.require_idle()?;
        let save = self.backend.save_state()?;
        let allow_online = self.inner().settings.writes.allow_online;
        if save.online && !allow_online {
            return Err(AppError::OnlineCharacter);
        }

        // 全局执行前提在备份前检查（含 actions.moves 存在性）；不通过时写 refused 回执（不动游戏、不建备份）。
        let refusal_reason = match self.check_executor_ready() {
            Err(reason) => Some(reason),
            Ok(ready) if ready.actions.moves.is_none() => {
                Some("执行器规则 actions.json 缺少搬运条目（moves），无法执行搬运".to_owned())
            }
            Ok(_) if !self.drag_confirmed.load(Ordering::SeqCst) => {
                Some("本次会话尚未确认“没有在拖拽物品”（D-023）".to_owned())
            }
            Ok(_) if self.executor.mouse_left_down() => {
                Some("检测到鼠标左键正在按下，已取消搬运".to_owned())
            }
            Ok(_) => None,
        };
        let (zones, enums) = {
            let inner = self.inner();
            (
                inner.settings.storage.zones.clone(),
                inner.enum_catalog.clone(),
            )
        };
        if let Some(reason) = refusal_reason {
            let id = self.store.new_receipt_id()?;
            let receipt = refused_transfer_receipt(id.clone(), &spec, &zones, reason.clone());
            self.store.write_receipt(&id, &receipt)?;
            self.emit("receipt", json!({ "id": id }).to_string());
            self.log(
                "storage",
                "transfer_refused",
                format!("仓库批量搬运被拒绝：{reason}"),
                json!({ "receipt": id, "detail": reason }),
            );
            return Ok(receipt);
        }

        let snapshot = self.backend.snapshot()?;
        let initial_containers = Containers::from_snapshot(&snapshot).map_err(AppError::Game)?;
        let layout = if spec.direction == TransferDirection::Withdraw {
            None
        } else {
            Some(self.backend.storage_state()?)
        };
        let built = build_transfer_plan(&spec, &snapshot, layout.as_ref(), &zones, enums.as_ref())?;
        let plan = built.plan;
        if plan.moves.is_empty() {
            return Err(AppError::InvalidRequest(
                "计划没有需要执行的搬运步骤（所选格子已在目标页）".to_owned(),
            ));
        }
        if !self.transfer_done_before()? && plan.moves.len() > 1 {
            return Err(AppError::FirstTransferSingle(plan.moves.len()));
        }
        let computed_hash = plan_hash(&plan);
        if computed_hash != expected_plan_hash {
            return Err(AppError::StalePreview(
                "当前快照或分区配置算出的计划与预演不一致，请重新预演后再确认".to_owned(),
            ));
        }

        let receipt_id = self.store.new_receipt_id()?;
        let op = self.begin_with_receipt("storage", &receipt_id)?;
        let result = self.run_storage_transfer(
            &spec,
            &zones,
            &plan,
            &computed_hash,
            &receipt_id,
            initial_containers,
        );
        match &result {
            Ok(value) => {
                let summary = value["detail"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| "仓库搬运已完成".to_owned());
                self.finish(&op.id, Ok(summary));
            }
            Err(err) => self.finish(&op.id, Err(err.to_string())),
        }
        result
    }

    fn run_storage_transfer(
        &self,
        spec: &TransferSpec,
        zones: &BTreeMap<SlotCategory, u32>,
        plan: &TransferPlan,
        plan_hash_hex: &str,
        receipt_id: &str,
        initial_containers: Containers,
    ) -> Result<Value, AppError> {
        let mut receipt =
            refused_transfer_receipt(receipt_id.to_owned(), spec, zones, String::new());
        receipt["plan_hash"] = json!(plan_hash_hex);
        receipt["planned_steps"] = json!(plan.moves.len());
        receipt["planned_count"] = json!(plan.moved_count);
        receipt["moves"] = serde_json::to_value(&plan.moves).unwrap_or(Value::Array(Vec::new()));
        receipt["leftovers"] =
            serde_json::to_value(&plan.leftovers).unwrap_or(Value::Array(Vec::new()));

        // 完整备份存档目录；备份失败整批取消并落回执。
        let backup_result = self.backend.save_directories().and_then(|dirs| {
            self.store
                .backup_game_saves(
                    &dirs,
                    &json!({
                        "receipt": receipt_id,
                        "kind": TRANSFER_RECEIPT_KIND,
                        "direction": spec.direction,
                    }),
                )
                .map_err(AppError::from)
        });
        let backup = match backup_result {
            Ok(backup) => json!({
                "id": backup.id,
                "path": backup.path.display().to_string(),
                "files": backup.files,
                "bytes": backup.bytes,
            }),
            Err(error) => {
                let detail = format!("存档备份失败，整批已取消：{error}");
                receipt["outcome"] = json!("cancelled");
                receipt["detail"] = json!(detail);
                self.store.write_receipt(receipt_id, &receipt)?;
                self.emit("receipt", json!({ "id": receipt_id }).to_string());
                self.log(
                    "storage",
                    "transfer_cancelled",
                    format!("仓库搬运取消：{detail}"),
                    json!({ "receipt": receipt_id }),
                );
                return Ok(receipt);
            }
        };
        receipt["backup"] = backup;

        let proto_direction = move_direction_for(spec.direction);
        let mut expected_before = initial_containers;
        let mut steps = Vec::new();
        let mut completed_steps = 0usize;
        let mut moved_count = 0u32;
        let mut stop_detail: Option<String> = None;
        let mut pause_reason: Option<&'static str> = None;
        let mut check_game = false;

        for (index, planned) in plan.moves.iter().enumerate() {
            let move_spec = StorageMoveSpec {
                direction: proto_direction,
                from: planned.from,
                to: planned.to,
                count: planned.count,
            };
            let result =
                self.storage_move_blocking_inner(move_spec, Some(&expected_before), false, None);
            let (outcome, verified, detail, step_ok, next_containers) = match result {
                Ok((value, after)) => {
                    let outcome = value["outcome"].as_str().unwrap_or("unknown").to_owned();
                    let verified = value["verified"]["state"]
                        .as_str()
                        .unwrap_or("unavailable")
                        .to_owned();
                    let detail = value["detail"]
                        .as_str()
                        .or_else(|| value["verified"]["detail"].as_str())
                        .map(str::to_owned);
                    let ok = outcome == "ok" && verified == "ok";
                    (outcome, verified, detail, ok, after)
                }
                Err(err) => (
                    "failed".to_owned(),
                    "unavailable".to_owned(),
                    Some(format!("单步执行失败：{err}")),
                    false,
                    None,
                ),
            };
            if step_ok {
                completed_steps += 1;
                moved_count = moved_count.saturating_add(planned.count);
                if let Some(after) = next_containers {
                    expected_before = after;
                }
            }
            steps.push(json!({
                "step": index,
                "from": planned.from,
                "to": planned.to,
                "count": planned.count,
                "page": planned.page,
                "merge": planned.merge,
                "outcome": outcome,
                "verified": verified,
                "detail": detail,
                "ok": step_ok,
            }));
            if !step_ok {
                check_game = outcome == "unknown" || verified == "unavailable";
                pause_reason = Some(if verified == "mismatch" {
                    "readback_mismatch"
                } else {
                    "step_failed"
                });
                let reason =
                    detail.unwrap_or_else(|| format!("步骤 {} 未成功（{outcome}）", index + 1));
                stop_detail = Some(if completed_steps > 0 {
                    format!(
                        "第 {} 步（{} → {} ×{}）未完成，已停止后续步骤：{reason}",
                        index + 1,
                        planned.from,
                        planned.to,
                        planned.count
                    )
                } else {
                    format!("首个搬运步骤未完成，未搬动任何计划物品：{reason}")
                });
                break;
            }
        }

        let remaining_steps = plan.moves.len().saturating_sub(steps.len());
        let outcome = if check_game {
            "unknown"
        } else if stop_detail.is_some() {
            if completed_steps > 0 {
                "partial"
            } else {
                "refused"
            }
        } else if !plan.leftovers.is_empty() {
            "paused"
        } else {
            "ok"
        };
        if stop_detail.is_none() && !plan.leftovers.is_empty() {
            let left_count: u32 = plan.leftovers.iter().map(|left| left.count).sum();
            pause_reason = Some("target_page_full");
            stop_detail = Some(format!(
                "计划内步骤已全部完成；目标页已满，{left_count} 件物品留在源格，已暂停等待处理"
            ));
        }

        receipt["outcome"] = json!(outcome);
        receipt["pause_reason"] = json!(pause_reason);
        receipt["completed_steps"] = json!(completed_steps);
        receipt["moved_count"] = json!(moved_count);
        receipt["skipped_steps"] = json!(remaining_steps);
        receipt["steps"] = json!(steps);
        receipt["detail"] = json!(stop_detail);
        receipt["check_game"] = json!(check_game);
        receipt["finished_at"] = json!(deskrawl_adapt::time::now_rfc3339());

        self.store.write_receipt(receipt_id, &receipt)?;
        if completed_steps > 0 {
            *lock(&self.transfer_done) = Some(true);
        }
        self.emit("receipt", json!({ "id": receipt_id }).to_string());
        self.log(
            "storage",
            "transfer",
            format!(
                "仓库批量搬运（{}）：{}，完成 {completed_steps}/{} 步、共 {moved_count} 件",
                direction_label(proto_direction),
                outcome,
                plan.moves.len()
            ),
            json!({
                "receipt": receipt_id,
                "outcome": outcome,
                "completed_steps": completed_steps,
                "moved_count": moved_count,
                "pause_reason": pause_reason,
            }),
        );
        Ok(receipt)
    }
}
