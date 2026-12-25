//! 物品目录（`docs/catalog-spec.md`）：资源名与属性常量名到各语言显示名的纯数据映射。
//!
//! 目录只用于显示，判定逻辑不读取名称。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::catalog::EnumKind;

/// 各语言的文本：语言名（本地化表的列名，原样保存）到文本；缺少或为空的语言不出现。
pub type LocalizedText = BTreeMap<String, String>;

/// 默认语言之后的回退语言列名。
pub const ENGLISH: &str = "English";

/// 物品细分类（M10a）：覆盖装备与常见非装备品类，供筛选与硬保护复用。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemCategory {
    /// 装备。
    Equipment,
    /// 随机装备 / 盲盒。
    RandomEquipment,
    /// 宝石。
    Gem,
    /// 符文。
    Rune,
    /// 宝箱。
    Chest,
    /// 缰绳（解锁随从）。
    Rein,
    /// 消耗品 / 药水。
    Consumable,
    /// 金条 / 商品。
    GoldBar,
    /// 开光石（保留变体，待结构规则唯一识别）。
    RevealStone,
    /// 鱼类。
    Fish,
    /// 合成 / 入场材料。
    Material,
    /// 其他。
    Other,
}

impl ItemCategory {
    /// 全部品类（按界面筛选推荐顺序）。
    pub const ALL: [ItemCategory; 12] = [
        ItemCategory::Equipment,
        ItemCategory::RandomEquipment,
        ItemCategory::Gem,
        ItemCategory::Rune,
        ItemCategory::Chest,
        ItemCategory::Rein,
        ItemCategory::Consumable,
        ItemCategory::GoldBar,
        ItemCategory::RevealStone,
        ItemCategory::Fish,
        ItemCategory::Material,
        ItemCategory::Other,
    ];

    /// 序列化与接口使用的标识名。
    pub fn as_str(self) -> &'static str {
        match self {
            ItemCategory::Equipment => "equipment",
            ItemCategory::RandomEquipment => "random_equipment",
            ItemCategory::Gem => "gem",
            ItemCategory::Rune => "rune",
            ItemCategory::Chest => "chest",
            ItemCategory::Rein => "rein",
            ItemCategory::Consumable => "consumable",
            ItemCategory::GoldBar => "gold_bar",
            ItemCategory::RevealStone => "reveal_stone",
            ItemCategory::Fish => "fish",
            ItemCategory::Material => "material",
            ItemCategory::Other => "other",
        }
    }

    /// 简体中文显示名。
    pub fn label(self) -> &'static str {
        match self {
            ItemCategory::Equipment => "装备",
            ItemCategory::RandomEquipment => "随机装备",
            ItemCategory::Gem => "宝石",
            ItemCategory::Rune => "符文",
            ItemCategory::Chest => "宝箱",
            ItemCategory::Rein => "缰绳",
            ItemCategory::Consumable => "消耗品/药水",
            ItemCategory::GoldBar => "金条",
            ItemCategory::RevealStone => "开光石",
            ItemCategory::Fish => "鱼类",
            ItemCategory::Material => "材料",
            ItemCategory::Other => "其他",
        }
    }

    /// 仅凭 `ItemType` 枚举常量名做基础回退分类。
    pub fn from_item_type_name(name: &str) -> Self {
        match name {
            "Equipment" => ItemCategory::Equipment,
            "RandomEquipment" => ItemCategory::RandomEquipment,
            "Gem" => ItemCategory::Gem,
            "Rune" => ItemCategory::Rune,
            "Consumable" => ItemCategory::Consumable,
            "Commodity" => ItemCategory::GoldBar,
            "Material" => ItemCategory::Material,
            _ => ItemCategory::Other,
        }
    }
}

