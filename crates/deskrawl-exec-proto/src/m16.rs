//! M16 白名单模型与离线校验（`docs/m16-spec.md`）。
//!
//! 与 M13 `managed`、M14 `m14` 段相互独立：`M16Actions` 固定 7 方法、3 单例、14 字段与 3 常量，
//! 组件用独立状态槽 `m16` 管理（`ArmM16` 原子替换，`Unload`/panic 清空）。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::actions::{
    ActionsFile, ClassRef, ExecutorEntry, MAX_FIELD_OFFSET, Reads, TYPE_BOOLEAN, TYPE_INT32,
    TYPE_VOID, str_problem, validate_adapter_id,
};
use crate::layout::PAYLOAD_MAX_JSON;
use crate::managed::{ManagedFieldRead, ManagedMethodMode, ManagedSingleton};
use crate::{ActionsError, ProtoError};

const S: &str = "System.String";
const I: &str = TYPE_INT32;
const B: &str = TYPE_BOOLEAN;

/// M16 白名单方法逻辑键（7 项）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum M16MethodKey {
    /// 可制作纯检查 `fb::die(RecipeData)->Boolean`（`Static`）。
    CraftCanCraft,
    /// 制作执行 `fb::dij(RecipeData,Int32)->Boolean`（`Static`）。
    CraftExecute,
    /// 技能字典按 key 取 `AbilityData`（`Singleton` ability_book）。
    AbilityByKey,
    /// 技能是否已学习（`Singleton` ability_book）。
    AbilityIsLearned,
    /// 技能已学习等级（`Singleton` ability_book）。
    AbilityLevel,
    /// 按槽位索引读当前装备技能 `bgs`（`Dynamic` PlayerAbilityController）。
    AbilitySlotGet,
    /// 标准技能槽装配入口 `bgx`（`Dynamic` PlayerAbilityController，校验标签相容）。
    AbilitySlotEquip,
    /// 商人单价纯计算 `hzw`（`Singleton` merchant_ui）。
    MerchantUnitPrice,
    /// 商人单件购买执行 `iae`（`Singleton` merchant_ui，固定 `count=1` 调用）。
    MerchantBuyExecute,
    /// 原生开店入口 `Show`（`Singleton` `merchant_ui`，`(String, ItemData[], ItemData)->Void`），用于同步 `qtx` 货币上下文。
    MerchantShow,
    /// 当前货币余额查询 `hzz`（`Singleton` `merchant_ui`，`()->Int32`，按 `qtx` 自动取材料或金币）。
    MerchantBalance,
}

impl M16MethodKey {
    /// 全部逻辑键（11 项）。
    pub const ALL: [M16MethodKey; 11] = [
        Self::CraftCanCraft,
        Self::CraftExecute,
        Self::AbilityByKey,
        Self::AbilityIsLearned,
        Self::AbilityLevel,
        Self::AbilitySlotGet,
        Self::AbilitySlotEquip,
        Self::MerchantUnitPrice,
        Self::MerchantBuyExecute,
        Self::MerchantShow,
        Self::MerchantBalance,
    ];

