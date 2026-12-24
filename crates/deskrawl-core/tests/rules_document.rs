//! 规则文档（`docs/core-spec.md` 第 3 节）：每条约束的正反例、错误路径、一次返回全部错误、
//! 未知字段拒绝、JSON 往返、可达性与编译。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use deskrawl_core::{Action, Op, RuleError, RuleSet, RuleStatus, StatCondition};
use serde_json::{Value, json};

fn rule() -> Value {
    json!({
        "id": "r-7f3a9c",
        "name": "高力量武器",
        "enabled": true,
        "action": "lock",
        "filter": {
            "containers": ["inventory", "storage"],
            "item_types": ["TypeWeapon"],
            "equip_slots": [],
            "rarities": ["RarityLegend"],
            "classes": [],
            "level": { "min": 800, "max": null },
            "locked": null,
            "ancient": null
        },
        "stats": [
            { "stat": "StatA", "kind": null, "op": "gte", "value": 10.0 },
            { "stat": "StatB", "kind": "KindPercent", "op": "between", "value": 0.05, "value2": 0.2 }
        ],
        "min_hits": 2
    })
}

fn doc() -> Value {
    json!({
        "schema": 1,
        "affix_capacity": { "RarityEpic": 4, "RarityLegend": 5 },
        "rules": [rule()]
    })
}

fn with(pointer: &str, value: Value) -> Value {
    let mut d = doc();
    *d.pointer_mut(pointer)
        .unwrap_or_else(|| panic!("{pointer}")) = value;
    d
}

fn errors(d: &Value) -> Vec<RuleError> {
    RuleSet::from_value(d).expect_err("应校验失败")
}

#[track_caller]
fn assert_ok(d: &Value) -> RuleSet {
    match RuleSet::from_value(d) {
        Ok(set) => set,
        Err(errs) => panic!("应校验通过：{errs:?}"),
    }
}

#[track_caller]
fn assert_error(d: &Value, path: &str, contains: &str) {
    let errs = errors(d);
    assert!(
        errs.iter()
            .any(|e| e.path == path && e.message.contains(contains)),
        "期望 {path} 含 “{contains}”，实际：{errs:?}"
    );
}

#[test]
fn spec_example_is_valid_and_round_trips() {
    let original = doc();
    let set = assert_ok(&original);
    assert_eq!(set.rules[0].action, Action::Lock);
    assert_eq!(set.rules[0].stats[1].op, Op::Between);
    assert_eq!(set.rules[0].stats[1].value2, Some(0.2f32));
    let text = serde_json::to_string_pretty(&set).unwrap();
    let back: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(back, original);
    assert_eq!(RuleSet::from_value(&back).unwrap(), set);
    set.validate().unwrap();
}

#[test]
fn empty_document_is_valid() {
    let set = assert_ok(&json!({"schema": 1, "affix_capacity": {}, "rules": []}));
    assert!(set.rules.is_empty());
    assert_eq!(RuleSet::default(), set);
}

#[test]
fn schema_must_be_one() {
    assert_error(&with("/schema", json!(2)), "schema", "只支持 1");
    assert_error(&with("/schema", json!("1")), "schema", "应为整数");
}

#[test]
fn rule_count_limit() {
    let many = |n: usize| -> Value {
        let rules: Vec<Value> = (0..n)
            .map(|i| {
                let mut r = rule();
                r["id"] = json!(format!("r{i}"));
                r
            })
            .collect();
        with("/rules", Value::Array(rules))
    };
    assert_eq!(assert_ok(&many(200)).rules.len(), 200);
    assert_error(&many(201), "rules", "最多 200 条规则");
}

#[test]
fn ids_unique_and_pattern() {
    let mut second = rule();
    second["name"] = json!("另一条");
    let d = with("/rules", json!([rule(), second]));
    assert_error(&d, "rules[1].id", "与 rules[0] 的 id 重复");

    for good in ["a", "0", "abc-123", "x-", &"z".repeat(64)] {
        assert_ok(&with("/rules/0/id", json!(good)));
    }
    for bad in ["", "-a", "Rule", "a_b", "a b", "规则", &"z".repeat(65)] {
        assert_error(&with("/rules/0/id", json!(bad)), "rules[0].id", "小写字母");
    }
    assert_error(&with("/rules/0/id", json!(7)), "rules[0].id", "应为字符串");
}

