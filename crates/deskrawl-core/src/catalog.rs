//! 枚举目录（`docs/core-spec.md` 第 2 节）。
//!
//! 枚举数值可能随游戏版本重排，规则一律按常量名保存，判定时经目录解析为数值。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// 目录中的枚举种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnumKind {
    /// 物品类型。
    ItemType,
    /// 装备部位。
    EquipSlot,
    /// 品质。
    Rarity,
    /// 职业（位标志）。
    HeroClass,
    /// 词条属性。
    Stat,
    /// 词条数值类型。
    ModifierKind,
}

impl EnumKind {
    /// 全部种类。
    pub const ALL: [EnumKind; 6] = [
        EnumKind::ItemType,
        EnumKind::EquipSlot,
        EnumKind::Rarity,
        EnumKind::HeroClass,
        EnumKind::Stat,
        EnumKind::ModifierKind,
    ];

    /// 用于错误信息的中文名称。
    pub fn label(self) -> &'static str {
        match self {
            EnumKind::ItemType => "物品类型",
            EnumKind::EquipSlot => "装备部位",
            EnumKind::Rarity => "品质",
            EnumKind::HeroClass => "职业",
            EnumKind::Stat => "属性",
            EnumKind::ModifierKind => "数值类型",
        }
    }
}

/// 枚举目录：每种枚举的 `(常量名, 数值)`，按声明顺序。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnumCatalog {
    /// 各枚举的常量。
    pub enums: BTreeMap<EnumKind, Vec<(String, i64)>>,
}

impl EnumCatalog {
    /// 空目录。
    pub fn new() -> Self {
        Self::default()
    }

    /// 设置某种枚举的全部常量（覆盖已有内容）。
    pub fn insert(&mut self, kind: EnumKind, constants: Vec<(String, i64)>) {
        self.enums.insert(kind, constants);
    }

    /// 某种枚举的全部常量；没有该枚举时为空。
    pub fn constants(&self, kind: EnumKind) -> &[(String, i64)] {
        self.enums.get(&kind).map(Vec::as_slice).unwrap_or_default()
    }

    /// 常量名对应的数值；同名多个时取声明顺序第一个。
    pub fn value_of(&self, kind: EnumKind, name: &str) -> Option<i64> {
        self.constants(kind)
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| *v)
    }

    /// 数值对应的常量名；同值多名时取声明顺序第一个。
    pub fn name_of(&self, kind: EnumKind, value: i64) -> Option<&str> {
        self.constants(kind)
            .iter()
            .find(|(_, v)| *v == value)
            .map(|(n, _)| n.as_str())
    }

    /// 位标志掩码中包含的常量名：数值非零且其全部位都在掩码中的常量，按声明顺序。
    pub fn flag_names(&self, kind: EnumKind, mask: i64) -> Vec<&str> {
        self.constants(kind)
            .iter()
            .filter(|(_, v)| *v != 0 && mask & *v == *v)
            .map(|(n, _)| n.as_str())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> EnumCatalog {
        let mut c = EnumCatalog::new();
        c.insert(
            EnumKind::Rarity,
            vec![
                ("RarityCommon".to_owned(), 0),
                ("RarityEpic".to_owned(), 3),
                ("RarityAlias".to_owned(), 3),
            ],
        );
        c.insert(
            EnumKind::HeroClass,
            vec![
                ("ClassNone".to_owned(), 0),
                ("ClassA".to_owned(), 1),
                ("ClassB".to_owned(), 2),
                ("ClassAll".to_owned(), 3),
            ],
        );
        c
    }

    #[test]
    fn lookups_take_first_declared() {
        let c = catalog();
        assert_eq!(c.value_of(EnumKind::Rarity, "RarityAlias"), Some(3));
        assert_eq!(c.name_of(EnumKind::Rarity, 3), Some("RarityEpic"));
        assert_eq!(c.name_of(EnumKind::Rarity, 9), None);
        assert_eq!(c.value_of(EnumKind::Stat, "StatA"), None);
        assert!(c.constants(EnumKind::Stat).is_empty());
    }

    #[test]
    fn flag_names_cover_mask() {
        let c = catalog();
        assert_eq!(c.flag_names(EnumKind::HeroClass, 2), vec!["ClassB"]);
        assert_eq!(
            c.flag_names(EnumKind::HeroClass, 3),
            vec!["ClassA", "ClassB", "ClassAll"]
        );
    }

    #[test]
    fn serde_round_trip() {
        let c = catalog();
        let json = serde_json::to_string(&c).unwrap();
        assert!(json.contains("\"hero_class\""));
        let back: EnumCatalog = serde_json::from_str(&json).unwrap();
        assert_eq!(back, c);
    }
}
