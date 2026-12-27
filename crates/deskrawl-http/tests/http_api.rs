//! `docs/api.md` 第 1–6、8 节的端到端覆盖：真实监听端口，原始 TCP 发送 HTTP/1.1 请求。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::Write;

use serde_json::Value;
use support::{LIMIT, TestServer, VERSION, connect, read_response, request};

// ---- §1 监听 ----

#[test]
fn binds_loopback_only_with_actual_port() {
    let server = TestServer::start();
    assert_ne!(server.port, 0);
    // 配置端口为 0 时，Host 校验必须使用实际端口而非 0。
    let r = request(
        server.port,
        "GET",
        "/api/v1/ping",
        &[("Host", "127.0.0.1:0")],
        None,
    );
    r.assert_error(403, "forbidden_host");
}

// ---- §3 第 1 条：Host ----

#[test]
fn missing_host_is_forbidden() {
    let server = TestServer::start();
    let r = request(server.port, "GET", "/api/v1/ping", &[], None);
    r.assert_error(403, "forbidden_host");
}

#[test]
fn wrong_host_is_forbidden() {
    let server = TestServer::start();
    let port = server.port;
    let variants = [
        format!("localhost:{port}"),
        "127.0.0.1".to_owned(),
        format!("127.0.0.1:{}", port.wrapping_add(1)),
        format!("[::1]:{port}"),
        format!("127.0.0.1:0{port}"),
        format!("127.000.000.001:{port}"),
        format!("LOCALHOST:{port}"),
    ];
    for host in &variants {
        for path in ["/", "/api/v1/ping", "/assets/app.js", "/nope"] {
            let r = request(port, "GET", path, &[("Host", host)], None);
            r.assert_error(403, "forbidden_host");
        }
    }
}

#[test]
fn duplicate_host_is_forbidden() {
    let server = TestServer::start();
    let host = server.host();
    let r = request(
        server.port,
        "GET",
        "/api/v1/ping",
        &[("Host", &host), ("Host", &host)],
        None,
    );
    r.assert_error(403, "forbidden_host");
}

#[test]
fn head_is_host_checked_like_get() {
    let server = TestServer::start();
    let r = request(server.port, "HEAD", "/", &[("Host", "localhost")], None);
    assert_eq!(r.status, 403);
    r.assert_security_headers();
    let ok = server.send("HEAD", "/", &[]);
    assert_eq!(ok.status, 200);
    ok.assert_security_headers();
}

#[test]
fn host_check_precedes_everything() {
    let server = TestServer::start();
    let r = request(
        server.port,
        "POST",
        "/api/v1/shutdown",
        &[("Host", "evil.example"), ("Origin", "http://evil.example")],
        Some(b"[]"),
    );
    r.assert_error(403, "forbidden_host");
}

// ---- §3 第 2 条：Origin ----

#[test]
fn post_with_bad_origin_is_forbidden() {
    let server = TestServer::start();
    let port = server.port;
    let variants = [
        "http://evil.example".to_owned(),
        format!("http://localhost:{port}"),
        format!("https://127.0.0.1:{port}"),
        format!("http://127.0.0.1:{port}/"),
        format!("http://127.0.0.1:{}", port.wrapping_add(1)),
        "http://127.0.0.1/".to_owned(),
        "NULL".to_owned(),
        String::new(),
    ];
    for origin in &variants {
        let r = server.send_authed(
            "POST",
            "/api/v1/unknown",
            &[("Origin", origin)],
            Some(b"{}"),
        );
        r.assert_error(403, "forbidden_origin");
        let r = server.send("POST", "/", &[("Origin", origin)]);
        r.assert_error(403, "forbidden_origin");
    }
}

#[test]
fn origin_check_precedes_token_check() {
    let server = TestServer::start();
    let r = server.send(
        "POST",
        "/api/v1/shutdown",
        &[("Origin", "http://evil.example")],
    );
    r.assert_error(403, "forbidden_origin");
}

