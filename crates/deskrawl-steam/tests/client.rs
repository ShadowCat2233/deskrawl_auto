//! `SteamClient` 对本地 HTTPS 模拟服务器的请求（`docs/steam-spec.md` 第 7 节）。数据全部虚构。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use deskrawl_steam::{SellOutcome, SteamClient, SteamError, SteamSession};
use deskrawl_store::UtcTime;
use serde_json::json;
use support::mock::{MockSteam, Reply};

const APP: u32 = 480;
const ID: &str = "76561190000001234";
const LOGIN: &str = "76561190000001234%7C%7CeyJmYWtlIjoidGVzdCJ9.fake.signature";
const SESSION: &str = "0123456789abcdef01234567";

fn session() -> SteamSession {
    SteamSession::new(
        LOGIN,
        SESSION,
        UtcTime::parse_rfc3339("2026-12-25T08:00:00.000Z").unwrap(),
    )
    .unwrap()
}

fn client(mock: &MockSteam) -> SteamClient {
    SteamClient::new(mock.config(), Arc::new(|| false)).unwrap()
}

fn asset(id: &str, class: &str) -> serde_json::Value {
    json!({"appid": APP, "contextid": "2", "assetid": id, "classid": class, "instanceid": "0", "amount": "1"})
}

fn description(class: &str, name: &str, def: u32) -> serde_json::Value {
    json!({"classid": class, "instanceid": "0", "market_hash_name": name, "name": name,
           "marketable": 1, "tradable": 1, "app_data": {"def_index": def.to_string()}})
}

/// 断言错误文本不含任何会话信息。
fn assert_clean(error: &SteamError) {
    let text = format!("{error} {error:?}");
    for secret in [SESSION, "fake.signature", ID, "steamLoginSecure"] {
        assert!(!text.contains(secret), "{text}");
    }
}

#[tokio::test]
async fn inventory_follows_pages_and_merges() {
    let mock = MockSteam::start().await;
    mock.handle(|req| {
        assert_eq!(req.path(), format!("/inventory/{ID}/{APP}/2"));
        match req.param("start_assetid").as_deref() {
            None => Reply::json(&json!({
                "assets": [asset("1", "a"), asset("2", "b")],
                "descriptions": [description("a", "Alpha", 11), description("b", "Beta", 12)],
                "more_items": 1, "last_assetid": "2", "total_inventory_count": 3, "success": 1
            })),
            Some("2") => Reply::json(&json!({
                "assets": [asset("3", "a")],
                "descriptions": [description("a", "Alpha", 11)],
                "total_inventory_count": 3, "success": 1
            })),
            Some(other) => panic!("unexpected start {other}"),
        }
    });
    let inventory = client(&mock).inventory(&session(), APP).await.unwrap();
    assert_eq!(inventory.pages, 2);
    assert!(!inventory.truncated);
    assert_eq!(inventory.total, Some(3));
    let ids: Vec<_> = inventory.items.iter().map(|i| i.assetid.as_str()).collect();
    assert_eq!(ids, ["1", "2", "3"]);
    assert_eq!(
        inventory.items[2].market_hash_name.as_deref(),
        Some("Alpha")
    );
    assert_eq!(inventory.items[1].item_def, Some(12));

    let requests = mock.requests();
    assert_eq!(requests.len(), 2);
    for req in &requests {
        assert_eq!(req.method, "GET");
        assert_eq!(req.host, "steamcommunity.com");
        assert_eq!(req.param("l").as_deref(), Some("schinese"));
        assert_eq!(req.param("count").as_deref(), Some("1000"));
        assert_eq!(
            req.header("cookie"),
            Some(format!("steamLoginSecure={LOGIN}; sessionid={SESSION}").as_str())
        );
        assert_eq!(req.header("user-agent"), Some("deskrawl_auto/0.0.0-test"));
        assert_eq!(req.header("referer"), None);
    }
}