/// 物品目录。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemCatalog {
    /// 本地化表的语言列名，按表头顺序。
    pub languages: Vec<String>,
    /// 资源名到各语言显示名。
    pub definitions: BTreeMap<String, LocalizedText>,
    /// 属性枚举常量名到各语言显示名。
    pub stat_names: BTreeMap<String, LocalizedText>,
    /// 其他枚举（品质、物品类型、装备部位）的常量名到各语言显示名，按枚举种类分组；
    /// 本地化表中找不到对应键的种类不出现。
    #[serde(default)]
    pub enum_labels: BTreeMap<EnumKind, BTreeMap<String, LocalizedText>>,
    /// 资源名到 Steam 物品定义编号；两个编号都没有的定义不出现。
    #[serde(default)]
    pub steam_item_defs: BTreeMap<String, SteamItemDefs>,
    /// 界面文本：固定本地化键到各语言文本（托管模式提示的游戏按钮名称）；表中没有的键不出现。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ui_texts: BTreeMap<String, LocalizedText>,
    /// 运行时从游戏配置读取的品质配色（常量名或 `BlackMist` → `#rrggbb`）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rarity_colors: BTreeMap<String, String>,
    /// 资源名到细分类（M10a）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub item_categories: BTreeMap<String, ItemCategory>,
    /// 构建来源指纹。
    pub source: CatalogSource,
}

/// 一个物品定义对应的 Steam 物品定义编号（游戏中为 0 或负数的编号视为没有）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteamItemDefs {
    /// 普通版本。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal: Option<u32>,
    /// 黑雾版本。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub black_mist: Option<u32>,
    /// 游戏是否把该定义标记为已停用（`SteamRetired`）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retired: bool,
}

/// 目录的构建来源：来源不变时可以直接使用缓存。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogSource {
    /// Steam 构建号（若有）。
    pub game_build: Option<String>,
    /// `global-metadata.dat` 的 SHA-256（小写十六进制）。
    pub metadata_sha256: String,
    /// 参与构建的文件，按相对路径排序。
    pub files: Vec<FileStamp>,
}

/// 一个参与构建的文件。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStamp {
    /// 相对游戏目录的路径（以 `/` 分隔）。
    pub path: String,
    /// 大小（字节）。
    pub size: u64,
    /// 修改时间（自 UNIX 纪元起的纳秒数）。
    pub modified: u64,
}

/// 语言列名是否表示简体中文：按列名自身的写法识别（含 `Chinese` 与 `Simplified`，
/// 不区分大小写与分隔符；或含“简体”），不使用其他翻译表。
pub fn is_simplified_chinese(language: &str) -> bool {
    let lower = language.to_lowercase();
    (lower.contains("chinese") && lower.contains("simplified")) || language.contains("简体")
}

impl ItemCatalog {
    /// 默认语言：表头中的简体中文列；没有时取 [`ENGLISH`]；再没有时取第一种语言。
    pub fn default_language(&self) -> Option<&str> {
        self.languages
            .iter()
            .find(|l| is_simplified_chinese(l))
            .or_else(|| self.languages.iter().find(|l| l.as_str() == ENGLISH))
            .or_else(|| self.languages.first())
            .map(String::as_str)
    }

    /// 物品显示名：所选语言 → [`ENGLISH`]；都没有时为 `None`。
    pub fn item_name(&self, asset: &str, language: &str) -> Option<&str> {
        pick(self.definitions.get(asset)?, language)
    }

    /// 属性显示名：所选语言 → [`ENGLISH`]；都没有时为 `None`。
    pub fn stat_name(&self, constant: &str, language: &str) -> Option<&str> {
        pick(self.stat_names.get(constant)?, language)
    }

    /// 枚举常量的显示名：属性取 [`ItemCatalog::stat_name`]，其他种类取 `enum_labels`；
    /// 所选语言 → [`ENGLISH`]；都没有时为 `None`。
    pub fn enum_label(&self, kind: EnumKind, constant: &str, language: &str) -> Option<&str> {
        if kind == EnumKind::Stat {
            return self.stat_name(constant, language);
        }
        pick(self.enum_labels.get(&kind)?.get(constant)?, language)
    }

    /// 界面文本：所选语言 → [`ENGLISH`]；都没有时为 `None`。
    pub fn ui_text(&self, key: &str, language: &str) -> Option<&str> {
        pick(self.ui_texts.get(key)?, language)
    }

    /// 物品的 Steam 物品定义编号：黑雾物品取黑雾版本的编号，其余取普通版本；没有时为 `None`，
    /// 不在两个版本之间回退。
    pub fn steam_item_def(&self, asset: &str, black_mist: bool) -> Option<u32> {
        let defs = self.steam_item_defs.get(asset)?;
        if black_mist {
            defs.black_mist
        } else {
            defs.normal
        }
    }

