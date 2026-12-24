use std::net::{Ipv4Addr, SocketAddrV4, TcpListener as StdTcpListener};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use http_body::{Frame, SizeHint};
use serde_json::json;
use tokio::sync::watch;

use crate::api_error::{ApiError, json_response};
use crate::security::{self, API_PREFIX, Expectations, PING_PATH};
use crate::{API_VERSION, APP_ID, HttpError, assets, token};

const SHUTDOWN_PATH: &str = "/api/v1/shutdown";
const ASSETS_PREFIX: &str = "/assets/";

/// 本机 HTTP 服务的启动参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// 监听端口；`0` 表示由操作系统分配（测试用）。
    pub port: u16,
    /// 写入首页与 `GET /api/v1/ping` 的版本号。
    pub version: String,
}

/// 本机 HTTP 服务的入口。
#[derive(Debug)]
pub struct Server;

impl Server {
    /// 在 `127.0.0.1:{port}` 上监听，并生成本次启动的会话令牌。
    ///
    /// 此函数是同步的，可以在 tokio 运行时之外调用；返回的 [`BoundServer`]
    /// 需要在 tokio 运行时内调用 [`BoundServer::serve`] 才开始处理请求。
    ///
    /// # Errors
    ///
    /// 端口不可用时返回 [`HttpError::Bind`]；系统随机数不可用时返回
    /// [`HttpError::Token`]；内嵌首页无效时返回 [`HttpError::InvalidIndex`]。
    pub fn bind(config: ServerConfig) -> Result<BoundServer, HttpError> {
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, config.port);
        let listener = StdTcpListener::bind(addr).map_err(|source| HttpError::Bind {
            port: config.port,
            source,
        })?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let token = token::generate()?;
        let index_html = assets::render_index(&token, &config.version)
            .map(Bytes::from)
            .ok_or(HttpError::InvalidIndex)?;
        let (sender, _) = watch::channel(false);
        let shutdown = ShutdownHandle {
            sender: Arc::new(sender),
        };
        let state = Arc::new(AppState {
            port,
            expect: Expectations::new(port, token),
            version: config.version,
            index_html,
            shutdown,
        });
        Ok(BoundServer { listener, state })
    }
}

/// 已绑定端口、尚未开始处理请求的服务。
#[derive(Debug)]
pub struct BoundServer {
    listener: StdTcpListener,
    state: Arc<AppState>,
}

impl BoundServer {
    /// 实际绑定的端口（配置端口为 `0` 时由系统分配）。
    pub fn local_port(&self) -> u16 {
        self.state.port
    }

    /// 本次启动的会话令牌（64 位小写十六进制）。
    pub fn token(&self) -> &str {
        &self.state.expect.token
    }

    /// 返回可在任意线程触发优雅退出的句柄。
    pub fn shutdown_handle(&self) -> ShutdownHandle {
        self.state.shutdown.clone()
    }

    /// 处理请求，直到收到 `POST /api/v1/shutdown` 或 [`ShutdownHandle::trigger`]，
    /// 并等待进行中的响应发送完毕后返回。
    ///
    /// # Errors
    ///
    /// 监听套接字无法交给 tokio 或服务循环出现 I/O 错误时返回 [`HttpError::Io`]。
    pub async fn serve(self) -> Result<(), HttpError> {
        let listener = tokio::net::TcpListener::from_std(self.listener)?;
        let mut receiver = self.state.shutdown.sender.subscribe();
        axum::serve(listener, router(self.state))
            .with_graceful_shutdown(async move {
                // 发送端随状态一同存活；即使提前关闭也只意味着应当退出。
                let _ = receiver.wait_for(|stop| *stop).await;
            })
            .await?;
        Ok(())
    }
}

/// 触发服务优雅退出的句柄，可克隆、可跨线程使用。
#[derive(Debug, Clone)]
pub struct ShutdownHandle {
    sender: Arc<watch::Sender<bool>>,
}

impl ShutdownHandle {
    /// 请求服务停止接受新连接，并在进行中的请求完成后让 [`BoundServer::serve`] 返回。
    /// 重复调用无副作用。
    pub fn trigger(&self) {
        self.sender.send_replace(true);
    }
}

#[derive(Debug)]
struct AppState {
    port: u16,
    expect: Expectations,
    version: String,
    index_html: Bytes,
    shutdown: ShutdownHandle,
}

// 所有请求都进入同一个处理函数，保证安全检查先于路由、通用响应头覆盖每个响应。
fn router(state: Arc<AppState>) -> Router {
    Router::new().fallback(entry).with_state(state)
}

async fn entry(State(state): State<Arc<AppState>>, request: Request) -> Response {
    let is_head = request.method() == Method::HEAD;
    let mut response = handle(&state, request).await;
    security::apply_security_headers(response.headers_mut());
    if is_head {
        *response.body_mut() = Body::empty();
    }
    response
}

