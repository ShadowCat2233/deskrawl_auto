//! 模拟后端（`docs/managed-spike.md` 第 5.4、5.6 节）：虚构的背包、规则与游戏状态。
//!
//! 写入按 M7 的前置检查建模（在线角色、正在保存、写入不可用、目标身份），批量操作跳过锁定物品。
//! 故障由测试经 [`Fault`] 注入。全部为虚构数据。

use std::collections::BTreeMap;

use deskrawl_core::{
    Affix, Container, ContainerKind, EnumCatalog, EnumKind, Instance, InstanceState, ItemDef,
    RuleSet, Slot, Snapshot,
};
use deskrawl_game::{GameStatus, SaveState, uid_digest};

use crate::backend::{
    LockOutcome, LockRequest, LockResult, ManagedBackend, ManagedError, Now, Observation,
};
use crate::plan::{PLAYING_STATE, TOWN_AREA};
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
        }
    }

    /// 一组可堆叠物品。
    pub fn stack(count: i32) -> Self {
        Self {
            uid: None,
            asset: "sim_pebble".to_owned(),
            rarity: PLAIN,
            might: None,
            locked: false,
            count,
        }
    }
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

    /// 模拟用户按下批量按钮：跳过锁定物品；分解只作用于所选品质的装备。返回处理件数。
    pub fn bulk(&mut self, action: BulkAction, rarity: Option<i32>) -> usize {
        let before = self.inventory.len();
        self.inventory.retain(|_, slot| {
            if slot.locked {
                return true;
            }
            match action {
                BulkAction::Salvage => !(slot.uid.is_some() && Some(slot.rarity) == rarity),
                BulkAction::Sell | BulkAction::Deposit => false,
            }
        });
        before - self.inventory.len()
    }

    fn snapshot(&self) -> Snapshot {
        let slots = self
            .inventory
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
            .collect();
        Snapshot {
            captured_at: format!("sim+{}", self.clock_ms),
            complete: true,
            issues: Vec::new(),
            containers: vec![
                Container {
                    kind: ContainerKind::Inventory,
                    available: true,
                    slot_count: self.inventory_size,
                    slots,
                },
                Container {
                    kind: ContainerKind::Storage,
                    available: true,
                    slot_count: 40,
                    slots: Vec::new(),
                },
            ],
        }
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
            Fault::UserProcessesLocked => {
                let managed = game.managed_locked();
                let target = game
                    .inventory
                    .iter()
                    .find(|(_, s)| s.uid.as_ref().is_some_and(|u| managed.contains(u)))
                    .map(|(i, _)| *i);
                if let Some(index) = target {
                    game.inventory.remove(&index);
                }
            }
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
