//! M13 换装规划与品质分桶规划纯函数测试（`docs/m13-spec.md` 7.4.A/B、9.4）。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use deskrawl_core::{
    Affix, Container, ContainerKind, EnumCatalog, EnumKind, Instance, InstanceState, ItemDef,
    RuleSet, Slot, Snapshot,
};
use deskrawl_managed::{
    BulkAction, EquipUpgradeSettings, EquippedSummary, EquippedSummarySlot, Observation,
    make_disposition_plan, plan_equip_upgrades, relocate_candidate_index,
    unlocked_outside_affected,
};

const EQ: &str = "Equipment";

fn test_catalog() -> EnumCatalog {
    let mut c = EnumCatalog::new();
    let list = |v: &[(&str, i64)]| -> Vec<(String, i64)> {
        v.iter().map(|(n, x)| ((*n).to_owned(), *x)).collect()
    };
    c.insert(
        EnumKind::ItemType,
        list(&[
            ("Material", 1),
            ("Consumable", 2),
            (EQ, 3),
            ("RandomEquipment", 4),
        ]),
    );
    c.insert(
        EnumKind::Rarity,
        list(&[
            ("Common", 0),
            ("Uncommon", 1),
            ("Rare", 2),
            ("Legendary", 3),
            ("Divine", 4),
        ]),
    );
    c.insert(
        EnumKind::EquipSlot,
        list(&[
            ("None", 0),
            ("Weapon", 1),
            ("Helm", 2),
            ("Chest", 3),
            ("Pants", 4),
            ("Boots", 5),
            ("Belt", 6),
            ("Ring", 7),
            ("Necklace", 8),
            ("Gloves", 9),
            ("Shoulder", 10),
            ("Back", 11),
            ("Minion", 12),
        ]),
    );
    c.insert(
        EnumKind::Stat,
        list(&[("WeaponDamage", 1), ("Strength", 2)]),
    );
    c.insert(
        EnumKind::ModifierKind,
        list(&[("Flat", 0), ("PercentAdd", 1)]),
    );
    c.insert(
        EnumKind::HeroClass,
        list(&[("None", 0), ("Barbarian", 1), ("Mage", 2), ("Hunter", 4)]),
    );
    c
}

fn slot_ids() -> Vec<(String, i64)> {
    [
        "Weapon", "Helm", "Chest", "Pants", "Boots", "Belt", "Ring1", "Ring2", "Necklace",
        "Shoulder", "Gloves", "Back", "Minion",
    ]
    .into_iter()
    .enumerate()
    .map(|(i, n)| (n.to_owned(), i as i64))
    .collect()
}

fn hero_classes() -> Vec<(String, i64)> {
    vec![
        ("None".to_owned(), 0),
        ("Barbarian".to_owned(), 1),
        ("Mage".to_owned(), 2),
        ("Hunter".to_owned(), 4),
    ]
}

/// 构造一件带 WeaponDamage Flat 词条的装备 Slot（`might` 数值直接等于参考分贡献，因为 WeaponDamage Flat 权重为 1）。
fn gear(index: u32, slot_type_val: i32, rarity: i32, might: Option<f32>, locked: bool) -> Slot {
    gear_with(
        index,
        slot_type_val,
        rarity,
        rarity,
        might,
        locked,
        1,
        EQ_CODE,
    )
}

const EQ_CODE: i32 = 3;

#[allow(clippy::too_many_arguments)]
fn gear_with(
    index: u32,
    slot_type_val: i32,
    inst_rarity: i32,
    base_rarity: i32,
    might: Option<f32>,
    locked: bool,
    class_mask: i32,
    item_type_code: i32,
) -> Slot {
    Slot {
        index,
        count: 1,
        uid: Some(format!("uid-{index}")),
        slot_locked: locked,
        item: Some(ItemDef {
            asset: Some(format!("asset-{index}")),
            item_type: item_type_code,
            equip_slot: slot_type_val,
            base_rarity,
            class_mask,
            max_stack: 1,
        }),
        instance: InstanceState::Present(Instance {
            item_level: 10,
            rarity: inst_rarity,
            locked,
            affixes: vec![Affix {
                stat: 1,
                kind: 0,
                value: might,
            }],
            upgrade_level: None,
            is_ancient: Some(false),
            is_black_mist: Some(false),
        }),
        issues: Vec::new(),
    }
}

