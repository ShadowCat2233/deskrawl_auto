//! M11a 装备归属筛选（`docs/m11a-spec.md`）：`filter.equip_owner` 的解析、编译与判定。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use deskrawl_core::{
    ContainerKind, EnumCatalog, EnumKind, Instance, InstanceState, ItemDef, RuleSet, RuleStatus,
    Slot, Subject, Verdict, evaluate,
};
use serde_json::{Value, json};

fn catalog_with_minion() -> EnumCatalog {
    let mut c = support::catalog();
    let mut slots = c
        .constants(EnumKind::EquipSlot)
        .iter()
        .map(|(name, value)| (name.clone(), *value))
        .collect::<Vec<_>>();
    slots.push(("Minion".to_owned(), 9));
    c.insert(EnumKind::EquipSlot, slots);
    c
}

fn doc(owner: Value) -> Value {
    json!({
        "schema": 1,
        "affix_capacity": {},
        "rules": [{
            "id": "r-owner",
            "name": "装备归属",
            "enabled": true,
            "action": "mark",
            "filter": {
                "containers": [],
                "item_types": [],
                "equip_slots": [],
                "rarities": [],
                "classes": [],
                "level": { "min": null, "max": null },
                "locked": null,
                "ancient": null,
                "equip_owner": owner
            },
            "stats": [],
            "min_hits": 0
        }]
    })
}

fn slot(equip_slot: i32) -> Slot {
    Slot {
        index: 0,
        count: 1,
        uid: Some("u".to_owned()),
        slot_locked: false,
        item: Some(ItemDef {
            asset: None,
            item_type: 0,
            equip_slot,
            base_rarity: 0,
            class_mask: 0,
            max_stack: 1,
        }),
        instance: InstanceState::Present(Instance {
            item_level: 1,
            rarity: 0,
            locked: false,
            affixes: Vec::new(),
            upgrade_level: None,
            is_ancient: None,
            is_black_mist: None,
        }),
        issues: Vec::new(),
    }
}

fn compiled_rule(doc: &Value, catalog: &EnumCatalog) -> deskrawl_core::CompiledRule {
    let rules = RuleSet::from_value(doc).unwrap();
    let compiled = rules.compile(catalog).unwrap();
    match &compiled.rules[0].status {
        RuleStatus::Valid(rule) => rule.clone(),
        RuleStatus::Invalid(errors) => panic!("规则应有效：{errors:?}"),
    }
}

#[test]
fn character_owner_excludes_minion_slot() {
    let catalog = catalog_with_minion();
    let rule = compiled_rule(&doc(json!("character")), &catalog);
    assert_eq!(
        evaluate(&rule, ContainerKind::Inventory, &slot(1)).verdict,
        Verdict::Match
    );
    assert_eq!(
        evaluate(&rule, ContainerKind::Inventory, &slot(9)).verdict,
        Verdict::NoMatch
    );
}

#[test]
fn minion_owner_matches_only_minion_slot() {
    let catalog = catalog_with_minion();
    let rule = compiled_rule(&doc(json!("minion")), &catalog);
    let evaluation = evaluate(&rule, ContainerKind::Inventory, &slot(9));
    assert_eq!(evaluation.verdict, Verdict::Match);
    assert!(
        evaluation
            .checks
            .iter()
            .any(|c| c.subject == Subject::EquipOwner)
    );
    assert_eq!(
        evaluate(&rule, ContainerKind::Inventory, &slot(1)).verdict,
        Verdict::NoMatch
    );
}

#[test]
fn null_or_missing_owner_matches_both() {
    let catalog = catalog_with_minion();
    for owner in [Value::Null, Value::String("character".to_owned())] {
        let rules = RuleSet::from_value(&doc(owner.clone())).unwrap();
        assert!(rules.rules[0].filter.equip_owner.is_some() == owner.is_string());
    }
    let mut without = doc(Value::Null);
    without
        .pointer_mut("/rules/0/filter")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("equip_owner");
    let rule = compiled_rule(&without, &catalog);
    assert_eq!(
        evaluate(&rule, ContainerKind::Inventory, &slot(1)).verdict,
        Verdict::Match
    );
    assert_eq!(
        evaluate(&rule, ContainerKind::Inventory, &slot(9)).verdict,
        Verdict::Match
    );
}

#[test]
fn unknown_owner_is_a_structure_error_with_path() {
    let errors = RuleSet::from_value(&doc(json!("pet"))).unwrap_err();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].path, "rules[0].filter.equip_owner");
    assert!(
        errors[0].message.contains("character 或 minion"),
        "{errors:?}"
    );
}

#[test]
fn owner_without_minion_slot_in_catalog_invalidates_rule() {
    let catalog = support::catalog();
    let rules = RuleSet::from_value(&doc(json!("minion"))).unwrap();
    let compiled = rules.compile(&catalog).unwrap();
    match &compiled.rules[0].status {
        RuleStatus::Invalid(errors) => {
            assert_eq!(errors.len(), 1);
            assert!(errors[0].path.ends_with("filter.equip_owner"));
            assert!(errors[0].message.contains("Minion"));
        }
        RuleStatus::Valid(_) => panic!("缺少 Minion 部位时应无效"),
    }
    assert!(!compiled.write_allowed());
}

#[test]
fn owner_field_is_omitted_from_serialized_document_when_unset() {
    let rules = RuleSet::from_value(&doc(Value::Null)).unwrap();
    let text = serde_json::to_string(&rules).unwrap();
    assert!(!text.contains("equip_owner"));
    let rules = RuleSet::from_value(&doc(json!("minion"))).unwrap();
    let text = serde_json::to_string(&rules).unwrap();
    assert!(text.contains("\"equip_owner\":\"minion\""), "{text}");
}
