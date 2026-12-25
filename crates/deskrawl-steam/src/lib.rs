//! deskrawl_auto 的 Steam 会话功能（`docs/steam-spec.md`）。
//!
//! - [`SteamSession`]：登录 Cookie、SteamID 与 DPAPI 加密的会话文件；
//! - [`SteamClient`]：读取库存、公开行情、上架、挂单与撤单。只向 `steamcommunity.com` 发 HTTPS
//!   请求，全局每 3 秒最多 1 次，收到 429 后退避 60 秒，离线时不连接；
//! - [`parse_price`]：行情价格字符串解析。
//!
//! 费用换算在 `deskrawl_core::market`。登录窗口与 Cookie 读取属于平台功能，在 `deskrawl-app`。
//!
//! ```no_run
//! # async fn run(store: &deskrawl_store::Store) -> Result<(), deskrawl_steam::SteamError> {
//! use std::sync::Arc;
//! use deskrawl_steam::{SteamClient, SteamConfig, SteamSession};
//!
//! let client = SteamClient::new(SteamConfig::official("0.1.0")?, Arc::new(|| false))?;
//! if let Some(session) = SteamSession::load(store)? {
//!     let inventory = client.inventory(&session, 480).await?;
//!     println!("{} 件物品，账号 {}", inventory.items.len(), session.steam_id().masked());
//! }
//! # Ok(())
//! # }
//! ```

mod client;
mod error;
mod http;
mod model;
mod price;
mod session;
mod wallet;

pub use client::{
    INVENTORY_PAGE_SIZE, MAX_INVENTORY_PAGES, OfflineProbe, SteamClient, SteamConfig,
};
pub use error::SteamError;
pub use http::{BACKOFF, MAX_REDIRECTS, MIN_INTERVAL, STEAM_BASE, STEAM_HOST, TlsRoots};
pub use model::{Listing, Quote, SellOutcome, SteamInventory, SteamItem, SteamTag};
pub use price::{parse_price, parse_volume};
pub use session::{LOGIN_COOKIE, SESSION_COOKIE, SESSION_SCHEMA, SteamId, SteamSession};
pub use wallet::{WalletInfo, parse_wallet_info, parse_wallet_json};
