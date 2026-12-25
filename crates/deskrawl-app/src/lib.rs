//! deskrawl_auto 应用后端。
//!
//! 本 crate 实现 `docs/app-spec.md` 第 2、3 节：应用状态（游戏连接、快照、目录、适配、监控、
//! 耗时操作）、settings 文档，以及挂在 `/api/v1/` 下的全部本机接口与 SSE 事件。
//! 游戏访问经 [`GameBackend`] 抽象，桌面集成经 [`Desktop`] 抽象，便于用测试替身驱动接口。
//! 写操作（M7，`docs/write-spec.md`）只有锁定与解锁：本 crate 负责模式、批次、前置检查、游戏存档
//! 备份、回执与持久化观察，内存写入本身经 [`GameBackend`] 的窄接口由 `deskrawl-game` 完成。
//! Steam 会话功能（M9c，`docs/steam-spec.md`）的接口与回执在本 crate，请求由 `deskrawl-steam`
//! 发出，登录窗口经 [`Desktop`] 由可执行文件提供。
//!
//! ```no_run
//! use std::sync::Arc;
//! use deskrawl_app::{App, AppParts, GameReader, routes};
//! # fn run(store: deskrawl_store::Store, desktop: Arc<dyn deskrawl_app::Desktop>)
//! #     -> Result<(), Box<dyn std::error::Error>> {
//! let bound = deskrawl_http::Server::bind(deskrawl_http::ServerConfig {
//!     port: 0,
//!     version: "0.1.0".to_owned(),
//! })?;
//! let cache = store.data_dir().runtime_dir().join("item-catalog.json");
//! let update_dir = store.data_dir().runtime_dir().join("update");
//! let app = App::new(AppParts {
//!     store,
//!     backend: Arc::new(GameReader::new(None, cache)),
//!     desktop,
//!     shutdown: bound.shutdown_handle(),
//!     offline: false,
//!     updater: deskrawl_updater::Updater::new(deskrawl_updater::UpdaterConfig {
//!         current: deskrawl_updater::semver::Version::new(0, 1, 0),
//!         update_dir,
//!         network: deskrawl_updater::Network::github()?,
//!     }),
//!     executable: std::env::current_exe().ok(),
//!     steam: deskrawl_steam::SteamConfig::official("0.1.0")?,
//!     executor: None,
//! })?;
//! let _server = bound.with_api(routes::router(app));
//! # Ok(())
//! # }
//! ```

mod app;
mod backend;
mod error;
pub mod executor;
pub mod hotkey;
pub mod query;
pub mod revision;
pub mod routes;
pub mod rules_ops;
pub mod settings;
mod sse;
pub mod sys;

pub use app::{
    AUTO_CHECK_DELAY, AUTO_CHECK_INTERVAL, App, AppParts, BatchOutcome, BatchReceipt, CookieSource,
    Event, INVENTORY_TTL, ItemOutcome, LoginPoll, MAX_BATCH, MAX_STEAM_ITEMS, OperationRecord,
    OperationStatus, Persistence, QUOTE_TTL, RECEIPT_SCHEMA, SaleItem, ShellStatus, StepView,
    UpdateStatus, WriteMode, WriteRequest, WriteSource, WriteTarget, new_operation_id,
    parse_sale_items,
};
pub use backend::{
    ConnectInfo, Desktop, GameBackend, GameReader, open_in_explorer, runtime_types_of,
};
pub use error::AppError;
pub use executor::{
    CLAIM_TIMEOUT, CloseReport, DONE_TIMEOUT, EXEC_RECEIPT_SCHEMA, EXECUTOR_DLL, EXECUTOR_SHA256,
    ExecBackupInfo, ExecCheck, ExecError, ExecGameInfo, ExecReceipt, ExecSession, Executor,
    SendOutcome, Win32Executor, verify_dll_sha256,
};
pub use revision::DocStatus;
pub use settings::{HotkeySettings, MarketSettings, Settings, UpdateSettings, WindowSettings};

/// 组合键捕获的最长等待时间（`POST /api/v1/window/hotkey-capture`）。
pub const HOTKEY_CAPTURE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// 下载更新的目录（位于数据目录 `runtime` 下）。
pub const UPDATE_DIR: &str = "update";

/// 物品目录缓存在数据目录 `runtime` 下的文件名。
pub const ITEM_CATALOG_CACHE: &str = "item-catalog.json";
/// 物品图标缓存在数据目录 `runtime` 下的子目录名。
pub const ITEM_ICONS_DIR: &str = "item-icons";
