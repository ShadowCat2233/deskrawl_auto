//! 预览（`docs/core-spec.md` 第 5 节）：对快照中每个非空格子合并全部规则的判定，纯函数。
//!
//! 序列化为 JSON 时，枚举值附带目录中的常量名，供界面直接显示。

use serde::Serialize;

use crate::catalog::{EnumCatalog, EnumKind};
use crate::compile::{CompiledRuleSet, RuleStatus};
use crate::eval::{Check, Outcome, Verdict, VerdictKind, combine, evaluate};
use crate::item_catalog::{ENGLISH, ItemCatalog, ItemCategory};
use crate::model::{ContainerKind, InstanceState, Slot, Snapshot};
use crate::rules::Action;

/// 预览结果。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Preview {
    /// 快照完整且两个容器都可读时为 `true`。
    pub complete: bool,
    /// 规则集是否允许写操作（见 [`CompiledRuleSet::write_allowed`]）。
    pub write_allowed: bool,
    /// 非空格子：先背包后仓库，各自按下标排序。
    pub slots: Vec<SlotPreview>,
    /// 每条参与判定的规则单独命中与未知的格子数，按文档顺序。
    pub per_rule: Vec<RuleCount>,
    /// 合计。
    pub totals: Totals,
    /// 无效规则及原因，按文档顺序。
    pub invalid_rules: Vec<InvalidRule>,
}

/// 一个格子的预览。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SlotPreview {
    /// 容器。
    pub container: ContainerKind,
    /// 格子下标。
    pub index: u32,
    /// 合并后的结果。
    pub outcome: Outcome,
    /// 决定结果的规则：命中时为命中规则，未知时为第一条未知规则。
    pub rule_id: Option<String>,
    /// 命中规则的动作（仅 `Match`）。
    pub action: Option<Action>,
    /// 这一格是否会产生写操作。
    pub planned: bool,
    /// 物品显示名（仅由 [`label_preview`] 附加）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// 物品资源名（仅由 [`label_preview`] 附加，供前端拉取运行时图标）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    /// 物品细分类（仅由 [`label_preview`] 附加）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<ItemCategory>,
    /// 物品数据（附枚举常量名）。
    pub item: ItemView,
    /// 每条参与判定的规则的结果与解释，按文档顺序。
    pub explanations: Vec<RuleExplanation>,
}

/// 单条规则对一个格子的结果与解释。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RuleExplanation {
    /// 规则 ID。
    pub rule_id: String,
    /// 结果。
    pub verdict: VerdictKind,
    /// 未知的原因。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
    /// 每项过滤与条件的结果。
    pub checks: Vec<Check>,
}

/// 单条规则的计数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuleCount {
    /// 规则 ID。
    pub rule_id: String,
    /// 单独判定为命中的格子数。
    pub matched: u32,
    /// 单独判定为未知的格子数。
    pub unknown: u32,
}

/// 合计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Totals {
    /// 最终结果为命中的格子数。
    pub matched: u32,
    /// 最终结果为未知的格子数。
    pub unknown: u32,
    /// 无规则命中的格子数。
    pub no_match: u32,
    /// 会产生写操作的格子数。
    pub planned_writes: u32,
}

/// 无效规则。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InvalidRule {
    /// 规则 ID。
    pub rule_id: String,
    /// 原因（带 JSON 路径）。
    pub reasons: Vec<String>,
}

/// 附常量名的枚举值；目录中没有该值时名称为 `null`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Named {
    /// 数值。
    pub value: i64,
    /// 常量名。
    pub name: Option<String>,
    /// 显示名（仅由 [`label_preview`] 为品质、物品类型与装备部位附加）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// 附常量名的位标志值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Flags {
    /// 掩码。
    pub value: i64,
    /// 掩码包含的常量名。
    pub names: Vec<String>,
}

/// 格子中的物品。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemView {
    /// 数量。
    pub count: i32,
    /// 物品唯一 ID。
    pub uid: Option<String>,
    /// 格子锁定标志。
    pub slot_locked: bool,
    /// 物品定义。
    pub definition: Option<DefinitionView>,
    /// 装备实例状态：`none`、`missing` 或 `present`。
    pub instance_state: &'static str,
    /// 装备实例。
    pub instance: Option<InstanceView>,
    /// 读取问题。
    pub issues: Vec<String>,
}

/// 物品定义。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DefinitionView {
    /// 资源名（只供 [`label_preview`] 查找显示名，不输出）。
    #[serde(skip)]
    pub asset: Option<String>,
    /// 物品类型。
    pub item_type: Named,
    /// 装备部位。
    pub equip_slot: Named,
    /// 基础品质。
    pub base_rarity: Named,
    /// 可用职业。
    pub classes: Flags,
    /// 最大堆叠数。
    pub max_stack: i32,
}

