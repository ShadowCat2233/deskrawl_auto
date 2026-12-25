//! 规则编译（`docs/core-spec.md` 第 3.3 节）：把规则中的常量名经枚举目录解析为数值。
//!
//! 结构、字段约束与可达性错误阻止编译；名称无法解析只令对应规则无效，不阻止加载文档。

use crate::catalog::{EnumCatalog, EnumKind};
use crate::error::RuleError;
use crate::model::ContainerKind;
use crate::rules::{Action, EquipOwner, LevelRange, Op, Rule, RuleSet, StatCondition};

/// 编译后的词条条件。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompiledCondition {
    /// 属性枚举值。
    pub stat: i64,
    /// 数值类型枚举值；`None` 不限。
    pub kind: Option<i64>,
    /// 运算。
    pub op: Op,
    /// 比较值（`between` 时为下限）。
    pub value: f32,
    /// `between` 的上限。
    pub value2: Option<f32>,
}

impl CompiledCondition {
    /// 数值是否满足运算（以 `f32` 比较）。
    pub fn accepts(&self, v: f32) -> bool {
        match self.op {
            Op::Gte => v >= self.value,
            Op::Lte => v <= self.value,
            Op::Between => self.value <= v && v <= self.value2.unwrap_or(self.value),
        }
    }

    /// 词条的属性与数值类型是否与条件相容。
    pub fn compatible(&self, stat: i32, kind: i32) -> bool {
        self.stat == i64::from(stat) && self.kind.is_none_or(|k| k == i64::from(kind))
    }
}

/// 编译后的规则（判定所需部分）。列表为空表示不限。
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledRule {
    /// 容器。
    pub containers: Vec<ContainerKind>,
    /// 物品类型值。
    pub item_types: Vec<i64>,
    /// 装备部位值。
    pub equip_slots: Vec<i64>,
    /// 品质值。
    pub rarities: Vec<i64>,
    /// 职业掩码（各职业按位或）；`None` 不限。
    pub class_mask: Option<i64>,
    /// 等级区间。
    pub level: LevelRange,
    /// 装备实例的锁定标志。
    pub locked: Option<bool>,
    /// 远古标志。
    pub ancient: Option<bool>,
    /// 装备归属；`None` 不限。
    pub equip_owner: Option<EquipOwner>,
    /// 仆从装备的部位枚举值（判定装备归属时使用）；枚举目录中没有 `Minion` 时为 `None`。
    pub minion_equip_slot: Option<i64>,
    /// 词条条件。
    pub stats: Vec<CompiledCondition>,
    /// 至少命中的条件数。
    pub min_hits: u32,
}

/// 规则的编译状态。
#[derive(Debug, Clone, PartialEq)]
pub enum RuleStatus {
    /// 有效。
    Valid(CompiledRule),
    /// 名称无法解析，不参与判定。
    Invalid(Vec<RuleError>),
}

/// 一条编译后的规则及其元数据。
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledEntry {
    /// 规则 ID。
    pub id: String,
    /// 规则名。
    pub name: String,
    /// 是否启用。
    pub enabled: bool,
    /// 动作。
    pub action: Action,
    /// 编译状态。
    pub status: RuleStatus,
}

impl CompiledEntry {
    /// 已启用且有效时返回编译结果。
    pub fn active(&self) -> Option<&CompiledRule> {
        match &self.status {
            RuleStatus::Valid(rule) if self.enabled => Some(rule),
            _ => None,
        }
    }
}

/// 编译后的规则集，规则按文档顺序。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CompiledRuleSet {
    /// 规则。
    pub rules: Vec<CompiledEntry>,
}

impl CompiledRuleSet {
    /// 是否允许写操作：任一已启用规则无效时为 `false`。M7 的写操作必须检查它。
    pub fn write_allowed(&self) -> bool {
        !self
            .rules
            .iter()
            .any(|r| r.enabled && matches!(r.status, RuleStatus::Invalid(_)))
    }