#[test]
fn accepted_origins_and_missing_origin_pass() {
    let server = TestServer::start();
    let with_port = format!("http://127.0.0.1:{}", server.port);
    for origin in [Some(with_port.as_str()), None] {
        let headers: Vec<(&str, &str)> = origin.map(|o| ("Origin", o)).into_iter().collect();
        let r = server.send_authed("POST", "/api/v1/unknown", &headers, Some(b"{}"));
        r.assert_error(404, "not_found");
    }
    for rejected in ["http://127.0.0.1", "null"] {
        let r = server.send_authed(
            "POST",
            "/api/v1/unknown",
            &[("Origin", rejected)],
            Some(b"{}"),
        );
        r.assert_error(403, "forbidden_origin");
    }
}

#[test]
fn get_ignores_origin() {
    let server = TestServer::start();
    let r = server.send("GET", "/api/v1/ping", &[("Origin", "http://evil.example")]);
    assert_eq!(r.status, 200);
}

// ---- §3 第 3 条：令牌 ----

#[test]
fn missing_or_wrong_token_is_rejected() {
    let server = TestServer::start();
    let upper = server.token.to_uppercase();
    let short = &server.token[..63];
    let longer = format!("{}0", server.token);
    let wrong = "0".repeat(64);
    let cases: Vec<Vec<(&str, &str)>> = vec![
        vec![],
        vec![("X-Assistant-Token", "")],
        vec![("X-Assistant-Token", &upper)],
        vec![("X-Assistant-Token", short)],
        vec![("X-Assistant-Token", &longer)],
        vec![("X-Assistant-Token", &wrong)],
        vec![
            ("X-Assistant-Token", &server.token),
            ("X-Assistant-Token", &server.token),
        ],
    ];
    for headers in &cases {
        let r = server.send_body("POST", "/api/v1/shutdown", headers, Some(b"{}"));
        r.assert_error(403, "invalid_token");
        assert_eq!(
            r.json()["error"]["message"],
            "会话已失效，请重新打开助手页面。"
        );
    }
    // 服务仍在运行：上面的请求都没有触发退出。
    assert_eq!(server.send("GET", "/api/v1/ping", &[]).status, 200);
}

#[test]
fn ping_needs_no_token_but_other_api_gets_do() {
    let server = TestServer::start();
    assert_eq!(server.send("GET", "/api/v1/ping", &[]).status, 200);
    assert_eq!(server.send("HEAD", "/api/v1/ping", &[]).status, 200);
    for path in [
        "/api/v1/state",
        "/api/v1/ping/",
        "/api/v1/ping?x=1/../",
        "/api/v1/",
    ] {
        let r = server.send("GET", path, &[]);
        if path.starts_with("/api/v1/ping?") {
            assert_eq!(r.status, 200, "查询串不改变路径");
            continue;
        }
        r.assert_error(403, "invalid_token");
        let r = server.send_authed("GET", path, &[], None);
        r.assert_error(404, "not_found");
    }
}

#[test]
fn token_check_precedes_body_checks() {
    let server = TestServer::start();
    let big = (LIMIT + 1).to_string();
    let r = request(
        server.port,
        "POST",
        "/api/v1/shutdown",
        &[("Host", &server.host()), ("Content-Length", &big)],
        None,
    );
    r.assert_error(403, "invalid_token");
    let r = server.send_body("POST", "/api/v1/shutdown", &[], Some(b"[]"));
    r.assert_error(403, "invalid_token");
}