/// 装备实例。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InstanceView {
    /// 物品等级。
    pub item_level: i32,
    /// 品质。
    pub rarity: Named,
    /// 锁定标志。
    pub locked: bool,
    /// 强化等级。
    pub upgrade_level: Option<i32>,
    /// 远古标志。
    pub is_ancient: Option<bool>,
    /// 黑雾标志。
    pub is_black_mist: Option<bool>,
    /// 词条。
    pub affixes: Vec<AffixView>,
}

/// 词条。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AffixView {
    /// 属性。
    pub stat: Named,
    /// 属性显示名（仅由 [`label_preview`] 附加）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stat_label: Option<String>,
    /// 数值类型。
    pub kind: Named,
    /// 数值；`null` 表示完整性校验失败。
    pub value: Option<f32>,
}

fn named(catalog: &EnumCatalog, kind: EnumKind, value: i32) -> Named {
    let value = i64::from(value);
    Named {
        value,
        name: catalog.name_of(kind, value).map(str::to_owned),
        label: None,
    }
}

/// 构造格子的物品视图（附枚举常量名），供角色面板等复用。
pub fn item_view(slot: &Slot, catalog: &EnumCatalog) -> ItemView {
    let definition = slot.item.as_ref().map(|d| DefinitionView {
        asset: d.asset.clone(),
        item_type: named(catalog, EnumKind::ItemType, d.item_type),
        equip_slot: named(catalog, EnumKind::EquipSlot, d.equip_slot),
        base_rarity: named(catalog, EnumKind::Rarity, d.base_rarity),
        classes: Flags {
            value: i64::from(d.class_mask),
            names: catalog
                .flag_names(EnumKind::HeroClass, i64::from(d.class_mask))
                .into_iter()
                .map(str::to_owned)
                .collect(),
        },
        max_stack: d.max_stack,
    });
    let (instance_state, instance) = match &slot.instance {
        InstanceState::None => ("none", None),
        InstanceState::Missing => ("missing", None),
        InstanceState::Present(i) => (
            "present",
            Some(InstanceView {
                item_level: i.item_level,
                rarity: named(catalog, EnumKind::Rarity, i.rarity),
                locked: i.locked,
                upgrade_level: i.upgrade_level,
                is_ancient: i.is_ancient,
                is_black_mist: i.is_black_mist,
                affixes: i
                    .affixes
                    .iter()
                    .map(|a| AffixView {
                        stat: named(catalog, EnumKind::Stat, a.stat),
                        stat_label: None,
                        kind: named(catalog, EnumKind::ModifierKind, a.kind),
                        value: a.value,
                    })
                    .collect(),
            }),
        ),
    };
    ItemView {
        count: slot.count,
        uid: slot.uid.clone(),
        slot_locked: slot.slot_locked,
        definition,
        instance_state,
        instance,
        issues: slot.issues.clone(),
    }
}

/// 动作对该格子是否有实际效果。锁定状态取装备实例的锁定标志，没有装备实例时取格子锁定标志。
fn has_effect(action: Action, container: ContainerKind, slot: &Slot) -> bool {
    match action {
        Action::Mark => false,
        Action::Lock => {
            let locked = match &slot.instance {
                InstanceState::Present(i) => i.locked,
                _ => slot.slot_locked,
            };
            !locked
        }
        Action::MoveToStorage => container != ContainerKind::Storage,
        Action::MoveToInventory => container != ContainerKind::Inventory,
    }
}

