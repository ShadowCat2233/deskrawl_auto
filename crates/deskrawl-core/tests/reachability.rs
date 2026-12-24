//! 可达性（`docs/core-spec.md` 第 3.2 节）：`max_hits` 与暴力枚举一致，以及典型例子。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;

use deskrawl_core::{
    Affix, Container, ContainerKind, Instance, InstanceState, ItemDef, Op, Slot, Snapshot,
    StatCondition, max_hits, observed_capacity,
};
use support::Rng;

const GROUPS: usize = 2500;
const STATS: [&str; 3] = ["StatA", "StatB", "StatC"];
const KINDS: [&str; 2] = ["KindFlat", "KindPercent"];

fn cond(stat: &str, kind: Option<&str>, op: Op, value: f32, value2: Option<f32>) -> StatCondition {
    StatCondition {
        stat: stat.to_owned(),
        kind: kind.map(str::to_owned),
        op,
        value,
        value2,
    }
}

fn random_conditions(rng: &mut Rng, max_len: u64) -> Vec<StatCondition> {
    let n = 1 + rng.below(max_len) as usize;
    (0..n)
        .map(|_| {
            let stat = *rng.pick(&STATS);
            let kind = if rng.chance(1, 3) {
                None
            } else {
                Some(*rng.pick(&KINDS))
            };
            let a = rng.range(0, 6) as f32;
            match rng.below(3) {
                0 => cond(stat, kind, Op::Gte, a, None),
                1 => cond(stat, kind, Op::Lte, a, None),
                _ => {
                    let b = rng.range(a as i64, 6) as f32;
                    cond(stat, kind, Op::Between, a, Some(b))
                }
            }
        })
        .collect()
}

/// 暴力枚举：词条在全部属性（含条件中没有的）、全部数值类型（含条件中没有的）与覆盖所有
/// 整数端点及其间隔的取值网格上任意选择，再在至多 `min(C, n)` 条词条的组合中取并集最大者。
fn brute_force(conditions: &[StatCondition], capacity: u32) -> u32 {
    let stats = ["StatA", "StatB", "StatC", "StatFresh"];
    let kinds = ["KindFlat", "KindPercent", "KindFresh"];
    let mut masks: Vec<u32> = Vec::new();
    for stat in stats {
        for kind in kinds {
            for step in -2..=14 {
                let v = step as f32 * 0.5;
                let mask = conditions
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| {
                        c.stat == stat
                            && c.kind.as_deref().is_none_or(|k| k == kind)
                            && c.accepts(v)
                    })
                    .fold(0u32, |m, (i, _)| m | (1 << i));
                masks.push(mask);
            }
        }
    }
    masks.sort_unstable();
    masks.dedup();
    // 用超集替换子集不会减少并集，只保留极大者以缩小搜索。
    let maximal: Vec<u32> = masks
        .iter()
        .copied()
        .filter(|&m| m != 0 && !masks.iter().any(|&o| o != m && o & m == m))
        .collect();
    let k = (capacity as usize).min(conditions.len());
    fn search(options: &[u32], start: usize, left: usize, union: u32) -> u32 {
        let mut best = union.count_ones();
        if left == 0 {
            return best;
        }
        for i in start..options.len() {
            best = best.max(search(options, i + 1, left - 1, union | options[i]));
        }
        best
    }
    search(&maximal, 0, k, 0)
}

#[test]
fn max_hits_matches_brute_force() {
    let mut rng = Rng::new(0xC0FF_EE00_0001);
    for group in 0..GROUPS {
        let conditions = random_conditions(&mut rng, if group % 5 == 0 { 9 } else { 6 });
        let capacity = if rng.chance(1, 20) {
            32
        } else {
            1 + rng.below(6) as u32
        };
        let fast = max_hits(&conditions, capacity);
        let slow = brute_force(&conditions, capacity);
        assert_eq!(
            fast, slow,
            "第 {group} 组不一致：容量 {capacity}，条件 {conditions:?}"
        );
    }
}

