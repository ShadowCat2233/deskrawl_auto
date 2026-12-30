//! M13 `DeepSettings` 默认值/校验/目录校验与 `choose_next_target` 纯函数测试。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use deskrawl_managed::{
    DeathPolicy, DeepRuntime, DeepSettings, DispositionAction, FarmPriority, FarmStrategy,
    GameEnumTables, ManagedSettings, MapCandidateLite, NativeAction, NativeResult, Observation,
    OverflowPolicy, TargetDecision, TownAfterIntent, choose_next_target,
};

fn map_cand(id: &str, map_type: &str, min_lv: i32) -> MapCandidateLite {
    MapCandidateLite {
        map_id: id.to_owned(),
        map_type: map_type.to_owned(),
        prereq_exact: true,
        is_unavailable: false,
        is_locked_in_demo: false,
        material_ok: true,
        mythic_min_diff_ok: true,
        mythic_max_unlocked_tier: None,
        enemy_min_level: min_lv,
        enemy_max_level: min_lv + 5,
        world_boss_used: None,
        world_boss_daily_limit: None,
        world_boss_day: None,
    }
}

fn tables() -> GameEnumTables {
    GameEnumTables {
        world_difficulty: vec![
            ("Normal".to_owned(), 0),
            ("Nightmare".to_owned(), 1),
            ("Inferno1".to_owned(), 2),
        ],
        equip_slot_id: vec![
            ("Weapon".to_owned(), 0),
            ("Ring1".to_owned(), 6),
            ("Ring2".to_owned(), 7),
        ],
        hero_class: vec![("Barbarian".to_owned(), 1), ("Mage".to_owned(), 2)],
    }
}

#[test]
fn defaults_are_safe_and_validate_passes() {
    let d = DeepSettings::default();
    assert!(!d.enabled);
    assert_eq!(d.strategy, FarmStrategy::SingleMap);
    assert!(!d.auto_reconnect);
    assert_eq!(d.reconnect_mode, None);
    assert_eq!(d.reconnect_slot_index, None);
    assert!(!d.auto_open_chests);
    assert!(!d.equip_upgrade.enabled);
    assert!(!d.disposition.enabled);
    assert_eq!(d.disposition.divine, DispositionAction::Keep);
    assert_eq!(d.disposition.common, DispositionAction::Keep);
    assert_eq!(d.disposition.overflow_policy, OverflowPolicy::Pause);
    assert_eq!(d.death_policy, DeathPolicy::ReviveThenTown);
    assert_eq!(d.mythic_start_tier, 1);
    assert_eq!(d.mythic_max_tier, 1);
    assert_eq!(d.stabilize_samples, 2);
    d.validate().unwrap();
    // 嵌入 ManagedSettings 后默认值同样通过完整校验。
    ManagedSettings::default().validate().unwrap();
}

#[test]
fn legacy_json_without_deep_loads_defaults_and_unknown_field_rejected() {
    let v = serde_json::json!({"action": "deposit", "auto_execute": true});
    let s = ManagedSettings::from_value(&v).unwrap();
    assert_eq!(s.deep, DeepSettings::default());
    assert!(s.auto_execute);

    let bad = serde_json::json!({"deep": {"not_a_field": 1}});
    assert!(ManagedSettings::from_value(&bad).is_err());
}

#[test]
fn divine_bucket_only_allows_keep_or_deposit() {
    for bad_act in ["\"sell\"", "\"salvage\""] {
        let v = serde_json::json!({"deep": {"disposition": {"divine": serde_json::from_str::<DispositionAction>(bad_act).unwrap()}}});
        let r = DeepSettings::from_value(&v["deep"]);
        assert!(r.is_err(), "divine {bad_act} 必须拒绝");
    }
    for ok_act in [DispositionAction::Keep, DispositionAction::Deposit] {
        let mut d = DeepSettings::default();
        d.disposition.divine = ok_act;
        d.validate().unwrap();
        d.validate_with_catalog(&tables(), false).unwrap();
    }
}

