//! 模拟后端（`docs/managed-spike.md` 第 5.4、5.6 节）：虚构的背包、规则与游戏状态。
//!
//! 写入按 M7 的前置检查建模（在线角色、正在保存、写入不可用、目标身份）。批量操作按
//! `docs/executor-spike.md` 第 2.2 节建模：三者都跳过锁定物品；分解另跳过受保护物品与其他品质，
//! 出售只处理面板开关范围内的物品，存入跳过分配给战斗自动化的消耗品并受仓库容量限制。
//! 故障由测试经 [`Fault`]（读取与锁定）和 [`ExecFault`]（自动执行）注入。全部为虚构数据。

use std::collections::BTreeMap;

use deskrawl_core::{
    Affix, Container, ContainerKind, EnumCatalog, EnumKind, Instance, InstanceState, ItemDef,
    RuleSet, Slot, Snapshot,
};
use deskrawl_game::{GameStatus, SaveState, uid_digest};

use crate::backend::{
    BulkMode, BulkOutcome, BulkRequest, BulkResult, ExecutorStatus, LockOutcome, LockRequest,
    LockResult, ManagedBackend, ManagedError, Now, Observation,
};
use crate::plan::{PLAYING_STATE, TOWN_AREA, inventory_signature};
use crate::settings::BulkAction;

/// 模拟品质：普通。
pub const PLAIN: i32 = 0;
/// 模拟品质：高级。
pub const GRAND: i32 = 3;

/// 模拟的一个背包格子。
#[derive(Debug, Clone, PartialEq)]
pub struct SimSlot {
    /// uid；没有 uid 的是可堆叠物品。
    pub uid: Option<String>,
    /// 资源名。
    pub asset: String,
    /// 品质。
    pub rarity: i32,
    /// 唯一词条的数值；`None` 表示完整性校验失败（规则结果为 `Unknown`）。
    pub might: Option<f32>,
    /// 锁定标志。
    pub locked: bool,
    /// 数量。
    pub count: i32,
    /// 受保护（分解跳过）。
    pub protected: bool,
    /// 分配给战斗自动化的消耗品（存入跳过）。
    pub combat: bool,
}

impl SimSlot {
    /// 一件装备。
    pub fn gear(uid: &str, rarity: i32, might: Option<f32>, locked: bool) -> Self {
        Self {
            uid: Some(uid.to_owned()),
            asset: "sim_blade".to_owned(),
            rarity,
            might,
            locked,
            count: 1,
            protected: false,
            combat: false,
        }
    }

    /// 一组可堆叠物品（消耗品）。
    pub fn stack(count: i32) -> Self {
        Self {
            uid: None,
            asset: "sim_pebble".to_owned(),
            rarity: PLAIN,
            might: None,
            locked: false,
            count,
            protected: false,
            combat: false,
        }
    }

    /// 标为受保护。
    #[must_use]
    pub fn protected(mut self) -> Self {
        self.protected = true;
        self
    }

    /// 标为分配给战斗自动化。
    #[must_use]
    pub fn combat(mut self) -> Self {
        self.combat = true;
        self
    }
}

/// 下一次自动执行的故障（`docs/executor-spec.md` 第 6 节的失败类别）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecFault {
    /// 消息没有被处理：未开始执行。
    NotStarted,
    /// 组件在调用前拒绝。
    Refused,
    /// 托管异常：未执行。
    Failed,
    /// 执行了，但结果未知（例如执行中超时）。
    Unknown,
    /// 执行了，返回的件数比实际多 1。
    WrongReturn,
    /// 执行了，并且一件托管锁定的物品丢失（模拟锁定被绕过）。
    LosesLocked,
    /// `perform` 返回后端错误。
    Error,
}

impl ExecFault {
    /// 全部故障。
    pub const ALL: [ExecFault; 7] = [
        ExecFault::NotStarted,
        ExecFault::Refused,
        ExecFault::Failed,
        ExecFault::Unknown,
        ExecFault::WrongReturn,
        ExecFault::LosesLocked,
        ExecFault::Error,
    ];
}

/// 一次批量操作的效果。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BulkEffect {
    /// 处理（分解、出售或存入）的格子数。
    pub processed: usize,
    /// 存入时仓库放不下、留在背包的格子数。
    pub not_fit: usize,
}

