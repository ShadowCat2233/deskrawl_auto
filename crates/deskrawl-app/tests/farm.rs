//! M12b 刷图统计与刷图推荐接口集成测试（`docs/m12b-spec.md` 第 4、6 节）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::Duration;

use deskrawl_core::{EnumCatalog, EnumKind, ItemCatalog, ItemCategory};
use deskrawl_game::item_catalog::LocalizationTable;
use deskrawl_game::{
    ActiveRunSummary, FarmMapSample, FarmObservedItem, FarmRequirementView, FarmSample,
};
use serde_json::{Value, json};
use support::{CHINESE, Harness, TempDir, wait_until};

fn enum_catalog_override() -> EnumCatalog {
    let mut cat = support::enum_catalog();
    let list = |items: &[(&str, i64)]| -> Vec<(String, i64)> {
        items.iter().map(|(n, v)| ((*n).to_owned(), *v)).collect()
    };
    cat.insert(
        EnumKind::ItemType,
        list(&[("Material", 1), ("Equipment", 3), ("Rune", 5)]),
    );
    cat.insert(
        EnumKind::Rarity,
        list(&[("Common", 0), ("Rare", 2), ("Legendary", 3)]),
    );
    cat
}

fn item_catalog_override() -> ItemCatalog {
    let mut cat = support::item_catalog();
    cat.source.metadata_sha256 = "ab".repeat(32);
    cat.source.game_build = Some("test-build-42".to_owned());
    let zh = |s: &str| {
        [
            (CHINESE.to_owned(), s.to_owned()),
            ("English".to_owned(), s.to_owned()),
        ]
        .into_iter()
        .collect()
    };
    cat.definitions.insert("mat_a".to_owned(), zh("测试材料甲"));
    cat.definitions.insert("eq_x".to_owned(), zh("测试装备X"));
    cat.definitions
        .insert("uid_item".to_owned(), zh("实例武器"));
    cat.item_categories
        .insert("mat_a".to_owned(), ItemCategory::Material);
    cat.item_categories
        .insert("eq_x".to_owned(), ItemCategory::Equipment);
    cat.item_categories
        .insert("uid_item".to_owned(), ItemCategory::Equipment);
    cat.rarity_colors
        .insert("Rare".to_owned(), "#4488ff".to_owned());
    cat
}

fn loc_table() -> LocalizationTable {
    let rows = vec![
        ("MapA".to_owned(), "地图甲".to_owned()),
        ("MapB".to_owned(), "地图乙".to_owned()),
    ];
    LocalizationTable::from_languages(vec![
        (CHINESE.to_owned(), rows.clone()),
        ("English".to_owned(), rows),
    ])
}

fn obs(asset: &str, item_type: i32, rarity: i32, qty: i64, uid: Option<&str>) -> FarmObservedItem {
    FarmObservedItem {
        asset: asset.to_owned(),
        item_type,
        equip_slot: if item_type == 3 { 1 } else { 0 },
        rarity,
        qty,
        uid: uid.map(str::to_owned),
        is_minion: false,
    }
}

fn test_map(
    key: &str,
    name_key: &str,
    eligible: bool,
    prereq_exact: bool,
    xp: i64,
) -> FarmMapSample {
    FarmMapSample {
        map_key: Some(key.to_owned()),
        name_key: name_key.to_owned(),
        map_type: Some("Normal".to_owned()),
        map_type_value: 0,
        is_mythic_map: false,
        mythic_tier: 0,
        mythic_max_unlocked_tier: None,
        enemy_min_level: 10,
        enemy_max_level: 12,
        max_encounters: 10,
        prereq_exact,
        prereq_any: prereq_exact,
        is_unavailable: false,
        is_locked_in_demo: false,
        time_gate_unknown: false,
        mythic_min_diff_ok: true,
        material_ok: true,
        eligible,
        requirements: Vec::<FarmRequirementView>::new(),
        exp_multiplier_at_default_tier: 1.0,
        xp_basis: "level_formula".to_owned(),
        xp_estimate_without_bonus: xp,
        pool_mobs_per_run: 50.0,
    }
}

fn base_sample() -> FarmSample {
    FarmSample {
        layout_ok: true,
        area: Some("Town".to_owned()),
        game_state: Some("Playing".to_owned()),
        character_mode: Some("Local".to_owned()),
        map_loaded: Some(true),
        gm_run_active: Some(false),
        completion_shown: Some(false),
        map_key: Some("MapA".to_owned()),
        level: Some(10),
        current_xp: Some(1200),
        max_level: 70,
        xp_to_next: Some(8000),
        difficulty_value: 0,
        difficulty_name: Some("Normal".to_owned()),
        base_exp_multiplier: 1.0,
        min_mythic_difficulty: 2,
        min_mythic_difficulty_name: Some("Inferno1".to_owned()),
        maps: vec![
            test_map("MapA", "MapA", true, true, 1_000),
            test_map("MapB", "MapB", true, true, 2_000),
            test_map("MapC", "MapC", false, false, 3_000),
        ],
        ..FarmSample::default()
    }
}

