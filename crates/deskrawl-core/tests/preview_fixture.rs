//! 夹具快照预览测试（`docs/core-spec.md` 第 5、7 节，`docs/catalog-spec.md` 第 2 节）：虚构的
//! 目录、快照、规则与物品目录（虚构的名称与语言列），断言完整预览输出与标注后的输出。
//!
//! 设置 `DESKRAWL_UPDATE_FIXTURES=1` 时改为重写 `expected_preview.json` 与
//! `expected_labeled_preview.json`，重写后须人工核对。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use deskrawl_core::{
    EnumCatalog, ItemCatalog, RuleSet, Snapshot, label_preview, observed_capacity, preview,
};
use serde_json::Value;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn read(name: &str) -> String {
    std::fs::read_to_string(fixture(name)).unwrap()
}

#[test]
fn fixture_preview_matches_expected_output() {
    let catalog: EnumCatalog = serde_json::from_str(&read("catalog.json")).unwrap();
    let snapshot: Snapshot = serde_json::from_str(&read("snapshot.json")).unwrap();
    let rules = RuleSet::from_json_str(&read("rules.json")).unwrap();
    let compiled = rules.compile(&catalog).unwrap();
    assert!(!compiled.write_allowed());

    let result = preview(&snapshot, &compiled, &catalog);
    // 经 JSON 文本比较：f32 按最短表示输出，与界面收到的内容一致。
    let text = serde_json::to_string_pretty(&result).unwrap() + "\n";
    if std::env::var("DESKRAWL_UPDATE_FIXTURES").as_deref() == Ok("1") {
        std::fs::write(fixture("expected_preview.json"), text).unwrap();
        return;
    }
    let actual: Value = serde_json::from_str(&text).unwrap();
    let expected: Value = serde_json::from_str(&read("expected_preview.json")).unwrap();
    assert_eq!(actual, expected);

    let totals = result.totals;
    assert_eq!(
        (
            totals.matched,
            totals.unknown,
            totals.no_match,
            totals.planned_writes
        ),
        (4, 3, 1, 1)
    );
    let order: Vec<(String, u32)> = result
        .slots
        .iter()
        .map(|s| (s.container.as_str().to_owned(), s.index))
        .collect();
    assert_eq!(
        order,
        [
            ("inventory", 0),
            ("inventory", 1),
            ("inventory", 2),
            ("inventory", 5),
            ("storage", 0),
            ("storage", 3),
            ("storage", 4),
            ("storage", 7),
        ]
        .map(|(c, i)| (c.to_owned(), i))
    );
    assert_eq!(
        serde_json::to_value(observed_capacity(&snapshot, &catalog)).unwrap(),
        serde_json::json!({"RarityEpic": 1, "RarityLegend": 2, "RarityRare": 1})
    );
}

#[test]
fn labeled_fixture_preview_matches_expected_output() {
    let catalog: EnumCatalog = serde_json::from_str(&read("catalog.json")).unwrap();
    let items: ItemCatalog = serde_json::from_str(&read("item_catalog.json")).unwrap();
    let snapshot: Snapshot = serde_json::from_str(&read("snapshot.json")).unwrap();
    let compiled = RuleSet::from_json_str(&read("rules.json"))
        .unwrap()
        .compile(&catalog)
        .unwrap();
    let plain = preview(&snapshot, &compiled, &catalog);

    let labeled = label_preview(plain.clone(), &items, None);
    let text = serde_json::to_string_pretty(&labeled).unwrap() + "\n";
    if std::env::var("DESKRAWL_UPDATE_FIXTURES").as_deref() == Ok("1") {
        std::fs::write(fixture("expected_labeled_preview.json"), text).unwrap();
        return;
    }
    let actual: Value = serde_json::from_str(&text).unwrap();
    let expected: Value = serde_json::from_str(&read("expected_labeled_preview.json")).unwrap();
    assert_eq!(actual, expected);

    // 显示名不影响判定：去掉名称后与未标注的预览相同。
    let mut stripped = labeled.clone();
    for slot in &mut stripped.slots {
        slot.name = None;
        slot.asset = None;
        slot.category = None;
        if let Some(definition) = &mut slot.item.definition {
            definition.item_type.label = None;
            definition.equip_slot.label = None;
            definition.base_rarity.label = None;
        }
        if let Some(instance) = &mut slot.item.instance {
            instance.rarity.label = None;
        }
        for affix in slot
            .item
            .instance
            .iter_mut()
            .flat_map(|i| i.affixes.iter_mut())
        {
            affix.stat_label = None;
        }
    }
    assert_eq!(stripped, plain);

    let names = |p: &deskrawl_core::Preview| -> Vec<Option<String>> {
        p.slots.iter().map(|s| s.name.clone()).collect()
    };
    let elvish = label_preview(plain.clone(), &items, Some("Elvish"));
    assert_eq!(
        names(&elvish),
        [
            Some("Lhain Megil"),
            Some("Fixture Axe"),
            Some("FixtureGem"),
            Some("Lhain Coll"),
            Some("Lhain Megil"),
            Some("TypeArmor"),
            None,
            Some("Lhain Coll"),
        ]
        .map(|n| n.map(str::to_owned))
    );
    let labels: Vec<Option<String>> = elvish.slots[0]
        .item
        .instance
        .iter()
        .flat_map(|i| i.affixes.iter().map(|a| a.stat_label.clone()))
        .collect();
    assert_eq!(
        labels,
        [
            Some("Stat Alpha (elf)".to_owned()),
            Some("Stat Beta".to_owned())
        ]
    );

    // 品质与类型：所选语言 → English → 常量名。
    let enum_labels = |p: &deskrawl_core::Preview| -> Vec<(Option<String>, Option<String>)> {
        p.slots
            .iter()
            .filter_map(|s| s.item.definition.as_ref())
            .map(|d| (d.base_rarity.label.clone(), d.item_type.label.clone()))
            .collect()
    };
    let owned = |pairs: &[(&str, &str)]| -> Vec<(Option<String>, Option<String>)> {
        pairs
            .iter()
            .map(|(r, t)| (Some((*r).to_owned()), Some((*t).to_owned())))
            .collect()
    };
    assert_eq!(
        enum_labels(&elvish),
        owned(&[
            ("Aran", "Weapon"),
            ("Aran", "Weapon"),
            ("RarityCommon", "TypeGem"),
            ("Epic", "TypeArmor"),
            ("Aran", "Weapon"),
            ("Epic", "TypeArmor"),
            ("RarityRare", "TypeArmor"),
        ])
    );
}
