//! Steam 会话功能（`docs/steam-spec.md`）：登录状态、库存、行情、出售与撤单。
//!
//! 会话 Cookie 只在内存与 DPAPI 加密文件中；日志、回执与接口响应只出现打码的 SteamID。
//! 离线或网络关闭时，除状态、退出登录与市场设置外的接口都返回 410，且不发请求。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use deskrawl_core::market::{
    FeeBreakdown, FeeRates, MAX_PRICE, currency_label, seller_price_with_policy,
};
use deskrawl_steam::{
    Listing, Quote, SellOutcome, SteamError, SteamInventory, SteamSession, WalletInfo,
};
use deskrawl_store::UtcTime;
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::{App, RECEIPT_SCHEMA, blocking, effective_language, lock};
use crate::error::AppError;

/// 库存内存缓存时长。
pub const INVENTORY_TTL: Duration = Duration::from_secs(5 * 60);
/// 行情内存缓存时长。
pub const QUOTE_TTL: Duration = Duration::from_secs(10 * 60);
/// 每次行情查询、出售或撤单最多的项数。
pub const MAX_STEAM_ITEMS: usize = 20;

/// 登录窗口读取 Cookie 的来源；窗口用 WebView2 的 Cookie 管理器实现，测试可以注入。
pub trait CookieSource {
    /// `steamcommunity.com` 下的全部 Cookie（名、值）。
    fn steam_cookies(&self) -> Result<Vec<(String, String)>, String>;
}

/// 一次登录轮询的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginPoll {
    /// 尚未出现两个会话 Cookie。
    Pending,
    /// 已建立会话并写入加密文件，窗口应关闭。
    LoggedIn,
    /// Cookie 读取或解析失败（原因不含 Cookie 内容），窗口保持打开。
    Failed(String),
}

struct CachedInventory {
    at: Instant,
    fetched_at: String,
    inventory: SteamInventory,
}

struct CachedQuote {
    at: Instant,
    fetched_at: String,
    quote: Quote,
}

/// Steam 功能的内存状态。
#[derive(Default)]
pub(super) struct SteamState {
    session: Option<SteamSession>,
    /// 会话文件存在但无法读取的原因。
    load_error: Option<String>,
    /// 最近一次有效性检查的结果。
    valid: Option<bool>,
    checked_at: Option<String>,
    login_open: bool,
    login_error: Option<String>,
    /// 退出登录时没能删掉 WebView2 数据目录（窗口尚未完全关闭），等窗口关闭后再试。
    pending_webview_clear: bool,
    inventory: Option<CachedInventory>,
    quotes: HashMap<(u32, String), CachedQuote>,
    /// 最近一次读取的挂单（撤单只接受其中的 ID）。
    listings: Option<Vec<Listing>>,
    /// 本数据目录是否已有成功上架的出售回执（首次扫描后缓存）。
    sold_before: Option<bool>,
    /// M10c：账号真实钱包币种与动态费率核验结果。
    wallet: Option<WalletInfo>,
    wallet_error: Option<String>,
    wallet_checked_at: Option<String>,
}

impl SteamState {
    fn clear_session(&mut self) {
        self.session = None;
        self.load_error = None;
        self.valid = None;
        self.checked_at = None;
        self.login_error = None;
        self.inventory = None;
        self.listings = None;
        self.wallet = None;
        self.wallet_error = None;
        self.wallet_checked_at = None;
    }
}

/// 启动时读取会话文件；无法解密或格式不符时以未登录运行，并报告原因（不删除文件）。
pub(super) fn load_state(store: &deskrawl_store::Store) -> SteamState {
    let mut state = SteamState::default();
    match SteamSession::load(store) {
        Ok(session) => state.session = session,
        Err(error) => state.load_error = Some(error.to_string()),
    }
    state
}

fn now() -> String {
    UtcTime::now().to_rfc3339()
}

/// 一项待出售物品（预览与出售共用）。
#[derive(Debug, Clone)]
pub struct SaleItem {
    /// 资产 ID。
    pub assetid: String,
    /// 期望的买家支付价（最小货币单位）。
    pub buyer_price: u64,
}

#[derive(Debug, Clone)]
struct SaleLine {
    assetid: String,
    contextid: String,
    market_hash_name: String,
    name: Option<String>,
    requested: u64,
    fees: FeeBreakdown,
    median: Option<u64>,
    warning: Option<&'static str>,
}

struct SalePlan {
    app_id: u32,
    currency: u32,
    rates: FeeRates,
    lines: Vec<SaleLine>,
    total_seller: u64,
    total_buyer: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SteamAction {
    Sell {
        assetid: String,
        buyer_price: u64,
        seller_price: u64,
        steam_fee: u64,
        publisher_fee: u64,
    },
    CancelListing {
        listing_id: String,
    },
}

#[derive(Debug, Clone, Serialize)]
struct SteamItemReceipt {
    action: SteamAction,
    outcome: &'static str,
    error: Option<String>,
    started_at: String,
    finished_at: String,
}

#[derive(Debug, Clone, Serialize)]
struct SteamAccount {
    account: String,
    app_id: u32,
    currency: Option<u32>,
}

/// Steam 出售与撤单的回执：沿用 M7 回执的目录、ID 与公共字段；只含 assetid、挂单 ID、价格与
/// 结果，账号只有打码的 SteamID，不含 Cookie 与物品名称。
#[derive(Debug, Clone, Serialize)]
struct SteamReceipt {
    schema: u32,
    id: String,
    mode: &'static str,
    source: &'static str,
    action: &'static str,
    steam: SteamAccount,
    items: Vec<SteamItemReceipt>,
    summary: BTreeMap<&'static str, u32>,
    outcome: &'static str,
    persistence: &'static str,
    error: Option<String>,
    started_at: String,
    finished_at: String,
}

impl SteamReceipt {
    fn new(
        id: String,
        action: &'static str,
        steam: SteamAccount,
        actions: Vec<SteamAction>,
    ) -> Self {
        let started_at = now();
        let items = actions
            .into_iter()
            .map(|action| SteamItemReceipt {
                action,
                outcome: "pending",
                error: None,
                started_at: started_at.clone(),
                finished_at: started_at.clone(),
            })
            .collect();
        Self {
            schema: RECEIPT_SCHEMA,
            id,
            mode: "apply",
            source: "steam",
            action,
            steam,
            items,
            summary: BTreeMap::new(),
            outcome: "running",
            persistence: "not_applicable",
            error: None,
            started_at: started_at.clone(),
            finished_at: started_at,
        }
    }