#[test]
fn sixteen_conditions_are_fast_and_bounded() {
    let mut rng = Rng::new(0x5151_0016);
    for _ in 0..20 {
        let mut conditions = random_conditions(&mut rng, 1);
        while conditions.len() < 16 {
            conditions.extend(random_conditions(&mut rng, 1));
        }
        for capacity in [1, 3, 16, 32] {
            let hits = max_hits(&conditions, capacity);
            assert!(hits <= 16);
            assert!(hits >= capacity.min(1));
        }
        assert!(max_hits(&conditions, 32) >= max_hits(&conditions, 3));
    }
}

#[test]
fn same_stat_intersecting_and_disjoint() {
    let intersecting = [
        cond("StatA", None, Op::Gte, 2.0, None),
        cond("StatA", None, Op::Lte, 4.0, None),
        cond("StatA", None, Op::Between, 3.0, Some(5.0)),
    ];
    assert_eq!(max_hits(&intersecting, 1), 3);
    let disjoint = [
        cond("StatA", None, Op::Gte, 5.0, None),
        cond("StatA", None, Op::Lte, 2.0, None),
        cond("StatA", None, Op::Between, 3.0, Some(4.0)),
    ];
    assert_eq!(max_hits(&disjoint, 1), 1);
    assert_eq!(max_hits(&disjoint, 2), 2);
    assert_eq!(max_hits(&disjoint, 3), 3);
    let touching = [
        cond("StatA", None, Op::Gte, 3.0, None),
        cond("StatA", None, Op::Lte, 3.0, None),
    ];
    assert_eq!(max_hits(&touching, 1), 2);
}

#[test]
fn null_kind_mixed_with_specific_kinds() {
    let mixed = [
        cond("StatA", Some("KindFlat"), Op::Gte, 1.0, None),
        cond("StatA", Some("KindPercent"), Op::Gte, 1.0, None),
        cond("StatA", None, Op::Gte, 1.0, None),
        cond("StatB", None, Op::Lte, 0.0, None),
    ];
    assert_eq!(max_hits(&mixed, 1), 2);
    assert_eq!(max_hits(&mixed, 2), 3);
    assert_eq!(max_hits(&mixed, 3), 4);
    let only_null = [
        cond("StatA", None, Op::Gte, 1.0, None),
        cond("StatA", None, Op::Lte, 1.0, None),
    ];
    assert_eq!(max_hits(&only_null, 1), 2);
}

#[test]
fn user_requirement_capacity_one_two_stats() {
    let c = [
        cond("StatA", None, Op::Gte, 1.0, None),
        cond("StatB", None, Op::Gte, 1.0, None),
    ];
    assert_eq!(max_hits(&c, 1), 1);
    assert!(2 > max_hits(&c, 1));
}

#[test]
fn observed_capacity_per_rarity() {
    let catalog = support::catalog();
    let item = ItemDef {
        asset: None,
        item_type: 0,
        equip_slot: 1,
        base_rarity: 2,
        class_mask: 1,
        max_stack: 1,
    };
    let instance = |rarity: i32, n: usize| {
        InstanceState::Present(Instance {
            item_level: 1,
            rarity,
            locked: false,
            affixes: vec![
                Affix {
                    stat: 10,
                    kind: 0,
                    value: Some(1.0),
                };
                n
            ],
            upgrade_level: None,
            is_ancient: None,
            is_black_mist: None,
        })
    };
    let slot = |index: u32, state: InstanceState| Slot {
        index,
        count: 1,
        uid: Some(format!("u{index}")),
        slot_locked: false,
        item: Some(item.clone()),
        instance: state,
        issues: Vec::new(),
    };
    let snapshot = Snapshot {
        captured_at: String::new(),
        complete: true,
        issues: Vec::new(),
        containers: vec![
            Container {
                kind: ContainerKind::Inventory,
                available: true,
                slot_count: 10,
                slots: vec![
                    slot(0, instance(2, 3)),
                    slot(1, instance(3, 5)),
                    slot(2, InstanceState::Missing),
                ],
            },
            Container {
                kind: ContainerKind::Storage,
                available: true,
                slot_count: 10,
                slots: vec![slot(0, instance(2, 4)), slot(1, instance(99, 7))],
            },
        ],
    };
    assert_eq!(
        observed_capacity(&snapshot, &catalog),
        BTreeMap::from([("RarityEpic".to_owned(), 4), ("RarityLegend".to_owned(), 5)])
    );
}
