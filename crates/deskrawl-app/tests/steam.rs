//! Steam 接口（`docs/steam-spec.md`）对本地 HTTPS 模拟服务器的集成测试。会话 Cookie 由测试注入，
//! 不打开窗口、不访问真实网络；数据全部虚构。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../../deskrawl-steam/tests/support/mock.rs"]
mod mock;
mod support;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use mock::{MockSteam, Reply};
use serde_json::{Value, json};
use support::{Harness, STEAM_APP_ID, TempDir};

const ID: &str = "76561190000001234";
const LOGIN: &str = "76561190000001234%7C%7CeyJmYWtlIjoidGVzdCJ9.fake.signature";
const SESSION: &str = "0123456789abcdef01234567";
const MASKED: &str = "*************1234";

struct Env {
    harness: Harness,
    mock: MockSteam,
    _runtime: tokio::runtime::Runtime,
}

fn start(name: &str, offline: bool) -> Env {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let mock = runtime.block_on(MockSteam::start());
    let harness = Harness::start_full(TempDir::new(name), offline, mock.config());
    Env {
        harness,
        mock,
        _runtime: runtime,
    }
}

fn cookies() -> Vec<(String, String)> {
    vec![
        ("browserid".to_owned(), "1".to_owned()),
        ("steamLoginSecure".to_owned(), LOGIN.to_owned()),
        ("sessionid".to_owned(), SESSION.to_owned()),
    ]
}

fn login(env: &Env) {
    assert!(env.harness.app.complete_steam_login(&cookies()).unwrap());
}

fn asset(id: &str, class: &str) -> Value {
    json!({"appid": STEAM_APP_ID, "contextid": "2", "assetid": id, "classid": class,
           "instanceid": "0", "amount": "1"})
}

fn description(class: &str, name: &str) -> Value {
    json!({"classid": class, "instanceid": "0", "market_hash_name": name, "name": name,
           "marketable": 1, "tradable": 1, "app_data": {"def_index": "7"}})
}

fn inventory_reply() -> Reply {
    Reply::json(&json!({
        "assets": [asset("1", "a"), asset("2", "a"), asset("3", "b"), asset("4", "b")],
        "descriptions": [description("a", "Alpha"), description("b", "Beta")],
        "total_inventory_count": 4, "success": 1
    }))
}

/// 库存、行情、出售（assetid 2 等待手机确认，3 被拒绝）、挂单与撤单的模拟应答。
fn market_handler(req: &mock::Request) -> Reply {
    match (req.method.as_str(), req.path()) {
        ("GET", "/market/") => Reply {
            status: 200,
            headers: vec![("Content-Type".to_owned(), "text/html; charset=utf-8".to_owned())],
            body: br#"<script>var g_rgWalletInfo = {"wallet_currency":23,"wallet_fee_percent":"0.05","wallet_publisher_fee_percent_default":"0.10","wallet_fee_minimum":"1","wallet_market_minimum":"1"};</script>"#.to_vec(),
        },
        ("GET", path) if path == format!("/inventory/{ID}/{STEAM_APP_ID}/2") => inventory_reply(),
        ("GET", "/market/priceoverview/") => Reply::json(&json!({
            "success": true, "lowest_price": "¥ 1.10", "median_price": "¥ 1.20", "volume": "12"
        })),
        ("POST", "/market/sellitem/") => match req.param("assetid").as_deref() {
            Some("2") => Reply::json(&json!({"success": true, "requires_confirmation": 1,
                                             "needs_mobile_confirmation": true})),
            Some("3") => Reply::json_status(
                502,
                &json!({"success": false, "message": "该物品已不在库存中。"}),
            ),
            _ => Reply::json(&json!({"success": true, "requires_confirmation": 0})),
        },
        ("GET", "/market/mylistings") => Reply::json(&json!({
            "success": true,
            "assets": {},
            "listings": [
                {"listingid": "5001", "price": 100, "fee": 15,
                 "asset": {"appid": STEAM_APP_ID, "contextid": "2", "id": "1", "market_hash_name": "Alpha"}},
                {"listingid": "6001", "price": 100, "fee": 15,
                 "asset": {"appid": 999, "contextid": "2", "id": "9", "market_hash_name": "Other"}}
            ]
        })),
        ("POST", "/market/removelisting/5001") => Reply::json(&json!([])),
        _ => Reply::status(404),
    }
}