#[test]
fn map_id_charset_and_strategy_requirements() {
    for bad_id in ["", "a b", "a.b", "a/b", "地图", "a!b"] {
        let mut d = DeepSettings {
            enabled: true,
            primary_map_id: bad_id.to_owned(),
            ..Default::default()
        };
        if bad_id.is_empty() {
            assert!(
                d.validate().is_err(),
                "空主图 ID 在启用 SingleMap 时必须拒绝"
            );
        } else {
            d.primary_map_id = bad_id.to_owned();
            assert!(d.validate().is_err(), "非法地图 ID {bad_id:?} 必须拒绝");
        }
    }
    let long_id = "a".repeat(65);
    let d = DeepSettings {
        enabled: true,
        primary_map_id: long_id,
        ..Default::default()
    };
    assert!(d.validate().is_err());

    // 合法特殊字符与 push_map 空主图 ID。
    let ok_push = DeepSettings {
        enabled: true,
        strategy: FarmStrategy::PushMap,
        primary_map_id: String::new(),
        ..Default::default()
    };
    ok_push.validate().unwrap();
    let ok_chars = DeepSettings {
        enabled: true,
        primary_map_id: "Cave_1-A".to_owned(),
        ..Default::default()
    };
    ok_chars.validate().unwrap();

    // 双图 ID 相同或为空拒绝。
    for (p, s) in [("A", "A"), ("A", ""), ("", "B")] {
        let d = DeepSettings {
            enabled: true,
            strategy: FarmStrategy::DualMap,
            primary_map_id: p.to_owned(),
            secondary_map_id: s.to_owned(),
            ..Default::default()
        };
        assert!(d.validate().is_err(), "双图 {p}/{s} 必须拒绝");
    }
}

#[test]
fn numeric_ranges_rejected_outside_bounds() {
    let mut cases = Vec::new();
    cases.push(DeepSettings {
        runs_per_difficulty: 0,
        ..Default::default()
    });
    cases.push(DeepSettings {
        runs_per_difficulty: 1001,
        ..Default::default()
    });
    cases.push(DeepSettings {
        mythic_start_tier: 0,
        ..Default::default()
    });
    cases.push(DeepSettings {
        mythic_max_tier: 101,
        ..Default::default()
    });
    cases.push(DeepSettings {
        mythic_start_tier: 5,
        mythic_max_tier: 4,
        ..Default::default()
    });
    cases.push(DeepSettings {
        mythic_town_every_runs: 1001,
        ..Default::default()
    });
    cases.push(DeepSettings {
        max_deaths_per_map: 0,
        ..Default::default()
    });
    cases.push(DeepSettings {
        map_timeout_minutes: 721,
        ..Default::default()
    });
    cases.push(DeepSettings {
        wave_stall_seconds: 15,
        ..Default::default()
    });
    cases.push(DeepSettings {
        return_town_timeout_seconds: 4,
        ..Default::default()
    });
    cases.push(DeepSettings {
        stabilize_samples: 1,
        ..Default::default()
    });
    cases.push(DeepSettings {
        stabilize_samples: 6,
        ..Default::default()
    });
    cases.push(DeepSettings {
        field_pickup_threshold: 0,
        ..Default::default()
    });
    cases.push(DeepSettings {
        field_pickup_max_rounds: 0,
        ..Default::default()
    });
    cases.push(DeepSettings {
        max_chests_per_trip: 0,
        ..Default::default()
    });
    cases.push(DeepSettings {
        chest_interval_ms: 199,
        ..Default::default()
    });
    cases.push(DeepSettings {
        max_chest_failures: 0,
        ..Default::default()
    });
    cases.push(DeepSettings {
        max_reconnect_attempts: 0,
        ..Default::default()
    });
    cases.push(DeepSettings {
        reconnect_base_delay_seconds: 4,
        ..Default::default()
    });
    for c in cases {
        assert!(c.validate().is_err(), "越界设置应拒绝：{c:?}");
    }
}

#[test]
fn min_power_gain_rejects_nan_inf_and_negative() {
    for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.1, 100_001.0] {
        let mut d = DeepSettings::default();
        d.equip_upgrade.min_power_gain = v;
        assert!(d.validate().is_err(), "非法 min_power_gain {v} 必须拒绝");
    }
}