    /// JSON 中的 snake_case 键名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CraftCanCraft => "craft_can_craft",
            Self::CraftExecute => "craft_execute",
            Self::AbilityByKey => "ability_by_key",
            Self::AbilityIsLearned => "ability_is_learned",
            Self::AbilityLevel => "ability_level",
            Self::AbilitySlotGet => "ability_slot_get",
            Self::AbilitySlotEquip => "ability_slot_equip",
            Self::MerchantUnitPrice => "merchant_unit_price",
            Self::MerchantBuyExecute => "merchant_buy_execute",
            Self::MerchantShow => "merchant_show",
            Self::MerchantBalance => "merchant_balance",
        }
    }

    /// 从文本解析。
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// 接收者模式。
    pub fn mode(self) -> ManagedMethodMode {
        use ManagedMethodMode::{Dynamic, Singleton, Static};
        match self {
            Self::CraftCanCraft | Self::CraftExecute | Self::MerchantUnitPrice => Static,
            Self::AbilitySlotGet | Self::AbilitySlotEquip => Dynamic,
            _ => Singleton,
        }
    }

    /// 固定声明类名（`craft_*` 宿主类名为混淆名，故为 `None`，由两键同类约束保证）。
    pub fn expected_class_name(self) -> Option<&'static str> {
        match self.mode() {
            ManagedMethodMode::Singleton => self.singleton_key().map(|sk| sk.class_name()),
            ManagedMethodMode::Dynamic => Some("PlayerAbilityController"),
            ManagedMethodMode::Static if self == M16MethodKey::MerchantUnitPrice => {
                Some(M16SingletonKey::MerchantUi.class_name())
            }
            ManagedMethodMode::Static => None,
        }
    }

    /// 预期使用的单例键（仅 `Singleton` 模式）。
    pub fn singleton_key(self) -> Option<M16SingletonKey> {
        match self {
            Self::AbilityByKey | Self::AbilityIsLearned | Self::AbilityLevel => {
                Some(M16SingletonKey::AbilityBook)
            }
            Self::MerchantBuyExecute | Self::MerchantShow | Self::MerchantBalance => {
                Some(M16SingletonKey::MerchantUi)
            }
            _ => None,
        }
    }

    /// 预期参数类型全名列表。
    pub fn expected_params(self) -> &'static [&'static str] {
        match self {
            Self::CraftCanCraft => &["RecipeData"],
            Self::CraftExecute => &["RecipeData", I],
            Self::AbilityByKey => &[S],
            Self::AbilityIsLearned | Self::AbilityLevel => &["AbilityData"],
            Self::AbilitySlotGet => &[I],
            Self::AbilitySlotEquip => &[I, "AbilityData"],
            Self::MerchantUnitPrice => &["ItemData"],
            Self::MerchantBuyExecute => &["ItemData", I],
            Self::MerchantShow => &[S, "ItemData[]", "ItemData"],
            Self::MerchantBalance => &[],
        }
    }

    /// 预期返回类型全名。
    pub fn expected_returns(self) -> &'static str {
        match self {
            Self::CraftCanCraft | Self::AbilityIsLearned | Self::AbilitySlotEquip => B,
            Self::CraftExecute => B,
            Self::AbilityByKey | Self::AbilitySlotGet => "AbilityData",
            Self::AbilityLevel | Self::MerchantUnitPrice => I,
            Self::MerchantBuyExecute | Self::MerchantShow => TYPE_VOID,
            Self::MerchantBalance => I,
        }
    }
}

/// M16 单例键（3 项）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum M16SingletonKey {
    /// `ability_book`（`PlayerAbilityBook`）。
    AbilityBook,
    /// `save_system`（`SaveSystem`）。
    SaveSystem,
    /// `area_manager`（`GameAreaManager`）。
    AreaManager,
    /// `merchant_ui`（`MerchantUI`）。
    MerchantUi,
    /// `inventory`（`Inventory`，背包与材料计数单例）。
    Inventory,
}

impl M16SingletonKey {
    /// 全部 5 个单例键。
    pub const ALL: [M16SingletonKey; 5] = [
        Self::AbilityBook,
        Self::SaveSystem,
        Self::AreaManager,
        Self::MerchantUi,
        Self::Inventory,
    ];

    /// JSON 键名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AbilityBook => "ability_book",
            Self::SaveSystem => "save_system",
            Self::AreaManager => "area_manager",
            Self::MerchantUi => "merchant_ui",
            Self::Inventory => "inventory",
        }
    }

    /// 从文本解析。
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// 声明类名。
    pub fn class_name(self) -> &'static str {
        match self {
            Self::AbilityBook => "PlayerAbilityBook",
            Self::SaveSystem => "SaveSystem",
            Self::AreaManager => "GameAreaManager",
            Self::MerchantUi => "MerchantUI",
            Self::Inventory => "Inventory",
        }
    }
}

/// M16 字段规格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct M16FieldSpec {
    /// 字段逻辑键。
    pub key: &'static str,
    /// 声明类名（`craft` 材料字段的宿主 `CraftingIngredient` 固定未混淆）。
    pub class_name: &'static str,
    /// 期望字段类型全名（`None` 表示由生成期记录运行时名）。
    pub value_type: Option<&'static str>,
}