#[tokio::test]
async fn inventory_stops_after_ten_pages() {
    let mock = MockSteam::start().await;
    mock.handle(|req| {
        let next = req
            .param("start_assetid")
            .map_or(1, |s| s.parse::<u32>().unwrap() + 1);
        Reply::json(&json!({
            "assets": [asset(&next.to_string(), "a")],
            "descriptions": [description("a", "Alpha", 1)],
            "more_items": true, "last_assetid": next.to_string(), "success": true
        }))
    });
    let inventory = client(&mock).inventory(&session(), APP).await.unwrap();
    assert_eq!(inventory.pages, 10);
    assert!(inventory.truncated);
    assert_eq!(inventory.items.len(), 10);
    assert_eq!(mock.requests().len(), 10);
}

#[tokio::test]
async fn quotes_are_public_requests() {
    let mock = MockSteam::start().await;
    mock.handle(|req| {
        assert_eq!(req.path(), "/market/priceoverview/");
        match req.param("market_hash_name").as_deref() {
            Some("Alpha & Omega") => Reply::json(&json!({
                "success": true, "lowest_price": "¥ 1,234.56", "volume": "1,002", "median_price": "¥ 1,200.00"
            })),
            _ => Reply::json_status(500, &json!({"success": false})),
        }
    });
    let client = client(&mock);
    let quote = client.quote(APP, 23, "Alpha & Omega").await.unwrap();
    assert!(quote.success);
    assert_eq!(quote.lowest_price, Some(123_456));
    assert_eq!(quote.median_price, Some(120_000));
    assert_eq!(quote.volume, Some(1002));
    let none = client.quote(APP, 23, "Nothing").await.unwrap();
    assert!(!none.success);
    assert_eq!(none.lowest_price, None);

    let requests = mock.requests();
    assert_eq!(requests.len(), 2);
    let first = &requests[0];
    assert_eq!(first.param("appid").as_deref(), Some("480"));
    assert_eq!(first.param("currency").as_deref(), Some("23"));
    assert!(requests.iter().all(|r| r.header("cookie").is_none()));
    assert!(matches!(
        client.quote(APP, 23, "").await,
        Err(SteamError::InvalidInput(_))
    ));
}

#[tokio::test]
async fn sell_reports_listed_confirmation_and_rejection() {
    let mock = MockSteam::start().await;
    mock.handle(|req| {
        assert_eq!(
            (req.method.as_str(), req.path()),
            ("POST", "/market/sellitem/")
        );
        match req.param("assetid").as_deref() {
            Some("1") => Reply::json(&json!({"success": true, "requires_confirmation": 0})),
            Some("2") => Reply::json(&json!({
                "success": true, "requires_confirmation": 1, "needs_mobile_confirmation": true
            })),
            _ => Reply::json_status(
                502,
                &json!({"success": false, "message": "该物品已不在库存中。"}),
            ),
        }
    });
    let client = client(&mock);
    let session = session();
    assert_eq!(
        client.sell(&session, APP, "2", "1", 100).await.unwrap(),
        SellOutcome::Listed
    );
    assert_eq!(
        client.sell(&session, APP, "2", "2", 100).await.unwrap(),
        SellOutcome::AwaitingMobileConfirmation
    );
    let err = client.sell(&session, APP, "2", "3", 100).await.unwrap_err();
    assert!(
        matches!(&err, SteamError::Rejected { message } if message == "该物品已不在库存中。"),
        "{err:?}"
    );
    assert_clean(&err);

    let requests = mock.requests();
    assert_eq!(requests.len(), 3);
    let first = &requests[0];
    let form = first.form();
    let fields: Vec<(&str, &str)> = form.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert_eq!(
        fields,
        [
            ("sessionid", SESSION),
            ("appid", "480"),
            ("contextid", "2"),
            ("assetid", "1"),
            ("amount", "1"),
            ("price", "100"),
        ]
    );
    assert_eq!(
        first.header("referer"),
        Some(
            mock.url("steamcommunity.com", &format!("/profiles/{ID}/inventory/"))
                .as_str()
        )
    );
    assert!(
        first
            .header("content-type")
            .unwrap()
            .starts_with("application/x-www-form-urlencoded")
    );
    assert!(first.header("cookie").unwrap().contains(SESSION));

    // 参数无效时不发请求。
    for (ctx, asset, price) in [("2", "x", 1), ("a", "1", 1), ("2", "1", 0)] {
        assert!(matches!(
            client.sell(&session, APP, ctx, asset, price).await,
            Err(SteamError::InvalidInput(_))
        ));
    }
    assert_eq!(mock.requests().len(), 3);
}

