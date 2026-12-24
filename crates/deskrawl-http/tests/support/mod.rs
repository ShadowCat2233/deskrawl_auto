#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, dead_code)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use deskrawl_http::{HttpError, Server, ServerConfig, ShutdownHandle};
use serde_json::Value;

pub const VERSION: &str = "1.2.3-test";
pub const LIMIT: usize = 1_048_576;

pub const SECURITY_HEADERS: [(&str, &str); 5] = [
    (
        "content-security-policy",
        "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
         connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
    ),
    ("x-content-type-options", "nosniff"),
    ("cache-control", "no-store"),
    ("referrer-policy", "no-referrer"),
    ("x-frame-options", "DENY"),
];

pub struct TestServer {
    pub port: u16,
    pub token: String,
    handle: ShutdownHandle,
    thread: Option<JoinHandle<Result<(), HttpError>>>,
}

impl TestServer {
    pub fn start() -> Self {
        Self::start_inner(None)
    }

    pub fn start_with_api(api: axum::Router) -> Self {
        Self::start_inner(Some(api))
    }

    fn start_inner(api: Option<axum::Router>) -> Self {
        let mut bound = Server::bind(ServerConfig {
            port: 0,
            version: VERSION.to_owned(),
        })
        .expect("绑定端口 0");
        if let Some(api) = api {
            bound = bound.with_api(api);
        }
        let port = bound.local_port();
        let token = bound.token().to_owned();
        let handle = bound.shutdown_handle();
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("创建运行时");
            runtime.block_on(bound.serve())
        });
        Self {
            port,
            token,
            handle,
            thread: Some(thread),
        }
    }

    pub fn host(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    pub fn shutdown_handle(&self) -> ShutdownHandle {
        self.handle.clone()
    }

    /// 等待 `serve()` 返回；超时返回 `None`。
    pub fn wait_stopped(&mut self, timeout: Duration) -> Option<Result<(), HttpError>> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.thread.as_ref().is_some_and(|t| t.is_finished()) {
                let thread = self.thread.take().unwrap();
                return Some(thread.join().expect("服务线程不应 panic"));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    /// 发送带正确 Host 的请求。
    pub fn send(&self, method: &str, path: &str, headers: &[(&str, &str)]) -> Response {
        self.send_body(method, path, headers, None)
    }

    pub fn send_body(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Response {
        let host = self.host();
        let mut all = vec![("Host", host.as_str())];
        all.extend_from_slice(headers);
        request(self.port, method, path, &all, body)
    }

    /// 发送带正确 Host 与令牌的请求。
    pub fn send_authed(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Response {
        let token = self.token.clone();
        let mut all = vec![("X-Assistant-Token", token.as_str())];
        all.extend_from_slice(headers);
        self.send_body(method, path, &all, body)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.trigger();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("响应体不是 JSON：{e}；{:?}", self.text()))
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn assert_security_headers(&self) {
        for (name, value) in SECURITY_HEADERS {
            assert_eq!(
                self.header(name),
                Some(value),
                "状态 {} 的响应缺少或错误的 {name}",
                self.status
            );
        }
    }

    pub fn assert_error(&self, status: u16, code: &str) {
        assert_eq!(self.status, status, "body: {}", self.text());
        assert_eq!(
            self.header("content-type"),
            Some("application/json; charset=utf-8")
        );
        let value = self.json();
        assert_eq!(value["error"]["code"], code);
        assert!(value["error"]["message"].is_string());
        if code == "invalid_token" {
            assert_eq!(value["session_expired"], Value::Bool(true));
        } else {
            assert!(value.get("session_expired").is_none());
        }
        self.assert_security_headers();
    }
}

pub fn connect(port: u16) -> TcpStream {
    let stream = TcpStream::connect(("127.0.0.1", port)).expect("连接测试服务");
    stream
        .set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    stream
}

/// 按给定请求头原样发送请求（不自动补 Host），附加 `Connection: close`。
pub fn request(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Response {
    let mut head = format!("{method} {path} HTTP/1.1\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        let has_length = headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("content-length"));
        if !has_length {
            head.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
    }
    head.push_str("Connection: close\r\n\r\n");
    let mut raw = head.into_bytes();
    if let Some(body) = body {
        raw.extend_from_slice(body);
    }
    let mut stream = connect(port);
    stream.write_all(&raw).unwrap();
    read_response(&mut stream, method == "HEAD")
}

pub fn read_response(stream: &mut TcpStream, head_only: bool) -> Response {
    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    let header_end = loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        let n = stream.read(&mut buf).expect("读取响应头");
        assert!(
            n > 0,
            "连接在响应头之前关闭：{:?}",
            String::from_utf8_lossy(&raw)
        );
        raw.extend_from_slice(&buf[..n]);
    };
    let head = String::from_utf8(raw[..header_end].to_vec()).unwrap();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap();
    let status: u16 = status_line.split(' ').nth(1).unwrap().parse().unwrap();
    let headers: Vec<(String, String)> = lines
        .map(|line| {
            let (n, v) = line.split_once(':').unwrap();
            (n.trim().to_owned(), v.trim().to_owned())
        })
        .collect();
    let mut body = raw[header_end + 4..].to_vec();
    let find = |name: &str| {
        headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
    };
    if head_only {
        return Response {
            status,
            headers,
            body: Vec::new(),
        };
    }
    if let Some(len) = find("content-length") {
        let len: usize = len.parse().unwrap();
        while body.len() < len {
            let n = stream.read(&mut buf).expect("读取响应体");
            assert!(n > 0, "响应体不完整");
            body.extend_from_slice(&buf[..n]);
        }
        body.truncate(len);
    } else {
        assert!(
            find("transfer-encoding").is_none(),
            "测试客户端未实现分块响应解码"
        );
        loop {
            let n = stream.read(&mut buf).expect("读取响应体");
            if n == 0 {
                break;
            }
            body.extend_from_slice(&buf[..n]);
        }
    }
    Response {
        status,
        headers,
        body,
    }
}