fn equip_summary(slot_id_val: i32, might: f32) -> EquippedSummary {
    EquippedSummary {
        slots: vec![EquippedSummarySlot {
            slot_value: slot_id_val,
            slot_name: "s".to_owned(),
            uid: Some("eq-uid".to_owned()),
            affixes: vec![Affix {
                stat: 1,
                kind: 0,
                value: Some(might),
            }],
        }],
        hero_class: Some(1), // Barbarian
    }
}

fn inv_of(slots: Vec<Slot>) -> Container {
    Container {
        kind: ContainerKind::Inventory,
        available: true,
        slot_count: 80,
        slots,
    }
}

fn plan_eq(
    inv: &Container,
    eq: &EquippedSummary,
    s: &EquipUpgradeSettings,
) -> Vec<deskrawl_managed::EquipCandidate> {
    plan_equip_upgrades(inv, eq, s, &test_catalog(), &slot_ids(), &hero_classes())
}

#[test]
fn equip_higher_delta_selected_and_sorted_desc() {
    let inv = inv_of(vec![
        gear(2, 1, 0, Some(20.0), false),
        gear(1, 1, 0, Some(50.0), false),
        gear(3, 2, 0, Some(80.0), false),
    ]);
    let eq = equip_summary(0, 10.0); // 当前 Weapon(0) 槽 10 分；Helm(1) 空槽
    let out = plan_eq(&inv, &eq, &EquipUpgradeSettings::default());
    assert_eq!(out.len(), 2, "同目标槽去重，Weapon 与 Helm 各保留一件");
    assert_eq!(out[0].src_index, 3, "Helm delta=80 最大排最前");
    assert_eq!(out[0].equip_slot_name, "Helm");
    assert_eq!(
        out[1].src_index, 1,
        "同槽武器只保留 delta 40 的 src_index=1"
    );
    assert_eq!(out[1].equip_slot_name, "Weapon");
}

#[test]
fn equip_divine_never_selected_even_if_base_or_instance_divine() {
    // 实例品质 Divine(4)。
    let a = gear_with(0, 1, 4, 0, Some(9999.0), false, 1, EQ_CODE);
    // 实例非 Divine 但基础品质 Divine。
    let b = gear_with(1, 1, 0, 4, Some(9999.0), false, 1, EQ_CODE);
    let inv = inv_of(vec![a, b]);
    assert!(
        plan_eq(
            &inv,
            &equip_summary(0, 1.0),
            &EquipUpgradeSettings::default()
        )
        .is_empty()
    );
}

#[test]
fn equip_random_equipment_consumable_and_missing_instance_skipped() {
    let r = gear_with(0, 1, 0, 0, Some(100.0), false, 1, 4); // RandomEquipment(4)
    let c = gear_with(1, 1, 0, 0, Some(100.0), false, 1, 2); // Consumable(2)
    let mut miss = gear(2, 1, 0, Some(100.0), false);
    miss.instance = InstanceState::Missing;
    let mut no_def = gear(3, 1, 0, Some(100.0), false);
    no_def.item = None;
    let mut iss = gear(4, 1, 0, Some(100.0), false);
    iss.issues.push("读取不完整".to_owned());
    let inv = inv_of(vec![r, c, miss, no_def, iss]);
    assert!(
        plan_eq(
            &inv,
            &equip_summary(0, 1.0),
            &EquipUpgradeSettings::default()
        )
        .is_empty()
    );
}

#[test]
fn equip_locked_and_skip_slots_and_ring1_fallback_ring2() {
    let inv = inv_of(vec![
        gear(0, 1, 0, Some(100.0), true),
        gear(1, 7, 0, Some(100.0), false),
    ]);
    // 锁定武器跳过；戒指两个候选槽默认选 Ring1（slot_ids 中 Ring1=6 Ring2=7）。
    let out = plan_eq(
        &inv,
        &EquippedSummary {
            slots: vec![],
            hero_class: Some(1),
        },
        &EquipUpgradeSettings::default(),
    );
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].equip_slot_name, "Ring1");

    // 跳过 Ring1 后戒指规划到 Ring2。
    let s = EquipUpgradeSettings {
        skip_slots: vec!["Ring1".to_owned()],
        ..Default::default()
    };
    let out2 = plan_eq(
        &inv,
        &EquippedSummary {
            slots: vec![],
            hero_class: Some(1),
        },
        &s,
    );
    assert_eq!(out2.len(), 1);
    assert_eq!(out2[0].equip_slot_name, "Ring2");
    assert_eq!(out2[0].equip_slot_id, 7);
}