fn receipt(env: &Env, id: &str) -> Value {
    let response = env.harness.get(&format!("/api/v1/receipts/{id}"));
    assert_eq!(response.status, 200, "{}", response.text());
    response.json()
}

/// 数据目录下所有文件（含日志、回执与加密会话文件）都不含 Cookie 或完整 SteamID。
fn assert_no_secrets(dir: &Path) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            assert_no_secrets(&path);
            continue;
        }
        let bytes = std::fs::read(&path).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        for secret in [SESSION, "fake.signature", ID] {
            assert!(!text.contains(secret), "{} 含有会话信息", path.display());
        }
    }
}

#[test]
fn logged_out_state_and_login_window() {
    let env = start("steam-logged-out", false);
    let h = &env.harness;
    let state = h.get("/api/v1/steam/state");
    assert_eq!(state.status, 200);
    let state = state.json();
    assert_eq!(state["logged_in"], false);
    assert_eq!(state["steam_id_masked"], Value::Null);
    assert_eq!(state["offline"], false);

    h.get("/api/v1/steam/inventory")
        .assert_error(409, "steam_login_required");
    h.get("/api/v1/steam/state?check=1")
        .assert_error(409, "steam_login_required");
    h.get("/api/v1/steam/state?bogus=1")
        .assert_error(400, "invalid_request");

    let opened = h.post("/api/v1/steam/login", &json!({}));
    assert_eq!(opened.status, 200, "{}", opened.text());
    assert_eq!(opened.json()["login_window_open"], true);
    assert_eq!(h.desktop.steam_login_opened.load(Ordering::SeqCst), 1);
    h.app.steam_login_closed();
    assert_eq!(
        h.get("/api/v1/steam/state").json()["login_window_open"],
        false
    );
    assert_eq!(env.mock.connections(), 0);
}

#[test]
fn injected_cookies_log_in_and_logout_removes_everything() {
    let env = start("steam-login", false);
    let h = &env.harness;
    // 只有一个 Cookie 时仍在等待。
    assert!(!h.app.complete_steam_login(&cookies()[..2]).unwrap());
    login(&env);
    let state = h.get("/api/v1/steam/state").json();
    assert_eq!(state["logged_in"], true);
    assert_eq!(state["steam_id_masked"], MASKED);
    assert_eq!(state["session_valid"], true);
    let file = h.data_dir().join("config").join("steam-session.bin");
    assert!(file.is_file());
    let webview = h.data_dir().join("runtime").join("steam-webview");
    std::fs::create_dir_all(webview.join("EBWebView")).unwrap();
    std::fs::write(webview.join("EBWebView").join("Cookies"), b"synthetic").unwrap();
    assert_no_secrets(&h.data_dir());

    let out = h.post("/api/v1/steam/logout", &json!({}));
    assert_eq!(out.status, 200, "{}", out.text());
    let out = out.json();
    assert_eq!(out["logged_in"], false);
    assert_eq!(out["session_file_removed"], true);
    assert_eq!(out["webview_cleared"], true);
    assert!(!file.exists());
    assert!(!webview.exists());
    assert_eq!(h.desktop.steam_login_closed.load(Ordering::SeqCst), 1);
    assert_eq!(env.mock.connections(), 0);
}

