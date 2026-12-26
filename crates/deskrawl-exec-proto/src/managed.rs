//! M13 托管原生动作白名单模型与离线校验（`docs/m13-spec.md` 第 2 节）。
//!
//! 所有字符串约定与 `actions.rs` 相同：类型名采用 IL2CPP `il2cpp_type_get_name` 文本格式。
//! `ManagedKey` 表内固定声明类、接收模式、参数类型与返回类型全部离线精确校验；组件在 `ArmManaged`
//! 时还会按 `token` 定位方法并逐项复核签名、`param_is_reference`（`open_chest` 第三参）与字段类型。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::actions::{
    ActionsFile, ClassRef, ExecutorEntry, MAX_FIELD_OFFSET, Reads, TYPE_BOOLEAN, TYPE_INT32,
    TYPE_VOID, str_problem, validate_adapter_id,
};
use crate::layout::PAYLOAD_MAX_JSON;
use crate::{ActionsError, ProtoError};

const S: &str = "System.String";
const I: &str = TYPE_INT32;
const B: &str = TYPE_BOOLEAN;
const V: &str = TYPE_VOID;
/// `open_chest` 第三参占位标记：任意非空引用类型全名。
const ANY_REF: &str = "*";

/// 托管方法接收模式（`docs/m13-spec.md` 第 2.3 节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ManagedMethodMode {
    /// 实例方法，`receiver = None`，调用时由组件在同一回调内给出接收者对象句柄。
    Dynamic,
    /// 静态方法，`method.is_static == true`，`receiver = None`。
    Static,
    /// 单例实例方法，`method.is_static == false`，`receiver = Some` 且 `receiver.class == entry.class`。
    Singleton,
}

/// 托管白名单方法逻辑名（33 项）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ManagedKey {
    /// `pickup_drop`：地面单件掉落拾取（`LootDrop` 实例无参方法）。
    PickupDrop,
    /// `carriage_prune`：马车已销毁引用剪枝（`HorseCarriage` 实例无参方法）。
    CarriagePrune,
    /// `open_chest`：开箱/消耗品使用（`ConsumableItemSystem` 单例三参方法）。
    OpenChest,
    /// `return_town`：走读条回城（`TownPortalSystem` 单例无参方法）。
    ReturnTown,
    /// `cancel_portal`：取消传送读条（`TownPortalSystem` 单例无参方法）。
    CancelPortal,
    /// `travel_to_map`：普通图传送发起（`TownPortalSystem` 单例 1 参方法）。
    TravelToMap,
    /// `map_entry_ok`：静态入场资格纯检查（`TownPortalSystem` 静态 1 参方法）。
    MapEntryOk,
    /// `enter_mythic_map`：神话图入图（`GameManager` 单例 `(MapData, Int32)` 方法）。
    EnterMythicMap,
    /// `mythic_tier_unlocked`：神话层数解锁判定（`SaveSystem` 静态方法）。
    MythicTierUnlocked,
    /// `set_difficulty`：切换难度（难度持有静态类的 `(WorldDifficulty)` 静态方法）。
    SetDifficulty,
    /// `load_map_data`：按资产键加载 `MapData`（`SaveSystem` 单例方法）。
    LoadMapData,
    /// `item_by_uid`：按 uid 查 `GeneratedItemData`（实例注册表静态类的纯只读方法）。
    ItemByUid,
    /// `equip_write`：写装备字典项（`EquipmentManager` 单例方法）。
    EquipWrite,
    /// `equip_slot_uid`：读指定装备槽 uid（`EquipmentManager` 单例方法）。
    EquipSlotUid,
    /// `equip_slot_item`：读指定装备槽 `ItemData`（`EquipmentManager` 单例方法）。
    EquipSlotItem,
    /// `equip_slot_to_type`：装备槽 ID 转部位枚举（`EquipmentManager` 静态方法）。
    EquipSlotToType,
    /// `equip_fit`：装备与部位适配纯检查（`EquipmentManager` 静态方法）。
    EquipFit,
    /// `equip_slot_unlocked`：装备槽已解锁判定（`EquipmentManager` 静态方法）。
    EquipSlotUnlocked,
    /// `equip_level_ok`：穿戴等级检查（`EquipmentManager` 静态方法）。
    EquipLevelOk,
    /// `equip_class_ok`：职业适配检查（`EquipmentManager` 静态方法）。
    EquipClassOk,
    /// `equip_black_mist_hidden`：黑雾未揭示判定（`EquipmentManager` 静态方法）。
    EquipBlackMistHidden,
    /// `equip_ring_conflict`：戒指冲突判定（`EquipmentManager` 单例方法）。
    EquipRingConflict,
    /// `inventory_clear`：清指定背包格（`Inventory` 单例方法）。
    InventoryClear,
    /// `inventory_add`：向背包添加物品（`Inventory` 单例方法）。
    InventoryAdd,
    /// `revive_restart`：原地复活重开入口（`GameManager` 单例无参方法）。
    ReviveRestart,
    /// `death_return_town`：死亡回城恢复入口（`GameManager` 单例无参方法）。
    DeathReturnTown,
    /// `mythic_result_action`：神话结算重刷/下一层（`MythicCompletionUI` 单例方法）。
    MythicResultAction,
    /// `save_slot_record`：按模式与槽位序号读槽位记录（`SaveSystem` 单例方法）。
    SaveSlotRecord,
    /// `reconnect_load_slot`：进游戏三参方法（`GameManager` 单例方法，首参固定 false）。
    ReconnectLoadSlot,
    /// `cloud_requests_pending`：云请求未决纯检查（`GameManager` 静态方法）。
    CloudRequestsPending,
    /// `cloud_session_ready`：在线会话就绪纯检查（`MainMenuUI` 静态方法）。
    CloudSessionReady,
    /// `get_auto_run`：读取游戏原生自动推进模式（`SettingsManager` 单例无参方法）。
    GetAutoRun,
    /// `set_auto_run`：设置游戏原生自动推进模式（`SettingsManager` 单例 `(AutoRunMode)->Void` 方法）。
    SetAutoRun,
}

