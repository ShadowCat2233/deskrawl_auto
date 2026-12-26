//! 不可关闭的高阶物品硬保护（`docs/m10-spec.md` 第 2.1 节）。
//!
//! 仅在托管的批量动作是**出售**或**分解**时生效：
//! - 计划阶段强制将受保护物品视为“必须保留”，未锁定时优先纳入本轮锁定步骤；
//! - `ExecutingBulk` 调用执行器前再次复核背包中不存在未锁定的受保护物品将被触及；
//! - **全部存入**属于无损操作，不受硬保护阻止。
//!
//! 本模块为纯逻辑，不提供任何关闭开关。

use deskrawl_core::{
    Container, EnumCatalog, EnumKind, InstanceState, ItemCatalog, ItemCategory, Slot,
};

use crate::settings::BulkAction;

/// 当前批量动作是否启用硬保护（仅出售与分解；存入无损不阻止）。
pub fn action_requires_protection(action: BulkAction) -> bool {
    matches!(action, BulkAction::Sell | BulkAction::Salvage)
}

/// 批量操作是否会触及该格子。分解作用于所选品质的装备实例，数据不完整/实例缺失时保守视为有风险；
/// 出售与存入按全部计（上限）。
pub fn slot_at_risk(slot: &Slot, salvage_rarity: Option<i64>, action: BulkAction) -> bool {
    match action {
        BulkAction::Salvage => match (&slot.instance, salvage_rarity) {
            (InstanceState::Present(i), Some(value)) => i64::from(i.rarity) == value,
            (InstanceState::Missing, _) => true,
            _ if !slot.issues.is_empty() || slot.item.is_none() => true,
            _ => false,
        },
        BulkAction::Sell | BulkAction::Deposit => true,
    }
}

/// 判断一个背包格子是否命中不可关闭的高阶物品硬保护，命中时返回简短中文原因。
pub fn hard_protection_reason(
    slot: &Slot,
    catalog: &EnumCatalog,
    item_catalog: Option<&ItemCatalog>,
) -> Option<&'static str> {
    if !slot.issues.is_empty() {
        return Some("读取不完整");
    }
    let Some(def) = &slot.item else {
        return Some("缺少物品定义");
    };
    if matches!(slot.instance, InstanceState::Missing) {
        return Some("装备实例缺失");
    }
    if let InstanceState::Present(inst) = &slot.instance
        && inst
            .affixes
            .iter()
            .any(|a| a.value.is_none_or(|v| !v.is_finite()))
    {
        return Some("词条数值无法确认");
    }

    let rarity_val = match &slot.instance {
        InstanceState::Present(inst) => i64::from(inst.rarity),
        _ => i64::from(def.base_rarity),
    };
    let Some(rarity_name) = catalog.name_of(EnumKind::Rarity, rarity_val) else {
        return Some("品质无法确认");
    };

    let Some(item_type_name) = catalog.name_of(EnumKind::ItemType, i64::from(def.item_type)) else {
        return Some("物品类型无法确认");
    };
    let catalog_category = def
        .asset
        .as_deref()
        .and_then(|a| item_catalog.and_then(|c| c.item_category(a)));
    let category =
        catalog_category.unwrap_or_else(|| ItemCategory::from_item_type_name(item_type_name));

    // 物品目录尚未就绪或缺少资源名时，无法细分辨认传说缰绳（属 Consumable），
    // 保守将传说/神圣消耗品纳入硬保护，避免漏保护高阶非装备物品。
    if catalog_category.is_none()
        && category == ItemCategory::Consumable
        && matches!(rarity_name, "Legendary" | "Divine")
    {
        return Some("物品目录未就绪（保守保护传说消耗品）");
    }

    // 装备类：神圣品质、黑雾标记或黑雾标记无法确认时强制保护。
    if matches!(
        category,
        ItemCategory::Equipment | ItemCategory::RandomEquipment
    ) || matches!(slot.instance, InstanceState::Present(_))
    {
        if let Some(inst) = slot.instance.instance() {
            match inst.is_black_mist {
                Some(true) => return Some("黑雾装备"),
                None => return Some("黑雾标记无法确认"),
                Some(false) => {}
            }
        }
        if rarity_name == "Divine" {
            return Some("神圣品质装备");
        }
    }

    // 符文类：宏伟（Legendary/Divine）或套装（RuneSet）强制保护。
    if category == ItemCategory::Rune && matches!(rarity_name, "Legendary" | "Divine" | "RuneSet") {
        return if rarity_name == "RuneSet" {
            Some("套装符文")
        } else {
            Some("宏伟符文")
        };
    }

    // 金条强制保护。
    if category == ItemCategory::GoldBar {
        return Some("金条");
    }

    // 传说缰绳强制保护。
    if category == ItemCategory::Rein && matches!(rarity_name, "Legendary" | "Divine") {
        return Some("传说缰绳");
    }

    None
}

