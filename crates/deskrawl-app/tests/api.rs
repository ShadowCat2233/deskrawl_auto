//! `docs/app-spec.md` 第 3 节接口的集成测试；游戏访问全部使用测试替身（虚构数据）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::{Read, Write};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{CHINESE, Harness, TempDir, signed_package, wait_until};

const ENDPOINTS: [(&str, &str); 81] = [
    ("GET", "/api/v1/m16/merchant/overview"),
    ("POST", "/api/v1/m16/merchant/run"),
    ("POST", "/api/v1/m16/merchant/pending/clear"),
    ("GET", "/api/v1/m16/craft/recipes"),
    ("POST", "/api/v1/m16/craft/run"),
    ("POST", "/api/v1/m16/craft/pending/clear"),
    ("GET", "/api/v1/m16/skills"),
    ("GET", "/api/v1/m16/skills/presets"),
    ("POST", "/api/v1/m16/skills/presets"),
    ("POST", "/api/v1/m16/skills/apply"),
    ("GET", "/api/v1/affix-combos"),
    ("POST", "/api/v1/affix-combos/save"),
    ("POST", "/api/v1/affix-combos/delete"),
    ("POST", "/api/v1/affix-combos/copy"),
    ("POST", "/api/v1/affix-combos/import"),
    ("GET", "/api/v1/affix-combos/export"),
    ("POST", "/api/v1/affix-combos/preview"),
    ("GET", "/api/v1/state"),
    ("GET", "/api/v1/events"),
    ("POST", "/api/v1/game/connect"),
    ("POST", "/api/v1/game/disconnect"),
    ("POST", "/api/v1/game/refresh"),
    ("POST", "/api/v1/game/launch"),
    ("POST", "/api/v1/game/close"),
    ("GET", "/api/v1/game/snapshot"),
    ("GET", "/api/v1/catalog"),
    ("GET", "/api/v1/catalog/icon/fake"),
    ("GET", "/api/v1/character"),
    ("GET", "/api/v1/plan/preview"),
    ("GET", "/api/v1/farm/overview"),
    ("POST", "/api/v1/farm/session/start"),
    ("POST", "/api/v1/farm/session/stop"),
    ("POST", "/api/v1/farm/session/reset"),
    ("POST", "/api/v1/farm/calibration/reset"),
    ("GET", "/api/v1/rules"),
    ("POST", "/api/v1/rules/save"),
    ("POST", "/api/v1/rules/copy"),
    ("POST", "/api/v1/rules/delete"),
    ("POST", "/api/v1/rules/reorder"),
    ("POST", "/api/v1/rules/import"),
    ("POST", "/api/v1/rules/capacity"),
    ("GET", "/api/v1/rules/export"),
    ("POST", "/api/v1/rules/preview"),
    ("GET", "/api/v1/adapt"),
    ("POST", "/api/v1/adapt"),
    ("GET", "/api/v1/adapt/trust"),
    ("POST", "/api/v1/adapt/trust"),
    ("POST", "/api/v1/monitor"),
    ("GET", "/api/v1/settings"),
    ("POST", "/api/v1/settings"),
    ("POST", "/api/v1/settings/reset"),
    ("POST", "/api/v1/settings/open-folder"),
    ("POST", "/api/v1/settings/clear-cache"),
    ("GET", "/api/v1/logs"),
    ("POST", "/api/v1/window/activate"),
    ("POST", "/api/v1/window/hotkey-capture"),
    ("GET", "/api/v1/update"),
    ("POST", "/api/v1/update/check"),
    ("POST", "/api/v1/update/install"),
    ("POST", "/api/v1/inventory/lock"),
    ("POST", "/api/v1/inventory/unlock"),
    ("POST", "/api/v1/rules/apply"),
    ("GET", "/api/v1/receipts"),
    ("GET", "/api/v1/receipts/20261224T000000000Z-00000000"),
    ("GET", "/api/v1/managed"),
    ("POST", "/api/v1/managed"),
    ("POST", "/api/v1/managed/run"),
    ("POST", "/api/v1/managed/pause"),
    ("POST", "/api/v1/managed/stop"),
    ("POST", "/api/v1/managed/reset"),
    ("GET", "/api/v1/steam/state"),
    ("POST", "/api/v1/steam/login"),
    ("POST", "/api/v1/steam/logout"),
    ("GET", "/api/v1/steam/inventory"),
    ("POST", "/api/v1/market/quotes"),
    ("GET", "/api/v1/market/settings"),
    ("POST", "/api/v1/market/settings"),
    ("POST", "/api/v1/auction/preview"),
    ("POST", "/api/v1/auction/start"),
    ("GET", "/api/v1/auction/state"),
    ("POST", "/api/v1/auction/cancel"),
];

fn rule(id: &str) -> Value {
    json!({
        "id": id,
        "name": format!("测试规则 {id}"),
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
        "stats": [{"stat": "StatMight", "kind": null, "op": "gte", "value": 5}],
        "min_hits": 1
    })
}