impl ManagedKey {
    /// 全部 33 个逻辑名。
    pub const ALL: [ManagedKey; 33] = [
        Self::PickupDrop,
        Self::CarriagePrune,
        Self::OpenChest,
        Self::ReturnTown,
        Self::CancelPortal,
        Self::TravelToMap,
        Self::MapEntryOk,
        Self::EnterMythicMap,
        Self::MythicTierUnlocked,
        Self::SetDifficulty,
        Self::LoadMapData,
        Self::ItemByUid,
        Self::EquipWrite,
        Self::EquipSlotUid,
        Self::EquipSlotItem,
        Self::EquipSlotToType,
        Self::EquipFit,
        Self::EquipSlotUnlocked,
        Self::EquipLevelOk,
        Self::EquipClassOk,
        Self::EquipBlackMistHidden,
        Self::EquipRingConflict,
        Self::InventoryClear,
        Self::InventoryAdd,
        Self::ReviveRestart,
        Self::DeathReturnTown,
        Self::MythicResultAction,
        Self::SaveSlotRecord,
        Self::ReconnectLoadSlot,
        Self::CloudRequestsPending,
        Self::CloudSessionReady,
        Self::GetAutoRun,
        Self::SetAutoRun,
    ];

    /// 四元组：接收模式、固定声明类名（`None` 表示生成器解析类名）、参数类型表、返回类型。
    fn spec(
        self,
    ) -> (
        ManagedMethodMode,
        Option<&'static str>,
        &'static [&'static str],
        &'static str,
    ) {
        use ManagedMethodMode::{Dynamic, Singleton, Static};
        match self {
            Self::PickupDrop => (Dynamic, Some("LootDrop"), &[], V),
            Self::CarriagePrune => (Dynamic, Some("HorseCarriage"), &[], V),
            Self::OpenChest => (Singleton, Some("ConsumableItemSystem"), &[I, B, ANY_REF], B),
            Self::ReturnTown => (Singleton, Some("TownPortalSystem"), &[], B),
            Self::CancelPortal => (Singleton, Some("TownPortalSystem"), &[], V),
            Self::TravelToMap => (Singleton, Some("TownPortalSystem"), &["MapData"], B),
            Self::MapEntryOk => (Static, Some("TownPortalSystem"), &["MapData"], B),
            Self::EnterMythicMap => (Singleton, Some("GameManager"), &["MapData", I], V),
            Self::MythicTierUnlocked => (Static, Some("SaveSystem"), &["MapData", I], B),
            Self::SetDifficulty => (Static, None, &["WorldDifficulty"], V),
            Self::LoadMapData => (Singleton, Some("SaveSystem"), &[S], "MapData"),
            Self::ItemByUid => (Static, None, &[S], "GeneratedItemData"),
            Self::EquipWrite => (
                Singleton,
                Some("EquipmentManager"),
                &["ItemData", "EquipSlotId", S],
                "ItemData",
            ),
            Self::EquipSlotUid => (Singleton, Some("EquipmentManager"), &["EquipSlotId"], S),
            Self::EquipSlotItem => (
                Singleton,
                Some("EquipmentManager"),
                &["EquipSlotId"],
                "ItemData",
            ),
            Self::EquipSlotToType => (
                Static,
                Some("EquipmentManager"),
                &["EquipSlotId"],
                "EquipSlotType",
            ),
            Self::EquipFit => (
                Static,
                Some("EquipmentManager"),
                &["ItemData", "EquipSlotId"],
                B,
            ),
            Self::EquipSlotUnlocked => (Static, Some("EquipmentManager"), &["EquipSlotId"], B),
            Self::EquipLevelOk => (Static, Some("EquipmentManager"), &["ItemData", S], B),
            Self::EquipClassOk => (Static, Some("EquipmentManager"), &["ItemData"], B),
            Self::EquipBlackMistHidden => (Static, Some("EquipmentManager"), &[S], B),
            Self::EquipRingConflict => (
                Singleton,
                Some("EquipmentManager"),
                &["ItemData", S, "EquipSlotId"],
                B,
            ),
            Self::InventoryClear => (Singleton, Some("Inventory"), &[I], V),
            Self::InventoryAdd => (Singleton, Some("Inventory"), &["ItemData", I, S], B),
            Self::ReviveRestart => (Singleton, Some("GameManager"), &[], V),
            Self::DeathReturnTown => (Singleton, Some("GameManager"), &[], V),
            Self::MythicResultAction => (Singleton, Some("MythicCompletionUI"), &[B], V),
            Self::SaveSlotRecord => (
                Singleton,
                Some("SaveSystem"),
                &["CharacterMode", I],
                "SaveSlotRecord",
            ),
            Self::ReconnectLoadSlot => {
                (Singleton, Some("GameManager"), &[B, "CharacterMode", I], V)
            }
            Self::CloudRequestsPending => (Static, Some("GameManager"), &[], B),
            Self::CloudSessionReady => (Static, Some("MainMenuUI"), &[], B),
            Self::GetAutoRun => (Singleton, Some("SettingsManager"), &[], "AutoRunMode"),
            Self::SetAutoRun => (Singleton, Some("SettingsManager"), &["AutoRunMode"], V),
        }
    }

    /// JSON 中的 snake_case 文本。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PickupDrop => "pickup_drop",
            Self::CarriagePrune => "carriage_prune",
            Self::OpenChest => "open_chest",
            Self::ReturnTown => "return_town",
            Self::CancelPortal => "cancel_portal",
            Self::TravelToMap => "travel_to_map",
            Self::MapEntryOk => "map_entry_ok",
            Self::EnterMythicMap => "enter_mythic_map",
            Self::MythicTierUnlocked => "mythic_tier_unlocked",
            Self::SetDifficulty => "set_difficulty",
            Self::LoadMapData => "load_map_data",
            Self::ItemByUid => "item_by_uid",
            Self::EquipWrite => "equip_write",
            Self::EquipSlotUid => "equip_slot_uid",
            Self::EquipSlotItem => "equip_slot_item",
            Self::EquipSlotToType => "equip_slot_to_type",
            Self::EquipFit => "equip_fit",
            Self::EquipSlotUnlocked => "equip_slot_unlocked",
            Self::EquipLevelOk => "equip_level_ok",
            Self::EquipClassOk => "equip_class_ok",
            Self::EquipBlackMistHidden => "equip_black_mist_hidden",
            Self::EquipRingConflict => "equip_ring_conflict",
            Self::InventoryClear => "inventory_clear",
            Self::InventoryAdd => "inventory_add",
            Self::ReviveRestart => "revive_restart",
            Self::DeathReturnTown => "death_return_town",
            Self::MythicResultAction => "mythic_result_action",
            Self::SaveSlotRecord => "save_slot_record",
            Self::ReconnectLoadSlot => "reconnect_load_slot",
            Self::CloudRequestsPending => "cloud_requests_pending",
            Self::CloudSessionReady => "cloud_session_ready",
            Self::GetAutoRun => "get_auto_run",
            Self::SetAutoRun => "set_auto_run",
        }
    }

    /// 从文本解析。
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// 接收模式。
    pub fn mode(self) -> ManagedMethodMode {
        self.spec().0
    }

    /// 固定声明类名；生成器解析类名的条目返回 `None`。
    pub fn expected_class_name(self) -> Option<&'static str> {
        self.spec().1
    }

    /// 该方法预期使用的单例键（`Singleton` 模式按声明类名对应到 9 个单例之一）。
    pub fn singleton_key(self) -> Option<SingletonKey> {
        if self.mode() != ManagedMethodMode::Singleton {
            return None;
        }
        SingletonKey::ALL
            .into_iter()
            .find(|k| Some(k.class_name()) == self.expected_class_name())
    }

    /// 参数类型表（`open_chest` 第三项为占位标记 `*`）。
    pub fn expected_params(self) -> &'static [&'static str] {
        self.spec().2
    }

    /// 返回类型全名。
    pub fn expected_returns(self) -> &'static str {
        self.spec().3
    }
}

