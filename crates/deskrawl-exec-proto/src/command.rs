use serde::{Deserialize, Serialize};

use crate::actions::ArmPayload;
use crate::layout::MAP_ID_CAPACITY;
use crate::{M14ArmPayload, M16ArmPayload, ManagedArmPayload, ProtoError};

/// M14 只读查询 / 异步通道操作种类（`Command::M14Query` 的 `arg`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum M14QueryKind {
    /// 1：读取 `ewf` 合成配方列表。
    CubeRecipes = 1,
    /// 2：读取天赋节点与剩余点数状态。
    TalentState = 2,
    /// 3：读取生活技能节点状态。
    LifeSkillState = 3,
    /// 4：读取神秘商人只读库存状态。
    MerchantState = 4,
    /// 5：发起拍卖行服务器列表拉取（通道 2）。
    AuctionListStart = 5,
    /// 6：轮询异步通道（`returned_a` 0 在途 / 1 成功 / 2 失败 / 3 空闲 / 4 超时）。
    AsyncPoll = 6,
    /// 7：释放并复位异步通道 GC 句柄与静态槽。
    AsyncClear = 7,
    /// 8：读取背包各格的 uid、服务器实例编号与 `gpc` 可交易预检结果（只读，不调用网络上传）。
    InventoryInstances = 8,
}

impl M14QueryKind {
    /// 编码值。
    pub fn code(self) -> u32 {
        self as u32
    }

    /// 从编码值解析。
    pub fn from_code(v: u32) -> Option<Self> {
        Some(match v {
            1 => Self::CubeRecipes,
            2 => Self::TalentState,
            3 => Self::LifeSkillState,
            4 => Self::MerchantState,
            5 => Self::AuctionListStart,
            6 => Self::AsyncPoll,
            7 => Self::AsyncClear,
            8 => Self::InventoryInstances,
            _ => return None,
        })
    }
}

/// M16 只读查询种类（`Command::M16Query` 的 `arg`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum M16QueryKind {
    /// 1：分页读取全部有效 `RecipeData` 配方摘要。
    CraftRecipes = 1,
    /// 2：读取 `PlayerAbilityBook` 技能目录、已学状态与当前槽位。
    AbilityBook = 2,
    /// 3：分页读取场景内 NPC 商店商品（`MerchantStock`）与货币上下文报价。
    MerchantShops = 3,
}

impl M16QueryKind {
    /// 编码值。
    pub fn code(self) -> u32 {
        self as u32
    }

    /// 从编码值解析。
    pub fn from_code(v: u32) -> Option<Self> {
        Some(match v {
            1 => Self::CraftRecipes,
            2 => Self::AbilityBook,
            3 => Self::MerchantShops,
            _ => return None,
        })
    }
}

/// 制作材料条目（内容签名的一部分）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct M16IngredientSpec {
    /// 材料物品资源名 `asset`。
    pub asset: String,
    /// 数量（1..=10000）。
    pub amount: i32,
}

/// `M16CraftRecipe` 的 JSON 参数载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct M16CraftParams {
    /// 产出物品资源名 `asset`。
    pub output_asset: String,
    /// 配方材料列表（1–4 项，按资源名与数量多重集合匹配）。
    pub ingredients: Vec<M16IngredientSpec>,
    /// 配方金币成本（0..=1_000_000_000）。
    pub gold_cost: i64,
    /// 单次调用批量（1..=5；宿主默认逐件传 1）。
    pub count: u32,
}

/// `M16EquipSkill` 的 JSON 参数载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct M16EquipSkillParams {
    /// 技能槽位（0..=3）。
    pub slot: u32,
    /// 技能字典 key（非空字符串）。
    pub ability_key: String,
    /// 宿主投递前外部只读重读的角色等级（1..=200），组件据此复核 `LevelRequirement`。
    pub player_level: i32,
}