fn rules_revision(h: &Harness) -> String {
    h.get("/api/v1/rules").json()["revision"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn settings_revision(h: &Harness) -> String {
    h.get("/api/v1/settings").json()["revision"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn save_rule(h: &Harness, rule: &Value) -> support::Response {
    let revision = rules_revision(h);
    h.post(
        "/api/v1/rules/save",
        &json!({ "rule": rule, "expected_revision": revision }),
    )
}

fn operation_id(response: &support::Response) -> String {
    assert_eq!(response.status, 202, "{}", response.text());
    response.json()["operation_id"].as_str().unwrap().to_owned()
}

#[test]
fn every_endpoint_requires_token() {
    let h = Harness::start("token");
    for (method, path) in ENDPOINTS {
        let response = h.send_without_token(method, path);
        let value = response.assert_error(403, "invalid_token");
        assert_eq!(value["session_expired"], true, "{method} {path}");
    }
}

#[test]
fn state_reports_initial_status() {
    let h = Harness::start("state");
    let state = h.state();
    assert_eq!(state["game"]["status"], "disconnected");
    assert_eq!(
        state["monitor"],
        json!({"enabled": false, "interval_secs": 5, "auto_lock_new": false, "error": null})
    );
    assert_eq!(state["operation"], Value::Null);
    assert_eq!(state["adapt"]["source"], "local");
    assert_eq!(state["catalog"]["status"], "none");
    assert_eq!(
        state["documents"],
        json!({"settings": "ok", "rules": "ok", "affix_combos": "ok"})
    );
    assert_eq!(state["write_allowed"], false);
    assert_eq!(state["write_blockers"], json!(["尚未连接游戏"]));
    assert_eq!(
        state["writes"],
        json!({"online": null, "allow_online": false, "applied_before": null})
    );
    assert_eq!(state["offline"], false);
}

#[test]
fn unknown_paths_and_wrong_methods_use_error_format() {
    let h = Harness::start("routing");
    h.get("/api/v1/nope").assert_error(404, "not_found");
    h.get("/api/v1/rules/save")
        .assert_error(405, "method_not_allowed");
    h.send("POST", "/api/v1/rules/save", Some(b"[]"))
        .assert_error(400, "invalid_request");
}

#[test]
fn not_connected_paths() {
    let h = Harness::start("not-connected");
    h.get("/api/v1/game/snapshot")
        .assert_error(409, "not_connected");
    h.get("/api/v1/catalog").assert_error(409, "not_connected");
    h.post("/api/v1/game/refresh", &json!({}))
        .assert_error(409, "not_connected");
    h.post("/api/v1/rules/preview", &json!({ "rule": rule("draft") }))
        .assert_error(409, "not_connected");
}

#[test]
fn connect_snapshot_catalog_refresh_disconnect() {
    let h = Harness::start("connect");
    h.connect();
    let state = h.state();
    assert_eq!(state["game"]["status"], "connected");
    assert_eq!(state["game"]["pid"], 4242);
    assert_eq!(state["game"]["game_build"], "777");
    assert_eq!(state["catalog"]["language"], CHINESE);

    save_rule(&h, &rule("keep-might"));
    let snapshot = h.get("/api/v1/game/snapshot");
    assert_eq!(snapshot.status, 200, "{}", snapshot.text());
    let value = snapshot.json();
    let slots = value["preview"]["slots"].as_array().unwrap();
    assert_eq!(slots.len(), 2);
    assert_eq!(slots[0]["name"], "阿尔法之刃");
    assert_eq!(slots[1]["name"], "贝塔石子");
    assert_eq!(slots[0]["outcome"], "match");
    assert_eq!(slots[0]["rule_id"], "keep-might");
    assert_eq!(
        slots[0]["item"]["instance"]["affixes"][0]["stat_label"],
        "力量"
    );
    assert_eq!(value["preview"]["totals"]["matched"], 1);
    assert_eq!(value["snapshot"]["containers"][0]["kind"], "inventory");
    let blade = &slots[0]["item"];
    assert_eq!(blade["instance"]["rarity"]["label"], "宏伟");
    assert_eq!(blade["definition"]["base_rarity"]["label"], "宏伟");
    assert_eq!(blade["definition"]["item_type"]["label"], "KindBlade");

    let catalog = h.get("/api/v1/catalog").json();
    assert_eq!(catalog["language"], CHINESE);
    assert_eq!(catalog["languages"], json!(["English", CHINESE]));
    assert_eq!(
        catalog["enums"]["stat"][0],
        json!({"name": "StatMight", "value": 1, "label": "力量"})
    );
    assert_eq!(
        catalog["enums"]["rarity"],
        json!([
            {"name": "TierPlain", "value": 0},
            {"name": "TierGrand", "value": 3, "label": "宏伟"}
        ])
    );
    assert_eq!(
        catalog["enums"]["item_type"][0],
        json!({"name": "KindBlade", "value": 1})
    );

    let before = h.state()["game"]["snapshot_at"].clone();
    let id = operation_id(&h.post("/api/v1/game/refresh", &json!({})));
    let op = h.wait_operation(&id);
    assert_eq!(op["status"], "done");
    assert_eq!(op["kind"], "refresh");
    assert_ne!(h.state()["game"]["snapshot_at"], before);

    let response = h.post("/api/v1/game/disconnect", &json!({}));
    assert_eq!(response.json(), json!({"ok": true}));
    assert_eq!(h.state()["game"]["status"], "disconnected");
    h.get("/api/v1/game/snapshot")
        .assert_error(409, "not_connected");
}

#[test]
fn language_setting_changes_display_names() {
    let h = Harness::start("language");
    h.connect();
    let mut settings = h.get("/api/v1/settings").json()["settings"].clone();
    settings["language"] = json!("English");
    let revision = settings_revision(&h);
    let response = h.post(
        "/api/v1/settings",
        &json!({ "settings": settings, "expected_revision": revision }),
    );
    assert_eq!(response.status, 200, "{}", response.text());
    let value = h.get("/api/v1/game/snapshot").json();
    assert_eq!(value["preview"]["slots"][0]["name"], "Alpha Blade");
}

#[test]
fn busy_while_operation_runs() {
    let h = Harness::start("busy");
    h.backend.gate.hold();
    let id = operation_id(&h.post("/api/v1/game/connect", &json!({})));
    assert_eq!(h.state()["game"]["status"], "connecting");
    h.post("/api/v1/game/connect", &json!({}))
        .assert_error(409, "busy");
    h.post("/api/v1/game/disconnect", &json!({}))
        .assert_error(409, "busy");
    let (source, _) = signed_package(h.dir.path(), "busy-signer");
    h.post(
        "/api/v1/adapt",
        &json!({"action": "verify", "source": source}),
    )
    .assert_error(409, "busy");
    h.post("/api/v1/adapt", &json!({"action": "unload"}))
        .assert_error(409, "busy");
    h.backend.gate.release();
    assert_eq!(h.wait_operation(&id)["status"], "done");
}

#[test]
fn failed_connect_and_lost_game_are_reported() {
    let h = Harness::start("failures");
    *h.backend.fail_connect.lock().unwrap() = Some("找不到游戏进程".to_owned());
    let id = operation_id(&h.post("/api/v1/game/connect", &json!({"pid": 77})));
    let op = h.wait_operation(&id);
    assert_eq!(op["status"], "failed");
    assert!(op["message"].as_str().unwrap().contains("找不到游戏进程"));
    let state = h.state();
    assert_eq!(state["game"]["status"], "failed");

    *h.backend.fail_connect.lock().unwrap() = None;
    h.connect();
    h.backend.lose_game.store(true, Ordering::SeqCst);
    let id = operation_id(&h.post("/api/v1/game/refresh", &json!({})));
    assert_eq!(h.wait_operation(&id)["status"], "failed");
    let state = h.state();
    assert_eq!(state["game"]["status"], "failed");
    assert!(state["game"]["message"].as_str().unwrap().contains("4242"));
    h.post("/api/v1/game/connect", &json!({"pid": -1}))
        .assert_error(400, "invalid_request");
}

#[test]
fn rules_save_conflict_and_validation() {
    let h = Harness::start("rules-save");
    let initial = h.get("/api/v1/rules").json();
    assert_eq!(initial["document"]["rules"], json!([]));
    assert_eq!(initial["revision"], "e3b0c44298fc1c14");

    let saved = save_rule(&h, &rule("keep-might"));
    assert_eq!(saved.status, 200, "{}", saved.text());
    let value = saved.json();
    assert_eq!(value["rule"]["id"], "keep-might");
    let revision = value["revision"].as_str().unwrap().to_owned();
    assert_ne!(revision, "e3b0c44298fc1c14");
    assert_eq!(rules_revision(&h), revision);

    h.post(
        "/api/v1/rules/save",
        &json!({ "rule": rule("other"), "expected_revision": "e3b0c44298fc1c14" }),
    )
    .assert_error(409, "conflict");
    h.post("/api/v1/rules/save", &json!({ "rule": rule("other") }))
        .assert_error(400, "invalid_request");

    let mut bad = rule("bad-name");
    bad["name"] = json!("  ");
    let error = save_rule(&h, &bad).assert_error(400, "rule_invalid");
    assert_eq!(error["errors"][0]["path"], "rule.name");

    let rules = h.get("/api/v1/rules").json();
    assert_eq!(
        rules["status"],
        json!([{"id": "keep-might", "valid": null, "errors": []}])
    );
}

#[test]
fn reachability_and_unresolved_names_are_rejected_with_paths() {
    let h = Harness::start("rules-reach");
    let document = json!({
        "schema": 1,
        "affix_capacity": {"TierGrand": 1},
        "rules": []
    });
    let revision = rules_revision(&h);
    let response = h.post(
        "/api/v1/rules/import",
        &json!({ "document": document, "mode": "replace", "expected_revision": revision }),
    );
    assert_eq!(response.status, 200, "{}", response.text());

    let mut unreachable = rule("two-stats");
    unreachable["stats"] = json!([
        {"stat": "StatMight", "kind": null, "op": "gte", "value": 1},
        {"stat": "StatGuard", "kind": null, "op": "gte", "value": 1}
    ]);
    unreachable["min_hits"] = json!(2);
    let error = save_rule(&h, &unreachable).assert_error(400, "rule_invalid");
    assert_eq!(error["errors"][0]["path"], "rule.min_hits", "{error}");
    assert!(
        error["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("无法达成")
    );

    h.connect();
    let mut unknown = rule("unknown-tier");
    unknown["filter"]["rarities"] = json!(["TierMissing"]);
    let error = save_rule(&h, &unknown).assert_error(400, "rule_invalid");
    assert_eq!(
        error["errors"][0]["path"], "rule.filter.rarities[0]",
        "{error}"
    );

    let preview = h.post("/api/v1/rules/preview", &json!({ "rule": unreachable }));
    let error = preview.assert_error(400, "rule_invalid");
    assert_eq!(error["errors"][0]["path"], "rule.min_hits");
}

#[test]
fn capacity_is_saved_and_checked_against_existing_rules() {
    let h = Harness::start("rules-capacity");
    let mut two = rule("two-stats");
    two["stats"] = json!([
        {"stat": "StatMight", "kind": null, "op": "gte", "value": 1},
        {"stat": "StatGuard", "kind": null, "op": "gte", "value": 1}
    ]);
    two["min_hits"] = json!(2);
    assert_eq!(save_rule(&h, &two).status, 200);

    let revision = rules_revision(&h);
    let error = h
        .post(
            "/api/v1/rules/capacity",
            &json!({ "affix_capacity": {"TierGrand": 1}, "expected_revision": revision }),
        )
        .assert_error(400, "rule_invalid");
    assert_eq!(error["errors"][0]["path"], "rules[0].min_hits", "{error}");
    h.post(
        "/api/v1/rules/capacity",
        &json!({ "affix_capacity": [], "expected_revision": revision }),
    )
    .assert_error(400, "invalid_request");

    let response = h.post(
        "/api/v1/rules/capacity",
        &json!({ "affix_capacity": {"TierGrand": 2}, "expected_revision": revision }),
    );
    assert_eq!(response.status, 200, "{}", response.text());
    let body = response.json();
    assert_eq!(body["affix_capacity"], json!({"TierGrand": 2}));
    let rules = h.get("/api/v1/rules").json();
    assert_eq!(rules["revision"], body["revision"]);
    assert_eq!(rules["document"]["affix_capacity"], json!({"TierGrand": 2}));
    assert_eq!(rules["document"]["rules"][0]["id"], "two-stats");

    let logs = h.get("/api/v1/logs?category=rules").json();
    assert_eq!(logs["entries"][0]["event"], "capacity_saved", "{logs}");
}

#[test]
fn rules_delete_reorder_import_export_preview() {
    let h = Harness::start("rules-ops");
    for id in ["a", "b", "c"] {
        assert_eq!(save_rule(&h, &rule(id)).status, 200);
    }

    let revision = rules_revision(&h);
    h.post(
        "/api/v1/rules/delete",
        &json!({ "ids": ["a", "zz"], "expected_revision": revision }),
    )
    .assert_error(404, "not_found");
    let response = h.post(
        "/api/v1/rules/delete",
        &json!({ "ids": ["a"], "expected_revision": revision }),
    );
    assert_eq!(response.json()["deleted"], 1);
    h.post(
        "/api/v1/rules/delete",
        &json!({ "ids": ["b"], "expected_revision": revision }),
    )
    .assert_error(409, "conflict");

    let revision = rules_revision(&h);
    h.post(
        "/api/v1/rules/reorder",
        &json!({ "ids": ["c"], "expected_revision": revision }),
    )
    .assert_error(400, "invalid_request");
    let response = h.post(
        "/api/v1/rules/reorder",
        &json!({ "ids": ["c", "b"], "expected_revision": revision }),
    );
    assert_eq!(response.status, 200, "{}", response.text());
    let ids: Vec<Value> = h.get("/api/v1/rules").json()["document"]["rules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].clone())
        .collect();
    assert_eq!(ids, vec![json!("c"), json!("b")]);

    let document = json!({"schema": 1, "affix_capacity": {}, "rules": [rule("b"), rule("n")]});
    let revision = rules_revision(&h);
    let response = h.post(
        "/api/v1/rules/import",
        &json!({ "document": document, "mode": "append", "expected_revision": revision }),
    );
    let value = response.json();
    assert_eq!(value["imported"], 2, "{value}");
    assert_eq!(value["renamed"], json!([{"from": "b", "to": "b-2"}]));

    let revision = rules_revision(&h);
    let error = h
        .post(
            "/api/v1/rules/import",
            &json!({ "document": {"schema": 2}, "mode": "replace", "expected_revision": revision }),
        )
        .assert_error(400, "rule_invalid");
    assert!(
        error["errors"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["path"].as_str().unwrap().starts_with("document"))
    );
    h.post(
        "/api/v1/rules/import",
        &json!({ "document": document, "mode": "merge", "expected_revision": revision }),
    )
    .assert_error(400, "invalid_request");

    let export = h.get("/api/v1/rules/export");
    assert_eq!(export.status, 200);
    assert_eq!(
        export.header("content-disposition"),
        Some("attachment; filename=\"rules.json\"")
    );
    assert_eq!(export.json()["rules"].as_array().unwrap().len(), 4);

    h.connect();
    let mut draft = rule("draft");
    draft["stats"][0]["value"] = json!(100);
    let preview = h.post("/api/v1/rules/preview", &json!({ "rule": draft }));
    assert_eq!(preview.status, 200, "{}", preview.text());
    let value = preview.json();
    assert_eq!(value["preview"]["totals"]["matched"], 0);
    assert_eq!(value["preview"]["slots"][0]["name"], "阿尔法之刃");
    let rules = h.get("/api/v1/rules").json();
    assert_eq!(rules["status"][0]["valid"], true);
}

#[test]
fn adapt_verify_load_unload_and_runtime_check() {
    let h = Harness::start("adapt");
    let (source, public_key) = signed_package(h.dir.path(), "test-signer");

    let id = operation_id(&h.post(
        "/api/v1/adapt",
        &json!({"action": "verify", "source": source}),
    ));
    let op = h.wait_operation(&id);
    assert_eq!(op["status"], "failed", "未信任的签名应被拒绝：{op}");
    let adapt = h.get("/api/v1/adapt").json();
    assert_eq!(
        adapt["steps"].as_array().unwrap().last().unwrap()["number"],
        3
    );

    let response = h.post(
        "/api/v1/adapt/trust",
        &json!({"action": "add", "id": "test-signer", "public_key": public_key, "label": "测试", "confirm": true}),
    );
    assert_eq!(response.status, 200, "{}", response.text());

    let id = operation_id(&h.post(
        "/api/v1/adapt",
        &json!({"action": "verify", "source": source}),
    ));
    let op = h.wait_operation(&id);
    assert_eq!(op["status"], "done", "{op}");
    let adapt = h.get("/api/v1/adapt").json();
    let statuses: Vec<&str> = adapt["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["status"].as_str().unwrap())
        .collect();
    assert_eq!(
        statuses,
        [
            "passed", "passed", "passed", "passed", "passed", "passed", "skipped"
        ]
    );
    assert_eq!(adapt["source"], "local");

    let id = operation_id(&h.post(
        "/api/v1/adapt",
        &json!({"action": "load", "source": source}),
    ));
    assert_eq!(h.wait_operation(&id)["status"], "done");
    let state = h.state();
    assert_eq!(state["adapt"]["source"], "package");
    assert_eq!(state["adapt"]["package"]["signer"], json!(["test-signer"]));
    assert_eq!(state["adapt"]["package"]["runtime_verified"], false);

    h.connect();
    let state = h.state();
    assert_eq!(state["adapt"]["package"]["runtime_verified"], true);

    h.post("/api/v1/game/disconnect", &json!({}));
    h.backend.mismatched_runtime.store(true, Ordering::SeqCst);
    let op = h.connect();
    assert!(op["message"].as_str().unwrap().contains("第 7 步"), "{op}");
    let state = h.state();
    assert_eq!(state["adapt"]["source"], "local");
    assert!(state["adapt"]["message"].as_str().unwrap().contains("回退"));

    let id = operation_id(&h.post(
        "/api/v1/adapt",
        &json!({"action": "load", "source": source}),
    ));
    let op = h.wait_operation(&id);
    assert_eq!(op["status"], "failed");
    assert_eq!(h.state()["adapt"]["source"], "local");

    h.backend.mismatched_runtime.store(false, Ordering::SeqCst);
    let id = operation_id(&h.post(
        "/api/v1/adapt",
        &json!({"action": "load", "source": source}),
    ));
    assert_eq!(h.wait_operation(&id)["status"], "done");
    assert_eq!(h.state()["adapt"]["package"]["runtime_verified"], true);
    let response = h.post("/api/v1/adapt", &json!({"action": "unload"}));
    assert_eq!(response.json()["source"], "local");

    h.post("/api/v1/adapt", &json!({"action": "load"}))
        .assert_error(400, "invalid_request");
    h.post(
        "/api/v1/adapt",
        &json!({"action": "load", "source": "ftp://x"}),
    )
    .assert_error(400, "invalid_request");
    h.post("/api/v1/adapt", &json!({"action": "generate"}))
        .assert_error(400, "invalid_request");

    let logs = h.get("/api/v1/logs?category=adapt&limit=100").json();
    let events: Vec<&str> = logs["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["event"].as_str().unwrap())
        .collect();
    for expected in [
        "trust_added",
        "package_verified",
        "package_loaded",
        "package_unloaded",
    ] {
        assert!(events.contains(&expected), "{events:?}");
    }
}

#[test]
fn https_sources_are_disabled_offline() {
    let h = Harness::start_with(TempDir::new("offline-cli"), true);
    assert_eq!(h.state()["offline"], true);
    h.post(
        "/api/v1/adapt",
        &json!({"action": "load", "source": "https://example.invalid/pack.zip"}),
    )
    .assert_error(410, "disabled");

    let h = Harness::start("offline-settings");
    let mut settings = h.get("/api/v1/settings").json()["settings"].clone();
    settings["network"]["enabled"] = json!(false);
    let revision = settings_revision(&h);
    h.post(
        "/api/v1/settings",
        &json!({ "settings": settings, "expected_revision": revision }),
    );
    assert_eq!(h.state()["offline"], true);
    h.post(
        "/api/v1/adapt",
        &json!({"action": "verify", "source": "https://example.invalid/pack.zip"}),
    )
    .assert_error(410, "disabled");
}

#[test]
fn trust_requires_confirmation() {
    let h = Harness::start("trust");
    let initial = h.get("/api/v1/adapt/trust").json();
    let builtin = initial["keys"].as_array().unwrap().len();
    assert!(builtin >= 1);

    let key = deskrawl_adapt::SecretKey::generate()
        .unwrap()
        .public_key()
        .to_base64();
    let key = key.as_str();
    h.post(
        "/api/v1/adapt/trust",
        &json!({"action": "add", "id": "friend", "public_key": key}),
    )
    .assert_error(400, "invalid_request");
    h.post(
        "/api/v1/adapt/trust",
        &json!({"action": "add", "id": "friend", "public_key": key, "confirm": false}),
    )
    .assert_error(400, "invalid_request");
    h.post(
        "/api/v1/adapt/trust",
        &json!({"action": "add", "id": "friend", "public_key": "short", "confirm": true}),
    )
    .assert_error(400, "invalid_request");

    let added = h.post(
        "/api/v1/adapt/trust",
        &json!({"action": "add", "id": "friend", "public_key": key, "label": "朋友", "confirm": true}),
    );
    assert_eq!(added.status, 200, "{}", added.text());
    assert_eq!(added.json()["keys"].as_array().unwrap().len(), builtin + 1);
    assert_eq!(
        h.get("/api/v1/adapt/trust").json()["keys"]
            .as_array()
            .unwrap()
            .len(),
        builtin + 1
    );

    h.post(
        "/api/v1/adapt/trust",
        &json!({"action": "remove", "id": "stranger", "confirm": true}),
    )
    .assert_error(404, "not_found");
    let removed = h.post(
        "/api/v1/adapt/trust",
        &json!({"action": "remove", "id": "friend", "confirm": true}),
    );
    assert_eq!(removed.json()["keys"].as_array().unwrap().len(), builtin);
}

#[test]
fn monitor_refreshes_and_persists() {
    let h = Harness::start("monitor");
    h.post(
        "/api/v1/monitor",
        &json!({"enabled": true, "interval_secs": 1}),
    )
    .assert_error(400, "invalid_request");
    h.post("/api/v1/monitor", &json!({"interval_secs": 3}))
        .assert_error(400, "invalid_request");
    let response = h.post(
        "/api/v1/monitor",
        &json!({"enabled": true, "interval_secs": 2}),
    );
    assert_eq!(
        response.json(),
        json!({"monitor": {"enabled": true, "interval_secs": 2, "auto_lock_new": false}})
    );
    let saved = h.get("/api/v1/settings").json();
    assert_eq!(
        saved["settings"]["monitor"],
        json!({"enabled": true, "interval_secs": 2, "auto_lock_new": false})
    );

    h.connect();
    let first = h.backend.snapshots.load(Ordering::SeqCst);
    assert!(wait_until(Duration::from_secs(8), || {
        h.backend.snapshots.load(Ordering::SeqCst) > first
    }));
    let response = h.post("/api/v1/monitor", &json!({"enabled": false}));
    assert_eq!(response.json()["monitor"]["interval_secs"], 2);
}

#[test]
fn settings_save_conflict_reset_and_open_folder() {
    let h = Harness::start("settings");
    let current = h.get("/api/v1/settings").json();
    assert_eq!(current["status"], "ok");
    let revision = current["revision"].as_str().unwrap().to_owned();
    let mut settings = current["settings"].clone();
    settings["window"]["width"] = json!(1500);
    settings["adapt"]["sources"] = json!(["dir:C:\\packs\\one"]);

    let response = h.post(
        "/api/v1/settings",
        &json!({ "settings": settings, "expected_revision": revision }),
    );
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(response.json()["settings"]["window"]["width"], 1500);
    assert_eq!(
        h.get("/api/v1/adapt").json()["sources"],
        json!(["dir:C:\\packs\\one"])
    );

    h.post(
        "/api/v1/settings",
        &json!({ "settings": settings, "expected_revision": revision }),
    )
    .assert_error(409, "conflict");
    let revision = settings_revision(&h);
    let mut bad = settings.clone();
    bad["unknown"] = json!(1);
    h.post(
        "/api/v1/settings",
        &json!({ "settings": bad, "expected_revision": revision }),
    )
    .assert_error(400, "invalid_request");

    let response = h.post("/api/v1/settings/reset", &json!({"section": "window"}));
    assert_eq!(response.json()["settings"]["window"]["width"], 1280);
    assert_eq!(
        response.json()["settings"]["adapt"]["sources"],
        json!(["dir:C:\\packs\\one"])
    );
    h.post("/api/v1/settings/reset", &json!({"section": "colours"}))
        .assert_error(400, "invalid_request");
    let backups = std::fs::read_dir(h.data_dir().join("backups").join("settings"))
        .unwrap()
        .count();
    assert!(backups >= 1);

    let response = h.post("/api/v1/settings/open-folder", &json!({}));
    assert_eq!(response.json(), json!({"ok": true}));
    assert_eq!(*h.desktop.opened.lock().unwrap(), vec![h.data_dir()]);

    let logs = h.get("/api/v1/logs?category=settings").json();
    assert!(logs["entries"].as_array().unwrap().len() >= 2);
}

#[test]
fn logs_query_and_validation() {
    let h = Harness::start("logs");
    save_rule(&h, &rule("logged"));
    let logs = h
        .get("/api/v1/logs?category=rules&query=logged&limit=5")
        .json();
    let entries = logs["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["event"], "rule_saved");
    assert_eq!(entries[0]["category"], "rules");
    let ts = entries[0]["ts"].as_str().unwrap();
    let older = h.get(&format!("/api/v1/logs?before={}", ts.replace(':', "%3A")));
    assert_eq!(older.json()["entries"], json!([]));
    h.get("/api/v1/logs?limit=0")
        .assert_error(400, "invalid_request");
    h.get("/api/v1/logs?before=yesterday")
        .assert_error(400, "invalid_request");
}

#[test]
fn window_activate_depends_on_window_mode() {
    let h = Harness::start("window");
    h.post("/api/v1/window/activate", &json!({}))
        .assert_error(410, "disabled");
    h.desktop.window.store(true, Ordering::SeqCst);
    let response = h.post("/api/v1/window/activate", &json!({}));
    assert_eq!(response.json(), json!({"ok": true}));
    assert_eq!(h.desktop.activations.load(Ordering::SeqCst), 2);
}

#[test]
fn corrupt_documents_run_with_defaults() {
    let dir = TempDir::new("corrupt");
    let config = dir.path().join("data").join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("rules.json"), b"{ not json").unwrap();
    std::fs::write(config.join("settings.json"), br#"{"schema": 9}"#).unwrap();
    let h = Harness::start_with(dir, false);
    let state = h.state();
    assert_eq!(
        state["documents"],
        json!({"settings": "too_new", "rules": "corrupt", "affix_combos": "ok"})
    );
    assert_eq!(
        h.get("/api/v1/rules").json()["document"]["rules"],
        json!([])
    );

    h.post("/api/v1/monitor", &json!({"enabled": true}));
    assert_eq!(
        std::fs::read(config.join("settings.json")).unwrap(),
        br#"{"schema": 9}"#
    );
    let revision = settings_revision(&h);
    h.post(
        "/api/v1/settings",
        &json!({ "settings": {"schema": 1}, "expected_revision": revision }),
    )
    .assert_error(409, "conflict");

    let saved = save_rule(&h, &rule("fresh"));
    assert_eq!(saved.status, 200, "{}", saved.text());
    assert_eq!(h.state()["documents"]["rules"], "ok");
    let backups = std::fs::read_dir(h.data_dir().join("backups").join("rules"))
        .unwrap()
        .count();
    assert_eq!(backups, 1);
}

#[test]
fn events_stream_state_operation_and_snapshot() {
    let h = Harness::start("events");
    let mut stream = support::connect_stream(h.port);
    let request = format!(
        "GET /api/v1/events HTTP/1.1\r\nHost: {}\r\nX-Assistant-Token: {}\r\n\r\n",
        h.host(),
        h.token
    );
    stream.write_all(request.as_bytes()).unwrap();
    let mut seen = String::new();
    read_until(&mut stream, &mut seen, "event: state");
    let lower = seen.to_ascii_lowercase();
    assert!(lower.contains("content-type: text/event-stream"), "{seen}");
    assert!(lower.contains("cache-control: no-store"), "{seen}");

    let response = h.post("/api/v1/game/connect", &json!({}));
    let id = operation_id(&response);
    read_until(&mut stream, &mut seen, "event: operation");
    read_until(&mut stream, &mut seen, "event: snapshot");
    read_until(&mut stream, &mut seen, "\"status\":\"done\"");
    assert!(seen.contains(&id));
}

fn read_until(stream: &mut std::net::TcpStream, seen: &mut String, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut buf = [0u8; 4096];
    while !seen.contains(needle) {
        assert!(Instant::now() < deadline, "没有收到 {needle}：{seen}");
        let n = stream.read(&mut buf).unwrap();
        assert!(n > 0, "事件流提前结束：{seen}");
        seen.push_str(&String::from_utf8_lossy(&buf[..n]));
    }
}

// ---- 写操作（M7） ----

fn blade(h: &Harness) -> Value {
    let snapshot = h.get("/api/v1/game/snapshot").json();
    let slot = snapshot["snapshot"]["containers"][0]["slots"][0].clone();
    assert_eq!(slot["index"], 0);
    json!({"container": "inventory", "index": 0, "uid_digest": slot["uid_digest"]})
}

fn pebble() -> Value {
    json!({"container": "inventory", "index": 3, "uid_digest": null})
}

/// 发起写操作，等待结束，返回操作记录与回执。
fn write(h: &Harness, path: &str, body: &Value) -> (Value, Value) {
    let response = h.post(path, body);
    assert_eq!(response.status, 202, "{}", response.text());
    let accepted = response.json();
    let id = accepted["operation_id"].as_str().unwrap().to_owned();
    let receipt_id = accepted["receipt_id"].as_str().unwrap().to_owned();
    let op = h.wait_operation(&id);
    assert_eq!(op["kind"], "write");
    assert_eq!(op["receipt"], receipt_id.as_str());
    let receipt = h.get(&format!("/api/v1/receipts/{receipt_id}"));
    assert_eq!(receipt.status, 200, "{}", receipt.text());
    (op, receipt.json())
}

fn instance_locked(h: &Harness) -> Value {
    h.get("/api/v1/game/snapshot").json()["snapshot"]["containers"][0]["slots"][0]["instance"]
        ["locked"]
        .clone()
}

#[test]
fn manual_lock_modes_receipts_and_first_apply() {
    let h = Harness::start("writes");
    h.post(
        "/api/v1/inventory/lock",
        &json!({"mode": "dry_run", "items": [pebble()]}),
    )
    .assert_error(409, "not_connected");
    h.connect();
    let state = h.state();
    assert_eq!(state["write_allowed"], true, "{state}");
    assert_eq!(state["write_blockers"], json!([]));
    assert_eq!(state["writes"]["online"], false);
    let blade = blade(&h);
    assert_eq!(blade["uid_digest"].as_str().unwrap().len(), 16);

    h.post(
        "/api/v1/inventory/lock",
        &json!({"mode": "go", "items": [pebble()]}),
    )
    .assert_error(400, "invalid_request");
    h.post(
        "/api/v1/inventory/lock",
        &json!({"mode": "apply", "items": []}),
    )
    .assert_error(400, "invalid_request");
    h.post(
        "/api/v1/inventory/lock",
        &json!({"mode": "test", "items": [blade, pebble()]}),
    )
    .assert_error(400, "invalid_request");

    // 预演：不写入。
    let (op, receipt) = write(
        &h,
        "/api/v1/inventory/lock",
        &json!({"mode": "dry_run", "items": [blade, pebble()]}),
    );
    assert_eq!(op["status"], "done", "{op}");
    assert_eq!(receipt["mode"], "dry_run");
    assert_eq!(receipt["action"], "lock");
    assert_eq!(receipt["items"][0]["outcome"], "planned");
    assert_eq!(receipt["items"][0]["subject"]["field"], "instance");
    assert_eq!(receipt["items"][0]["subject"]["name"], "阿尔法之刃");
    assert_eq!(receipt["items"][1]["subject"]["field"], "slot");
    assert_eq!(h.backend.writes.load(Ordering::SeqCst), 0);
    assert!(!receipt.to_string().contains("uid-1"));

    // 测试模式：写入后恢复。
    let (_, receipt) = write(
        &h,
        "/api/v1/inventory/lock",
        &json!({"mode": "test", "items": [blade]}),
    );
    assert_eq!(receipt["items"][0]["outcome"], "ok");
    assert_eq!(receipt["items"][0]["restored"], false);
    assert_eq!(receipt["backup"], Value::Null);
    assert_eq!(h.backend.writes.load(Ordering::SeqCst), 1);
    assert_eq!(instance_locked(&h), false);

    // 第一次应用只允许一项。
    let error = h
        .post(
            "/api/v1/inventory/lock",
            &json!({"mode": "apply", "items": [blade, pebble()]}),
        )
        .assert_error(400, "first_apply_single");
    assert!(error["detail"].as_str().unwrap().contains('2'));
    let (op, receipt) = write(
        &h,
        "/api/v1/inventory/lock",
        &json!({"mode": "apply", "items": [blade]}),
    );
    assert_eq!(op["status"], "done", "{op}");
    assert_eq!(receipt["items"][0]["outcome"], "ok");
    assert_eq!(receipt["items"][0]["dirty_marked"], true);
    assert_eq!(receipt["persistence"], "pending");
    assert_eq!(receipt["backup"]["files"], 1);
    assert!(h.backend.locked(deskrawl_core::ContainerKind::Inventory, 0));
    assert_eq!(instance_locked(&h), true);
    assert_eq!(h.state()["writes"]["applied_before"], true);
    let backups = std::fs::read_dir(h.data_dir().join("backups").join("game-saves"))
        .unwrap()
        .count();
    assert_eq!(backups, 1);

    // 游戏开始保存后，后台观察把回执改为 persisted。
    let receipt_id = receipt["id"].as_str().unwrap().to_owned();
    h.backend.dirty.store(false, Ordering::SeqCst);
    assert!(wait_until(Duration::from_secs(10), || {
        h.get(&format!("/api/v1/receipts/{receipt_id}")).json()["persistence"] == "persisted"
    }));

    // 成功应用后允许批量；已是目标值的项为 no_op。
    let (op, receipt) = write(
        &h,
        "/api/v1/inventory/unlock",
        &json!({"mode": "apply", "items": [blade, pebble()]}),
    );
    assert_eq!(op["status"], "done", "{op}");
    assert_eq!(receipt["action"], "unlock");
    assert_eq!(receipt["items"][0]["outcome"], "ok");
    assert_eq!(receipt["items"][1]["outcome"], "no_op");
    assert_eq!(instance_locked(&h), false);

    // 读回不一致：回滚，其余项跳过，操作失败。
    *h.backend.bad_readback.lock().unwrap() = Some(0);
    let (op, receipt) = write(
        &h,
        "/api/v1/inventory/lock",
        &json!({"mode": "apply", "items": [blade, pebble()]}),
    );
    assert_eq!(op["status"], "failed", "{op}");
    assert_eq!(receipt["outcome"], "failed");
    assert_eq!(receipt["items"][0]["outcome"], "rolled_back");
    assert_eq!(receipt["items"][1]["outcome"], "skipped");

    // 回执列表：新到旧，分页与校验。
    let list = h.get("/api/v1/receipts").json();
    let ids: Vec<String> = list["receipts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids.len(), 5);
    assert!(ids.windows(2).all(|w| w[0] > w[1]));
    let page = h
        .get(&format!("/api/v1/receipts?limit=2&before={}", ids[1]))
        .json();
    assert_eq!(page["receipts"][0]["id"], ids[2].as_str());
    assert_eq!(page["receipts"].as_array().unwrap().len(), 2);
    h.get("/api/v1/receipts?limit=0")
        .assert_error(400, "invalid_request");
    h.get("/api/v1/receipts?limit=x")
        .assert_error(400, "invalid_request");
    h.get("/api/v1/receipts/not-an-id")
        .assert_error(400, "invalid_request");
    h.get("/api/v1/receipts/20261224T000000000Z-00000000")
        .assert_error(404, "not_found");
    let logs = h.get("/api/v1/logs?category=writes").json();
    assert!(logs["entries"].as_array().unwrap().len() >= 5);
}

#[test]
fn first_apply_is_remembered_from_receipts() {
    let dir = TempDir::new("writes-restart");
    let receipts = dir.path().join("data").join("logs").join("receipts");
    std::fs::create_dir_all(&receipts).unwrap();
    std::fs::write(
        receipts.join("20261224T000000000Z-0000abcd.json"),
        json!({"schema": 1, "id": "20261224T000000000Z-0000abcd", "mode": "apply",
               "items": [{"outcome": "ok"}]})
        .to_string(),
    )
    .unwrap();
    let h = Harness::start_with(dir, false);
    h.connect();
    let blade = blade(&h);
    let (op, _) = write(
        &h,
        "/api/v1/inventory/unlock",
        &json!({"mode": "apply", "items": [blade, pebble()]}),
    );
    assert_eq!(op["status"], "done", "{op}");
}

#[test]
fn online_character_and_unavailable_writes_are_refused() {
    let h = Harness::start("writes-online");
    h.backend.online.store(true, Ordering::SeqCst);
    h.connect();
    let state = h.state();
    assert_eq!(state["write_allowed"], false);
    assert!(
        state["write_blockers"][0]
            .as_str()
            .unwrap()
            .contains("在线角色")
    );
    h.post(
        "/api/v1/inventory/lock",
        &json!({"mode": "dry_run", "items": [pebble()]}),
    )
    .assert_error(403, "online_character");

    let revision = settings_revision(&h);
    let mut settings = h.get("/api/v1/settings").json()["settings"].clone();
    settings["writes"]["allow_online"] = json!(true);
    h.post(
        "/api/v1/settings",
        &json!({"settings": settings, "expected_revision": revision}),
    )
    .assert_error(400, "invalid_request");
    let response = h.post(
        "/api/v1/settings",
        &json!({"settings": settings, "expected_revision": revision, "confirm_allow_online": true}),
    );
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(h.state()["write_allowed"], true);
    let (op, receipt) = write(
        &h,
        "/api/v1/inventory/lock",
        &json!({"mode": "dry_run", "items": [pebble()]}),
    );
    assert_eq!(op["status"], "done", "{op}");
    assert_eq!(receipt["game"]["online"], true);
    assert_eq!(receipt["allow_online"], true);
    let logs = h.get("/api/v1/logs?category=settings").json();
    assert!(logs.to_string().contains("allow_online_enabled"));
    h.post("/api/v1/settings/reset", &json!({"section": "writes"}));
    assert_eq!(h.state()["writes"]["allow_online"], false);

    *h.backend.write_blocked.lock().unwrap() = Some("结构无法识别".to_owned());
    let error = h
        .post(
            "/api/v1/inventory/lock",
            &json!({"mode": "dry_run", "items": [pebble()]}),
        )
        .assert_error(500, "write_failed");
    assert!(error["detail"].as_str().unwrap().contains("结构无法识别"));
}

#[test]
fn rules_apply_runs_the_lock_plan() {
    let h = Harness::start("writes-rules");
    h.backend.unknown_slot.store(true, Ordering::SeqCst);
    h.connect();
    let mut lock_rule = rule("lock-grand");
    lock_rule["action"] = json!("lock");
    assert_eq!(save_rule(&h, &lock_rule).status, 200);
    let snapshot = h.get("/api/v1/game/snapshot").json();
    let captured_at = snapshot["snapshot"]["captured_at"]
        .as_str()
        .unwrap()
        .to_owned();
    let outcomes: Vec<Value> = snapshot["preview"]["slots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["outcome"].clone())
        .collect();
    assert!(outcomes.contains(&json!("unknown")), "{outcomes:?}");

    h.post(
        "/api/v1/rules/apply",
        &json!({"mode": "dry_run", "expected_snapshot": "2000-01-01T00:00:00.000Z"}),
    )
    .assert_error(409, "stale_snapshot");
    h.post("/api/v1/rules/apply", &json!({"mode": "dry_run"}))
        .assert_error(400, "invalid_request");

    // 只有结果为 Match 的格子进入计划；Unknown 永不执行。
    let (op, receipt) = write(
        &h,
        "/api/v1/rules/apply",
        &json!({"mode": "dry_run", "expected_snapshot": captured_at}),
    );
    assert_eq!(op["status"], "done", "{op}");
    assert_eq!(receipt["source"], "rules");
    let items = receipt["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{receipt}");
    assert_eq!(items[0]["action"]["index"], 0);
    assert_eq!(items[0]["outcome"], "planned");

    let (op, receipt) = write(
        &h,
        "/api/v1/rules/apply",
        &json!({"mode": "apply", "expected_snapshot": captured_at}),
    );
    assert_eq!(op["status"], "done", "{op}");
    assert_eq!(receipt["items"][0]["outcome"], "ok");
    assert!(h.backend.locked(deskrawl_core::ContainerKind::Inventory, 0));
    assert!(!h.backend.locked(deskrawl_core::ContainerKind::Inventory, 5));

    // 已锁定后计划为空。
    let captured_at = h.get("/api/v1/game/snapshot").json()["snapshot"]["captured_at"]
        .as_str()
        .unwrap()
        .to_owned();
    h.post(
        "/api/v1/rules/apply",
        &json!({"mode": "apply", "expected_snapshot": captured_at}),
    )
    .assert_error(400, "invalid_request");
}

#[test]
fn catalog_icon_serves_png_and_rejects_traversal() {
    let h = Harness::start("catalog-icon");
    let icon_dir = h.data_dir().join("runtime").join("item-icons");
    std::fs::create_dir_all(&icon_dir).unwrap();
    let fake_png = b"\x89PNG\r\n\x1a\nfake";
    std::fs::write(icon_dir.join("FakeBlade_01.png"), fake_png).unwrap();

    // 无令牌拒绝。
    let res = h.send_without_token("GET", "/api/v1/catalog/icon/FakeBlade_01");
    res.assert_error(403, "invalid_token");

    // 合法图标返回 image/png 与安全头。
    let res = h.get("/api/v1/catalog/icon/FakeBlade_01");
    assert_eq!(res.status, 200);
    assert_eq!(res.header("content-type"), Some("image/png"));
    assert_eq!(res.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(res.body, fake_png);

    // 不存在返回 404。
    h.get("/api/v1/catalog/icon/MissingItem")
        .assert_error(404, "not_found");

    // 路径穿越与非法字符一律拒绝。
    for bad in [
        "/api/v1/catalog/icon/..%2Fsecret",
        "/api/v1/catalog/icon/%2e%2e",
        "/api/v1/catalog/icon/a%5Cb",
        "/api/v1/catalog/icon/.hidden",
    ] {
        let res = h.get(bad);
        assert!(
            res.status == 400 || res.status == 404,
            "{bad} 应返回 400/404，实际 {}",
            res.status
        );
    }
}

#[test]
fn game_launch_close_clear_cache_and_tray_summary() {
    let h = Harness::start("m10c-ops");

    // 必须带 confirm: true。
    h.post("/api/v1/game/launch", &json!({}))
        .assert_error(400, "invalid_request");
    h.post("/api/v1/game/launch", &json!({"confirm": false}))
        .assert_error(400, "invalid_request");
    h.post("/api/v1/game/close", &json!({}))
        .assert_error(400, "invalid_request");
    h.post("/api/v1/settings/clear-cache", &json!({}))
        .assert_error(400, "invalid_request");

    // 无窗口模式下 clear-cache 返回 410 disabled。
    h.post("/api/v1/settings/clear-cache", &json!({"confirm": true}))
        .assert_error(410, "disabled");

    // 未连接时 close 返回 409 not_connected。
    h.post("/api/v1/game/close", &json!({"confirm": true}))
        .assert_error(409, "not_connected");

    // 连接后：保存中拒绝 close；launch 返回 already_running。
    h.connect();
    let launch = h.post("/api/v1/game/launch", &json!({"confirm": true}));
    assert_eq!(launch.status, 200, "{}", launch.text());
    assert_eq!(launch.json()["already_running"], true);

    h.backend.saving.store(true, Ordering::SeqCst);
    h.post("/api/v1/game/close", &json!({"confirm": true}))
        .assert_error(409, "conflict");
    h.backend.saving.store(false, Ordering::SeqCst);

    // 磁盘缓存清理只删缓存目录，绝不动 Cookies / steam-session.bin。
    let web_dir = h.dir.path().join("fake-webview");
    let cache_dir = web_dir.join("EBWebView/Default/Cache");
    let cookie_file = web_dir.join("EBWebView/Default/Network/Cookies");
    std::fs::create_dir_all(&cache_dir).unwrap();
    std::fs::create_dir_all(cookie_file.parent().unwrap()).unwrap();
    std::fs::write(cache_dir.join("f_0001"), b"cached").unwrap();
    std::fs::write(&cookie_file, b"keep-me").unwrap();
    let cleared = deskrawl_app::clear_webview2_disk_cache(&web_dir).unwrap();
    assert_eq!(cleared, 1);
    assert!(!cache_dir.exists());
    assert_eq!(std::fs::read(&cookie_file).unwrap(), b"keep-me");

    // 托盘状态摘要纯函数格式化。
    assert_eq!(
        deskrawl_app::format_tray_summary(false, None, Some("idle"), 0, 0, 0),
        ("游戏：未连接".to_owned(), "托管：空闲".to_owned())
    );
    assert_eq!(
        deskrawl_app::format_tray_summary(true, Some("Town"), Some("running"), 3, 2, 5),
        (
            "游戏：主城".to_owned(),
            "托管：运行中第 3 轮（锁 2 / 处 5）".to_owned()
        )
    );
    assert_eq!(
        deskrawl_app::format_tray_summary(true, Some("Combat"), Some("paused"), 1, 0, 0),
        (
            "游戏：战斗中".to_owned(),
            "托管：暂停（第 1 轮，锁 0 / 处 0）".to_owned()
        )
    );
}
