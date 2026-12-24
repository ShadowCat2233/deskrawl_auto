//! 夹具快照预览测试（`docs/core-spec.md` 第 5、7 节）：虚构的目录、快照与规则，断言完整预览输出。
//!
//! 设置 `DESKRAWL_UPDATE_FIXTURES=1` 时改为重写 `expected_preview.json`，重写后须人工核对。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use deskrawl_core::{EnumCatalog, RuleSet, Snapshot, observed_capacity, preview};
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