#[test]
fn error_body_is_exact() {
    let server = TestServer::start();
    let r = server.send("POST", "/api/v1/shutdown", &[]);
    let expected: Value = serde_json::from_str(
        r#"{"error":{"code":"invalid_token","message":"会话已失效，请重新打开助手页面。"},"session_expired":true}"#,
    )
    .unwrap();
    assert_eq!(r.json(), expected);
    let r = server.send("GET", "/nope", &[]);
    let expected: Value =
        serde_json::from_str(r#"{"error":{"code":"not_found","message":"资源不存在。"}}"#).unwrap();
    assert_eq!(r.json(), expected);
}

// ---- §3 第 4 条：请求体大小 ----

#[test]
fn declared_length_over_limit_is_rejected() {
    let server = TestServer::start();
    let big = (LIMIT + 1).to_string();
    for (path, authed) in [
        ("/api/v1/unknown", true),
        ("/", false),
        ("/api/v1/ping", false),
    ] {
        let host = server.host();
        let mut headers = vec![("Host", host.as_str()), ("Content-Length", big.as_str())];
        let token = server.token.clone();
        if authed {
            headers.push(("X-Assistant-Token", token.as_str()));
        }
        let method = if path == "/api/v1/ping" {
            "GET"
        } else {
            "POST"
        };
        let r = request(server.port, method, path, &headers, None);
        r.assert_error(413, "payload_too_large");
    }
}

#[test]
fn body_exactly_at_limit_is_accepted() {
    let server = TestServer::start();
    let padding = "x".repeat(LIMIT - 8);
    let body = format!(r#"{{"a":"{padding}"}}"#);
    assert_eq!(body.len(), LIMIT);
    let r = server.send_authed("POST", "/api/v1/unknown", &[], Some(body.as_bytes()));
    r.assert_error(404, "not_found");
}

fn send_chunked(server: &TestServer, path: &str, total: usize, authed: bool) -> support::Response {
    let mut stream = connect(server.port);
    let mut head = format!(
        "POST {path} HTTP/1.1\r\nHost: {}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n",
        server.host()
    );
    if authed {
        head.push_str(&format!("X-Assistant-Token: {}\r\n", server.token));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    let chunk = vec![b' '; 64 * 1024];
    let mut sent = 0;
    while sent < total {
        let n = chunk.len().min(total - sent);
        stream.write_all(format!("{n:x}\r\n").as_bytes()).unwrap();
        stream.write_all(&chunk[..n]).unwrap();
        stream.write_all(b"\r\n").unwrap();
        sent += n;
    }
    stream.write_all(b"0\r\n\r\n").unwrap();
    read_response(&mut stream, false)
}

#[test]
fn chunked_body_over_limit_is_rejected() {
    let server = TestServer::start();
    let r = send_chunked(&server, "/api/v1/unknown", LIMIT + 1, true);
    r.assert_error(413, "payload_too_large");
    let r = send_chunked(&server, "/", LIMIT + 1, false);
    r.assert_error(413, "payload_too_large");
    let r = send_chunked(&server, "/api/v1/unknown", 3 * LIMIT, true);
    r.assert_error(413, "payload_too_large");
}

#[test]
fn chunked_body_within_limit_reaches_json_check() {
    let server = TestServer::start();
    // 全是空白的请求体不是 JSON 对象，说明大小检查已通过、进入第 5 条。
    let r = send_chunked(&server, "/api/v1/unknown", LIMIT, true);
    r.assert_error(400, "invalid_request");
}

// ---- §3 第 5 条：JSON 对象 ----

#[test]
fn api_post_body_must_be_json_object() {
    let server = TestServer::start();
    let bad: [&[u8]; 9] = [
        b"[]",
        b"1",
        b"\"text\"",
        b"null",
        b"true",
        b"{",
        b"not json",
        b"{\"a\":\"\xff\xfe\"}",
        b"{} {}",
    ];
    for body in bad {
        let r = server.send_authed("POST", "/api/v1/unknown", &[], Some(body));
        r.assert_error(400, "invalid_request");
    }
}

#[test]
fn api_post_empty_or_object_body_passes() {
    let server = TestServer::start();
    for body in [
        None,
        Some(&b""[..]),
        Some(b"{}"),
        Some(b" { \"k\": [1, 2] } "),
    ] {
        let r = server.send_authed("POST", "/api/v1/unknown", &[], body);
        r.assert_error(404, "not_found");
    }
}

#[test]
fn json_rule_only_applies_to_api_posts() {
    let server = TestServer::start();
    let r = server.send_body("POST", "/", &[], Some(b"[]"));
    r.assert_error(405, "method_not_allowed");
}

// ---- §4 通用响应头 ----

#[test]
fn security_headers_on_every_response() {
    let server = TestServer::start();
    let responses = vec![
        server.send("GET", "/", &[]),
        server.send("HEAD", "/", &[]),
        server.send("GET", "/assets/app.js", &[]),
        server.send("GET", "/assets/app.css", &[]),
        server.send("GET", "/api/v1/ping", &[]),
        server.send("GET", "/nope", &[]),
        server.send("GET", "/assets/../index.html", &[]),
        server.send("POST", "/", &[]),
        server.send("POST", "/api/v1/shutdown", &[]),
        server.send("POST", "/", &[("Origin", "http://evil.example")]),
        server.send_authed("POST", "/api/v1/unknown", &[], Some(b"[]")),
        request(server.port, "GET", "/", &[("Host", "localhost")], None),
        request(
            server.port,
            "POST",
            "/",
            &[("Host", &server.host()), ("Content-Length", "2000000")],
            None,
        ),
    ];
    let mut statuses: Vec<u16> = responses.iter().map(|r| r.status).collect();
    for r in &responses {
        r.assert_security_headers();
    }
    statuses.sort_unstable();
    statuses.dedup();
    assert_eq!(statuses, vec![200, 400, 403, 404, 405, 413]);
}

// ---- §6 静态资源 ----

#[test]
fn index_has_token_and_version() {
    let server = TestServer::start();
    let r = server.send("GET", "/", &[]);
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-type"), Some("text/html; charset=utf-8"));
    let html = r.text();
    assert!(html.contains(&format!(
        r#"<meta name="assistant-token" content="{}">"#,
        server.token
    )));
    assert!(html.contains(VERSION));
    assert!(!html.contains("{{ASSISTANT_TOKEN}}"));
    assert!(!html.contains("{{APP_VERSION}}"));
    assert_eq!(server.token.len(), 64);
    assert!(
        server
            .token
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    );
}

#[test]
fn index_has_no_inline_script_or_style() {
    let server = TestServer::start();
    let html = server.send("GET", "/", &[]).text();
    assert!(!html.contains("<style"));
    assert!(!html.contains("style="));
    for (idx, _) in html.match_indices("<script") {
        let tag_end = html[idx..].find('>').unwrap() + idx;
        assert!(html[idx..tag_end].contains("src="), "存在内联脚本");
    }
    assert!(!html.contains("http://") && !html.contains("https://"));
}

#[test]
fn allowed_assets_are_served_with_types() {
    let server = TestServer::start();
    let js = server.send("GET", "/assets/app.js", &[]);
    assert_eq!(js.status, 200);
    assert_eq!(
        js.header("content-type"),
        Some("text/javascript; charset=utf-8")
    );
    assert!(js.text().contains("from \"./api.js\""));
    let css = server.send("GET", "/assets/app.css", &[]);
    assert_eq!(css.status, 200);
    assert_eq!(css.header("content-type"), Some("text/css; charset=utf-8"));
    let icon = server.send("GET", "/assets/favicon.svg", &[]);
    assert_eq!(icon.status, 200);
    assert_eq!(icon.header("content-type"), Some("image/svg+xml"));
}

#[test]
fn scripts_avoid_html_injection_and_eval() {
    let server = TestServer::start();
    for name in [
        "app.js",
        "api.js",
        "dom.js",
        "logic.js",
        "view-inventory.js",
        "view-rules.js",
        "view-combos.js",
        "combos-logic.js",
        "view-adapt.js",
        "view-logs.js",
        "view-settings.js",
        "view-receipts.js",
        "view-managed.js",
        "view-m14.js",
        "m14-logic.js",
        "view-m16.js",
        "m16-logic.js",
        "managed.js",
        "writes.js",
    ] {
        let response = server.send("GET", &format!("/assets/{name}"), &[]);
        assert_eq!(response.status, 200, "{name}");
        let text = response.text();
        for banned in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "eval(",
            "new Function",
        ] {
            assert!(!text.contains(banned), "{name} 含有 {banned}");
        }
    }
}

#[test]
fn rejected_asset_names_are_not_found() {
    let server = TestServer::start();
    let paths = [
        "/assets/",
        "/assets",
        "/assets/missing.js",
        "/assets/index.html",
        "/assets/app.js.map",
        "/assets/APP.JS",
        "/assets/../index.html",
        "/assets/..%2findex.html",
        "/assets/%2e%2e/index.html",
        "/assets/%2E%2E%2Findex.html",
        "/assets/%2e%2e%5capp.js",
        "/assets/..%5Capp.js",
        "/assets/sub/app.js",
        "/assets/./app.js",
        "/assets/%61pp.js",
        "/assets//app.js",
        "/index.html",
        "/web/index.html",
        "/assets/app.js/",
    ];
    for path in paths {
        let r = server.send("GET", path, &[]);
        r.assert_error(404, "not_found");
    }
}

#[test]
fn raw_backslash_in_asset_path_is_not_served() {
    let server = TestServer::start();
    for path in ["/assets/..\\index.html", "/assets/sub\\app.js"] {
        server.send("GET", path, &[]).assert_error(404, "not_found");
    }
}

// ---- §8 路由、404、405 ----

#[test]
fn ping_payload() {
    let server = TestServer::start();
    let r = server.send("GET", "/api/v1/ping", &[]);
    assert_eq!(r.status, 200);
    assert_eq!(
        r.header("content-type"),
        Some("application/json; charset=utf-8")
    );
    let value = r.json();
    assert_eq!(value["app"], "deskrawl_auto");
    assert_eq!(value["api"], 1);
    assert_eq!(value["version"], VERSION);
    assert_eq!(value["pid"], std::process::id());
    assert_eq!(value.as_object().unwrap().len(), 4);
}

#[test]
fn unknown_paths_are_not_found() {
    let server = TestServer::start();
    for path in ["/nope", "/api", "/api/v1", "/api/v2/ping", "/API/v1/ping"] {
        server.send("GET", path, &[]).assert_error(404, "not_found");
    }
    for method in ["GET", "POST", "PUT", "DELETE"] {
        let r = server.send_authed(method, "/api/v1/does-not-exist", &[], None);
        r.assert_error(404, "not_found");
    }
}

#[test]
fn wrong_method_on_known_path() {
    let server = TestServer::start();
    let r = server.send("POST", "/", &[]);
    r.assert_error(405, "method_not_allowed");
    assert_eq!(r.header("allow"), Some("GET, HEAD"));
    server
        .send("PUT", "/assets/app.css", &[])
        .assert_error(405, "method_not_allowed");
    server
        .send("DELETE", "/", &[])
        .assert_error(405, "method_not_allowed");

    let r = server.send_authed("POST", "/api/v1/ping", &[], None);
    r.assert_error(405, "method_not_allowed");
    let r = server.send_authed("GET", "/api/v1/shutdown", &[], None);
    r.assert_error(405, "method_not_allowed");
    assert_eq!(r.header("allow"), Some("POST"));
    // 已存在路径用错方法仍先经过令牌检查。
    server
        .send("DELETE", "/api/v1/ping", &[])
        .assert_error(403, "invalid_token");
    server
        .send("GET", "/api/v1/shutdown", &[])
        .assert_error(403, "invalid_token");
    // 用错方法不会触发退出。
    assert_eq!(server.send("GET", "/api/v1/ping", &[]).status, 200);
}
