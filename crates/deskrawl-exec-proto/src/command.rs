use crate::actions::ArmPayload;
use crate::layout::MAP_ID_CAPACITY;
use crate::{ManagedArmPayload, ProtoError};

/// 分解的品质参数。
///
/// 数值与分解面板四个按钮传入的 0–3 一致；名称只用于内部显示，
/// 某个值能否真正使用由 `actions.json` 分解条目的 `args` 决定。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Rarity {
    /// 0。
    Common = 0,
    /// 1。
    Uncommon = 1,
    /// 2。
    Rare = 2,
    /// 3。
    Epic = 3,
}

impl Rarity {
    /// 全部取值，按数值升序。
    pub const ALL: [Rarity; 4] = [Self::Common, Self::Uncommon, Self::Rare, Self::Epic];

    /// 数值。
    pub fn value(self) -> u32 {
        self as u32
    }

    /// 从数值解析；超出 0–3 返回 `None`。
    pub fn from_value(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Common),
            1 => Some(Self::Uncommon),
            2 => Some(Self::Rare),
            3 => Some(Self::Epic),
            _ => None,
        }
    }
}

/// 搬运方向（`MoveSlot` 命令的 `arg` 编码，`docs/m11b-spec.md` 第 4.3 节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MoveDirection {
    /// 1：背包格 → 仓库格。
    InventoryToStorage = 1,
    /// 2：仓库格 → 背包格。
    StorageToInventory = 2,
    /// 3：仓库格 → 仓库格。
    StorageToStorage = 3,
}

impl MoveDirection {
    /// 全部方向，按编码升序。
    pub const ALL: [MoveDirection; 3] = [
        Self::InventoryToStorage,
        Self::StorageToInventory,
        Self::StorageToStorage,
    ];

    /// 编码值。
    pub fn code(self) -> u32 {
        self as u32
    }

    /// 从编码值解析；0 与未知值返回 `None`。
    pub fn from_code(v: u32) -> Option<Self> {
        match v {
            1 => Some(Self::InventoryToStorage),
            2 => Some(Self::StorageToInventory),
            3 => Some(Self::StorageToStorage),
            _ => None,
        }
    }
}

/// 命令种类在共享内存中的编码。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandKind {
    /// 1：启用（批量槽），载荷为 [`ArmPayload`]。
    Arm = 1,
    /// 2：探测，不调用游戏方法。
    Probe = 2,
    /// 3：按品质全部分解。
    SalvageAll = 3,
    /// 4：全部出售。
    SellAll = 4,
    /// 5：全部存入。
    DepositAll = 5,
    /// 6：卸载，不调用游戏方法。
    Unload = 6,
    /// 7：单件搬运（按数量，源格与目标格由参数区给出）。
    MoveSlot = 7,
    /// 8：启用托管原生动作槽，载荷为 [`ManagedArmPayload`]。
    ArmManaged = 8,
    /// 9：地面分批拾取。
    PickupGround = 9,
    /// 10：马车分批收取。
    CarriageCollect = 10,
    /// 11：单步开下一个未锁定宝箱。
    OpenNextChest = 11,
    /// 12：主动回城或取消残留读条。
    ReturnTown = 12,
    /// 13：进入指定普通/神话关卡。
    EnterMap = 13,
    /// 14：切换难度。
    SetDifficulty = 14,
    /// 15：自动换装单件执行。
    EquipItem = 15,
    /// 16：神话结算重刷/下一层推进。
    MythicAdvance = 16,
    /// 17：死亡原地复活或回城恢复。
    RecoverDeath = 17,
    /// 18：显式槽位断线重连进游戏。
    ReconnectSlot = 18,
    /// 19：设置游戏原生自动推进模式（0=Off、1=Rerun、2=NextStage）。
    SetAutoRun = 19,
}

impl CommandKind {
    /// 编码值。
    pub fn code(self) -> u32 {
        self as u32
    }

    /// 从编码值解析；0 与未知值返回 `None`。
    pub fn from_code(v: u32) -> Option<Self> {
        match v {
            1 => Some(Self::Arm),
            2 => Some(Self::Probe),
            3 => Some(Self::SalvageAll),
            4 => Some(Self::SellAll),
            5 => Some(Self::DepositAll),
            6 => Some(Self::Unload),
            7 => Some(Self::MoveSlot),
            8 => Some(Self::ArmManaged),
            9 => Some(Self::PickupGround),
            10 => Some(Self::CarriageCollect),
            11 => Some(Self::OpenNextChest),
            12 => Some(Self::ReturnTown),
            13 => Some(Self::EnterMap),
            14 => Some(Self::SetDifficulty),
            15 => Some(Self::EquipItem),
            16 => Some(Self::MythicAdvance),
            17 => Some(Self::RecoverDeath),
            18 => Some(Self::ReconnectSlot),
            19 => Some(Self::SetAutoRun),
            _ => None,
        }
    }
}

