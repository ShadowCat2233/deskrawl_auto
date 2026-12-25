//! 三值判定（`docs/core-spec.md` 第 4、4.1 节）：属性测试与逐步骤的例子。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use deskrawl_core::{
    Action, Affix, CompiledCondition, CompiledEntry, CompiledRule, CompiledRuleSet, Container,
    ContainerKind, Instance, InstanceState, ItemDef, LevelRange, Op, Outcome, RuleStatus, Slot,
    Snapshot, Subject, Tri, Verdict, combine, evaluate, preview,
};
use support::Rng;

const ITERATIONS: usize = 6000;

fn random_subset(rng: &mut Rng, universe: &[i64]) -> Vec<i64> {
    if rng.chance(1, 2) {
        return Vec::new();
    }
    let picked: Vec<i64> = universe
        .iter()
        .copied()
        .filter(|_| rng.chance(1, 2))
        .collect();
    if picked.is_empty() {
        vec![*rng.pick(universe)]
    } else {
        picked
    }
}

fn random_rule(rng: &mut Rng) -> CompiledRule {
    let containers = match rng.below(4) {
        0 => vec![ContainerKind::Inventory],
        1 => vec![ContainerKind::Storage],
        2 => vec![ContainerKind::Inventory, ContainerKind::Storage],
        _ => Vec::new(),
    };
    let bound = |rng: &mut Rng| rng.chance(1, 3).then(|| rng.range(0, 10));
    let mut level = LevelRange {
        min: bound(rng),
        max: bound(rng),
    };
    if let (Some(lo), Some(hi)) = (level.min, level.max)
        && lo > hi
    {
        level = LevelRange {
            min: Some(hi),
            max: Some(lo),
        };
    }
    let n = rng.below(5) as usize;
    let stats: Vec<CompiledCondition> = (0..n)
        .map(|_| {
            let a = rng.range(0, 6) as f32;
            let (op, value2) = match rng.below(3) {
                0 => (Op::Gte, None),
                1 => (Op::Lte, None),
                _ => (Op::Between, Some(rng.range(a as i64, 6) as f32)),
            };
            CompiledCondition {
                stat: rng.range(10, 12),
                kind: rng.chance(1, 2).then(|| rng.range(0, 1)),
                op,
                value: a,
                value2,
            }
        })
        .collect();
    let min_hits = if n == 0 {
        0
    } else {
        rng.range(1, n as i64) as u32
    };
    CompiledRule {
        containers,
        item_types: random_subset(rng, &[0, 1, 2]),
        equip_slots: random_subset(rng, &[0, 1, 2]),
        rarities: random_subset(rng, &[0, 1, 2, 3]),
        class_mask: rng.chance(1, 3).then(|| *rng.pick(&[1, 2, 4, 3, 7])),
        level,
        locked: rng.chance(1, 4).then(|| rng.chance(1, 2)),
        ancient: rng.chance(1, 4).then(|| rng.chance(1, 2)),
        equip_owner: None,
        minion_equip_slot: None,
        stats,
        min_hits,
    }
}

fn random_value(rng: &mut Rng) -> f32 {
    rng.range(-1, 13) as f32 * 0.5
}

fn random_instance(rng: &mut Rng) -> Instance {
    let affixes = (0..rng.below(5))
        .map(|_| Affix {
            stat: rng.range(10, 13) as i32,
            kind: rng.range(0, 2) as i32,
            value: (!rng.chance(1, 5)).then(|| random_value(rng)),
        })
        .collect();
    Instance {
        item_level: rng.range(0, 10) as i32,
        rarity: rng.range(0, 3) as i32,
        locked: rng.chance(1, 2),
        affixes,
        upgrade_level: None,
        is_ancient: (!rng.chance(1, 5)).then(|| rng.chance(1, 2)),
        is_black_mist: None,
    }
}