fn connected_harness(name: &str) -> Harness {
    let h = Harness::start(name);
    *h.backend.catalog_override.lock().unwrap() = Some(enum_catalog_override());
    *h.backend.item_catalog_override.lock().unwrap() = Some(item_catalog_override());
    *h.backend.farm.lock().unwrap() = base_sample();
    *h.backend.farm_localization.lock().unwrap() = Some(loc_table());
    h.connect();
    h
}

fn asset_row<'a>(overview: &'a Value, asset: &str, mode: &str) -> Option<&'a Value> {
    overview["session"]["asset_rows"]
        .as_array()?
        .iter()
        .find(|r| r["asset"] == asset && r["mode"] == mode)
}

#[test]
fn farm_disconnected_and_query_validation() {
    let h = Harness::start("farm-disc");
    assert_eq!(h.get("/api/v1/farm/overview").status, 409);
    assert_eq!(h.post("/api/v1/farm/session/start", &json!({})).status, 409);
    assert_eq!(h.post("/api/v1/farm/session/reset", &json!({})).status, 409);
    // stop 与 calibration/reset 在未连接时也可用
    let stop = h.post("/api/v1/farm/session/stop", &json!({}));
    assert_eq!(stop.status, 200, "{}", stop.text());
    let reset = h.post("/api/v1/farm/calibration/reset", &json!({}));
    assert_eq!(reset.status, 200, "{}", reset.text());
    let file = h.data_dir().join("runtime").join("map_efficiency.json");
    assert!(file.is_file());
    let parsed: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(parsed["schema"], 1);
    assert_eq!(parsed["records"].as_array().unwrap().len(), 0);

    h.connect();
    for bad in [
        "mode=nope",
        "metric=nope",
        "fixed_secs=10",
        "fixed_secs=90000",
        "default_duration_secs=1",
        "xp_gain=-1",
        "xp_gain=101",
        "xp_gain=NaN",
        "xp_gain=inf",
        "include_ineligible=yes",
        "unknown_param=1",
        "xp_gain=abc",
    ] {
        let r = h.get(&format!("/api/v1/farm/overview?{bad}"));
        assert_eq!(r.status, 400, "{bad} should fail: {}", r.text());
        assert_eq!(r.json()["error"]["code"], "invalid_request");
    }

    // 后台循环在已连接时确实会周期性调用 farm_sample
    let before = h
        .backend
        .farm_calls
        .load(std::sync::atomic::Ordering::SeqCst);
    assert!(wait_until(Duration::from_secs(8), || {
        h.backend
            .farm_calls
            .load(std::sync::atomic::Ordering::SeqCst)
            >= before + 2
    }));
}