/// 校验 `map_id`：长度 `1..=64` 字节且每个字节属于 ASCII 字母数字、下划线、连字符。
pub fn validate_map_id(map_id: &str) -> Result<(), ProtoError> {
    let bytes = map_id.as_bytes();
    if !(1..=MAP_ID_CAPACITY).contains(&bytes.len()) {
        return Err(ProtoError::InvalidMapId(format!(
            "长度须为 1..={MAP_ID_CAPACITY} 字节，实际 {}",
            bytes.len()
        )));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
    {
        return Err(ProtoError::InvalidMapId(
            "只能包含 ASCII 字母、数字、下划线或连字符".to_owned(),
        ));
    }
    Ok(())
}

/// 宿主发给组件的命令。
///
/// 协议中没有方法名、token、地址或任意参数：方法身份只来自 `Arm` / `ArmManaged` 时交给组件、
/// 并由组件在进程内核对过的白名单条目，之后的命令只能按种类引用它们。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// 启用批量执行器。
    Arm(ArmPayload),
    /// 探测线程与解析结果。
    Probe,
    /// 按品质全部分解。
    SalvageAll {
        /// 品质参数。
        rarity: Rarity,
    },
    /// 全部出售。
    SellAll,
    /// 全部存入。
    DepositAll,
    /// 释放映射、清空缓存。
    Unload,
    /// 从源格搬运 `count` 件到目标格（不重试；方向决定调用的搬运方法）。
    MoveSlot {
        /// 搬运方向。
        direction: MoveDirection,
        /// 源格子下标。
        from: u32,
        /// 目标格子下标。
        to: u32,
        /// 搬运数量（必须大于 0）。
        count: u32,
    },
    /// 启用 M13 托管原生动作槽。
    ArmManaged(ManagedArmPayload),
    /// 地面拾取，单次最多处理 `max_pickups`（1..=64）件。
    PickupGround {
        /// 最大拾取件数。
        max_pickups: u32,
    },
    /// 马车收取，单次最多收取 `max_collect`（1..=64）件。
    CarriageCollect {
        /// 最大收取件数。
        max_collect: u32,
    },
    /// 开下一个未锁定宝箱；`min_slot_plus_one` 为起始格下标加 1（0 表示从头扫，≤ 4096）。
    OpenNextChest {
        /// 起始格下标加 1。
        min_slot_plus_one: u32,
    },
    /// 回城模式：`0` 正常回城，`1` 取消残留读条。
    ReturnTown {
        /// 模式（0 或 1）。
        mode: u32,
    },
    /// 进入指定关卡；`mythic_tier` 为 0（普通图）或 1..=100（神话图，组件复核地图类型）。
    EnterMap {
        /// 地图资产键（`^[A-Za-z0-9_-]{1,64}$`）。
        map_id: String,
        /// 神话层数（普通图为 0）。
        mythic_tier: u32,
        /// 是否要求在城镇发起。
        require_town: bool,
    },
    /// 切换难度（协议粗筛 `<= 1024`，组件再按难度上限核）。
    SetDifficulty {
        /// 目标难度值。
        difficulty: u32,
    },
    /// 自动换装单件：目标装备槽 ID 与背包源格下标。
    EquipItem {
        /// 装备槽 ID（粗筛 `<= 64`）。
        equip_slot_id: u32,
        /// 背包源格下标（粗筛 `<= 65535`）。
        src_index: u32,
    },
    /// 神话结算推进：`true` 下一层，`false` 重刷当前层。
    MythicAdvance {
        /// 是否进入下一层。
        next_tier: bool,
    },
    /// 死亡恢复：`false` 原地复活，`true` 回城恢复。
    RecoverDeath {
        /// 是否回城恢复。
        retreat: bool,
    },
    /// 断线重连：`mode` 为 `CharacterMode` 整数值，`slot_index < 16`。
    ReconnectSlot {
        /// 角色模式枚举整数。
        mode: u32,
        /// 角色槽位序号（0..16）。
        slot_index: u32,
    },
    /// 设置游戏原生自动推进模式：`0`=Off，`1`=Rerun，`2`=NextStage。
    SetAutoRun {
        /// 目标 `AutoRunMode` 枚举值（0..=2）。
        mode: u32,
    },
}

impl Command {
    /// 命令种类。
    pub fn kind(&self) -> CommandKind {
        match self {
            Self::Arm(_) => CommandKind::Arm,
            Self::Probe => CommandKind::Probe,
            Self::SalvageAll { .. } => CommandKind::SalvageAll,
            Self::SellAll => CommandKind::SellAll,
            Self::DepositAll => CommandKind::DepositAll,
            Self::Unload => CommandKind::Unload,
            Self::MoveSlot { .. } => CommandKind::MoveSlot,
            Self::ArmManaged(_) => CommandKind::ArmManaged,
            Self::PickupGround { .. } => CommandKind::PickupGround,
            Self::CarriageCollect { .. } => CommandKind::CarriageCollect,
            Self::OpenNextChest { .. } => CommandKind::OpenNextChest,
            Self::ReturnTown { .. } => CommandKind::ReturnTown,
            Self::EnterMap { .. } => CommandKind::EnterMap,
            Self::SetDifficulty { .. } => CommandKind::SetDifficulty,
            Self::EquipItem { .. } => CommandKind::EquipItem,
            Self::MythicAdvance { .. } => CommandKind::MythicAdvance,
            Self::RecoverDeath { .. } => CommandKind::RecoverDeath,
            Self::ReconnectSlot { .. } => CommandKind::ReconnectSlot,
            Self::SetAutoRun { .. } => CommandKind::SetAutoRun,
        }
    }