#[test]
fn equip_ring1_ring2_picks_max_delta_slot_by_equipped_summary() {
    let ring = gear(0, 7, 0, Some(100.0), false);
    let inv = inv_of(vec![ring]);
    // Ring1(6) 当前穿戴 80 分 → delta 20；Ring2(7) 空槽 → delta 100，应选 Ring2。
    let eq = EquippedSummary {
        slots: vec![EquippedSummarySlot {
            slot_value: 6,
            slot_name: "Ring1".to_owned(),
            uid: None,
            affixes: vec![Affix {
                stat: 1,
                kind: 0,
                value: Some(80.0),
            }],
        }],
        hero_class: Some(1),
    };
    let out = plan_eq(&inv, &eq, &EquipUpgradeSettings::default());
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].equip_slot_name, "Ring2");
    assert_eq!(out[0].delta, 100.0);
}

#[test]
fn equip_legendary_classes_mask_filter() {
    // Legendary(3) 装备 class_mask = Mage(2)。
    let leg = gear_with(0, 1, 3, 3, Some(200.0), false, 2, EQ_CODE);
    let inv = inv_of(vec![leg]);
    let s_filter = EquipUpgradeSettings {
        legendary_classes: vec!["Barbarian".to_owned()],
        ..Default::default()
    };
    // 当前英雄 hero_class = Barbarian(1)，装备 class_mask 2 不匹配英雄本身也会跳过——先把英雄设为 Mage 隔离验证 legendary_classes。
    let eq_mage = EquippedSummary {
        slots: vec![],
        hero_class: Some(2),
    };
    assert!(
        plan_eq(&inv, &eq_mage, &s_filter).is_empty(),
        "暗金职业掩码不含白名单 Barbarian 时跳过"
    );

    let s_barb = EquipUpgradeSettings {
        legendary_classes: vec!["Mage".to_owned()],
        ..Default::default()
    };
    assert_eq!(
        plan_eq(&inv, &eq_mage, &s_barb).len(),
        1,
        "暗金职业匹配白名单时入选"
    );

    // 空列表不做额外暗金过滤。
    let s_empty = EquipUpgradeSettings::default();
    assert_eq!(plan_eq(&inv, &eq_mage, &s_empty).len(), 1);
}

#[test]
fn equip_hero_class_mask_mismatch_skipped() {
    // class_mask = Mage(2)，英雄 hero_class = Barbarian(1)。
    let c = gear_with(0, 1, 0, 0, Some(200.0), false, 2, EQ_CODE);
    let inv = inv_of(vec![c]);
    assert!(
        plan_eq(
            &inv,
            &equip_summary(0, 1.0),
            &EquipUpgradeSettings::default()
        )
        .is_empty()
    );
}

#[test]
fn equip_min_power_gain_and_zero_delta_anti_thrash() {
    let inv = inv_of(vec![
        gear(0, 1, 0, Some(50.0), false),
        gear(1, 1, 0, Some(20.0), false),
    ]);
    let eq = equip_summary(0, 30.0); // 当前 30 分 → delta 分别 20 和 -10
    let s = EquipUpgradeSettings {
        min_power_gain: 25.0,
        ..Default::default()
    };
    assert!(
        plan_eq(&inv, &eq, &s).is_empty(),
        "delta 20 低于门槛 25 不换"
    );

    let s2 = EquipUpgradeSettings {
        min_power_gain: 20.0,
        ..Default::default()
    };
    let out = plan_eq(&inv, &eq, &s2);
    assert_eq!(out.len(), 1, "delta == min_power_gain 且 > 0 入选");
    assert_eq!(out[0].delta, 20.0);

    // 完全同分 delta == 0 即使 min_power_gain = 0 也绝不换。
    let eq_same = equip_summary(0, 50.0);
    let s0 = EquipUpgradeSettings {
        min_power_gain: 0.0,
        ..Default::default()
    };
    assert!(
        plan_eq(&inv, &eq_same, &s0).is_empty(),
        "delta == 0 防震荡绝不入选"
    );
}

