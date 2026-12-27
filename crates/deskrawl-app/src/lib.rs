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

pub mod affix_combo_ops;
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

pub use app::parity::Scope;
pub use app::{
    AUTO_CHECK_DELAY, AUTO_CHECK_INTERVAL, App, AppParts, BatchOutcome, BatchReceipt, CookieSource,
    CubePendingRecord, Event, FarmQuery, INVENTORY_TTL, ItemOutcome, LoginPoll,
    M14_DEFAULT_CUBE_VERIFY_MS, M14_RISK_TEXT, M14AssetLite, M14BoxFuture, M14ListingLite,
    M14SellError, M14SellOutcome, M14SteamApi, M14WalletLite, M16_RISK_TEXT, M16CraftPendingRecord,
    M16MerchantPendingRecord, MAX_BATCH, MAX_STEAM_ITEMS, MerchantBuyRunParams, OperationRecord,
    OperationStatus, Persistence, QUOTE_TTL, RECEIPT_SCHEMA, SaleItem, ShellStatus, StepView,
    StorageMoveSpec, TransferSpec, UpdateStatus, WriteMode, WriteRequest, WriteSource, WriteTarget,
    new_operation_id, parse_direction, parse_sale_items, parse_transfer_direction,
    parse_transfer_indices,
};
pub use backend::{
    ConnectInfo, Desktop, GameBackend, GameReader, open_in_explorer, runtime_types_of,
};
pub use error::AppError;
pub use executor::{
    CLAIM_TIMEOUT, CloseReport, DONE_TIMEOUT, EXEC_RECEIPT_SCHEMA, EXECUTOR_DLL, EXECUTOR_SHA256,
    ExecBackupInfo, ExecCheck, ExecError, ExecGameInfo, ExecReceipt, ExecSession, Executor,
    NativeReceipt, SendOutcome, Win32Executor, native_action_command, refusal_kind_tag,
    refused_reason_text, verify_dll_sha256,
};
pub use revision::DocStatus;
pub use settings::{
    HotkeySettings, MarketSettings, MonitorSettings, Settings, StorageSettings, UpdateSettings,
    WindowSettings,
};

/// 组合键捕获的最长等待时间（`POST /api/v1/window/hotkey-capture`）。
pub const HOTKEY_CAPTURE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// 下载更新的目录（位于数据目录 `runtime` 下）。
pub const UPDATE_DIR: &str = "update";

/// 物品目录缓存在数据目录 `runtime` 下的文件名。
pub const ITEM_CATALOG_CACHE: &str = "item-catalog.json";
/// 物品图标缓存在数据目录 `runtime` 下的子目录名。
pub const ITEM_ICONS_DIR: &str = "item-icons";

/// 托盘菜单只读状态摘要的纯函数格式化（M10c）。
///
/// 仅使用应用内存缓存，绝不触发新网络请求。
pub fn format_tray_summary(
    connected: bool,
    area: Option<&str>,
    managed_status: Option<&str>,
    round: u64,
    locked: usize,
    processed: usize,
) -> (String, String) {
    let game_line = if !connected {
        "游戏：未连接".to_owned()
    } else {
        let scene = match area {
            Some("Town") => "主城",
            Some("Combat") => "战斗中",
            Some("Loading" | "Transition") => "切换中",
            Some(other) if !other.is_empty() => other,
            _ => "已连接",
        };
        format!("游戏：{scene}")
    };
    let managed_line = match managed_status {
        None | Some("idle") => "托管：空闲".to_owned(),
        Some("paused") => format!("托管：暂停（第 {round} 轮，锁 {locked} / 处 {processed}）"),
        Some("stopped") => format!("托管：已停止（第 {round} 轮，锁 {locked} / 处 {processed}）"),
        Some(_) => format!("托管：运行中第 {round} 轮（锁 {locked} / 处 {processed}）"),
    };
    (game_line, managed_line)
}

/// 仅清理主窗口内置 WebView2 数据目录中的磁盘 HTTP 缓存与 CacheStorage（M10c）。
///
/// 绝不删除 Cookie、Steam 登录凭证（`steam-session.bin`）、规则、设置、备份或日志。
pub fn clear_webview2_disk_cache(webview_data_dir: &std::path::Path) -> Result<usize, String> {
    const CACHE_SUBDIRS: [&str; 4] = [
        "EBWebView/Default/Cache",
        "EBWebView/Default/Code Cache",
        "EBWebView/Default/GPUCache",
        "EBWebView/Default/Service Worker/CacheStorage",
    ];
    let mut cleared = 0usize;
    for rel in CACHE_SUBDIRS {
        let target = webview_data_dir.join(rel);
        if !target.exists() {
            continue;
        }
        // 仅允许删除位于 webview_data_dir 内部的缓存子目录内容。
        let canon_root = std::fs::canonicalize(webview_data_dir)
            .map_err(|e| format!("无法访问界面缓存根目录：{e}"))?;
        let canon_target =
            std::fs::canonicalize(&target).map_err(|e| format!("无法访问缓存目录 {rel}：{e}"))?;
        if !canon_target.starts_with(&canon_root) || canon_target == canon_root {
            return Err(format!("缓存路径越界，已拒绝：{rel}"));
        }
        std::fs::remove_dir_all(&canon_target)
            .map_err(|e| format!("清理缓存目录 {rel} 失败：{e}"))?;
        cleared += 1;
    }
    Ok(cleared)
}
