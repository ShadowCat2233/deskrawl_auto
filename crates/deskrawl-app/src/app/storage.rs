//! 仓库搬运的宿主端接入（`docs/m11b-spec.md` 第 5 节 M11b-3 第一步）：
//! 经执行器客户端投递 `MoveSlot`，每次投递前后各读一次只读快照，按搬运计划核对源格与目标格的变化。
//!
//! 本模块只做单步搬运与读回核对；分区配置、搬运计划接口、确认、备份、回执与前端在后续步骤接入。

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use deskrawl_core::{ContainerKind, Slot, Snapshot};
use deskrawl_exec_proto::{
    ArmPayload, Command as ExecCommand, MoveDirection, Outcome as ProtoOutcome,
    Request as ExecRequest, Response as ExecResponse, adapter_digest,
};
use serde_json::{Value, json};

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
    /// `POST /api/v1/storage/move`：宿主接入 `MoveSlot` 的单步搬运（M11b-3 第一步）。
    ///
    /// 前置检查、单步校验、`Arm`、投递前后只读快照核对与卸载都在阻塞线程中完成；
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
            let op = app.begin("storage")?;
            let outcome = app.storage_move_blocking(spec);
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

    fn storage_move_blocking(&self, spec: StorageMoveSpec) -> Result<Value, AppError> {
        let mut report = MoveReport::new();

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
                return Ok(report.json(&spec));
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
                return Ok(report.json(&spec));
            }
        };

        // 3. 搬运条目必须存在（缺失时组件会以 NotArmed 拒绝，宿主在启用前就拒绝）。
        if ready.actions.moves.is_none() {
            let reason = "执行器规则 actions.json 缺少搬运条目（moves），无法执行搬运".to_owned();
            checked(&mut report.checks, "moves", false, Some(reason.clone()));
            report.detail = Some(reason);
            return Ok(report.json(&spec));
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
            return Ok(report.json(&spec));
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
            return Ok(report.json(&spec));
        }
        checked(&mut report.checks, "mouse_left_up", true, None);

        // 5. 执行前只读快照与单步校验。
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
                return Ok(report.json(&spec));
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
                return Ok(report.json(&spec));
            }
        };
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
                return Ok(report.json(&spec));
            }
        };

        // 6. 打开会话并投递 Arm / MoveSlot。
        let digest = adapter_digest(&ready.adapter_id);
        let mut session = match self.executor.open_session(ready.pid, &ready.dll_path) {
            Ok(session) => session,
            Err(err) => {
                report.outcome = MoveOutcome::NotStarted;
                report.detail = Some(format!("无法启动执行器会话：{err}"));
                return Ok(report.json(&spec));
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
        Ok(report.json(&spec))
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