#[test]
fn reconnect_settings_strict_mode_case_and_allow_online() {
    for mode in [None, Some("online"), Some("LOCAL"), Some("")] {
        let d = DeepSettings {
            auto_reconnect: true,
            reconnect_mode: mode.map(str::to_owned),
            reconnect_slot_index: Some(0),
            ..Default::default()
        };
        assert!(d.validate().is_err(), "非法重连模式 {mode:?} 必须拒绝");
    }
    for slot in [None, Some(16), Some(100)] {
        let d = DeepSettings {
            auto_reconnect: true,
            reconnect_mode: Some("Local".to_owned()),
            reconnect_slot_index: slot,
            ..Default::default()
        };
        assert!(d.validate().is_err(), "非法槽位 {slot:?} 必须拒绝");
    }

    let online_ok = DeepSettings {
        auto_reconnect: true,
        reconnect_mode: Some("Online".to_owned()),
        reconnect_slot_index: Some(2),
        ..Default::default()
    };
    assert!(online_ok.validate().is_ok());
    assert!(
        online_ok.validate_with_catalog(&tables(), false).is_err(),
        "Online 重连未开 allow_online 时拒绝"
    );
    online_ok.validate_with_catalog(&tables(), true).unwrap();
}

#[test]
fn enum_table_validation_checks_names_and_duplicate_skip_slots() {
    let d = DeepSettings {
        target_difficulty: Some("Hell".to_owned()),
        ..Default::default()
    };
    assert!(d.validate_with_catalog(&tables(), false).is_err());

    let mut d2 = DeepSettings::default();
    d2.equip_upgrade.skip_slots = vec!["UnknownSlot".to_owned()];
    assert!(d2.validate_with_catalog(&tables(), false).is_err());
    d2.equip_upgrade.skip_slots = vec!["Weapon".to_owned(), "Weapon".to_owned()];
    assert!(d2.validate().is_err(), "重复 skip_slots 必须拒绝");

    let mut d3 = DeepSettings::default();
    d3.equip_upgrade.legendary_classes = vec!["NonClass".to_owned()];
    assert!(d3.validate_with_catalog(&tables(), false).is_err());

    let mut ok = d3;
    ok.equip_upgrade.legendary_classes = vec!["Mage".to_owned()];
    ok.equip_upgrade.skip_slots = vec!["Ring1".to_owned()];
    ok.target_difficulty = Some("Nightmare".to_owned());
    ok.validate_with_catalog(&tables(), false).unwrap();
}

#[test]
fn native_action_tags_and_labels() {
    let cases = [
        (
            NativeAction::PickupGround { max_pickups: 32 },
            "pickup_ground",
        ),
        (
            NativeAction::CarriageCollect { max_collect: 32 },
            "carriage_collect",
        ),
        (
            NativeAction::OpenNextChest {
                min_slot_plus_one: 0,
            },
            "open_next_chest",
        ),
        (NativeAction::ReturnTown { cancel: true }, "return_town"),
        (
            NativeAction::EnterMap {
                map_id: "A".to_owned(),
                mythic_tier: 1,
                require_town: true,
            },
            "enter_map",
        ),
        (
            NativeAction::SetDifficulty { difficulty: 1 },
            "set_difficulty",
        ),
        (
            NativeAction::EquipItem {
                equip_slot_id: 0,
                src_index: 2,
            },
            "equip_item",
        ),
        (
            NativeAction::MythicAdvance { next_tier: true },
            "mythic_advance",
        ),
        (
            NativeAction::RecoverDeath { retreat: false },
            "recover_death",
        ),
        (
            NativeAction::ReconnectSlot {
                mode: 1,
                slot_index: 0,
            },
            "reconnect_slot",
        ),
    ];
    for (act, tag) in cases {
        assert_eq!(act.kind_tag(), tag);
        assert!(!act.label().is_empty());
        let j = serde_json::to_value(&act).unwrap();
        assert_eq!(
            j.get("tag")
                .and_then(|v| v.as_str())
                .unwrap_or_else(|| j.get("type").and_then(|v| v.as_str()).unwrap_or("")),
            ""
        ); // serde 外部标签为 JSON 对象 key
        let obj = j.as_object().unwrap();
        assert_eq!(obj.keys().next().map(String::as_str), Some(tag));
    }
    let r = NativeResult::refused("entry_requirements_failed", "材料不足");
    assert_eq!(r.outcome, deskrawl_managed::BulkOutcome::Refused);
    assert_eq!(r.refusal_kind.as_deref(), Some("entry_requirements_failed"));
    assert!(!r.partial_equip);
}