#[tokio::test]
async fn listings_and_cancel() {
    let mock = MockSteam::start().await;
    mock.handle(|req| match (req.method.as_str(), req.path()) {
        ("GET", "/market/mylistings") => {
            assert_eq!(req.param("count").as_deref(), Some("100"));
            Reply::json(&json!({
                "success": true,
                "assets": {"480": {"2": {"1": {"market_hash_name": "Alpha", "name": "Alpha"}}}},
                "listings": [{"listingid": "5001", "price": 100, "fee": 15,
                              "asset": {"appid": 480, "contextid": "2", "id": "1"}}],
                "listings_to_confirm": [{"listingid": "5002", "price": 20, "fee": 3,
                              "asset": {"appid": 480, "contextid": "2", "id": "2", "market_hash_name": "Beta"}}]
            }))
        }
        ("POST", "/market/removelisting/5001") => Reply::json(&json!([])),
        ("POST", _) => Reply::json_status(500, &json!({"success": false, "message": "挂单不存在"})),
        _ => Reply::status(404),
    });
    let client = client(&mock);
    let session = session();
    let listings = client.listings(&session).await.unwrap();
    assert_eq!(listings.len(), 2);
    assert_eq!(listings[0].listing_id, "5001");
    assert_eq!(listings[0].buyer_price, Some(115));
    assert_eq!(listings[0].name.as_deref(), Some("Alpha"));
    assert!(listings[1].awaiting_confirmation);

    client.cancel(&session, "5001").await.unwrap();
    let err = client.cancel(&session, "5009").await.unwrap_err();
    assert!(matches!(&err, SteamError::Rejected { message } if message == "挂单不存在"));
    assert!(matches!(
        client.cancel(&session, "../5001").await,
        Err(SteamError::InvalidInput(_))
    ));

    let requests = mock.requests();
    assert_eq!(requests.len(), 3);
    let cancel = &requests[1];
    assert_eq!(
        cancel.form(),
        [("sessionid".to_owned(), SESSION.to_owned())]
    );
    assert_eq!(
        cancel.header("referer"),
        Some(mock.url("steamcommunity.com", "/market/").as_str())
    );
}

#[tokio::test]
async fn session_invalid_on_401_403_and_login_redirect() {
    let mock = MockSteam::start().await;
    let login = mock.url("steamcommunity.com", "/login/home/?goto=market");
    mock.handle(move |req| match req.path() {
        "/market/mylistings" => Reply::redirect(&login),
        "/market/removelisting/1" => Reply::status(401),
        _ => Reply::status(403),
    });
    let client = client(&mock);
    let session = session();
    for err in [
        client.listings(&session).await.unwrap_err(),
        client.cancel(&session, "1").await.unwrap_err(),
        client.inventory(&session, APP).await.unwrap_err(),
    ] {
        assert!(matches!(err, SteamError::SessionInvalid), "{err:?}");
        assert_clean(&err);
    }
    assert!(!client.check_session(&session, APP).await.unwrap());
    // 登录页本身没有被请求。
    assert!(
        mock.requests()
            .iter()
            .all(|r| !r.path().starts_with("/login"))
    );
    let check = mock.requests().last().unwrap().clone();
    assert_eq!(check.param("count").as_deref(), Some("1"));
}

#[tokio::test]
async fn check_session_true_when_inventory_loads() {
    let mock = MockSteam::start().await;
    mock.handle(|_| Reply::json(&json!({"total_inventory_count": 0, "success": 1})));
    assert!(client(&mock).check_session(&session(), APP).await.unwrap());
}