#[test]
fn offline_mode_sends_nothing() {
    let env = start("steam-offline", true);
    let h = &env.harness;
    login(&env);
    env.mock.handle(market_handler);
    assert_eq!(h.get("/api/v1/steam/state").json()["offline"], true);
    for path in [
        "/api/v1/steam/state?check=1",
        "/api/v1/steam/inventory",
        "/api/v1/auction/state",
    ] {
        h.get(path).assert_error(410, "disabled");
    }
    let sale = json!({"items": [{"assetid": "1", "buyer_price": 115}]});
    let posts = [
        ("/api/v1/steam/login", json!({})),
        (
            "/api/v1/market/quotes",
            json!({"market_hash_names": ["Alpha"]}),
        ),
        ("/api/v1/auction/preview", sale.clone()),
        (
            "/api/v1/auction/start",
            json!({"items": sale["items"], "confirm": true, "expected_total": 100, "expected_currency": 23}),
        ),
        (
            "/api/v1/auction/cancel",
            json!({"listing_ids": ["5001"], "confirm": true}),
        ),
    ];
    for (path, body) in posts {
        h.post(path, &body).assert_error(410, "disabled");
    }
    assert_eq!(h.desktop.steam_login_opened.load(Ordering::SeqCst), 0);
    // 市场设置与退出登录仍可用。
    let saved = h.post("/api/v1/market/settings", &json!({"currency": 1}));
    assert_eq!(saved.status, 200, "{}", saved.text());
    assert_eq!(h.post("/api/v1/steam/logout", &json!({})).status, 200);
    assert_eq!(env.mock.connections(), 0);
}

#[test]
fn network_switch_blocks_requests() {
    let env = start("steam-network-off", false);
    let h = &env.harness;
    login(&env);
    env.mock.handle(market_handler);
    let current = h.get("/api/v1/settings").json();
    let mut settings = current["settings"].clone();
    settings["network"]["enabled"] = json!(false);
    let saved = h.post(
        "/api/v1/settings",
        &json!({"settings": settings, "expected_revision": current["revision"]}),
    );
    assert_eq!(saved.status, 200, "{}", saved.text());
    h.get("/api/v1/steam/inventory")
        .assert_error(410, "disabled");
    assert_eq!(env.mock.connections(), 0);
}

