use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, header};
use http_body_util::BodyExt;

use crate::MAX_BODY_BYTES;
use crate::api_error::ApiError;
use crate::token;

pub(crate) const API_PREFIX: &str = "/api/v1/";
pub(crate) const PING_PATH: &str = "/api/v1/ping";
const TOKEN_HEADER: &str = "x-assistant-token";

// 超限后继续丢弃剩余请求体，使客户端能读到 413；丢弃量与时长都有上限，避免被拖住。
const DRAIN_EXTRA_BYTES: usize = 8 * MAX_BODY_BYTES;
const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

const SECURITY_HEADERS: [(&str, &str); 5] = [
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

/// 与实际绑定端口相关的期望值。
pub(crate) struct Expectations {
    pub(crate) host: String,
    pub(crate) origin_with_port: String,
    pub(crate) token: String,
}

impl std::fmt::Debug for Expectations {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Expectations")
            .field("host", &self.host)
            .field("token", &"<已隐藏>")
            .finish_non_exhaustive()
    }
}

impl Expectations {
    pub(crate) fn new(port: u16, token: String) -> Self {
        Self {
            host: format!("127.0.0.1:{port}"),
            origin_with_port: format!("http://127.0.0.1:{port}"),
            token,
        }
    }
}

/// 给每个响应写入 `docs/api.md` 第 4 节要求的通用响应头。
pub(crate) fn apply_security_headers(headers: &mut HeaderMap) {
    for (name, value) in SECURITY_HEADERS {
        headers.insert(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
}

fn single_header<'a>(headers: &'a HeaderMap, name: impl header::AsHeaderName) -> Single<'a> {
    let mut values = headers.get_all(name).iter();
    match (values.next(), values.next()) {
        (None, _) => Single::Missing,
        (Some(value), None) => Single::One(value),
        (Some(_), Some(_)) => Single::Many,
    }
}

enum Single<'a> {
    Missing,
    One(&'a HeaderValue),
    Many,
}

pub(crate) fn is_safe_method(method: &Method) -> bool {
    method == Method::GET || method == Method::HEAD
}

/// 第 1–4 节中只依赖请求头的检查（Host、Origin、令牌、Content-Length 预检），按顺序执行。
pub(crate) fn check_headers(expect: &Expectations, parts: &Parts) -> Result<(), ApiError> {
    let host_ok = matches!(
        single_header(&parts.headers, header::HOST),
        Single::One(value) if value.as_bytes() == expect.host.as_bytes()
    );
    if !host_ok {
        return Err(ApiError::ForbiddenHost);
    }

    if !is_safe_method(&parts.method) {
        let origin_ok = match single_header(&parts.headers, header::ORIGIN) {
            Single::Missing => true,
            Single::One(value) => value.as_bytes() == expect.origin_with_port.as_bytes(),
            Single::Many => false,
        };
        if !origin_ok {
            return Err(ApiError::ForbiddenOrigin);
        }
    }

    if requires_token(&parts.method, parts.uri.path()) {
        let token_ok = matches!(
            single_header(&parts.headers, TOKEN_HEADER),
            Single::One(value) if token::matches(&expect.token, value.as_bytes())
        );
        if !token_ok {
            return Err(ApiError::InvalidToken);
        }
    }

    if declared_length_exceeds_limit(&parts.headers) {
        return Err(ApiError::PayloadTooLarge);
    }
    Ok(())
}

/// HEAD 与 GET 同等对待，因此 `HEAD /api/v1/ping` 同样免令牌。
fn requires_token(method: &Method, path: &str) -> bool {
    path.starts_with(API_PREFIX) && !(is_safe_method(method) && path == PING_PATH)
}

fn declared_length_exceeds_limit(headers: &HeaderMap) -> bool {
    headers.get_all(header::CONTENT_LENGTH).iter().any(|value| {
        value
            .to_str()
            .ok()
            .and_then(|text| text.trim().parse::<u64>().ok())
            .is_some_and(|len| len > MAX_BODY_BYTES as u64)
    })
}

/// 读取请求体并按实际字节数执行 1 MiB 上限与 15 秒读超时（不信任 `Content-Length`）。
pub(crate) async fn read_body(mut body: Body) -> Result<Bytes, ApiError> {
    const BODY_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
    let read_all = async {
        let mut buf: Vec<u8> = Vec::new();
        loop {
            match body.frame().await {
                None => return Ok(Bytes::from(buf)),
                Some(Err(_)) => return Err(ApiError::InvalidRequest),
                Some(Ok(frame)) => {
                    if let Ok(data) = frame.into_data() {
                        if buf.len() + data.len() > MAX_BODY_BYTES {
                            let seen = buf.len() + data.len();
                            drain(body, seen).await;
                            return Err(ApiError::PayloadTooLarge);
                        }
                        buf.extend_from_slice(&data);
                    }
                }
            }
        }
    };
    tokio::time::timeout(BODY_READ_TIMEOUT, read_all)
        .await
        .unwrap_or(Err(ApiError::InvalidRequest))
}