#[test]
fn name_constraints() {
    for good in [
        "名",
        "  前后空白  ",
        &"名".repeat(64),
        &format!(" {} ", "a".repeat(64)),
    ] {
        assert_ok(&with("/rules/0/name", json!(good)));
    }
    assert_error(
        &with("/rules/0/name", json!("   ")),
        "rules[0].name",
        "不能为空",
    );
    assert_error(
        &with("/rules/0/name", json!("")),
        "rules[0].name",
        "不能为空",
    );
    assert_error(
        &with("/rules/0/name", json!("名".repeat(65))),
        "rules[0].name",
        "不能超过 64",
    );
    assert_error(
        &with("/rules/0/name", json!("a\u{7}b")),
        "rules[0].name",
        "控制字符",
    );
}

#[test]
fn enabled_must_be_bool() {
    assert_ok(&with("/rules/0/enabled", json!(false)));
    assert_error(
        &with("/rules/0/enabled", json!(1)),
        "rules[0].enabled",
        "应为布尔值",
    );
}

#[test]
fn action_values() {
    for (name, action) in [
        ("lock", Action::Lock),
        ("move_to_storage", Action::MoveToStorage),
        ("move_to_inventory", Action::MoveToInventory),
        ("mark", Action::Mark),
    ] {
        assert_eq!(
            assert_ok(&with("/rules/0/action", json!(name))).rules[0].action,
            action
        );
    }
    assert_error(
        &with("/rules/0/action", json!("delete")),
        "rules[0].action",
        "未知动作 delete",
    );
}

#[test]
fn filter_lists() {
    for field in ["item_types", "equip_slots", "rarities", "classes"] {
        let pointer = format!("/rules/0/filter/{field}");
        assert_ok(&with(&pointer, json!([])));
        assert_ok(&with(&pointer, json!(["NameA", "NameB"])));
        assert_error(
            &with(&pointer, json!(["NameA", "NameB", "NameA"])),
            &format!("rules[0].filter.{field}[2]"),
            "与第 0 个元素重复",
        );
        assert_error(
            &with(&pointer, json!(["NameA", 3])),
            &format!("rules[0].filter.{field}[1]"),
            "应为字符串",
        );
        assert_error(
            &with(&pointer, json!("NameA")),
            &format!("rules[0].filter.{field}"),
            "应为数组",
        );
    }
}

#[test]
fn filter_containers() {
    for ok in [
        json!([]),
        json!(["inventory"]),
        json!(["storage", "inventory"]),
    ] {
        assert_ok(&with("/rules/0/filter/containers", ok));
    }
    assert_error(
        &with("/rules/0/filter/containers", json!(["inventory", "bag"])),
        "rules[0].filter.containers[1]",
        "未知容器 bag",
    );
    assert_error(
        &with("/rules/0/filter/containers", json!(["storage", "storage"])),
        "rules[0].filter.containers[1]",
        "重复",
    );
}

#[test]
fn filter_level() {
    for ok in [
        json!({"min": null, "max": null}),
        json!({"min": 5, "max": 5}),
        json!({"min": -3, "max": 900}),
        json!({"min": null, "max": 10}),
    ] {
        assert_ok(&with("/rules/0/filter/level", ok));
    }
    assert_error(
        &with("/rules/0/filter/level", json!({"min": 10, "max": 9})),
        "rules[0].filter.level",
        "min 10 不能大于 max 9",
    );
    assert_error(
        &with("/rules/0/filter/level", json!({"min": 1.5, "max": null})),
        "rules[0].filter.level.min",
        "应为整数",
    );
    assert_error(
        &with("/rules/0/filter/level", json!({"min": null, "max": "9"})),
        "rules[0].filter.level.max",
        "应为整数",
    );
}

#[test]
fn filter_locked_and_ancient() {
    for field in ["locked", "ancient"] {
        let pointer = format!("/rules/0/filter/{field}");
        for ok in [json!(true), json!(false), Value::Null] {
            assert_ok(&with(&pointer, ok));
        }
        assert_error(
            &with(&pointer, json!("yes")),
            &format!("rules[0].filter.{field}"),
            "布尔值或 null",
        );
    }
}

fn distinct_stats(n: usize) -> Value {
    Value::Array(
        (0..n)
            .map(|i| json!({"stat": format!("Stat{i}"), "kind": null, "op": "gte", "value": 1.0}))
            .collect(),
    )
}