fn random_item(rng: &mut Rng) -> ItemDef {
    ItemDef {
        asset: None,
        item_type: rng.range(0, 2) as i32,
        equip_slot: rng.range(0, 2) as i32,
        base_rarity: rng.range(0, 3) as i32,
        class_mask: *rng.pick(&[0, 1, 2, 4, 3, 5, 6, 7]),
        max_stack: 1,
    }
}

fn present_slot(rng: &mut Rng) -> Slot {
    Slot {
        index: rng.below(20) as u32,
        count: 1,
        uid: Some("uid".to_owned()),
        slot_locked: rng.chance(1, 2),
        item: Some(random_item(rng)),
        instance: InstanceState::Present(random_instance(rng)),
        issues: Vec::new(),
    }
}

fn random_slot(rng: &mut Rng) -> Slot {
    let mut slot = present_slot(rng);
    match rng.below(10) {
        0 => slot.item = None,
        1 => slot.issues.push("读取失败".to_owned()),
        2 => {
            slot.uid = None;
            slot.instance = InstanceState::None;
        }
        3 => slot.instance = InstanceState::Missing,
        _ => {}
    }
    slot
}

fn random_container(rng: &mut Rng) -> ContainerKind {
    if rng.chance(1, 2) {
        ContainerKind::Inventory
    } else {
        ContainerKind::Storage
    }
}

fn instance_mut(slot: &mut Slot) -> Option<&mut Instance> {
    match &mut slot.instance {
        InstanceState::Present(i) => Some(i),
        _ => None,
    }
}

fn hits_of(checks: &[deskrawl_core::Check]) -> Option<(u32, u32)> {
    checks.iter().find_map(|c| match c.subject {
        Subject::Hits { hits, unknown, .. } => Some((hits, unknown)),
        _ => None,
    })
}

#[test]
fn removing_values_never_creates_match() {
    let mut rng = Rng::new(0xDE5C_0001);
    for _ in 0..ITERATIONS {
        let rule = random_rule(&mut rng);
        let container = random_container(&mut rng);
        let slot = random_slot(&mut rng);
        let before = evaluate(&rule, container, &slot).verdict;
        let affix_count = slot.instance.instance().map_or(0, |i| i.affixes.len());
        for j in 0..affix_count {
            let mut changed = slot.clone();
            let instance = instance_mut(&mut changed).unwrap();
            if instance.affixes[j].value.is_none() {
                continue;
            }
            instance.affixes[j].value = None;
            let after = evaluate(&rule, container, &changed).verdict;
            if before != Verdict::Match {
                assert_ne!(after, Verdict::Match, "规则 {rule:?}\n格子 {slot:?}");
            }
        }
        let mut changed = slot.clone();
        if let Some(instance) = instance_mut(&mut changed)
            && instance.is_ancient.is_some()
        {
            instance.is_ancient = None;
            let after = evaluate(&rule, container, &changed).verdict;
            if before != Verdict::Match {
                assert_ne!(after, Verdict::Match);
            }
        }
    }
}

#[test]
fn filling_unknown_values_resolves_consistently() {
    let mut rng = Rng::new(0xDE5C_0002);
    let mut unknown_seen = 0;
    for _ in 0..ITERATIONS {
        let mut rule = random_rule(&mut rng);
        if rng.chance(1, 2) {
            // 放宽过滤，使条件计算（未知的主要来源）更常被执行。
            rule.containers.clear();
            rule.item_types.clear();
            rule.equip_slots.clear();
            rule.rarities.clear();
            rule.class_mask = None;
            rule.level = LevelRange::default();
            rule.locked = None;
        }
        let container = random_container(&mut rng);
        let slot = present_slot(&mut rng);
        let before = evaluate(&rule, container, &slot);
        let bounds = hits_of(&before.checks);
        if matches!(before.verdict, Verdict::Unknown(_)) {
            unknown_seen += 1;
        }
        for _ in 0..6 {
            let mut filled = slot.clone();
            let instance = instance_mut(&mut filled).unwrap();
            for affix in &mut instance.affixes {
                if affix.value.is_none() {
                    affix.value = Some(random_value(&mut rng));
                }
            }
            if instance.is_ancient.is_none() {
                instance.is_ancient = Some(rng.chance(1, 2));
            }
            let after = evaluate(&rule, container, &filled);
            match &before.verdict {
                Verdict::Match => assert_eq!(after.verdict, Verdict::Match),
                Verdict::NoMatch => assert_eq!(after.verdict, Verdict::NoMatch),
                Verdict::Unknown(reasons) => {
                    assert!(!reasons.is_empty());
                    assert!(
                        matches!(after.verdict, Verdict::Match | Verdict::NoMatch),
                        "填入数值后仍为 {:?}",
                        after.verdict
                    );
                }
            }
            if let (Some((hits, unknown)), Some((filled_hits, filled_unknown))) =
                (bounds, hits_of(&after.checks))
            {
                assert_eq!(filled_unknown, 0);
                assert!(hits <= filled_hits && filled_hits <= hits + unknown);
            }
        }
    }
    assert!(unknown_seen > 100, "未知样本过少：{unknown_seen}");
}