#[test]
fn equip_empty_slot_uses_zero_current_power() {
    let inv = inv_of(vec![gear(0, 1, 0, Some(15.0), false)]);
    let eq = EquippedSummary {
        slots: vec![],
        hero_class: Some(1),
    }; // 无穿戴槽 → 0 分
    let s = EquipUpgradeSettings {
        min_power_gain: 10.0,
        ..Default::default()
    };
    let out = plan_eq(&inv, &eq, &s);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].delta, 15.0);
}

#[test]
fn equip_require_counted_affixes_skips_uncounted() {
    let mut cand = gear(0, 1, 0, Some(100.0), false);
    // 追加一条数值为 None 的词条（uncounted + 1）。
    cand.instance = InstanceState::Present(Instance {
        item_level: 10,
        rarity: 0,
        locked: false,
        affixes: vec![
            Affix {
                stat: 1,
                kind: 0,
                value: Some(100.0),
            },
            Affix {
                stat: 99,
                kind: 0,
                value: None,
            },
        ],
        upgrade_level: None,
        is_ancient: None,
        is_black_mist: Some(false),
    });
    let inv = inv_of(vec![cand]);
    let eq = equip_summary(0, 1.0);
    assert!(plan_eq(&inv, &eq, &EquipUpgradeSettings::default()).is_empty());

    let s_off = EquipUpgradeSettings {
        require_counted_affixes: false,
        ..Default::default()
    };
    assert_eq!(
        plan_eq(&inv, &eq, &s_off).len(),
        1,
        "关闭完整度要求后可入选"
    );

    // 当前穿戴词条 uncounted > 0 时也跳过。
    let mut cur = equip_summary(0, 1.0);
    cur.slots[0].affixes.push(Affix {
        stat: 99,
        kind: 0,
        value: Some(f32::NAN),
    });
    let cand2 = gear(0, 1, 0, Some(100.0), false);
    assert!(plan_eq(&inv_of(vec![cand2]), &cur, &EquipUpgradeSettings::default()).is_empty());
}

#[test]
fn equip_dedup_same_target_and_uid_relocation() {
    let inv = inv_of(vec![
        gear(5, 1, 0, Some(30.0), false),
        gear(2, 1, 0, Some(80.0), false),
        gear(9, 2, 0, Some(60.0), false),
    ]);
    let eq = EquippedSummary {
        slots: vec![],
        hero_class: Some(1),
    };
    let out = plan_eq(&inv, &eq, &EquipUpgradeSettings::default());
    assert_eq!(out.len(), 2, "同目标槽只保留 delta 最大的一件");
    assert_eq!(out[0].src_index, 2);
    assert_eq!(out[1].src_index, 9, "Helm 目标独立保留");

    // 按 uid_digest 重定位：清格/回填导致原下标变化后仍能找到。
    let reordered = inv_of(vec![
        inv.slots[2].clone(),
        inv.slots[0].clone(),
        inv.slots[1].clone(),
    ]);
    let c0_digest = out[0].uid_digest.clone().unwrap();
    assert_eq!(relocate_candidate_index(&reordered, &c0_digest), Some(2));
    assert_eq!(relocate_candidate_index(&inv_of(vec![]), &c0_digest), None);
}

// ---- 品质分桶规划与暴露检查 ----

fn native_rules() -> RuleSet {
    let text = r#"{
        "schema": 1,
        "affix_capacity": {"Common": 4, "Uncommon": 4, "Rare": 4, "Legendary": 4},
        "rules": [{
            "id": "keep-good",
            "name": "保留高词条",
            "enabled": true,
            "action": "lock",
            "filter": {
                "containers": [], "item_types": [], "equip_slots": [],
                "rarities": [], "classes": [],
                "level": {"min": null, "max": null}, "locked": null, "ancient": null
            },
            "stats": [{"stat": "WeaponDamage", "kind": "Flat", "op": "gte", "value": 50}],
            "min_hits": 1
        }]
    }"#;
    RuleSet::from_json_str(text).unwrap()
}