const M16_FIELD_SPECS: [M16FieldSpec; 18] = [
    M16FieldSpec {
        key: "recipe_ingredients",
        class_name: "RecipeData",
        value_type: None,
    },
    M16FieldSpec {
        key: "recipe_output_item",
        class_name: "RecipeData",
        value_type: Some("ItemData"),
    },
    M16FieldSpec {
        key: "recipe_output_qty",
        class_name: "RecipeData",
        value_type: Some(I),
    },
    M16FieldSpec {
        key: "recipe_gold_cost",
        class_name: "RecipeData",
        value_type: Some(I),
    },
    M16FieldSpec {
        key: "ing_item",
        class_name: "CraftingIngredient",
        value_type: Some("ItemData"),
    },
    M16FieldSpec {
        key: "ing_amount",
        class_name: "CraftingIngredient",
        value_type: Some(I),
    },
    M16FieldSpec {
        key: "book_ability_dict",
        class_name: "PlayerAbilityBook",
        value_type: None,
    },
    M16FieldSpec {
        key: "book_player",
        class_name: "PlayerAbilityBook",
        value_type: Some("Player"),
    },
    M16FieldSpec {
        key: "player_ability_controller",
        class_name: "Player",
        value_type: Some("PlayerAbilityController"),
    },
    M16FieldSpec {
        key: "ability_level_req",
        class_name: "AbilityData",
        value_type: Some(I),
    },
    M16FieldSpec {
        key: "ability_name",
        class_name: "AbilityData",
        value_type: Some(S),
    },
    M16FieldSpec {
        key: "save_item_dict",
        class_name: "SaveSystem",
        value_type: None,
    },
    M16FieldSpec {
        key: "area_game_area",
        class_name: "GameAreaManager",
        value_type: None,
    },
    M16FieldSpec {
        key: "save_character_mode",
        class_name: "SaveSystem",
        value_type: None,
    },
    M16FieldSpec {
        key: "mui_currency_item",
        class_name: "MerchantUI",
        value_type: Some("ItemData"),
    },
    M16FieldSpec {
        key: "inv_material_dict",
        class_name: "Inventory",
        value_type: None,
    },
    M16FieldSpec {
        key: "di_merchant_stock",
        class_name: "DialogueInteractable",
        value_type: Some("ItemData[]"),
    },
    M16FieldSpec {
        key: "di_merchant_currency",
        class_name: "DialogueInteractable",
        value_type: Some("ItemData"),
    },
];

/// 全部 14 个字段规格。
pub fn m16_field_specs() -> Vec<M16FieldSpec> {
    M16_FIELD_SPECS.to_vec()
}

/// M16 常量（3 项非负整数）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct M16Constants {
    /// `GameState.Playing`。
    pub game_state_playing: i32,
    /// `GameArea.Town`。
    pub game_area_town: i32,
    /// `CharacterMode` 在线枚举值。
    pub character_mode_online: i32,
}

impl M16Constants {
    /// 全部值数组。
    pub fn values(&self) -> [i32; 3] {
        [
            self.game_state_playing,
            self.game_area_town,
            self.character_mode_online,
        ]
    }
}

/// `actions.json` 的可选 `m16` 段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct M16Actions {
    /// 7 个方法条目。
    pub methods: Vec<ExecutorEntry>,
    /// 3 个单例描述。
    pub singletons: Vec<ManagedSingleton>,
    /// 14 个字段描述（全部实例字段）。
    pub fields: Vec<ManagedFieldRead>,
    /// 3 个枚举常量。
    pub constants: M16Constants,
    /// 只读规则（必填 `save_busy`）。
    pub reads: Reads,
}

impl M16Actions {
    /// 按逻辑键查方法条目。
    pub fn method_entry(&self, key: M16MethodKey) -> Option<&ExecutorEntry> {
        self.methods.iter().find(|e| e.key == key.as_str())
    }

    /// 按单例键查单例描述。
    pub fn singleton(&self, key: M16SingletonKey) -> Option<&ManagedSingleton> {
        self.singletons.iter().find(|s| s.key == key.as_str())
    }