/// 9 个单例键（`docs/m13-spec.md` 第 2.4 节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SingletonKey {
    /// `game_manager`（`GameManager`）。
    GameManager,
    /// `town_portal`（`TownPortalSystem`）。
    TownPortal,
    /// `save_system`（`SaveSystem`）。
    SaveSystem,
    /// `consumable_system`（`ConsumableItemSystem`）。
    ConsumableSystem,
    /// `inventory`（`Inventory`）。
    Inventory,
    /// `equipment_manager`（`EquipmentManager`）。
    EquipmentManager,
    /// `mythic_completion_ui`（`MythicCompletionUI`）。
    MythicCompletionUi,
    /// `area_manager`（`GameAreaManager`）。
    AreaManager,
    /// `settings_manager`（`SettingsManager`）。
    SettingsManager,
}

impl SingletonKey {
    /// 全部 9 个单例键。
    pub const ALL: [SingletonKey; 9] = [
        Self::GameManager,
        Self::TownPortal,
        Self::SaveSystem,
        Self::ConsumableSystem,
        Self::Inventory,
        Self::EquipmentManager,
        Self::MythicCompletionUi,
        Self::AreaManager,
        Self::SettingsManager,
    ];

    /// JSON 中的 snake_case 文本。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GameManager => "game_manager",
            Self::TownPortal => "town_portal",
            Self::SaveSystem => "save_system",
            Self::ConsumableSystem => "consumable_system",
            Self::Inventory => "inventory",
            Self::EquipmentManager => "equipment_manager",
            Self::MythicCompletionUi => "mythic_completion_ui",
            Self::AreaManager => "area_manager",
            Self::SettingsManager => "settings_manager",
        }
    }

    /// 声明类固定名。
    pub fn class_name(self) -> &'static str {
        match self {
            Self::GameManager => "GameManager",
            Self::TownPortal => "TownPortalSystem",
            Self::SaveSystem => "SaveSystem",
            Self::ConsumableSystem => "ConsumableItemSystem",
            Self::Inventory => "Inventory",
            Self::EquipmentManager => "EquipmentManager",
            Self::MythicCompletionUi => "MythicCompletionUI",
            Self::AreaManager => "GameAreaManager",
            Self::SettingsManager => "SettingsManager",
        }
    }

    /// 从文本解析。
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// 29 个字段键（27 实例 + 2 静态，`docs/m13-spec.md` 第 2.5 节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FieldKey {
    /// `gm_game_state`：`GameManager` 的 `GameState` 实例字段。
    GmGameState,
    /// `gm_active_map`：`GameManager` 的 `ActiveMap` 字段。
    GmActiveMap,
    /// `gm_ground_drops`：`GameManager` 的地面掉落 `List<LootDrop>` 字段。
    GmGroundDrops,
    /// `gm_horse_carriage`：`GameManager` 的 `HorseCarriage` 字段。
    GmHorseCarriage,
    /// `gm_wave_manager`：`GameManager` 的 `WaveManager` 字段。
    GmWaveManager,
    /// `gm_player_controller`：`GameManager` 的 `PlayerCombatController` 字段。
    GmPlayerController,
    /// `gm_scene_busy`：`GameManager` 的切图忙布尔字段。
    GmSceneBusy,
    /// `gm_enter_game_busy`：`GameManager` 的进游戏协程忙布尔字段。
    GmEnterGameBusy,
    /// `area_game_area`：`GameAreaManager` 的 `GameArea` backing 字段。
    AreaGameArea,
    /// `pc_state`：`PlayerCombatController` 的战斗状态枚举字段。
    PcState,
    /// `carriage_capacity`：`HorseCarriage` 的 `Capacity` 字段。
    CarriageCapacity,
    /// `carriage_cargo_list`：`HorseCarriage` 的真实载货 `List<LootDrop>` 字段。
    CarriageCargoList,
    /// `loot_drop_picked`：`LootDrop` 的已拾取布尔字段。
    LootDropPicked,
    /// `inventory_slots`：`Inventory` 的 `InventorySlot[]` 字段。
    InventorySlots,
    /// `inv_slot_item`：`InventorySlot` 的 `Item` 字段。
    InvSlotItem,
    /// `inv_slot_count`：`InventorySlot` 的 `Count` 字段。
    InvSlotCount,
    /// `inv_slot_uid`：`InventorySlot` 的 `ItemUid` 字段。
    InvSlotUid,
    /// `inv_slot_locked`：`InventorySlot` 的 `Locked` 字段。
    InvSlotLocked,
    /// `item_type`：`ItemData` 的 `Type` 字段。
    ItemType,
    /// `item_rarity`：`ItemData` 的 `Rarity` 字段。
    ItemRarity,
    /// `item_effect`：`ItemData` 的 `Effect` 字段。
    ItemEffect,
    /// `map_type`：`MapData` 的 `MapType` 字段。
    MapType,
    /// `gen_locked`：`GeneratedItemData` 的 `Locked` 字段。
    GenLocked,
    /// `portal_casting`：`TownPortalSystem` 的传送读条布尔字段。
    PortalCasting,
    /// `wm_mythic_target_tier`：`WaveManager` 的神话目标层数字段。
    WmMythicTargetTier,
    /// `save_character_mode`：`SaveSystem` 的 `CharacterMode` 字段。
    SaveCharacterMode,
    /// `selected_difficulty`：当前选中难度静态字段。
    SelectedDifficulty,
    /// `max_difficulty`：可用难度上限静态字段。
    MaxDifficulty,
    /// `mythic_panel_guard`：`MythicCompletionUI` 的防重入守卫布尔字段。
    MythicPanelGuard,
}

