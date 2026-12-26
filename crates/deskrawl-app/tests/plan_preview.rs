//! M12a 接口：当前在线战斗关卡的掉落计划预览（GET /api/v1/plan/preview）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use deskrawl_core::{EnumCatalog, EnumKind, ItemCatalog, ItemCategory};
use deskrawl_game::{
    WavePlanDefData, WavePlanItem, WavePlanModifier, WavePlanPreview, WavePlanStatus, WavePlanWave,
};
use serde_json::{Value, json};
use support::{CHINESE, Harness};

fn catalog_override() -> EnumCatalog {
    let mut cat = support::enum_catalog();
    let list = |items: &[(&str, i64)]| -> Vec<(String, i64)> {
        items.iter().map(|(n, v)| ((*n).to_owned(), *v)).collect()
    };
    cat.insert(EnumKind::ItemType, list(&[("Equipment", 3), ("Gem", 6)]));
    cat.insert(
        EnumKind::EquipSlot,
        list(&[("SlotNone", 0), ("Weapon", 1), ("Ring", 7)]),
    );
    cat.insert(
        EnumKind::Rarity,
        list(&[("Common", 0), ("Rare", 2), ("Legendary", 3)]),
    );
    cat.insert(
        EnumKind::Stat,
        list(&[("StatNone", 0), ("Strength", 1), ("Armor", 2)]),
    );
    cat.insert(EnumKind::ModifierKind, list(&[("Flat", 0), ("Percent", 1)]));
    cat
}

fn item_catalog_override() -> ItemCatalog {
    let mut cat = support::item_catalog();
    let zh = |s: &str| [(CHINESE.to_owned(), s.to_owned())].into_iter().collect();
    cat.definitions.insert("blade_a".to_owned(), zh("测试长刀"));
    cat.stat_names.insert("Strength".to_owned(), zh("力量"));
    cat.enum_labels
        .entry(EnumKind::Rarity)
        .or_default()
        .insert("Legendary".to_owned(), zh("传说"));
    cat.enum_labels
        .entry(EnumKind::Rarity)
        .or_default()
        .insert("Common".to_owned(), zh("普通"));
    cat.enum_labels
        .entry(EnumKind::EquipSlot)
        .or_default()
        .insert("Weapon".to_owned(), zh("武器"));
    cat.enum_labels
        .entry(EnumKind::ModifierKind)
        .or_default()
        .insert("Flat".to_owned(), zh("固定值"));
    cat.rarity_colors
        .insert("Legendary".to_owned(), "#ff8800".to_owned());
    cat.rarity_colors
        .insert("Common".to_owned(), "#cccccc".to_owned());
    cat.rarity_colors
        .insert("BlackMist".to_owned(), "#8822aa".to_owned());
    cat.item_categories
        .insert("blade_a".to_owned(), ItemCategory::Equipment);
    cat
}

fn def(item_type: i32, equip_slot: i32) -> Option<WavePlanDefData> {
    Some(WavePlanDefData {
        item_type,
        base_rarity: 0,
        equip_slot,
        class_mask: 0,
        max_stack: 1,
        has_ancient_of: false,
    })
}