#[test]
fn missing_data_never_matches_instance_rules() {
    let mut rng = Rng::new(0xDE5C_0003);
    for _ in 0..ITERATIONS {
        let rule = random_rule(&mut rng);
        let container = random_container(&mut rng);
        let mut slot = random_slot(&mut rng);
        if rng.chance(1, 2) {
            slot.issues = vec!["读取失败".to_owned()];
        } else {
            slot.item = None;
        }
        let verdict = evaluate(&rule, container, &slot).verdict;
        assert_ne!(verdict, Verdict::Match);
    }
}

fn entry(id: usize, action: Action, rule: CompiledRule) -> CompiledEntry {
    CompiledEntry {
        id: format!("r{id}"),
        name: format!("规则 {id}"),
        enabled: true,
        action,
        status: RuleStatus::Valid(rule),
    }
}

#[test]
fn combination_blocks_writes_after_unknown() {
    let mut rng = Rng::new(0xDE5C_0004);
    let actions = [
        Action::Lock,
        Action::MoveToStorage,
        Action::MoveToInventory,
        Action::Mark,
    ];
    let mut blocked_seen = 0;
    for _ in 0..ITERATIONS {
        let count = 1 + rng.below(5) as usize;
        let rules: Vec<CompiledEntry> = (0..count)
            .map(|i| entry(i, *rng.pick(&actions), random_rule(&mut rng)))
            .collect();
        let compiled = CompiledRuleSet { rules };
        let container = random_container(&mut rng);
        let mut slot = random_slot(&mut rng);
        slot.index = 0;
        let verdicts: Vec<Verdict> = compiled
            .active()
            .map(|(_, r)| evaluate(r, container, &slot).verdict)
            .collect();
        let first_match = verdicts.iter().position(|v| *v == Verdict::Match);
        let unknown_before = verdicts
            .iter()
            .take(first_match.unwrap_or(verdicts.len()))
            .any(|v| matches!(v, Verdict::Unknown(_)));
        let snapshot = Snapshot {
            captured_at: String::new(),
            complete: true,
            issues: Vec::new(),
            containers: vec![Container {
                kind: container,
                available: true,
                slot_count: 1,
                slots: vec![slot],
            }],
        };
        let result = preview(&snapshot, &compiled, &support::catalog());
        let slot_preview = &result.slots[0];
        let (outcome, _) = combine(&verdicts);
        assert_eq!(slot_preview.outcome, outcome);
        if unknown_before {
            blocked_seen += 1;
            assert_eq!(slot_preview.outcome, Outcome::Unknown);
            assert!(!slot_preview.planned);
            assert_eq!(slot_preview.action, None);
            assert_eq!(result.totals.planned_writes, 0);
        } else if let Some(m) = first_match {
            assert_eq!(slot_preview.outcome, Outcome::Match);
            assert_eq!(
                slot_preview.rule_id.as_deref(),
                Some(compiled.rules[m].id.as_str())
            );
            assert_eq!(slot_preview.action, Some(compiled.rules[m].action));
        } else {
            assert!(!slot_preview.planned);
        }
        if slot_preview.planned {
            assert_eq!(slot_preview.outcome, Outcome::Match);
            assert_ne!(slot_preview.action, Some(Action::Mark));
        }
    }
    assert!(blocked_seen > 100, "前置未知样本过少：{blocked_seen}");
}