#[test]
fn inventory_quotes_and_preview() {
    let env = start("steam-preview", false);
    let h = &env.harness;
    login(&env);
    env.mock.handle(market_handler);
    h.post(
        "/api/v1/market/quotes",
        &json!({"market_hash_names": ["Alpha"]}),
    )
    .assert_error(409, "steam_not_ready");

    let inventory = h.get("/api/v1/steam/inventory");
    assert_eq!(inventory.status, 200, "{}", inventory.text());
    let inventory = inventory.json();
    assert_eq!(inventory["app_id"], STEAM_APP_ID);
    assert_eq!(inventory["cached"], false);
    assert_eq!(inventory["items"].as_array().unwrap().len(), 4);
    let again = h.get("/api/v1/steam/inventory").json();
    assert_eq!(again["cached"], true);
    assert_eq!(env.mock.requests().len(), 1);

    h.post(
        "/api/v1/market/quotes",
        &json!({"market_hash_names": ["Gamma"]}),
    )
    .assert_error(400, "invalid_request");
    let quotes = h.post(
        "/api/v1/market/quotes",
        &json!({"market_hash_names": ["Alpha", "Alpha"]}),
    );
    assert_eq!(quotes.status, 200, "{}", quotes.text());
    let quotes = quotes.json();
    assert_eq!(quotes["currency"], 23);
    assert_eq!(quotes["quotes"].as_array().unwrap().len(), 1);
    assert_eq!(quotes["quotes"][0]["median_price"], 120);
    let cached = h
        .post(
            "/api/v1/market/quotes",
            &json!({"market_hash_names": ["Alpha"]}),
        )
        .json();
    assert_eq!(cached["quotes"][0]["cached"], true);
    let quote_requests: Vec<_> = env
        .mock
        .requests()
        .into_iter()
        .filter(|r| r.path() == "/market/priceoverview/")
        .collect();
    assert_eq!(quote_requests.len(), 1);
    assert_eq!(quote_requests[0].header("cookie"), None);

    // M10c：未核验钱包币种前拒绝预览与上架。
    h.post(
        "/api/v1/auction/preview",
        &json!({"items": [{"assetid": "1", "buyer_price": 115}]}),
    )
    .assert_error(409, "steam_not_ready");

    // 检查会话同时完成钱包核验。
    let checked = h.get("/api/v1/steam/state?check=1");
    assert_eq!(checked.status, 200, "{}", checked.text());
    let checked = checked.json();
    assert_eq!(checked["wallet_verified"], true);
    assert_eq!(checked["wallet_currency"], 23);
    assert_eq!(checked["account_match"], "unchecked");

    let preview = h.post(
        "/api/v1/auction/preview",
        &json!({"items": [{"assetid": "1", "buyer_price": 115}, {"assetid": "3", "buyer_price": 50}]}),
    );
    assert_eq!(preview.status, 200, "{}", preview.text());
    let preview = preview.json();
    assert_eq!(preview["first_sale"], true);
    assert_eq!(preview["items"][0]["seller_price"], 100);
    assert_eq!(preview["items"][0]["steam_fee"], 5);
    assert_eq!(preview["items"][0]["publisher_fee"], 10);
    assert_eq!(preview["items"][0]["median_price"], 120);
    assert_eq!(preview["items"][0]["warning"], Value::Null);
    assert_eq!(preview["items"][1]["median_price"], Value::Null);
    assert_eq!(
        preview["total_buyer"],
        115 + preview["items"][1]["buyer_price"].as_u64().unwrap()
    );
    let low = h
        .post(
            "/api/v1/auction/preview",
            &json!({"items": [{"assetid": "1", "buyer_price": 40}]}),
        )
        .json();
    assert_eq!(low["items"][0]["warning"], "far_below_median");
    h.post(
        "/api/v1/auction/preview",
        &json!({"items": [{"assetid": "8", "buyer_price": 115}]}),
    )
    .assert_error(400, "invalid_request");
    h.post(
        "/api/v1/auction/preview",
        &json!({"items": [{"assetid": "1", "buyer_price": 2}]}),
    )
    .assert_error(400, "invalid_request");
}