/// 在 `ExecutingBulk` 前复核：返回背包中所有**未锁定**且会被出售/分解触及的硬保护物品 `(index, 原因)`。
pub fn unprotected_hard_items(
    inventory: &Container,
    action: BulkAction,
    salvage_rarity: Option<i64>,
    catalog: &EnumCatalog,
    item_catalog: Option<&ItemCatalog>,
) -> Vec<(u32, &'static str)> {
    if !action_requires_protection(action) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for slot in &inventory.slots {
        if !slot_at_risk(slot, salvage_rarity, action) {
            continue;
        }
        if slot.is_locked() {
            continue;
        }
        if let Some(reason) = hard_protection_reason(slot, catalog, item_catalog) {
            out.push((slot.index, reason));
        }
    }
    out.sort_by_key(|(idx, _)| *idx);
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use deskrawl_core::{Affix, ContainerKind, Instance, ItemDef, LocalizedText};

    use super::*;

    fn catalog() -> EnumCatalog {
        let mut c = EnumCatalog::new();
        c.insert(
            EnumKind::ItemType,
            vec![
                ("Material".to_owned(), 1),
                ("Consumable".to_owned(), 2),
                ("Equipment".to_owned(), 3),
                ("RandomEquipment".to_owned(), 4),
                ("Rune".to_owned(), 5),
                ("Gem".to_owned(), 6),
                ("Commodity".to_owned(), 7),
            ],
        );
        c.insert(
            EnumKind::Rarity,
            vec![
                ("Common".to_owned(), 0),
                ("Uncommon".to_owned(), 1),
                ("Rare".to_owned(), 2),
                ("Legendary".to_owned(), 3),
                ("Divine".to_owned(), 4),
                ("RuneSet".to_owned(), 5),
            ],
        );
        c
    }

    fn item_catalog() -> ItemCatalog {
        let mut ic = ItemCatalog::default();
        ic.item_categories
            .insert("FakeRein".to_owned(), ItemCategory::Rein);
        ic.item_categories
            .insert("FakeGold".to_owned(), ItemCategory::GoldBar);
        ic.definitions
            .insert("FakeRein".to_owned(), LocalizedText::new());
        ic
    }

    fn base_slot(index: u32, asset: &str, item_type: i32, rarity: i32) -> Slot {
        Slot {
            index,
            count: 1,
            uid: None,
            slot_locked: false,
            item: Some(ItemDef {
                asset: Some(asset.to_owned()),
                item_type,
                equip_slot: 0,
                base_rarity: rarity,
                class_mask: 0,
                max_stack: 1,
            }),
            instance: InstanceState::None,
            issues: Vec::new(),
        }
    }

    fn equip_slot(index: u32, rarity: i32, black_mist: bool) -> Slot {
        let mut s = base_slot(index, "FakeEquip", 3, rarity);
        s.uid = Some(format!("u-{index}"));
        s.instance = InstanceState::Present(Instance {
            item_level: 10,
            rarity,
            locked: false,
            affixes: vec![],
            upgrade_level: None,
            is_ancient: Some(false),
            is_black_mist: Some(black_mist),
        });
        s
    }

    #[test]
    fn protects_all_required_high_value_and_incomplete_items() {
        let c = catalog();
        let ic = item_catalog();

        // 神圣装备
        assert_eq!(
            hard_protection_reason(&equip_slot(0, 4, false), &c, Some(&ic)),
            Some("神圣品质装备")
        );
        // 黑雾装备（即使普通品质）
        assert_eq!(
            hard_protection_reason(&equip_slot(1, 0, true), &c, Some(&ic)),
            Some("黑雾装备")
        );
        // 宏伟符文 & 套装符文
        assert_eq!(
            hard_protection_reason(&base_slot(2, "FakeRuneL", 5, 3), &c, Some(&ic)),
            Some("宏伟符文")
        );
        assert_eq!(
            hard_protection_reason(&base_slot(3, "FakeRuneS", 5, 5), &c, Some(&ic)),
            Some("套装符文")
        );
        // 金条
        assert_eq!(
            hard_protection_reason(&base_slot(4, "FakeGold", 7, 0), &c, Some(&ic)),
            Some("金条")
        );
        // 传说缰绳
        assert_eq!(
            hard_protection_reason(&base_slot(5, "FakeRein", 2, 3), &c, Some(&ic)),
            Some("传说缰绳")
        );
        // 普通缰绳不硬保护
        assert_eq!(
            hard_protection_reason(&base_slot(6, "FakeRein", 2, 1), &c, Some(&ic)),
            None
        );
        // 普通装备不硬保护
        assert_eq!(
            hard_protection_reason(&equip_slot(7, 0, false), &c, Some(&ic)),
            None
        );
        // 普通符文不硬保护
        assert_eq!(
            hard_protection_reason(&base_slot(8, "FakeRuneR", 5, 2), &c, Some(&ic)),
            None
        );
        // 读取不完整 / 缺实例 / 品质未知 / 词条无效
        let mut issue = base_slot(9, "FakeX", 3, 0);
        issue.issues.push("bad".to_owned());
        assert_eq!(
            hard_protection_reason(&issue, &c, Some(&ic)),
            Some("读取不完整")
        );
        let mut missing = base_slot(10, "FakeX", 3, 0);
        missing.instance = InstanceState::Missing;
        assert_eq!(
            hard_protection_reason(&missing, &c, Some(&ic)),
            Some("装备实例缺失")
        );
        assert_eq!(
            hard_protection_reason(&base_slot(11, "FakeX", 3, 99), &c, Some(&ic)),
            Some("品质无法确认")
        );
        let mut bad_affix = equip_slot(12, 0, false);
        if let InstanceState::Present(ref mut inst) = bad_affix.instance {
            inst.affixes.push(Affix {
                stat: 1,
                kind: 0,
                value: None,
            });
        }
        assert_eq!(
            hard_protection_reason(&bad_affix, &c, Some(&ic)),
            Some("词条数值无法确认")
        );
    }

    #[test]
    fn deposit_never_blocked_and_sell_catches_unprotected() {
        let c = catalog();
        let ic = item_catalog();
        let inv = Container {
            kind: ContainerKind::Inventory,
            available: true,
            slot_count: 10,
            slots: vec![
                equip_slot(0, 4, false),
                equip_slot(1, 0, true),
                base_slot(2, "FakeGold", 7, 0),
                equip_slot(3, 0, false),
            ],
        };
        assert!(unprotected_hard_items(&inv, BulkAction::Deposit, None, &c, Some(&ic)).is_empty());
        let sell = unprotected_hard_items(&inv, BulkAction::Sell, None, &c, Some(&ic));
        assert_eq!(sell.len(), 3);
        let salv = unprotected_hard_items(&inv, BulkAction::Salvage, Some(4), &c, Some(&ic));
        assert_eq!(salv, vec![(0, "神圣品质装备")]);
    }
}