/// `M16MerchantBuy` 的 JSON 参数载荷（单件确定商品购买）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct M16MerchantBuyParams {
    /// 目标商品 `asset`（`baseItemId`）。
    pub base_item_id: String,
    /// 材料/灵魂碎片货币资源名；`None` 表示纯金币货币上下文（`qtx` 必须为 null）。
    pub currency_asset: Option<String>,
    /// 购买前原生单价 `hzw` 上限（1..=10_000_000）。
    pub max_unit_price: i32,
}

/// `CubeTransmute` 的 JSON 参数载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CubeTransmuteParams {
    /// 1–10 个不同背包格下标（数量等于配方 `count`）。
    pub slots: Vec<u32>,
    /// 与 `slots` 一一对应的 `ItemUid`。
    pub uids: Vec<String>,
}

/// `AuctionUploadStart` 的 JSON 参数载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuctionUploadParams {
    /// 背包格下标。
    pub slot_index: u32,
    /// 背包 `ItemUid`。
    pub uid: String,
    /// 服务器实例编号 `InstanceId`。
    pub instance_id: String,
}

/// `AuctionLocalRemove` 的 JSON 参数载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuctionLocalRemoveParams {
    /// 背包格下标提示。
    pub slot_index: u32,
    /// 精确目标 `ItemUid`。
    pub uid: String,
}

/// `TalentAddPoint` 的 JSON 参数载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TalentAddPointParams {
    /// 天赋字典 key 原文。
    pub key: String,
    /// 单点协议粗筛上限（1..=70）。
    pub max_points_cap: u32,
}

