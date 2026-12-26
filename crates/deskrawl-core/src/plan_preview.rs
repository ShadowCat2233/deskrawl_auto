//! 在线波次计划物品的品质/部位/词条映射与已启用规则高亮（`docs/m12a-spec.md` 第 3 节）。
//!
//! 纯函数：不读取进程内存、不触发任何动作。品质与词条枚举字符串按游戏 `Enum.TryParse`
//! （大小写敏感、`ignoreCase = false`）语义解析，失败回退数值 0 的枚举常量。

use serde::Serialize;

use crate::catalog::{EnumCatalog, EnumKind};
use crate::compile::CompiledRuleSet;
use crate::eval::{Outcome, VerdictKind, combine, evaluate};
use crate::model::{Affix, ContainerKind, Instance, InstanceState, ItemDef, Slot};

/// 物品定义中预览与规则判定需要的基础字段（来自只读 `ItemData`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanDefInput {
    /// 物品类型枚举值（`ItemData.Type`）。
    pub item_type: i32,
    /// 基础品质（`ItemData.Rarity`，预览品质不使用它，仅保留参考）。
    pub base_rarity: i32,
    /// 物品定义默认部位（`ItemData.EquipSlot`），计划 `slot` 无效时的回退值。
    pub equip_slot: i32,
    /// 可用职业位掩码（`ItemData.UsableClasses`）。
    pub class_mask: i32,
    /// 最大堆叠数（`ItemData.MaxStackSize`）。
    pub max_stack: i32,
    /// 是否存在远古基底引用（`ItemData.AncientOf` 非空）。
    pub has_ancient_of: bool,
}

/// 计划词条原始输入。
#[derive(Debug, Clone, PartialEq)]
pub struct PlanModifierInput {
    /// `PlanModifier.stat` 原始字符串。
    pub stat: String,
    /// `PlanModifier.type` 原始字符串。
    pub modifier_type: String,
    /// `PlanModifier.value` 明文单精度值。
    pub value: f32,
}

/// 单个计划物品的映射与高亮输入。
#[derive(Debug, Clone, PartialEq)]
pub struct PlanItemInput {
    /// 物品定义资源名。
    pub base_item_id: String,
    /// 计划部位字符串。
    pub slot: String,
    /// 计划品质字符串。
    pub rarity: String,
    /// 物品等级。
    pub item_level: i32,
    /// 远古标志。
    pub ancient: bool,
    /// 黑雾标志。
    pub black_mist: bool,
    /// 固定堆叠数量。
    pub qty: i32,
    /// 物化词条列表。
    pub modifiers: Vec<PlanModifierInput>,
    /// 物品字典解析出的定义基础字段；`None` 表示无法解析、游戏结算将跳过。
    pub def: Option<PlanDefInput>,
}

/// 转换后的单条计划词条。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlanAffixEval {
    /// 解析或回退后的 `StatType` 数值。
    pub stat: i32,
    /// 解析或回退后的 `ModifierType` 数值。
    pub kind: i32,
    /// 有限数值；非有限（NaN/Inf）时为 `None`（避免输出非法 JSON 浮点）。
    pub value: Option<f32>,
    /// 原始数值是否为有限值。
    pub value_valid: bool,
    /// `stat` 未解析成功、已回退数值 0。
    pub stat_fallback: bool,
    /// `type` 未解析成功、已回退数值 0。
    pub kind_fallback: bool,
    /// 用于规则判定的 `Affix`（`value` 保留原始 `Some(v)`，与游戏对 NaN 的比较行为一致）。
    #[serde(skip)]
    pub affix: Affix,
}

/// 单个计划物品的映射与高亮结果（不含本地化显示名，由上层查目录组装）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlanItemEval {
    /// 物品定义能否解析（对应游戏转换方法是否返回 `true`）。
    pub resolvable: bool,
    /// 解析或回退后的品质数值。
    pub rarity_value: i64,
    /// 品质数值对应的规范枚举常量名（未知数值为 `None`）。
    pub rarity_constant: Option<String>,
    /// 品质字符串解析失败、已回退数值 0。
    pub rarity_fallback: bool,
    /// 用于展示与判定的部位数值。
    pub equip_slot_value: i32,
    /// 部位是否来自计划 `slot`（`false` 表示回退物品定义默认部位或 0）。
    pub equip_slot_from_plan: bool,
    /// 转换后的词条列表。
    pub affixes: Vec<PlanAffixEval>,
    /// 按“进入背包”上下文合并后的规则判定结果；不可解析或无规则时为 `no_match`。
    pub outcome: Outcome,
    /// 决定最终结果的规则名（`combine` 的 decider）。
    pub decider_name: Option<String>,
    /// 评估为命中或未知的已启用规则名（按文档顺序，最多 8 条）。
    pub active_names: Vec<String>,
}

