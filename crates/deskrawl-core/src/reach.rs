//! 可达性（`docs/core-spec.md` 第 3.2 节）：`C` 条词条最多能同时满足多少条条件。
//!
//! 一条词条选择一个属性、一个数值类型和一个取值，满足的条件必须属性相同、数值类型相容
//! （条件 `kind` 为空时与任一数值类型相容），且取值落在各条件的闭区间内。
//!
//! 单条词条能同时满足的条件集合：对固定的（属性、数值类型），区间族在某点的覆盖集合总被某个
//! 有限端点的覆盖集合包含（取覆盖集合中下限的最大值；下限都是负无穷时取上限的最小值），
//! 所以只需枚举端点。条件中未出现的数值类型只能满足 `kind` 为空的条件，被任一出现过的数值类型
//! 支配，但没有出现过的数值类型时仍需考虑。多条词条的组合在不超过 16 条条件的子集上做广度
//! 搜索；每条条件最多需要一条词条，因此搜索步数不超过 `min(C, 条件数)`。

use std::collections::BTreeMap;

use crate::catalog::{EnumCatalog, EnumKind};
use crate::model::Snapshot;
use crate::rules::{MAX_STATS, StatCondition};

/// 规则限定的品质全部有容量时，返回容量最大的品质名与容量（并列时取列表中靠前的）；否则 `None`。
pub fn rule_capacity<'a>(
    rarities: &'a [String],
    capacity: &BTreeMap<String, u32>,
) -> Option<(&'a str, u32)> {
    let mut best: Option<(&str, u32)> = None;
    for rarity in rarities {
        let cap = *capacity.get(rarity)?;
        if best.is_none_or(|(_, b)| cap > b) {
            best = Some((rarity.as_str(), cap));
        }
    }
    best
}

/// 单条词条可能同时满足的极大条件集合（位掩码）。
pub fn single_affix_masks(conditions: &[StatCondition]) -> Vec<u32> {
    let mut masks: Vec<u32> = Vec::new();
    let mut stats: Vec<&str> = conditions.iter().map(|c| c.stat.as_str()).collect();
    stats.sort_unstable();
    stats.dedup();
    for stat in stats {
        let of_stat: Vec<usize> = (0..conditions.len())
            .filter(|&i| conditions[i].stat == stat)
            .collect();
        let mut kinds: Vec<Option<&str>> = of_stat
            .iter()
            .filter_map(|&i| conditions[i].kind.as_deref().map(Some))
            .collect();
        kinds.sort_unstable();
        kinds.dedup();
        if kinds.is_empty() {
            kinds.push(None);
        }
        for kind in kinds {
            let compatible: Vec<usize> = of_stat
                .iter()
                .copied()
                .filter(|&i| conditions[i].kind.is_none() || conditions[i].kind.as_deref() == kind)
                .collect();
            for &e in &compatible {
                let (lo, hi) = conditions[e].interval();
                for point in [lo, hi] {
                    if !point.is_finite() {
                        continue;
                    }
                    let mask = compatible
                        .iter()
                        .filter(|&&i| conditions[i].accepts(point))
                        .fold(0u32, |m, &i| m | (1 << i));
                    masks.push(mask);
                }
            }
        }
    }
    masks.sort_unstable();
    masks.dedup();
    let maximal: Vec<u32> = masks
        .iter()
        .copied()
        .filter(|&m| m != 0 && !masks.iter().any(|&o| o != m && o & m == m))
        .collect();
    maximal
}

/// `capacity` 条词条最多能同时满足的条件数。条件超过 [`MAX_STATS`] 条时只计算前 16 条。
pub fn max_hits(conditions: &[StatCondition], capacity: u32) -> u32 {
    let conditions = &conditions[..conditions.len().min(MAX_STATS)];
    let n = conditions.len();
    if n == 0 || capacity == 0 {
        return 0;
    }
    let options = single_affix_masks(conditions);
    let mut reached = vec![false; 1usize << n];
    reached[0] = true;
    let mut frontier = vec![0u32];
    let mut best = 0;
    let steps = (capacity as usize).min(n);
    for _ in 0..steps {
        let mut next = Vec::new();
        for &m in &frontier {
            for &o in &options {
                let u = m | o;
                if !reached[u as usize] {
                    reached[u as usize] = true;
                    best = best.max(u.count_ones());
                    next.push(u);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    best
}

/// 快照中每个品质（按枚举常量名）的装备实例出现过的最多词条数，供界面建议 `affix_capacity`。
/// 目录中没有名称的品质数值不计入。
pub fn observed_capacity(snapshot: &Snapshot, catalog: &EnumCatalog) -> BTreeMap<String, u32> {
    let mut out: BTreeMap<String, u32> = BTreeMap::new();
    for container in &snapshot.containers {
        for slot in &container.slots {
            let Some(instance) = slot.instance.instance() else {
                continue;
            };
            let Some(name) = catalog.name_of(EnumKind::Rarity, i64::from(instance.rarity)) else {
                continue;
            };
            let count = u32::try_from(instance.affixes.len()).unwrap_or(u32::MAX);
            let entry = out.entry(name.to_owned()).or_insert(0);
            *entry = (*entry).max(count);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Op;

    fn cond(
        stat: &str,
        kind: Option<&str>,
        op: Op,
        value: f32,
        value2: Option<f32>,
    ) -> StatCondition {
        StatCondition {
            stat: stat.to_owned(),
            kind: kind.map(str::to_owned),
            op,
            value,
            value2,
        }
    }

    #[test]
    fn capacity_requires_all_rarities() {
        let cap = BTreeMap::from([("RarityEpic".to_owned(), 4), ("RarityLegend".to_owned(), 5)]);
        let both = ["RarityEpic".to_owned(), "RarityLegend".to_owned()];
        assert_eq!(rule_capacity(&both, &cap), Some(("RarityLegend", 5)));
        let partial = ["RarityEpic".to_owned(), "RarityRare".to_owned()];
        assert_eq!(rule_capacity(&partial, &cap), None);
        assert_eq!(rule_capacity(&[], &cap), None);
    }

    #[test]
    fn overlapping_intervals_share_one_affix() {
        let c = [
            cond("StatA", None, Op::Gte, 5.0, None),
            cond("StatA", None, Op::Lte, 10.0, None),
            cond("StatA", None, Op::Between, 7.0, Some(8.0)),
        ];
        assert_eq!(max_hits(&c, 1), 3);
        let disjoint = [
            cond("StatA", None, Op::Gte, 10.0, None),
            cond("StatA", None, Op::Lte, 5.0, None),
        ];
        assert_eq!(max_hits(&disjoint, 1), 1);
        assert_eq!(max_hits(&disjoint, 2), 2);
    }

    #[test]
    fn null_kind_matches_any_kind() {
        let c = [
            cond("StatA", Some("KindFlat"), Op::Gte, 1.0, None),
            cond("StatA", Some("KindPercent"), Op::Gte, 1.0, None),
            cond("StatA", None, Op::Gte, 1.0, None),
        ];
        assert_eq!(max_hits(&c, 1), 2);
        assert_eq!(max_hits(&c, 2), 3);
    }

    #[test]
    fn capacity_one_two_stats() {
        let c = [
            cond("StatA", None, Op::Gte, 1.0, None),
            cond("StatB", None, Op::Gte, 1.0, None),
        ];
        assert_eq!(max_hits(&c, 1), 1);
        assert_eq!(max_hits(&c, 0), 0);
        assert_eq!(max_hits(&[], 5), 0);
    }
}