    fn finish(&mut self) {
        self.summary.clear();
        for item in &self.items {
            *self.summary.entry(item.outcome).or_default() += 1;
        }
        let failed = self.items.iter().any(|i| i.outcome == "failed");
        self.outcome = if failed { "failed" } else { "ok" };
        self.finished_at = now();
    }

    fn summary_text(&self) -> String {
        let action = if self.action == "sell" {
            "上架出售"
        } else {
            "撤销挂单"
        };
        let counts: Vec<String> = self
            .summary
            .iter()
            .map(|(name, count)| format!("{name} {count}"))
            .collect();
        format!("{action} {} 项：{}", self.items.len(), counts.join("，"))
    }

    fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// 把 Steam 错误转换为接口错误；会话失效时同时记下状态。
fn convert(error: SteamError) -> AppError {
    match error {
        SteamError::Offline => AppError::Disabled(error.to_string()),
        SteamError::RateLimited { retry_after } => AppError::SteamRateLimited(retry_after),
        SteamError::SessionInvalid => AppError::SteamLoginRequired(error.to_string()),
        SteamError::InvalidInput(detail) => AppError::InvalidRequest(detail),
        SteamError::Store(store) => AppError::from_store(store),
        SteamError::Redirect
        | SteamError::Http { .. }
        | SteamError::Network { .. }
        | SteamError::Parse { .. }
        | SteamError::Rejected { .. }
        | SteamError::Session(_) => AppError::SteamFailed(error.to_string()),
    }
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.len() <= 20 && text.bytes().all(|b| b.is_ascii_digit())
}

impl App {
    fn steam(&self) -> std::sync::MutexGuard<'_, SteamState> {
        lock(&self.steam)
    }

    fn publish_steam(&self) {
        self.emit("steam", self.steam_state_json().to_string());
    }

    /// 离线或网络关闭时返回 410。
    fn require_steam_online(&self) -> Result<(), AppError> {
        if self.offline() {
            Err(AppError::Disabled(
                "离线模式或网络已关闭，Steam 功能不可用".to_owned(),
            ))
        } else {
            Ok(())
        }
    }

    pub(super) fn steam_session(&self) -> Result<SteamSession, AppError> {
        self.steam()
            .session
            .clone()
            .ok_or_else(|| AppError::SteamLoginRequired("尚未登录 Steam".to_owned()))
    }

    /// 转换错误；会话失效时标记为无效并推送状态。
    fn steam_failure(&self, error: SteamError) -> AppError {
        if matches!(error, SteamError::SessionInvalid) {
            self.mark_session_invalid();
        }
        convert(error)
    }

    fn mark_session_invalid(&self) {
        {
            let mut steam = self.steam();
            steam.valid = Some(false);
            steam.checked_at = Some(now());
        }
        self.log(
            "steam",
            "session_invalid",
            "Steam 会话已失效，请重新登录".to_owned(),
            json!({}),
        );
        self.publish_steam();
    }

    pub(super) async fn steam_app_id(&self) -> Result<u32, AppError> {
        let backend = Arc::clone(&self.backend);
        blocking(move || Ok(backend.steam_app_id()))
            .await?
            .ok_or_else(|| {
                AppError::SteamNotReady(
                    "无法确定游戏的 Steam AppID（找不到游戏安装目录或 Steam 清单）".to_owned(),
                )
            })
    }

    /// 核对 Steam 登录账号与当前运行游戏账号一致性（M10c）。
    /// 返回 `(status, detail)`：`status` 为 `"match"` / `"mismatch"` / `"unchecked"`。
    pub(super) fn account_match_status(&self) -> (&'static str, String) {
        let steam_id = self
            .steam()
            .session
            .as_ref()
            .map(|s| s.steam_id().digits().to_owned());
        let Some(steam_id) = steam_id else {
            return ("unchecked", "未登录 Steam".to_owned());
        };
        match self.backend.game_steam_id() {
            Some(game_id) if game_id == steam_id => {
                ("match", "游戏账号与 Steam 登录账号一致".to_owned())
            }
            Some(_) => (
                "mismatch",
                "游戏账号与 Steam 登录账号不一致，已阻止出售".to_owned(),
            ),
            None => ("unchecked", "未核对游戏账号一致性".to_owned()),
        }
    }

    /// `GET /api/v1/steam/state`。
    pub fn steam_state_json(&self) -> Value {
        // 内部状态锁与 Steam 状态锁从不嵌套持有。
        let offline = self.offline();
        let (account_match, account_match_detail) = self.account_match_status();
        let steam = self.steam();
        let wallet_verified = steam.wallet.is_some();
        let wallet_currency = steam.wallet.as_ref().map(|w| w.currency);
        json!({
            "logged_in": steam.session.is_some(),
            "steam_id_masked": steam.session.as_ref().map(|s| s.steam_id().masked()),
            "session_valid": steam.valid,
            "checked_at": steam.checked_at,
            "session_error": steam.load_error,
            "login_window_open": steam.login_open,
            "login_error": steam.login_error,
            "offline": offline,
            "inventory_fetched_at": steam.inventory.as_ref().map(|c| c.fetched_at.clone()),
            "wallet_verified": wallet_verified,
            "wallet_currency": wallet_currency,
            "wallet_currency_label": wallet_currency.map(currency_label),
            "wallet_error": steam.wallet_error,
            "wallet_checked_at": steam.wallet_checked_at,
            "wallet_rates": steam.wallet.as_ref().map(|w| json!({
                "steam_fee": w.steam_fee,
                "publisher_fee": w.publisher_fee,
                "min_fee": w.min_fee,
                "increment": w.increment,
            })),
            "account_match": account_match,
            "account_match_detail": account_match_detail,
        })
    }