fn base_rule() -> CompiledRule {
    CompiledRule {
        containers: Vec::new(),
        item_types: Vec::new(),
        equip_slots: Vec::new(),
        rarities: Vec::new(),
        class_mask: None,
        level: LevelRange::default(),
        locked: None,
        ancient: None,
        equip_owner: None,
        minion_equip_slot: None,
        stats: Vec::new(),
        min_hits: 0,
    }
}

fn gear(affixes: Vec<Affix>) -> Slot {
    Slot {
        index: 0,
        count: 1,
        uid: Some("u".to_owned()),
        slot_locked: false,
        item: Some(ItemDef {
            asset: None,
            item_type: 0,
            equip_slot: 1,
            base_rarity: 1,
            class_mask: 3,
            max_stack: 1,
        }),
        instance: InstanceState::Present(Instance {
            item_level: 50,
            rarity: 3,
            locked: false,
            affixes,
            upgrade_level: Some(2),
            is_ancient: None,
            is_black_mist: Some(false),
        }),
        issues: Vec::new(),
    }
}

fn affix(stat: i32, kind: i32, value: Option<f32>) -> Affix {
    Affix { stat, kind, value }
}

fn gte(stat: i64, kind: Option<i64>, value: f32) -> CompiledCondition {
    CompiledCondition {
        stat,
        kind,
        op: Op::Gte,
        value,
        value2: None,
    }
}

const INV: ContainerKind = ContainerKind::Inventory;

#[test]
fn container_filter_comes_first() {
    let mut rule = base_rule();
    rule.containers = vec![ContainerKind::Storage];
    let mut slot = gear(vec![]);
    slot.item = None;
    let e = evaluate(&rule, INV, &slot);
    assert_eq!(e.verdict, Verdict::NoMatch);
    assert_eq!(e.checks.len(), 1);
    assert_eq!(e.checks[0].subject, Subject::Container);
}

#[test]
fn missing_item_or_issues_are_unknown() {
    let rule = base_rule();
    let mut slot = gear(vec![]);
    slot.item = None;
    assert!(matches!(
        evaluate(&rule, INV, &slot).verdict,
        Verdict::Unknown(_)
    ));
    let mut slot = gear(vec![]);
    slot.issues.push("装备实例：读取失败".to_owned());
    let Verdict::Unknown(reasons) = evaluate(&rule, INV, &slot).verdict else {
        panic!("应为未知");
    };
    assert!(reasons[0].contains("装备实例：读取失败"));
}

#[test]
fn definition_filters_and_class_mask() {
    let mut rule = base_rule();
    rule.class_mask = Some(4);
    assert_eq!(
        evaluate(&rule, INV, &gear(vec![])).verdict,
        Verdict::NoMatch
    );
    rule.class_mask = Some(6);
    assert_eq!(evaluate(&rule, INV, &gear(vec![])).verdict, Verdict::Match);
    rule.item_types = vec![2];
    let mut slot = gear(vec![]);
    slot.instance = InstanceState::Missing;
    rule.level.min = Some(1);
    assert_eq!(evaluate(&rule, INV, &slot).verdict, Verdict::NoMatch);
}