fn bucket_obs(slots: Vec<Slot>) -> Observation {
    let inv = inv_of(slots);
    Observation {
        snapshot: Ok(Snapshot {
            captured_at: "t0".to_owned(),
            complete: true,
            issues: Vec::new(),
            containers: vec![
                inv.clone(),
                Container {
                    kind: ContainerKind::Storage,
                    available: true,
                    slot_count: 40,
                    slots: Vec::new(),
                },
            ],
        }),
        rules: native_rules(),
        catalog: test_catalog(),
        ..Observation::default()
    }
}

#[test]
fn bucket_only_unmatched_target_rarity_in_affected_and_keepers_locked() {
    // Common 桶（rarity 0）：一件 NoMatch(1.0)，一件 Match(99.0)，一件 Unknown(None 词条值)，一件 Rare(2) NoMatch(1.0) 非本桶。
    let slots = vec![
        gear(0, 1, 0, Some(1.0), false),  // Common NoMatch → 唯一 affected
        gear(1, 1, 0, Some(99.0), false), // Common Match → keeper 待锁
        gear(2, 1, 0, None, false),       // Common Unknown（词条数值缺失）→ keeper 待锁
        gear(3, 1, 2, Some(1.0), false),  // Rare NoMatch 非本桶 → keeper 待锁
        gear(4, 1, 0, Some(1.0), true),   // Common NoMatch 但已被用户锁定 → 不重复进 affected/locks
    ];
    let obs = bucket_obs(slots);
    let p = make_disposition_plan(&obs, BulkAction::Sell, "Common", 500, "t0", &|_| None).unwrap();
    assert_eq!(
        p.affected.len(),
        1,
        "只有未锁定且本桶 NoMatch 的进 affected"
    );
    assert_eq!(p.affected[0].index, 0);
    assert!(p.affected[0].rarity.as_deref() == Some("Common"));

    // locks 中应含 Match、Unknown、非本桶 Rare 共 3 件；已用户锁定的格子不在 locks。
    let mut lock_idx: Vec<u32> = p.locks.iter().map(|l| l.item.index).collect();
    lock_idx.sort_unstable();
    assert_eq!(lock_idx, vec![1, 2, 3]);
    assert!(
        p.locks
            .iter()
            .all(|l| matches!(l.outcome, deskrawl_managed::StepOutcome::Pending))
    );
    assert_eq!(p.rarity, None, "Sell 桶 rarity 字段为 None");
}

#[test]
fn bucket_five_rarities_each_isolated_and_salvage_rarity_filled() {
    let slots = vec![
        gear(0, 1, 0, Some(1.0), false), // Common
        gear(1, 1, 1, Some(1.0), false), // Uncommon
        gear(2, 1, 2, Some(1.0), false), // Rare
        gear(3, 1, 3, Some(1.0), false), // Legendary
    ];
    for (rname, expected_idx) in [
        ("Common", 0),
        ("Uncommon", 1),
        ("Rare", 2),
        ("Legendary", 3),
    ] {
        let obs = bucket_obs(slots.clone());
        let p =
            make_disposition_plan(&obs, BulkAction::Salvage, rname, 500, "t0", &|_| None).unwrap();
        assert_eq!(p.affected.len(), 1);
        assert_eq!(p.affected[0].index, expected_idx);
        assert_eq!(p.rarity.as_deref(), Some(rname), "Salvage 桶填品质常量名");
    }
}