#[test]
fn stats_count_limit() {
    let mut d = with("/rules/0/stats", distinct_stats(16));
    d["rules"][0]["min_hits"] = json!(1);
    assert_ok(&d);
    let mut d = with("/rules/0/stats", distinct_stats(17));
    d["rules"][0]["min_hits"] = json!(1);
    assert_error(&d, "rules[0].stats", "最多 16 条条件");
}

#[test]
fn stats_op_and_value2() {
    assert_error(
        &with(
            "/rules/0/stats/1",
            json!({"stat": "StatB", "kind": null, "op": "between", "value": 1.0}),
        ),
        "rules[0].stats[1].value2",
        "between 必须提供上限",
    );
    let errs = errors(&with(
        "/rules/0/stats/1",
        json!({"stat": "StatB", "kind": null, "op": "between", "value": 1.0}),
    ));
    assert_eq!(
        errs[0].to_string(),
        "rules[0].stats[1].value2：between 必须提供上限"
    );
    assert_error(
        &with(
            "/rules/0/stats/1",
            json!({"stat": "StatB", "kind": null, "op": "between", "value": 2.0, "value2": 1.0}),
        ),
        "rules[0].stats[1].value2",
        "上限不能小于下限",
    );
    assert_ok(&with(
        "/rules/0/stats/1",
        json!({"stat": "StatB", "kind": null, "op": "between", "value": 2.0, "value2": 2.0}),
    ));
    for op in ["gte", "lte"] {
        assert_error(
            &with(
                "/rules/0/stats/1",
                json!({"stat": "StatB", "kind": null, "op": op, "value": 1.0, "value2": 2.0}),
            ),
            "rules[0].stats[1].value2",
            "不能提供上限",
        );
        assert_ok(&with(
            "/rules/0/stats/1",
            json!({"stat": "StatB", "kind": null, "op": op, "value": 1.0}),
        ));
    }
    assert_error(
        &with("/rules/0/stats/1/op", json!("eq")),
        "rules[0].stats[1].op",
        "未知运算 eq",
    );
}

#[test]
fn stats_values_finite_f32() {
    assert_ok(&with("/rules/0/stats/0/value", json!(3.4e38)));
    assert_ok(&with("/rules/0/stats/0/value", json!(-7)));
    assert_error(
        &with("/rules/0/stats/0/value", json!(1e39)),
        "rules[0].stats[0].value",
        "有限数",
    );
    assert_error(
        &with("/rules/0/stats/0/value", json!("1")),
        "rules[0].stats[0].value",
        "有限数",
    );
    assert_error(
        &with("/rules/0/stats/1/value2", json!(-1e300)),
        "rules[0].stats[1].value2",
        "有限数",
    );
    let set = assert_ok(&with("/rules/0/stats/0/value", json!(0.1)));
    assert_eq!(set.rules[0].stats[0].value, 0.1f32);
}

#[test]
fn stats_kind() {
    assert_ok(&with("/rules/0/stats/0/kind", json!("KindFlat")));
    assert_ok(&with("/rules/0/stats/0/kind", Value::Null));
    assert_error(
        &with("/rules/0/stats/0/kind", json!(1)),
        "rules[0].stats[0].kind",
        "字符串或 null",
    );
}

#[test]
fn duplicate_stats_rejected_after_f32_rounding() {
    let stats = json!([
        {"stat": "StatA", "kind": null, "op": "gte", "value": 0.1},
        {"stat": "StatA", "kind": null, "op": "gte", "value": 0.100000001}
    ]);
    let mut d = with("/rules/0/stats", stats);
    d["rules"][0]["min_hits"] = json!(1);
    assert_error(&d, "rules[0].stats[1]", "与第 0 条条件完全相同");
    let stats = json!([
        {"stat": "StatA", "kind": null, "op": "gte", "value": 0.1},
        {"stat": "StatA", "kind": "KindFlat", "op": "gte", "value": 0.1}
    ]);
    let mut d = with("/rules/0/stats", stats);
    d["rules"][0]["min_hits"] = json!(1);
    assert_ok(&d);
}

