//! M14 白名单模型与离线校验（`docs/m14a-spec.md` 第 1.3 节、`docs/m14b-spec.md` 第 3 节）。
//!
//! 与 M13 `managed` 段相互独立：`M14Actions` 自带 19 方法、8 单例、51 字段与 3 常量，
//! 组件用独立状态槽 `m14` 管理（`ArmM14` 原子替换，`Unload`/panic 清空并释放原生委托桥资源）。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::actions::{
    ActionsFile, ClassRef, ExecutorEntry, MAX_FIELD_OFFSET, Reads, TYPE_BOOLEAN, TYPE_INT32,
    TYPE_VOID, str_problem, validate_adapter_id,
};
use crate::layout::PAYLOAD_MAX_JSON;
use crate::managed::{FieldKey, ManagedFieldRead, ManagedMethodMode, ManagedSingleton};
use crate::{ActionsError, ProtoError};

const S: &str = "System.String";
const S_ARR: &str = "System.String[]";
const I: &str = TYPE_INT32;
const B: &str = TYPE_BOOLEAN;
const V: &str = TYPE_VOID;
const ANY_REF: &str = "*";

/// M14 白名单方法逻辑键（19 项）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum M14MethodKey {
    /// `item_by_uid`：按 uid 查 `GeneratedItemData`（复用 M13 条目）。
    ItemByUid,
    /// `cloud_requests_pending`：云请求未决检查（复用 M13 条目）。
    CloudRequestsPending,
    /// `cube_recipes`：`SaveSystem` 合成配方列表。
    CubeRecipes,
    /// `cube_transmute`：`SaveSystem` 统一合成入口 `ewo`。
    CubeTransmute,
    /// `cube_save`：`SaveSystem::eua(Boolean)` 保存入口。
    CubeSave,
    /// `remove_by_uid_pred`：`SaveSystem::euu(Func<String,Boolean>)->Int32` 按谓词移除。
    RemoveByUidPred,
    /// `inventory_has_uid`：`Inventory` 按 uid 只读存在性检查。
    InventoryHasUid,
    /// `auction_tradable`：`AuctionUploadSlotUI` 静态可交易检查 `gpc`。
    AuctionTradable,
    /// `auction_list_fetch`：`CloudClient` 拉取拍卖列表 `byz`。
    AuctionListFetch,
    /// `auction_upload`：`CloudClient` 上传接口 `bzd`。
    AuctionUpload,
    /// `talent_by_key`：`SaveSystem` 按 key 查 `TalentData`。
    TalentByKey,
    /// `life_skill_by_key`：`SaveSystem` 按 key 查 `LifeSkillNodeData`。
    LifeSkillByKey,
    /// `talent_invested`：`PlayerTalentBook` 读节点已投入点数 `gig`。
    TalentInvested,
    /// `talent_can_add`：`PlayerTalentBook` 加点纯检查 `gij`。
    TalentCanAdd,
    /// `talent_add`：`PlayerTalentBook` 加 1 点 `gis`（绝不包含减点方法）。
    TalentAdd,
    /// `life_skill_level`：`PlayerLifeSkillBook` 当前等级 `ggj`。
    LifeSkillLevel,
    /// `life_skill_next_cost`：`PlayerLifeSkillBook` 下一点费用 `ggo`。
    LifeSkillNextCost,
    /// `life_skill_learn`：`PlayerLifeSkillBook` 学习执行 `ggq`。
    LifeSkillLearn,
    /// `life_skill_can_learn`：`PlayerLifeSkillBook` 可学习纯检查 `ggp`。
    LifeSkillCanLearn,
}

impl M14MethodKey {
    /// 全部 19 个逻辑键。
    pub const ALL: [M14MethodKey; 19] = [
        Self::ItemByUid,
        Self::CloudRequestsPending,
        Self::CubeRecipes,
        Self::CubeTransmute,
        Self::CubeSave,
        Self::RemoveByUidPred,
        Self::InventoryHasUid,
        Self::AuctionTradable,
        Self::AuctionListFetch,
        Self::AuctionUpload,
        Self::TalentByKey,
        Self::LifeSkillByKey,
        Self::TalentInvested,
        Self::TalentCanAdd,
        Self::TalentAdd,
        Self::LifeSkillLevel,
        Self::LifeSkillNextCost,
        Self::LifeSkillLearn,
        Self::LifeSkillCanLearn,
    ];

