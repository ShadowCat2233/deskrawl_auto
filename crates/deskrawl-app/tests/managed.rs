//! 托管接口（`docs/managed-spec.md`、`docs/api.md`）的集成测试；游戏访问全部使用测试替身（虚构数据）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::{Read, Write};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use deskrawl_core::ContainerKind;
use serde_json::{Value, json};
use support::{Harness, TempDir, wait_until};

const INV: ContainerKind = ContainerKind::Inventory;

/// 保留词条数值不低于 5 的高级装备（测试替身中背包第 0 格的装备命中）。
fn keep_rule() -> Value {
    json!({
        "id": "keep-grand",
        "name": "保留高级装备",
        "enabled": true,
        "action": "lock",
        "filter": {
            "containers": [], "item_types": [], "equip_slots": [],
            "rarities": ["TierGrand"], "classes": [],
            "level": {"min": null, "max": null}, "locked": null, "ancient": null
        },
        "stats": [{"stat": "StatMight", "kind": null, "op": "gte", "value": 5}],
        "min_hits": 1
    })
}

fn setup(name: &str) -> Harness {
    let h = Harness::start(name);
    h.connect();
    let revision = h.get("/api/v1/rules").json()["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    let response = h.post(
        "/api/v1/rules/save",
        &json!({ "rule": keep_rule(), "expected_revision": revision }),
    );
    assert_eq!(response.status, 200, "{}", response.text());
    h
}

fn managed(h: &Harness) -> Value {
    let response = h.get("/api/v1/managed");
    assert_eq!(response.status, 200, "{}", response.text());
    response.json()
}

fn command(h: &Harness, path: &str, body: &Value) -> Value {
    let response = h.post(&format!("/api/v1/managed/{path}"), body);
    assert_eq!(response.status, 200, "{path}: {}", response.text());
    response.json()
}

fn wait_status(h: &Harness, status: &str) -> Value {
    let mut last = Value::Null;
    let ok = wait_until(Duration::from_secs(20), || {
        last = managed(h);
        last["state"]["status"] == status
    });
    assert!(ok, "未进入 {status}：{}", last["state"]);
    last
}

fn set_settings(h: &Harness, settings: &Value) -> support::Response {
    h.post("/api/v1/managed", &json!({ "settings": settings }))
}

#[test]
fn get_reports_defaults_and_a_read_only_preview() {
    let h = Harness::start("managed-get");
    let value = managed(&h);
    assert_eq!(value["state"]["status"], "idle");
    assert_eq!(value["document_status"], "ok");
    assert_eq!(value["settings"]["action"], "deposit");
    assert_eq!(value["settings"]["await_timeout_minutes"], 10);
    assert_eq!(value["limits"]["max_locks_per_round"], 50);
    assert_eq!(value["preview"]["available"], false);
    assert_eq!(value["receipts"], json!([]));
    assert_eq!(h.state()["managed"]["state"], "idle");

    h.connect();
    let value = managed(&h);
    assert_eq!(value["preview"]["available"], true);
    assert_eq!(value["preview"]["game"]["area"], "Town");
    assert!(
        value["preview"]["plan_error"]
            .as_str()
            .unwrap()
            .contains("没有启用的规则")
    );

    drop(h);
    let h = setup("managed-preview");
    h.backend.online.store(true, Ordering::SeqCst);
    let preview = managed(&h)["preview"].clone();
    assert_eq!(preview["readiness"], Value::Null);
    assert_eq!(preview["save"]["online"], true);
    assert!(preview["write_refusal"].is_string());
    let summary = preview["summary"].as_str().unwrap();
    assert!(summary.starts_with("若允许，将锁定 1 件"), "{summary}");
    assert_eq!(preview["plan"]["locks"][0]["item"]["index"], 0);
    assert_eq!(preview["plan"]["affected"][0]["index"], 3);
    // 预览只读：没有写入、没有回执。
    assert_eq!(h.backend.writes.load(Ordering::SeqCst), 0);
    assert_eq!(h.get("/api/v1/receipts").json()["receipts"], json!([]));
}

