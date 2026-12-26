//! 三值判定（`docs/core-spec.md` 第 4、4.1 节）。
//!
//! 数据缺失只会导致 `Unknown`，永远不会因此得出 `Match`。过滤之间按三值逻辑取与：任一确定
//! 不满足即 `NoMatch`；否则任一未知即 `Unknown`；全部满足才计算词条条件。

use serde::Serialize;

use crate::compile::CompiledRule;
use crate::model::{ContainerKind, InstanceState, Slot};
use crate::rules::EquipOwner;

/// 单条规则对单个格子的判定结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// 命中。
    Match,
    /// 未命中。
    NoMatch,
    /// 数据缺失，无法确定；附原因。
    Unknown(Vec<String>),
}

impl Verdict {
    /// 结果种类（不含原因）。
    pub fn kind(&self) -> VerdictKind {
        match self {
            Verdict::Match => VerdictKind::Match,
            Verdict::NoMatch => VerdictKind::NoMatch,
            Verdict::Unknown(_) => VerdictKind::Unknown,
        }
    }
}

/// 判定结果种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictKind {
    /// 命中。
    Match,
    /// 未命中。
    NoMatch,
    /// 未知。
    Unknown,
}

/// 三值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tri {
    /// 满足。
    True,
    /// 不满足。
    False,
    /// 未知。
    Unknown,
}

impl Tri {
    fn from_bool(b: bool) -> Self {
        if b { Tri::True } else { Tri::False }
    }
}

/// 被检查的过滤或条件。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "subject", rename_all = "snake_case")]
pub enum Subject {
    /// 容器。
    Container,
    /// 格子数据（物品定义存在且没有读取问题）。
    Item,
    /// 物品类型。
    ItemType,
    /// 装备部位。
    EquipSlot,
    /// 装备归属（角色装备 / 仆从装备）。
    EquipOwner,
    /// 职业。
    Class,
    /// 装备实例存在。
    Instance,
    /// 品质。
    Rarity,
    /// 等级。
    Level,
    /// 装备实例的锁定标志。
    Locked,
    /// 远古标志。
    Ancient,
    /// 第 `index` 条词条条件。
    Stat {
        /// 条件下标。
        index: u32,
    },
    /// 条件命中数量。
    Hits {
        /// 为真的条件数。
        hits: u32,
        /// 未知的条件数。
        unknown: u32,
        /// 至少命中的条件数。
        min_hits: u32,
    },
}

/// 一项检查的结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    /// 检查对象。
    #[serde(flatten)]
    pub subject: Subject,
    /// 结果。
    pub result: Tri,
    /// 相关的词条下标：条件为真时是满足条件的词条，未知时是数值缺失的相容词条。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub affixes: Vec<u32>,
}

impl Check {
    fn new(subject: Subject, result: Tri) -> Self {
        Self {
            subject,
            result,
            affixes: Vec::new(),
        }
    }
}

/// 判定结果与解释。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evaluation {
    /// 结果。
    pub verdict: Verdict,
    /// 每项过滤与条件的结果，按判定顺序。
    pub checks: Vec<Check>,
}

#[derive(Default)]
struct Acc {
    checks: Vec<Check>,
    reasons: Vec<String>,
    no_match: bool,
    unknown: bool,
}

impl Acc {
    fn push(&mut self, subject: Subject, result: Tri) {
        self.record(Check::new(subject, result));
    }

    fn record(&mut self, check: Check) {
        match check.result {
            Tri::True => {}
            Tri::False => self.no_match = true,
            Tri::Unknown => self.unknown = true,
        }
        self.checks.push(check);
    }

    fn unknown(&mut self, subject: Subject, reason: impl Into<String>) {
        self.push(subject, Tri::Unknown);
        self.reasons.push(reason.into());
    }

    fn finish(self) -> Evaluation {
        let verdict = if self.no_match {
            Verdict::NoMatch
        } else if self.unknown {
            Verdict::Unknown(self.reasons)
        } else {
            Verdict::Match
        };
        Evaluation {
            verdict,
            checks: self.checks,
        }
    }
}