    /// JSON 中的 snake_case 键名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ItemByUid => "item_by_uid",
            Self::CloudRequestsPending => "cloud_requests_pending",
            Self::CubeRecipes => "cube_recipes",
            Self::CubeTransmute => "cube_transmute",
            Self::CubeSave => "cube_save",
            Self::RemoveByUidPred => "remove_by_uid_pred",
            Self::InventoryHasUid => "inventory_has_uid",
            Self::AuctionTradable => "auction_tradable",
            Self::AuctionListFetch => "auction_list_fetch",
            Self::AuctionUpload => "auction_upload",
            Self::TalentByKey => "talent_by_key",
            Self::LifeSkillByKey => "life_skill_by_key",
            Self::TalentInvested => "talent_invested",
            Self::TalentCanAdd => "talent_can_add",
            Self::TalentAdd => "talent_add",
            Self::LifeSkillLevel => "life_skill_level",
            Self::LifeSkillNextCost => "life_skill_next_cost",
            Self::LifeSkillLearn => "life_skill_learn",
            Self::LifeSkillCanLearn => "life_skill_can_learn",
        }
    }

    /// 从文本解析。
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// 接收模式。
    pub fn mode(self) -> ManagedMethodMode {
        use ManagedMethodMode::{Singleton, Static};
        match self {
            Self::ItemByUid | Self::CloudRequestsPending | Self::AuctionTradable => Static,
            _ => Singleton,
        }
    }

    /// 固定声明类名；`item_by_uid` 沿用 M13 注册表类返回 `None`。
    pub fn expected_class_name(self) -> Option<&'static str> {
        if self.mode() == ManagedMethodMode::Singleton {
            return Some(self.singleton_key()?.class_name());
        }
        match self {
            Self::CloudRequestsPending => Some("GameManager"),
            Self::AuctionTradable => Some("AuctionUploadSlotUI"),
            _ => None,
        }
    }

    /// 预期使用的 M14 单例键。
    pub fn singleton_key(self) -> Option<M14SingletonKey> {
        if self.mode() != ManagedMethodMode::Singleton {
            return None;
        }
        match self {
            Self::CubeRecipes
            | Self::CubeTransmute
            | Self::CubeSave
            | Self::RemoveByUidPred
            | Self::TalentByKey
            | Self::LifeSkillByKey => Some(M14SingletonKey::SaveSystem),
            Self::InventoryHasUid => Some(M14SingletonKey::Inventory),
            Self::AuctionListFetch | Self::AuctionUpload => Some(M14SingletonKey::CloudClient),
            Self::TalentInvested | Self::TalentCanAdd | Self::TalentAdd => {
                Some(M14SingletonKey::TalentBook)
            }
            Self::LifeSkillLevel
            | Self::LifeSkillNextCost
            | Self::LifeSkillLearn
            | Self::LifeSkillCanLearn => Some(M14SingletonKey::LifeSkillBook),
            Self::ItemByUid | Self::CloudRequestsPending | Self::AuctionTradable => None,
        }
    }

    /// 预期参数表（`"*"` 表示泛型委托引用参数，另由结构前缀约束）。
    pub fn expected_params(self) -> &'static [&'static str] {
        match self {
            Self::ItemByUid => &[S],
            Self::CloudRequestsPending | Self::CubeRecipes => &[],
            Self::CubeTransmute => &[S_ARR, ANY_REF],
            Self::CubeSave => &[B],
            Self::RemoveByUidPred | Self::AuctionListFetch => &[ANY_REF],
            Self::InventoryHasUid | Self::TalentByKey | Self::LifeSkillByKey => &[S],
            Self::AuctionTradable => &["ItemData", S],
            Self::AuctionUpload => &[S, S, ANY_REF],
            Self::TalentInvested | Self::TalentCanAdd | Self::TalentAdd => &["TalentData"],
            Self::LifeSkillLevel
            | Self::LifeSkillNextCost
            | Self::LifeSkillLearn
            | Self::LifeSkillCanLearn => &["LifeSkillNodeData"],
        }
    }

    /// 预期返回类型全名。
    pub fn expected_returns(self) -> &'static str {
        match self {
            Self::ItemByUid => "GeneratedItemData",
            Self::CloudRequestsPending
            | Self::InventoryHasUid
            | Self::AuctionTradable
            | Self::TalentCanAdd
            | Self::LifeSkillLearn
            | Self::LifeSkillCanLearn => B,
            Self::CubeRecipes => "CubeRecipe[]",
            Self::CubeTransmute
            | Self::CubeSave
            | Self::AuctionListFetch
            | Self::AuctionUpload
            | Self::TalentAdd => V,
            Self::RemoveByUidPred
            | Self::TalentInvested
            | Self::LifeSkillLevel
            | Self::LifeSkillNextCost => I,
            Self::TalentByKey => "TalentData",
            Self::LifeSkillByKey => "LifeSkillNodeData",
        }
    }
}