async fn drain(mut body: Body, mut seen: usize) {
    let limit = MAX_BODY_BYTES + DRAIN_EXTRA_BYTES;
    let discard = async {
        while seen <= limit {
            match body.frame().await {
                Some(Ok(frame)) => {
                    if let Ok(data) = frame.into_data() {
                        seen += data.len();
                    }
                }
                Some(Err(_)) | None => break,
            }
        }
    };
    let _ = tokio::time::timeout(DRAIN_TIMEOUT, discard).await;
}

/// 第 5 条：`/api/v1/` 下的 POST 请求体为空视为 `{}`，否则必须是 UTF-8 JSON 对象。
pub(crate) fn normalize_api_post_body(body: Bytes) -> Result<Bytes, ApiError> {
    if body.is_empty() {
        return Ok(Bytes::from_static(b"{}"));
    }
    match serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&body) {
        Ok(_) => Ok(body),
        Err(_) => Err(ApiError::InvalidRequest),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;

    fn parts(method: Method, path: &str, headers: &[(&str, &str)]) -> Parts {
        let mut builder = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        builder.body(()).unwrap().into_parts().0
    }

    fn expect() -> Expectations {
        Expectations::new(4321, "t0k3n".to_owned())
    }

    #[test]
    fn host_must_match_exactly() {
        let e = expect();
        let ok = parts(Method::GET, "/", &[("host", "127.0.0.1:4321")]);
        assert_eq!(check_headers(&e, &ok), Ok(()));
        for host in [
            "localhost:4321",
            "127.0.0.1",
            "127.0.0.1:4322",
            "127.0.0.1:04321",
        ] {
            let p = parts(Method::GET, "/", &[("host", host)]);
            assert_eq!(
                check_headers(&e, &p),
                Err(ApiError::ForbiddenHost),
                "{host}"
            );
        }
        let missing = parts(Method::GET, "/", &[]);
        assert_eq!(check_headers(&e, &missing), Err(ApiError::ForbiddenHost));
        let twice = parts(
            Method::GET,
            "/",
            &[("host", "127.0.0.1:4321"), ("host", "127.0.0.1:4321")],
        );
        assert_eq!(check_headers(&e, &twice), Err(ApiError::ForbiddenHost));
    }

    #[test]
    fn origin_only_checked_for_unsafe_methods() {
        let e = expect();
        let get = parts(
            Method::GET,
            "/",
            &[
                ("host", "127.0.0.1:4321"),
                ("origin", "http://evil.example"),
            ],
        );
        assert_eq!(check_headers(&e, &get), Ok(()));
        let post = parts(
            Method::POST,
            "/",
            &[
                ("host", "127.0.0.1:4321"),
                ("origin", "http://evil.example"),
            ],
        );
        assert_eq!(check_headers(&e, &post), Err(ApiError::ForbiddenOrigin));
        let ok_post = parts(
            Method::POST,
            "/",
            &[
                ("host", "127.0.0.1:4321"),
                ("origin", "http://127.0.0.1:4321"),
            ],
        );
        assert_eq!(check_headers(&e, &ok_post), Ok(()));
        for origin in ["http://127.0.0.1", "null"] {
            let p = parts(
                Method::POST,
                "/",
                &[("host", "127.0.0.1:4321"), ("origin", origin)],
            );
            assert_eq!(
                check_headers(&e, &p),
                Err(ApiError::ForbiddenOrigin),
                "{origin}"
            );
        }
    }

    #[test]
    fn token_rules() {
        assert!(!requires_token(&Method::GET, "/api/v1/ping"));
        assert!(!requires_token(&Method::HEAD, "/api/v1/ping"));
        assert!(requires_token(&Method::POST, "/api/v1/ping"));
        assert!(requires_token(&Method::GET, "/api/v1/ping/"));
        assert!(requires_token(&Method::GET, "/api/v1/other"));
        assert!(requires_token(&Method::POST, "/api/v1/shutdown"));
        assert!(!requires_token(&Method::GET, "/"));
        assert!(!requires_token(&Method::GET, "/assets/app.js"));
    }

    #[test]
    fn declared_length_limit() {
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from_static("1048576"));
        assert!(!declared_length_exceeds_limit(&headers));
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from_static("1048577"));
        assert!(declared_length_exceeds_limit(&headers));
    }

    #[tokio::test]
    async fn actual_body_limit_is_enforced() {
        let exact = Body::from(vec![b'a'; MAX_BODY_BYTES]);
        assert_eq!(read_body(exact).await.unwrap().len(), MAX_BODY_BYTES);
        let over = Body::from(vec![b'a'; MAX_BODY_BYTES + 1]);
        assert_eq!(read_body(over).await, Err(ApiError::PayloadTooLarge));
    }

    #[test]
    fn api_post_body_rules() {
        assert_eq!(
            normalize_api_post_body(Bytes::new()).unwrap(),
            Bytes::from_static(b"{}")
        );
        assert!(normalize_api_post_body(Bytes::from_static(b" {\"a\":1} ")).is_ok());
        for bad in [
            &b"[]"[..],
            b"1",
            b"\"x\"",
            b"null",
            b"true",
            b"{",
            b"{\"a\":\"\xff\"}",
            b"\xef\xbb\xbf{}",
        ] {
            assert_eq!(
                normalize_api_post_body(Bytes::copy_from_slice(bad)),
                Err(ApiError::InvalidRequest)
            );
        }
    }
}