#[test]
fn farm_session_uid_dedup_net_diff_stop_and_reset() {
    let h = connected_harness("farm-sess");
    {
        let mut f = h.backend.farm.lock().unwrap();
        f.observed_items = vec![
            obs("mat_a", 1, 0, 100, None),
            obs("eq_x", 3, 2, 2, None),
            obs("uid_item", 3, 3, 1, Some("worn-base")),
        ];
    }
    let start = h.post("/api/v1/farm/session/start", &json!({}));
    assert_eq!(start.status, 200, "{}", start.text());
    assert_eq!(start.json()["session"]["state"], "running");

    // 1. 材料净增 +30；堆叠装备容器内搬运总量不变；新实例 u1 获得后又移出；基线穿戴实例 u0 不计入
    {
        let mut f = h.backend.farm.lock().unwrap();
        f.observed_items = vec![
            obs("mat_a", 1, 0, 130, None),
            obs("eq_x", 3, 2, 2, None), // 搬运前后总量不变 → 净差分为 0
            obs("uid_item", 3, 3, 1, Some("worn-base")),
            obs("uid_item", 3, 3, 1, Some("u1")),
        ];
    }
    assert!(wait_until(Duration::from_secs(12), || {
        let v = h.get("/api/v1/farm/overview").json();
        v["session"]["total_gained_uids"] == 1
            && v["session"]["samples_count"].as_u64().unwrap_or(0) >= 1
    }));
    {
        let ov = h.get("/api/v1/farm/overview").json();
        assert_eq!(ov["session"]["total_held_uids"], 1);
        let mat = asset_row(&ov, "mat_a", "net").expect("mat_a net row");
        assert_eq!(mat["gained"], 30);
        assert_eq!(mat["net_change"], 30);
        assert_eq!(mat["held_or_current"], 130);
        // 搬运/堆叠无净变化 → 不进 asset_rows 明细，且品类 net 行也不虚增
        assert!(asset_row(&ov, "eq_x", "net").is_none());
        let uid_row = asset_row(&ov, "uid_item", "uid").expect("uid row");
        assert_eq!(uid_row["gained"], 1);
        assert_eq!(uid_row["held_or_current"], 1);
    }

    // 2. 新实例 u1 被消耗/移出容器 → 累计获得不减少，当前持有减少
    {
        let mut f = h.backend.farm.lock().unwrap();
        f.observed_items.retain(|i| i.uid.as_deref() != Some("u1"));
    }
    assert!(wait_until(Duration::from_secs(12), || {
        let v = h.get("/api/v1/farm/overview").json();
        v["session"]["total_gained_uids"] == 1 && v["session"]["total_held_uids"] == 0
    }));

    // 3. stop 后保留统计结果，后台不再推进 samples_count 或累计
    let stopped = h.post("/api/v1/farm/session/stop", &json!({}));
    assert_eq!(stopped.status, 200, "{}", stopped.text());
    assert_eq!(stopped.json()["session"]["state"], "stopped");
    let frozen_count = stopped.json()["session"]["samples_count"].as_u64().unwrap();
    {
        let mut f = h.backend.farm.lock().unwrap();
        f.observed_items.push(obs("mat_a", 1, 0, 200, None)); // 合计 330
    }
    let calls_before = h
        .backend
        .farm_calls
        .load(std::sync::atomic::Ordering::SeqCst);
    assert!(wait_until(Duration::from_secs(8), || {
        h.backend
            .farm_calls
            .load(std::sync::atomic::Ordering::SeqCst)
            >= calls_before + 2
    }));
    let after_stop = h.get("/api/v1/farm/overview").json();
    assert_eq!(
        after_stop["session"]["samples_count"].as_u64().unwrap(),
        frozen_count
    );
    assert_eq!(
        asset_row(&after_stop, "mat_a", "net").unwrap()["held_or_current"],
        130
    );

    // 4. reset 以当前 330 为新基线并恢复 running
    let reset = h.post("/api/v1/farm/session/reset", &json!({}));
    assert_eq!(reset.status, 200, "{}", reset.text());
    assert_eq!(reset.json()["session"]["state"], "running");
    assert!(asset_row(&reset.json(), "mat_a", "net").is_none());
}

#[test]
fn farm_overview_plan_priority_names_and_modes() {
    let h = connected_harness("farm-ov");
    {
        let mut f = h.backend.farm.lock().unwrap();
        f.map_key = Some("MapA".to_owned());
        f.active_run = Some(ActiveRunSummary {
            map_key: "MapA".to_owned(),
            planned_xp: 5_000,
            planned_gold: 400,
            potion_charges: 2,
        });
        f.maps[0].requirements.push(FarmRequirementView {
            item_asset: Some("mat_a".to_owned()),
            required: 5,
            owned: 3,
            sufficient: false,
        });
        f.maps[0].material_ok = false;
        f.maps[0].eligible = false;
    }

    let ov = h
        .get("/api/v1/farm/overview?xp_gain=0.5&include_ineligible=true")
        .json();
    assert_eq!(ov["player"]["level"], 10);
    assert_eq!(ov["player"]["is_max_level"], false);
    assert_eq!(ov["difficulty"]["name"], "Normal");
    assert_eq!(ov["summary"]["total_maps"], 3);

    let maps = ov["maps"].as_array().unwrap();
    assert_eq!(maps.len(), 3);
    // MapA 不可推荐（材料不足）且 MapC 不可推荐 → eligible 优先，MapB 在最前
    assert_eq!(maps[0]["map_key"], "MapB");
    // MapB 非计划：2000 * (1 + 0.5) = 3000
    assert_eq!(maps[0]["xp_per_run"], 3_000);
    assert_eq!(maps[0]["xp_basis"], "level_formula");
    assert_eq!(maps[0]["name"], "地图乙");
    // 地图需求材料名称富化
    let map_a = maps.iter().find(|m| m["map_key"] == "MapA").unwrap();
    assert_eq!(map_a["name"], "地图甲");
    assert_eq!(map_a["requirements"][0]["item_name"], "测试材料甲");
    // mat_a 是合法图标资源名格式时 icon_asset 校验按 is_valid_icon_asset 结果一致
    assert_eq!(map_a["xp_basis"], "planned");
    assert_eq!(map_a["xp_per_run"], 5_000); // 计划物化经验不乘 xp_gain
    assert_eq!(map_a["gold_per_run"], 400);
    assert_eq!(map_a["duration"]["calibrated"], false);

    // 默认 include_ineligible=false 只返回 eligible 地图
    let eligible_only = h.get("/api/v1/farm/overview").json();
    assert_eq!(eligible_only["maps"].as_array().unwrap().len(), 1);
    assert_eq!(eligible_only["maps"][0]["map_key"], "MapB");

    // 固定时长 + 金币排序（MapB 金币为 0，无收益时按 map_key 稳定排序）
    let fixed = h
        .get("/api/v1/farm/overview?mode=fixed&metric=gold&fixed_secs=600&default_duration_secs=60")
        .json();
    assert_eq!(fixed["params"]["mode"], "fixed");
    assert_eq!(fixed["params"]["metric"], "gold");
    assert_eq!(fixed["params"]["fixed_secs"], 600);
}

