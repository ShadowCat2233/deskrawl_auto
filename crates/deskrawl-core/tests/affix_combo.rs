//! 词条组合核心解析、编译与三值判定测试（虚构枚举与词条数据）。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use deskrawl_core::{
    Action, Affix, AffixComboDoc, ComboStatus, ContainerKind, EnumCatalog, EnumKind, Instance,
    InstanceState, ItemDef, Slot, Verdict, evaluate_combo,
};
use serde_json::{Value, json};

fn catalog() -> EnumCatalog {
    let mut c = EnumCatalog::new();
    c.insert(
        EnumKind::EquipSlot,
        vec![("SlotHand".to_owned(), 1), ("Minion".to_owned(), 12)],
    );
    c.insert(
        EnumKind::Rarity,
        vec![("TierPlain".to_owned(), 0), ("TierGrand".to_owned(), 3)],
    );
    c.insert(
        EnumKind::Stat,
        vec![("StatMight".to_owned(), 1), ("StatGuard".to_owned(), 2)],
    );
    c.insert(
        EnumKind::ModifierKind,
        vec![("ModFlat".to_owned(), 0), ("ModPct".to_owned(), 1)],
    );
    c
}

fn cond(stat: &str, value: f64) -> Value {
    json!({"stat": stat, "kind": null, "op": "gte", "value": value})
}

fn combo_value(id: &str) -> Value {
    json!({
        "id": id,
        "name": "测试组合",
        "main": [cond("StatMight", 10.0)],
        "sub": [cond("StatGuard", 5.0), cond("StatMight", 20.0)],
        "sub_min_hits": 1,
        "pool": [cond("StatGuard", 50.0)],
        "pool_min_hits": 0
    })
}

fn doc_value() -> Value {
    json!({
        "schema": 1,
        "groups": [{
            "equip_slot": "SlotHand",
            "asset": "blade_alpha",
            "combos": [combo_value("combo-1")]
        }]
    })
}

fn slot(affixes: Vec<Affix>, asset: Option<&str>, rarity: i32) -> Slot {
    Slot {
        index: 0,
        count: 1,
        uid: Some("u-1".to_owned()),
        slot_locked: false,
        item: Some(ItemDef {
            asset: asset.map(str::to_owned),
            item_type: 1,
            equip_slot: 1,
            base_rarity: rarity,
            class_mask: 1,
            max_stack: 1,
        }),
        instance: InstanceState::Present(Instance {
            item_level: 10,
            rarity,
            locked: false,
            affixes,
            upgrade_level: None,
            is_ancient: None,
            is_black_mist: None,
        }),
        issues: Vec::new(),
    }
}

fn affix(stat: i32, value: f32) -> Affix {
    Affix {
        stat,
        kind: 0,
        value: Some(value),
    }
}

#[test]
fn parses_defaults_and_round_trips() {
    let mut v = doc_value();
    v["groups"][0]["combos"][0] = json!({"id": "combo-1", "name": "  默认组合  "});
    let doc = AffixComboDoc::from_value(&v).unwrap();
    let c = &doc.groups[0].combos[0];
    assert_eq!(c.name, "默认组合");
    assert!(c.enabled);
    assert_eq!(c.action, Action::Lock);
    assert_eq!(c.sub_min_hits, 0);
    assert_eq!(c.pool_min_hits, 0);

    let v2 = serde_json::to_value(&doc).unwrap();
    assert_eq!(v2["groups"][0]["combos"][0]["sub_min_hits"], 0);
    assert_eq!(AffixComboDoc::from_value(&v2).unwrap(), doc);

    let full = AffixComboDoc::from_value(&doc_value()).unwrap();
    let combo = &full.groups[0].combos[0];
    assert_eq!(combo.sub_min_hits, 1);
    assert_eq!(combo.pool_min_hits, 0);
    let ser = serde_json::to_value(&full).unwrap();
    assert_eq!(AffixComboDoc::from_value(&ser).unwrap(), full);
}

#[test]
fn rejects_structural_errors_with_paths() {
    let mut v = doc_value();
    v["extra"] = json!(1);
    assert!(
        AffixComboDoc::from_value(&v)
            .unwrap_err()
            .iter()
            .any(|e| e.path == "extra")
    );

    let mut v = doc_value();
    let dup_group = v["groups"][0].clone();
    v["groups"].as_array_mut().unwrap().push(dup_group);
    let errs = AffixComboDoc::from_value(&v).unwrap_err();
    assert!(errs.iter().any(|e| e.path == "groups[1]"));

    let mut v = doc_value();
    let mut second = combo_value("combo-1");
    second["name"] = json!("另一个");
    v["groups"][0]["combos"]
        .as_array_mut()
        .unwrap()
        .push(second);
    let errs = AffixComboDoc::from_value(&v).unwrap_err();
    assert!(errs.iter().any(|e| e.path == "groups[0].combos[1].id"));

    let mut v = doc_value();
    v["groups"][0]["combos"][0]["sub_min_hits"] = json!(3);
    assert!(
        AffixComboDoc::from_value(&v)
            .unwrap_err()
            .iter()
            .any(|e| e.path == "groups[0].combos[0].sub_min_hits")
    );
    v["groups"][0]["combos"][0]["sub_min_hits"] = json!(-1);
    assert!(
        AffixComboDoc::from_value(&v)
            .unwrap_err()
            .iter()
            .any(|e| e.path == "groups[0].combos[0].sub_min_hits")
    );

    let mut v = doc_value();
    v["groups"][0]["combos"][0]["main"] = json!([
        {"stat": "StatMight", "kind": null, "op": "between", "value": 1.0}
    ]);
    assert!(
        AffixComboDoc::from_value(&v)
            .unwrap_err()
            .iter()
            .any(|e| e.path == "groups[0].combos[0].main[0].value2")
    );
    v["groups"][0]["combos"][0]["main"] = json!([cond("StatMight", 1.0), cond("StatMight", 1.0)]);
    assert!(
        AffixComboDoc::from_value(&v)
            .unwrap_err()
            .iter()
            .any(|e| e.path.contains("groups[0].combos[0].main[1]"))
    );

    let mut v = doc_value();
    v["groups"][0]["combos"][0]["action"] = json!("move_to_storage");
    assert!(
        AffixComboDoc::from_value(&v)
            .unwrap_err()
            .iter()
            .any(|e| e.path == "groups[0].combos[0].action")
    );
}