#[test]
fn bucket_hard_protection_never_in_sell_salvage_affected() {
    let mut divine_sell = gear(0, 1, 4, Some(1.0), false);
    divine_sell.uid = Some("div1".to_owned());
    // Divine 品质强装备在 Divine Sell（绕过设置校验直接调纯函数）也必须因 M10b 硬保护成为 keeper。
    let mut black_mist_unknown = gear(1, 1, 0, Some(1.0), false);
    black_mist_unknown.instance = InstanceState::Present(Instance {
        item_level: 10,
        rarity: 0,
        locked: false,
        affixes: vec![],
        upgrade_level: None,
        is_ancient: None,
        is_black_mist: None, // 黑雾标记无法确认 → 硬保护
    });
    let mut read_issue = gear(2, 1, 0, Some(1.0), false);
    read_issue.issues.push("字段读取失败".to_owned());

    let obs = bucket_obs(vec![divine_sell, black_mist_unknown, read_issue]);
    let p_sell =
        make_disposition_plan(&obs, BulkAction::Sell, "Divine", 500, "t0", &|_| None).unwrap();
    assert!(p_sell.affected.is_empty(), "神圣/黑雾未知/读取异常永不出售");
    assert!(p_sell.locks.len() >= 2);

    let p_salv =
        make_disposition_plan(&obs, BulkAction::Salvage, "Common", 500, "t0", &|_| None).unwrap();
    assert!(p_salv.affected.is_empty(), "黑雾未知与读取异常绝不分解");

    // Divine Deposit 桶：神圣装备在 Deposit 桶允许入库（非硬保护阻止），未命中者进 affected。
    let d_only = bucket_obs(vec![gear(5, 1, 4, Some(1.0), false)]);
    let p_dep = make_disposition_plan(&d_only, BulkAction::Deposit, "Divine", 500, "t0", &|_| None)
        .unwrap();
    assert_eq!(
        p_dep.affected.len(),
        1,
        "Divine Deposit 桶允许未命中神圣装备入库"
    );
}

#[test]
fn bucket_keeper_overflow_rejected_affected_overflow_truncated() {
    // 501 个 keeper（非本桶装备）+ 若干 affected：keeper 不截断，超过 capacity 直接 Err。
    let mut slots: Vec<Slot> = (0..5).map(|i| gear(i, 1, 2, Some(1.0), false)).collect(); // 5 个 Rare keeper
    slots.push(gear(100, 1, 0, Some(1.0), false)); // Common 目标
    let obs = bucket_obs(slots);
    let r = make_disposition_plan(&obs, BulkAction::Sell, "Common", 3, "t0", &|_| None);
    assert!(r.is_err());
    assert!(r.unwrap_err().contains("超过 3 件"));

    // keeper 少、目标多：截断 affected 而不截断 keeper。
    let many: Vec<Slot> = (0..10).map(|i| gear(i, 1, 0, Some(1.0), false)).collect(); // 10 个 Common 目标
    let obs2 = bucket_obs(many);
    let p2 = make_disposition_plan(&obs2, BulkAction::Sell, "Common", 4, "t0", &|_| None).unwrap();
    assert_eq!(p2.affected.len(), 4);
    assert_eq!(p2.deferred, 6);
    assert!(p2.limit.is_some());
}

#[test]
fn unlocked_outside_affected_flags_unlocked_non_white_and_uid_changed() {
    let slots = vec![
        gear(0, 1, 0, Some(1.0), false), // index 0 在 affected → 安全
        gear(1, 1, 0, Some(1.0), true),  // index 1 未在 affected 但已锁定 → 安全
        gear(2, 1, 2, Some(1.0), false), // index 2 未在 affected 且未锁定 → 危险暴露
    ];
    let inv = inv_of(slots);
    let affected = make_disposition_plan(
        &bucket_obs(vec![gear(0, 1, 0, Some(1.0), false)]),
        BulkAction::Sell,
        "Common",
        500,
        "t0",
        &|_| None,
    )
    .unwrap()
    .affected;
    let exposed = unlocked_outside_affected(&inv, &affected);
    assert_eq!(exposed, vec![2]);

    // 格子下标相同但 uid 已换（same_as 失败）即使出现在 affected 下标也算暴露。
    let mut inv_swapped = inv.clone();
    inv_swapped.slots[0].uid = Some("different-uid".to_owned());
    inv_swapped.slots[0].instance = InstanceState::Present(Instance {
        item_level: 10,
        rarity: 0,
        locked: false,
        affixes: vec![],
        upgrade_level: None,
        is_ancient: None,
        is_black_mist: Some(false),
    });
    let exposed2 = unlocked_outside_affected(&inv_swapped, &affected);
    assert_eq!(exposed2, vec![0, 2], "uid 不匹配时原 affected 身份保护失效");
}

