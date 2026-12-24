//! 挂载到 `/api/v1/` 的调用方路由：安全检查、请求体规范化与统一错误格式。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use axum::Router;
use axum::body::Bytes;
use axum::http::StatusCode;
use axum::routing::{get, post};
use deskrawl_http::{error_response, json_value_response};
use serde_json::{Map, Value, json};
use support::TestServer;

fn api() -> Router {
    Router::new()
        .route(
            "/echo",
            post(|body: Bytes| async move {
                let value: Value = serde_json::from_slice(&body).unwrap();
                json_value_response(StatusCode::OK, &json!({ "received": value }))
            }),
        )
        .route(
            "/state",
            get(|| async { json_value_response(StatusCode::OK, &json!({ "mounted": true })) }),
        )
        .route(
            "/invalid",
            post(|| async {
                let mut extra = Map::new();
                extra.insert(
                    "errors".to_owned(),
                    json!([{ "path": "rules[0]", "message": "坏" }]),
                );
                error_response(StatusCode::BAD_REQUEST, "rule_invalid", "规则无效。", extra)
            }),
        )
        .route(
            "/plain",
            get(|| async { (StatusCode::UNPROCESSABLE_ENTITY, "纯文本错误") }),
        )
        .route(
            "/boom",
            get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "内部") }),
        )
        .route(
            "/ping",
            get(|| async { json_value_response(StatusCode::OK, &json!({ "shadowed": true })) }),
        )
}

#[test]
fn mounted_get_route_is_served_with_security_headers() {
    let server = TestServer::start_with_api(api());
    let response = server.send_authed("GET", "/api/v1/state", &[], None);
    assert_eq!(response.status, 200);
    assert_eq!(
        response.header("content-type"),
        Some("application/json; charset=utf-8")
    );
    assert_eq!(response.json(), json!({ "mounted": true }));
    response.assert_security_headers();
}

#[test]
fn mounted_routes_still_require_token_host_and_origin() {
    let server = TestServer::start_with_api(api());
    server
        .send("GET", "/api/v1/state", &[])
        .assert_error(403, "invalid_token");
    let token = server.token.clone();
    support::request(
        server.port,
        "GET",
        "/api/v1/state",
        &[("Host", "evil.example"), ("X-Assistant-Token", &token)],
        None,
    )
    .assert_error(403, "forbidden_host");
    server
        .send_authed(
            "POST",
            "/api/v1/echo",
            &[("Origin", "http://evil.example")],
            None,
        )
        .assert_error(403, "forbidden_origin");
}

#[test]
fn post_body_is_normalized_before_reaching_handler() {
    let server = TestServer::start_with_api(api());
    let empty = server.send_authed("POST", "/api/v1/echo", &[], None);
    assert_eq!(empty.status, 200);
    assert_eq!(empty.json(), json!({ "received": {} }));

    let object = server.send_authed("POST", "/api/v1/echo", &[], Some(br#"{"a":1}"#));
    assert_eq!(object.json(), json!({ "received": { "a": 1 } }));

    server
        .send_authed("POST", "/api/v1/echo", &[], Some(b"[1,2]"))
        .assert_error(400, "invalid_request");
}

#[test]
fn unknown_paths_and_methods_become_uniform_errors() {
    let server = TestServer::start_with_api(api());
    server
        .send_authed("GET", "/api/v1/missing", &[], None)
        .assert_error(404, "not_found");
    let wrong = server.send_authed("POST", "/api/v1/state", &[], None);
    wrong.assert_error(405, "method_not_allowed");
    let allow = wrong.header("allow").expect("405 应带 Allow");
    assert!(allow.contains("GET"), "Allow: {allow}");
    server
        .send_authed("GET", "/not-api", &[], None)
        .assert_error(404, "not_found");
}

#[test]
fn non_json_handler_errors_are_rewritten() {
    let server = TestServer::start_with_api(api());
    server
        .send_authed("GET", "/api/v1/plain", &[], None)
        .assert_error(400, "invalid_request");
    server
        .send_authed("GET", "/api/v1/boom", &[], None)
        .assert_error(500, "internal");
}

#[test]
fn handler_errors_keep_extra_fields() {
    let server = TestServer::start_with_api(api());
    let response = server.send_authed("POST", "/api/v1/invalid", &[], None);
    response.assert_error(400, "rule_invalid");
    assert_eq!(
        response.json()["errors"],
        json!([{ "path": "rules[0]", "message": "坏" }])
    );
}

#[test]
fn builtin_routes_take_precedence() {
    let server = TestServer::start_with_api(api());
    let ping = server.send("GET", "/api/v1/ping", &[]);
    assert_eq!(ping.status, 200);
    assert_eq!(ping.json()["app"], "deskrawl_auto");
    assert!(ping.json().get("shadowed").is_none());
}

#[test]
fn shutdown_handle_reports_trigger() {
    let mut server = TestServer::start_with_api(api());
    let handle = server.shutdown_handle();
    assert!(!handle.is_triggered());
    let waiter = std::thread::spawn({
        let handle = handle.clone();
        move || {
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(handle.triggered());
        }
    });
    let response = server.send_authed("POST", "/api/v1/shutdown", &[], None);
    assert_eq!(response.status, 200);
    waiter.join().unwrap();
    assert!(handle.is_triggered());
    assert!(
        server
            .wait_stopped(std::time::Duration::from_secs(10))
            .is_some()
    );
}