/// 计算预览。
pub fn preview(snapshot: &Snapshot, compiled: &CompiledRuleSet, catalog: &EnumCatalog) -> Preview {
    let active: Vec<_> = compiled.active().collect();
    let mut per_rule: Vec<RuleCount> = active
        .iter()
        .map(|(entry, _)| RuleCount {
            rule_id: entry.id.clone(),
            matched: 0,
            unknown: 0,
        })
        .collect();
    let mut slots: Vec<(ContainerKind, &Slot)> = snapshot
        .containers
        .iter()
        .filter(|c| c.available)
        .flat_map(|c| c.slots.iter().map(move |s| (c.kind, s)))
        .collect();
    slots.sort_by_key(|(kind, slot)| (*kind, slot.index));

    let mut totals = Totals::default();
    let mut out = Vec::with_capacity(slots.len());
    for (container, slot) in slots {
        let evaluations: Vec<_> = active
            .iter()
            .map(|(_, rule)| evaluate(rule, container, slot))
            .collect();
        for (count, evaluation) in per_rule.iter_mut().zip(&evaluations) {
            match evaluation.verdict {
                Verdict::Match => count.matched += 1,
                Verdict::Unknown(_) => count.unknown += 1,
                Verdict::NoMatch => {}
            }
        }
        let (outcome, decider) = combine(evaluations.iter().map(|e| &e.verdict));
        let decider = decider.and_then(|i| active.get(i)).map(|(entry, _)| *entry);
        let action = match outcome {
            Outcome::Match => decider.map(|e| e.action),
            _ => None,
        };
        let planned = action.is_some_and(|a| has_effect(a, container, slot));
        match outcome {
            Outcome::Match => totals.matched += 1,
            Outcome::Unknown => totals.unknown += 1,
            Outcome::NoMatch => totals.no_match += 1,
        }
        if planned {
            totals.planned_writes += 1;
        }
        let explanations = active
            .iter()
            .zip(evaluations)
            .map(|((entry, _), evaluation)| {
                let verdict = evaluation.verdict.kind();
                let reasons = match evaluation.verdict {
                    Verdict::Unknown(reasons) => reasons,
                    _ => Vec::new(),
                };
                RuleExplanation {
                    rule_id: entry.id.clone(),
                    verdict,
                    reasons,
                    checks: evaluation.checks,
                }
            })
            .collect();
        out.push(SlotPreview {
            container,
            index: slot.index,
            outcome,
            rule_id: decider.map(|e| e.id.clone()),
            action,
            planned,
            name: None,
            asset: None,
            category: None,
            item: item_view(slot, catalog),
            explanations,
        });
    }
    let invalid_rules = compiled
        .rules
        .iter()
        .filter_map(|entry| match &entry.status {
            RuleStatus::Invalid(errors) => Some(InvalidRule {
                rule_id: entry.id.clone(),
                reasons: errors.iter().map(ToString::to_string).collect(),
            }),
            RuleStatus::Valid(_) => None,
        })
        .collect();
    Preview {
        complete: snapshot.complete && snapshot.containers.iter().all(|c| c.available),
        write_allowed: compiled.write_allowed(),
        slots: out,
        per_rule,
        totals,
        invalid_rules,
    }
}

fn label_named(named: &mut Named, kind: EnumKind, catalog: &ItemCatalog, language: &str) {
    named.label = named.name.as_deref().map(|constant| {
        catalog
            .enum_label(kind, constant, language)
            .unwrap_or(constant)
            .to_owned()
    });
}

/// 为预览附加显示名：每个有物品定义的格子附加 `name`，每条词条附加 `stat_label`，
/// 品质、物品类型与装备部位附加 `label`。`language` 为空时使用目录的默认语言。
/// 纯函数，不改变任何判定结果。
///
/// - 物品名：所选语言 → `English` → 资源名 → 物品类型常量名；都没有时不附加。
/// - 属性名与其他枚举名：所选语言 → `English` → 常量名；都没有时不附加。
pub fn label_preview(
    mut preview: Preview,
    catalog: &ItemCatalog,
    language: Option<&str>,
) -> Preview {
    let language = language.or(catalog.default_language()).unwrap_or(ENGLISH);
    for slot in &mut preview.slots {
        slot.asset = slot
            .item
            .definition
            .as_ref()
            .and_then(|d| d.asset.clone())
            .filter(|a| !a.is_empty());
        slot.category = slot.item.definition.as_ref().map(|d| {
            d.asset
                .as_deref()
                .and_then(|a| catalog.item_category(a))
                .or_else(|| {
                    d.item_type
                        .name
                        .as_deref()
                        .map(ItemCategory::from_item_type_name)
                })
                .unwrap_or(ItemCategory::Other)
        });
        slot.name = slot.item.definition.as_ref().and_then(|d| {
            let asset = d.asset.as_deref();
            asset
                .and_then(|a| catalog.item_name(a, language))
                .or(asset)
                .or(d.item_type.name.as_deref())
                .map(str::to_owned)
        });
        if let Some(definition) = &mut slot.item.definition {
            label_named(
                &mut definition.item_type,
                EnumKind::ItemType,
                catalog,
                language,
            );
            label_named(
                &mut definition.equip_slot,
                EnumKind::EquipSlot,
                catalog,
                language,
            );
            label_named(
                &mut definition.base_rarity,
                EnumKind::Rarity,
                catalog,
                language,
            );
        }
        if let Some(instance) = &mut slot.item.instance {
            label_named(&mut instance.rarity, EnumKind::Rarity, catalog, language);
            for affix in &mut instance.affixes {
                affix.stat_label = affix.stat.name.as_deref().map(|constant| {
                    catalog
                        .stat_name(constant, language)
                        .unwrap_or(constant)
                        .to_owned()
                });
            }
        }
    }
    preview
}
