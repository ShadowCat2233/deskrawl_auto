//! M11a 接口：角色已穿戴装备（GET /api/v1/character）与按装备复制规则（POST /api/v1/rules/copy）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use deskrawl_core::{Affix, EnumKind, Instance, InstanceState, ItemDef};
use deskrawl_game::{CharacterEquipment, EquippedSlot};
use serde_json::{Value, json};
use support::{Harness, Response};

fn operation_id(response: &Response) -> String {
    assert_eq!(response.status, 202, "{}", response.text());
    response.json()["operation_id"].as_str().unwrap().to_owned()
}

fn catalog_override() -> deskrawl_core::EnumCatalog {
    let mut cat = support::enum_catalog();
    cat.insert(
        EnumKind::EquipSlot,
        vec![
            ("SlotNone".to_owned(), 0),
            ("Weapon".to_owned(), 1),
            ("Ring".to_owned(), 7),
            ("Minion".to_owned(), 12),
        ],
    );
    cat.insert(EnumKind::Stat, vec![("WeaponDamage".to_owned(), 1)]);
    cat.insert(EnumKind::ModifierKind, vec![("Flat".to_owned(), 0)]);
    cat
}

fn equipped() -> CharacterEquipment {
    CharacterEquipment {
        hero_class: Some(1),
        primary_stat: Some(0),
        primary_stat_name: Some("Strength".to_owned()),
        level: Some(10),
        gold: None,
        max_hp: Some(220),
        current_hp: Some(200),
        max_mana: Some(100),
        current_mana: Some(90),
        slots: vec![
            EquippedSlot {
                slot: "Weapon".to_owned(),
                slot_value: 0,
                uid: Some("uid-1".to_owned()),
                item: Some(ItemDef {
                    asset: Some("blade_alpha".to_owned()),
                    item_type: 1,
                    equip_slot: 1,
                    base_rarity: 3,
                    class_mask: 1,
                    max_stack: 1,
                }),
                instance: InstanceState::Present(Instance {
                    item_level: 10,
                    rarity: 3,
                    locked: false,
                    affixes: vec![Affix {
                        stat: 1,
                        kind: 0,
                        value: Some(5.0),
                    }],
                    upgrade_level: None,
                    is_ancient: None,
                    is_black_mist: None,
                }),
            },
            EquippedSlot {
                slot: "Minion".to_owned(),
                slot_value: 12,
                uid: None,
                item: None,
                instance: InstanceState::None,
            },
        ],
        issues: vec![],
    }
}

fn rule(id: &str) -> Value {
    json!({
        "id": id,
        "name": "测试规则",
        "enabled": true,
        "action": "mark",
        "filter": {
            "containers": [],
            "item_types": [],
            "equip_slots": [],
            "rarities": ["TierGrand"],
            "classes": [],
            "level": {"min": null, "max": null},
            "locked": null,
            "ancient": null
        },
        "stats": [{"stat": "WeaponDamage", "kind": null, "op": "gte", "value": 5}],
        "min_hits": 1
    })
}

#[test]
fn character_requires_connection() {
    let h = Harness::start("character-offline");
    h.get("/api/v1/character")
        .assert_error(409, "not_connected");
}