    /// 品质配色（`#rrggbb`）；未从游戏读取到时为 `None`。
    pub fn rarity_color(&self, constant: &str) -> Option<&str> {
        self.rarity_colors.get(constant).map(String::as_str)
    }

    /// 物品细分类；目录未记录时为 `None`。
    pub fn item_category(&self, asset: &str) -> Option<ItemCategory> {
        self.item_categories.get(asset).copied()
    }
}

fn pick<'a>(text: &'a LocalizedText, language: &str) -> Option<&'a str> {
    let non_empty = |lang: &str| text.get(lang).map(String::as_str).filter(|t| !t.is_empty());
    non_empty(language).or_else(|| non_empty(ENGLISH))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(pairs: &[(&str, &str)]) -> LocalizedText {
        pairs
            .iter()
            .map(|(l, t)| ((*l).to_owned(), (*t).to_owned()))
            .collect()
    }

    fn catalog(languages: &[&str]) -> ItemCatalog {
        ItemCatalog {
            languages: languages.iter().map(|l| (*l).to_owned()).collect(),
            ..ItemCatalog::default()
        }
    }

    #[test]
    fn pick_falls_back_to_english_when_selected_language_is_empty() {
        let t = text(&[(ENGLISH, "Iron Blade"), ("Chinese", "")]);
        assert_eq!(pick(&t, "Chinese"), Some("Iron Blade"));
        let both_empty = text(&[(ENGLISH, ""), ("Chinese", "")]);
        assert_eq!(pick(&both_empty, "Chinese"), None);
    }

    #[test]
    fn picks_default_language() {
        assert_eq!(
            catalog(&["Elvish", "English", "Chinese (Simplified)"]).default_language(),
            Some("Chinese (Simplified)")
        );
        assert_eq!(
            catalog(&["Elvish", "simplified-chinese"]).default_language(),
            Some("simplified-chinese")
        );
        assert_eq!(
            catalog(&["Chinese (Traditional)", "English"]).default_language(),
            Some("English")
        );
        assert_eq!(
            catalog(&["Elvish", "Dwarvish"]).default_language(),
            Some("Elvish")
        );
        assert_eq!(catalog(&[]).default_language(), None);
        assert!(is_simplified_chinese("简体中文"));
        assert!(!is_simplified_chinese("Chinese"));
    }

    #[test]
    fn falls_back_to_english() {
        let mut c = catalog(&["Elvish", "English"]);
        c.definitions.insert(
            "Blade".to_owned(),
            text(&[("Elvish", "Elf Blade"), ("English", "Blade EN")]),
        );
        c.definitions
            .insert("Rock".to_owned(), text(&[("English", "Rock EN")]));
        c.definitions
            .insert("Empty".to_owned(), text(&[("Elvish", "")]));
        c.stat_names
            .insert("StatA".to_owned(), text(&[("Elvish", "Elf A")]));
        assert_eq!(c.item_name("Blade", "Elvish"), Some("Elf Blade"));
        assert_eq!(c.item_name("Blade", "Dwarvish"), Some("Blade EN"));
        assert_eq!(c.item_name("Rock", "Elvish"), Some("Rock EN"));
        assert_eq!(c.item_name("Empty", "Elvish"), None);
        assert_eq!(c.item_name("Missing", "Elvish"), None);
        assert_eq!(c.stat_name("StatA", "Elvish"), Some("Elf A"));
        assert_eq!(c.stat_name("StatA", "English"), None);
    }

    #[test]
    fn enum_labels_fall_back_to_english() {
        let mut c = catalog(&["Elvish", "English"]);
        c.enum_labels.entry(EnumKind::Rarity).or_default().insert(
            "RarityEpic".to_owned(),
            text(&[("Elvish", "Elf Epic"), ("English", "Epic")]),
        );
        c.stat_names
            .insert("StatA".to_owned(), text(&[("English", "Stat A")]));
        assert_eq!(
            c.enum_label(EnumKind::Rarity, "RarityEpic", "Elvish"),
            Some("Elf Epic")
        );
        assert_eq!(
            c.enum_label(EnumKind::Rarity, "RarityEpic", "Dwarvish"),
            Some("Epic")
        );
        assert_eq!(c.enum_label(EnumKind::Rarity, "RarityRare", "Elvish"), None);
        assert_eq!(
            c.enum_label(EnumKind::ItemType, "RarityEpic", "Elvish"),
            None
        );
        assert_eq!(
            c.enum_label(EnumKind::Stat, "StatA", "Elvish"),
            Some("Stat A")
        );
    }

    #[test]
    fn enum_labels_are_optional_in_json() {
        let json = r#"{"languages":[],"definitions":{},"stat_names":{},
            "source":{"game_build":null,"metadata_sha256":"","files":[]}}"#;
        let parsed: ItemCatalog = serde_json::from_str(json).unwrap();
        assert!(parsed.enum_labels.is_empty());
        let mut c = catalog(&["English"]);
        c.enum_labels
            .entry(EnumKind::EquipSlot)
            .or_default()
            .insert("SlotHand".to_owned(), text(&[("English", "Hand")]));
        let text = serde_json::to_string(&c).unwrap();
        assert!(
            text.contains(r#""enum_labels":{"equip_slot":{"SlotHand""#),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<ItemCatalog>(&text).ok(), Some(c));
    }

    #[test]
    fn ui_texts_are_optional_and_fall_back_to_english() {
        let mut c = catalog(&["Elvish", "English"]);
        assert!(!serde_json::to_string(&c).unwrap().contains("ui_texts"));
        c.ui_texts.insert(
            "UI.Key".to_owned(),
            text(&[("Elvish", "Elf Key"), ("English", "Key")]),
        );
        assert_eq!(c.ui_text("UI.Key", "Elvish"), Some("Elf Key"));
        assert_eq!(c.ui_text("UI.Key", "Dwarvish"), Some("Key"));
        assert_eq!(c.ui_text("UI.Other", "Elvish"), None);
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<ItemCatalog>(&json).ok(), Some(c));
    }

    #[test]
    fn steam_item_defs_pick_the_variant_without_fallback() {
        let mut c = catalog(&["English"]);
        c.steam_item_defs.insert(
            "Blade".to_owned(),
            SteamItemDefs {
                normal: Some(10),
                black_mist: Some(11),
                retired: false,
            },
        );
        c.steam_item_defs.insert(
            "Rock".to_owned(),
            SteamItemDefs {
                normal: Some(20),
                black_mist: None,
                retired: true,
            },
        );
        assert_eq!(c.steam_item_def("Blade", false), Some(10));
        assert_eq!(c.steam_item_def("Blade", true), Some(11));
        assert_eq!(c.steam_item_def("Rock", true), None);
        assert_eq!(c.steam_item_def("Missing", false), None);
        let text = serde_json::to_string(&c).unwrap();
        assert!(
            text.contains(r#""Rock":{"normal":20,"retired":true}"#),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<ItemCatalog>(&text).ok(), Some(c));
    }

    #[test]
    fn round_trips_through_json() {
        let mut c = catalog(&["English"]);
        c.definitions
            .insert("Blade".to_owned(), text(&[("English", "Blade")]));
        c.source = CatalogSource {
            game_build: Some("42".to_owned()),
            metadata_sha256: "ab".repeat(32),
            files: vec![FileStamp {
                path: "Data/a.assets".to_owned(),
                size: 10,
                modified: 20,
            }],
        };
        let json = serde_json::to_string(&c).unwrap_or_default();
        assert_eq!(serde_json::from_str::<ItemCatalog>(&json).ok(), Some(c));
    }

    #[test]
    fn rarity_colors_and_categories_round_trip() {
        let mut c = catalog(&["English"]);
        assert!(!serde_json::to_string(&c).unwrap().contains("rarity_colors"));
        assert!(
            !serde_json::to_string(&c)
                .unwrap()
                .contains("item_categories")
        );
        c.rarity_colors
            .insert("RarityRare".to_owned(), "#112233".to_owned());
        c.item_categories
            .insert("FakeGem".to_owned(), ItemCategory::Gem);
        assert_eq!(c.rarity_color("RarityRare"), Some("#112233"));
        assert_eq!(c.item_category("FakeGem"), Some(ItemCategory::Gem));
        assert_eq!(
            ItemCategory::from_item_type_name("Rune"),
            ItemCategory::Rune
        );
        assert_eq!(
            ItemCategory::from_item_type_name("UnknownType"),
            ItemCategory::Other
        );
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<ItemCatalog>(&json).ok(), Some(c));
    }
}