    /// 按字段键文本查字段描述。
    pub fn field(&self, key: &str) -> Option<&ManagedFieldRead> {
        self.fields.iter().find(|f| f.key == key)
    }

    /// 离线完整校验。
    pub fn validate(&self) -> Result<(), ActionsError> {
        validate_m16(self)
    }
}

fn m_err(field: impl Into<String>, message: impl Into<String>) -> ActionsError {
    ActionsError::Managed {
        field: field.into(),
        message: message.into(),
    }
}

fn check_str(path: &str, value: &str, required: bool) -> Result<(), ActionsError> {
    if let Some(msg) = str_problem(value, required) {
        return Err(m_err(path, msg));
    }
    Ok(())
}

fn check_class(path: &str, c: &ClassRef) -> Result<(), ActionsError> {
    check_str(&format!("{path}.image"), &c.image, true)?;
    check_str(&format!("{path}.namespace"), &c.namespace, false)?;
    check_str(&format!("{path}.name"), &c.name, true)
}

fn validate_m16_method_sig(entry: &ExecutorEntry, key: M16MethodKey) -> Result<(), ActionsError> {
    let base = format!("m16.methods[{}]", key.as_str());
    if entry.method.params.len() != key.expected_params().len() {
        return Err(m_err(
            format!("{base}.method.params"),
            "参数个数与固定签名不符",
        ));
    }
    for (i, (got, want)) in entry
        .method
        .params
        .iter()
        .zip(key.expected_params().iter())
        .enumerate()
    {
        if got != want {
            return Err(m_err(
                format!("{base}.method.params[{i}]"),
                format!("参数类型须为 {want}，实际 {got}"),
            ));
        }
    }
    if entry.method.returns != key.expected_returns() {
        return Err(m_err(
            format!("{base}.method.returns"),
            format!(
                "返回类型须为 {}，实际 {}",
                key.expected_returns(),
                entry.method.returns
            ),
        ));
    }
    Ok(())
}

/// 离线校验 `M16Actions`。
pub fn validate_m16(m: &M16Actions) -> Result<(), ActionsError> {
    m.reads
        .validate()
        .map_err(|e| m_err(format!("m16.{}", e.field()), e.to_string()))?;

    if m.methods.len() != M16MethodKey::ALL.len() {
        return Err(m_err(
            "m16.methods",
            format!(
                "必须恰好 {} 个方法，实际 {}",
                M16MethodKey::ALL.len(),
                m.methods.len()
            ),
        ));
    }
    let mut seen_methods = HashSet::new();
    let mut craft_class: Option<&ClassRef> = None;
    for (i, entry) in m.methods.iter().enumerate() {
        let path = format!("m16.methods[{i}]");
        let Some(key) = M16MethodKey::parse(&entry.key) else {
            return Err(m_err(format!("{path}.key"), "不是已知的 M16 方法逻辑名"));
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
                    "key {} 声明类须为 {want_cls}，实际 {}",
                    key.as_str(),
                    entry.class.name
                ),
            ));
        }
        if matches!(
            key,
            M16MethodKey::CraftCanCraft | M16MethodKey::CraftExecute
        ) {
            if let Some(prev) = craft_class {
                if prev != &entry.class {
                    return Err(m_err(
                        format!("{path}.class"),
                        "craft_can_craft 与 craft_execute 必须属于同一个静态制作服务类",
                    ));
                }
            } else {
                craft_class = Some(&entry.class);
            }
        }
        if entry.method.token == 0 || entry.rva == 0 {
            return Err(m_err(
                format!("{path}.method.token"),
                "token 与 rva 不能为 0",
            ));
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
                "M16 方法条目 args 必须为空数组",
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
                if entry.method.is_static || entry.receiver.is_some() {
                    return Err(m_err(
                        format!("{path}.receiver"),
                        "Dynamic 方法必须是实例方法且 receiver=null",
                    ));
                }
            }
        }
        validate_m16_method_sig(entry, key)?;
    }

    if m.singletons.len() != M16SingletonKey::ALL.len() {
        return Err(m_err(
            "m16.singletons",
            format!(
                "必须恰好 {} 个单例，实际 {}",
                M16SingletonKey::ALL.len(),
                m.singletons.len()
            ),
        ));
    }
    let mut seen_s = HashSet::new();
    for (i, s) in m.singletons.iter().enumerate() {
        let path = format!("m16.singletons[{i}]");
        let Some(key) = M16SingletonKey::parse(&s.key) else {
            return Err(m_err(format!("{path}.key"), "不是已知的 M16 单例键"));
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
        if let Some(sk) = M16MethodKey::parse(&entry.key).and_then(M16MethodKey::singleton_key)
            && let Some(singleton) = m.singleton(sk)
            && let Some(r) = &entry.receiver
            && (r.static_field != singleton.static_field || r.class != singleton.class)
        {
            return Err(m_err(
                format!("m16.methods[{}].receiver", entry.key),
                format!("receiver 必须与单例 {} 一致", sk.as_str()),
            ));
        }
    }

    let specs = m16_field_specs();
    if m.fields.len() != specs.len() {
        return Err(m_err(
            "m16.fields",
            format!("必须恰好 {} 个字段，实际 {}", specs.len(), m.fields.len()),
        ));
    }
    let mut seen_f = HashSet::new();
    for (i, f) in m.fields.iter().enumerate() {
        let path = format!("m16.fields[{i}]");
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
                "M16 字段必须为非静态且偏移在 1..65536 内",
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
        let dict_suffix = match f.key.as_str() {
            "book_ability_dict" => Some("AbilityData>"),
            "save_item_dict" => Some("ItemData>"),
            _ => None,
        };
        if let Some(suffix) = dict_suffix
            && (!f
                .value_type
                .starts_with("System.Collections.Generic.Dictionary<System.String,")
                || !f.value_type.ends_with(suffix))
        {
            return Err(m_err(
                format!("{path}.value_type"),
                format!("字段 {} 字典类型不符：{}", f.key, f.value_type),
            ));
        }
    }

    for v in m.constants.values() {
        if !(0..1_000_000).contains(&v) {
            return Err(m_err("m16.constants", "枚举常量必须在 0..1000000 内"));
        }
    }
    Ok(())
}