    /// `GET /api/v1/steam/state?check=1`：请求一次库存检查会话是否有效，并核验账号真实钱包币种与动态费率。
    pub async fn steam_check(&self) -> Result<Value, AppError> {
        self.require_steam_online()?;
        let session = self.steam_session()?;
        let app_id = self.steam_app_id().await?;
        let valid = self
            .steam_client
            .check_session(&session, app_id)
            .await
            .map_err(convert)?;
        {
            let mut steam = self.steam();
            steam.valid = Some(valid);
            steam.checked_at = Some(now());
        }
        if valid {
            match self.steam_client.wallet_info(&session).await {
                Ok(info) => {
                    let mut steam = self.steam();
                    steam.wallet = Some(info);
                    steam.wallet_error = None;
                    steam.wallet_checked_at = Some(now());
                }
                Err(error) => {
                    let invalid = matches!(error, SteamError::SessionInvalid);
                    {
                        let mut steam = self.steam();
                        steam.wallet = None;
                        steam.wallet_error = Some(error.to_string());
                        steam.wallet_checked_at = Some(now());
                        if invalid {
                            steam.valid = Some(false);
                        }
                    }
                    if invalid {
                        self.log(
                            "steam",
                            "session_invalid",
                            "核验钱包时发现 Steam 会话已失效，请重新登录".to_owned(),
                            json!({}),
                        );
                    }
                }
            }
        } else {
            {
                let mut steam = self.steam();
                steam.wallet = None;
                steam.wallet_error = Some("会话已失效".to_owned());
            }
            self.log(
                "steam",
                "session_invalid",
                "Steam 会话已失效，请重新登录".to_owned(),
                json!({}),
            );
        }
        self.publish_steam();
        Ok(self.steam_state_json())
    }

    /// `POST /api/v1/steam/login`：打开独立的登录窗口。
    pub fn start_steam_login(&self) -> Result<Value, AppError> {
        self.require_steam_online()?;
        self.desktop
            .open_steam_login()
            .map_err(AppError::Disabled)?;
        {
            let mut steam = self.steam();
            steam.login_open = true;
            steam.login_error = None;
        }
        self.log(
            "steam",
            "login_opened",
            "打开 Steam 登录窗口".to_owned(),
            json!({}),
        );
        self.publish_steam();
        Ok(self.steam_state_json())
    }

    /// 登录窗口轮询一次 Cookie：两个会话 Cookie 都出现后建立会话并写入加密文件。
    pub fn poll_steam_login(&self, source: &dyn CookieSource) -> LoginPoll {
        let cookies = match source.steam_cookies() {
            Ok(cookies) => cookies,
            Err(reason) => {
                return LoginPoll::Failed(format!("无法读取登录窗口的 Cookie：{reason}"));
            }
        };
        match self.complete_steam_login(&cookies) {
            Ok(true) => LoginPoll::LoggedIn,
            Ok(false) => LoginPoll::Pending,
            Err(error) => {
                let message = error.to_string();
                let changed = {
                    let mut steam = self.steam();
                    let changed = steam.login_error.as_deref() != Some(message.as_str());
                    steam.login_error = Some(message.clone());
                    changed
                };
                if changed {
                    self.log("steam", "login_failed", message.clone(), json!({}));
                    self.publish_steam();
                }
                LoginPoll::Failed(message)
            }
        }
    }

    /// 由 Cookie 建立会话并保存；两个 Cookie 尚未都出现时返回 `Ok(false)`。
    pub fn complete_steam_login(&self, cookies: &[(String, String)]) -> Result<bool, AppError> {
        let pairs = cookies.iter().map(|(n, v)| (n.as_str(), v.as_str()));
        let session = match SteamSession::from_cookies(pairs, UtcTime::now()) {
            Ok(Some(session)) => session,
            Ok(None) => return Ok(false),
            Err(error) => return Err(AppError::SteamFailed(error.to_string())),
        };
        session.save(&self.store).map_err(convert)?;
        let masked = session.steam_id().masked();
        {
            let mut steam = self.steam();
            steam.clear_session();
            steam.session = Some(session);
            steam.valid = Some(true);
            steam.checked_at = Some(now());
            steam.quotes.clear();
        }
        self.log(
            "steam",
            "logged_in",
            format!("已登录 Steam 账号 {masked}"),
            json!({ "account": masked }),
        );
        self.publish_steam();
        Ok(true)
    }

    /// 登录窗口已关闭（登录完成或用户关闭）。清理 WebView2 目录在后台线程异步重试，不阻塞 UI 线程。
    pub fn steam_login_closed(self: &Arc<Self>) {
        let retry_clear = {
            let mut steam = self.steam();
            steam.login_open = false;
            std::mem::take(&mut steam.pending_webview_clear)
        };
        if retry_clear {
            let app = Arc::clone(self);
            let _ = std::thread::Builder::new()
                .name("steam-webview-clear".to_owned())
                .spawn(move || {
                    if let Err(error) = app.clear_webview_with_retry() {
                        app.log(
                            "steam",
                            "webview_clear_failed",
                            format!("无法删除 Steam 登录窗口的数据目录：{error}"),
                            json!({}),
                        );
                    }
                });
        }
        self.publish_steam();
    }