fn obs_with_maps(maps: Vec<MapCandidateLite>) -> Observation {
    Observation {
        maps,
        status: deskrawl_game::GameStatus {
            selected_difficulty: Some("Normal".to_owned()),
            max_difficulty: Some("Inferno1".to_owned()),
            ..Default::default()
        },
        world_difficulties: vec![
            ("Normal".to_owned(), 0),
            ("Nightmare".to_owned(), 1),
            ("Inferno1".to_owned(), 2),
        ],
        ..Observation::default()
    }
}

#[test]
fn choose_target_single_dual_mythic_tier_and_dual_cursor() {
    let mut maps = vec![
        map_cand("MapA", "Normal", 10),
        map_cand("MapB", "Normal", 20),
    ];
    let mut myth = map_cand("MythA", "Mythic", 40);
    myth.mythic_max_unlocked_tier = Some(5);
    maps.push(myth);

    let d = DeepSettings {
        enabled: true,
        primary_map_id: "MapA".to_owned(),
        ..Default::default()
    };
    let obs = obs_with_maps(maps.clone());
    let deep = DeepRuntime::default();
    match choose_next_target(&d, &obs, &deep, 1000) {
        TargetDecision::Target {
            map_id,
            mythic_tier,
            ..
        } => {
            assert_eq!(map_id, "MapA");
            assert_eq!(mythic_tier, 0);
        }
        other => panic!("期望单图 MapA：{other:?}"),
    }

    let d_myth = DeepSettings {
        enabled: true,
        primary_map_id: "MythA".to_owned(),
        mythic_start_tier: 8, // 高于已解锁 5 → 夹到 5
        mythic_max_tier: 10,
        ..Default::default()
    };
    match choose_next_target(&d_myth, &obs, &deep, 1000) {
        TargetDecision::Target {
            map_id,
            mythic_tier,
            is_mythic,
            ..
        } => {
            assert_eq!(map_id, "MythA");
            assert!(is_mythic);
            assert_eq!(mythic_tier, 5);
        }
        other => panic!("期望神话图钳制：{other:?}"),
    }

    let d_dual = DeepSettings {
        enabled: true,
        strategy: FarmStrategy::DualMap,
        primary_map_id: "MapA".to_owned(),
        secondary_map_id: "MapB".to_owned(),
        ..Default::default()
    };
    for (cursor, want) in [(0, "MapA"), (1, "MapB"), (2, "MapA"), (3, "MapB")] {
        let dd = DeepRuntime {
            map_cursor: cursor,
            ..Default::default()
        };
        match choose_next_target(&d_dual, &obs, &dd, 0) {
            TargetDecision::Target { map_id, .. } => assert_eq!(map_id, want),
            other => panic!("双图游标期望 {want}：{other:?}"),
        }
    }
}

#[test]
fn choose_target_push_map_orders_by_level_and_advances_only_prereq_done() {
    let m1 = map_cand("Lv20", "Normal", 20);
    let m2 = map_cand("Lv10", "Normal", 10);
    let mut m3 = map_cand("Lv30", "Normal", 30);
    m3.prereq_exact = false; // 未解锁下一关
    let m4 = map_cand("Lv40", "Normal", 40);
    // Lv40 prereq 设 true 但在列表最后：选下一关按序列顺序取“其后第一张”，未解锁的 Lv30 不在序列中。
    let m4_ok = map_cand("Lv40B", "Normal", 40);
    let obs = obs_with_maps(vec![m1, m2, m3, m4_ok]);
    let d = DeepSettings {
        enabled: true,
        strategy: FarmStrategy::PushMap,
        ..Default::default()
    };

    // 当前图 Lv20 → 序列 [Lv10, Lv20, Lv40B]，其后第一张为 Lv40B（因为 Lv30 前置未完成不在序列）？规范要求只进前置完成的下一关；
    // 序列已过滤 prereq_exact，故 Lv30 不在序列时当前 Lv20 之后选到 Lv40B。为验证未解锁停留，先把 Lv40B 也设未解锁：
    let mut obs2 = obs.clone();
    for m in &mut obs2.maps {
        if m.map_id == "Lv40B" {
            m.prereq_exact = false;
        }
    }
    let mut deep = DeepRuntime {
        current_map_id: Some("Lv20".to_owned()),
        ..Default::default()
    };
    // Lv20 后面没有 prereq_exact 的图 → 继续刷当前已解锁的最高可用图（Lv20 是序列最高可用图）。
    match choose_next_target(&d, &obs2, &deep, 0) {
        TargetDecision::Target { map_id, .. } => assert_eq!(map_id, "Lv20"),
        other => panic!("前置未解锁应停留当前：{other:?}"),
    }

    // 解锁 Lv40B（同时 Lv30 未解锁）→ 序列 [Lv10, Lv20, Lv40B] 中 Lv20 后一张为 Lv40B（等级序下一个可用关）。
    // 重新按规范“有序候选序列只含 prereq_exact”核对：当前 Lv20 后一张确为 Lv40B。
    match choose_next_target(&d, &obs, &deep, 0) {
        TargetDecision::Target { map_id, .. } => assert_eq!(map_id, "Lv40B"),
        other => panic!("解锁后应推进下一可用关：{other:?}"),
    }
    deep.current_map_id = None;
    let _ = m4;
}

