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
use crate::deep::types::{
    EquippedSummary, MapCandidateLite, NativeAction, NativeRequest, NativeResult,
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
    /// 物品装备部位（`EquipSlotType` 数值；默认 1，原生换装模拟可调整）。
    pub equip_slot: i32,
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
            equip_slot: 1,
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
            equip_slot: 0,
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

    /// 设置装备部位类型值（原生模拟测试用）。
    #[must_use]
    pub fn with_equip_slot(mut self, slot_type_value: i32) -> Self {
        self.equip_slot = slot_type_value;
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
    /// M13 原生模拟模式开关（默认 false：旧测试的 `GameStatus` 形状完全不变）。
    pub native_mode: bool,
    /// 模拟游戏原生 `AutoRunMode`（默认 0=Off，可设 1/2 验证深度托管自动压为 Off）。
    pub native_auto_run_mode: i32,
    /// 地图候选列表（供 `Observation.maps`）。
    pub maps: Vec<MapCandidateLite>,
    /// `WorldDifficulty` 常量表。
    pub world_difficulties: Vec<(String, i64)>,
    /// `EquipSlotId` 常量表。
    pub equip_slot_ids: Vec<(String, i64)>,
    /// `HeroClass` 常量表。
    pub hero_classes: Vec<(String, i64)>,
    /// `CharacterMode` 常量表。
    pub character_modes: Vec<(String, i64)>,
    /// 当前地图资产键。
    pub sim_active_map_key: Option<String>,
    /// 剩余传送读条毫秒数（>0 时 `portal_casting` 为 true）。
    pub portal_casting_ms_remaining: u64,
    /// `ReturnTown` 正常回城是否产生一段读条（毫秒，默认 0 立即到城镇）。
    pub return_town_casting_ms: u64,
    /// 切图忙标志。
    pub scene_switch_busy: bool,
    /// 云请求未决标志。
    pub cloud_pending: bool,
    /// 当前选中难度常量名。
    pub selected_difficulty: String,
    /// 难度上限常量名。
    pub max_difficulty: String,
    /// 神话目标层数。
    pub mythic_target_tier: i32,
    /// 在线会话就绪标志。
    pub cloud_session_ready: bool,
    /// 普通图完成标志 backing 字段（区别于 `completion_shown`）。
    pub map_completion_shown: bool,
    /// 结算完成面板显示（映射到 `GameStatus.completion_shown`）。
    pub completion_shown_sim: bool,
    /// 地面掉落数。
    pub ground_drops_sim: i64,
    /// 马车真实载货数。
    pub carriage_items_sim: i64,
    /// 玩家是否死亡。
    pub player_dead: bool,
    /// 战斗已停但仍留在战斗场景，没有结算面板。
    pub stopped_in_combat: bool,
    /// 模拟可开宝箱数。
    pub chests_available: i32,
    /// 可选物品目录（用于托管按品类统计背包物品，如宝箱阈值；默认 `None`）。
    pub item_catalog: Option<deskrawl_core::ItemCatalog>,
    /// 当前已穿戴装备摘要。
    pub equipped: EquippedSummary,
    /// 原生动作投递记录（按时间顺序）。
    pub native_calls: Vec<NativeAction>,
    /// 原生动作结果记录。
    pub native_results: Vec<NativeResult>,
    /// 下一次原生投递覆盖结果（一次性故障注入）。
    pub next_native_result: Option<NativeResult>,
    /// 按动作 `kind_tag` 排队的连续结果覆盖队列。
    pub native_faults: BTreeMap<String, std::collections::VecDeque<NativeResult>>,
    /// 指定地图 `EnterMap` 总是返回特定拒绝标签（直到测试移除该条目）。
    pub refuse_enter_map_ids: BTreeMap<String, String>,
    /// 背包满时地面拾取无进展开关。
    pub ground_pickup_blocked: bool,
    /// 重连后停留在主菜单不进入游戏（模拟加载未完成超时）。
    pub reconnect_never_playing: bool,
    /// 有效角色槽位下标范围（默认 0..4）。
    pub valid_slot_count: u32,
}

fn default_equip_slot_ids() -> Vec<(String, i64)> {
    [
        "Weapon", "Helm", "Chest", "Pants", "Boots", "Belt", "Ring1", "Ring2", "Necklace",
        "Shoulder", "Gloves", "Back", "Minion",
    ]
    .into_iter()
    .enumerate()
    .map(|(i, n)| (n.to_owned(), i as i64))
    .collect()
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

/// M13 原生模拟专用枚举目录（采用游戏真实风格的未混淆常量名，且 `ModifierKind` 为 `Flat` 以支持参考分计算）。
pub fn sim_native_catalog() -> EnumCatalog {
    let mut catalog = EnumCatalog::new();
    let list = |items: &[(&str, i64)]| -> Vec<(String, i64)> {
        items.iter().map(|(n, v)| ((*n).to_owned(), *v)).collect()
    };
    catalog.insert(
        EnumKind::ItemType,
        list(&[("Equipment", 1), ("Consumable", 2), ("RandomEquipment", 4)]),
    );
    catalog.insert(
        EnumKind::EquipSlot,
        list(&[
            ("None", 0),
            ("Weapon", 1),
            ("Helm", 2),
            ("Chest", 3),
            ("Pants", 4),
            ("Boots", 5),
            ("Belt", 6),
            ("Ring", 7),
            ("Necklace", 8),
            ("Gloves", 9),
            ("Shoulder", 10),
            ("Back", 11),
            ("Minion", 12),
        ]),
    );
    catalog.insert(
        EnumKind::Rarity,
        list(&[
            ("Common", 0),
            ("Uncommon", 1),
            ("Rare", 2),
            ("Legendary", 3),
            ("Divine", 4),
        ]),
    );
    catalog.insert(
        EnumKind::HeroClass,
        list(&[
            ("None", 0),
            ("Barbarian", 1),
            ("Mage", 2),
            ("Hunter", 4),
            ("Monk", 8),
            ("All", 15),
        ]),
    );
    catalog.insert(EnumKind::Stat, list(&[("WeaponDamage", 1)]));
    catalog.insert(EnumKind::ModifierKind, list(&[("Flat", 0)]));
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
            native_mode: false,
            native_auto_run_mode: 0,
            maps: Vec::new(),
            world_difficulties: vec![
                ("Normal".to_owned(), 0),
                ("Nightmare".to_owned(), 1),
                ("Inferno1".to_owned(), 2),
            ],
            equip_slot_ids: default_equip_slot_ids(),
            hero_classes: vec![
                ("None".to_owned(), 0),
                ("Barbarian".to_owned(), 1),
                ("Mage".to_owned(), 2),
                ("Hunter".to_owned(), 4),
                ("Monk".to_owned(), 8),
                ("All".to_owned(), 15),
            ],
            character_modes: vec![("Local".to_owned(), 0), ("Online".to_owned(), 1)],
            sim_active_map_key: None,
            portal_casting_ms_remaining: 0,
            return_town_casting_ms: 0,
            scene_switch_busy: false,
            cloud_pending: false,
            selected_difficulty: "Normal".to_owned(),
            max_difficulty: "Inferno1".to_owned(),
            mythic_target_tier: 0,
            cloud_session_ready: true,
            map_completion_shown: false,
            completion_shown_sim: false,
            ground_drops_sim: 0,
            carriage_items_sim: 0,
            player_dead: false,
            stopped_in_combat: false,
            chests_available: 0,
            item_catalog: None,
            equipped: EquippedSummary {
                slots: Vec::new(),
                hero_class: Some(1),
            },
            native_calls: Vec::new(),
            native_results: Vec::new(),
            next_native_result: None,
            native_faults: BTreeMap::new(),
            refuse_enter_map_ids: BTreeMap::new(),
            ground_pickup_blocked: false,
            reconnect_never_playing: false,
            valid_slot_count: 4,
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
                    equip_slot: s.equip_slot,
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
        if self.portal_casting_ms_remaining > 0 {
            self.portal_casting_ms_remaining = self
                .portal_casting_ms_remaining
                .saturating_sub(self.step_ms);
        }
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
            status: {
                let mut gs = GameStatus {
                    game_state: Some(self.game_state.clone()),
                    area: Some(self.area.clone()),
                    ..GameStatus::default()
                };
                if self.native_mode {
                    gs.active_map_key = self.sim_active_map_key.clone();
                    gs.portal_casting = Some(self.portal_casting_ms_remaining > 0);
                    gs.scene_switch_busy = Some(self.scene_switch_busy);
                    gs.cloud_pending = Some(self.cloud_pending);
                    gs.selected_difficulty = Some(self.selected_difficulty.clone());
                    gs.max_difficulty = Some(self.max_difficulty.clone());
                    gs.mythic_target_tier = Some(self.mythic_target_tier);
                    gs.cloud_session_ready = Some(self.cloud_session_ready);
                    gs.map_completion_shown = Some(self.map_completion_shown);
                    gs.completion_shown = Some(self.completion_shown_sim);
                    gs.ground_drops = Some(self.ground_drops_sim);
                    gs.carriage_items = Some(self.carriage_items_sim);
                    gs.player = Some(if self.player_dead { "Dead" } else { "Running" }.to_owned());
                    gs.run_active = Some(self.area != TOWN_AREA);
                    if self.stopped_in_combat && self.area == "Combat" && !self.player_dead {
                        gs.player = Some("Stopped".to_owned());
                        gs.run_active = Some(false);
                    }
                }
                gs
            },
            snapshot: match &self.snapshot_error {
                Some(reason) => Err(reason.clone()),
                None => Ok(self.snapshot()),
            },
            rules: self.rules.clone(),
            catalog: if self.native_mode {
                sim_native_catalog()
            } else {
                sim_catalog()
            },
            item_catalog: self.item_catalog.clone(),
            write_refusal: self.write_refusal(),
            applied_before: self.applied_before,
            equipment: if self.native_mode {
                Some(self.equipped.clone())
            } else {
                None
            },
            maps: self.maps.clone(),
            world_difficulties: self.world_difficulties.clone(),
            equip_slot_ids: self.equip_slot_ids.clone(),
            hero_classes: self.hero_classes.clone(),
            character_modes: self.character_modes.clone(),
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

    fn perform_native(&mut self, request: &NativeRequest) -> Result<NativeResult, ManagedError> {
        self.native_calls.push(request.action.clone());
        if let Some(r) = self.next_native_result.take() {
            self.native_results.push(r.clone());
            return Ok(r);
        }
        if let Some(q) = self.native_faults.get_mut(request.action.kind_tag())
            && let Some(r) = q.pop_front()
        {
            self.native_results.push(r.clone());
            return Ok(r);
        }
        let r = self.simulate_native(&request.action);
        self.native_results.push(r.clone());
        Ok(r)
    }

    fn equipment_summary(&mut self) -> Result<Option<EquippedSummary>, ManagedError> {
        Ok(Some(self.equipped.clone()))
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

impl SimGame {
    fn sim_r(&self, outcome: crate::BulkOutcome, returned: Option<(i32, i32)>) -> NativeResult {
        let _ = self;
        NativeResult {
            outcome,
            returned,
            receipt: format!("sim-native-{}", self.native_results.len() + 1),
            ..NativeResult::default()
        }
    }

    fn simulate_native(&mut self, action: &NativeAction) -> NativeResult {
        use crate::deep::types::EquippedSummarySlot;
        let clock = self.clock_ms;
        let mut r = match action {
            NativeAction::ReturnTown { cancel } => {
                if *cancel {
                    self.portal_casting_ms_remaining = 0;
                    let mut rr = self.sim_r(crate::BulkOutcome::Ok, Some((1, 0)));
                    rr.receipt = format!("sim-native-{clock}");
                    rr
                } else if self.area == TOWN_AREA && self.portal_casting_ms_remaining == 0 {
                    self.sim_r(crate::BulkOutcome::NoOp, Some((0, 0)))
                } else {
                    self.area = TOWN_AREA.to_owned();
                    self.portal_casting_ms_remaining = self.return_town_casting_ms;
                    self.sim_r(crate::BulkOutcome::Ok, Some((0, 1)))
                }
            }
            NativeAction::EnterMap {
                map_id,
                mythic_tier,
                require_town,
            } => {
                if *require_town && self.area != TOWN_AREA {
                    NativeResult::refused("not_in_town", "当前不在城镇")
                } else if let Some(kind) = self.refuse_enter_map_ids.get(map_id) {
                    NativeResult::refused(kind, "目标关卡入场条件不满足或模拟拒绝")
                } else {
                    self.game_state = PLAYING_STATE.to_owned();
                    self.area = "Combat".to_owned();
                    self.sim_active_map_key = Some(map_id.clone());
                    self.map_completion_shown = false;
                    self.completion_shown_sim = false;
                    self.mythic_target_tier = *mythic_tier as i32;
                    self.player_dead = false;
                    self.sim_r(crate::BulkOutcome::Ok, Some((*mythic_tier as i32, 1)))
                }
            }
            NativeAction::SetDifficulty { difficulty } => {
                let name = self
                    .world_difficulties
                    .iter()
                    .find(|(_, v)| *v == i64::from(*difficulty))
                    .map(|(n, _)| n.clone());
                let cur_v = self
                    .world_difficulties
                    .iter()
                    .find(|(n, _)| *n == self.selected_difficulty)
                    .map(|(_, v)| *v)
                    .unwrap_or(0);
                let max_v = self
                    .world_difficulties
                    .iter()
                    .find(|(n, _)| *n == self.max_difficulty)
                    .map(|(_, v)| *v)
                    .unwrap_or(i64::MAX);
                match name {
                    None => NativeResult::refused("difficulty_locked", "目标难度常量不存在"),
                    Some(_n) if i64::from(*difficulty) > max_v => {
                        NativeResult::refused("difficulty_locked", "目标难度超出当前可用上限")
                    }
                    Some(_n) if i64::from(*difficulty) == cur_v => {
                        self.sim_r(crate::BulkOutcome::NoOp, Some((*difficulty as i32, 0)))
                    }
                    Some(n) => {
                        self.selected_difficulty = n;
                        self.sim_r(crate::BulkOutcome::Ok, Some((*difficulty as i32, 1)))
                    }
                }
            }
            NativeAction::PickupGround { max_pickups } => {
                if self.ground_drops_sim <= 0 {
                    self.sim_r(crate::BulkOutcome::NoOp, Some((0, 0)))
                } else {
                    let n = self.ground_drops_sim.min(i64::from(*max_pickups));
                    if !self.ground_pickup_blocked {
                        self.ground_drops_sim -= n;
                    }
                    self.sim_r(crate::BulkOutcome::Ok, Some((n as i32, 0)))
                }
            }
            NativeAction::CarriageCollect { max_collect } => {
                if self.carriage_items_sim <= 0 {
                    self.sim_r(crate::BulkOutcome::NoOp, Some((0, 0)))
                } else {
                    let n = self.carriage_items_sim.min(i64::from(*max_collect));
                    if !self.ground_pickup_blocked {
                        self.carriage_items_sim -= n;
                    }
                    self.sim_r(crate::BulkOutcome::Ok, Some((n as i32, 0)))
                }
            }
            NativeAction::OpenNextChest { .. } => {
                if self.chests_available <= 0 {
                    self.sim_r(crate::BulkOutcome::NoOp, Some((0, 0)))
                } else {
                    self.chests_available -= 1;
                    let idx = (0..self.inventory_size).find(|i| !self.inventory.contains_key(i));
                    if let Some(idx) = idx {
                        let mut s =
                            SimSlot::gear(&format!("sim-loot-{clock}"), PLAIN, Some(3.0), false);
                        s.asset = "sim_chest_gear".to_owned();
                        self.inventory.insert(idx, s);
                        self.sim_r(crate::BulkOutcome::Ok, Some((idx as i32, 1)))
                    } else {
                        self.chests_available += 1;
                        self.sim_r(crate::BulkOutcome::NoOp, Some((0, 0)))
                    }
                }
            }
            NativeAction::MythicAdvance { next_tier } => {
                self.map_completion_shown = false;
                self.completion_shown_sim = false;
                if *next_tier {
                    self.mythic_target_tier += 1;
                }
                self.sim_r(crate::BulkOutcome::Ok, Some((self.mythic_target_tier, 1)))
            }
            NativeAction::RecoverDeath { retreat } => {
                if !self.player_dead {
                    NativeResult::refused("not_dead", "玩家当前未死亡")
                } else {
                    self.player_dead = false;
                    if *retreat {
                        self.area = TOWN_AREA.to_owned();
                    } else {
                        self.area = "Combat".to_owned();
                        self.map_completion_shown = false;
                        self.completion_shown_sim = false;
                    }
                    self.sim_r(crate::BulkOutcome::Ok, Some((i32::from(*retreat), 1)))
                }
            }
            NativeAction::EquipItem {
                equip_slot_id,
                src_index,
            } => {
                let div = 4i32;
                match self.inventory.get(src_index).cloned() {
                    None => NativeResult::refused("item_not_found", "源背包格为空"),
                    Some(s) if s.locked || s.count != 1 => {
                        NativeResult::refused("locked_or_protected", "源格锁定或数量不为 1")
                    }
                    Some(s) if s.rarity == div && self.sell_rarities.len() > 2 => {
                        NativeResult::refused("locked_or_protected", "神圣品质硬排除")
                    }
                    Some(s) => {
                        let old = self
                            .equipped
                            .slots
                            .iter()
                            .find(|es| es.slot_value == *equip_slot_id as i32)
                            .cloned();
                        self.inventory.remove(src_index);
                        // 构造新穿戴摘要。
                        let new_es = EquippedSummarySlot {
                            slot_value: *equip_slot_id as i32,
                            slot_name: format!("slot-{equip_slot_id}"),
                            uid: s.uid.clone(),
                            affixes: vec![deskrawl_core::Affix {
                                stat: 1,
                                kind: 0,
                                value: s.might,
                            }],
                        };
                        if let Some(existing) = self
                            .equipped
                            .slots
                            .iter_mut()
                            .find(|es| es.slot_value == *equip_slot_id as i32)
                        {
                            *existing = new_es;
                        } else {
                            self.equipped.slots.push(new_es);
                        }
                        if let Some(old_item) = old {
                            // 旧装放回背包刚清出的源格位置。
                            let mut old_sim = SimSlot::gear(
                                old_item.uid.as_deref().unwrap_or("old-item"),
                                GRAND,
                                Some(1.0),
                                false,
                            );
                            old_sim.might = old_item.affixes.first().and_then(|a| a.value);
                            self.inventory.insert(*src_index, old_sim);
                        }
                        self.sim_r(crate::BulkOutcome::Ok, Some((*equip_slot_id as i32, 1)))
                    }
                }
            }
            NativeAction::ReconnectSlot { mode, slot_index } => {
                if self.game_state != "MainMenu" {
                    NativeResult::refused("not_main_menu", "当前不在主菜单")
                } else if *slot_index >= self.valid_slot_count {
                    NativeResult::refused("item_not_found", "目标角色槽位不存在")
                } else {
                    if !self.reconnect_never_playing {
                        self.game_state = PLAYING_STATE.to_owned();
                        self.area = TOWN_AREA.to_owned();
                        let online_val = self
                            .character_modes
                            .iter()
                            .find(|(n, _)| n == "Online")
                            .map(|(_, v)| *v as i32)
                            .unwrap_or(1);
                        self.online = *mode == online_val;
                        self.player_dead = false;
                    }
                    self.sim_r(crate::BulkOutcome::Ok, Some((1, 1)))
                }
            }
            NativeAction::SetAutoRunMode { mode } => {
                let prev = self.native_auto_run_mode;
                if prev == i32::try_from(*mode).unwrap_or(-1) {
                    self.sim_r(crate::BulkOutcome::NoOp, Some((prev, 0)))
                } else {
                    self.native_auto_run_mode = i32::try_from(*mode).unwrap_or(0);
                    self.sim_r(crate::BulkOutcome::Ok, Some((self.native_auto_run_mode, 1)))
                }
            }
        };
        r.receipt = format!("sim-native-{clock}-{}", self.native_results.len());
        r
    }
}