#[test]
fn slot_prefs_skip_legendary_only_named_and_transition() {
    use deskrawl_managed::{SlotEquipMode, SlotEquipPref};
    use std::collections::BTreeMap;

    // 两件武器：普通品质 100 分（asset-0）与暗金 60 分（asset-1）；两件头盔：普通 90（asset-2）、暗金 80（asset-3）。
    let inv = inv_of(vec![
        gear_with(0, 1, 0, 0, Some(100.0), false, 1, EQ_CODE),
        gear_with(1, 1, 3, 3, Some(60.0), false, 1, EQ_CODE),
        gear_with(2, 2, 0, 0, Some(90.0), false, 1, EQ_CODE),
        gear_with(3, 2, 3, 3, Some(80.0), false, 1, EQ_CODE),
    ]);
    let eq = equip_summary(0, 10.0);

    // 不参与：跳过该部位。
    let mut s = EquipUpgradeSettings::default();
    s.slot_prefs.insert(
        "Helm".to_owned(),
        SlotEquipPref {
            mode: SlotEquipMode::Skip,
            ..Default::default()
        },
    );
    let out = plan_eq(&inv, &eq, &s);
    assert!(out.iter().all(|c| c.equip_slot_name != "Helm"));
    assert!(
        out.iter()
            .any(|c| c.equip_slot_name == "Weapon" && c.src_index == 0)
    );

    // 只接受暗金：武器选暗金（即便 delta 更低）；头盔若也设暗金则选 asset-3。
    let mut prefs = BTreeMap::new();
    prefs.insert(
        "Weapon".to_owned(),
        SlotEquipPref {
            mode: SlotEquipMode::LegendaryOnly,
            legendary_base: None,
            allow_transition: false,
        },
    );
    prefs.insert(
        "Helm".to_owned(),
        SlotEquipPref {
            mode: SlotEquipMode::LegendaryOnly,
            legendary_base: None,
            allow_transition: false,
        },
    );
    s.slot_prefs = prefs;
    let out = plan_eq(&inv, &eq, &s);
    let w = out.iter().find(|c| c.equip_slot_name == "Weapon").unwrap();
    assert_eq!(w.src_index, 1, "只接受暗金时选择暗金武器");
    let h = out.iter().find(|c| c.equip_slot_name == "Helm").unwrap();
    assert_eq!(h.src_index, 3, "头盔选择暗金");

    // 指定暗金：仅 asset-0 的暗金匹配；其余暗金不匹配且不允许过渡 → 该部位无候选。
    let mut named = BTreeMap::new();
    named.insert(
        "Weapon".to_owned(),
        SlotEquipPref {
            mode: SlotEquipMode::LegendaryOnly,
            legendary_base: Some("asset-0".to_owned()),
            allow_transition: false,
        },
    );
    s.slot_prefs = named.clone();
    let out = plan_eq(&inv, &eq, &s);
    assert!(
        out.iter().all(|c| c.equip_slot_name != "Weapon"),
        "指定暗金 asset-0 但候选为普通装备，不匹配"
    );

    // 允许过渡装：非目标装备可作为过渡（仍受提升门槛约束）。
    named.get_mut("Weapon").unwrap().allow_transition = true;
    s.slot_prefs = named;
    let out = plan_eq(&inv, &eq, &s);
    let w = out.iter().find(|c| c.equip_slot_name == "Weapon").unwrap();
    assert_eq!(w.src_index, 0, "过渡规则允许更高参考分的普通装备临时换上");

    // 指定暗金存在时优先匹配（asset-0 若为暗金则被选中）。
    let inv2 = inv_of(vec![
        gear_with(0, 1, 3, 3, Some(70.0), false, 1, EQ_CODE),
        gear_with(1, 1, 3, 3, Some(95.0), false, 1, EQ_CODE),
    ]);
    let mut named2 = BTreeMap::new();
    named2.insert(
        "Weapon".to_owned(),
        SlotEquipPref {
            mode: SlotEquipMode::LegendaryOnly,
            legendary_base: Some("asset-0".to_owned()),
            allow_transition: false,
        },
    );
    s.slot_prefs = named2;
    let out = plan_eq(&inv2, &eq, &s);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].src_index, 0, "仅指定暗金 asset-0 可换上");
}