/// M14 单例键（8 项，含仅主城校验所需的 `area_manager`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum M14SingletonKey {
    /// `game_manager`（`GameManager`）。
    GameManager,
    /// `save_system`（`SaveSystem`）。
    SaveSystem,
    /// `inventory`（`Inventory`）。
    Inventory,
    /// `area_manager`（`GameAreaManager`）。
    AreaManager,
    /// `cloud_client`（`CloudClient`）。
    CloudClient,
    /// `talent_book`（`PlayerTalentBook`）。
    TalentBook,
    /// `life_skill_book`（`PlayerLifeSkillBook`）。
    LifeSkillBook,
    /// `merchant_ui`（`MerchantUI`）。
    MerchantUi,
}

impl M14SingletonKey {
    /// 全部 8 个单例键。
    pub const ALL: [M14SingletonKey; 8] = [
        Self::GameManager,
        Self::SaveSystem,
        Self::Inventory,
        Self::AreaManager,
        Self::CloudClient,
        Self::TalentBook,
        Self::LifeSkillBook,
        Self::MerchantUi,
    ];

    /// JSON 键名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GameManager => "game_manager",
            Self::SaveSystem => "save_system",
            Self::Inventory => "inventory",
            Self::AreaManager => "area_manager",
            Self::CloudClient => "cloud_client",
            Self::TalentBook => "talent_book",
            Self::LifeSkillBook => "life_skill_book",
            Self::MerchantUi => "merchant_ui",
        }
    }

    /// 固定类名。
    pub fn class_name(self) -> &'static str {
        match self {
            Self::GameManager => "GameManager",
            Self::SaveSystem => "SaveSystem",
            Self::Inventory => "Inventory",
            Self::AreaManager => "GameAreaManager",
            Self::CloudClient => "CloudClient",
            Self::TalentBook => "PlayerTalentBook",
            Self::LifeSkillBook => "PlayerLifeSkillBook",
            Self::MerchantUi => "MerchantUI",
        }
    }

    /// 从文本解析。
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// M14 字段规格：键名、固定声明类名、可选的精确 `value_type` 期望（`None` 表示由非空与运行时类型核对保证）。
#[derive(Debug, Clone, Copy)]
pub struct M14FieldSpec {
    /// 字段键文本。
    pub key: &'static str,
    /// 声明类名。
    pub class_name: &'static str,
    /// 期望的字段运行时类型全名（部分复用 M13 的枚举字段由运行期句柄核对）。
    pub value_type: Option<&'static str>,
}