/// 按 C# `Enum.TryParse`（大小写敏感）语义解析：先精确匹配常量名，再尝试 `i32` 数字字符串。
fn try_parse_enum(catalog: &EnumCatalog, kind: EnumKind, raw: &str) -> Option<i64> {
    let text = raw.trim();
    if let Some(value) = catalog.value_of(kind, text) {
        return Some(value);
    }
    text.parse::<i32>().ok().map(i64::from)
}

fn i32_saturating_or(value: i64, fallback: i32) -> i32 {
    i32::try_from(value).unwrap_or(fallback)
}

fn resolve_slot(catalog: &EnumCatalog, plan_slot: &str, def_slot: i32) -> (i32, bool) {
    if let Some(value) = try_parse_enum(catalog, EnumKind::EquipSlot, plan_slot)
        && let Ok(slot) = i32::try_from(value)
        && slot != 0
        && catalog.name_of(EnumKind::EquipSlot, value).is_some()
    {
        return (slot, true);
    }
    (def_slot, false)
}

/// 评估一个计划物品：映射品质、部位、词条，并在提供规则集且物品可解析时计算高亮判定。
pub fn evaluate_plan_item(
    item: &PlanItemInput,
    catalog: &EnumCatalog,
    rules: Option<&CompiledRuleSet>,
) -> PlanItemEval {
    let rarity_fallback = try_parse_enum(catalog, EnumKind::Rarity, &item.rarity).is_none();
    let rarity_value = try_parse_enum(catalog, EnumKind::Rarity, &item.rarity).unwrap_or(0);
    let rarity_constant = catalog
        .name_of(EnumKind::Rarity, rarity_value)
        .map(str::to_owned);

    let def_slot = item.def.as_ref().map_or(0, |d| d.equip_slot);
    let (equip_slot_value, equip_slot_from_plan) = resolve_slot(catalog, &item.slot, def_slot);

    let affixes: Vec<PlanAffixEval> = item
        .modifiers
        .iter()
        .map(|m| {
            let stat_parsed = try_parse_enum(catalog, EnumKind::Stat, &m.stat);
            let kind_parsed = try_parse_enum(catalog, EnumKind::ModifierKind, &m.modifier_type);
            let stat = i32_saturating_or(stat_parsed.unwrap_or(0), 0);
            let kind = i32_saturating_or(kind_parsed.unwrap_or(0), 0);
            let value_valid = m.value.is_finite();
            PlanAffixEval {
                stat,
                kind,
                value: if value_valid { Some(m.value) } else { None },
                value_valid,
                stat_fallback: stat_parsed.is_none(),
                kind_fallback: kind_parsed.is_none(),
                affix: Affix {
                    stat,
                    kind,
                    value: Some(m.value),
                },
            }
        })
        .collect();

    let Some(def) = item.def else {
        return PlanItemEval {
            resolvable: false,
            rarity_value,
            rarity_constant,
            rarity_fallback,
            equip_slot_value,
            equip_slot_from_plan,
            affixes,
            outcome: Outcome::NoMatch,
            decider_name: None,
            active_names: Vec::new(),
        };
    };

    let rarity_i32 = i32_saturating_or(rarity_value, 0);
    let equipment_type = catalog
        .value_of(EnumKind::ItemType, "Equipment")
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(3);
    let use_instance = def.item_type == equipment_type
        || !item.modifiers.is_empty()
        || item.item_level > 0
        || def.has_ancient_of;
    let instance = if use_instance {
        InstanceState::Present(Instance {
            item_level: item.item_level,
            rarity: rarity_i32,
            locked: false,
            affixes: affixes.iter().map(|a| a.affix).collect(),
            upgrade_level: None,
            is_ancient: Some(item.ancient),
            is_black_mist: Some(item.black_mist),
        })
    } else {
        InstanceState::None
    };
    let slot = Slot {
        index: 0,
        count: item.qty,
        uid: None,
        slot_locked: false,
        item: Some(ItemDef {
            asset: Some(item.base_item_id.clone()),
            item_type: def.item_type,
            equip_slot: equip_slot_value,
            base_rarity: rarity_i32,
            class_mask: def.class_mask,
            max_stack: def.max_stack,
        }),
        instance,
        issues: Vec::new(),
    };

    let active: Vec<_> = rules.map(|r| r.active().collect()).unwrap_or_default();
    let evaluations: Vec<_> = active
        .iter()
        .map(|(_, rule)| evaluate(rule, ContainerKind::Inventory, &slot))
        .collect();
    let (outcome, decider_index) = combine(evaluations.iter().map(|e| &e.verdict));
    let decider_name = decider_index
        .and_then(|i| active.get(i))
        .map(|(entry, _)| entry.name.clone());
    let active_names = evaluations
        .iter()
        .zip(active.iter())
        .filter(|(e, _)| matches!(e.verdict.kind(), VerdictKind::Match | VerdictKind::Unknown))
        .take(8)
        .map(|(_, (entry, _))| entry.name.clone())
        .collect();

    PlanItemEval {
        resolvable: true,
        rarity_value,
        rarity_constant,
        rarity_fallback,
        equip_slot_value,
        equip_slot_from_plan,
        affixes,
        outcome,
        decider_name,
        active_names,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::RuleSet;

    fn enums() -> EnumCatalog {
        let mut c = EnumCatalog::new();
        c.insert(
            EnumKind::ItemType,
            vec![
                ("Material".to_owned(), 1),
                ("Equipment".to_owned(), 3),
                ("RandomEquipment".to_owned(), 4),
            ],
        );
        c.insert(
            EnumKind::EquipSlot,
            vec![
                ("None".to_owned(), 0),
                ("Weapon".to_owned(), 1),
                ("Minion".to_owned(), 12),
            ],
        );
        c.insert(
            EnumKind::Rarity,
            vec![
                ("Common".to_owned(), 0),
                ("Rare".to_owned(), 2),
                ("Legendary".to_owned(), 3),
            ],
        );
        c.insert(
            EnumKind::Stat,
            vec![("Strength".to_owned(), 0), ("WeaponDamage".to_owned(), 1)],
        );
        c.insert(
            EnumKind::ModifierKind,
            vec![("Flat".to_owned(), 0), ("Percent".to_owned(), 1)],
        );
        c
    }

    fn base_item() -> PlanItemInput {
        PlanItemInput {
            base_item_id: "blade".to_owned(),
            slot: "Weapon".to_owned(),
            rarity: "Legendary".to_owned(),
            item_level: 12,
            ancient: true,
            black_mist: false,
            qty: 1,
            modifiers: vec![PlanModifierInput {
                stat: "WeaponDamage".to_owned(),
                modifier_type: "Flat".to_owned(),
                value: 5.0,
            }],
            def: Some(PlanDefInput {
                item_type: 3,
                base_rarity: 0,
                equip_slot: 1,
                class_mask: 1,
                max_stack: 1,
                has_ancient_of: false,
            }),
        }
    }

    #[test]
    fn rarity_is_case_sensitive_with_fallback_to_zero() {
        let c = enums();
        let mut item = base_item();
        assert_eq!(evaluate_plan_item(&item, &c, None).rarity_value, 3);
        assert!(!evaluate_plan_item(&item, &c, None).rarity_fallback);

        item.rarity = "legendary".to_owned();
        let lower = evaluate_plan_item(&item, &c, None);
        assert_eq!(lower.rarity_value, 0);
        assert_eq!(lower.rarity_constant.as_deref(), Some("Common"));
        assert!(lower.rarity_fallback);

        item.rarity = " 2 ".to_owned();
        let numeric = evaluate_plan_item(&item, &c, None);
        assert_eq!(numeric.rarity_value, 2);
        assert!(!numeric.rarity_fallback);

        item.rarity = "99999999999999999999".to_owned();
        assert_eq!(evaluate_plan_item(&item, &c, None).rarity_value, 0);
    }

    #[test]
    fn slot_falls_back_to_definition_equip_slot() {
        let c = enums();
        let mut item = base_item();
        item.slot = "Minion".to_owned();
        let minion = evaluate_plan_item(&item, &c, None);
        assert_eq!(minion.equip_slot_value, 12);
        assert!(minion.equip_slot_from_plan);

        item.slot = "None".to_owned();
        let none_slot = evaluate_plan_item(&item, &c, None);
        assert_eq!(none_slot.equip_slot_value, 1);
        assert!(!none_slot.equip_slot_from_plan);

        item.slot = "unknown".to_owned();
        assert!(!evaluate_plan_item(&item, &c, None).equip_slot_from_plan);
    }

    #[test]
    fn modifier_fallback_and_non_finite_values() {
        let c = enums();
        let mut item = base_item();
        item.modifiers = vec![
            PlanModifierInput {
                stat: "bogusStat".to_owned(),
                modifier_type: "bogusKind".to_owned(),
                value: 2.5,
            },
            PlanModifierInput {
                stat: "Strength".to_owned(),
                modifier_type: "Percent".to_owned(),
                value: f32::NAN,
            },
        ];
        let out = evaluate_plan_item(&item, &c, None);
        assert_eq!(out.affixes[0].stat, 0);
        assert_eq!(out.affixes[0].kind, 0);
        assert!(out.affixes[0].stat_fallback && out.affixes[0].kind_fallback);
        assert!(!out.affixes[1].value_valid);
        assert_eq!(out.affixes[1].value, None);
        let json = serde_json::to_string(&out).unwrap();
        assert!(!json.contains("NaN"));
    }

    #[test]
    fn unresolvable_item_never_highlights() {
        let c = enums();
        let mut item = base_item();
        item.def = None;
        let out = evaluate_plan_item(&item, &c, None);
        assert!(!out.resolvable);
        assert_eq!(out.outcome, Outcome::NoMatch);
    }

    #[test]
    fn rule_outcome_matches_direct_evaluate_combine() {
        let c = enums();
        let doc = RuleSet::from_value(&serde_json::json!({
            "schema": 1,
            "affix_capacity": {},
            "rules": [{
                "id": "r1",
                "name": "传说保留",
                "enabled": true,
                "action": "mark",
                "filter": {
                    "containers": [], "item_types": [], "equip_slots": [],
                    "rarities": ["Legendary"], "classes": [], "level": {"min": null, "max": null},
                    "locked": null, "ancient": true
                },
                "stats": [{"stat": "WeaponDamage", "kind": "Flat", "op": "gte", "value": 5}],
                "min_hits": 1
            }]
        }))
        .unwrap();
        let compiled = doc.compile(&c).unwrap();

        let item = base_item();
        let out = evaluate_plan_item(&item, &c, Some(&compiled));
        assert_eq!(out.outcome, Outcome::Match);
        assert_eq!(out.decider_name.as_deref(), Some("传说保留"));

        let mut wrong_quality = item.clone();
        wrong_quality.rarity = "Rare".to_owned();
        assert_eq!(
            evaluate_plan_item(&wrong_quality, &c, Some(&compiled)).outcome,
            Outcome::NoMatch
        );

        let mut no_plan_mods = item.clone();
        no_plan_mods.modifiers[0].value = 1.0;
        assert_eq!(
            evaluate_plan_item(&no_plan_mods, &c, Some(&compiled)).outcome,
            Outcome::NoMatch
        );

        // 品质用字符串 "legendary" 回退为 Common，虽然计划定义基础品质是 0，也不能用 ItemData.Rarity 替代计划品质。
        let mut fallback_q = item;
        fallback_q.rarity = "legendary".to_owned();
        let eval = evaluate_plan_item(&fallback_q, &c, Some(&compiled));
        assert_eq!(eval.rarity_value, 0);
        assert_eq!(eval.outcome, Outcome::NoMatch);

        // 无规则时不高亮。
        let none_rules = evaluate_plan_item(&base_item(), &c, None);
        assert_eq!(none_rules.outcome, Outcome::NoMatch);
    }
}