/// 一次模拟的自动执行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimPerform {
    /// 执行回执编号。
    pub receipt: String,
    /// 请求。
    pub request: BulkRequest,
    /// 结果。
    pub outcome: BulkOutcome,
    /// 实际处理的格子数。
    pub processed: usize,
}

/// 下一次写入的故障。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockFault {
    /// 写入失败。
    Failed,
    /// 读回不一致，已写回原值。
    RolledBack,
    /// 其他操作在运行。
    Busy,
    /// 后端错误。
    Error,
}

/// 一次模拟写入。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimWrite {
    /// 回执 ID。
    pub receipt: String,
    /// 格子。
    pub index: u32,
    /// uid。
    pub uid: Option<String>,
    /// 目标值。
    pub value: bool,
    /// 结果。
    pub outcome: LockOutcome,
}

/// 模拟游戏。
#[derive(Debug, Clone)]
pub struct SimGame {
    /// 背包：格子下标 → 物品。
    pub inventory: BTreeMap<u32, SimSlot>,
    /// 背包格子数。
    pub inventory_size: u32,
    /// 区域常量名。
    pub area: String,
    /// 游戏状态常量名。
    pub game_state: String,
    /// 正在保存。
    pub saving: bool,
    /// 在线角色。
    pub online: bool,
    /// 设置中允许对在线角色写入。
    pub allow_online: bool,
    /// 写入支持不可用的原因。
    pub write_blocker: Option<String>,
    /// 游戏版本。
    pub game_build: String,
    /// 是否已连接。
    pub connected: bool,
    /// 快照读取失败的原因。
    pub snapshot_error: Option<String>,
    /// 下一次观察返回的错误。
    pub next_observe_error: Option<ManagedError>,
    /// 下一次写入的故障。
    pub next_lock_fault: Option<LockFault>,
    /// 本数据目录是否已有成功写入。
    pub applied_before: bool,
    /// 规则。
    pub rules: RuleSet,
    /// 时钟（毫秒）。
    pub clock_ms: u64,
    /// 每次观察推进的毫秒数。
    pub step_ms: u64,
    /// 写入记录。
    pub writes: Vec<SimWrite>,
    /// 已分配的 ID 数。
    pub ids: u32,
    /// 仓库：格子下标 → 物品。
    pub storage: BTreeMap<u32, SimSlot>,
    /// 仓库格子数。
    pub storage_size: u32,
    /// 商人面板的类型开关：装备。
    pub sell_gear: bool,
    /// 商人面板的类型开关：消耗品。
    pub sell_consumables: bool,
    /// 商人面板打开的品质开关。
    pub sell_rarities: Vec<i32>,
    /// 执行器状态。
    pub executor: ExecutorStatus,
    /// 用户已确认“没有在拖拽物品”。
    pub drag_confirmed: bool,
    /// 本数据目录已有成功的自动执行。
    pub bulk_applied_before: bool,
    /// 下一次自动执行的故障。
    pub next_exec_fault: Option<ExecFault>,
    /// 自动执行记录。
    pub performs: Vec<SimPerform>,
}

/// 模拟的枚举目录。
pub fn sim_catalog() -> EnumCatalog {
    let mut catalog = EnumCatalog::new();
    let list = |items: &[(&str, i64)]| -> Vec<(String, i64)> {
        items.iter().map(|(n, v)| ((*n).to_owned(), *v)).collect()
    };
    catalog.insert(
        EnumKind::ItemType,
        list(&[("KindBlade", 1), ("KindPebble", 2)]),
    );
    catalog.insert(
        EnumKind::EquipSlot,
        list(&[("SlotNone", 0), ("SlotHand", 1)]),
    );
    catalog.insert(
        EnumKind::Rarity,
        list(&[
            ("TierPlain", i64::from(PLAIN)),
            ("TierGrand", i64::from(GRAND)),
        ]),
    );
    catalog.insert(
        EnumKind::HeroClass,
        list(&[("ClassNone", 0), ("ClassFighter", 1)]),
    );
    catalog.insert(EnumKind::Stat, list(&[("StatMight", 1)]));
    catalog.insert(EnumKind::ModifierKind, list(&[("ModFlat", 0)]));
    catalog
}