#[test]
fn settings_are_validated_saved_and_locked_while_running() {
    let h = setup("managed-settings");
    set_settings(&h, &json!({"await_timeout_minutes": 0})).assert_error(400, "invalid_request");
    set_settings(&h, &json!({"action": "salvage"})).assert_error(400, "invalid_request");
    set_settings(&h, &json!({"bogus": true})).assert_error(400, "invalid_request");
    h.post("/api/v1/managed", &json!({}))
        .assert_error(400, "invalid_request");

    let response = set_settings(
        &h,
        &json!({"action": "salvage", "salvage_rarity": "TierGrand", "max_cycles": 3}),
    );
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(response.json()["settings"]["salvage_rarity"], "TierGrand");
    let saved: Value = serde_json::from_slice(
        &std::fs::read(h.data_dir().join("config").join("managed.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(saved["schema"], 1);
    assert_eq!(saved["settings"]["max_cycles"], 3);
    let button = managed(&h)["preview"]["plan"]["button"].clone();
    assert!(
        button.as_str().unwrap().starts_with("全部分解（"),
        "{button}"
    );

    *h.backend.area.lock().unwrap() = Some("Combat".to_owned());
    command(&h, "run", &json!({}));
    wait_status(&h, "observing");
    // M10b：运行中保存设置会原子落盘并暂存为待生效配置，不再返回 409。
    let hot = set_settings(&h, &json!({"action": "sell", "max_cycles": 4}));
    assert_eq!(hot.status, 200, "{}", hot.text());
    let body = hot.json();
    assert!(
        body["settings_pending"] == true || body["settings"]["max_cycles"] == 4,
        "{body}"
    );
}

#[test]
fn a_full_round_locks_waits_for_the_user_and_verifies() {
    let h = setup("managed-round");
    let response = set_settings(&h, &json!({"max_cycles": 1}));
    assert_eq!(response.status, 200, "{}", response.text());
    command(&h, "run", &json!({}));
    let value = wait_status(&h, "awaiting_user");
    assert!(h.backend.locked(INV, 0));
    assert!(!h.backend.locked(INV, 3));
    let step = value["step"].as_str().unwrap();
    assert!(
        step.contains("全部存入") && step.contains("至多 1 件"),
        "{step}"
    );
    let commit = &value["state"]["round"]["commit"];
    assert_eq!(commit["affected"], 1);

    // 锁定沿用 M7：一项一批的 apply 回执，来源为 managed，并带轮次 ID。
    let round_id = value["state"]["round"]["id"].as_str().unwrap().to_owned();
    let receipts = h.get("/api/v1/receipts").json()["receipts"].clone();
    let receipts = receipts.as_array().unwrap();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0]["source"], "managed");
    assert_eq!(receipts[0]["mode"], "apply");
    assert_eq!(receipts[0]["managed_round"], round_id);
    assert_eq!(receipts[0]["items"][0]["outcome"], "ok");
    assert!(receipts[0]["backup"]["id"].is_string());

    // 模拟用户在游戏中按下批量按钮：未锁定的物品被存入。
    h.backend.removed.lock().unwrap().push(3);
    let value = wait_status(&h, "stopped");
    assert_eq!(value["state"]["stop"], "cycle_limit");
    assert_eq!(value["state"]["cycles"], 1);
    let summary = value["receipts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == format!("managed-{round_id}"))
        .unwrap()
        .clone();
    assert_eq!(summary["round"]["outcome"], "completed");
    assert_eq!(summary["round"]["verification"]["processed"], 1);
    assert_eq!(summary["round"]["verification"]["missing"], json!([]));
    assert_eq!(summary["critical"], false);
    let by_id = h.get(&format!("/api/v1/receipts/managed-{round_id}"));
    assert_eq!(by_id.status, 200, "{}", by_id.text());
    // M7 回执列表不含轮次回执。
    assert_eq!(
        h.get("/api/v1/receipts").json()["receipts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let logs = h.get("/api/v1/logs?category=managed").json();
    assert!(!logs["entries"].as_array().unwrap().is_empty(), "{logs}");
    assert_eq!(h.state()["managed"]["state"], "stopped");

    command(&h, "reset", &json!({}));
    assert_eq!(managed(&h)["state"]["status"], "idle");
}

#[test]
fn online_character_is_refused_and_paused_with_the_plan() {
    let h = setup("managed-online");
    h.backend.online.store(true, Ordering::SeqCst);
    command(&h, "run", &json!({}));
    let value = wait_status(&h, "paused");
    let reason = value["state"]["reason"].as_str().unwrap();
    assert!(reason.contains("若允许，将锁定 1 件"), "{reason}");
    assert_eq!(value["state"]["last_plan"]["locks"][0]["item"]["index"], 0);
    assert_eq!(h.backend.writes.load(Ordering::SeqCst), 0);
    assert!(!h.backend.locked(INV, 0));
    // 暂停时写出本轮回执。
    assert_eq!(value["receipts"][0]["status"], "paused");
}

#[test]
fn commands_follow_the_state_machine_and_rollback_only_undoes_managed_locks() {
    let h = setup("managed-commands");
    for path in ["pause", "stop", "reset"] {
        h.post(&format!("/api/v1/managed/{path}"), &json!({}))
            .assert_error(409, "conflict");
    }
    h.post("/api/v1/managed/stop", &json!({"rollback": "yes"}))
        .assert_error(400, "invalid_request");

    // 两件要保留的物品（命中与未知），首次锁定只允许 1 件：锁定一件后暂停。
    h.backend.unknown_slot.store(true, Ordering::SeqCst);
    command(&h, "run", &json!({}));
    h.post("/api/v1/managed/run", &json!({}))
        .assert_error(409, "conflict");
    let value = wait_status(&h, "paused");
    assert!(
        value["state"]["reason"]
            .as_str()
            .unwrap()
            .contains("第一次锁定只允许 1 件")
    );
    assert!(h.backend.locked(INV, 0));
    assert!(!h.backend.locked(INV, 5));

    let value = command(&h, "stop", &json!({"rollback": true}));
    assert_eq!(value["state"]["status"], "rolling_back");
    let value = wait_status(&h, "stopped");
    assert_eq!(value["state"]["stop"], "rolled_back");
    assert!(!h.backend.locked(INV, 0));
    let receipts = h.get("/api/v1/receipts").json()["receipts"].clone();
    let receipts = receipts.as_array().unwrap();
    assert_eq!(receipts.len(), 2);
    assert_eq!(receipts[0]["action"], "unlock");
    assert_eq!(receipts[0]["source"], "managed");
    h.post("/api/v1/managed/pause", &json!({}))
        .assert_error(409, "conflict");
    command(&h, "reset", &json!({}));

    // 暂停与停止（不回滚）。
    *h.backend.area.lock().unwrap() = Some("Combat".to_owned());
    command(&h, "run", &json!({}));
    wait_status(&h, "observing");
    let value = command(&h, "pause", &json!({}));
    assert_eq!(value["state"]["status"], "paused");
    assert_eq!(value["state"]["reason"], "用户暂停");
    let value = command(&h, "stop", &json!({}));
    assert_eq!(value["state"]["stop"], "user_stopped");
}

#[test]
fn state_changes_are_pushed_as_managed_events() {
    let h = setup("managed-events");
    let mut stream = support::connect_stream(h.port);
    let request = format!(
        "GET /api/v1/events HTTP/1.1\r\nHost: {}\r\nX-Assistant-Token: {}\r\n\r\n",
        h.host(),
        h.token
    );
    stream.write_all(request.as_bytes()).unwrap();
    let mut seen = String::new();
    read_until(&mut stream, &mut seen, "event: state");

    h.backend.online.store(true, Ordering::SeqCst);
    command(&h, "run", &json!({}));
    read_until(&mut stream, &mut seen, "event: managed");
    read_until(&mut stream, &mut seen, "\"state\":\"paused\"");
    assert!(seen.contains("若允许"), "{seen}");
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

#[test]
fn restart_restores_a_running_state_as_paused() {
    let dir = TempDir::new("managed-restart");
    let config = dir.path().join("data").join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("managed.json"),
        json!({
            "schema": 1,
            "settings": {"action": "sell", "max_cycles": 2},
            "state": {"status": "executing", "step": 0, "cycles": 1, "rounds": 4}
        })
        .to_string(),
    )
    .unwrap();
    let h = Harness::start_with(dir, false);
    let value = managed(&h);
    assert_eq!(value["state"]["status"], "paused");
    assert!(
        value["state"]["reason"]
            .as_str()
            .unwrap()
            .contains("程序重启")
    );
    assert_eq!(value["state"]["rounds"], 4);
    assert_eq!(value["settings"]["action"], "sell");
    let saved: Value =
        serde_json::from_slice(&std::fs::read(config.join("managed.json")).unwrap()).unwrap();
    assert_eq!(saved["state"]["status"], "paused");
    // 托管状态写入不产生文档备份。
    let backups = h.data_dir().join("backups").join("managed");
    assert!(!backups.exists() || std::fs::read_dir(&backups).unwrap().next().is_none());
}

#[test]
fn corrupt_document_is_reported_and_only_replaced_explicitly() {
    let dir = TempDir::new("managed-corrupt");
    let config = dir.path().join("data").join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("managed.json"),
        b"{\"schema\": 1, \"settings\": 7}",
    )
    .unwrap();
    let h = Harness::start_with(dir, false);
    assert_eq!(managed(&h)["document_status"], "corrupt");
    let response = set_settings(&h, &json!({"action": "sell"}));
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(response.json()["document_status"], "ok");
    let backups = std::fs::read_dir(h.data_dir().join("backups").join("managed"))
        .unwrap()
        .count();
    assert_eq!(backups, 1);
}