async fn handle(state: &AppState, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    if let Err(err) = security::check_headers(&state.expect, &parts) {
        return err.into_response();
    }
    let body = match security::read_body(body).await {
        Ok(body) => body,
        Err(err) => return err.into_response(),
    };
    let path = parts.uri.path();
    if parts.method == Method::POST
        && path.starts_with(API_PREFIX)
        && let Err(err) = security::normalize_api_post_body(body)
    {
        return err.into_response();
    }
    route(state, &parts.method, path)
}

fn route(state: &AppState, method: &Method, path: &str) -> Response {
    let get_like = security::is_safe_method(method);
    match path {
        "/" if get_like => index(state),
        "/" => method_not_allowed("GET, HEAD"),
        PING_PATH if get_like => ping(state),
        PING_PATH => method_not_allowed("GET, HEAD"),
        SHUTDOWN_PATH if method == Method::POST => shutdown(state),
        SHUTDOWN_PATH => method_not_allowed("POST"),
        _ => match path.strip_prefix(ASSETS_PREFIX).and_then(assets::lookup) {
            Some(asset) if get_like => {
                let mut response = Response::new(Body::from(asset.data));
                response.headers_mut().insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static(asset.content_type),
                );
                response
            }
            Some(_) => method_not_allowed("GET, HEAD"),
            None => ApiError::NotFound.into_response(),
        },
    }
}

fn method_not_allowed(allow: &'static str) -> Response {
    let mut response = ApiError::MethodNotAllowed.into_response();
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static(allow));
    response
}

fn index(state: &AppState) -> Response {
    let mut response = Response::new(Body::from(state.index_html.clone()));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    response
}

fn ping(state: &AppState) -> Response {
    let body = json!({
        "app": APP_ID,
        "api": API_VERSION,
        "version": state.version,
        "pid": std::process::id(),
    });
    json_response(StatusCode::OK, body.to_string())
}

fn shutdown(state: &AppState) -> Response {
    let body = ShutdownBody {
        data: Some(Bytes::from_static(br#"{"ok":true}"#)),
        handle: state.shutdown.clone(),
    };
    let mut response = Response::new(Body::new(body));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    response
}

/// 响应体被完整取走（或连接中断而被丢弃）时才触发退出，保证 `{"ok":true}` 先于退出写出；
/// 优雅退出本身还会等待该连接把已取走的数据发送完毕。
struct ShutdownBody {
    data: Option<Bytes>,
    handle: ShutdownHandle,
}

impl http_body::Body for ShutdownBody {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        Poll::Ready(self.data.take().map(|data| Ok(Frame::data(data))))
    }

    fn is_end_stream(&self) -> bool {
        self.data.is_none()
    }

    fn size_hint(&self) -> SizeHint {
        let len = self.data.as_ref().map_or(0, |data| data.len() as u64);
        SizeHint::with_exact(len)
    }
}

impl Drop for ShutdownBody {
    fn drop(&mut self) {
        self.handle.trigger();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MAX_BODY_BYTES;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    fn test_state() -> Arc<AppState> {
        let (sender, _) = watch::channel(false);
        Arc::new(AppState {
            port: 1234,
            expect: Expectations::new(1234, "a".repeat(64)),
            version: "9.9.9".to_owned(),
            index_html: Bytes::from_static(b"<html></html>"),
            shutdown: ShutdownHandle {
                sender: Arc::new(sender),
            },
        })
    }

    fn request(method: Method, path: &str) -> axum::http::request::Builder {
        Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "127.0.0.1:1234")
            .header("x-assistant-token", "a".repeat(64))
    }

    #[tokio::test]
    async fn understated_content_length_still_hits_body_limit() {
        let body = Body::from(vec![b' '; MAX_BODY_BYTES + 1]);
        let req = request(Method::POST, "/api/v1/unknown")
            .header(header::CONTENT_LENGTH, "5")
            .body(body)
            .unwrap();
        let response = router(test_state()).oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(response.headers()["x-frame-options"], "DENY");
    }

    #[tokio::test]
    async fn head_has_headers_but_no_body() {
        let req = request(Method::HEAD, "/").body(Body::empty()).unwrap();
        let response = router(test_state()).oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["cache-control"], "no-store");
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert!(bytes.is_empty());
    }

    #[tokio::test]
    async fn shutdown_body_triggers_after_being_consumed() {
        let state = test_state();
        let receiver = state.shutdown.sender.subscribe();
        let req = request(Method::POST, "/api/v1/shutdown")
            .body(Body::empty())
            .unwrap();
        let response = router(state).oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!*receiver.borrow());
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&bytes[..], br#"{"ok":true}"#);
        assert!(*receiver.borrow());
    }
}