#[test]
fn min_hits_bounds() {
    assert_ok(&with("/rules/0/min_hits", json!(1)));
    assert_error(
        &with("/rules/0/min_hits", json!(3)),
        "rules[0].min_hits",
        "不能大于条件数 2",
    );
    assert_error(
        &with("/rules/0/min_hits", json!(0)),
        "rules[0].min_hits",
        "至少为 1",
    );
    assert_error(
        &with("/rules/0/min_hits", json!(-1)),
        "rules[0].min_hits",
        "负数",
    );
    assert_error(
        &with("/rules/0/min_hits", json!(1.5)),
        "rules[0].min_hits",
        "应为整数",
    );
    let mut d = with("/rules/0/stats", json!([]));
    d["rules"][0]["min_hits"] = json!(0);
    assert_ok(&d);
}

#[test]
fn affix_capacity_values() {
    assert_ok(&with("/affix_capacity", json!({})));
    assert_ok(&with(
        "/affix_capacity",
        json!({"RarityEpic": 1, "RarityLegend": 32}),
    ));
    for bad in [json!(0), json!(33), json!(-1)] {
        assert_error(
            &with("/affix_capacity/RarityEpic", bad),
            "affix_capacity.RarityEpic",
            "1–32",
        );
    }
    assert_error(
        &with("/affix_capacity/RarityEpic", json!("4")),
        "affix_capacity.RarityEpic",
        "应为整数",
    );
    assert_error(
        &with("/affix_capacity", json!([])),
        "affix_capacity",
        "应为对象",
    );
}

#[test]
fn unknown_fields_rejected_everywhere() {
    for (pointer, path) in [
        ("", "extra"),
        ("/rules/0", "rules[0].extra"),
        ("/rules/0/filter", "rules[0].filter.extra"),
        ("/rules/0/filter/level", "rules[0].filter.level.extra"),
        ("/rules/0/stats/0", "rules[0].stats[0].extra"),
    ] {
        let mut d = doc();
        d.pointer_mut(pointer).unwrap()["extra"] = json!(1);
        assert_error(&d, path, "未知字段");
    }
}

#[test]
fn missing_fields_reported() {
    let mut d = doc();
    d["rules"][0].as_object_mut().unwrap().remove("enabled");
    d["rules"][0]["filter"]
        .as_object_mut()
        .unwrap()
        .remove("ancient");
    let errs = errors(&d);
    assert!(errs.contains(&RuleError::new("rules[0].enabled", "缺少字段")));
    assert!(errs.contains(&RuleError::new("rules[0].filter.ancient", "缺少字段")));
}

#[test]
fn all_errors_reported_at_once() {
    let mut second = rule();
    second["id"] = json!("Bad_Id");
    second["stats"][0]["value"] = json!("x");
    let mut d = doc();
    d["schema"] = json!(9);
    d["affix_capacity"]["RarityEpic"] = json!(40);
    d["rules"] = json!([rule(), second]);
    d["rules"][0]["action"] = json!("burn");
    d["rules"][0]["filter"]["level"] = json!({"min": 5, "max": 1});
    let errs = errors(&d);
    let paths: Vec<&str> = errs.iter().map(|e| e.path.as_str()).collect();
    for expected in [
        "schema",
        "affix_capacity.RarityEpic",
        "rules[0].action",
        "rules[0].filter.level",
        "rules[1].id",
        "rules[1].stats[0].value",
    ] {
        assert!(paths.contains(&expected), "缺少 {expected}：{paths:?}");
    }
}

#[test]
fn invalid_json_and_root_type() {
    let errs = RuleSet::from_json_str("{").unwrap_err();
    assert_eq!(errs[0].path, "$");
    assert!(errs[0].message.contains("不是有效的 JSON"));
    assert_error(&json!([]), "$", "应为对象");
}

#[test]
fn reachability_user_example() {
    let d = json!({
        "schema": 1,
        "affix_capacity": { "RarityEpic": 1 },
        "rules": [{
            "id": "r1", "name": "两条属性", "enabled": true, "action": "mark",
            "filter": {
                "containers": [], "item_types": [], "equip_slots": [], "rarities": ["RarityEpic"],
                "classes": [], "level": {"min": null, "max": null}, "locked": null, "ancient": null
            },
            "stats": [
                {"stat": "StatA", "kind": null, "op": "gte", "value": 1.0},
                {"stat": "StatB", "kind": null, "op": "gte", "value": 1.0}
            ],
            "min_hits": 2
        }]
    });
    let errs = errors(&d);
    assert_eq!(
        errs,
        vec![RuleError::new(
            "rules[0].min_hits",
            "品质 RarityEpic 最多 1 条词条，这些条件最多同时命中 1 条，命中数量至少为 2 无法达成。"
        )]
    );
    let mut ok = d.clone();
    ok["affix_capacity"]["RarityEpic"] = json!(2);
    assert_ok(&ok);
    let mut partial = d.clone();
    partial["rules"][0]["filter"]["rarities"] = json!(["RarityEpic", "RarityRare"]);
    assert_ok(&partial);
    let mut unrestricted = d;
    unrestricted["rules"][0]["filter"]["rarities"] = json!([]);
    assert_ok(&unrestricted);
}