/// `LifeSkillLearn` 的 JSON 参数载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LifeSkillLearnParams {
    /// 生活技能字典 key 原文。
    pub key: String,
    /// 单点最高金币价上限。
    pub max_cost: u32,
}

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
    /// 20：启用 M14 独立白名单槽，载荷为 [`M14ArmPayload`]。
    ArmM14 = 20,
    /// 21：M14 只读查询与异步通道控制。
    M14Query = 21,
    /// 22：9 槽材料合成发起（JSON 参数）。
    CubeTransmute = 22,
    /// 23：拍卖行上传发起（JSON 参数）。
    AuctionUploadStart = 23,
    /// 24：拍卖上传后本地精确移除与保存（JSON 参数）。
    AuctionLocalRemove = 24,
    /// 25：天赋只加 1 点（JSON 参数）。
    TalentAddPoint = 25,
    /// 26：生活技能学习 1 级（JSON 参数）。
    LifeSkillLearn = 26,
    /// 27：启用 M16 独立白名单槽，载荷为 `M16ArmPayload`。
    ArmM16 = 27,
    /// 28：M16 只读查询（配方分页 / 技能目录）。
    M16Query = 28,
    /// 29：按内容签名定位唯一配方并执行一次原生制作（JSON 参数）。
    M16CraftRecipe = 29,
    /// 30：单技能槽装配（JSON 参数）。
    M16EquipSkill = 30,
    /// 31：神秘商人确定性商品单件购买（JSON 参数）。
    M16MerchantBuy = 31,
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
            20 => Some(Self::ArmM14),
            21 => Some(Self::M14Query),
            22 => Some(Self::CubeTransmute),
            23 => Some(Self::AuctionUploadStart),
            24 => Some(Self::AuctionLocalRemove),
            25 => Some(Self::TalentAddPoint),
            26 => Some(Self::LifeSkillLearn),
            27 => Some(Self::ArmM16),
            28 => Some(Self::M16Query),
            29 => Some(Self::M16CraftRecipe),
            30 => Some(Self::M16EquipSkill),
            31 => Some(Self::M16MerchantBuy),
            _ => None,
        }
    }

    /// 该命令是否携带非空 JSON 载荷区（`OFF_PAYLOAD` 起）。
    pub fn allows_payload(self) -> bool {
        matches!(
            self,
            Self::Arm
                | Self::ArmManaged
                | Self::ArmM14
                | Self::ArmM16
                | Self::CubeTransmute
                | Self::AuctionUploadStart
                | Self::AuctionLocalRemove
                | Self::TalentAddPoint
                | Self::LifeSkillLearn
                | Self::M16CraftRecipe
                | Self::M16EquipSkill
                | Self::M16MerchantBuy
        )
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
    /// 启用 M14 独立白名单槽。
    ArmM14(M14ArmPayload),
    /// M14 只读查询或异步通道控制。
    M14Query {
        /// 查询/通道操作种类。
        kind: M14QueryKind,
        /// 异步通道号（1 合成、2 拍卖列表、3 拍卖上传；非通道类必须为 0）。
        channel: u32,
    },
    /// 9 槽材料合成（统一走 `ewo`）。
    CubeTransmute {
        /// 9 个互不相同的背包格下标。
        slots: Vec<u32>,
        /// 9 个背包 `ItemUid`。
        uids: Vec<String>,
    },
    /// 拍卖行上传发起。
    AuctionUploadStart {
        /// 背包格下标。
        slot_index: u32,
        /// 背包 `ItemUid`。
        uid: String,
        /// `GeneratedItemData.InstanceId`。
        instance_id: String,
    },
    /// 拍卖上传双确认后的本地精确移除与保存。
    AuctionLocalRemove {
        /// 背包格下标提示。
        slot_index: u32,
        /// 目标 `ItemUid`。
        uid: String,
    },
    /// 天赋只加 1 点。
    TalentAddPoint {
        /// 天赋节点 key。
        key: String,
        /// 点数上限粗筛。
        max_points_cap: u32,
    },
    /// 生活技能学习 1 级。
    LifeSkillLearn {
        /// 生活技能节点 key。
        key: String,
        /// 单点费用上限。
        max_cost: u32,
    },
    /// 启用 M16 独立白名单槽。
    ArmM16(M16ArmPayload),
    /// M16 只读查询。
    M16Query {
        /// 查询种类。
        kind: M16QueryKind,
        /// 分页偏移（0..=4096）。
        offset: u32,
        /// 每页条数（1..=32）。
        limit: u32,
    },
    /// 执行一次制作配方（JSON 参数）。
    M16CraftRecipe {
        /// 产出物品资源名。
        output_asset: String,
        /// 材料列表（1–4 项）。
        ingredients: Vec<M16IngredientSpec>,
        /// 金币成本。
        gold_cost: i64,
        /// 批量（1..=5）。
        count: u32,
    },
    /// 单技能槽装配（JSON 参数）。
    M16EquipSkill {
        /// 槽位 0..=3。
        slot: u32,
        /// 技能字典 key。
        ability_key: String,
        /// 角色等级（1..=200）。
        player_level: i32,
    },
    /// 神秘商人单件购买（JSON 参数）。
    M16MerchantBuy {
        /// 目标商品 `asset`。
        base_item_id: String,
        /// 材料货币资源名（`None` 为金币上下文）。
        currency_asset: Option<String>,
        /// 原生单价上限。
        max_unit_price: i32,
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
            Self::ArmM14(_) => CommandKind::ArmM14,
            Self::M14Query { .. } => CommandKind::M14Query,
            Self::CubeTransmute { .. } => CommandKind::CubeTransmute,
            Self::AuctionUploadStart { .. } => CommandKind::AuctionUploadStart,
            Self::AuctionLocalRemove { .. } => CommandKind::AuctionLocalRemove,
            Self::TalentAddPoint { .. } => CommandKind::TalentAddPoint,
            Self::LifeSkillLearn { .. } => CommandKind::LifeSkillLearn,
            Self::ArmM16(_) => CommandKind::ArmM16,
            Self::M16Query { .. } => CommandKind::M16Query,
            Self::M16CraftRecipe { .. } => CommandKind::M16CraftRecipe,
            Self::M16EquipSkill { .. } => CommandKind::M16EquipSkill,
            Self::M16MerchantBuy { .. } => CommandKind::M16MerchantBuy,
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
            Self::M14Query { kind, .. } => kind.code(),
            Self::M16Query { kind, .. } => kind.code(),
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
            Self::M14Query { channel, .. } => [*channel, 0, 0, 0],
            Self::M16Query { offset, limit, .. } => [*offset, *limit, 0, 0],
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
            Self::M14Query { kind, channel } => {
                let ok = match kind {
                    M14QueryKind::CubeRecipes
                    | M14QueryKind::TalentState
                    | M14QueryKind::LifeSkillState
                    | M14QueryKind::MerchantState
                    | M14QueryKind::InventoryInstances => *channel == 0,
                    M14QueryKind::AuctionListStart => *channel == 2,
                    M14QueryKind::AsyncPoll | M14QueryKind::AsyncClear => (1..=3).contains(channel),
                };
                if !ok {
                    return Err(bad_p0("channel", *channel));
                }
            }
            Self::CubeTransmute { slots, uids } => {
                if !(1..=10).contains(&slots.len()) || uids.len() != slots.len() {
                    return Err(ProtoError::InvalidParam {
                        kind,
                        field: "slots",
                        value: slots.len() as u32,
                    });
                }
                for (i, s) in slots.iter().enumerate() {
                    if *s >= 4096 || slots[..i].contains(s) {
                        return Err(bad_p0("slot_index", *s));
                    }
                }
                for uid in uids {
                    validate_token_field(kind, "uid", uid, 96)?;
                }
            }
            Self::AuctionUploadStart {
                slot_index,
                uid,
                instance_id,
            } => {
                if *slot_index >= 4096 {
                    return Err(bad_p0("slot_index", *slot_index));
                }
                validate_token_field(kind, "uid", uid, 128)?;
                validate_token_field(kind, "instance_id", instance_id, 128)?;
            }
            Self::AuctionLocalRemove { slot_index, uid } => {
                if *slot_index >= 4096 {
                    return Err(bad_p0("slot_index", *slot_index));
                }
                validate_token_field(kind, "uid", uid, 128)?;
            }
            Self::TalentAddPoint {
                key,
                max_points_cap,
            } => {
                validate_key_field(kind, "key", key)?;
                if !(1..=70).contains(max_points_cap) {
                    return Err(bad_p0("max_points_cap", *max_points_cap));
                }
            }
            Self::LifeSkillLearn { key, max_cost } => {
                validate_key_field(kind, "key", key)?;
                if !(1..=1_000_000_000).contains(max_cost) {
                    return Err(bad_p0("max_cost", *max_cost));
                }
            }
            Self::M16Query { offset, limit, .. } => {
                if *offset > 4096 {
                    return Err(bad_p0("offset", *offset));
                }
                if !(1..=32).contains(limit) {
                    return Err(bad_p0("limit", *limit));
                }
            }
            Self::M16CraftRecipe {
                output_asset,
                ingredients,
                gold_cost,
                count,
            } => {
                validate_key_field(kind, "output_asset", output_asset)?;
                if output_asset.len() > 96 || !(1..=4).contains(&ingredients.len()) {
                    return Err(bad_p0("ingredients", ingredients.len() as u32));
                }
                for ing in ingredients {
                    if ing.asset.is_empty()
                        || ing.asset.len() > 96
                        || ing.amount <= 0
                        || ing.amount > 10_000
                    {
                        return Err(bad_p0("ingredient_amount", ing.amount.max(0) as u32));
                    }
                    validate_key_field(kind, "ingredient_asset", &ing.asset)?;
                }
                if *gold_cost < 0 || *gold_cost > 1_000_000_000 {
                    return Err(bad_p0("gold_cost", (*gold_cost).max(0) as u32));
                }
                if !(1..=5).contains(count) {
                    return Err(bad_p0("count", *count));
                }
            }
            Self::M16EquipSkill {
                slot,
                ability_key,
                player_level,
            } => {
                if *slot > 3 {
                    return Err(bad_p0("slot", *slot));
                }
                validate_key_field(kind, "ability_key", ability_key)?;
                if !(1..=200).contains(player_level) {
                    return Err(bad_p0("player_level", (*player_level).max(0) as u32));
                }
            }
            Self::M16MerchantBuy {
                base_item_id,
                currency_asset,
                max_unit_price,
            } => {
                validate_key_field(kind, "base_item_id", base_item_id)?;
                if base_item_id.len() > 96 {
                    return Err(bad_p0("base_item_id", base_item_id.len() as u32));
                }
                if let Some(cur) = currency_asset {
                    validate_key_field(kind, "currency_asset", cur)?;
                    if cur.len() > 96 {
                        return Err(bad_p0("currency_asset", cur.len() as u32));
                    }
                }
                if !(1..=10_000_000).contains(max_unit_price) {
                    return Err(bad_p0("max_unit_price", (*max_unit_price).max(0) as u32));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// 提取 M14 JSON 参数命令的紧凑 JSON 字节；非 M14 参数命令返回 `Ok(None)`。
    pub fn m14_payload_json(&self) -> Result<Option<Vec<u8>>, ProtoError> {
        fn encode<T: Serialize>(value: &T) -> Result<Option<Vec<u8>>, ProtoError> {
            serde_json::to_vec(value)
                .map(Some)
                .map_err(|e| ProtoError::PayloadJson(e.to_string()))
        }
        match self {
            Self::CubeTransmute { slots, uids } => encode(&CubeTransmuteParams {
                slots: slots.clone(),
                uids: uids.clone(),
            }),
            Self::AuctionUploadStart {
                slot_index,
                uid,
                instance_id,
            } => encode(&AuctionUploadParams {
                slot_index: *slot_index,
                uid: uid.clone(),
                instance_id: instance_id.clone(),
            }),
            Self::AuctionLocalRemove { slot_index, uid } => encode(&AuctionLocalRemoveParams {
                slot_index: *slot_index,
                uid: uid.clone(),
            }),
            Self::TalentAddPoint {
                key,
                max_points_cap,
            } => encode(&TalentAddPointParams {
                key: key.clone(),
                max_points_cap: *max_points_cap,
            }),
            Self::LifeSkillLearn { key, max_cost } => encode(&LifeSkillLearnParams {
                key: key.clone(),
                max_cost: *max_cost,
            }),
            Self::M16CraftRecipe {
                output_asset,
                ingredients,
                gold_cost,
                count,
            } => encode(&M16CraftParams {
                output_asset: output_asset.clone(),
                ingredients: ingredients.clone(),
                gold_cost: *gold_cost,
                count: *count,
            }),
            Self::M16EquipSkill {
                slot,
                ability_key,
                player_level,
            } => encode(&M16EquipSkillParams {
                slot: *slot,
                ability_key: ability_key.clone(),
                player_level: *player_level,
            }),
            Self::M16MerchantBuy {
                base_item_id,
                currency_asset,
                max_unit_price,
            } => encode(&M16MerchantBuyParams {
                base_item_id: base_item_id.clone(),
                currency_asset: currency_asset.clone(),
                max_unit_price: *max_unit_price,
            }),
            _ => Ok(None),
        }
    }
}

fn validate_token_field(
    kind: u32,
    field: &'static str,
    value: &str,
    max_len: usize,
) -> Result<(), ProtoError> {
    let bytes = value.as_bytes();
    if bytes.is_empty()
        || bytes.len() > max_len
        || !bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
    {
        return Err(ProtoError::PayloadJson(format!(
            "kind {kind} 字段 {field} 不满足 1..={max_len} 字节 [A-Za-z0-9_-] 约束"
        )));
    }
    Ok(())
}

fn validate_key_field(kind: u32, field: &'static str, value: &str) -> Result<(), ProtoError> {
    if value.is_empty() || value.len() > 128 || value.chars().any(char::is_control) {
        return Err(ProtoError::InvalidParam {
            kind,
            field,
            value: value.len() as u32,
        });
    }
    Ok(())
}