#[tokio::test]
async fn offline_sends_nothing() {
    let mock = MockSteam::start().await;
    mock.handle(|_| Reply::json(&json!({"success": true})));
    let offline = Arc::new(AtomicBool::new(true));
    let probe = Arc::clone(&offline);
    let client = SteamClient::new(
        mock.config(),
        Arc::new(move || probe.load(Ordering::SeqCst)),
    )
    .unwrap();
    let session = session();
    assert!(client.is_offline());
    assert!(matches!(
        client.inventory(&session, APP).await,
        Err(SteamError::Offline)
    ));
    assert!(matches!(
        client.check_session(&session, APP).await,
        Err(SteamError::Offline)
    ));
    assert!(matches!(
        client.quote(APP, 23, "Alpha").await,
        Err(SteamError::Offline)
    ));
    assert!(matches!(
        client.sell(&session, APP, "2", "1", 1).await,
        Err(SteamError::Offline)
    ));
    assert!(matches!(
        client.listings(&session).await,
        Err(SteamError::Offline)
    ));
    assert!(matches!(
        client.cancel(&session, "1").await,
        Err(SteamError::Offline)
    ));
    assert_eq!(mock.connections(), 0);

    offline.store(false, Ordering::SeqCst);
    client.quote(APP, 23, "Alpha").await.unwrap();
    assert_eq!(mock.requests().len(), 1);
}

#[tokio::test]
async fn foreign_redirect_is_refused() {
    let mock = MockSteam::start().await;
    let evil = mock.url("evil.example", "/steal");
    let insecure = format!("http://steamcommunity.com:{}/x", mock.addr.port());
    mock.handle(move |req| match req.path() {
        "/market/priceoverview/" => Reply::redirect(&evil),
        "/market/mylistings" => Reply::redirect(&insecure),
        _ => Reply::json(&json!({"success": true})),
    });
    let client = client(&mock);
    let err = client.quote(APP, 23, "Alpha").await.unwrap_err();
    assert!(matches!(err, SteamError::Redirect), "{err:?}");
    assert!(!err.to_string().contains("evil.example"));
    let err = client.listings(&session()).await.unwrap_err();
    assert!(matches!(err, SteamError::Redirect), "{err:?}");
    assert_clean(&err);
    assert!(
        mock.requests()
            .iter()
            .all(|r| r.host == "steamcommunity.com")
    );
    assert_eq!(mock.requests().len(), 2);
}

#[tokio::test]
async fn same_host_redirects_are_followed_with_a_limit() {
    let mock = MockSteam::start().await;
    let hop = mock.url("steamcommunity.com", "/market/priceoverview/");
    let looping = mock.url("steamcommunity.com", "/loop");
    mock.handle(move |req| match req.path() {
        "/moved" => Reply::redirect(&hop),
        "/loop" => Reply::redirect(&looping),
        _ => match req.param("market_hash_name").as_deref() {
            Some("Moved") => Reply::redirect(&format!("{}?success=1", "/moved")),
            Some("Loop") => Reply::redirect("/loop"),
            _ => Reply::json(&json!({"success": true, "lowest_price": "$0.05"})),
        },
    });
    let client = client(&mock);
    let quote = client.quote(APP, 1, "Moved").await.unwrap();
    assert_eq!(quote.lowest_price, Some(5));
    assert!(matches!(
        client.quote(APP, 1, "Loop").await,
        Err(SteamError::Redirect)
    ));
}

#[tokio::test]
async fn rate_limit_backs_off_without_sending() {
    let mock = MockSteam::start().await;
    mock.handle(|_| Reply::status(429));
    let client = client(&mock);
    let err = client.quote(APP, 23, "Alpha").await.unwrap_err();
    assert!(
        matches!(err, SteamError::RateLimited { retry_after: 60 }),
        "{err:?}"
    );
    assert!(client.backoff_remaining().await.is_some());
    let err = client.inventory(&session(), APP).await.unwrap_err();
    assert!(matches!(err, SteamError::RateLimited { .. }));
    assert_eq!(mock.requests().len(), 1);
}