    /// 窗口刚关闭时 WebView2 的浏览器进程可能仍占用数据目录，最多重试约 2 秒。
    fn clear_webview_with_retry(&self) -> Result<bool, deskrawl_store::StoreError> {
        let mut attempt = 0;
        loop {
            match self.store.clear_steam_webview() {
                Ok(done) => return Ok(done),
                Err(error) if attempt >= 10 => return Err(error),
                Err(_) => {
                    attempt += 1;
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        }
    }

    /// 登录窗口无法创建：记录原因并视为已关闭。
    pub fn steam_login_unavailable(&self, reason: &str) {
        let message = format!("无法打开 Steam 登录窗口：{reason}");
        {
            let mut steam = self.steam();
            steam.login_open = false;
            steam.login_error = Some(message.clone());
        }
        self.log("steam", "login_failed", message, json!({}));
        self.publish_steam();
    }

    /// `POST /api/v1/steam/logout`：删除会话文件、清空内存会话与登录窗口的数据目录。
    pub fn steam_logout(&self) -> Result<Value, AppError> {
        self.desktop.close_steam_login();
        let removed = SteamSession::delete(&self.store).map_err(convert)?;
        let login_open = {
            let mut steam = self.steam();
            steam.clear_session();
            steam.quotes.clear();
            steam.login_open
        };
        let cleared = match self.store.clear_steam_webview() {
            Ok(_) => true,
            Err(error) => {
                // 窗口刚收到关闭请求时 WebView2 可能仍占用文件；窗口关闭后再删一次。
                self.steam().pending_webview_clear = login_open;
                self.log(
                    "steam",
                    "webview_clear_failed",
                    format!("无法删除 Steam 登录窗口的数据目录：{error}"),
                    json!({}),
                );
                false
            }
        };
        self.log(
            "steam",
            "logged_out",
            "已退出 Steam 登录".to_owned(),
            json!({ "session_file_removed": removed, "webview_cleared": cleared }),
        );
        self.publish_steam();
        let mut value = self.steam_state_json();
        if let Value::Object(map) = &mut value {
            map.insert("session_file_removed".to_owned(), json!(removed));
            map.insert("webview_cleared".to_owned(), json!(cleared));
        }
        Ok(value)
    }

    // ---- 库存 ----

    /// `GET /api/v1/steam/inventory`：内存缓存 5 分钟，`refresh` 时强制重新读取。
    pub async fn steam_inventory(&self, refresh: bool) -> Result<Value, AppError> {
        self.require_steam_online()?;
        let fresh = {
            let steam = self.steam();
            steam
                .inventory
                .as_ref()
                .is_some_and(|c| c.at.elapsed() < INVENTORY_TTL)
        };
        let session = self.steam_session()?;
        if refresh || !fresh {
            let app_id = self.steam_app_id().await?;
            let inventory = self
                .steam_client
                .inventory(&session, app_id)
                .await
                .map_err(|e| self.steam_failure(e))?;
            let count = inventory.items.len();
            {
                let mut steam = self.steam();
                steam.inventory = Some(CachedInventory {
                    at: Instant::now(),
                    fetched_at: now(),
                    inventory,
                });
                steam.valid = Some(true);
                steam.checked_at = Some(now());
            }
            self.log(
                "steam",
                "inventory_fetched",
                format!("读取 Steam 库存：{count} 件"),
                json!({ "count": count }),
            );
            self.publish_steam();
            return self.inventory_json(false);
        }
        self.inventory_json(true)
    }

    fn inventory_json(&self, cached: bool) -> Result<Value, AppError> {
        // 先取物品目录与语言（内部状态锁），再取 Steam 状态锁，不同时持有。
        let (defs, language, catalog) = {
            let inner = self.inner();
            let language = effective_language(&inner);
            (
                inner
                    .item_catalog
                    .as_ref()
                    .map(|c| c.steam_item_defs.clone()),
                language,
                inner.item_catalog.clone(),
            )
        };
        let mut by_def: HashMap<u32, (String, bool)> = HashMap::new();
        for (asset, ids) in defs.iter().flatten() {
            if let Some(id) = ids.normal {
                by_def.entry(id).or_insert_with(|| (asset.clone(), false));
            }
            if let Some(id) = ids.black_mist {
                by_def.entry(id).or_insert_with(|| (asset.clone(), true));
            }
        }
        let steam = self.steam();
        let cache = steam
            .inventory
            .as_ref()
            .ok_or_else(|| AppError::SteamNotReady("尚未读取 Steam 库存".to_owned()))?;
        let items: Vec<Value> = cache
            .inventory
            .items
            .iter()
            .map(|item| {
                let game = item.item_def.and_then(|id| by_def.get(&id));
                let game_name = game
                    .zip(catalog.as_ref())
                    .zip(language.as_deref())
                    .and_then(|(((asset, _), catalog), language)| {
                        catalog.item_name(asset, language)
                    });
                let mut value = json!(item);
                if let Value::Object(map) = &mut value {
                    map.insert("game_asset".to_owned(), json!(game.map(|g| &g.0)));
                    map.insert("game_black_mist".to_owned(), json!(game.map(|g| g.1)));
                    map.insert("game_name".to_owned(), json!(game_name));
                }
                value
            })
            .collect();
        Ok(json!({
            "app_id": cache.inventory.app_id,
            "fetched_at": cache.fetched_at,
            "cached": cached,
            "truncated": cache.inventory.truncated,
            "total": cache.inventory.total,
            "pages": cache.inventory.pages,
            "items": items,
        }))
    }

    // ---- 行情 ----

    /// `GET /api/v1/market/settings`。
    pub fn market_settings_json(&self) -> Value {
        json!(self.inner().settings.market)
    }

    /// `POST /api/v1/market/quotes`：只查询已读取库存中出现过的市场名称，结果缓存 10 分钟。
    pub async fn market_quotes(&self, names: Vec<String>) -> Result<Value, AppError> {
        self.require_steam_online()?;
        if names.is_empty() || names.len() > MAX_STEAM_ITEMS {
            return Err(AppError::InvalidRequest(format!(
                "market_hash_names 应为 1–{MAX_STEAM_ITEMS} 个名称"
            )));
        }
        let mut unique = Vec::new();
        for name in names {
            if !unique.contains(&name) {
                unique.push(name);
            }
        }
        let (app_id, known) = {
            let steam = self.steam();
            let cache = steam.inventory.as_ref().ok_or_else(|| {
                AppError::SteamNotReady(
                    "请先读取 Steam 库存；行情只查询库存中出现过的物品".to_owned(),
                )
            })?;
            let known: BTreeSet<String> = cache
                .inventory
                .items
                .iter()
                .filter_map(|i| i.market_hash_name.clone())
                .collect();
            (cache.inventory.app_id, known)
        };
        let unknown: Vec<&String> = unique.iter().filter(|n| !known.contains(*n)).collect();
        if !unknown.is_empty() {
            return Err(AppError::InvalidRequest(format!(
                "以下名称不在已读取的 Steam 库存中：{}",
                unknown
                    .iter()
                    .map(|n| n.as_str())
                    .collect::<Vec<_>>()
                    .join("、")
            )));
        }
        // 优先使用已核验的真实钱包币种查询行情，避免与出售预览币种不一致导致低价提醒失效。
        let currency = self
            .steam()
            .wallet
            .as_ref()
            .map(|w| w.currency)
            .unwrap_or_else(|| self.inner().settings.market.currency);
        let mut results = Vec::new();
        // 遇到限速、离线或重定向后不再发请求，其余名称标记同一原因。
        let mut stop: Option<String> = None;
        let mut fetched = 0usize;
        for name in unique {
            let cached = {
                let steam = self.steam();
                steam
                    .quotes
                    .get(&(currency, name.clone()))
                    .filter(|c| c.at.elapsed() < QUOTE_TTL)
                    .map(|c| (c.quote.clone(), c.fetched_at.clone()))
            };
            if let Some((quote, fetched_at)) = cached {
                results.push(quote_json(&quote, &fetched_at, true));
                continue;
            }
            if let Some(reason) = &stop {
                results.push(json!({ "market_hash_name": name, "error": reason }));
                continue;
            }
            match self.steam_client.quote(app_id, currency, &name).await {
                Ok(quote) => {
                    fetched += 1;
                    let fetched_at = now();
                    results.push(quote_json(&quote, &fetched_at, false));
                    self.steam().quotes.insert(
                        (currency, name),
                        CachedQuote {
                            at: Instant::now(),
                            fetched_at,
                            quote,
                        },
                    );
                }
                Err(error) => {
                    let halt = matches!(
                        error,
                        SteamError::RateLimited { .. } | SteamError::Offline | SteamError::Redirect
                    );
                    let message = convert(error).to_string();
                    if halt {
                        stop = Some(message.clone());
                    }
                    results.push(json!({ "market_hash_name": name, "error": message }));
                }
            }
        }
        if fetched > 0 {
            self.log(
                "steam",
                "quotes_fetched",
                format!("查询行情 {fetched} 项"),
                json!({ "count": fetched, "currency": currency }),
            );
        }
        Ok(json!({ "currency": currency, "quotes": results }))
    }

    // ---- 出售 ----

    fn plan_sale(&self, items: &[SaleItem]) -> Result<SalePlan, AppError> {
        if items.is_empty() || items.len() > MAX_STEAM_ITEMS {
            return Err(AppError::InvalidRequest(format!(
                "items 应为 1–{MAX_STEAM_ITEMS} 项"
            )));
        }
        let steam = self.steam();
        let wallet = steam.wallet.as_ref().ok_or_else(|| {
            let reason = steam
                .wallet_error
                .as_deref()
                .unwrap_or("尚未完成 Steam 钱包币种与费率核验");
            AppError::SteamNotReady(format!("{reason}，请先点击“检查会话”完成核验"))
        })?;
        let default_policy = wallet
            .policy_for_item(None)
            .map_err(AppError::SteamFailed)?;
        let cache = steam
            .inventory
            .as_ref()
            .ok_or_else(|| AppError::SteamNotReady("请先读取 Steam 库存".to_owned()))?;
        let mut seen = BTreeSet::new();
        let mut lines = Vec::new();
        for (index, request) in items.iter().enumerate() {
            let field = format!("items[{index}]");
            if !seen.insert(request.assetid.as_str()) {
                return Err(AppError::InvalidRequest(format!(
                    "{field}：assetid {} 重复",
                    request.assetid
                )));
            }
            let item = cache
                .inventory
                .items
                .iter()
                .find(|i| i.assetid == request.assetid)
                .ok_or_else(|| {
                    AppError::InvalidRequest(format!(
                        "{field}：assetid {} 不在已读取的 Steam 库存中",
                        request.assetid
                    ))
                })?;
            let market_hash_name = item
                .market_hash_name
                .clone()
                .filter(|_| item.marketable)
                .ok_or_else(|| {
                    AppError::InvalidRequest(format!(
                        "{field}：assetid {} 不能在社区市场出售",
                        request.assetid
                    ))
                })?;
            if request.buyer_price == 0 || request.buyer_price > MAX_PRICE {
                return Err(AppError::InvalidRequest(format!(
                    "{field}：buyer_price 超出范围"
                )));
            }
            // M10c：具体商品有明确发行商费率时优先使用，非法值直接拒绝而不猜测。
            let policy = wallet
                .policy_for_item(item.publisher_fee)
                .map_err(|e| AppError::InvalidRequest(format!("{field}：{e}")))?;
            let fees = seller_price_with_policy(request.buyer_price, policy).ok_or_else(|| {
                AppError::InvalidRequest(format!(
                    "{field}：买家价 {} 低于最低可上架价格",
                    request.buyer_price
                ))
            })?;
            let median = steam
                .quotes
                .get(&(wallet.currency, market_hash_name.clone()))
                .and_then(|c| c.quote.median_price);
            let warning = median
                .filter(|&m| u128::from(fees.buyer) * 2 < u128::from(m))
                .map(|_| "far_below_median");
            lines.push(SaleLine {
                assetid: item.assetid.clone(),
                contextid: item.contextid.clone(),
                market_hash_name,
                name: item.name.clone(),
                requested: request.buyer_price,
                fees,
                median,
                warning,
            });
        }
        let total_seller = lines.iter().map(|l| l.fees.seller).sum();
        let total_buyer = lines.iter().map(|l| l.fees.buyer).sum();
        Ok(SalePlan {
            app_id: cache.inventory.app_id,
            currency: wallet.currency,
            rates: default_policy.rates,
            lines,
            total_seller,
            total_buyer,
        })
    }

    /// `POST /api/v1/auction/preview`：每项的卖家实得、两项手续费、合计与中位价对照。
    pub fn auction_preview(&self, items: &[SaleItem]) -> Result<Value, AppError> {
        self.require_steam_online()?;
        let ref_currency = self.inner().settings.market.currency;
        let plan = self.plan_sale(items)?;
        let (account_match, account_match_detail) = self.account_match_status();
        let lines: Vec<Value> = plan
            .lines
            .iter()
            .map(|line| {
                json!({
                    "assetid": line.assetid,
                    "market_hash_name": line.market_hash_name,
                    "name": line.name,
                    "requested_buyer_price": line.requested,
                    "buyer_price": line.fees.buyer,
                    "seller_price": line.fees.seller,
                    "steam_fee": line.fees.steam_fee,
                    "publisher_fee": line.fees.publisher_fee,
                    "median_price": line.median,
                    "warning": line.warning,
                })
            })
            .collect();
        let sold_before = self.steam_sold_before()?;
        Ok(json!({
            "items": lines,
            "total_seller": plan.total_seller,
            "total_buyer": plan.total_buyer,
            "currency": plan.currency,
            "currency_label": currency_label(plan.currency),
            "reference_currency": ref_currency,
            "currency_mismatch": plan.currency != ref_currency,
            "account_match": account_match,
            "account_match_detail": account_match_detail,
            "app_id": plan.app_id,
            "rates": {
                "steam_fee": plan.rates.steam_ppm() as f64 / 1e6,
                "publisher_fee": plan.rates.publisher_ppm() as f64 / 1e6,
            },
            "first_sale": !sold_before,
        }))
    }

    /// 本数据目录中是否已有成功上架（含等待手机确认）的出售回执（结果缓存）。
    fn steam_sold_before(&self) -> Result<bool, AppError> {
        if let Some(done) = self.steam().sold_before {
            return Ok(done);
        }
        let mut before: Option<String> = None;
        let done = 'scan: loop {
            let page = self
                .store
                .list_receipts(deskrawl_store::MAX_RECEIPT_LIMIT, before.as_deref())?;
            let Some(last) = page.last() else {
                break false;
            };
            for file in &page {
                let Ok(value) = &file.content else { continue };
                let sold = value["items"].as_array().is_some_and(|items| {
                    items.iter().any(|i| {
                        i["outcome"] == "listed" || i["outcome"] == "awaiting_mobile_confirmation"
                    })
                });
                if value["source"] == "steam" && value["action"] == "sell" && sold {
                    break 'scan true;
                }
            }
            before = Some(last.id.clone());
        };
        self.steam().sold_before = Some(done);
        Ok(done)
    }

    /// `POST /api/v1/auction/start`：核对合计后逐项上架；返回操作 ID 与回执 ID。
    ///
    /// 任一项失败，其余项标为 `skipped`。同一数据目录第一次出售只允许 1 项。
    pub async fn start_auction(
        self: &Arc<Self>,
        items: &[SaleItem],
        expected_total: u64,
    ) -> Result<(String, String), AppError> {
        self.start_auction_checked(items, expected_total, None)
            .await
    }

    /// 核对合计与可选币种后逐项上架（防止预览后切换币种错价上架）。
    pub async fn start_auction_checked(
        self: &Arc<Self>,
        items: &[SaleItem],
        expected_total: u64,
        expected_currency: Option<u32>,
    ) -> Result<(String, String), AppError> {
        self.require_steam_online()?;
        let session = self.steam_session()?;
        let (account_match, account_match_detail) = self.account_match_status();
        if account_match == "mismatch" {
            return Err(AppError::Conflict(account_match_detail));
        }
        let plan = self.plan_sale(items)?;
        if let Some(expected) = expected_currency
            && plan.currency != expected
        {
            return Err(AppError::StalePreview(format!(
                "确认的币种代码为 {expected}，当前设置币种代码为 {}，请重新预览确认",
                plan.currency
            )));
        }
        if plan.total_seller != expected_total {
            return Err(AppError::StalePreview(format!(
                "确认的卖家实得合计为 {expected_total}，按当前库存与费率计算为 {}",
                plan.total_seller
            )));
        }
        if plan.lines.len() != 1 && !self.steam_sold_before()? {
            return Err(AppError::FirstApplySingle(plan.lines.len()));
        }
        self.require_idle()?;
        let receipt_id = self.store.new_receipt_id()?;
        let actions = plan
            .lines
            .iter()
            .map(|line| SteamAction::Sell {
                assetid: line.assetid.clone(),
                buyer_price: line.fees.buyer,
                seller_price: line.fees.seller,
                steam_fee: line.fees.steam_fee,
                publisher_fee: line.fees.publisher_fee,
            })
            .collect();
        let account = SteamAccount {
            account: session.steam_id().masked(),
            app_id: plan.app_id,
            currency: Some(plan.currency),
        };
        let receipt = SteamReceipt::new(receipt_id.clone(), "sell", account, actions);
        // 先占操作槽再写回执，避免并发冲突在磁盘遗留孤儿 running 回执。
        let op = self.begin_with_receipt("steam_sell", &receipt_id)?;
        if let Err(err) = self.store.write_receipt(&receipt_id, &receipt.to_value()) {
            self.finish(&op.id, Err(format!("无法写入出售回执：{err}")));
            return Err(AppError::from_store(err));
        }
        let app = Arc::clone(self);
        let id = op.id.clone();
        tokio::spawn(async move {
            let result = app.run_sell(session, plan, receipt).await;
            app.finish(&id, result);
        });
        Ok((op.id, receipt_id))
    }

    async fn run_sell(
        &self,
        session: SteamSession,
        plan: SalePlan,
        mut receipt: SteamReceipt,
    ) -> Result<String, String> {
        let mut failed = false;
        for (index, line) in plan.lines.iter().enumerate() {
            let started_at = now();
            let (outcome, error) = if failed {
                ("skipped", None)
            } else {
                match self
                    .steam_client
                    .sell(
                        &session,
                        plan.app_id,
                        &line.contextid,
                        &line.assetid,
                        line.fees.seller,
                    )
                    .await
                {
                    Ok(SellOutcome::Listed) => ("listed", None),
                    Ok(SellOutcome::AwaitingMobileConfirmation) => {
                        ("awaiting_mobile_confirmation", None)
                    }
                    Err(error) => {
                        failed = true;
                        ("failed", Some(self.steam_failure(error).to_string()))
                    }
                }
            };
            if let Some(item) = receipt.items.get_mut(index) {
                item.outcome = outcome;
                item.error.clone_from(&error);
                item.started_at = started_at;
                item.finished_at = now();
            }
            self.log(
                "steam",
                "sell_item",
                format!(
                    "上架 assetid {}（买家价 {}，卖家实得 {}）：{outcome}",
                    line.assetid, line.fees.buyer, line.fees.seller
                ),
                json!({
                    "receipt": receipt.id,
                    "assetid": line.assetid,
                    "buyer_price": line.fees.buyer,
                    "seller_price": line.fees.seller,
                    "outcome": outcome,
                    "error": error,
                }),
            );
            let _ = self.store.write_receipt(&receipt.id, &receipt.to_value());
        }
        receipt.finish();
        let listed = receipt
            .items
            .iter()
            .any(|i| i.outcome == "listed" || i.outcome == "awaiting_mobile_confirmation");
        {
            let mut steam = self.steam();
            if listed {
                steam.sold_before = Some(true);
            }
            // 上架后的物品不再出现在库存中。
            steam.inventory = None;
            steam.listings = None;
        }
        self.finish_steam_receipt(&receipt)
    }

    fn finish_steam_receipt(&self, receipt: &SteamReceipt) -> Result<String, String> {
        self.log(
            "steam",
            "batch",
            receipt.summary_text(),
            json!({
                "receipt": receipt.id,
                "action": receipt.action,
                "outcome": receipt.outcome,
                "summary": receipt.summary,
            }),
        );
        let saved = self.store.write_receipt(&receipt.id, &receipt.to_value());
        self.emit("receipt", json!({ "id": receipt.id }).to_string());
        self.publish_steam();
        let mut message = format!("{}；回执 {}", receipt.summary_text(), receipt.id);
        if let Err(error) = saved {
            message.push_str(&format!("（回执保存失败：{error}）"));
        }
        if receipt.outcome == "ok" {
            Ok(message)
        } else {
            Err(message)
        }
    }

    // ---- 挂单与撤单 ----

    /// `GET /api/v1/auction/state`：读取挂单，只返回本游戏的挂单。
    pub async fn auction_state(&self) -> Result<Value, AppError> {
        self.require_steam_online()?;
        let session = self.steam_session()?;
        let app_id = self.steam_app_id().await?;
        let listings = self
            .steam_client
            .listings(&session)
            .await
            .map_err(|e| self.steam_failure(e))?;
        // 严格只保留 app_id 明确等于本游戏的挂单，缺失 app_id 时绝不放行。
        let listings: Vec<Listing> = listings
            .into_iter()
            .filter(|l| l.app_id == Some(app_id))
            .collect();
        let fetched_at = now();
        let value = json!({ "app_id": app_id, "fetched_at": fetched_at, "listings": listings });
        self.steam().listings = Some(listings);
        Ok(value)
    }

    /// `POST /api/v1/auction/cancel`：逐项撤销最近一次读取到的挂单；返回操作 ID 与回执 ID。
    pub async fn start_cancel(
        self: &Arc<Self>,
        listing_ids: Vec<String>,
    ) -> Result<(String, String), AppError> {
        if listing_ids.is_empty() || listing_ids.len() > MAX_STEAM_ITEMS {
            return Err(AppError::InvalidRequest(format!(
                "listing_ids 应为 1–{MAX_STEAM_ITEMS} 个"
            )));
        }
        let mut seen = BTreeSet::new();
        for id in &listing_ids {
            if !is_digits(id) {
                return Err(AppError::InvalidRequest(format!("挂单 ID {id:?} 无效")));
            }
            if !seen.insert(id.as_str()) {
                return Err(AppError::InvalidRequest(format!("挂单 ID {id} 重复")));
            }
        }
        self.require_steam_online()?;
        let session = self.steam_session()?;
        {
            let steam = self.steam();
            let known = steam
                .listings
                .as_ref()
                .ok_or_else(|| AppError::SteamNotReady("请先读取挂单列表".to_owned()))?;
            if let Some(missing) = listing_ids
                .iter()
                .find(|id| !known.iter().any(|l| &l.listing_id == *id))
            {
                return Err(AppError::InvalidRequest(format!(
                    "挂单 {missing} 不在最近读取的挂单列表中"
                )));
            }
        }
        let app_id = self.steam_app_id().await?;
        self.require_idle()?;
        let receipt_id = self.store.new_receipt_id()?;
        let actions = listing_ids
            .iter()
            .map(|id| SteamAction::CancelListing {
                listing_id: id.clone(),
            })
            .collect();
        let account = SteamAccount {
            account: session.steam_id().masked(),
            app_id,
            currency: None,
        };
        let receipt = SteamReceipt::new(receipt_id.clone(), "cancel_listing", account, actions);
        let op = self.begin_with_receipt("steam_cancel", &receipt_id)?;
        if let Err(err) = self.store.write_receipt(&receipt_id, &receipt.to_value()) {
            self.finish(&op.id, Err(format!("无法写入撤单回执：{err}")));
            return Err(AppError::from_store(err));
        }
        let app = Arc::clone(self);
        let id = op.id.clone();
        tokio::spawn(async move {
            let result = app.run_cancel(session, listing_ids, receipt).await;
            app.finish(&id, result);
        });
        Ok((op.id, receipt_id))
    }

    async fn run_cancel(
        &self,
        session: SteamSession,
        listing_ids: Vec<String>,
        mut receipt: SteamReceipt,
    ) -> Result<String, String> {
        let mut failed = false;
        for (index, listing_id) in listing_ids.iter().enumerate() {
            let started_at = now();
            let (outcome, error) = if failed {
                ("skipped", None)
            } else {
                match self.steam_client.cancel(&session, listing_id).await {
                    Ok(()) => ("ok", None),
                    Err(error) => {
                        failed = true;
                        ("failed", Some(self.steam_failure(error).to_string()))
                    }
                }
            };
            if let Some(item) = receipt.items.get_mut(index) {
                item.outcome = outcome;
                item.error.clone_from(&error);
                item.started_at = started_at;
                item.finished_at = now();
            }
            self.log(
                "steam",
                "cancel_item",
                format!("撤销挂单 {listing_id}：{outcome}"),
                json!({
                    "receipt": receipt.id,
                    "listing_id": listing_id,
                    "outcome": outcome,
                    "error": error,
                }),
            );
            let _ = self.store.write_receipt(&receipt.id, &receipt.to_value());
        }
        receipt.finish();
        {
            let mut steam = self.steam();
            steam.listings = None;
            steam.inventory = None;
        }
        self.finish_steam_receipt(&receipt)
    }
}

fn quote_json(quote: &Quote, fetched_at: &str, cached: bool) -> Value {
    let mut value = json!(quote);
    if let Value::Object(map) = &mut value {
        map.insert("fetched_at".to_owned(), json!(fetched_at));
        map.insert("cached".to_owned(), json!(cached));
    }
    value
}

/// 解析 `{items:[{assetid, buyer_price}]}`。
pub fn parse_sale_items(map: &Map<String, Value>) -> Result<Vec<SaleItem>, AppError> {
    let list = map
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| AppError::InvalidRequest("items 应为数组".to_owned()))?;
    list.iter()
        .enumerate()
        .map(|(index, entry)| {
            let field = format!("items[{index}]");
            let assetid = entry
                .get("assetid")
                .and_then(Value::as_str)
                .filter(|id| is_digits(id))
                .ok_or_else(|| {
                    AppError::InvalidRequest(format!("{field}.assetid 应为数字字符串"))
                })?;
            let buyer_price = entry
                .get("buyer_price")
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    AppError::InvalidRequest(format!("{field}.buyer_price 应为正整数"))
                })?;
            Ok(SaleItem {
                assetid: assetid.to_owned(),
                buyer_price,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_errors_map_to_api_codes() {
        assert_eq!(convert(SteamError::Offline).code(), "disabled");
        assert_eq!(
            convert(SteamError::RateLimited { retry_after: 7 }),
            AppError::SteamRateLimited(7)
        );
        assert_eq!(
            convert(SteamError::SessionInvalid).code(),
            "steam_login_required"
        );
        assert_eq!(convert(SteamError::Redirect).code(), "steam_failed");
        assert_eq!(
            convert(SteamError::Http {
                endpoint: "x",
                status: 500
            })
            .code(),
            "steam_failed"
        );
        assert_eq!(
            convert(SteamError::InvalidInput("x".to_owned())).code(),
            "invalid_request"
        );
    }

    #[test]
    fn sale_items_are_parsed_strictly() {
        let ok = json!({"items": [{"assetid": "12", "buyer_price": 115}]});
        let items = parse_sale_items(ok.as_object().unwrap()).unwrap();
        assert_eq!(
            (items[0].assetid.as_str(), items[0].buyer_price),
            ("12", 115)
        );
        for bad in [
            json!({}),
            json!({"items": [{"assetid": 12, "buyer_price": 1}]}),
            json!({"items": [{"assetid": "../1", "buyer_price": 1}]}),
            json!({"items": [{"assetid": "1", "buyer_price": -1}]}),
            json!({"items": [{"assetid": "1", "buyer_price": 1.5}]}),
        ] {
            assert!(parse_sale_items(bad.as_object().unwrap()).is_err(), "{bad}");
        }
    }

    #[test]
    fn receipt_summary_and_outcome() {
        let account = SteamAccount {
            account: "*************1234".to_owned(),
            app_id: 480,
            currency: Some(23),
        };
        let mut receipt = SteamReceipt::new(
            "r".to_owned(),
            "sell",
            account,
            vec![
                SteamAction::Sell {
                    assetid: "1".to_owned(),
                    buyer_price: 115,
                    seller_price: 100,
                    steam_fee: 5,
                    publisher_fee: 10,
                },
                SteamAction::Sell {
                    assetid: "2".to_owned(),
                    buyer_price: 115,
                    seller_price: 100,
                    steam_fee: 5,
                    publisher_fee: 10,
                },
            ],
        );
        receipt.items[0].outcome = "listed";
        receipt.items[1].outcome = "awaiting_mobile_confirmation";
        receipt.finish();
        assert_eq!(receipt.outcome, "ok");
        let value = receipt.to_value();
        assert_eq!(value["source"], "steam");
        assert_eq!(value["mode"], "apply");
        assert_eq!(value["items"][0]["action"]["kind"], "sell");
        assert_eq!(value["items"][0]["action"]["seller_price"], 100);
        assert_eq!(value["summary"]["listed"], 1);
        receipt.items[1].outcome = "failed";
        receipt.finish();
        assert_eq!(receipt.outcome, "failed");
    }
}