/// 模拟规则：保留词条数值不低于 5 的高级装备。
pub fn sim_rules() -> RuleSet {
    let text = r#"{
        "schema": 1,
        "affix_capacity": {"TierGrand": 4, "TierPlain": 4},
        "rules": [{
            "id": "keep-grand",
            "name": "保留高级装备",
            "enabled": true,
            "action": "lock",
            "filter": {
                "containers": [], "item_types": [], "equip_slots": [],
                "rarities": ["TierGrand"], "classes": [],
                "level": {"min": null, "max": null}, "locked": null, "ancient": null
            },
            "stats": [{"stat": "StatMight", "kind": null, "op": "gte", "value": 5}],
            "min_hits": 1
        }]
    }"#;
    RuleSet::from_json_str(text).unwrap_or_default()
}

impl Default for SimGame {
    fn default() -> Self {
        Self {
            inventory: BTreeMap::new(),
            inventory_size: 80,
            area: TOWN_AREA.to_owned(),
            game_state: PLAYING_STATE.to_owned(),
            saving: false,
            online: false,
            allow_online: false,
            write_blocker: None,
            game_build: "sim-1".to_owned(),
            connected: true,
            snapshot_error: None,
            next_observe_error: None,
            next_lock_fault: None,
            applied_before: true,
            rules: sim_rules(),
            clock_ms: 1_000_000,
            step_ms: 1_000,
            writes: Vec::new(),
            ids: 0,
            storage: BTreeMap::new(),
            storage_size: 40,
            sell_gear: true,
            sell_consumables: true,
            sell_rarities: vec![PLAIN, GRAND],
            executor: ExecutorStatus::Available,
            drag_confirmed: true,
            bulk_applied_before: true,
            next_exec_fault: None,
            performs: Vec::new(),
        }
    }
}

impl SimGame {
    /// 标准背包：两件要锁定的保留物品（一件 `Match`、一件 `Unknown`）、一件用户已锁定的保留物品、
    /// 一件用户已锁定的普通物品、两件可处理的装备与一组可堆叠物品。
    pub fn standard() -> Self {
        let mut game = Self::default();
        let items = [
            (0, SimSlot::gear("uid-a", GRAND, Some(12.0), false)),
            (1, SimSlot::gear("uid-b", GRAND, None, false)),
            (2, SimSlot::gear("uid-c", PLAIN, Some(12.0), false)),
            (3, SimSlot::gear("uid-d", GRAND, Some(2.0), false)),
            (4, SimSlot::gear("uid-e", GRAND, Some(20.0), true)),
            (5, SimSlot::gear("uid-f", PLAIN, Some(1.0), true)),
            (6, SimSlot::stack(5)),
        ];
        game.inventory.extend(items);
        game
    }

    /// 某 uid 当前的锁定状态。
    pub fn locked_by_uid(&self) -> BTreeMap<String, bool> {
        self.inventory
            .values()
            .filter_map(|s| s.uid.clone().map(|u| (u, s.locked)))
            .collect()
    }

    /// 托管写入成功（锁定）的格子 uid。
    pub fn managed_locked(&self) -> Vec<String> {
        self.writes
            .iter()
            .filter(|w| w.value && w.outcome == LockOutcome::Written)
            .filter_map(|w| w.uid.clone())
            .collect()
    }

    /// 模拟用户按下批量按钮。规则与执行器调用的游戏方法相同（[`SimGame::bulk_effect`]），因为
    /// 两者调用的是同一个游戏方法。返回处理件数。
    pub fn bulk(&mut self, action: BulkAction, rarity: Option<i32>) -> usize {
        self.bulk_effect(action, rarity).processed
    }