    /// 写入 `arg`（偏移 40）的值。
    pub fn arg(&self) -> u32 {
        match self {
            Self::SalvageAll { rarity } => rarity.value(),
            Self::MoveSlot { direction, .. } => direction.code(),
            Self::EnterMap { mythic_tier, .. } => *mythic_tier,
            Self::SetDifficulty { difficulty } => *difficulty,
            Self::EquipItem { equip_slot_id, .. } => *equip_slot_id,
            Self::RecoverDeath { retreat } => u32::from(*retreat),
            Self::ReconnectSlot { mode, .. } => *mode,
            _ => 0,
        }
    }

    /// 写入 `p0..p3`（偏移 96/100/104/108）的四个通用参数。
    pub fn param_words(&self) -> [u32; 4] {
        match self {
            Self::MoveSlot {
                direction,
                from,
                to,
                count,
            } => [direction.code(), *from, *to, *count],
            Self::PickupGround { max_pickups } => [*max_pickups, 0, 0, 0],
            Self::CarriageCollect { max_collect } => [*max_collect, 0, 0, 0],
            Self::OpenNextChest { min_slot_plus_one } => [*min_slot_plus_one, 0, 0, 0],
            Self::ReturnTown { mode } => [*mode, 0, 0, 0],
            Self::SetAutoRun { mode } => [*mode, 0, 0, 0],
            Self::EnterMap { require_town, .. } => [u32::from(*require_town), 0, 0, 0],
            Self::EquipItem { src_index, .. } => [*src_index, 0, 0, 0],
            Self::MythicAdvance { next_tier } => [u32::from(*next_tier), 0, 0, 0],
            Self::ReconnectSlot { slot_index, .. } => [*slot_index, 0, 0, 0],
            _ => [0; 4],
        }
    }

    /// 地图参数（仅 `EnterMap` 有值）。
    pub fn map_id(&self) -> Option<&str> {
        match self {
            Self::EnterMap { map_id, .. } => Some(map_id.as_str()),
            _ => None,
        }
    }

    /// 校验参数取值范围与 `map_id` 字符集（`Request::encode` 写入前必调）。
    pub fn validate_params(&self) -> Result<(), ProtoError> {
        let kind = self.kind().code();
        let bad_p0 =
            |field: &'static str, value: u32| ProtoError::InvalidParam { kind, field, value };
        match self {
            Self::MoveSlot { count, .. } => {
                if *count == 0 {
                    return Err(ProtoError::InvalidMoveValue {
                        field: "count",
                        value: 0,
                    });
                }
            }
            Self::PickupGround { max_pickups } => {
                if !(1..=64).contains(max_pickups) {
                    return Err(bad_p0("max_pickups", *max_pickups));
                }
            }
            Self::CarriageCollect { max_collect } => {
                if !(1..=64).contains(max_collect) {
                    return Err(bad_p0("max_collect", *max_collect));
                }
            }
            Self::OpenNextChest { min_slot_plus_one } => {
                if *min_slot_plus_one > 4096 {
                    return Err(bad_p0("min_slot_plus_one", *min_slot_plus_one));
                }
            }
            Self::ReturnTown { mode } => {
                if *mode > 1 {
                    return Err(bad_p0("mode", *mode));
                }
            }
            Self::SetAutoRun { mode } => {
                if *mode > 2 {
                    return Err(bad_p0("mode", *mode));
                }
            }
            Self::EnterMap {
                map_id,
                mythic_tier,
                ..
            } => {
                validate_map_id(map_id)?;
                if *mythic_tier > 100 {
                    return Err(ProtoError::InvalidParam {
                        kind,
                        field: "mythic_tier",
                        value: *mythic_tier,
                    });
                }
            }
            Self::SetDifficulty { difficulty } => {
                if *difficulty > 1024 {
                    return Err(ProtoError::InvalidParam {
                        kind,
                        field: "difficulty",
                        value: *difficulty,
                    });
                }
            }
            Self::EquipItem {
                equip_slot_id,
                src_index,
            } => {
                if *equip_slot_id > 64 {
                    return Err(bad_p0("equip_slot_id", *equip_slot_id));
                }
                if *src_index > 65_535 {
                    return Err(ProtoError::InvalidParam {
                        kind,
                        field: "src_index",
                        value: *src_index,
                    });
                }
            }
            Self::ReconnectSlot { slot_index, .. } if *slot_index >= 16 => {
                return Err(ProtoError::InvalidParam {
                    kind,
                    field: "slot_index",
                    value: *slot_index,
                });
            }
            _ => {}
        }
        Ok(())
    }
}