#[test]
fn compile_isolates_invalid_names() {
    let mut v = doc_value();
    v["groups"][0]["combos"]
        .as_array_mut()
        .unwrap()
        .push(combo_value("combo-2"));
    v["groups"][0]["combos"][1]["main"] = json!([cond("StatUnknown", 1.0)]);
    let doc = AffixComboDoc::from_value(&v).unwrap();
    let compiled = doc.compile(&catalog());
    assert!(
        matches!(compiled[0].status, ComboStatus::Valid(_)),
        "status = {:?}",
        compiled[0].status
    );
    assert!(
        matches!(&compiled[1].status, ComboStatus::Invalid(errs) if errs.iter().any(|e| e.path.ends_with("main[0].stat")))
    );
}

#[test]
fn three_pool_evaluation_follows_thresholds_and_unknown() {
    let doc = AffixComboDoc::from_value(&doc_value()).unwrap();
    let compiled = doc.compile(&catalog());
    let ComboStatus::Valid(cc) = &compiled[0].status else {
        panic!("expected valid");
    };
    let group = &doc.groups[0];

    let s1 = slot(vec![affix(1, 12.0), affix(2, 6.0)], Some("blade_alpha"), 3);
    assert_eq!(
        evaluate_combo(cc, group, ContainerKind::Inventory, &s1).verdict,
        Verdict::Match
    );

    let s2 = slot(vec![affix(1, 12.0), affix(2, 1.0)], Some("blade_alpha"), 3);
    assert_eq!(
        evaluate_combo(cc, group, ContainerKind::Inventory, &s2).verdict,
        Verdict::NoMatch
    );

    let mut doc2 = doc.clone();
    doc2.groups[0].combos[0].pool_min_hits = 1;
    let compiled2 = doc2.compile(&catalog());
    let ComboStatus::Valid(cc2) = &compiled2[0].status else {
        panic!()
    };
    let s3 = slot(
        vec![
            affix(1, 12.0),
            Affix {
                stat: 2,
                kind: 0,
                value: None,
            },
        ],
        Some("blade_alpha"),
        3,
    );
    assert!(matches!(
        evaluate_combo(cc2, group, ContainerKind::Inventory, &s3).verdict,
        Verdict::Unknown(_)
    ));

    let s4 = slot(
        vec![
            affix(1, 1.0),
            Affix {
                stat: 2,
                kind: 0,
                value: None,
            },
        ],
        Some("blade_alpha"),
        3,
    );
    assert_eq!(
        evaluate_combo(cc2, group, ContainerKind::Inventory, &s4).verdict,
        Verdict::NoMatch
    );

    let s5 = slot(vec![affix(1, 12.0), affix(2, 6.0)], Some("other_sword"), 3);
    assert_eq!(
        evaluate_combo(cc, group, ContainerKind::Inventory, &s5).verdict,
        Verdict::NoMatch
    );
    let s6 = slot(vec![affix(1, 12.0), affix(2, 6.0)], None, 3);
    assert!(matches!(
        evaluate_combo(cc, group, ContainerKind::Inventory, &s6).verdict,
        Verdict::Unknown(_)
    ));

    let mut generic = group.clone();
    generic.asset = None;
    assert_eq!(
        evaluate_combo(cc, &generic, ContainerKind::Inventory, &s6).verdict,
        Verdict::Match
    );
}

#[test]
fn rarity_filter_applies_across_pools() {
    let mut v = doc_value();
    v["groups"][0]["combos"][0]["rarities"] = json!(["TierGrand"]);
    let doc = AffixComboDoc::from_value(&v).unwrap();
    let compiled = doc.compile(&catalog());
    let ComboStatus::Valid(cc) = &compiled[0].status else {
        panic!()
    };
    let s = slot(vec![affix(1, 12.0), affix(2, 6.0)], Some("blade_alpha"), 0);
    assert_eq!(
        evaluate_combo(cc, &doc.groups[0], ContainerKind::Inventory, &s).verdict,
        Verdict::NoMatch
    );
}