    /// 按 `docs/executor-spike.md` 第 2.2 节执行一次批量操作。
    pub fn bulk_effect(&mut self, action: BulkAction, rarity: Option<i32>) -> BulkEffect {
        let mut effect = BulkEffect::default();
        let candidates: Vec<u32> = self
            .inventory
            .iter()
            .filter(|(_, s)| !s.locked)
            .filter(|(_, s)| match action {
                BulkAction::Salvage => s.uid.is_some() && !s.protected && Some(s.rarity) == rarity,
                BulkAction::Sell => {
                    let kind_on = if s.uid.is_some() {
                        self.sell_gear
                    } else {
                        self.sell_consumables
                    };
                    kind_on && self.sell_rarities.contains(&s.rarity)
                }
                BulkAction::Deposit => !(s.uid.is_none() && s.combat),
            })
            .map(|(i, _)| *i)
            .collect();
        for index in candidates {
            if action == BulkAction::Deposit {
                // 放入第一个空格；放不下的留在背包（游戏返回“未放入格数”）。
                let free = (0..self.storage_size).find(|i| !self.storage.contains_key(i));
                match (free, self.inventory.remove(&index)) {
                    (Some(to), Some(slot)) => {
                        self.storage.insert(to, slot);
                        effect.processed += 1;
                    }
                    (None, Some(slot)) => {
                        self.inventory.insert(index, slot);
                        effect.not_fit += 1;
                    }
                    (_, None) => {}
                }
            } else if self.inventory.remove(&index).is_some() {
                effect.processed += 1;
            }
        }
        effect
    }

    /// 托管使用的背包摘要。
    pub fn signature(&self) -> String {
        let snapshot = self.snapshot();
        snapshot
            .containers
            .iter()
            .find(|c| c.kind == ContainerKind::Inventory)
            .map(inventory_signature)
            .unwrap_or_default()
    }

