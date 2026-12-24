use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::APP_ID;

const PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const MAX_RESPONSE_BYTES: usize = 64 * 1024;

/// `GET /api/v1/ping` 的响应内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PingInfo {
    /// 应用标识，正常实例固定为 [`APP_ID`](crate::APP_ID)。
    pub app: String,
    /// API 主版本号。
    pub api: u32,
    /// 实例的版本号。
    pub version: String,
    /// 实例的进程号。
    pub pid: u32,
}

/// 探测 `127.0.0.1:{port}` 上是否已有 deskrawl_auto 实例。
///
/// 直接建立 TCP 连接（不经过任何系统代理），总超时 1 秒。只有响应为 200
/// 且 JSON 中 `app == "deskrawl_auto"` 时返回 `Some`；任何网络错误、超时、
/// 非 200 或 JSON 不符都返回 `None`。此函数会阻塞当前线程。
pub fn probe(port: u16) -> Option<PingInfo> {
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let raw = fetch_ping(port, deadline)?;
    let body = parse_response(&raw)?;
    let info: PingInfo = serde_json::from_slice(&body).ok()?;
    (info.app == APP_ID).then_some(info)
}

fn remaining(deadline: Instant) -> Option<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
}

fn fetch_ping(port: u16, deadline: Instant) -> Option<Vec<u8>> {
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&addr, remaining(deadline)?).ok()?;
    stream.set_write_timeout(Some(remaining(deadline)?)).ok()?;
    let request = format!(
        "GET /api/v1/ping HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
         Accept: application/json\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).ok()?;

    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        stream.set_read_timeout(Some(remaining(deadline)?)).ok()?;
        match stream.read(&mut chunk) {
            Ok(0) => return Some(raw),
            Ok(n) => {
                raw.extend_from_slice(&chunk[..n]);
                if raw.len() > MAX_RESPONSE_BYTES {
                    return None;
                }
                if response_complete(&raw) {
                    return Some(raw);
                }
            }
            Err(_) => return None,
        }
    }
}

struct Head<'a> {
    status: u16,
    chunked: bool,
    content_length: Option<usize>,
    body: &'a [u8],
}

fn split_head(raw: &[u8]) -> Option<Head<'_>> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&raw[..end]).ok()?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next()?;
    let mut fields = status_line.split(' ');
    let version = fields.next()?;
    if !version.starts_with("HTTP/1.") {
        return None;
    }
    let status = fields.next()?.parse().ok()?;
    let mut chunked = false;
    let mut content_length = None;
    for line in lines {
        let (name, value) = line.split_once(':')?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") {
            chunked = value
                .split(',')
                .any(|coding| coding.trim().eq_ignore_ascii_case("chunked"));
        } else if name.eq_ignore_ascii_case("content-length") {
            content_length = Some(value.parse().ok()?);
        }
    }
    Some(Head {
        status,
        chunked,
        content_length,
        body: &raw[end + 4..],
    })
}

fn response_complete(raw: &[u8]) -> bool {
    match split_head(raw) {
        Some(head) if head.chunked => decode_chunked(head.body).is_some(),
        Some(Head {
            content_length: Some(len),
            body,
            ..
        }) => body.len() >= len,
        _ => false,
    }
}

/// 解析完整的 HTTP/1.x 响应，只在状态码为 200 时返回响应体。
fn parse_response(raw: &[u8]) -> Option<Vec<u8>> {
    let head = split_head(raw)?;
    if head.status != 200 {
        return None;
    }
    if head.chunked {
        decode_chunked(head.body)
    } else if let Some(len) = head.content_length {
        head.body.get(..len).map(<[u8]>::to_vec)
    } else {
        Some(head.body.to_vec())
    }
}

fn decode_chunked(mut input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = input.windows(2).position(|w| w == b"\r\n")?;
        let size_line = std::str::from_utf8(&input[..line_end]).ok()?;
        let size_text = size_line.split(';').next()?.trim();
        let size = usize::from_str_radix(size_text, 16).ok()?;
        input = &input[line_end + 2..];
        if size == 0 {
            return Some(out);
        }
        let data = input.get(..size)?;
        out.extend_from_slice(data);
        if input.get(size..size + 2)? != b"\r\n" {
            return None;
        }
        input = &input[size + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: &str = r#"{"app":"deskrawl_auto","api":1,"version":"0.1.0","pid":42}"#;

    #[test]
    fn parses_content_length_response() {
        let raw = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{BODY}",
            BODY.len()
        );
        assert!(response_complete(raw.as_bytes()));
        assert_eq!(parse_response(raw.as_bytes()).unwrap(), BODY.as_bytes());
    }

    #[test]
    fn parses_chunked_response() {
        let (a, b) = BODY.split_at(10);
        let raw = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{a}\r\n{:x};ext=1\r\n{b}\r\n0\r\n\r\n",
            a.len(),
            b.len()
        );
        assert!(response_complete(raw.as_bytes()));
        assert_eq!(parse_response(raw.as_bytes()).unwrap(), BODY.as_bytes());
    }

    #[test]
    fn incomplete_responses_are_not_complete() {
        assert!(!response_complete(
            b"HTTP/1.1 200 OK\r\ncontent-length: 10\r\n\r\nabc"
        ));
        assert!(!response_complete(b"HTTP/1.1 200 OK\r\n"));
        assert!(!response_complete(
            b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n5\r\nab"
        ));
    }

    #[test]
    fn rejects_non_200_and_garbage() {
        assert!(parse_response(b"HTTP/1.1 403 Forbidden\r\ncontent-length: 0\r\n\r\n").is_none());
        assert!(parse_response(b"SSH-2.0-OpenSSH\r\n\r\n").is_none());
        assert!(parse_response(b"").is_none());
    }

    #[test]
    fn ping_info_round_trip() {
        let info: PingInfo = serde_json::from_str(BODY).unwrap();
        assert_eq!(info.app, "deskrawl_auto");
        assert_eq!(info.api, 1);
        assert_eq!(info.pid, 42);
    }
}