const NEW_FIELD_SPECS: [M14FieldSpec; 41] = [
    M14FieldSpec {
        key: "gen_instance_id",
        class_name: "GeneratedItemData",
        value_type: Some(S),
    },
    M14FieldSpec {
        key: "gen_upgrade_level",
        class_name: "GeneratedItemData",
        value_type: Some(I),
    },
    M14FieldSpec {
        key: "gen_upgrade_attempts",
        class_name: "GeneratedItemData",
        value_type: Some(I),
    },
    M14FieldSpec {
        key: "gen_socket_count",
        class_name: "GeneratedItemData",
        value_type: Some(I),
    },
    M14FieldSpec {
        key: "cube_from",
        class_name: "CubeRecipe",
        value_type: Some(S),
    },
    M14FieldSpec {
        key: "cube_to",
        class_name: "CubeRecipe",
        value_type: Some(S),
    },
    M14FieldSpec {
        key: "cube_chance",
        class_name: "CubeRecipe",
        value_type: Some("System.Single"),
    },
    M14FieldSpec {
        key: "cube_count",
        class_name: "CubeRecipe",
        value_type: Some(I),
    },
    M14FieldSpec {
        key: "cube_gold_cost",
        class_name: "CubeRecipe",
        value_type: Some(I),
    },
    M14FieldSpec {
        key: "cube_min_item_level",
        class_name: "CubeRecipe",
        value_type: Some(I),
    },
    M14FieldSpec {
        key: "cres_upgraded",
        class_name: "CubeResult",
        value_type: Some(B),
    },
    M14FieldSpec {
        key: "cres_gold_cost",
        class_name: "CubeResult",
        value_type: Some(I),
    },
    M14FieldSpec {
        key: "cres_output_uid",
        class_name: "CubeResult",
        value_type: Some(S),
    },
    M14FieldSpec {
        key: "cres_output_item",
        class_name: "CubeResult",
        value_type: Some(S),
    },
    M14FieldSpec {
        key: "tal_max_points",
        class_name: "TalentData",
        value_type: Some(I),
    },
    M14FieldSpec {
        key: "tal_level_req",
        class_name: "TalentData",
        value_type: Some(I),
    },
    M14FieldSpec {
        key: "tal_prereq",
        class_name: "TalentData",
        value_type: Some("TalentData"),
    },
    M14FieldSpec {
        key: "tal_demo",
        class_name: "TalentData",
        value_type: Some(B),
    },
    M14FieldSpec {
        key: "tal_remaining",
        class_name: "PlayerTalentBook",
        value_type: Some(I),
    },
    M14FieldSpec {
        key: "ls_max_level",
        class_name: "LifeSkillNodeData",
        value_type: Some(I),
    },
    M14FieldSpec {
        key: "ls_prereq",
        class_name: "LifeSkillNodeData",
        value_type: Some("LifeSkillNodeData"),
    },
    M14FieldSpec {
        key: "gs_gamble_stock",
        class_name: "SaveSystem",
        value_type: Some("GambleSlotStock[]"),
    },
    M14FieldSpec {
        key: "gst_slot",
        class_name: "GambleSlotStock",
        value_type: Some(S),
    },
    M14FieldSpec {
        key: "gst_level",
        class_name: "GambleSlotStock",
        value_type: Some(I),
    },
    M14FieldSpec {
        key: "gst_items",
        class_name: "GambleSlotStock",
        value_type: Some("GambleStockItem[]"),
    },
    M14FieldSpec {
        key: "gsi_base_item",
        class_name: "GambleStockItem",
        value_type: Some(S),
    },
    M14FieldSpec {
        key: "gsi_slot",
        class_name: "GambleStockItem",
        value_type: Some(S),
    },
    M14FieldSpec {
        key: "gsi_rarity",
        class_name: "GambleStockItem",
        value_type: Some(S),
    },
    M14FieldSpec {
        key: "gsi_price",
        class_name: "GambleStockItem",
        value_type: Some(I),
    },
    M14FieldSpec {
        key: "gsi_item_level",
        class_name: "GambleStockItem",
        value_type: Some(I),
    },
    M14FieldSpec {
        key: "aui_enabled",
        class_name: "AuctionListResponse",
        value_type: Some(B),
    },
    M14FieldSpec {
        key: "aui_listings",
        class_name: "AuctionListResponse",
        value_type: Some("AuctionListing[]"),
    },
    M14FieldSpec {
        key: "al_instance_id",
        class_name: "LedgerEntry",
        value_type: Some(S),
    },
    M14FieldSpec {
        key: "al_base_item",
        class_name: "LedgerEntry",
        value_type: Some(S),
    },
    M14FieldSpec {
        key: "al_rarity",
        class_name: "LedgerEntry",
        value_type: Some(S),
    },
    M14FieldSpec {
        key: "al_cancel_in",
        class_name: "AuctionListing",
        value_type: Some(I),
    },
    M14FieldSpec {
        key: "al_pending",
        class_name: "AuctionListing",
        value_type: Some(B),
    },
    M14FieldSpec {
        key: "al_received",
        class_name: "AuctionListing",
        value_type: Some(B),
    },
    M14FieldSpec {
        key: "aer_error",
        class_name: "AuctionErrorResponse",
        value_type: Some(S),
    },
    M14FieldSpec {
        key: "aer_cancel_in",
        class_name: "AuctionErrorResponse",
        value_type: Some(I),
    },
    M14FieldSpec {
        key: "acr_mail_unclaimed",
        class_name: "AuctionActionResponse",
        value_type: Some(I),
    },
];

const REUSED_FIELD_KEYS: [FieldKey; 10] = [
    FieldKey::GmGameState,
    FieldKey::GmSceneBusy,
    FieldKey::AreaGameArea,
    FieldKey::InventorySlots,
    FieldKey::InvSlotItem,
    FieldKey::InvSlotUid,
    FieldKey::InvSlotLocked,
    FieldKey::ItemType,
    FieldKey::ItemRarity,
    FieldKey::SaveCharacterMode,
];