    fn slots(items: &BTreeMap<u32, SimSlot>) -> Vec<Slot> {
        items
            .iter()
            .map(|(index, s)| Slot {
                index: *index,
                count: s.count,
                uid: s.uid.clone(),
                slot_locked: s.uid.is_none() && s.locked,
                item: Some(ItemDef {
                    asset: Some(s.asset.clone()),
                    item_type: if s.uid.is_some() { 1 } else { 2 },
                    equip_slot: i32::from(s.uid.is_some()),
                    base_rarity: s.rarity,
                    class_mask: 1,
                    max_stack: if s.uid.is_some() { 1 } else { 99 },
                }),
                instance: if s.uid.is_some() {
                    InstanceState::Present(Instance {
                        item_level: 10,
                        rarity: s.rarity,
                        locked: s.locked,
                        affixes: vec![Affix {
                            stat: 1,
                            kind: 0,
                            value: s.might,
                        }],
                        upgrade_level: None,
                        is_ancient: Some(false),
                        is_black_mist: Some(false),
                    })
                } else {
                    InstanceState::None
                },
                issues: Vec::new(),
            })
            .collect()
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            captured_at: format!("sim+{}", self.clock_ms),
            complete: true,
            issues: Vec::new(),
            containers: vec![
                Container {
                    kind: ContainerKind::Inventory,
                    available: true,
                    slot_count: self.inventory_size,
                    slots: Self::slots(&self.inventory),
                },
                Container {
                    kind: ContainerKind::Storage,
                    available: true,
                    slot_count: self.storage_size,
                    slots: Self::slots(&self.storage),
                },
            ],
        }
    }

    /// 组件在主线程调用前的检查（`docs/executor-spike.md` 第 4.4 节）；不通过时返回原因。
    fn exec_refusal(
        &self,
        request: &BulkRequest,
        rarity: Option<i32>,
        before: &str,
    ) -> Option<String> {
        if let ExecutorStatus::Unavailable(reason) = &self.executor {
            return Some(format!("执行器不可用：{}", reason.text()));
        }
        // 分解与存入自己不检查“忙”标志，组件必须替它们检查（D-023）。
        if self.saving {
            return Some("存档系统忙".to_owned());
        }
        if self.area != TOWN_AREA || self.game_state != PLAYING_STATE {
            return Some("游戏不在城镇或不在游玩中".to_owned());
        }
        if before != request.expected_signature {
            return Some("背包摘要与请求不同".to_owned());
        }
        if request.action == BulkAction::Salvage && rarity.is_none() {
            return Some("分解品质不在允许范围内".to_owned());
        }
        if request.mode == BulkMode::Test {
            let unlocked = self.inventory.values().filter(|s| !s.locked).count();
            if request.action != BulkAction::Deposit || unlocked != 1 {
                return Some("test 模式只允许存入，且背包恰好一件未锁定物品".to_owned());
            }
        }
        None
    }

    /// 模拟锁定被绕过：移走一件托管锁定的物品。
    fn lose_managed_lock(&mut self) {
        let managed = self.managed_locked();
        let target = self
            .inventory
            .iter()
            .find(|(_, s)| s.uid.as_ref().is_some_and(|u| managed.contains(u)))
            .map(|(i, _)| *i);
        if let Some(index) = target {
            self.inventory.remove(&index);
        }
    }

    fn simulate_perform(&mut self, request: &BulkRequest) -> Result<BulkResult, ManagedError> {
        if !self.connected {
            return Err(ManagedError::NotConnected);
        }
        let fault = self.next_exec_fault.take();
        if fault == Some(ExecFault::Error) {
            return Err(ManagedError::Read("模拟执行器错误".to_owned()));
        }
        let receipt = format!("exec-{}", self.next_id());
        let before = self.signature();
        let rarity = request
            .rarity
            .as_deref()
            .and_then(|name| sim_catalog().value_of(EnumKind::Rarity, name))
            .and_then(|v| i32::try_from(v).ok());
        let mut result = BulkResult {
            outcome: BulkOutcome::NoOp,
            returned: None,
            before_signature: Some(before.clone()),
            after_signature: None,
            exception: None,
            detail: None,
            receipt: receipt.clone(),
        };
        let mut processed = 0;
        match (fault, self.exec_refusal(request, rarity, &before)) {
            (Some(ExecFault::NotStarted), _) => {
                result.outcome = BulkOutcome::NotStarted;
                result.detail = Some("模拟：游戏没有处理执行消息".to_owned());
            }
            (Some(ExecFault::Refused), _) => {
                result.outcome = BulkOutcome::Refused;
                result.detail = Some("模拟：组件拒绝".to_owned());
            }
            (_, Some(reason)) => {
                result.outcome = BulkOutcome::Refused;
                result.detail = Some(reason);
            }
            (Some(ExecFault::Failed), None) => {
                result.outcome = BulkOutcome::Failed;
                result.exception = Some("模拟托管异常：空引用".to_owned());
            }
            (_, None) if request.mode == BulkMode::DryRun => {
                result.detail = Some("dry_run：未调用游戏方法".to_owned());
            }
            (_, None) => {
                let effect = self.bulk_effect(request.action, rarity);
                processed = effect.processed;
                let count = i32::try_from(effect.processed).unwrap_or(i32::MAX);
                let not_fit = i32::try_from(effect.not_fit).unwrap_or(i32::MAX);
                result.returned = match request.action {
                    BulkAction::Salvage => Some((count, 0)),
                    BulkAction::Deposit => Some((count, not_fit)),
                    BulkAction::Sell => None,
                };
                result.outcome = if processed > 0 {
                    BulkOutcome::Ok
                } else {
                    BulkOutcome::NoOp
                };
                match fault {
                    Some(ExecFault::Unknown) => {
                        result.outcome = BulkOutcome::Unknown;
                        result.returned = None;
                        result.detail = Some("模拟：执行中超时".to_owned());
                    }
                    Some(ExecFault::WrongReturn) => {
                        result.returned = result.returned.map(|(a, b)| (a.saturating_add(1), b));
                    }
                    Some(ExecFault::LosesLocked) => self.lose_managed_lock(),
                    _ => {}
                }
                if request.mode == BulkMode::Apply && result.outcome == BulkOutcome::Ok {
                    self.bulk_applied_before = true;
                }
            }
        }
        result.after_signature = Some(self.signature());
        self.performs.push(SimPerform {
            receipt,
            request: request.clone(),
            outcome: result.outcome,
            processed,
        });
        Ok(result)
    }

    fn write_refusal(&self) -> Option<String> {
        if let Some(reason) = &self.write_blocker {
            return Some(format!("写入功能不可用：{reason}"));
        }
        (self.online && !self.allow_online)
            .then(|| "当前是在线角色：设置中未允许对在线角色写入".to_owned())
    }

    fn next_id(&mut self) -> String {
        self.ids += 1;
        format!("20261225T000000000Z-{:08}", self.ids)
    }
}