impl FieldKey {
    /// 全部 29 个字段键。
    pub const ALL: [FieldKey; 29] = [
        Self::GmGameState,
        Self::GmActiveMap,
        Self::GmGroundDrops,
        Self::GmHorseCarriage,
        Self::GmWaveManager,
        Self::GmPlayerController,
        Self::GmSceneBusy,
        Self::GmEnterGameBusy,
        Self::AreaGameArea,
        Self::PcState,
        Self::CarriageCapacity,
        Self::CarriageCargoList,
        Self::LootDropPicked,
        Self::InventorySlots,
        Self::InvSlotItem,
        Self::InvSlotCount,
        Self::InvSlotUid,
        Self::InvSlotLocked,
        Self::ItemType,
        Self::ItemRarity,
        Self::ItemEffect,
        Self::MapType,
        Self::GenLocked,
        Self::PortalCasting,
        Self::WmMythicTargetTier,
        Self::SaveCharacterMode,
        Self::SelectedDifficulty,
        Self::MaxDifficulty,
        Self::MythicPanelGuard,
    ];

    /// 三元组：文本键、固定声明类名、是否静态字段。
    fn spec(self) -> (&'static str, Option<&'static str>, bool) {
        match self {
            Self::GmGameState => ("gm_game_state", Some("GameManager"), false),
            Self::GmActiveMap => ("gm_active_map", Some("GameManager"), false),
            Self::GmGroundDrops => ("gm_ground_drops", Some("GameManager"), false),
            Self::GmHorseCarriage => ("gm_horse_carriage", Some("GameManager"), false),
            Self::GmWaveManager => ("gm_wave_manager", Some("GameManager"), false),
            Self::GmPlayerController => ("gm_player_controller", Some("GameManager"), false),
            Self::GmSceneBusy => ("gm_scene_busy", Some("GameManager"), false),
            Self::GmEnterGameBusy => ("gm_enter_game_busy", Some("GameManager"), false),
            Self::AreaGameArea => ("area_game_area", Some("GameAreaManager"), false),
            Self::PcState => ("pc_state", Some("PlayerCombatController"), false),
            Self::CarriageCapacity => ("carriage_capacity", Some("HorseCarriage"), false),
            Self::CarriageCargoList => ("carriage_cargo_list", Some("HorseCarriage"), false),
            Self::LootDropPicked => ("loot_drop_picked", Some("LootDrop"), false),
            Self::InventorySlots => ("inventory_slots", Some("Inventory"), false),
            Self::InvSlotItem => ("inv_slot_item", Some("InventorySlot"), false),
            Self::InvSlotCount => ("inv_slot_count", Some("InventorySlot"), false),
            Self::InvSlotUid => ("inv_slot_uid", Some("InventorySlot"), false),
            Self::InvSlotLocked => ("inv_slot_locked", Some("InventorySlot"), false),
            Self::ItemType => ("item_type", Some("ItemData"), false),
            Self::ItemRarity => ("item_rarity", Some("ItemData"), false),
            Self::ItemEffect => ("item_effect", Some("ItemData"), false),
            Self::MapType => ("map_type", Some("MapData"), false),
            Self::GenLocked => ("gen_locked", Some("GeneratedItemData"), false),
            Self::PortalCasting => ("portal_casting", Some("TownPortalSystem"), false),
            Self::WmMythicTargetTier => ("wm_mythic_target_tier", Some("WaveManager"), false),
            Self::SaveCharacterMode => ("save_character_mode", Some("SaveSystem"), false),
            Self::SelectedDifficulty => ("selected_difficulty", None, true),
            Self::MaxDifficulty => ("max_difficulty", None, true),
            Self::MythicPanelGuard => ("mythic_panel_guard", Some("MythicCompletionUI"), false),
        }
    }