#[test]
fn choose_target_cross_difficulty_step_and_cap_and_cooldown() {
    let obs = obs_with_maps(vec![map_cand("MapA", "Normal", 10)]);
    let d = DeepSettings {
        enabled: true,
        strategy: FarmStrategy::CrossDifficulty,
        primary_map_id: "MapA".to_owned(),
        runs_per_difficulty: 2,
        target_difficulty: Some("Nightmare".to_owned()),
        ..Default::default()
    };
    let mut deep = DeepRuntime::default();
    // 未满局数：继续刷 MapA。
    assert!(matches!(
        choose_next_target(&d, &obs, &deep, 0),
        TargetDecision::Target { .. }
    ));
    deep.diff_stage_runs = 2;
    match choose_next_target(&d, &obs, &deep, 0) {
        TargetDecision::DifficultyStep { difficulty, label } => {
            assert_eq!(difficulty, 1);
            assert_eq!(label, "Nightmare");
        }
        other => panic!("期望 DifficultyStep Nightmare：{other:?}"),
    }
    // 难度冷却内不返回 DifficultyStep。
    deep.difficulty_cooldown_until_ms = 10_000;
    assert!(matches!(
        choose_next_target(&d, &obs, &deep, 100),
        TargetDecision::Target { .. }
    ));
}

#[test]
fn choose_target_priority_world_boss_and_mythic_rules() {
    let mut wb = map_cand("WBoss", "WorldBoss", 50);
    wb.world_boss_used = Some(10);
    wb.world_boss_daily_limit = Some(10); // 配额满也不被宿主一票否决（由原生 map_entry_ok 裁决）
    let mut myth = map_cand("MythA", "Mythic", 40);
    myth.mythic_max_unlocked_tier = Some(3);
    let obs = obs_with_maps(vec![map_cand("MapA", "Normal", 10), wb, myth]);

    let d_wb = DeepSettings {
        enabled: true,
        priority: FarmPriority::WorldBossFirst,
        primary_map_id: "MapA".to_owned(),
        ..Default::default()
    };
    let mut deep = DeepRuntime::default();
    match choose_next_target(&d_wb, &obs, &deep, 0) {
        TargetDecision::Target {
            map_id,
            is_world_boss,
            from_priority,
            ..
        } => {
            assert_eq!(map_id, "WBoss");
            assert!(is_world_boss);
            assert_eq!(from_priority, Some(FarmPriority::WorldBossFirst));
        }
        other => panic!("首领配额满仍应先尝试：{other:?}"),
    }
    // 冷却期回退基础策略 MapA。
    deep.priority_cooldown_until_ms = 5000;
    match choose_next_target(&d_wb, &obs, &deep, 100) {
        TargetDecision::Target {
            map_id,
            from_priority,
            ..
        } => {
            assert_eq!(map_id, "MapA");
            assert_eq!(from_priority, None);
        }
        other => panic!("冷却期应回退基础策略：{other:?}"),
    }

    // 神话优先：mythic_min_diff_ok false 回退；material_ok false 回退。
    let d_my = DeepSettings {
        enabled: true,
        priority: FarmPriority::MythicFirst,
        primary_map_id: "MapA".to_owned(),
        mythic_start_tier: 5,
        mythic_max_tier: 10,
        ..Default::default()
    };
    let deep_fresh = DeepRuntime::default();
    match choose_next_target(&d_my, &obs, &deep_fresh, 0) {
        TargetDecision::Target {
            map_id,
            mythic_tier,
            ..
        } => {
            assert_eq!(map_id, "MythA");
            assert_eq!(mythic_tier, 3, "目标层数 min(5,10)=5 再夹到已解锁 3");
        }
        other => panic!("期望神话优先：{other:?}"),
    }
    let mut obs_mat = obs.clone();
    obs_mat.maps[2].material_ok = false;
    match choose_next_target(&d_my, &obs_mat, &deep_fresh, 0) {
        TargetDecision::Target {
            map_id,
            from_priority,
            ..
        } => {
            assert_eq!(map_id, "MapA");
            assert_eq!(from_priority, None);
        }
        other => panic!("神话材料不足应回退基础：{other:?}"),
    }
}

