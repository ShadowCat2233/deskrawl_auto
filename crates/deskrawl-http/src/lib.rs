//! deskrawl_auto 的本机 HTTP 服务。
//!
//! 本 crate 实现 `docs/api.md` 第 1–8 节：只绑定 `127.0.0.1` 的 HTTP 服务、
//! 按固定顺序执行的安全检查、统一响应头与错误格式、内嵌静态资源、
//! `GET /api/v1/ping`、`POST /api/v1/shutdown`，以及单实例探测函数 [`probe`]。
//! 其余业务端点由调用方通过 [`BoundServer::with_api`] 挂载，并复用同一套安全检查，
//! 错误响应用 [`error_response`] 构造。
//!
//! ```no_run
//! use deskrawl_http::{Server, ServerConfig};
//!
//! # async fn run() -> Result<(), deskrawl_http::HttpError> {
//! let bound = Server::bind(ServerConfig {
//!     port: 38417,
//!     version: "0.1.0".to_owned(),
//! })?;
//! println!("端口 {}，令牌 {}", bound.local_port(), bound.token());
//! bound.serve().await
//! # }
//! ```

mod api_error;
mod assets;
mod error;
mod probe;
mod security;
mod server;
mod token;

pub use api_error::{error_response, json_value_response};
pub use error::HttpError;
pub use probe::{PingInfo, probe};
pub use server::{BoundServer, Server, ServerConfig, ShutdownHandle};

/// `GET /api/v1/ping` 响应中的应用标识，也是单实例探测的判定依据。
pub const APP_ID: &str = "deskrawl_auto";

/// 当前本机 API 的主版本号。
pub const API_VERSION: u32 = 1;

/// 未指定端口时使用的默认端口。
pub const DEFAULT_PORT: u16 = 38417;

/// 请求体允许的最大字节数（1 MiB）。
pub const MAX_BODY_BYTES: usize = 1_048_576;