    /// JSON 中的 snake_case 文本。
    pub fn as_str(self) -> &'static str {
        self.spec().0
    }

    /// 从文本解析。
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// 是否必须为静态字段。
    pub fn is_static_key(self) -> bool {
        self.spec().2
    }

    /// 固定声明类名；两个静态难度字段共用生成器解析出的难度持有类，返回 `None`。
    pub fn expected_class_name(self) -> Option<&'static str> {
        self.spec().1
    }
}

/// 托管单例描述。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedSingleton {
    /// 单例键文本（`SingletonKey` snake_case）。
    pub key: String,
    /// 单例所属类引用。
    pub class: ClassRef,
    /// 自类型静态单例字段名。
    pub static_field: String,
}

/// 托管字段偏移与类型描述。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedFieldRead {
    /// 字段键文本（`FieldKey` snake_case）。
    pub key: String,
    /// 字段声明类引用。
    pub class: ClassRef,
    /// 实例对象内偏移（`0 < offset < 65536`）或静态字段在静态块内的偏移（`0 <= offset < 65536`，
    /// 静态块首字段相对偏移可以为 0；组件经 `il2cpp_field_get_offset` 按值唯一匹配字段句柄后读取）。
    pub field_offset: u32,
    /// 字段类型全名（与 `il2cpp_type_get_name` 一致）。
    pub value_type: String,
    /// 是否静态字段（仅两个难度字段为 `true`）。
    pub is_static: bool,
}

/// 13 个枚举/状态常量整数值（全部非负）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedConstants {
    /// `GameState.MainMenu`。
    pub game_state_main_menu: i32,
    /// `GameState.Playing`。
    pub game_state_playing: i32,
    /// `GameArea.Town`（城镇区域枚举值）。
    pub game_area_town: i32,
    /// `GameArea.Combat`（战斗区域枚举值）。
    pub game_area_combat: i32,
    /// 消耗品 `ItemType` 枚举值。
    pub item_type_consumable: i32,
    /// 装备 `ItemType` 枚举值。
    pub item_type_equipment: i32,
    /// 开箱 `ItemEffect` 枚举值（必须大于 0）。
    pub item_effect_open_chest: i32,
    /// 神圣品质 `ItemRarity` 枚举值。
    pub item_rarity_divine: i32,
    /// 无部位 `EquipSlotType` 枚举值。
    pub equip_slot_type_none: i32,
    /// 本地角色 `CharacterMode` 枚举值。
    pub character_mode_local: i32,
    /// 在线角色 `CharacterMode` 枚举值。
    pub character_mode_online: i32,
    /// 玩家死亡状态枚举值。
    pub player_state_dead: i32,
    /// 神话图 `MapType`（`CombatMapType.Mythic`）枚举值。
    pub combat_map_type_mythic: i32,
}