/// `ArmM16` 载荷（`actions.json` 的 `m16` 段 + 程序集指纹）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct M16ArmPayload {
    /// 适配包标识。
    pub adapter_id: String,
    /// `GameAssembly.dll` 字节数。
    pub assembly_size: u64,
    /// `GameAssembly.dll` 修改时间（Unix 秒）。
    pub assembly_mtime_unix: i64,
    /// M16 白名单数据。
    pub m16: M16Actions,
}

impl M16ArmPayload {
    /// 从已校验的 `ActionsFile` 构造。
    pub fn from_actions(
        adapter_id: &str,
        assembly_size: u64,
        assembly_mtime_unix: i64,
        actions: &ActionsFile,
    ) -> Result<Self, ProtoError> {
        actions.validate()?;
        let m16 = actions.m16.clone().ok_or(ProtoError::MissingM16Actions)?;
        let payload = Self {
            adapter_id: adapter_id.to_owned(),
            assembly_size,
            assembly_mtime_unix,
            m16,
        };
        payload.validate()?;
        Ok(payload)
    }

    /// 校验标识、DLL 指纹与 `M16Actions`。
    pub fn validate(&self) -> Result<(), ProtoError> {
        validate_adapter_id(&self.adapter_id)?;
        if self.assembly_size == 0 {
            return Err(ProtoError::InvalidAssemblySize);
        }
        self.m16.validate()?;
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

    /// 从共享内存载荷 JSON 解码并校验。
    pub fn decode(bytes: &[u8]) -> Result<Self, ProtoError> {
        if bytes.is_empty() || bytes.len() > PAYLOAD_MAX_JSON {
            return Err(ProtoError::PayloadTooLarge {
                len: bytes.len(),
                max: PAYLOAD_MAX_JSON,
            });
        }
        let v: Self =
            serde_json::from_slice(bytes).map_err(|e| ProtoError::PayloadJson(e.to_string()))?;
        v.validate()?;
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MethodSig;

    fn entry(key: M16MethodKey, receiver: Option<&str>) -> ExecutorEntry {
        let cls_name = key.expected_class_name().unwrap_or("fb");
        let singleton_field = "myv";
        ExecutorEntry {
            key: key.as_str().to_owned(),
            class: ClassRef {
                image: "Assembly-CSharp.dll".to_owned(),
                namespace: String::new(),
                name: cls_name.to_owned(),
            },
            method: MethodSig {
                token: 0x0600_0001,
                is_static: key.mode() == ManagedMethodMode::Static,
                params: key
                    .expected_params()
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect(),
                returns: key.expected_returns().to_owned(),
            },
            rva: 0x1234,
            code_sha256_16: "0123456789abcdef0123456789abcdef".to_owned(),
            receiver: match key.mode() {
                ManagedMethodMode::Static | ManagedMethodMode::Dynamic => None,
                ManagedMethodMode::Singleton => Some(crate::ReceiverRef {
                    class: ClassRef {
                        image: "Assembly-CSharp.dll".to_owned(),
                        namespace: String::new(),
                        name: cls_name.to_owned(),
                    },
                    static_field: receiver.unwrap_or(singleton_field).to_owned(),
                }),
            },
            args: Vec::new(),
        }
    }

    fn valid_m16() -> M16Actions {
        M16Actions {
            methods: M16MethodKey::ALL
                .into_iter()
                .map(|k| entry(k, None))
                .collect(),
            singletons: M16SingletonKey::ALL
                .into_iter()
                .map(|sk| ManagedSingleton {
                    key: sk.as_str().to_owned(),
                    class: ClassRef {
                        image: "Assembly-CSharp.dll".to_owned(),
                        namespace: String::new(),
                        name: sk.class_name().to_owned(),
                    },
                    static_field: "myv".to_owned(),
                })
                .collect(),
            fields: m16_field_specs()
                .into_iter()
                .map(|s| ManagedFieldRead {
                    key: s.key.to_owned(),
                    class: ClassRef {
                        image: "Assembly-CSharp.dll".to_owned(),
                        namespace: String::new(),
                        name: s.class_name.to_owned(),
                    },
                    field_offset: 24,
                    value_type: s
                        .value_type
                        .unwrap_or(match s.key {
                            "book_ability_dict" => {
                                "System.Collections.Generic.Dictionary<System.String,AbilityData>"
                            }
                            "save_item_dict" => {
                                "System.Collections.Generic.Dictionary<System.String,ItemData>"
                            }
                            _ => "GameArea",
                        })
                        .to_owned(),
                    is_static: false,
                })
                .collect(),
            constants: M16Constants {
                game_state_playing: 1,
                game_area_town: 1,
                character_mode_online: 1,
            },
            reads: Reads {
                save_busy: crate::SaveBusyRead {
                    class: ClassRef {
                        image: "Assembly-CSharp.dll".to_owned(),
                        namespace: String::new(),
                        name: "SaveSystem".to_owned(),
                    },
                    static_field: "ss".to_owned(),
                    field_offset: 32,
                },
            },
        }
    }

    #[test]
    fn m16_counts_and_validation() {
        let m = valid_m16();
        assert_eq!(m.methods.len(), 11);
        assert_eq!(m.singletons.len(), 5);
        assert_eq!(m.fields.len(), 18);
        m.validate().unwrap();

        // Dynamic 条目不允许带 receiver
        let mut bad = m.clone();
        let e = bad
            .methods
            .iter_mut()
            .find(|e| e.key == "ability_slot_equip")
            .unwrap();
        e.receiver = m.methods[0].receiver.clone().or_else(|| {
            Some(crate::ReceiverRef {
                class: e.class.clone(),
                static_field: "x".to_owned(),
            })
        });
        assert!(bad.validate().is_err());

        // craft 两键类必须一致
        let mut bad2 = m.clone();
        bad2.methods[1].class.name = "other".to_owned();
        assert!(bad2.validate().is_err());

        // 同单例 receiver 必须一致
        let mut bad3 = m.clone();
        bad3.methods[2].receiver.as_mut().unwrap().static_field = "other_field".to_owned();
        assert!(bad3.validate().is_err());
    }
}