impl ManagedBackend for SimGame {
    fn now(&self) -> Now {
        Now {
            ms: self.clock_ms,
            text: format!("sim+{}", self.clock_ms),
        }
    }

    fn observe(&mut self) -> Result<Observation, ManagedError> {
        self.clock_ms += self.step_ms;
        if let Some(error) = self.next_observe_error.take() {
            return Err(error);
        }
        if !self.connected {
            return Err(ManagedError::NotConnected);
        }
        Ok(Observation {
            game_build: Some(self.game_build.clone()),
            save: Ok(SaveState {
                character_mode: i64::from(self.online),
                online: self.online,
                playing: self.game_state == PLAYING_STATE,
                saving: self.saving,
                dirty: Some(false),
            }),
            status: GameStatus {
                game_state: Some(self.game_state.clone()),
                area: Some(self.area.clone()),
                ..GameStatus::default()
            },
            snapshot: match &self.snapshot_error {
                Some(reason) => Err(reason.clone()),
                None => Ok(self.snapshot()),
            },
            rules: self.rules.clone(),
            catalog: sim_catalog(),
            item_catalog: None,
            write_refusal: self.write_refusal(),
            applied_before: self.applied_before,
        })
    }

    fn set_lock(&mut self, request: &LockRequest) -> Result<LockResult, ManagedError> {
        if !self.connected {
            return Err(ManagedError::NotConnected);
        }
        let fault = self.next_lock_fault.take();
        match fault {
            Some(LockFault::Busy) => return Err(ManagedError::Busy),
            Some(LockFault::Error) => return Err(ManagedError::Read("模拟写入错误".to_owned())),
            _ => {}
        }
        let receipt = self.next_id();
        let refusal = self.write_refusal().or_else(|| {
            self.saving
                .then(|| "存档系统正在保存".to_owned())
                .or_else(|| (self.area != TOWN_AREA).then(|| "不在城镇".to_owned()))
        });
        let slot = self.inventory.get_mut(&request.index);
        let uid = slot.as_ref().and_then(|s| s.uid.clone());
        let same = slot
            .as_ref()
            .is_some_and(|s| s.uid.as_deref().map(uid_digest) == request.uid_digest);
        let (outcome, detail) = match (slot, refusal) {
            (_, Some(reason)) => (LockOutcome::Refused, Some(reason)),
            (Some(_), None) if !same => (
                LockOutcome::Refused,
                Some("格子中的物品与发起时不同（uid 摘要不符）".to_owned()),
            ),
            (None, None) => (LockOutcome::Refused, Some("格子为空".to_owned())),
            (Some(slot), None) => {
                if slot.locked == request.value {
                    (LockOutcome::NoOp, None)
                } else {
                    match fault {
                        Some(LockFault::Failed) => {
                            (LockOutcome::Failed, Some("模拟写入失败".to_owned()))
                        }
                        Some(LockFault::RolledBack) => (
                            LockOutcome::RolledBack,
                            Some("读回值与写入值不一致，已写回原值".to_owned()),
                        ),
                        _ => {
                            slot.locked = request.value;
                            if request.value {
                                self.applied_before = true;
                            }
                            (LockOutcome::Written, None)
                        }
                    }
                }
            }
        };
        self.writes.push(SimWrite {
            receipt: receipt.clone(),
            index: request.index,
            uid,
            value: request.value,
            outcome,
        });
        Ok(LockResult {
            outcome,
            receipt: Some(receipt),
            detail,
        })
    }

    fn new_round_id(&mut self) -> Result<String, ManagedError> {
        Ok(self.next_id())
    }

    fn item_name(&self, asset: &str) -> Option<String> {
        Some(format!("模拟物品 {asset}"))
    }

    fn button_label(&self, action: BulkAction, rarity: Option<&str>) -> String {
        match rarity {
            Some(r) => format!("{}（{r}）", action.label()),
            None => action.label().to_owned(),
        }
    }

    fn executor_status(&mut self) -> ExecutorStatus {
        self.executor.clone()
    }

    fn perform(&mut self, request: &BulkRequest) -> Result<BulkResult, ManagedError> {
        self.simulate_perform(request)
    }

    fn drag_confirmed(&self) -> bool {
        self.drag_confirmed
    }

    fn writes_allow_online(&self) -> bool {
        self.allow_online
    }