impl ManagedConstants {
    /// 全部字段值数组（固定 13 项顺序，供范围断言使用）。
    pub fn values(&self) -> [i32; 13] {
        [
            self.game_state_main_menu,
            self.game_state_playing,
            self.game_area_town,
            self.game_area_combat,
            self.item_type_consumable,
            self.item_type_equipment,
            self.item_effect_open_chest,
            self.item_rarity_divine,
            self.equip_slot_type_none,
            self.character_mode_local,
            self.character_mode_online,
            self.player_state_dead,
            self.combat_map_type_mythic,
        ]
    }
}

/// `actions.json` 的可选 `managed` 段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedActions {
    /// 33 个托管方法条目（每个 `ManagedKey` 各一次）。
    pub methods: Vec<ExecutorEntry>,
    /// 9 个单例描述。
    pub singletons: Vec<ManagedSingleton>,
    /// 29 个字段描述。
    pub fields: Vec<ManagedFieldRead>,
    /// 13 个枚举常量。
    pub constants: ManagedConstants,
    /// 组件只读规则（必填 `save_busy`）。
    pub reads: Reads,
}

impl ManagedActions {
    /// 按逻辑键查方法条目。
    pub fn method_entry(&self, key: ManagedKey) -> Option<&ExecutorEntry> {
        self.methods
            .iter()
            .find(|e| ManagedKey::parse(&e.key) == Some(key))
    }

    /// 按单例键查单例描述。
    pub fn singleton(&self, key: SingletonKey) -> Option<&ManagedSingleton> {
        self.singletons
            .iter()
            .find(|s| SingletonKey::parse(&s.key) == Some(key))
    }

    /// 按字段键查字段描述。
    pub fn field(&self, key: FieldKey) -> Option<&ManagedFieldRead> {
        self.fields
            .iter()
            .find(|f| FieldKey::parse(&f.key) == Some(key))
    }

    /// 离线完整校验。
    pub fn validate(&self) -> Result<(), ActionsError> {
        validate_managed(self)
    }
}

fn m_err(field: impl Into<String>, message: impl Into<String>) -> ActionsError {
    ActionsError::Managed {
        field: field.into(),
        message: message.into(),
    }
}

fn check_common_str(field: &str, value: &str, required: bool) -> Result<(), ActionsError> {
    match str_problem(value, required) {
        Some(m) => Err(m_err(field.to_owned(), m)),
        None => Ok(()),
    }
}

fn check_entry_class(path: &str, c: &ClassRef) -> Result<(), ActionsError> {
    check_common_str(&format!("{path}.image"), &c.image, true)?;
    check_common_str(&format!("{path}.namespace"), &c.namespace, false)?;
    check_common_str(&format!("{path}.name"), &c.name, true)
}

fn check_method_entry(
    i: usize,
    entry: &ExecutorEntry,
    key: ManagedKey,
) -> Result<(), ActionsError> {
    let base = format!("managed.methods[{i}]");
    check_entry_class(&format!("{base}.class"), &entry.class)?;
    if let Some(want_cls) = key.expected_class_name()
        && entry.class.name != want_cls
    {
        return Err(m_err(
            format!("{base}.class.name"),
            format!(
                "key {0} 的声明类必须是 {want_cls}，实际 {1}",
                key.as_str(),
                entry.class.name
            ),
        ));
    }
    if entry.method.token == 0 {
        return Err(m_err(format!("{base}.method.token"), "不能为 0"));
    }
    for p in &entry.method.params {
        check_common_str(&format!("{base}.method.params"), p, true)?;
    }
    check_common_str(
        &format!("{base}.method.returns"),
        &entry.method.returns,
        true,
    )?;
    if entry.rva == 0 {
        return Err(m_err(format!("{base}.rva"), "不能为 0"));
    }
    if entry.code_sha256_16.len() != 32
        || !entry
            .code_sha256_16
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(m_err(
            format!("{base}.code_sha256_16"),
            "必须是 32 个小写十六进制字符",
        ));
    }
    if !entry.args.is_empty() {
        return Err(m_err(
            format!("{base}.args"),
            "托管方法条目的 args 必须为空数组",
        ));
    }
    if let Some(r) = &entry.receiver {
        check_entry_class(&format!("{base}.receiver.class"), &r.class)?;
        check_common_str(
            &format!("{base}.receiver.static_field"),
            &r.static_field,
            true,
        )?;
    }

    match key.mode() {
        ManagedMethodMode::Dynamic => {
            if entry.method.is_static {
                return Err(m_err(
                    format!("{base}.method.static"),
                    "动态接收方法必须是实例方法",
                ));
            }
            if entry.receiver.is_some() {
                return Err(m_err(
                    format!("{base}.receiver"),
                    "动态接收方法不能预置 receiver",
                ));
            }
        }
        ManagedMethodMode::Static => {
            if !entry.method.is_static {
                return Err(m_err(
                    format!("{base}.method.static"),
                    "静态白名单方法必须 is_static = true",
                ));
            }
            if entry.receiver.is_some() {
                return Err(m_err(
                    format!("{base}.receiver"),
                    "静态白名单方法不能有 receiver",
                ));
            }
        }
        ManagedMethodMode::Singleton => {
            if entry.method.is_static {
                return Err(m_err(
                    format!("{base}.method.static"),
                    "单例方法必须是实例方法",
                ));
            }
            let r = entry
                .receiver
                .as_ref()
                .ok_or_else(|| m_err(format!("{base}.receiver"), "单例方法必须有 receiver"))?;
            if r.class != entry.class {
                return Err(m_err(
                    format!("{base}.receiver.class"),
                    "receiver.class 必须与 entry.class 完全一致",
                ));
            }
        }
    }

    let want_params = key.expected_params();
    let got_params: Vec<&str> = entry.method.params.iter().map(String::as_str).collect();
    let params_ok = got_params.len() == want_params.len()
        && got_params
            .iter()
            .zip(want_params.iter())
            .all(|(got, want)| *want == ANY_REF || got == want);
    if !params_ok {
        return Err(m_err(
            format!("{base}.method.params"),
            format!(
                "key {} 的参数类型列表不匹配（期望 {} 项）",
                key.as_str(),
                want_params.len()
            ),
        ));
    }
    if entry.method.returns != key.expected_returns() {
        return Err(m_err(
            format!("{base}.method.returns"),
            format!("key {} 必须返回 {}", key.as_str(), key.expected_returns()),
        ));
    }
    Ok(())
}