#[test]
fn character_reports_equipment_and_power_comparisons() {
    let h = Harness::start("character");
    *h.backend.catalog_override.lock().unwrap() = Some(catalog_override());
    *h.backend.character.lock().unwrap() = Some(equipped());
    h.connect();
    // 触发一次快照，使 /character 能读到候选装备。
    let id = operation_id(&h.post("/api/v1/game/refresh", &json!({})));
    h.wait_operation(&id);

    let value = h.get("/api/v1/character").json();
    assert_eq!(value["hero"]["class"]["name"], "ClassFighter");
    assert_eq!(value["hero"]["primary_stat"]["name"], "Strength");
    assert_eq!(value["hero"]["level"], 10);
    assert_eq!(value["hero"]["max_hp"], 220);
    let slots = value["slots"].as_array().unwrap();
    assert_eq!(slots.len(), 2);
    assert_eq!(slots[0]["slot"], "Weapon");
    assert_eq!(slots[0]["owner"], "character");
    assert_eq!(slots[0]["definition"]["equip_slot"]["name"], "Weapon");
    assert_eq!(slots[0]["instance"]["item_level"], 10);
    assert!(
        (slots[0]["power"]["total"].as_f64().unwrap() - 5.0).abs() < 1e-9,
        "{}",
        value
    );
    assert!(
        slots[0]["name"].as_str().unwrap().contains("Blade")
            || slots[0]["name"].as_str().unwrap().contains("之刃")
    );
    assert!(slots[1]["item"].is_null());
    assert!(value["disclaimer"].as_str().unwrap().contains("仅供参考"));

    let candidates = value["candidates"].as_array().unwrap();
    let blade = candidates
        .iter()
        .find(|c| c["asset"] == "blade_alpha")
        .expect("应有候选装备");
    assert_eq!(blade["comparisons"][0]["slot"], "Weapon");
    assert!(
        (blade["comparisons"][0]["delta"].as_f64().unwrap() - 7.0).abs() < 1e-9,
        "{blade}"
    );
}

#[test]
fn rules_copy_appends_owned_rule_and_rejects_bad_requests() {
    let h = Harness::start("copy");
    *h.backend.catalog_override.lock().unwrap() = Some(catalog_override());
    h.connect();

    let revision = h.get("/api/v1/rules").json()["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    let saved = h.post(
        "/api/v1/rules/save",
        &json!({"rule": rule("r-src"), "expected_revision": revision}),
    );
    assert_eq!(saved.status, 200, "{}", saved.text());
    let revision = saved.json()["revision"].as_str().unwrap().to_owned();

    let copied = h.post(
        "/api/v1/rules/copy",
        &json!({"rule_id": "r-src", "equip_slot": "Weapon", "expected_revision": revision}),
    );
    assert_eq!(copied.status, 200, "{}", copied.text());
    let body = copied.json();
    assert_eq!(body["rule"]["id"], "r-src-copy");
    assert_eq!(body["rule"]["filter"]["equip_slots"], json!(["Weapon"]));
    assert_eq!(body["rule"]["filter"]["equip_owner"], "character");
    assert!(body["rule"]["name"].as_str().unwrap().contains("Weapon"));
    let revision = body["revision"].as_str().unwrap().to_owned();

    let again = h.post(
        "/api/v1/rules/copy",
        &json!({"rule_id": "r-src", "equip_slot": "Minion", "name": "仆从规则", "expected_revision": revision}),
    );
    assert_eq!(again.status, 200, "{}", again.text());
    let body = again.json();
    assert_eq!(body["rule"]["id"], "r-src-copy2");
    assert_eq!(body["rule"]["filter"]["equip_slots"], json!(["Minion"]));
    assert_eq!(body["rule"]["filter"]["equip_owner"], "minion");
    assert_eq!(body["rule"]["name"], "仆从规则");
    let revision = body["revision"].as_str().unwrap().to_owned();

    // 旧 revision 冲突
    h.post(
        "/api/v1/rules/copy",
        &json!({"rule_id": "r-src", "equip_slot": "Weapon", "expected_revision": "stale"}),
    )
    .assert_error(409, "conflict");
    // 找不到来源规则
    h.post(
        "/api/v1/rules/copy",
        &json!({"rule_id": "r-missing", "equip_slot": "Weapon", "expected_revision": revision}),
    )
    .assert_error(400, "invalid_request");
    // 部位不在枚举目录中
    h.post(
        "/api/v1/rules/copy",
        &json!({"rule_id": "r-src", "equip_slot": "NoSuchSlot", "expected_revision": revision}),
    )
    .assert_error(400, "rule_invalid");
    // 缺少必填字段
    h.post(
        "/api/v1/rules/copy",
        &json!({"rule_id": "r-src", "expected_revision": revision}),
    )
    .assert_error(400, "invalid_request");

    let list = h.get("/api/v1/rules").json();
    assert_eq!(list["document"]["rules"].as_array().unwrap().len(), 3);
}