fn ready_preview() -> WavePlanPreview {
    WavePlanPreview {
        status: WavePlanStatus::Ready,
        reason: None,
        reason_code: None,
        area: Some("Combat".to_owned()),
        game_state: Some("Playing".to_owned()),
        character_mode: Some("Online".to_owned()),
        map_id: Some("Beach2".to_owned()),
        difficulty: Some("Normal".to_owned()),
        mythic_tier: Some(0),
        is_mythic_map: false,
        total_planned_xp: 800,
        waves: vec![
            WavePlanWave {
                wave: 1,
                wave_type: String::new(),
                level: 10,
                enemy_count: 3,
                boss_groups: 0,
                planned_xp: 300,
                gold: 100,
                potion_charges: 1,
                loot_present: true,
                items: vec![
                    WavePlanItem {
                        drop_id: "d-1".to_owned(),
                        base_item_id: "blade_a".to_owned(),
                        slot: "Weapon".to_owned(),
                        rarity: "Legendary".to_owned(),
                        item_level: 12,
                        ancient: false,
                        black_mist: false,
                        sockets: 1,
                        qty: 2,
                        modifiers: vec![WavePlanModifier {
                            stat: "Strength".to_owned(),
                            modifier_type: "Flat".to_owned(),
                            value: 5.0,
                        }],
                        def: def(3, 1),
                    },
                    WavePlanItem {
                        drop_id: "d-2".to_owned(),
                        base_item_id: "gem_b".to_owned(),
                        slot: String::new(),
                        rarity: "rare".to_owned(),
                        item_level: 5,
                        ancient: false,
                        black_mist: true,
                        sockets: 0,
                        qty: 3,
                        modifiers: vec![WavePlanModifier {
                            stat: "UnknownStat".to_owned(),
                            modifier_type: "BadKind".to_owned(),
                            value: f32::NAN,
                        }],
                        def: def(6, 7),
                    },
                    WavePlanItem {
                        drop_id: "d-3".to_owned(),
                        base_item_id: "../evil".to_owned(),
                        slot: String::new(),
                        rarity: "Legendary".to_owned(),
                        item_level: 1,
                        ancient: false,
                        black_mist: false,
                        sockets: 0,
                        qty: 10,
                        modifiers: Vec::new(),
                        def: None,
                    },
                ],
            },
            WavePlanWave {
                wave: 2,
                wave_type: "boss".to_owned(),
                level: 12,
                enemy_count: 1,
                boss_groups: 1,
                planned_xp: 500,
                gold: -20,
                potion_charges: 0,
                loot_present: false,
                items: Vec::new(),
            },
        ],
        issues: Vec::new(),
    }
}

fn mark_legendary_rule(id: &str, rarity: &str) -> Value {
    json!({
        "id": id,
        "name": "传说规则",
        "enabled": true,
        "action": "mark",
        "filter": {
            "containers": [],
            "item_types": [],
            "equip_slots": [],
            "rarities": [rarity],
            "classes": [],
            "level": {"min": null, "max": null},
            "locked": null,
            "ancient": null
        },
        "stats": [{"stat": "Strength", "kind": null, "op": "gte", "value": 1}],
        "min_hits": 1
    })
}

fn save_rule(h: &Harness, rule: &Value) -> support::Response {
    let revision = h.get("/api/v1/rules").json()["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    h.post(
        "/api/v1/rules/save",
        &json!({ "rule": rule, "expected_revision": revision }),
    )
}

fn tree_bytes(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&current)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                stack.push(path);
            } else {
                let rel = path.strip_prefix(dir).unwrap().to_path_buf();
                out.insert(rel, std::fs::read(&path).unwrap());
            }
        }
    }
    out
}

#[test]
fn plan_preview_requires_connection() {
    let h = Harness::start("plan-preview-offline");
    h.get("/api/v1/plan/preview")
        .assert_error(409, "not_connected");
}