    fn bulk_applied_before(&self) -> bool {
        self.bulk_applied_before
    }
}

/// 可注入的故障（`docs/managed-spike.md` 第 5.4 节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// 连接断开。
    Disconnect,
    /// 一次读取失败。
    ReadFailure,
    /// 一次“其他操作在运行”。
    ObserveBusy,
    /// 快照持续读取失败。
    SnapshotFailure,
    /// 下一次写入失败。
    WriteFailure,
    /// 下一次写入读回不一致。
    ReadbackMismatch,
    /// 下一次写入遇到其他操作在运行。
    WriteBusy,
    /// 下一次写入返回后端错误。
    WriteError,
    /// 离开城镇。
    LeaveTown,
    /// 开始保存且不结束。
    SavingStarts,
    /// 角色模式变为在线。
    GoesOnline,
    /// 写入支持变为不可用。
    WriteBlocked,
    /// 物品身份变化：玩家把第一件未锁定的高级装备移到别的格子。
    IdentityChange,
    /// 时间跳过默认的等待超时（11 分钟）。
    ManualTimeout,
    /// 用户处理了一件托管锁定的物品（先解锁再移走）。
    UserProcessesLocked,
    /// 游戏更新。
    GameUpdate,
}

impl Fault {
    /// 全部故障。
    pub const ALL: [Fault; 16] = [
        Fault::Disconnect,
        Fault::ReadFailure,
        Fault::ObserveBusy,
        Fault::SnapshotFailure,
        Fault::WriteFailure,
        Fault::ReadbackMismatch,
        Fault::WriteBusy,
        Fault::WriteError,
        Fault::LeaveTown,
        Fault::SavingStarts,
        Fault::GoesOnline,
        Fault::WriteBlocked,
        Fault::IdentityChange,
        Fault::ManualTimeout,
        Fault::UserProcessesLocked,
        Fault::GameUpdate,
    ];

    /// 注入到模拟游戏。
    pub fn apply(self, game: &mut SimGame) {
        match self {
            Fault::Disconnect => game.connected = false,
            Fault::ReadFailure => {
                game.next_observe_error = Some(ManagedError::Read("模拟读取失败".to_owned()));
            }
            Fault::ObserveBusy => game.next_observe_error = Some(ManagedError::Busy),
            Fault::SnapshotFailure => game.snapshot_error = Some("模拟快照失败".to_owned()),
            Fault::WriteFailure => game.next_lock_fault = Some(LockFault::Failed),
            Fault::ReadbackMismatch => game.next_lock_fault = Some(LockFault::RolledBack),
            Fault::WriteBusy => game.next_lock_fault = Some(LockFault::Busy),
            Fault::WriteError => game.next_lock_fault = Some(LockFault::Error),
            Fault::LeaveTown => game.area = "Combat".to_owned(),
            Fault::SavingStarts => game.saving = true,
            Fault::GoesOnline => game.online = true,
            Fault::WriteBlocked => game.write_blocker = Some("模拟结构不可用".to_owned()),
            Fault::IdentityChange => {
                let from = game
                    .inventory
                    .iter()
                    .find(|(_, s)| s.rarity == GRAND && !s.locked && s.uid.is_some())
                    .map(|(i, _)| *i);
                let to = (0..game.inventory_size)
                    .rev()
                    .find(|i| !game.inventory.contains_key(i));
                if let (Some(from), Some(to)) = (from, to)
                    && let Some(slot) = game.inventory.remove(&from)
                {
                    game.inventory.insert(to, slot);
                }
            }
            Fault::ManualTimeout => game.clock_ms += 11 * 60_000,
            Fault::UserProcessesLocked => game.lose_managed_lock(),
            Fault::GameUpdate => game.game_build = "sim-2".to_owned(),
        }
    }

    /// 撤销持续性的故障（模拟用户排除问题）。一次性故障与已发生的物品变化不撤销。
    pub fn heal(game: &mut SimGame) {
        game.connected = true;
        game.snapshot_error = None;
        game.area = TOWN_AREA.to_owned();
        game.saving = false;
        game.online = false;
        game.write_blocker = None;
        game.next_lock_fault = None;
        game.next_observe_error = None;
    }
}