#[test]
fn sell_flow_receipts_and_first_sale_rule() {
    let env = start("steam-sell", false);
    let h = &env.harness;
    login(&env);
    env.mock.handle(market_handler);
    assert_eq!(h.get("/api/v1/steam/inventory").status, 200);
    assert_eq!(h.get("/api/v1/steam/state?check=1").status, 200);
    let one = json!([{"assetid": "1", "buyer_price": 115}]);
    h.post(
        "/api/v1/auction/start",
        &json!({"items": one, "expected_total": 100, "expected_currency": 23}),
    )
    .assert_error(400, "invalid_request");
    // 缺少 expected_currency 时拒绝，防止跨币种错价上架。
    h.post(
        "/api/v1/auction/start",
        &json!({"items": one, "confirm": true, "expected_total": 100}),
    )
    .assert_error(400, "invalid_request");
    h.post(
        "/api/v1/auction/start",
        &json!({"items": one, "confirm": true, "expected_total": 99, "expected_currency": 23}),
    )
    .assert_error(409, "stale_preview");
    let two = json!([{"assetid": "1", "buyer_price": 115}, {"assetid": "2", "buyer_price": 115}]);
    h.post(
        "/api/v1/auction/start",
        &json!({"items": two, "confirm": true, "expected_total": 200, "expected_currency": 23}),
    )
    .assert_error(400, "first_apply_single");
    assert!(
        env.mock
            .requests()
            .iter()
            .all(|r| r.path() != "/market/sellitem/")
    );

    let started = h.post(
        "/api/v1/auction/start",
        &json!({"items": one, "confirm": true, "expected_total": 100, "expected_currency": 23}),
    );
    assert_eq!(started.status, 202, "{}", started.text());
    let started = started.json();
    let op = h.wait_operation(started["operation_id"].as_str().unwrap());
    assert_eq!(op["status"], "done", "{op}");
    assert_eq!(op["kind"], "steam_sell");
    let first = receipt(&env, started["receipt_id"].as_str().unwrap());
    assert_eq!(first["source"], "steam");
    assert_eq!(first["action"], "sell");
    assert_eq!(first["outcome"], "ok");
    assert_eq!(first["steam"]["account"], MASKED);
    assert_eq!(first["items"][0]["outcome"], "listed");
    assert_eq!(first["items"][0]["action"]["seller_price"], 100);

    // 已有成功出售后允许多项；第二项被拒绝，第三项跳过。库存在出售后需要重新读取。
    h.post(
        "/api/v1/auction/preview",
        &json!({"items": [{"assetid": "2", "buyer_price": 115}]}),
    )
    .assert_error(409, "steam_not_ready");
    assert_eq!(h.get("/api/v1/steam/inventory").status, 200);
    let three = json!([
        {"assetid": "2", "buyer_price": 115},
        {"assetid": "3", "buyer_price": 115},
        {"assetid": "4", "buyer_price": 115}
    ]);
    let preview = h
        .post("/api/v1/auction/preview", &json!({"items": three}))
        .json();
    assert_eq!(preview["first_sale"], false);
    let started = h
        .post(
            "/api/v1/auction/start",
            &json!({"items": three, "confirm": true, "expected_total": 300, "expected_currency": 23}),
        )
        .json();
    let op = h.wait_operation(started["operation_id"].as_str().unwrap());
    assert_eq!(op["status"], "failed", "{op}");
    let second = receipt(&env, started["receipt_id"].as_str().unwrap());
    let outcomes: Vec<&str> = second["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(
        outcomes,
        ["awaiting_mobile_confirmation", "failed", "skipped"]
    );
    assert!(
        second["items"][1]["error"]
            .as_str()
            .unwrap()
            .contains("该物品已不在库存中")
    );
    assert_eq!(second["outcome"], "failed");
    let sells: Vec<_> = env
        .mock
        .requests()
        .into_iter()
        .filter(|r| r.path() == "/market/sellitem/")
        .collect();
    assert_eq!(sells.len(), 3);
    assert_eq!(sells[0].param("price").as_deref(), Some("100"));

    // Steam 回执不影响游戏写入的首次限制。
    let receipts = h.get("/api/v1/receipts").json();
    assert_eq!(receipts["receipts"].as_array().unwrap().len(), 2);
    assert_no_secrets(&h.data_dir());
}

#[test]
fn listings_and_cancel() {
    let env = start("steam-cancel", false);
    let h = &env.harness;
    login(&env);
    env.mock.handle(market_handler);
    h.post(
        "/api/v1/auction/cancel",
        &json!({"listing_ids": ["5001"], "confirm": true}),
    )
    .assert_error(409, "steam_not_ready");
    let state = h.get("/api/v1/auction/state");
    assert_eq!(state.status, 200, "{}", state.text());
    let state = state.json();
    let listings = state["listings"].as_array().unwrap();
    assert_eq!(listings.len(), 1);
    assert_eq!(listings[0]["listing_id"], "5001");
    assert_eq!(listings[0]["buyer_price"], 115);

    h.post(
        "/api/v1/auction/cancel",
        &json!({"listing_ids": ["6001"], "confirm": true}),
    )
    .assert_error(400, "invalid_request");
    h.post("/api/v1/auction/cancel", &json!({"listing_ids": ["5001"]}))
        .assert_error(400, "invalid_request");
    let started = h.post(
        "/api/v1/auction/cancel",
        &json!({"listing_ids": ["5001"], "confirm": true}),
    );
    assert_eq!(started.status, 202, "{}", started.text());
    let started = started.json();
    let op = h.wait_operation(started["operation_id"].as_str().unwrap());
    assert_eq!(op["status"], "done", "{op}");
    assert_eq!(op["kind"], "steam_cancel");
    let done = receipt(&env, started["receipt_id"].as_str().unwrap());
    assert_eq!(done["action"], "cancel_listing");
    assert_eq!(done["items"][0]["action"]["listing_id"], "5001");
    assert_eq!(done["items"][0]["outcome"], "ok");
    let removes: Vec<_> = env
        .mock
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST")
        .collect();
    assert_eq!(removes.len(), 1);
    assert_eq!(removes[0].param("sessionid").as_deref(), Some(SESSION));
    assert_no_secrets(&h.data_dir());
}