/// 返回全部 51 个 M14 字段规格（10 个复用 + 41 个新增）。
pub fn m14_field_specs() -> Vec<M14FieldSpec> {
    let mut out = Vec::with_capacity(51);
    for fk in REUSED_FIELD_KEYS {
        out.push(M14FieldSpec {
            key: fk.as_str(),
            class_name: fk.expected_class_name().unwrap_or(""),
            value_type: None,
        });
    }
    out.extend_from_slice(&NEW_FIELD_SPECS);
    out
}

/// M14 常量（3 项非负整数）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct M14Constants {
    /// `GameState.Playing`。
    pub game_state_playing: i32,
    /// `GameArea.Town`。
    pub game_area_town: i32,
    /// `CharacterMode` 在线枚举值。
    pub character_mode_online: i32,
}

impl M14Constants {
    /// 全部值数组。
    pub fn values(&self) -> [i32; 3] {
        [
            self.game_state_playing,
            self.game_area_town,
            self.character_mode_online,
        ]
    }
}

/// `actions.json` 的可选 `m14` 段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct M14Actions {
    /// 19 个方法条目（每个 `M14MethodKey` 各一次）。
    pub methods: Vec<ExecutorEntry>,
    /// 8 个单例描述。
    pub singletons: Vec<ManagedSingleton>,
    /// 51 个字段描述（全部实例字段）。
    pub fields: Vec<ManagedFieldRead>,
    /// 3 个枚举常量。
    pub constants: M14Constants,
    /// 只读规则（必填 `save_busy`）。
    pub reads: Reads,
}

impl M14Actions {
    /// 按逻辑键查方法条目。
    pub fn method_entry(&self, key: M14MethodKey) -> Option<&ExecutorEntry> {
        self.methods
            .iter()
            .find(|e| M14MethodKey::parse(&e.key) == Some(key))
    }

    /// 按单例键查单例描述。
    pub fn singleton(&self, key: M14SingletonKey) -> Option<&ManagedSingleton> {
        self.singletons.iter().find(|s| s.key == key.as_str())
    }

    /// 按字段键文本查字段描述。
    pub fn field(&self, key: &str) -> Option<&ManagedFieldRead> {
        self.fields.iter().find(|f| f.key == key)
    }

    /// 离线完整校验。
    pub fn validate(&self) -> Result<(), ActionsError> {
        validate_m14(self)
    }
}

fn m_err(field: impl Into<String>, message: impl Into<String>) -> ActionsError {
    ActionsError::Managed {
        field: field.into(),
        message: message.into(),
    }
}

fn check_str(path: &str, value: &str, required: bool) -> Result<(), ActionsError> {
    match str_problem(value, required) {
        Some(m) => Err(m_err(path.to_owned(), m)),
        None => Ok(()),
    }
}

fn check_class(path: &str, c: &ClassRef) -> Result<(), ActionsError> {
    check_str(&format!("{path}.image"), &c.image, true)?;
    check_str(&format!("{path}.namespace"), &c.namespace, false)?;
    check_str(&format!("{path}.name"), &c.name, true)
}

