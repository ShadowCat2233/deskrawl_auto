//! `docs/api.md` 第 7、8 节：shutdown 流程、外部退出句柄与单实例探测。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use deskrawl_http::{PingInfo, Server, ServerConfig, probe};
use support::{TestServer, VERSION};

const STOP_TIMEOUT: Duration = Duration::from_secs(10);

#[test]
fn shutdown_with_token_returns_ok_then_stops() {
    let mut server = TestServer::start();
    let r = server.send_authed("POST", "/api/v1/shutdown", &[], None);
    assert_eq!(r.status, 200);
    assert_eq!(
        r.header("content-type"),
        Some("application/json; charset=utf-8")
    );
    assert_eq!(r.body, br#"{"ok":true}"#);
    r.assert_security_headers();
    let result = server
        .wait_stopped(STOP_TIMEOUT)
        .expect("serve() 应在 shutdown 后返回");
    assert!(result.is_ok());
    assert!(probe(server.port).is_none());
}

#[test]
fn shutdown_accepts_object_body_and_allowed_origin() {
    let mut server = TestServer::start();
    let origin = format!("http://127.0.0.1:{}", server.port);
    let r = server.send_authed(
        "POST",
        "/api/v1/shutdown",
        &[("Origin", &origin)],
        Some(b"{}"),
    );
    assert_eq!(r.status, 200);
    assert!(server.wait_stopped(STOP_TIMEOUT).is_some());
}

#[test]
fn rejected_shutdown_keeps_serving() {
    let mut server = TestServer::start();
    server
        .send("POST", "/api/v1/shutdown", &[])
        .assert_error(403, "invalid_token");
    let r = server.send_authed("POST", "/api/v1/shutdown", &[], Some(b"[]"));
    r.assert_error(400, "invalid_request");
    assert!(server.wait_stopped(Duration::from_millis(300)).is_none());
    assert!(probe(server.port).is_some());
}

#[test]
fn external_shutdown_handle_stops_serve() {
    let mut server = TestServer::start();
    assert!(probe(server.port).is_some());
    let handle = server.shutdown_handle();
    handle.trigger();
    handle.clone().trigger();
    assert!(server.wait_stopped(STOP_TIMEOUT).unwrap().is_ok());
}

#[test]
fn trigger_before_serve_returns_immediately() {
    let bound = Server::bind(ServerConfig {
        port: 0,
        version: VERSION.to_owned(),
    })
    .unwrap();
    bound.shutdown_handle().trigger();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let started = Instant::now();
    runtime.block_on(bound.serve()).unwrap();
    assert!(started.elapsed() < STOP_TIMEOUT);
}

#[test]
fn bind_conflict_is_reported() {
    let server = TestServer::start();
    let err = Server::bind(ServerConfig {
        port: server.port,
        version: VERSION.to_owned(),
    })
    .unwrap_err();
    assert!(matches!(err, deskrawl_http::HttpError::Bind { port, .. } if port == server.port));
}

#[test]
fn probe_finds_running_instance() {
    let server = TestServer::start();
    let info = probe(server.port).expect("应探测到正在运行的实例");
    assert_eq!(
        info,
        PingInfo {
            app: "deskrawl_auto".to_owned(),
            api: 1,
            version: VERSION.to_owned(),
            pid: std::process::id(),
        }
    );
}

#[test]
fn probe_returns_none_for_closed_port() {
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let started = Instant::now();
    assert!(probe(port).is_none());
    assert!(started.elapsed() < Duration::from_secs(3));
}

/// 在临时端口上用给定原始响应应答一次请求，返回端口。
fn fake_server(response: &'static [u8], delay: Duration) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            std::thread::sleep(delay);
            let _ = stream.write_all(response);
            std::thread::sleep(Duration::from_millis(200));
        }
    });
    port
}

#[test]
fn probe_rejects_other_apps_and_bad_responses() {
    let cases: [&'static [u8]; 4] = [
        b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\nConnection: close\r\n\r\n{\"app\":\"other\",\"api\":1,\"version\":\"1\",\"pid\":1234}",
        b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n[]",
        b"garbage without http\r\n\r\n",
    ];
    for response in cases {
        let port = fake_server(response, Duration::ZERO);
        assert!(
            probe(port).is_none(),
            "{:?}",
            String::from_utf8_lossy(response)
        );
    }
}

#[test]
fn probe_accepts_chunked_matching_response() {
    let port = fake_server(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\
          14\r\n{\"app\":\"deskrawl_aut\r\n\
          24\r\no\",\"api\":1,\"version\":\"7\",\"pid\":99}  \r\n0\r\n\r\n",
        Duration::ZERO,
    );
    let info = probe(port).expect("分块响应应被接受");
    assert_eq!(info.version, "7");
    assert_eq!(info.pid, 99);
}

#[test]
fn probe_times_out_after_one_second() {
    let port = fake_server(
        b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n",
        Duration::from_secs(3),
    );
    let started = Instant::now();
    assert!(probe(port).is_none());
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_millis(2500), "耗时 {elapsed:?}");
}