#[test]
fn town_after_intent_serializes_snake_case() {
    let i = TownAfterIntent::StopAfterSort;
    assert_eq!(
        serde_json::to_value(i).unwrap(),
        serde_json::json!("stop_after_sort")
    );
}

#[test]
fn world_boss_difficulty_switches_then_enters_world_boss() {
    let obs = obs_with_maps(vec![
        map_cand("MapA", "Normal", 10),
        map_cand("WBoss", "WorldBoss", 50),
    ]);
    let d = DeepSettings {
        enabled: true,
        priority: FarmPriority::WorldBossFirst,
        primary_map_id: "MapA".to_owned(),
        world_boss_difficulty: Some("Inferno1".to_owned()),
        ..Default::default()
    };
    let deep = DeepRuntime::default();
    match choose_next_target(&d, &obs, &deep, 0) {
        TargetDecision::DifficultyStep { difficulty, label } => {
            assert_eq!(difficulty, 2);
            assert_eq!(label, "Inferno1");
        }
        other => panic!("期望先切到世界首领难度：{other:?}"),
    }
    // 已处于目标难度：直接进入世界首领图。
    let mut obs2 = obs.clone();
    obs2.status.selected_difficulty = Some("Inferno1".to_owned());
    match choose_next_target(&d, &obs2, &deep, 0) {
        TargetDecision::Target {
            map_id,
            is_world_boss,
            ..
        } => {
            assert_eq!(map_id, "WBoss");
            assert!(is_world_boss);
        }
        other => panic!("期望直接进入首领图：{other:?}"),
    }
    // 未指定世界首领难度：保持旧行为（不插入难度切换）。
    let d_none = DeepSettings {
        world_boss_difficulty: None,
        ..d.clone()
    };
    assert!(matches!(
        choose_next_target(&d_none, &obs, &deep, 0),
        TargetDecision::Target { .. }
    ));
}

#[test]
fn return_on_full_chests_and_world_boss_difficulty_validate() {
    let too_many = DeepSettings {
        return_on_full_chests: 201,
        ..Default::default()
    };
    assert!(too_many.validate().is_err());
    let thirty = DeepSettings {
        return_on_full_chests: 30,
        ..Default::default()
    };
    assert!(thirty.validate().is_ok());

    let unknown = DeepSettings {
        world_boss_difficulty: Some("Nope".to_owned()),
        ..Default::default()
    };
    assert!(unknown.validate().is_ok(), "纯格式校验不查目录");
    assert!(
        unknown.validate_with_catalog(&tables(), false).is_err(),
        "目录校验拒绝未知难度"
    );
    let known = DeepSettings {
        world_boss_difficulty: Some("Inferno1".to_owned()),
        ..Default::default()
    };
    assert!(known.validate_with_catalog(&tables(), false).is_ok());
    let empty = DeepSettings {
        world_boss_difficulty: Some(String::new()),
        ..Default::default()
    };
    assert!(empty.validate().is_err(), "空串非法，应省略字段而非填空串");

    // 部位偏好的槽位名目录校验。
    let mut bad_eq = deskrawl_managed::EquipUpgradeSettings::default();
    bad_eq.slot_prefs.insert(
        "NotASlot".to_owned(),
        deskrawl_managed::SlotEquipPref::default(),
    );
    let bad_pref = DeepSettings {
        equip_upgrade: bad_eq,
        ..Default::default()
    };
    assert!(bad_pref.validate_with_catalog(&tables(), false).is_err());
    let mut good_eq = deskrawl_managed::EquipUpgradeSettings::default();
    good_eq.slot_prefs.insert(
        "Weapon".to_owned(),
        deskrawl_managed::SlotEquipPref {
            mode: deskrawl_managed::SlotEquipMode::LegendaryOnly,
            legendary_base: Some("blade_a".to_owned()),
            allow_transition: true,
        },
    );
    let good_pref = DeepSettings {
        equip_upgrade: good_eq,
        ..Default::default()
    };
    assert!(good_pref.validate_with_catalog(&tables(), false).is_ok());
}