#[test]
fn expired_session_requires_login() {
    let env = start("steam-expired", false);
    let h = &env.harness;
    login(&env);
    let url = env.mock.url("steamcommunity.com", "/login/home/");
    env.mock.handle(move |_| Reply::redirect(&url));
    h.get("/api/v1/steam/inventory")
        .assert_error(409, "steam_login_required");
    let state = h.get("/api/v1/steam/state").json();
    assert_eq!(state["session_valid"], false);
    assert_eq!(state["logged_in"], true);
    let checked = h.get("/api/v1/steam/state?check=1");
    assert_eq!(checked.status, 200, "{}", checked.text());
    assert_eq!(checked.json()["session_valid"], false);
}

#[test]
fn rate_limit_stops_quote_requests() {
    let env = start("steam-429", false);
    let h = &env.harness;
    login(&env);
    let quotes = Arc::new(AtomicU32::new(0));
    let counter = Arc::clone(&quotes);
    env.mock.handle(move |req| {
        if req.path() == "/market/priceoverview/" {
            counter.fetch_add(1, Ordering::SeqCst);
            let mut reply = Reply::status(429);
            reply
                .headers
                .push(("Retry-After".to_owned(), "30".to_owned()));
            reply
        } else {
            inventory_reply()
        }
    });
    assert_eq!(h.get("/api/v1/steam/inventory").status, 200);
    let result = h.post(
        "/api/v1/market/quotes",
        &json!({"market_hash_names": ["Alpha", "Beta"]}),
    );
    assert_eq!(result.status, 200, "{}", result.text());
    let result = result.json();
    assert!(result["quotes"][0]["error"].is_string());
    assert!(result["quotes"][1]["error"].is_string());
    assert_eq!(quotes.load(Ordering::SeqCst), 1);
    // 退避期间不再发请求。
    std::thread::sleep(Duration::from_millis(20));
    let again = h
        .post(
            "/api/v1/market/quotes",
            &json!({"market_hash_names": ["Beta"]}),
        )
        .json();
    assert!(again["quotes"][0]["error"].is_string());
    assert_eq!(quotes.load(Ordering::SeqCst), 1);
}

#[test]
fn market_settings_are_validated_and_saved() {
    let env = start("steam-settings", false);
    let h = &env.harness;
    let settings = h.get("/api/v1/market/settings").json();
    assert_eq!(
        settings,
        json!({"currency": 23, "steam_fee": 0.05, "publisher_fee": 0.1})
    );
    for bad in [
        json!({"currency": 0}),
        json!({"steam_fee": 0.9}),
        json!({"publisher_fee": -0.1}),
        json!({"bogus": 1}),
    ] {
        h.post("/api/v1/market/settings", &bad)
            .assert_error(400, "invalid_request");
    }
    let saved = h.post(
        "/api/v1/market/settings",
        &json!({"currency": 1, "publisher_fee": 0.0}),
    );
    assert_eq!(saved.status, 200, "{}", saved.text());
    assert_eq!(saved.json()["currency"], 1);
    assert_eq!(
        h.get("/api/v1/settings").json()["settings"]["market"]["currency"],
        1
    );
}