/// 离线完整校验 `ManagedActions`（`docs/m13-spec.md` 第 2.2 节）。
pub fn validate_managed(m: &ManagedActions) -> Result<(), ActionsError> {
    m.reads
        .validate()
        .map_err(|e| m_err(format!("managed.{}", e.field()), e.to_string()))?;

    // 1. methods：恰好 33 项、ManagedKey 各一次。
    if m.methods.len() != ManagedKey::ALL.len() {
        return Err(m_err(
            "managed.methods",
            format!(
                "必须恰好 {} 个条目，实际 {}",
                ManagedKey::ALL.len(),
                m.methods.len()
            ),
        ));
    }
    let mut seen_methods = HashSet::new();
    for (i, entry) in m.methods.iter().enumerate() {
        let Some(key) = ManagedKey::parse(&entry.key) else {
            return Err(m_err(
                format!("managed.methods[{i}].key"),
                "不是已知的托管方法逻辑名",
            ));
        };
        if !seen_methods.insert(key) {
            return Err(m_err(
                format!("managed.methods[{i}].key"),
                format!("{0} 重复", entry.key),
            ));
        }
        check_method_entry(i, entry, key)?;
    }

    // 2. singletons：恰好 8 项、SingletonKey 各一次。
    if m.singletons.len() != SingletonKey::ALL.len() {
        return Err(m_err(
            "managed.singletons",
            format!(
                "必须恰好 {} 个单例，实际 {}",
                SingletonKey::ALL.len(),
                m.singletons.len()
            ),
        ));
    }
    let mut seen_singletons = HashSet::new();
    for (i, s) in m.singletons.iter().enumerate() {
        let Some(key) = SingletonKey::parse(&s.key) else {
            return Err(m_err(
                format!("managed.singletons[{i}].key"),
                "不是已知的单例键",
            ));
        };
        if !seen_singletons.insert(key) {
            return Err(m_err(
                format!("managed.singletons[{i}].key"),
                format!("{} 重复", s.key),
            ));
        }
        check_entry_class(&format!("managed.singletons[{i}].class"), &s.class)?;
        check_common_str(
            &format!("managed.singletons[{i}].static_field"),
            &s.static_field,
            true,
        )?;
        if s.class.name != key.class_name() {
            return Err(m_err(
                format!("managed.singletons[{i}].class.name"),
                format!(
                    "单例 {0} 的类必须是 {1}，实际 {2}",
                    key.as_str(),
                    key.class_name(),
                    s.class.name
                ),
            ));
        }
    }

    // 交叉核对：单例方法的 receiver 必须与对应单例表的 class 与 static_field 完全一致。
    for entry in &m.methods {
        let key = ManagedKey::parse(&entry.key);
        let Some(sk) = key.and_then(ManagedKey::singleton_key) else {
            continue;
        };
        let Some(singleton) = m.singleton(sk) else {
            return Err(m_err(
                "managed.singletons",
                format!("缺少单例键 {}", sk.as_str()),
            ));
        };
        if let Some(r) = &entry.receiver
            && (r.static_field != singleton.static_field || r.class != singleton.class)
        {
            return Err(m_err(
                format!("managed.methods[{}].receiver", entry.key),
                format!(
                    "receiver 必须与单例 {} 的 class/static_field 一致",
                    sk.as_str()
                ),
            ));
        }
    }

    // 3. fields：恰好 29 项、FieldKey 各一次，静态仅两个难度键。
    if m.fields.len() != FieldKey::ALL.len() {
        return Err(m_err(
            "managed.fields",
            format!(
                "必须恰好 {} 个字段，实际 {}",
                FieldKey::ALL.len(),
                m.fields.len()
            ),
        ));
    }
    let mut seen_fields = HashSet::new();
    let mut static_class: Option<&ClassRef> = None;
    for (i, f) in m.fields.iter().enumerate() {
        let Some(key) = FieldKey::parse(&f.key) else {
            return Err(m_err(
                format!("managed.fields[{i}].key"),
                "不是已知的字段键",
            ));
        };
        if !seen_fields.insert(key) {
            return Err(m_err(
                format!("managed.fields[{i}].key"),
                format!("{} 重复", f.key),
            ));
        }
        check_entry_class(&format!("managed.fields[{i}].class"), &f.class)?;
        if let Some(want_cls) = key.expected_class_name()
            && f.class.name != want_cls
        {
            return Err(m_err(
                format!("managed.fields[{i}].class.name"),
                format!(
                    "字段 {} 的类必须是 {want_cls}，实际 {}",
                    key.as_str(),
                    f.class.name
                ),
            ));
        }
        // 实例字段偏移 0 是对象头不可能是字段；静态字段在静态块内的相对偏移可以为 0。
        if (f.field_offset == 0 && !f.is_static) || f.field_offset >= MAX_FIELD_OFFSET {
            return Err(m_err(
                format!("managed.fields[{i}].field_offset"),
                "实例字段必须非 0，所有字段必须小于 65536（静态字段允许为 0）",
            ));
        }
        check_common_str(
            &format!("managed.fields[{i}].value_type"),
            &f.value_type,
            true,
        )?;
        if f.is_static != key.is_static_key() {
            return Err(m_err(
                format!("managed.fields[{i}].is_static"),
                format!(
                    "字段 {} 的 is_static 必须为 {}",
                    key.as_str(),
                    key.is_static_key()
                ),
            ));
        }
        if key.is_static_key() {
            if let Some(prev) = static_class {
                if prev != &f.class {
                    return Err(m_err(
                        format!("managed.fields[{i}].class"),
                        "selected_difficulty 与 max_difficulty 必须声明在同一个类上",
                    ));
                }
            } else {
                static_class = Some(&f.class);
            }
        }
    }

    // 4. constants：13 个整数全部 >= 0 且 < 1_000_000，交叉不等断言。
    let c = &m.constants;
    for v in c.values() {
        if !(0..1_000_000).contains(&v) {
            return Err(m_err(
                "managed.constants",
                format!("常量 {v} 必须在 0..1_000_000 范围内"),
            ));
        }
    }
    if c.item_effect_open_chest <= 0 {
        return Err(m_err(
            "managed.constants.item_effect_open_chest",
            "必须大于 0",
        ));
    }
    for (a, b, name) in [
        (
            c.game_state_main_menu,
            c.game_state_playing,
            "game_state_main_menu != game_state_playing",
        ),
        (
            c.game_area_town,
            c.game_area_combat,
            "game_area_town != game_area_combat",
        ),
        (
            c.item_type_consumable,
            c.item_type_equipment,
            "item_type_consumable != item_type_equipment",
        ),
        (
            c.character_mode_local,
            c.character_mode_online,
            "character_mode_local != character_mode_online",
        ),
    ] {
        if a == b {
            return Err(m_err(
                "managed.constants",
                format!("交叉不等断言失败：{name}"),
            ));
        }
    }
    Ok(())
}