#[test]
fn instance_states() {
    let mut rule = base_rule();
    rule.stats = vec![gte(10, None, 1.0)];
    rule.min_hits = 1;
    let mut stackable = gear(vec![]);
    stackable.uid = None;
    stackable.instance = InstanceState::None;
    assert_eq!(evaluate(&rule, INV, &stackable).verdict, Verdict::NoMatch);
    let mut missing = gear(vec![]);
    missing.instance = InstanceState::Missing;
    assert!(matches!(
        evaluate(&rule, INV, &missing).verdict,
        Verdict::Unknown(_)
    ));

    let mut by_rarity = base_rule();
    by_rarity.rarities = vec![1];
    assert_eq!(
        evaluate(&by_rarity, INV, &stackable).verdict,
        Verdict::Match
    );
    assert_eq!(
        evaluate(&by_rarity, INV, &gear(vec![])).verdict,
        Verdict::NoMatch
    );
    assert!(matches!(
        evaluate(&by_rarity, INV, &missing).verdict,
        Verdict::Unknown(_)
    ));
    by_rarity.rarities = vec![3];
    assert_eq!(
        evaluate(&by_rarity, INV, &gear(vec![])).verdict,
        Verdict::Match
    );
}

#[test]
fn ancient_unknown_unless_another_filter_fails() {
    let mut rule = base_rule();
    rule.ancient = Some(true);
    let Verdict::Unknown(reasons) = evaluate(&rule, INV, &gear(vec![])).verdict else {
        panic!("应为未知");
    };
    assert_eq!(reasons, vec!["装备实例没有远古标志".to_owned()]);
    rule.level.max = Some(10);
    assert_eq!(
        evaluate(&rule, INV, &gear(vec![])).verdict,
        Verdict::NoMatch
    );
}

#[test]
fn level_and_locked() {
    let mut rule = base_rule();
    rule.level = LevelRange {
        min: Some(50),
        max: Some(50),
    };
    rule.locked = Some(false);
    assert_eq!(evaluate(&rule, INV, &gear(vec![])).verdict, Verdict::Match);
    rule.locked = Some(true);
    assert_eq!(
        evaluate(&rule, INV, &gear(vec![])).verdict,
        Verdict::NoMatch
    );
}

#[test]
fn conditions_count_hits_and_unknowns() {
    let mut rule = base_rule();
    rule.stats = vec![
        gte(10, None, 1.05),
        gte(11, Some(1), 5.0),
        gte(12, None, 0.0),
    ];
    rule.min_hits = 2;
    let slot = gear(vec![
        affix(10, 0, Some(1.05)),
        affix(11, 0, Some(9.0)),
        affix(11, 1, None),
        affix(10, 2, Some(2.0)),
    ]);
    let e = evaluate(&rule, INV, &slot);
    let Verdict::Unknown(reasons) = &e.verdict else {
        panic!("应为未知：{:?}", e.verdict);
    };
    assert_eq!(reasons, &vec!["条件 1 依赖数值缺失的词条 2".to_owned()]);
    let stat_checks: Vec<(Tri, Vec<u32>)> = e
        .checks
        .iter()
        .filter(|c| matches!(c.subject, Subject::Stat { .. }))
        .map(|c| (c.result, c.affixes.clone()))
        .collect();
    assert_eq!(
        stat_checks,
        vec![
            (Tri::True, vec![0, 3]),
            (Tri::Unknown, vec![2]),
            (Tri::False, vec![]),
        ]
    );
    assert_eq!(hits_of(&e.checks), Some((1, 1)));

    rule.min_hits = 1;
    assert_eq!(evaluate(&rule, INV, &slot).verdict, Verdict::Match);
    rule.min_hits = 3;
    assert_eq!(evaluate(&rule, INV, &slot).verdict, Verdict::NoMatch);
}

#[test]
fn between_uses_f32_bounds() {
    let mut rule = base_rule();
    rule.stats = vec![CompiledCondition {
        stat: 10,
        kind: None,
        op: Op::Between,
        value: 0.05,
        value2: Some(0.2),
    }];
    rule.min_hits = 1;
    for (v, expected) in [
        (0.05f32, true),
        (0.2, true),
        (0.049_999, false),
        (0.200_001, false),
    ] {
        let verdict = evaluate(&rule, INV, &gear(vec![affix(10, 0, Some(v))])).verdict;
        assert_eq!(verdict == Verdict::Match, expected, "{v}");
    }
}