#[tokio::test]
async fn requests_are_spaced_by_min_interval() {
    let mock = MockSteam::start().await;
    mock.handle(|_| Reply::json(&json!({"success": true})));
    let mut config = mock.config();
    config.min_interval = Duration::from_millis(200);
    let client = SteamClient::new(config, Arc::new(|| false)).unwrap();
    let start = Instant::now();
    for _ in 0..3 {
        client.quote(APP, 23, "Alpha").await.unwrap();
    }
    assert!(start.elapsed() >= Duration::from_millis(400));
}

#[tokio::test]
async fn http_errors_do_not_leak_session() {
    let mock = MockSteam::start().await;
    mock.handle(|_| Reply::status(500));
    let client = client(&mock);
    let session = session();
    let errors = [
        client.inventory(&session, APP).await.unwrap_err(),
        client.listings(&session).await.unwrap_err(),
        client.sell(&session, APP, "2", "1", 5).await.unwrap_err(),
        client.cancel(&session, "1").await.unwrap_err(),
    ];
    for err in &errors {
        assert!(
            matches!(err, SteamError::Http { status: 500, .. }),
            "{err:?}"
        );
        assert_clean(err);
    }
    drop(mock);
    let err = client.listings(&session).await.unwrap_err();
    assert!(matches!(err, SteamError::Network { .. }), "{err:?}");
    assert_clean(&err);
}

#[test]
fn base_url_must_be_steamcommunity() {
    let mut config = deskrawl_steam::SteamConfig::official("0.0.0").unwrap();
    assert_eq!(config.base.as_str(), "https://steamcommunity.com/");
    assert_eq!(config.user_agent, "deskrawl_auto/0.0.0");
    assert_eq!(config.min_interval, Duration::from_secs(3));
    assert_eq!(config.backoff, Duration::from_secs(60));
    config.base = reqwest::Url::parse("https://store.steampowered.com/").unwrap();
    assert!(matches!(
        SteamClient::new(config, Arc::new(|| false)),
        Err(SteamError::InvalidInput(_))
    ));
}

#[tokio::test]
async fn wallet_info_parses_real_currency_and_rejects_bad_rates() {
    let mock = MockSteam::start().await;
    mock.handle(|req| match (req.method.as_str(), req.path()) {
        ("GET", "/market/") => Reply {
            status: 200,
            headers: vec![("Content-Type".to_owned(), "text/html; charset=utf-8".to_owned())],
            body: br#"<html><script>var g_rgWalletInfo = {"wallet_currency":1,"wallet_fee_percent":"0.05","wallet_publisher_fee_percent_default":"0.12","wallet_fee_minimum":"2","wallet_market_minimum":"1"};</script></html>"#.to_vec(),
        },
        _ => Reply::status(404),
    });
    let wallet = client(&mock).wallet_info(&session()).await.unwrap();
    assert_eq!(wallet.currency, 1);
    assert!((wallet.publisher_fee - 0.12).abs() < 1e-9);
    assert_eq!(wallet.min_fee, 2);
    assert!(wallet.policy_for_item(Some(0.08)).is_ok());
    assert!(wallet.policy_for_item(Some(0.9)).is_err());

    let bad = MockSteam::start().await;
    bad.handle(|_| Reply {
        status: 200,
        headers: vec![("Content-Type".to_owned(), "text/html; charset=utf-8".to_owned())],
        body: br#"<html><script>var g_rgWalletInfo = {"wallet_currency":1,"wallet_fee_percent":"0.9","wallet_publisher_fee_percent_default":"0.1"};</script></html>"#.to_vec(),
    });
    let err = client(&bad).wallet_info(&session()).await.unwrap_err();
    assert_clean(&err);
    assert!(matches!(
        err,
        SteamError::Parse {
            endpoint: "market_wallet",
            ..
        }
    ));
}