#[test]
fn legacy_slot_pref_keys_migrate_to_equip_slot_id() {
    let value = serde_json::json!({
        "deep": {
            "equip_upgrade": {
                "slot_prefs": {
                    "Legs": {"mode": "skip"},
                    "Amulet": {"mode": "legendary_only", "legendary_base": "neck_a", "allow_transition": true},
                    "Bracers": {"mode": "skip"},
                    "Cloak": {"mode": "skip"},
                    "Pants": {"mode": "unrestricted"}
                },
                "skip_slots": ["Legs", "Pants", "Cloak"]
            }
        }
    });
    let settings = ManagedSettings::from_value(&value).unwrap();
    let eq = &settings.deep.equip_upgrade;
    assert!(eq.slot_prefs.contains_key("Pants"));
    assert_eq!(
        eq.slot_prefs["Pants"].mode,
        deskrawl_managed::SlotEquipMode::Unrestricted
    );
    assert!(eq.slot_prefs.contains_key("Necklace"));
    assert!(eq.slot_prefs.contains_key("Gloves"));
    assert!(eq.slot_prefs.contains_key("Back"));
    assert!(!eq.slot_prefs.contains_key("Legs"));
    assert!(!eq.slot_prefs.contains_key("Amulet"));
    assert!(!eq.slot_prefs.contains_key("Bracers"));
    assert!(!eq.slot_prefs.contains_key("Cloak"));
    assert_eq!(eq.skip_slots, vec!["Pants".to_owned(), "Back".to_owned()]);
    let mut catalog = tables();
    catalog.equip_slot_id.extend([
        ("Pants".to_owned(), 3),
        ("Necklace".to_owned(), 8),
        ("Shoulder".to_owned(), 9),
        ("Gloves".to_owned(), 10),
        ("Back".to_owned(), 11),
    ]);
    settings
        .deep
        .validate_with_catalog(&catalog, false)
        .unwrap();
}

#[test]
fn observe_settings_validate_categories_and_switch_map() {
    let ok = DeepSettings {
        observe_stars: true,
        observe_categories: vec!["divine".to_owned(), "gem".to_owned()],
        observe_miss_action: deskrawl_managed::ObserveMissAction::SwitchMap,
        observe_switch_map_id: "Map_B".to_owned(),
        ..Default::default()
    };
    assert!(ok.validate().is_ok());
    let bad_cat = DeepSettings {
        observe_categories: vec!["legendary".to_owned()],
        ..Default::default()
    };
    assert!(bad_cat.validate().is_err());
    let dup = DeepSettings {
        observe_categories: vec!["gem".to_owned(), "gem".to_owned()],
        ..Default::default()
    };
    assert!(dup.validate().is_err());
    let bad_map = DeepSettings {
        observe_switch_map_id: "bad id!".to_owned(),
        ..Default::default()
    };
    assert!(bad_map.validate().is_err());
}

#[test]
fn quick_farm_uses_safe_defaults() {
    for mode in ["pause", "return_town", "ignore"] {
        let s = ManagedSettings::from_value(&serde_json::json!({
            "action": "deposit", "auto_execute": true, "time_budget_minutes": 30,
            "deep": {"enabled": true, "strategy": "single_map", "primary_map_id": "Forest_1",
                "full_bag": mode, "pickup_ground": true, "carriage_collect": true}
        }))
        .unwrap();
        assert!(!s.deep.disposition.enabled && !s.deep.auto_open_chests);
        assert!(!s.deep.equip_upgrade.enabled && !s.deep.auto_reconnect);
        assert_eq!(serde_json::to_value(s.deep.full_bag).unwrap(), mode);
    }
}