/// `ArmManaged` 命令的载荷（顶层恰好 4 个字段）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedArmPayload {
    /// 适配包标识（manifest 的 `id`）。
    pub adapter_id: String,
    /// `GameAssembly.dll` 的字节数。
    pub assembly_size: u64,
    /// `GameAssembly.dll` 的修改时间（Unix 秒）。
    pub assembly_mtime_unix: i64,
    /// 托管白名单数据。
    pub managed: ManagedActions,
}

impl ManagedArmPayload {
    /// 由已校验的 `ActionsFile` 构造；缺少 `managed` 段时返回 `MissingManagedActions`。
    pub fn from_actions(
        adapter_id: &str,
        assembly_size: u64,
        assembly_mtime_unix: i64,
        actions: &ActionsFile,
    ) -> Result<Self, ProtoError> {
        actions.validate()?;
        let managed = actions
            .managed
            .clone()
            .ok_or(ProtoError::MissingManagedActions)?;
        let payload = Self {
            adapter_id: adapter_id.to_owned(),
            assembly_size,
            assembly_mtime_unix,
            managed,
        };
        payload.validate()?;
        Ok(payload)
    }

    /// 校验标识、DLL 指纹与 `ManagedActions`。
    pub fn validate(&self) -> Result<(), ProtoError> {
        validate_adapter_id(&self.adapter_id)?;
        if self.assembly_size == 0 {
            return Err(ProtoError::InvalidAssemblySize);
        }
        self.managed.validate()?;
        Ok(())
    }

    /// 编码为紧凑 JSON；超过载荷区容量返回 `PayloadTooLarge`。
    pub fn encode(&self) -> Result<Vec<u8>, ProtoError> {
        self.validate()?;
        let json = serde_json::to_vec(self).map_err(|e| ProtoError::PayloadJson(e.to_string()))?;
        if json.len() > PAYLOAD_MAX_JSON {
            return Err(ProtoError::PayloadTooLarge {
                len: json.len(),
                max: PAYLOAD_MAX_JSON,
            });
        }
        Ok(json)
    }

    /// 从 JSON 解码并完整校验。
    pub fn decode(bytes: &[u8]) -> Result<Self, ProtoError> {
        if bytes.len() > PAYLOAD_MAX_JSON {
            return Err(ProtoError::PayloadTooLarge {
                len: bytes.len(),
                max: PAYLOAD_MAX_JSON,
            });
        }
        let payload: Self =
            serde_json::from_slice(bytes).map_err(|e| ProtoError::PayloadJson(e.to_string()))?;
        payload.validate()?;
        Ok(payload)
    }
}