    /// 已启用且有效的规则，按文档顺序。
    pub fn active(&self) -> impl Iterator<Item = (&CompiledEntry, &CompiledRule)> {
        self.rules.iter().filter_map(|e| e.active().map(|r| (e, r)))
    }
}

impl RuleSet {
    /// 校验并编译。结构、字段约束或可达性有误时返回全部错误；名称无法解析的规则标记为无效。
    pub fn compile(&self, catalog: &EnumCatalog) -> Result<CompiledRuleSet, Vec<RuleError>> {
        self.validate()?;
        let rules = self
            .rules
            .iter()
            .enumerate()
            .map(|(index, rule)| compile_rule(rule, catalog, &format!("rules[{index}]")))
            .collect();
        Ok(CompiledRuleSet { rules })
    }
}

fn compile_rule(rule: &Rule, catalog: &EnumCatalog, path: &str) -> CompiledEntry {
    let mut errors = Vec::new();
    let mut resolve = |kind: EnumKind, names: &[String], field: &str| -> Vec<i64> {
        let mut values = Vec::with_capacity(names.len());
        for (i, name) in names.iter().enumerate() {
            match catalog.value_of(kind, name) {
                Some(v) => values.push(v),
                None => errors.push(RuleError::new(
                    format!("{path}.{field}[{i}]"),
                    format!("{} {name} 不在枚举目录中", kind.label()),
                )),
            }
        }
        values
    };
    let filter = &rule.filter;
    let item_types = resolve(EnumKind::ItemType, &filter.item_types, "filter.item_types");
    let equip_slots = resolve(
        EnumKind::EquipSlot,
        &filter.equip_slots,
        "filter.equip_slots",
    );
    let rarities = resolve(EnumKind::Rarity, &filter.rarities, "filter.rarities");
    let classes = resolve(EnumKind::HeroClass, &filter.classes, "filter.classes");
    let class_mask = (!filter.classes.is_empty()).then(|| classes.iter().fold(0, |m, v| m | v));
    let stats: Vec<CompiledCondition> = rule
        .stats
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            compile_condition(c, catalog, &format!("{path}.stats[{i}]"), &mut errors)
        })
        .collect();
    let minion_equip_slot = catalog.value_of(EnumKind::EquipSlot, "Minion");
    if filter.equip_owner.is_some() && minion_equip_slot.is_none() {
        errors.push(RuleError::new(
            format!("{path}.filter.equip_owner"),
            "枚举目录中没有装备部位 Minion，无法按装备归属判定",
        ));
    }
    let status = if errors.is_empty() {
        RuleStatus::Valid(CompiledRule {
            containers: filter.containers.clone(),
            item_types,
            equip_slots,
            rarities,
            class_mask,
            level: filter.level,
            locked: filter.locked,
            ancient: filter.ancient,
            equip_owner: filter.equip_owner,
            minion_equip_slot,
            stats,
            min_hits: rule.min_hits,
        })
    } else {
        RuleStatus::Invalid(errors)
    };
    CompiledEntry {
        id: rule.id.clone(),
        name: rule.name.clone(),
        enabled: rule.enabled,
        action: rule.action,
        status,
    }
}

fn compile_condition(
    condition: &StatCondition,
    catalog: &EnumCatalog,
    path: &str,
    errors: &mut Vec<RuleError>,
) -> Option<CompiledCondition> {
    let stat = catalog.value_of(EnumKind::Stat, &condition.stat);
    if stat.is_none() {
        errors.push(RuleError::new(
            format!("{path}.stat"),
            format!("属性 {} 不在枚举目录中", condition.stat),
        ));
    }
    let kind = match &condition.kind {
        None => Some(None),
        Some(name) => match catalog.value_of(EnumKind::ModifierKind, name) {
            Some(v) => Some(Some(v)),
            None => {
                errors.push(RuleError::new(
                    format!("{path}.kind"),
                    format!("数值类型 {name} 不在枚举目录中"),
                ));
                None
            }
        },
    };
    Some(CompiledCondition {
        stat: stat?,
        kind: kind?,
        op: condition.op,
        value: condition.value,
        value2: condition.value2,
    })
}