fn index_u32(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

/// 判定单条规则对单个格子的结果。
pub fn evaluate(rule: &CompiledRule, container: ContainerKind, slot: &Slot) -> Evaluation {
    let mut acc = Acc::default();
    if !rule.containers.is_empty() {
        let inside = rule.containers.contains(&container);
        acc.push(Subject::Container, Tri::from_bool(inside));
        if !inside {
            return acc.finish();
        }
    }
    let item = match &slot.item {
        Some(item) if slot.issues.is_empty() => item,
        _ => {
            acc.push(Subject::Item, Tri::Unknown);
            if slot.item.is_none() {
                acc.reasons.push("格子没有物品定义".to_owned());
            }
            if !slot.issues.is_empty() {
                acc.reasons
                    .push(format!("格子读取有问题：{}", slot.issues.join("；")));
            }
            return acc.finish();
        }
    };

    if !rule.item_types.is_empty() {
        let ok = rule.item_types.contains(&i64::from(item.item_type));
        acc.push(Subject::ItemType, Tri::from_bool(ok));
    }
    if !rule.equip_slots.is_empty() {
        let ok = rule.equip_slots.contains(&i64::from(item.equip_slot));
        acc.push(Subject::EquipSlot, Tri::from_bool(ok));
    }
    if let Some(owner) = rule.equip_owner {
        let actual = if Some(i64::from(item.equip_slot)) == rule.minion_equip_slot {
            EquipOwner::Minion
        } else {
            EquipOwner::Character
        };
        acc.push(Subject::EquipOwner, Tri::from_bool(actual == owner));
    }
    if let Some(mask) = rule.class_mask {
        acc.push(
            Subject::Class,
            Tri::from_bool(mask & i64::from(item.class_mask) != 0),
        );
    }

    let needs_instance = rule.level.min.is_some()
        || rule.level.max.is_some()
        || rule.locked.is_some()
        || rule.ancient.is_some()
        || !rule.stats.is_empty();
    let instance = match &slot.instance {
        InstanceState::None => {
            if needs_instance {
                acc.push(Subject::Instance, Tri::False);
            }
            if !rule.rarities.is_empty() {
                let ok = rule.rarities.contains(&i64::from(item.base_rarity));
                acc.push(Subject::Rarity, Tri::from_bool(ok));
            }
            return acc.finish();
        }
        InstanceState::Missing => {
            if needs_instance || !rule.rarities.is_empty() {
                acc.unknown(Subject::Instance, "格子有 uid，但注册表中查不到装备实例");
            }
            return acc.finish();
        }
        InstanceState::Present(instance) => instance,
    };
    if needs_instance {
        acc.push(Subject::Instance, Tri::True);
    }
    if !rule.rarities.is_empty() {
        let ok = rule.rarities.contains(&i64::from(instance.rarity));
        acc.push(Subject::Rarity, Tri::from_bool(ok));
    }
    if rule.level.min.is_some() || rule.level.max.is_some() {
        let level = i64::from(instance.item_level);
        let ok =
            rule.level.min.is_none_or(|m| level >= m) && rule.level.max.is_none_or(|m| level <= m);
        acc.push(Subject::Level, Tri::from_bool(ok));
    }
    if let Some(want) = rule.locked {
        acc.push(Subject::Locked, Tri::from_bool(instance.locked == want));
    }
    if let Some(want) = rule.ancient {
        match instance.is_ancient {
            Some(actual) => acc.push(Subject::Ancient, Tri::from_bool(actual == want)),
            None => acc.unknown(Subject::Ancient, "装备实例没有远古标志"),
        }
    }
    if rule.stats.is_empty() {
        return acc.finish();
    }

    let mut hits = 0u32;
    let mut unknown = 0u32;
    let mut unknown_reasons = Vec::new();
    for (i, condition) in rule.stats.iter().enumerate() {
        let compatible = || {
            instance
                .affixes
                .iter()
                .enumerate()
                .filter(|(_, a)| condition.compatible(a.stat, a.kind))
        };
        let satisfied: Vec<u32> = compatible()
            .filter(|(_, a)| {
                a.value
                    .is_some_and(|v| v.is_finite() && condition.accepts(v))
            })
            .map(|(j, _)| index_u32(j))
            .collect();
        let (result, affixes) = if !satisfied.is_empty() {
            hits += 1;
            (Tri::True, satisfied)
        } else {
            let missing: Vec<u32> = compatible()
                .filter(|(_, a)| a.value.is_none_or(|v| !v.is_finite()))
                .map(|(j, _)| index_u32(j))
                .collect();
            if missing.is_empty() {
                (Tri::False, missing)
            } else {
                unknown += 1;
                unknown_reasons.push(format!(
                    "条件 {i} 依赖数值缺失的词条 {}",
                    missing
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join("、")
                ));
                (Tri::Unknown, missing)
            }
        };
        // 单条条件的结果只用于解释，判定由命中数量决定。
        acc.checks.push(Check {
            subject: Subject::Stat {
                index: index_u32(i),
            },
            result,
            affixes,
        });
    }
    let min_hits = rule.min_hits;
    let result = if hits >= min_hits {
        Tri::True
    } else if hits + unknown >= min_hits {
        acc.reasons.extend(unknown_reasons);
        Tri::Unknown
    } else {
        Tri::False
    };
    acc.push(
        Subject::Hits {
            hits,
            unknown,
            min_hits,
        },
        result,
    );
    acc.finish()
}

/// 规则组合后的格子结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// 某条规则命中且之前没有未知规则。
    Match,
    /// 第一条命中规则之前有未知规则，或没有命中规则但有未知规则。
    Unknown,
    /// 无规则命中。
    NoMatch,
}

/// 按规则顺序合并判定结果：返回最终结果与决定它的规则下标（`Match` 为命中规则，
/// `Unknown` 为第一条未知规则）。
pub fn combine<'a>(verdicts: impl IntoIterator<Item = &'a Verdict>) -> (Outcome, Option<usize>) {
    let mut first_unknown = None;
    for (i, verdict) in verdicts.into_iter().enumerate() {
        match verdict {
            Verdict::Match => {
                return match first_unknown {
                    None => (Outcome::Match, Some(i)),
                    Some(u) => (Outcome::Unknown, Some(u)),
                };
            }
            Verdict::Unknown(_) => {
                first_unknown.get_or_insert(i);
            }
            Verdict::NoMatch => {}
        }
    }
    match first_unknown {
        Some(u) => (Outcome::Unknown, Some(u)),
        None => (Outcome::NoMatch, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combine_follows_rule_order() {
        let u = Verdict::Unknown(vec![]);
        let m = Verdict::Match;
        let n = Verdict::NoMatch;
        assert_eq!(combine([&n, &m, &u]), (Outcome::Match, Some(1)));
        assert_eq!(combine([&n, &u, &m]), (Outcome::Unknown, Some(1)));
        assert_eq!(combine([&n, &u]), (Outcome::Unknown, Some(1)));
        assert_eq!(combine([&n, &n]), (Outcome::NoMatch, None));
        assert_eq!(combine(std::iter::empty()), (Outcome::NoMatch, None));
    }
}