#[test]
fn plan_preview_enriches_items_rules_and_skips_unresolvable() {
    let h = Harness::start("plan-preview-ready");
    *h.backend.catalog_override.lock().unwrap() = Some(catalog_override());
    *h.backend.item_catalog_override.lock().unwrap() = Some(item_catalog_override());
    *h.backend.wave_plan.lock().unwrap() = Some(ready_preview());
    h.connect();
    let saved = save_rule(&h, &mark_legendary_rule("r-legend", "Legendary"));
    assert_eq!(saved.status, 200, "{}", saved.text());

    let value = h.get("/api/v1/plan/preview").json();
    assert_eq!(value["status"], "ready", "{value}");
    assert_eq!(value["reason"], Value::Null);
    assert_eq!(value["summary"]["map_id"], "Beach2");
    assert_eq!(value["summary"]["wave_count"], 2);
    assert_eq!(value["summary"]["valid_item_count"], 2);
    assert_eq!(value["summary"]["skipped_item_count"], 1);
    assert_eq!(value["summary"]["total_qty"], 5);
    assert_eq!(value["summary"]["total_gold"], 100);
    assert_eq!(value["summary"]["total_planned_xp"], 800);
    assert_eq!(value["summary"]["rules_available"], true);
    assert!(value["issues"].as_array().unwrap().is_empty());

    let waves = value["waves"].as_array().unwrap();
    assert_eq!(waves.len(), 2);
    let items = waves[0]["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);

    let blade = &items[0];
    assert_eq!(blade["name"], "测试长刀");
    assert_eq!(blade["icon_asset"], "blade_a");
    assert_eq!(blade["category"], "equipment");
    assert_eq!(blade["category_label"], "装备");
    assert_eq!(blade["rarity"]["name"], "Legendary");
    assert_eq!(blade["rarity"]["label"], "传说");
    assert_eq!(blade["rarity"]["color"], "#ff8800");
    assert_eq!(blade["rarity"]["fallback"], false);
    assert_eq!(blade["equip_slot"]["label"], "武器");
    assert_eq!(blade["equip_slot"]["from_plan"], true);
    assert_eq!(blade["resolvable"], true);
    assert_eq!(blade["modifiers"][0]["stat_label"], "力量");
    assert_eq!(blade["modifiers"][0]["kind_label"], "固定值");
    assert_eq!(blade["modifiers"][0]["value"], 5.0);
    assert_eq!(blade["modifiers"][0]["warning"], Value::Null);
    assert_eq!(blade["rule"]["outcome"], "match");
    assert_eq!(blade["rule"]["highlight"], true);
    assert_eq!(blade["rule"]["decider"], "传说规则");

    let gem = &items[1];
    assert_eq!(gem["base_item_id"], "gem_b");
    assert_eq!(gem["rarity"]["fallback"], true);
    assert_eq!(gem["rarity"]["name"], "Common");
    assert_eq!(gem["rarity"]["color"], "#8822aa", "黑雾品质优先用黑雾色");
    assert_eq!(gem["equip_slot"]["from_plan"], false);
    assert_eq!(gem["equip_slot"]["value"], 7);
    assert_eq!(gem["modifiers"][0]["value"], Value::Null);
    assert_eq!(gem["modifiers"][0]["value_valid"], false);
    let warning = gem["modifiers"][0]["warning"].as_str().unwrap();
    assert!(warning.contains("属性名未识别"), "{warning}");
    assert!(warning.contains("数值类型未识别"), "{warning}");
    assert!(warning.contains("非有限值"), "{warning}");
    assert_eq!(gem["rule"]["highlight"], false);

    let missing = &items[2];
    assert_eq!(missing["resolvable"], false);
    assert_eq!(missing["icon_asset"], Value::Null);
    assert!(missing["skipped_reason"].as_str().is_some());
    assert_eq!(missing["category"], "other");
    assert_eq!(missing["rule"]["highlight"], false);

    assert_eq!(waves[1]["loot_present"], false);
    assert_eq!(waves[1]["items"].as_array().unwrap().len(), 0);
}

#[test]
fn plan_preview_unavailable_and_changing_have_no_items() {
    let h = Harness::start("plan-preview-unavailable");
    *h.backend.catalog_override.lock().unwrap() = Some(catalog_override());
    h.connect();

    let mut p = ready_preview();
    p.status = WavePlanStatus::Unavailable;
    p.reason = Some("当前角色不是在线角色，不展示掉落预览".to_owned());
    p.reason_code = Some("not_online".to_owned());
    p.waves.clear();
    p.map_id = None;
    p.difficulty = None;
    p.mythic_tier = None;
    p.total_planned_xp = 0;
    *h.backend.wave_plan.lock().unwrap() = Some(p);
    let value = h.get("/api/v1/plan/preview").json();
    assert_eq!(value["status"], "unavailable");
    assert_eq!(value["reason_code"], "not_online");
    assert_eq!(value["waves"].as_array().unwrap().len(), 0);
    assert_eq!(value["summary"]["map_id"], Value::Null);
    assert_eq!(value["summary"]["wave_count"], 0);

    let mut c = ready_preview();
    c.status = WavePlanStatus::Changing;
    c.reason = Some("读取期间计划数据发生变化".to_owned());
    c.reason_code = Some("changing".to_owned());
    c.waves.clear();
    *h.backend.wave_plan.lock().unwrap() = Some(c);
    let value = h.get("/api/v1/plan/preview").json();
    assert_eq!(value["status"], "changing");
    assert_eq!(value["reason_code"], "changing");
    assert_eq!(value["waves"].as_array().unwrap().len(), 0);
}

#[test]
fn plan_preview_empty_rules_do_not_block_preview() {
    let h = Harness::start("plan-preview-empty-rules");
    *h.backend.catalog_override.lock().unwrap() = Some(catalog_override());
    *h.backend.wave_plan.lock().unwrap() = Some(ready_preview());
    h.connect();

    let empty_rules = h.get("/api/v1/plan/preview").json();
    assert_eq!(empty_rules["status"], "ready");
    assert_eq!(empty_rules["summary"]["rules_available"], false);
    assert!(
        empty_rules["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i.as_str().unwrap_or("").contains("规则未编译或为空"))
    );
    assert_eq!(
        empty_rules["waves"][0]["items"][0]["rule"]["outcome"],
        "no_match"
    );
    assert_eq!(
        empty_rules["waves"][0]["items"][0]["rule"]["highlight"],
        false
    );
}

#[test]
fn plan_preview_invalid_rule_entries_are_skipped_without_blocking() {
    // 预置 schema 合法但引用未知品质枚举的规则（绕过 /rules/save 的拦截）：
    // RuleSet::compile 返回 Ok 并把该条标为 Invalid，CompiledRuleSet::active 跳过它，
    // 预览应正常返回且不高亮任何物品。
    let dir = support::TempDir::new("plan-preview-bad-rules");
    {
        let data =
            deskrawl_store::DataDir::resolve_from(Some(&dir.path().join("data")), None).unwrap();
        let store = deskrawl_store::Store::open(data).unwrap();
        let rules = deskrawl_core::RuleSet::from_value(&json!({
            "schema": 1,
            "affix_capacity": {},
            "rules": [mark_legendary_rule("r-bad", "NoSuchRarity")],
        }))
        .unwrap();
        store
            .save_as(deskrawl_store::DocumentKind::Rules, &rules)
            .unwrap();
    }
    let h = Harness::start_with(dir, false);
    *h.backend.catalog_override.lock().unwrap() = Some(catalog_override());
    *h.backend.wave_plan.lock().unwrap() = Some(ready_preview());
    h.connect();

    let value = h.get("/api/v1/plan/preview").json();
    assert_eq!(value["status"], "ready");
    for wave in value["waves"].as_array().unwrap() {
        for item in wave["items"].as_array().unwrap() {
            assert_eq!(item["rule"]["outcome"], "no_match");
            assert_eq!(item["rule"]["highlight"], false);
        }
    }
}

#[test]
fn plan_preview_does_not_snapshot_write_files_or_emit_changes() {
    let h = Harness::start("plan-preview-readonly");
    *h.backend.catalog_override.lock().unwrap() = Some(catalog_override());
    *h.backend.wave_plan.lock().unwrap() = Some(ready_preview());
    h.connect();
    let op = h.post("/api/v1/game/refresh", &json!({}));
    let op_id = op.json()["operation_id"].as_str().unwrap().to_owned();
    h.wait_operation(&op_id);
    let saved = save_rule(&h, &mark_legendary_rule("r-legend", "Legendary"));
    assert_eq!(saved.status, 200, "{}", saved.text());

    let before_files = tree_bytes(h.dir.path());
    let before_state = h.state();
    let before_snapshots = h
        .backend
        .snapshots
        .load(std::sync::atomic::Ordering::SeqCst);
    let before_revision = h.get("/api/v1/rules").json()["revision"].clone();

    for _ in 0..2 {
        let value = h.get("/api/v1/plan/preview").json();
        assert_eq!(value["status"], "ready");
    }

    assert_eq!(
        tree_bytes(h.dir.path()),
        before_files,
        "预览接口不得写入任何本地文件"
    );
    assert_eq!(
        h.state()["game"]["snapshot_at"],
        before_state["game"]["snapshot_at"]
    );
    assert_eq!(
        h.backend
            .snapshots
            .load(std::sync::atomic::Ordering::SeqCst),
        before_snapshots,
        "预览接口不得调用 backend.snapshot()"
    );
    assert_eq!(h.get("/api/v1/rules").json()["revision"], before_revision);
}