/// 校验 M14 方法的参数列表（支持 `*` 委托占位与具体泛型前缀约束）。
pub fn validate_m14_method_sig(
    entry: &ExecutorEntry,
    key: M14MethodKey,
) -> Result<(), ActionsError> {
    let base = format!("m14.methods[{}]", key.as_str());
    let want_params = key.expected_params();
    let got: Vec<&str> = entry.method.params.iter().map(String::as_str).collect();
    let basic_ok = got.len() == want_params.len()
        && got
            .iter()
            .zip(want_params.iter())
            .all(|(g, w)| *w == ANY_REF || g == w);
    let extra_ok = match key {
        M14MethodKey::CubeTransmute => {
            got.len() == 2 && got[1].starts_with("System.Action<") && got[1].contains("CubeResult")
        }
        M14MethodKey::RemoveByUidPred => {
            got.len() == 1
                && got[0].starts_with("System.Func<")
                && got[0].contains("System.Boolean")
        }
        M14MethodKey::AuctionListFetch => {
            got.len() == 1
                && got[0].starts_with("System.Action<")
                && got[0].contains("AuctionListResponse")
        }
        M14MethodKey::AuctionUpload => {
            got.len() == 3
                && got[2].starts_with("System.Action<")
                && got[2].contains("AuctionErrorResponse")
        }
        _ => true,
    };
    if !basic_ok || !extra_ok {
        return Err(m_err(
            format!("{base}.method.params"),
            format!("key {} 参数类型不匹配 {:?}", key.as_str(), got),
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

/// 离线完整校验 `M14Actions`。
pub fn validate_m14(m: &M14Actions) -> Result<(), ActionsError> {
    m.reads
        .validate()
        .map_err(|e| m_err(format!("m14.{}", e.field()), e.to_string()))?;

    if m.methods.len() != M14MethodKey::ALL.len() {
        return Err(m_err(
            "m14.methods",
            format!(
                "必须恰好 {} 个方法，实际 {}",
                M14MethodKey::ALL.len(),
                m.methods.len()
            ),
        ));
    }
    let mut seen_methods = HashSet::new();
    for (i, entry) in m.methods.iter().enumerate() {
        let path = format!("m14.methods[{i}]");
        let Some(key) = M14MethodKey::parse(&entry.key) else {
            return Err(m_err(format!("{path}.key"), "不是已知的 M14 方法逻辑名"));
        };
        if !seen_methods.insert(key) {
            return Err(m_err(format!("{path}.key"), format!("{} 重复", entry.key)));
        }
        check_class(&format!("{path}.class"), &entry.class)?;
        if let Some(want_cls) = key.expected_class_name()
            && entry.class.name != want_cls
        {
            return Err(m_err(
                format!("{path}.class.name"),
                format!(
                    "key {0} 声明类须为 {want_cls}，实际 {1}",
                    key.as_str(),
                    entry.class.name
                ),
            ));
        }
        if entry.method.token == 0 {
            return Err(m_err(format!("{path}.method.token"), "不能为 0"));
        }
        for p in &entry.method.params {
            check_str(&format!("{path}.method.params"), p, true)?;
        }
        check_str(
            &format!("{path}.method.returns"),
            &entry.method.returns,
            true,
        )?;
        if entry.rva == 0 {
            return Err(m_err(format!("{path}.rva"), "不能为 0"));
        }
        if entry.code_sha256_16.len() != 32
            || !entry
                .code_sha256_16
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(m_err(
                format!("{path}.code_sha256_16"),
                "必须是 32 个小写十六进制字符",
            ));
        }
        if !entry.args.is_empty() {
            return Err(m_err(
                format!("{path}.args"),
                "M14 方法条目 args 必须为空数组",
            ));
        }
        match key.mode() {
            ManagedMethodMode::Static => {
                if !entry.method.is_static || entry.receiver.is_some() {
                    return Err(m_err(
                        format!("{path}.method.static"),
                        "静态方法必须 is_static=true 且 receiver=null",
                    ));
                }
            }
            ManagedMethodMode::Singleton => {
                if entry.method.is_static {
                    return Err(m_err(
                        format!("{path}.method.static"),
                        "单例方法必须是实例方法",
                    ));
                }
                let Some(r) = &entry.receiver else {
                    return Err(m_err(format!("{path}.receiver"), "单例方法必须有 receiver"));
                };
                check_class(&format!("{path}.receiver.class"), &r.class)?;
                check_str(
                    &format!("{path}.receiver.static_field"),
                    &r.static_field,
                    true,
                )?;
                if r.class != entry.class {
                    return Err(m_err(
                        format!("{path}.receiver.class"),
                        "receiver.class 必须与 entry.class 一致",
                    ));
                }
            }
            ManagedMethodMode::Dynamic => {
                return Err(m_err(format!("{path}.key"), "M14 不支持 Dynamic 模式条目"));
            }
        }
        validate_m14_method_sig(entry, key)?;
    }

    if m.singletons.len() != M14SingletonKey::ALL.len() {
        return Err(m_err(
            "m14.singletons",
            format!(
                "必须恰好 {} 个单例，实际 {}",
                M14SingletonKey::ALL.len(),
                m.singletons.len()
            ),
        ));
    }
    let mut seen_s = HashSet::new();
    for (i, s) in m.singletons.iter().enumerate() {
        let path = format!("m14.singletons[{i}]");
        let Some(key) = M14SingletonKey::parse(&s.key) else {
            return Err(m_err(format!("{path}.key"), "不是已知的 M14 单例键"));
        };
        if !seen_s.insert(key) {
            return Err(m_err(format!("{path}.key"), format!("{} 重复", s.key)));
        }
        check_class(&format!("{path}.class"), &s.class)?;
        check_str(&format!("{path}.static_field"), &s.static_field, true)?;
        if s.class.name != key.class_name() {
            return Err(m_err(
                format!("{path}.class.name"),
                format!(
                    "单例 {} 的类须为 {}，实际 {}",
                    key.as_str(),
                    key.class_name(),
                    s.class.name
                ),
            ));
        }
    }
    for entry in &m.methods {
        if let Some(sk) = M14MethodKey::parse(&entry.key).and_then(M14MethodKey::singleton_key)
            && let Some(singleton) = m.singleton(sk)
            && let Some(r) = &entry.receiver
            && (r.static_field != singleton.static_field || r.class != singleton.class)
        {
            return Err(m_err(
                format!("m14.methods[{}].receiver", entry.key),
                format!("receiver 必须与单例 {} 一致", sk.as_str()),
            ));
        }
    }

    let specs = m14_field_specs();
    if m.fields.len() != specs.len() {
        return Err(m_err(
            "m14.fields",
            format!("必须恰好 {} 个字段，实际 {}", specs.len(), m.fields.len()),
        ));
    }
    let mut seen_f = HashSet::new();
    for (i, f) in m.fields.iter().enumerate() {
        let path = format!("m14.fields[{i}]");
        let Some(spec) = specs.iter().find(|s| s.key == f.key) else {
            return Err(m_err(
                format!("{path}.key"),
                format!("未知字段键 {}", f.key),
            ));
        };
        if !seen_f.insert(f.key.as_str()) {
            return Err(m_err(format!("{path}.key"), format!("{} 重复", f.key)));
        }
        check_class(&format!("{path}.class"), &f.class)?;
        if f.class.name != spec.class_name {
            return Err(m_err(
                format!("{path}.class.name"),
                format!(
                    "字段 {} 声明类须为 {}，实际 {}",
                    f.key, spec.class_name, f.class.name
                ),
            ));
        }
        if f.is_static || f.field_offset == 0 || f.field_offset >= MAX_FIELD_OFFSET {
            return Err(m_err(
                format!("{path}.field_offset"),
                "M14 字段必须为非静态且偏移在 1..65536 内",
            ));
        }
        check_str(&format!("{path}.value_type"), &f.value_type, true)?;
        if let Some(want) = spec.value_type
            && f.value_type != want
        {
            return Err(m_err(
                format!("{path}.value_type"),
                format!("字段 {} 类型须为 {want}，实际 {}", f.key, f.value_type),
            ));
        }
    }

    for v in m.constants.values() {
        if !(0..1_000_000).contains(&v) {
            return Err(m_err(
                "m14.constants",
                format!("常量 {v} 超出 0..1_000_000 范围"),
            ));
        }
    }
    Ok(())
}

/// `ArmM14` 命令载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct M14ArmPayload {
    /// 适配包标识。
    pub adapter_id: String,
    /// `GameAssembly.dll` 字节数。
    pub assembly_size: u64,
    /// `GameAssembly.dll` 修改时间（Unix 秒）。
    pub assembly_mtime_unix: i64,
    /// M14 白名单数据。
    pub m14: M14Actions,
}

impl M14ArmPayload {
    /// 从已校验的 `ActionsFile` 构造。
    pub fn from_actions(
        adapter_id: &str,
        assembly_size: u64,
        assembly_mtime_unix: i64,
        actions: &ActionsFile,
    ) -> Result<Self, ProtoError> {
        actions.validate()?;
        let m14 = actions.m14.clone().ok_or(ProtoError::MissingM14Actions)?;
        let payload = Self {
            adapter_id: adapter_id.to_owned(),
            assembly_size,
            assembly_mtime_unix,
            m14,
        };
        payload.validate()?;
        Ok(payload)
    }

    /// 校验标识、DLL 指纹与 `M14Actions`。
    pub fn validate(&self) -> Result<(), ProtoError> {
        validate_adapter_id(&self.adapter_id)?;
        if self.assembly_size == 0 {
            return Err(ProtoError::InvalidAssemblySize);
        }
        self.m14.validate()?;
        Ok(())
    }

    /// 编码为紧凑 JSON。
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

    /// 从 JSON 解码并校验。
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