#[test]
fn reachability_names_largest_capacity() {
    let stats: Vec<Value> = ["StatA", "StatB", "StatC", "StatD"]
        .iter()
        .map(|s| json!({"stat": s, "kind": null, "op": "gte", "value": 1.0}))
        .collect();
    let mut d = with("/rules/0/stats", Value::Array(stats));
    d["affix_capacity"] = json!({"RarityEpic": 2, "RarityLegend": 3});
    d["rules"][0]["filter"]["rarities"] = json!(["RarityEpic", "RarityLegend"]);
    d["rules"][0]["min_hits"] = json!(4);
    assert_error(
        &d,
        "rules[0].min_hits",
        "品质 RarityLegend 最多 3 条词条，这些条件最多同时命中 3 条，命中数量至少为 4 无法达成。",
    );
    d["rules"][0]["min_hits"] = json!(3);
    assert_ok(&d);
}

#[test]
fn validate_rejects_programmatic_errors() {
    let mut set = assert_ok(&doc());
    set.rules[0].stats.push(StatCondition {
        stat: "StatC".to_owned(),
        kind: None,
        op: Op::Gte,
        value: f32::NAN,
        value2: None,
    });
    let errs = set.validate().unwrap_err();
    assert!(
        errs.iter().any(|e| e.path == "rules[0].stats[2].value"),
        "{errs:?}"
    );
    assert!(set.compile(&support::catalog()).is_err());
}

#[test]
fn compile_marks_unresolved_names_invalid() {
    let catalog = support::catalog();
    let set = assert_ok(&doc());
    let compiled = set.compile(&catalog).unwrap();
    assert!(compiled.write_allowed());
    assert!(matches!(compiled.rules[0].status, RuleStatus::Valid(_)));

    let set = assert_ok(&with(
        "/rules/0/filter/rarities",
        json!(["RarityLegend", "RarityGone"]),
    ));
    let compiled = set.compile(&catalog).unwrap();
    let RuleStatus::Invalid(errs) = &compiled.rules[0].status else {
        panic!("应为无效规则");
    };
    assert_eq!(
        errs[0].to_string(),
        "rules[0].filter.rarities[1]：品质 RarityGone 不在枚举目录中"
    );
    assert!(!compiled.write_allowed());
    assert_eq!(compiled.active().count(), 0);

    let mut disabled = with("/rules/0/stats/0/stat", json!("StatGone"));
    disabled["rules"][0]["enabled"] = json!(false);
    let compiled = assert_ok(&disabled).compile(&catalog).unwrap();
    assert!(matches!(compiled.rules[0].status, RuleStatus::Invalid(_)));
    assert!(compiled.write_allowed());

    let set = assert_ok(&with("/rules/0/stats/1/kind", json!("KindGone")));
    let compiled = set.compile(&catalog).unwrap();
    let RuleStatus::Invalid(errs) = &compiled.rules[0].status else {
        panic!("应为无效规则");
    };
    assert_eq!(errs[0].path, "rules[0].stats[1].kind");
}

#[test]
fn compile_resolves_class_mask() {
    let catalog = support::catalog();
    let set = assert_ok(&with(
        "/rules/0/filter/classes",
        json!(["ClassA", "ClassC"]),
    ));
    let compiled = set.compile(&catalog).unwrap();
    let RuleStatus::Valid(rule) = &compiled.rules[0].status else {
        panic!("应为有效规则");
    };
    assert_eq!(rule.class_mask, Some(5));
    assert_eq!(rule.rarities, vec![3]);
    assert_eq!(rule.stats[0].stat, 10);
    assert_eq!(rule.stats[1].kind, Some(1));
}