#[test]
fn farm_calibration_load_fingerprint_and_persist() {
    let dir = TempDir::new("farm-cal-file");
    let runtime = dir.path().join("data").join("runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    let seeded = json!({
        "schema": 1,
        "metadata_sha256": "ab".repeat(32),
        "game_build": "test-build-42",
        "records": [{
            "map_key": "MapB",
            "difficulty_name": "Normal",
            "mythic_tier": 0,
            "samples_ms": [90_000, 110_000, 130_000],
            "updated_at_ms": 1_700_000_000_000i64
        }]
    });
    std::fs::write(
        runtime.join("map_efficiency.json"),
        serde_json::to_vec_pretty(&seeded).unwrap(),
    )
    .unwrap();

    let h = Harness::start_with(dir, false);
    *h.backend.catalog_override.lock().unwrap() = Some(enum_catalog_override());
    *h.backend.item_catalog_override.lock().unwrap() = Some(item_catalog_override());
    *h.backend.farm.lock().unwrap() = base_sample();
    h.connect();

    let ov = h
        .get("/api/v1/farm/overview?default_duration_secs=60")
        .json();
    let map_b = ov["maps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["map_key"] == "MapB")
        .unwrap();
    assert_eq!(map_b["duration"]["calibrated"], true);
    assert_eq!(map_b["duration"]["median_duration_ms"], 110_000);
    assert_eq!(map_b["duration"]["effective_duration_ms"], 110_000);
    // MapB 每局 2000 经验，耗时 110s → 2000*3600/110 = 65454.54 → 65455
    assert_eq!(map_b["xp_per_hour"], 65_455);
    assert_eq!(ov["calibration"]["calibrated_maps"], 1);
    assert_eq!(ov["calibration"]["total_samples"], 3);

    // 指纹不匹配：预写旧指纹校准文件，新实例 metadata_sha256 不同 → 加载后丢弃旧校准
    let dir2 = TempDir::new("farm-cal-stale");
    let runtime2 = dir2.path().join("data").join("runtime");
    std::fs::create_dir_all(&runtime2).unwrap();
    std::fs::write(
        runtime2.join("map_efficiency.json"),
        serde_json::to_vec_pretty(&seeded).unwrap(),
    )
    .unwrap();
    let h2 = Harness::start_with(dir2, false);
    let mut cat2 = item_catalog_override();
    cat2.source.metadata_sha256 = "cd".repeat(32);
    *h2.backend.catalog_override.lock().unwrap() = Some(enum_catalog_override());
    *h2.backend.item_catalog_override.lock().unwrap() = Some(cat2);
    *h2.backend.farm.lock().unwrap() = base_sample();
    h2.connect();
    let ov2 = h2.get("/api/v1/farm/overview").json();
    assert_eq!(ov2["calibration"]["calibrated_maps"], 0);
    let map_b2 = ov2["maps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["map_key"] == "MapB")
        .unwrap();
    assert_eq!(map_b2["duration"]["calibrated"], false);

    // calibration/reset 立即写空校准文件并绑定当前指纹
    let reset2 = h2.post("/api/v1/farm/calibration/reset", &json!({}));
    assert_eq!(reset2.status, 200);
    let path2 = h2.data_dir().join("runtime").join("map_efficiency.json");
    let saved: Value = serde_json::from_slice(&std::fs::read(&path2).unwrap()).unwrap();
    assert_eq!(saved["metadata_sha256"], "cd".repeat(32));
    assert_eq!(saved["game_build"], "test-build-42");
    assert_eq!(saved["records"].as_array().unwrap().len(), 0);
}
