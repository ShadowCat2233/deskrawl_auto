//! M14b 宿主闭环：游戏拍卖行上传与托管联动 Steam 自动出售（`docs/m14b-spec.md`）。
//!
//! 核心不变量：
//! - 三层日志（`auction-pending.json` / `auction-upload-intents.json` / `steam-sale-journal.json`）
//!   存于 `<数据目录>/runtime/auction/`，全部经 `deskrawl_store::write_json_atomic` 原子替换；
//! - **任何上传 / 本地移除 / Steam 上架请求发送前先落盘成功**；日志解析或结构校验失败立即冻结写入；
//! - 异常、超时、重启后**只核验绝不重发**：`AuctionUploadStart` 对每个 `intent_id` 只发一次，
//!   `AuctionLocalRemove` 通过落盘的 `local_remove_attempted` 最多尝试一次，`sell` 对 `submitting`
//!   状态恢复只做只读核对（找不到正向挂牌证据时转 `stalled` 交人工）；
//! - 自动上传/出售只看七类互斥名单（默认空）与强制保留（优先于类别），手动上架不受自动名单约束
//!   但绝不突破 `gpc` 原生可交易底线，也绝不自动搬运仓库物品。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use deskrawl_core::auction::{AuctionCandidateInput, evaluate_auction_candidate};
use deskrawl_core::market::{FeePolicy, buyer_price_with_policy, seller_price_with_policy};
use deskrawl_exec_proto::{Command as ExecCommand, M14QueryKind, Outcome as ProtoOutcome};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::AppError;
use crate::executor::{ExecSession, SendOutcome};
use deskrawl_steam::{SellOutcome, SteamError};

use super::{App, GameState, lock};

/// 异步网关返回的装箱 Future 别名（避免 `type_complexity` 并方便外部测试实现 trait）。
pub type M14BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

const LAYER_SCHEMA: u32 = 1;
const BASELINE_TTL_MS: u64 = 600_000;
const MANUAL_PREVIEW_TTL_MS: u64 = 60_000;
const BASELINE_MATCH_TIMEOUT_MS: u64 = 30 * 60 * 1_000;
const STEAM_SELL_MIN_INTERVAL_MS: u64 = 2_000;
const RATE_LIMIT_DEFAULT_BACKOFF_MS: u64 = 60_000;

/// 网关返回的钱包/会话参数（不含 Cookie，便于假实现构造）。
#[derive(Debug, Clone)]
pub struct M14WalletLite {
    /// Steam AppID。
    pub app_id: u32,
    /// 钱包真实币种代码。
    pub currency: u32,
    /// 动态费率策略。
    pub policy: FeePolicy,
    /// SteamID64 数字串（用于账号指纹与基线记录）。
    pub steamid: String,
}

/// 网关返回的 Steam 库存条目精简视图。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M14AssetLite {
    /// Steam `assetid`。
    pub assetid: String,
    /// 库存上下文 ID（上架参数）。
    pub contextid: String,
    /// 市场名称（若有）。
    pub market_hash_name: Option<String>,
    /// 游戏物品定义编号 `item_def`（若有）。
    pub item_def: Option<u32>,
    /// 是否可市场交易。
    pub marketable: bool,
}

/// 网关返回的 Steam 挂单精简视图。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M14ListingLite {
    /// 挂单 ID。
    pub listing_id: String,
    /// 对应资产 ID。
    pub assetid: Option<String>,
    /// 市场名称。
    pub market_hash_name: Option<String>,
    /// 是否仍在等待手机确认（未正式上市场）。
    pub awaiting_confirmation: bool,
}

/// Steam 上架结果（正向结果由网关给出，宿主仍需 `listings` 核验）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum M14SellOutcome {
    /// 接口报告已上架（仍需 `listings` 确认）。
    Listed,
    /// 需手机确认（绝不直接当已挂牌或已成交）。
    PendingConfirm,
}

/// Steam 上架错误分类（驱动 429 退避与停写）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum M14SellError {
    /// 429 / 限速退避，附建议等待秒数。
    RateLimited(u64),
    /// 离线或网络关闭。
    Offline,
    /// 其他明确失败。
    Failed(String),
}

/// Steam 能力网关（生产实现委托 `App.steam_client`，测试注入假实现精确统计 `sell` 次数）。
pub trait M14SteamApi: Send + Sync {
    /// 核验会话有效、游戏账号与 Steam 账号一致，并返回钱包币种与费率策略。
    fn wallet_session<'a>(
        &'a self,
        app: &'a App,
    ) -> M14BoxFuture<'a, Result<M14WalletLite, String>>;
    /// 拉取当前 Steam 库存资产列表。
    fn fetch_inventory<'a>(
        &'a self,
        app: &'a App,
        app_id: u32,
    ) -> M14BoxFuture<'a, Result<Vec<M14AssetLite>, String>>;
    /// 查询公开行情买方支付价（最低在售价或最高求购价；不可用时返回 `Ok(None)`）。
    fn quote_buyer_price<'a>(
        &'a self,
        app: &'a App,
        app_id: u32,
        currency: u32,
        market_hash_name: &'a str,
        mode: &'a str,
    ) -> M14BoxFuture<'a, Result<Option<u64>, String>>;
    /// 拉取当前 Steam 挂单列表（只读）。
    fn listings<'a>(
        &'a self,
        app: &'a App,
    ) -> M14BoxFuture<'a, Result<Vec<M14ListingLite>, String>>;
    /// 执行一次上架写请求。
    fn sell<'a>(
        &'a self,
        app: &'a App,
        app_id: u32,
        contextid: &'a str,
        assetid: &'a str,
        seller_price: u64,
    ) -> M14BoxFuture<'a, Result<M14SellOutcome, M14SellError>>;
    /// 当前客户端剩余退避毫秒数（0 表示无退避）。
    fn backoff_ms<'a>(&'a self, app: &'a App) -> M14BoxFuture<'a, u64>;
    /// 客户端是否处于离线状态。
    fn is_offline(&self, app: &App) -> bool;
}

/// 生产网关：直接调用 `App.steam_client`。
pub struct ProdM14SteamGateway;

impl M14SteamApi for ProdM14SteamGateway {
    fn wallet_session<'a>(
        &'a self,
        app: &'a App,
    ) -> M14BoxFuture<'a, Result<M14WalletLite, String>> {
        Box::pin(async move {
            let session = app.steam_session().map_err(|e| e.to_string())?;
            let app_id = app.steam_app_id().await.map_err(|e| e.to_string())?;
            let (match_tag, detail) = app.account_match_status();
            if match_tag != "match" {
                return Err(format!("账号一致性核验未通过：{detail}"));
            }
            let wallet = app
                .steam_client
                .wallet_info(&session)
                .await
                .map_err(|e| format!("读取 Steam 钱包失败：{e}"))?;
            let policy = wallet.policy_for_item(None).map_err(|e| e.to_string())?;
            Ok(M14WalletLite {
                app_id,
                currency: wallet.currency,
                policy,
                steamid: session.steam_id().digits().to_owned(),
            })
        })
    }

    fn fetch_inventory<'a>(
        &'a self,
        app: &'a App,
        app_id: u32,
    ) -> M14BoxFuture<'a, Result<Vec<M14AssetLite>, String>> {
        Box::pin(async move {
            let session = app.steam_session().map_err(|e| e.to_string())?;
            let inv = app
                .steam_client
                .inventory(&session, app_id)
                .await
                .map_err(|e| format!("读取 Steam 库存失败：{e}"))?;
            Ok(inv
                .items
                .into_iter()
                .map(|it| M14AssetLite {
                    assetid: it.assetid,
                    contextid: it.contextid,
                    market_hash_name: it.market_hash_name,
                    item_def: it.item_def,
                    marketable: it.marketable,
                })
                .collect())
        })
    }

    fn quote_buyer_price<'a>(
        &'a self,
        app: &'a App,
        app_id: u32,
        currency: u32,
        market_hash_name: &'a str,
        mode: &'a str,
    ) -> M14BoxFuture<'a, Result<Option<u64>, String>> {
        Box::pin(async move {
            if mode != "lowest_listing" && mode != "highest_buy_order" {
                return Ok(None);
            }
            let quote = app
                .steam_client
                .quote(app_id, currency, market_hash_name)
                .await
                .map_err(|e| format!("查询行情失败：{e}"))?;
            if !quote.success {
                return Ok(None);
            }
            // 公开 priceoverview 不提供最高求购价：highest_buy_order 模式缺失求购价时不静默降级。
            if mode == "highest_buy_order" {
                return Ok(None);
            }
            Ok(quote.lowest_price.filter(|p| *p > 0))
        })
    }

    fn listings<'a>(
        &'a self,
        app: &'a App,
    ) -> M14BoxFuture<'a, Result<Vec<M14ListingLite>, String>> {
        Box::pin(async move {
            let session = app.steam_session().map_err(|e| e.to_string())?;
            let list = app
                .steam_client
                .listings(&session)
                .await
                .map_err(|e| format!("读取 Steam 挂单失败：{e}"))?;
            Ok(list
                .into_iter()
                .map(|l| M14ListingLite {
                    listing_id: l.listing_id,
                    assetid: l.assetid,
                    market_hash_name: l.market_hash_name,
                    awaiting_confirmation: l.awaiting_confirmation,
                })
                .collect())
        })
    }

    fn sell<'a>(
        &'a self,
        app: &'a App,
        app_id: u32,
        contextid: &'a str,
        assetid: &'a str,
        seller_price: u64,
    ) -> M14BoxFuture<'a, Result<M14SellOutcome, M14SellError>> {
        Box::pin(async move {
            let session = app
                .steam_session()
                .map_err(|e| M14SellError::Failed(e.to_string()))?;
            match app
                .steam_client
                .sell(&session, app_id, contextid, assetid, seller_price)
                .await
            {
                Ok(SellOutcome::Listed) => Ok(M14SellOutcome::Listed),
                Ok(SellOutcome::AwaitingMobileConfirmation) => Ok(M14SellOutcome::PendingConfirm),
                Err(SteamError::RateLimited { retry_after }) => {
                    Err(M14SellError::RateLimited(retry_after))
                }
                Err(SteamError::Http { status: 429, .. }) => Err(M14SellError::RateLimited(60)),
                Err(SteamError::Offline) => Err(M14SellError::Offline),
                Err(other) => Err(M14SellError::Failed(other.to_string())),
            }
        })
    }

    fn backoff_ms<'a>(&'a self, app: &'a App) -> M14BoxFuture<'a, u64> {
        Box::pin(async move {
            app.steam_client
                .backoff_remaining()
                .await
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        })
    }

    fn is_offline(&self, app: &App) -> bool {
        app.steam_client.is_offline() || app.offline()
    }
}

// ---- 三层日志模型 ----

/// 第一层：游戏上传在途记录（`auction-pending.json`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingUpload {
    /// 唯一意图 ID。
    pub intent_id: String,
    /// 背包 `ItemUid`。
    pub item_uid: String,
    /// 服务器实例编号 `InstanceId`。
    pub instance_id: String,
    /// 规划时背包格下标。
    pub slot_index_at_plan: u32,
    /// 基础物品 ID/资源名。
    pub base_item_id: String,
    /// 稀有度文本。
    pub rarity: String,
    /// 物品等级。
    pub item_level: i32,
    /// 来源：`auto` 或 `manual`。
    pub source: String,
    /// 是否联动 Steam 出售（受上传/出售开关与 Steam 核验约束）。
    pub also_sell_steam: bool,
    /// 状态：`intent` / `sent_unknown` / `server_confirmed` / `done` / `rejected`。
    pub state: String,
    /// 服务器列表是否已见到该实例。
    pub server_list_seen: bool,
    /// 本地背包是否已不见原 `item_uid`。
    pub local_item_gone: bool,
    /// 是否已尝试过本地精确移除（最多一次，落盘先行）。
    pub local_remove_attempted: bool,
    /// 创建时间（Unix 毫秒）。
    pub created_at_ms: u64,
    /// 更新时间（Unix 毫秒）。
    pub updated_at_ms: u64,
    /// 备注/原因。
    pub attempt_note: String,
}

/// 第一层文件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingFile {
    /// schema = 1。
    pub schema: u32,
    /// 记录列表。
    pub records: Vec<PendingUpload>,
}

impl Default for PendingFile {
    fn default() -> Self {
        Self {
            schema: LAYER_SCHEMA,
            records: Vec::new(),
        }
    }
}

/// 第二层：上传完成后向 Steam 新增资产衔接的记录（`auction-upload-intents.json`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UploadIntent {
    /// 对应上传 `intent_id`。
    pub intent_id: String,
    /// 游戏服务器 `instance_id`。
    pub instance_id: String,
    /// 基础物品 ID。
    pub base_item_id: String,
    /// 稀有度文本。
    pub rarity: String,
    /// 物品等级。
    pub item_level: i32,
    /// Steam 市场名称提示（若已知）。
    pub market_hash_name: Option<String>,
    /// Steam `item_def` 提示（若已知）。
    pub steam_def_hint: Option<u32>,
    /// 期望数量，固定 1。
    pub expected_qty: u32,
    /// 创建时间。
    pub created_at_ms: u64,
    /// 上传前 Steam 基线采集时间。
    pub baseline_ts_ms: u64,
    /// 上传前基线包含的精确 `assetid` 集合。
    pub baseline_asset_ids: Vec<String>,
    /// 状态：`awaiting_steam` / `claimed` / `ambiguous` / `abandoned` / `stalled` / `sold`。
    pub state: String,
    /// 唯一认领后的 `assetid`。
    pub assetid: Option<String>,
    /// 认领后的 `contextid`。
    pub contextid: Option<String>,
    /// 备注。
    pub note: String,
}

/// 第二层文件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IntentsFile {
    /// schema = 1。
    pub schema: u32,
    /// 衔接记录列表。
    pub intents: Vec<UploadIntent>,
}

impl Default for IntentsFile {
    fn default() -> Self {
        Self {
            schema: LAYER_SCHEMA,
            intents: Vec::new(),
        }
    }
}

/// 第三层：上传前 Steam 库存基线（有效期 600 秒）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SteamBaseline {
    /// 采集时间（Unix 毫秒）。
    pub captured_at_ms: u64,
    /// SteamID。
    pub steamid: String,
    /// `assetid` → 指纹（`classid/instanceid/item_def` 或 `market_hash_name`）。
    pub items: BTreeMap<String, String>,
    /// 钱包币种代码。
    pub wallet_currency: u32,
}

/// 第三层：Steam 卖单日志记录。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SaleOrder {
    /// 资产 ID。
    pub assetid: String,
    /// 库存上下文 ID。
    pub contextid: String,
    /// 市场名称（报价键）。
    pub market_hash_name: String,
    /// 物品定义 ID 文本。
    pub def_id: String,
    /// 期望卖家实得（最小货币单位）。
    pub expected_net: u64,
    /// 钱包币种代码。
    pub currency: u32,
    /// 状态：`planned` / `submitting` / `pending_confirm` / `listed` / `sold` / `listed_gone` /
    /// `cancelled` / `failed_verified` / `stalled`。
    pub state: String,
    /// 正向确认后的 `listing_id`。
    pub listing_id: Option<String>,
    /// 创建时间。
    pub created_at_ms: u64,
    /// 更新时间。
    pub updated_at_ms: u64,
    /// 备注。
    pub note: String,
    /// 失败重试计数。
    pub retry_count: u32,
}

/// 第三层文件：`steam-sale-journal.json`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SteamSaleJournal {
    /// schema = 1。
    pub schema: u32,
    /// 当前库存基线。
    pub baseline: Option<SteamBaseline>,
    /// `assetid` → 卖单记录。
    pub orders: BTreeMap<String, SaleOrder>,
}

impl Default for SteamSaleJournal {
    fn default() -> Self {
        Self {
            schema: LAYER_SCHEMA,
            baseline: None,
            orders: BTreeMap::new(),
        }
    }
}

/// 三层日志聚合（仅内存视图，每次改动立即原子落盘对应文件）。
pub(crate) struct AuctionJournals {
    /// 第一层。
    pub pending: PendingFile,
    /// 第二层。
    pub intents: IntentsFile,
    /// 第三层。
    pub journal: SteamSaleJournal,
}

/// 手动多选上架预览项。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ManualPreviewItem {
    /// 背包格下标（仓库项为原仓库格号）。
    pub slot_index: u32,
    /// 容器名（`inventory` 或 `storage`）。
    pub container: String,
    /// `ItemUid`（若有）。
    pub uid: String,
    /// `InstanceId`（若有）。
    pub instance_id: String,
    /// 基础资源名。
    pub base_item_key: String,
    /// 市场名称估计（Steam 报价用）。
    pub market_hash_name: Option<String>,
    /// 是否可进入提交流程。
    pub eligible: bool,
    /// 跳过原因。
    pub reason: Option<String>,
    /// 仓库物品标志：需用户先取回背包（工具不自动搬运）。
    pub need_retrieve_from_storage: bool,
    /// 预计 Steam 买家价（若 also_sell_steam 且报价成功）。
    pub estimated_buyer_price: Option<u64>,
    /// 预计卖家实得。
    pub estimated_seller_price: Option<u64>,
    /// 备注。
    pub note: String,
}

/// 手动多选上架预览记录（内存缓存 + 取消标志）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ManualPreview {
    /// 预览 ID。
    pub preview_id: String,
    /// 账号指纹。
    pub account_fp: String,
    /// 创建时间。
    pub created_at_ms: u64,
    /// 过期时间（默认 60 秒后）。
    pub expires_at_ms: u64,
    /// 是否同时挂 Steam（核验失效时绝不清真降级，仅拒绝或终止后续）。
    pub also_sell_steam: bool,
    /// 预览时是否开启“自动取回仓库物品后再上架”（默认 `false`，保持需先手动取回的旧行为）。
    #[serde(default)]
    pub auto_retrieve_storage: bool,
    /// 是否已取消后续未提交批次。
    pub cancelled: bool,
    /// 选中的物品列表。
    pub items: Vec<ManualPreviewItem>,
    /// 已提交过的 `uid`（防同一预览重复提交同一件物品）。
    pub consumed_uids: Vec<String>,
}

/// M14b 进程内运行缓存。
#[derive(Default)]
pub(super) struct M14bHostCache {
    pub(super) frozen_reason: Option<String>,
    pub(super) manual_previews: BTreeMap<String, ManualPreview>,
    pub(super) cancelled_previews: HashSet<String>,
    pub(super) last_steam_write_ms: u64,
    pub(super) sell_backoff_until_mono_ms: u64,
    pub(super) server_list_cache: Option<(u64, Value)>,
}

fn wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn is_terminal_pending(state: &str) -> bool {
    state == "done" || state == "rejected"
}

fn listing_open_on_server(j: &Value) -> usize {
    j.get("listings")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|it| !it.get("received").and_then(Value::as_bool).unwrap_or(false))
                .count()
        })
        .unwrap_or(0)
}

fn server_list_has(list: &Value, instance_id: &str) -> bool {
    list.get("listings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|it| it.get("instance_id").and_then(Value::as_str) == Some(instance_id))
}

fn listing_id_for<'a>(list: &'a [M14ListingLite], assetid: &str) -> Option<&'a M14ListingLite> {
    list.iter()
        .find(|l| l.assetid.as_deref() == Some(assetid) && !l.awaiting_confirmation)
}

fn unique_manual_preview_id() -> String {
    let mut raw = [0u8; 12];
    if getrandom::fill(&mut raw).is_err() {
        return format!("prev-{}", wall_ms());
    }
    let hex: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    format!("prev-{hex}")
}

fn unique_upload_intent_id() -> String {
    let mut raw = [0u8; 10];
    if getrandom::fill(&mut raw).is_err() {
        return format!("auc-{}", wall_ms());
    }
    let hex: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    format!("auc-{}-{hex}", wall_ms())
}

impl App {
    fn auction_dir(&self) -> PathBuf {
        self.store().data_dir().runtime_dir().join("auction")
    }

    fn pending_file_path(&self) -> PathBuf {
        self.auction_dir().join("auction-pending.json")
    }

    fn intents_file_path(&self) -> PathBuf {
        self.auction_dir().join("auction-upload-intents.json")
    }

    fn journal_file_path(&self) -> PathBuf {
        self.auction_dir().join("steam-sale-journal.json")
    }

    fn set_auction_freeze(&self, reason: &str) {
        lock(&self.m14b_cache).frozen_reason = Some(reason.to_owned());
        self.log("m14b", "auction_frozen", reason.to_owned(), json!({}));
    }

    fn save_pending_file(&self, f: &PendingFile) -> Result<(), AppError> {
        let path = self.pending_file_path();
        self.ensure_auction_dir()?;
        deskrawl_store::write_json_atomic(&path, f).map_err(|e| {
            let msg = format!("写入 auction-pending.json 失败，已冻结自动上传：{e}");
            self.set_auction_freeze(&msg);
            AppError::Conflict(msg)
        })
    }

    fn save_intents_file(&self, f: &IntentsFile) -> Result<(), AppError> {
        let path = self.intents_file_path();
        self.ensure_auction_dir()?;
        deskrawl_store::write_json_atomic(&path, f).map_err(|e| {
            let msg = format!("写入 auction-upload-intents.json 失败，已冻结自动上传与出售：{e}");
            self.set_auction_freeze(&msg);
            AppError::Conflict(msg)
        })
    }

    fn save_journal_file(&self, f: &SteamSaleJournal) -> Result<(), AppError> {
        let path = self.journal_file_path();
        self.ensure_auction_dir()?;
        deskrawl_store::write_json_atomic(&path, f).map_err(|e| {
            let msg = format!("写入 steam-sale-journal.json 失败，已冻结自动出售：{e}");
            self.set_auction_freeze(&msg);
            AppError::Conflict(msg)
        })
    }

    fn ensure_auction_dir(&self) -> Result<(), AppError> {
        fs::create_dir_all(self.auction_dir())
            .map_err(|e| AppError::Conflict(format!("创建 runtime/auction 目录失败：{e}")))
    }

    fn load_layer_json<T: serde::de::DeserializeOwned>(
        &self,
        path: &Path,
        name: &str,
        default: T,
        valid: impl Fn(&T) -> bool,
    ) -> Result<T, AppError> {
        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(default),
            Err(e) => {
                let msg = format!("读取 {name} 失败，已冻结自动上传/出售：{e}");
                self.set_auction_freeze(&msg);
                return Err(AppError::Conflict(msg));
            }
        };
        match serde_json::from_slice::<T>(&bytes) {
            Ok(v) if valid(&v) => Ok(v),
            Ok(_) => {
                let msg = format!("{name} schema/结构校验失败，已冻结自动上传/出售");
                self.set_auction_freeze(&msg);
                Err(AppError::Conflict(msg))
            }
            Err(e) => {
                let msg = format!("{name} JSON 解析失败，已冻结自动上传/出售：{e}");
                self.set_auction_freeze(&msg);
                Err(AppError::Conflict(msg))
            }
        }
    }

    /// 加载三层日志；任一文件损坏立即置冻结标志并返回 409（绝不跳过日志继续发请求）。
    pub(crate) fn m14_load_auction_journals(&self) -> Result<AuctionJournals, AppError> {
        if let Some(reason) = lock(&self.m14b_cache).frozen_reason.clone() {
            // 若文件已修复为合法 JSON，人工重启或再次检查时允许通过完整性重检解除内存告警；
            // 但若当前文件仍损坏，下面加载会继续返回 409。
            let _ = reason;
        }
        let pending = self.load_layer_json(
            &self.pending_file_path(),
            "auction-pending.json",
            PendingFile::default(),
            |f| {
                f.schema == LAYER_SCHEMA
                    && f.records.iter().all(|r| {
                        !r.intent_id.is_empty()
                            && !r.item_uid.is_empty()
                            && !r.instance_id.is_empty()
                    })
            },
        )?;
        let intents = self.load_layer_json(
            &self.intents_file_path(),
            "auction-upload-intents.json",
            IntentsFile::default(),
            |f| {
                f.schema == LAYER_SCHEMA
                    && f.intents
                        .iter()
                        .all(|r| !r.intent_id.is_empty() && r.expected_qty == 1)
            },
        )?;
        let journal = self.load_layer_json(
            &self.journal_file_path(),
            "steam-sale-journal.json",
            SteamSaleJournal::default(),
            |f| f.schema == LAYER_SCHEMA,
        )?;
        // 三个文件本次全部读取且合法：清除旧的内存冻结告警（若有）。
        lock(&self.m14b_cache).frozen_reason = None;
        Ok(AuctionJournals {
            pending,
            intents,
            journal,
        })
    }

    pub(super) fn steam_api(&self) -> Arc<dyn M14SteamApi> {
        lock(&self.m14_steam_gateway)
            .clone()
            .unwrap_or_else(|| Arc::new(ProdM14SteamGateway))
    }

    /// 把当前 Steam 库存写入第三层日志的 `baseline`（原子写，返回基线时间戳与 assetid 列表）。
    pub(super) fn persist_steam_baseline_snapshot(
        &self,
        w: &M14WalletLite,
        inv: &[M14AssetLite],
    ) -> Result<(u64, Vec<String>), AppError> {
        let ts = wall_ms();
        let ids: Vec<String> = inv.iter().map(|a| a.assetid.clone()).collect();
        let mut journal = self
            .m14_load_auction_journals()
            .map(|j| j.journal)
            .unwrap_or_default();
        journal.baseline = Some(SteamBaseline {
            captured_at_ms: ts,
            steamid: w.steamid.clone(),
            items: inv
                .iter()
                .map(|a| {
                    (
                        a.assetid.clone(),
                        format!(
                            "{}:{}",
                            a.contextid,
                            a.market_hash_name.as_deref().unwrap_or("")
                        ),
                    )
                })
                .collect(),
            wallet_currency: w.currency,
        });
        self.save_journal_file(&journal)?;
        Ok((ts, ids))
    }

    /// 注入自定义 Steam 网关（测试用假客户端统计 `sell` 次数与模拟退避）；传 `None` 恢复生产网关。
    pub fn set_m14_steam_gateway(&self, gateway: Option<Arc<dyn M14SteamApi>>) {
        *lock(&self.m14_steam_gateway) = gateway;
    }

    fn manual_account_fp(&self) -> String {
        match self.inner().game {
            GameState::Connected { pid, .. } => format!("pid:{pid}"),
            _ => "disconnected".to_owned(),
        }
    }

    /// 拉取游戏拍卖行服务器列表（`byz` 通道 2，遵守「在途拉取直接轮询不重复 Start」与完成后 `AsyncClear`）。
    pub fn m14_fetch_server_listings(
        &self,
        force_refresh: bool,
        poll_rounds: u32,
    ) -> Result<Value, AppError> {
        if !force_refresh
            && let Some((ts, val)) = lock(&self.m14b_cache).server_list_cache.clone()
            && wall_ms().saturating_sub(ts) < 10_000
        {
            return Ok(val);
        }

        // 先看通道 2 是否已在途。
        let (code0, val0) = self.m14_query_value(M14QueryKind::AsyncPoll, 2)?;
        let mut last_done: Option<(i32, Value)> = if matches!(code0, 1 | 2 | 4) {
            Some((code0, val0))
        } else {
            None
        };

        if let Some((c, v)) = last_done.take() {
            self.async_clear_channel(2);
            if c == 1 && v.get("ok").and_then(Value::as_bool).unwrap_or(true) {
                lock(&self.m14b_cache).server_list_cache = Some((wall_ms(), v.clone()));
                return Ok(v);
            }
            // 上次已完成但 ok=false：不阻塞新一轮 Start。
        } else {
            // 通道空闲（或初始 3）：发起一次只读拉取。
            self.m14_with_session(|session: &mut dyn ExecSession, adapter_id: &str| {
                let now = self.executor.monotonic_ms();
                let req = deskrawl_exec_proto::Request {
                    command: ExecCommand::M14Query {
                        kind: M14QueryKind::AuctionListStart,
                        channel: 2,
                    },
                    adapter_digest: deskrawl_exec_proto::adapter_digest(adapter_id),
                    expected_signature: 0,
                    deadline_ms: now + 10_000,
                };
                match session.send(&req, Duration::from_secs(5), Duration::from_secs(10)) {
                    Ok(SendOutcome::Responded(r)) if r.outcome == ProtoOutcome::Ok => Ok(()),
                    Ok(SendOutcome::Responded(r))
                        if matches!(r.outcome, ProtoOutcome::Refused(_)) =>
                    {
                        // 例如 Reentrant：其它拉取已在途，直接转轮询。
                        Ok(())
                    }
                    Ok(other) => Err(AppError::Game(format!(
                        "AuctionListStart 未成功受理：{other:?}"
                    ))),
                    Err(e) => Err(AppError::Game(format!("AuctionListStart 投递错误：{e}"))),
                }
            })?;
        }

        let rounds = poll_rounds.max(1);
        for i in 0..rounds {
            let (c, v) = self.m14_query_value(M14QueryKind::AsyncPoll, 2)?;
            if matches!(c, 1 | 2 | 4) {
                self.async_clear_channel(2);
                if c == 1 && v.get("ok").and_then(Value::as_bool).unwrap_or(true) {
                    lock(&self.m14b_cache).server_list_cache = Some((wall_ms(), v.clone()));
                    return Ok(v);
                }
                return Err(AppError::Game(format!(
                    "拍卖行列表拉取回调失败：{}",
                    v.get("error").and_then(Value::as_str).unwrap_or("unknown")
                )));
            }
            if c == 3 && i + 1 < rounds {
                // 槽空闲但尚无结果：可能同步回调已完成且外部清理，继续轮询只读槽位。
            }
            if i + 1 < rounds {
                std::thread::sleep(Duration::from_millis(250));
            }
        }
        // 轮询窗口内未终态：回退到最近缓存（若有）并如实报错，绝不重发上传。
        if let Some((_, val)) = lock(&self.m14b_cache).server_list_cache.clone() {
            return Ok(val);
        }
        Err(AppError::Game(
            "拍卖行列表拉取在轮询窗口内未返回终态".to_owned(),
        ))
    }

    fn bag_uid_set(&self) -> HashSet<String> {
        self.backend
            .snapshot()
            .ok()
            .and_then(|s| {
                s.containers
                    .into_iter()
                    .find(|c| c.kind == deskrawl_core::ContainerKind::Inventory)
                    .map(|inv| inv.slots.into_iter().filter_map(|sl| sl.uid).collect())
            })
            .unwrap_or_default()
    }

    fn poll_upload_channel3(&self) -> Option<(i32, Value)> {
        self.async_poll_channel(3).ok()
    }

    /// 只读核验一条上传 pending 记录并推进其状态（除一次落盘的 `local_remove` 外绝不发新上传）。
    /// 返回 `(是否已闭环 done/rejected, 记录快照)`。
    fn reconcile_upload_record(
        &self,
        rec: &PendingUpload,
        server_list: &Value,
        rounds: u32,
        interval_ms: u64,
    ) -> Result<(bool, PendingUpload), AppError> {
        let mut cur = rec.clone();
        let mut remaining_rounds = rounds.max(1);
        let mut current_server_list = server_list.clone();

        loop {
            remaining_rounds = remaining_rounds.saturating_sub(1);
            let before = cur.clone();

            let bag = self.bag_uid_set();
            cur.local_item_gone = !bag.contains(&cur.item_uid);
            if server_list_has(&current_server_list, &cur.instance_id) {
                cur.server_list_seen = true;
            }

            let ch3 = self.poll_upload_channel3();
            let ch3_failed = ch3.as_ref().is_some_and(|(c, v)| {
                *c == 2 && v.get("ok").and_then(Value::as_bool) == Some(false)
            });

            if ch3_failed && !cur.server_list_seen {
                cur.state = "rejected".to_owned();
                cur.attempt_note = ch3
                    .as_ref()
                    .and_then(|(_, v)| v.get("error").and_then(Value::as_str))
                    .unwrap_or("upload_callback_failed")
                    .to_owned();
                self.async_clear_channel(3);
                cur.updated_at_ms = wall_ms();
                self.persist_pending_update(&cur)?;
                return Ok((true, cur));
            }

            if ch3.as_ref().is_some_and(|(c, _)| matches!(*c, 1 | 2 | 4)) {
                self.async_clear_channel(3);
            }

            if cur.server_list_seen && cur.local_item_gone {
                cur.state = "done".to_owned();
                cur.attempt_note = "双确认达成：服务器列表出现且本地背包原 uid 消失".to_owned();
                cur.updated_at_ms = wall_ms();
                self.persist_pending_update(&cur)?;
                return Ok((true, cur));
            }

            if cur.server_list_seen && !cur.local_item_gone {
                if !cur.local_remove_attempted {
                    // 先落盘 local_remove_attempted=true 与 server_confirmed，再调用一次本地移除。
                    cur.state = "server_confirmed".to_owned();
                    cur.local_remove_attempted = true;
                    cur.attempt_note =
                        "服务器已见而本地残留：落盘后执行唯一一次本地精确移除".to_owned();
                    cur.updated_at_ms = wall_ms();
                    self.persist_pending_update(&cur)?;

                    let r = self.m14_with_session(|s: &mut dyn ExecSession, aid: &str| {
                        let now = self.executor.monotonic_ms();
                        let req = deskrawl_exec_proto::Request {
                            command: ExecCommand::AuctionLocalRemove {
                                slot_index: cur.slot_index_at_plan,
                                uid: cur.item_uid.clone(),
                            },
                            adapter_digest: deskrawl_exec_proto::adapter_digest(aid),
                            expected_signature: 0,
                            deadline_ms: now + 10_000,
                        };
                        Ok(s.send(&req, Duration::from_secs(5), Duration::from_secs(10)))
                    })?;
                    let bag_after = self.bag_uid_set();
                    cur.local_item_gone = !bag_after.contains(&cur.item_uid);
                    cur.attempt_note = match &r {
                        Ok(SendOutcome::Responded(resp)) => format!(
                            "本地移除返回 outcome={} a={} local_gone={}（后续不重调移除）",
                            resp.outcome.code(),
                            resp.returned_a,
                            cur.local_item_gone
                        ),
                        _ => "本地移除结果未知/超时；后续只读核验不再重复调用移除".to_owned(),
                    };
                    cur.updated_at_ms = wall_ms();
                    self.persist_pending_update(&cur)?;
                    if cur.local_item_gone {
                        cur.state = "done".to_owned();
                        cur.updated_at_ms = wall_ms();
                        self.persist_pending_update(&cur)?;
                        return Ok((true, cur));
                    }
                } else {
                    cur.state = "server_confirmed".to_owned();
                }
            } else if !cur.server_list_seen {
                cur.state = "sent_unknown".to_owned();
            }

            if (cur != before || remaining_rounds == 0 || interval_ms == 0)
                && !is_terminal_pending(&cur.state)
            {
                cur.updated_at_ms = wall_ms();
                self.persist_pending_update(&cur)?;
            }

            if remaining_rounds == 0 || interval_ms == 0 {
                return Ok((is_terminal_pending(&cur.state), cur));
            }

            std::thread::sleep(Duration::from_millis(interval_ms));
            if let Ok(fresh) = self.m14_fetch_server_listings(true, 8) {
                current_server_list = fresh;
            }
        }
    }

    fn persist_pending_update(&self, updated: &PendingUpload) -> Result<(), AppError> {
        let mut file = self.load_pending_only()?;
        if let Some(slot) = file
            .records
            .iter_mut()
            .find(|r| r.intent_id == updated.intent_id)
        {
            *slot = updated.clone();
        } else {
            file.records.push(updated.clone());
        }
        self.save_pending_file(&file)
    }

    fn load_pending_only(&self) -> Result<PendingFile, AppError> {
        self.load_layer_json(
            &self.pending_file_path(),
            "auction-pending.json",
            PendingFile::default(),
            |f| f.schema == LAYER_SCHEMA && f.records.iter().all(|r| !r.intent_id.is_empty()),
        )
    }

    /// 发送一次游戏拍卖上传（**每次写前先完整备份** -> 落盘 intent -> 投递一次 -> 更新 `sent_unknown`）。
    /// 对同一 `intent_id` 绝不重发；`NotClaimed`/前置 `Refused` 标 `rejected` 后安全闭环。
    pub(super) async fn execute_one_upload(
        &self,
        candidate: &CandidateContext,
        source: &str,
        also_sell_steam: bool,
        verify_rounds: u32,
        interval_ms: u64,
    ) -> Result<Value, AppError> {
        self.run_upload_with_link(
            candidate,
            source,
            also_sell_steam,
            verify_rounds,
            interval_ms,
        )
        .await
    }

    async fn run_upload_with_link(
        &self,
        candidate: &CandidateContext,
        source: &str,
        also_sell_steam: bool,
        verify_rounds: u32,
        interval_ms: u64,
    ) -> Result<Value, AppError> {
        let mut pending_file = self.load_pending_only()?;
        if let Some(existing) = pending_file
            .records
            .iter()
            .find(|r| r.instance_id == candidate.instance_id && r.state != "rejected")
        {
            return Ok(json!({
                "instance_id": candidate.instance_id,
                "status": "skipped_existing_journal_record",
                "existing_state": existing.state,
                "intent_id": existing.intent_id,
                "upload_sent": false
            }));
        }

        let backup = self.m14_backup("auction_upload")?;
        let now = wall_ms();
        let intent_id = unique_upload_intent_id();
        let mut rec = PendingUpload {
            intent_id: intent_id.clone(),
            item_uid: candidate.uid.clone(),
            instance_id: candidate.instance_id.clone(),
            slot_index_at_plan: candidate.slot_index,
            base_item_id: candidate.base_item_id.clone(),
            rarity: candidate.rarity.clone(),
            item_level: candidate.item_level,
            source: source.to_owned(),
            also_sell_steam,
            state: "intent".to_owned(),
            server_list_seen: false,
            local_item_gone: false,
            local_remove_attempted: false,
            created_at_ms: now,
            updated_at_ms: now,
            attempt_note: "intent persisted before send".to_owned(),
        };
        pending_file.records.push(rec.clone());
        self.save_pending_file(&pending_file)?;

        // 联动 Steam 时：先核验会话并保存上传前 Steam 基线（600 秒有效）。
        let mut baseline_for_intent: Option<(u64, Vec<String>, u32)> = None;
        if also_sell_steam {
            let gw = self.steam_api();
            match gw.wallet_session(self).await {
                Ok(w) => match gw.fetch_inventory(self, w.app_id).await {
                    Ok(inv) => {
                        let ts = wall_ms();
                        let ids: Vec<String> = inv.iter().map(|a| a.assetid.clone()).collect();
                        let mut journals = self.m14_load_auction_journals()?;
                        journals.journal.baseline = Some(SteamBaseline {
                            captured_at_ms: ts,
                            steamid: w.steamid.clone(),
                            items: inv
                                .iter()
                                .map(|a| {
                                    (
                                        a.assetid.clone(),
                                        format!(
                                            "{}:{}",
                                            a.contextid,
                                            a.market_hash_name.as_deref().unwrap_or("")
                                        ),
                                    )
                                })
                                .collect(),
                            wallet_currency: w.currency,
                        });
                        self.save_journal_file(&journals.journal)?;
                        baseline_for_intent = Some((ts, ids, w.currency));
                    }
                    Err(e) => {
                        rec.state = "rejected".to_owned();
                        rec.attempt_note =
                            format!("上传前 Steam 库存基线拉取失败，取消联动且未上传：{e}");
                        rec.updated_at_ms = wall_ms();
                        self.persist_pending_update(&rec)?;
                        return Ok(json!({
                            "instance_id": candidate.instance_id,
                            "status": "steam_baseline_failed",
                            "reason": e,
                            "upload_sent": false
                        }));
                    }
                },
                Err(e) => {
                    rec.state = "rejected".to_owned();
                    rec.attempt_note =
                        format!("上传前 Steam 核验失败，取消本次联动（未上传）：{e}");
                    rec.updated_at_ms = wall_ms();
                    self.persist_pending_update(&rec)?;
                    return Ok(json!({
                        "instance_id": candidate.instance_id,
                        "status": "steam_precheck_failed",
                        "reason": e,
                        "upload_sent": false
                    }));
                }
            }
        }

        // 投递一次 AuctionUploadStart。
        let send_res = self.m14_with_session(|s: &mut dyn ExecSession, aid: &str| {
            let now_m = self.executor.monotonic_ms();
            let req = deskrawl_exec_proto::Request {
                command: ExecCommand::AuctionUploadStart {
                    slot_index: candidate.slot_index,
                    uid: candidate.uid.clone(),
                    instance_id: candidate.instance_id.clone(),
                },
                adapter_digest: deskrawl_exec_proto::adapter_digest(aid),
                expected_signature: 0,
                deadline_ms: now_m + 10_000,
            };
            Ok(s.send(&req, Duration::from_secs(5), Duration::from_secs(10)))
        });

        let (state_next, note, precheck_reject, upload_was_sent) = match &send_res {
            Ok(Ok(SendOutcome::NotClaimed)) => (
                "rejected",
                "NotClaimed：宿主撤销，组件未执行".to_owned(),
                true,
                false,
            ),
            Ok(Ok(SendOutcome::Responded(r)))
                if matches!(r.outcome, ProtoOutcome::Refused(_) | ProtoOutcome::NoOp) =>
            {
                (
                    "rejected",
                    format!(
                        "组件前置拒绝 outcome={}（未调用网络上传）",
                        r.outcome.code()
                    ),
                    true,
                    false,
                )
            }
            Ok(Ok(SendOutcome::Responded(r))) => (
                "sent_unknown",
                format!(
                    "上传已受理 outcome={} returned_a={}",
                    r.outcome.code(),
                    r.returned_a
                ),
                false,
                true,
            ),
            Ok(Ok(SendOutcome::TimedOut)) => (
                "sent_unknown",
                "发送 TimedOut：进入只核验不重发".to_owned(),
                false,
                true,
            ),
            Ok(Err(e)) => (
                "sent_unknown",
                format!("投递 IO/协议错误：{e}，进入只核验"),
                false,
                true,
            ),
            Err(e) => (
                "rejected",
                format!("会话建立/ArmM14 失败（未投递上传）：{e}"),
                true,
                false,
            ),
        };
        let _ = precheck_reject;
        rec.state = state_next.to_owned();
        rec.attempt_note = note.clone();
        rec.updated_at_ms = wall_ms();
        self.persist_pending_update(&rec)?;

        if state_next == "rejected" {
            return Ok(json!({
                "instance_id": candidate.instance_id,
                "intent_id": intent_id,
                "status": "rejected",
                "reason": note,
                "upload_sent": upload_was_sent,
                "backup": backup
            }));
        }

        let server_list = self
            .m14_fetch_server_listings(true, 6)
            .unwrap_or_else(|_| json!({ "listings": [], "ok": false }));
        let (closed, final_rec) =
            self.reconcile_upload_record(&rec, &server_list, verify_rounds, interval_ms)?;

        if final_rec.state == "done" {
            self.async_clear_channel(3);
            if final_rec.also_sell_steam
                && (self.inner().settings.m14.steam_auto_sell_enabled || source == "manual")
            {
                self.link_upload_to_steam_intent(&final_rec, baseline_for_intent)?;
            }
        }

        Ok(json!({
            "instance_id": candidate.instance_id,
            "intent_id": intent_id,
            "status": final_rec.state,
            "closed": closed,
            "server_list_seen": final_rec.server_list_seen,
            "local_item_gone": final_rec.local_item_gone,
            "local_remove_attempted": final_rec.local_remove_attempted,
            "note": final_rec.attempt_note,
            "backup": backup
        }))
    }

    fn link_upload_to_steam_intent(
        &self,
        rec: &PendingUpload,
        baseline_info: Option<(u64, Vec<String>, u32)>,
    ) -> Result<(), AppError> {
        let mut intents = self
            .m14_load_auction_journals()
            .map(|j| j.intents)
            .unwrap_or_default();
        if intents.intents.iter().any(|i| i.intent_id == rec.intent_id) {
            return Ok(());
        }
        let (ts, ids, currency) = baseline_info
            .unwrap_or_else(|| (wall_ms(), Vec::new(), self.inner().settings.market.currency));
        let market_name = self.item_market_name(&rec.base_item_id);
        intents.intents.push(UploadIntent {
            intent_id: rec.intent_id.clone(),
            instance_id: rec.instance_id.clone(),
            base_item_id: rec.base_item_id.clone(),
            rarity: rec.rarity.clone(),
            item_level: rec.item_level,
            market_hash_name: market_name,
            steam_def_hint: None,
            expected_qty: 1,
            created_at_ms: wall_ms(),
            baseline_ts_ms: ts,
            baseline_asset_ids: ids,
            state: "awaiting_steam".to_owned(),
            assetid: None,
            contextid: None,
            note: format!("upload done; baseline_currency={currency}"),
        });
        self.save_intents_file(&intents)
    }

    fn item_market_name(&self, base_item_key: &str) -> Option<String> {
        // 物品目录中英文名作为市场名称提示；取不到英文时回退 base_item_id（后续精确匹配失败仅影响衔接不影响安全）。
        self.backend
            .item_catalog()
            .ok()
            .and_then(|ic| {
                let lt = ic.definitions.get(base_item_key)?;
                lt.get("English").cloned().or_else(|| {
                    ic.languages
                        .first()
                        .and_then(|lang| lt.get(lang.as_str()).cloned())
                })
            })
            .filter(|s| !s.is_empty())
            .or_else(|| Some(base_item_key.to_owned()))
    }

    // ---- 第二层：awaiting_steam 精确新增认领 ----

    pub(super) async fn reconcile_steam_intents(&self) -> Result<Value, AppError> {
        let gw = self.steam_api();
        let wallet = gw
            .wallet_session(self)
            .await
            .map_err(AppError::SteamFailed)?;
        let inv = gw
            .fetch_inventory(self, wallet.app_id)
            .await
            .map_err(AppError::SteamFailed)?;
        let mut intents_file = self
            .m14_load_auction_journals()
            .map(|j| j.intents)
            .unwrap_or_default();
        let mut journal = self
            .m14_load_auction_journals()
            .map(|j| j.journal)
            .unwrap_or_default();

        // 已被其它 intent 或卖单引用的 assetid 绝不重复认领。
        let mut already_bound: HashSet<String> = journal.orders.keys().cloned().collect();
        for it in &intents_file.intents {
            if it.state != "abandoned"
                && let Some(a) = &it.assetid
            {
                already_bound.insert(a.clone());
            }
        }

        let now = wall_ms();
        let mut changed = false;
        let mut claimed_now = Vec::new();

        for it in &mut intents_file.intents {
            if it.state != "awaiting_steam" {
                continue;
            }
            // 基线 600 秒有效期：过期绝不猜测新增归属。
            if now.saturating_sub(it.baseline_ts_ms) > BASELINE_TTL_MS {
                it.state = "abandoned".to_owned();
                it.note = format!(
                    "基线已超过 600 秒（年龄 {} ms），放弃猜测新增资产归属，不自动出售",
                    now.saturating_sub(it.baseline_ts_ms)
                );
                changed = true;
                continue;
            }
            let base_set: HashSet<&str> =
                it.baseline_asset_ids.iter().map(String::as_str).collect();
            let candidates: Vec<&M14AssetLite> = inv
                .iter()
                .filter(|a| {
                    !base_set.contains(a.assetid.as_str())
                        && !already_bound.contains(&a.assetid)
                        && intent_asset_matches(it, a)
                })
                .collect();
            match candidates.len() {
                0 => {
                    if now.saturating_sub(it.created_at_ms) > BASELINE_MATCH_TIMEOUT_MS {
                        it.state = "stalled".to_owned();
                        it.note = "30 分钟内未匹配到唯一新增资产，转人工核对".to_owned();
                        changed = true;
                    }
                }
                1 => {
                    let a = candidates[0];
                    it.state = "claimed".to_owned();
                    it.assetid = Some(a.assetid.clone());
                    it.contextid = Some(a.contextid.clone());
                    it.note = "精确匹配唯一新增 Steam 资产，已认领并绑定 assetid".to_owned();
                    already_bound.insert(a.assetid.clone());
                    claimed_now.push(a.assetid.clone());
                    changed = true;
                }
                _ => {
                    it.state = "ambiguous".to_owned();
                    it.note = format!(
                        "匹配到 {} 个新增候选资产（≥2），不猜测归属，停止自动出售并提示人工核对",
                        candidates.len()
                    );
                    changed = true;
                }
            }
        }

        if changed {
            self.save_intents_file(&intents_file)?;
        }
        // 若尚未在 journal 中建立 baseline 快照，写一份当前参考基线（仅作展示；匹配以各 intent 自带基线为准）。
        if journal.baseline.is_none() {
            journal.baseline = Some(SteamBaseline {
                captured_at_ms: now,
                steamid: wallet.steamid.clone(),
                items: inv
                    .iter()
                    .map(|a| {
                        (
                            a.assetid.clone(),
                            a.market_hash_name.clone().unwrap_or_default(),
                        )
                    })
                    .collect(),
                wallet_currency: wallet.currency,
            });
            self.save_journal_file(&journal)?;
        }

        Ok(json!({
            "claimed_now": claimed_now,
            "intents_total": intents_file.intents.len(),
        }))
    }

    // ---- 第三层：定价、防重、落盘先行、限速与只读核验 ----

    pub(super) async fn process_steam_sale_orders(&self) -> Result<Value, AppError> {
        let gw = self.steam_api();
        let settings = self.inner().settings.m14.clone();
        let mut journals = self.m14_load_auction_journals()?;
        let wallet = match gw.wallet_session(self).await {
            Ok(w) => w,
            Err(e) => {
                return Ok(json!({
                    "status": "steam_session_unavailable",
                    "reason": e,
                    "sell_calls_planned": 0
                }));
            }
        };
        let listings_now = gw.listings(self).await.map_err(AppError::SteamFailed)?;

        // 1. 先核验存量非终态订单（submitting / pending_confirm / listed）：只读 `listings`，绝不重发 sell。
        let mut journal_changed = false;
        for order in journals.journal.orders.values_mut() {
            match order.state.as_str() {
                "submitting" | "pending_confirm" => {
                    if let Some(l) = listing_id_for(&listings_now, &order.assetid) {
                        order.state = "listed".to_owned();
                        order.listing_id = Some(l.listing_id.clone());
                        order.note = "只读 listings 正向确认已挂牌".to_owned();
                        order.updated_at_ms = wall_ms();
                        journal_changed = true;
                    } else if order.state == "submitting" {
                        order.state = "stalled".to_owned();
                        order.note = "恢复时发现 submitting 状态且市场列表无该资产卖单，保守转 stalled 交人工核对，绝不重发 sell".to_owned();
                        order.updated_at_ms = wall_ms();
                        journal_changed = true;
                    }
                }
                _ => {}
            }
        }
        if journal_changed {
            self.save_journal_file(&journals.journal)?;
        }

        // 2. 为已认领（claimed）且尚无订单的 intent 生成 planned 订单（或复用已有非终态订单，绝不重复 sell）。
        let mut intents_file = journals.intents.clone();
        let mut intents_changed = false;
        let mut price_skips: Vec<Value> = Vec::new();

        for it in &mut intents_file.intents {
            let Some(assetid) = it.assetid.clone() else {
                continue;
            };
            if it.state != "claimed" {
                continue;
            }
            // 已有非终态或已挂牌订单：绝不重复建单。
            if let Some(existing) = journals.journal.orders.get(&assetid)
                && !matches!(existing.state.as_str(), "failed_verified" | "cancelled")
            {
                it.state = "sold".to_owned();
                it.note = format!(
                    "assetid 已进入卖单流程（state={}），防重关联",
                    existing.state
                );
                intents_changed = true;
                continue;
            }

            if journals
                .journal
                .baseline
                .as_ref()
                .is_some_and(|b| wall_ms().saturating_sub(b.captured_at_ms) > BASELINE_TTL_MS)
            {
                // 基线超 600s 仅影响第二层归属；此时 intent 已经精确认领完，第三层以 assetid 为准不阻断。
            }

            let mhn = it
                .market_hash_name
                .clone()
                .or_else(|| self.item_market_name(&it.base_item_id))
                .unwrap_or_else(|| it.base_item_id.clone());

            // 报价与费率换算。
            let buyer_opt = gw
                .quote_buyer_price(
                    self,
                    wallet.app_id,
                    wallet.currency,
                    &mhn,
                    &settings.steam_pricing_mode,
                )
                .await
                .map_err(AppError::SteamFailed)?;
            let Some(buyer_target) = buyer_opt.filter(|p| *p > 0) else {
                price_skips.push(json!({ "assetid": assetid, "reason": "quote_missing_or_zero", "market_hash_name": mhn }));
                continue;
            };
            let Some(fees) = seller_price_with_policy(buyer_target, wallet.policy) else {
                price_skips.push(json!({ "assetid": assetid, "reason": "fee_conversion_failed", "buyer_target": buyer_target }));
                continue;
            };
            // 回验换算：反算买方价必须合法且 seller > 0。
            if fees.seller == 0 || buyer_price_with_policy(fees.seller, wallet.policy).is_none() {
                price_skips
                    .push(json!({ "assetid": assetid, "reason": "price_roundtrip_invalid" }));
                continue;
            }

            // 上架前防重：先看服务器挂单是否已有该资产（若有则直接记 listed，绝不发 sell）。
            let fresh_listings = gw.listings(self).await.map_err(AppError::SteamFailed)?;
            let ctx = self
                .lookup_context_for_assetid(&wallet, &assetid)
                .await
                .unwrap_or_default();
            let (state, lid, note) = match listing_id_for(&fresh_listings, &assetid) {
                Some(l) => (
                    "listed".to_owned(),
                    Some(l.listing_id.clone()),
                    "Steam 市场已有同资产挂单，直接记 listed 不再发 sell".to_owned(),
                ),
                None => (
                    "planned".to_owned(),
                    None,
                    format!("planned: buyer={buyer_target} seller={}", fees.seller),
                ),
            };
            journals.journal.orders.insert(
                assetid.clone(),
                SaleOrder {
                    assetid: assetid.clone(),
                    contextid: ctx,
                    market_hash_name: mhn,
                    def_id: it.base_item_id.clone(),
                    expected_net: fees.seller,
                    currency: wallet.currency,
                    state,
                    listing_id: lid,
                    created_at_ms: wall_ms(),
                    updated_at_ms: wall_ms(),
                    note,
                    retry_count: 0,
                },
            );
            journal_changed = true;
            // 注意：不在这里提前把 intent 标 sold（留给订单终态或上面 existing 分支）。
        }

        if intents_changed || journal_changed {
            // 持久化卖单 journal（先于任何 sell 调用）。
            self.save_journal_file(&journals.journal)?;
        }
        if intents_changed {
            self.save_intents_file(&intents_file)?;
        }

        // 3. 依次提交 `planned` 订单（受限速/离线/退避与 2 秒最小间隔约束；每个 assetid 本轮至多提交一次）。
        let mut submitted_results: Vec<Value> = Vec::new();
        let backoff_ms = gw.backoff_ms(self).await;
        let mono_now = self.executor.monotonic_ms();
        let in_cache_backoff = {
            let cache = lock(&self.m14b_cache);
            cache.sell_backoff_until_mono_ms > mono_now
        };
        if gw.is_offline(self) || backoff_ms > 0 || in_cache_backoff {
            return Ok(json!({
                "status": "rate_limited_or_offline_skipped",
                "backoff_ms": backoff_ms,
                "offline": gw.is_offline(self),
                "price_skips": price_skips,
                "orders": journals.journal.orders.values().collect::<Vec<_>>()
            }));
        }

        let planned_ids: Vec<String> = journals
            .journal
            .orders
            .iter()
            .filter(|(_, o)| o.state == "planned" && o.retry_count == 0)
            .map(|(k, _)| k.clone())
            .collect();

        for assetid in planned_ids {
            // 两次写请求最小间隔 ≥ 2 秒：未到间隔时延后到下一轮（不 sleep 空耗请求）。
            let last_write = lock(&self.m14b_cache).last_steam_write_ms;
            let mono_now = self.executor.monotonic_ms();
            if last_write != 0 && mono_now.saturating_sub(last_write) < STEAM_SELL_MIN_INTERVAL_MS {
                submitted_results.push(json!({
                    "assetid": assetid,
                    "status": "deferred_min_interval",
                    "reason": "距上一次 Steam 写请求不足 2 秒，留待下一轮，不提前抢发"
                }));
                continue;
            }

            // 提交前再次只读 `listings` 防重。
            let list_before = gw.listings(self).await.map_err(AppError::SteamFailed)?;
            if let Some(l) = listing_id_for(&list_before, &assetid) {
                if let Some(o) = journals.journal.orders.get_mut(&assetid) {
                    o.state = "listed".to_owned();
                    o.listing_id = Some(l.listing_id.clone());
                    o.updated_at_ms = wall_ms();
                    o.note = "提交前只读 listings 已见卖单，跳过 sell".to_owned();
                    self.save_journal_file(&journals.journal)?;
                }
                continue;
            }

            let Some(order_snapshot) = journals.journal.orders.get(&assetid).cloned() else {
                continue;
            };

            // 先把状态落盘为 submitting（原子替换成功才允许调用 sell）。
            if let Some(o) = journals.journal.orders.get_mut(&assetid) {
                o.state = "submitting".to_owned();
                o.updated_at_ms = wall_ms();
            }
            self.save_journal_file(&journals.journal)?;

            let sell_res = gw
                .sell(
                    self,
                    wallet.app_id,
                    &order_snapshot.contextid,
                    &assetid,
                    order_snapshot.expected_net,
                )
                .await;
            lock(&self.m14b_cache).last_steam_write_ms = self.executor.monotonic_ms();

            match sell_res {
                Ok(M14SellOutcome::Listed) => {
                    // 仍需 `listings` 正向证据转 listed。
                    let after_list = gw.listings(self).await.unwrap_or_default();
                    if let Some(o) = journals.journal.orders.get_mut(&assetid) {
                        if let Some(l) = listing_id_for(&after_list, &assetid) {
                            o.state = "listed".to_owned();
                            o.listing_id = Some(l.listing_id.clone());
                            o.note = "sell 返回成功且 listings 正向确认 listed".to_owned();
                        } else {
                            o.state = "submitting".to_owned();
                            o.note = "sell 返回 Listed 但 listings 暂未出现（传播延迟）：保持 submitting，后续只读核验绝不重发".to_owned();
                        }
                        o.updated_at_ms = wall_ms();
                    }
                    self.save_journal_file(&journals.journal)?;
                    submitted_results.push(json!({ "assetid": assetid, "result": "listed_attempted", "state": journals.journal.orders.get(&assetid).map(|o| o.state.as_str()) }));
                }
                Ok(M14SellOutcome::PendingConfirm) => {
                    if let Some(o) = journals.journal.orders.get_mut(&assetid) {
                        o.state = "pending_confirm".to_owned();
                        o.note = "Steam Guard 手机确认中：不算成交也不算已挂牌，仅 listings 正向证据才转 listed".to_owned();
                        o.updated_at_ms = wall_ms();
                    }
                    self.save_journal_file(&journals.journal)?;
                    submitted_results
                        .push(json!({ "assetid": assetid, "result": "pending_confirm" }));
                }
                Err(M14SellError::RateLimited(secs)) => {
                    let wait = if secs == 0 {
                        RATE_LIMIT_DEFAULT_BACKOFF_MS
                    } else {
                        secs.saturating_mul(1000)
                    };
                    let until = self.executor.monotonic_ms().saturating_add(wait);
                    lock(&self.m14b_cache).sell_backoff_until_mono_ms = until;
                    if let Some(o) = journals.journal.orders.get_mut(&assetid) {
                        // 回到可核验状态但不立即重发：置 failed_verified，只有人工/新一轮计划才处理。
                        o.state = "failed_verified".to_owned();
                        o.note =
                            format!("429 限速：进入退避 {wait} ms，本轮及后续绝不立即自动重发");
                        o.retry_count = o.retry_count.saturating_add(1);
                        o.updated_at_ms = wall_ms();
                    }
                    self.save_journal_file(&journals.journal)?;
                    submitted_results.push(json!({ "assetid": assetid, "result": "rate_limited_backoff", "backoff_ms": wait }));
                    break;
                }
                Err(M14SellError::Offline) | Err(M14SellError::Failed(_)) => {
                    let reason = match sell_res {
                        Err(M14SellError::Offline) => "offline".to_owned(),
                        Err(M14SellError::Failed(m)) => m,
                        _ => "unknown".to_owned(),
                    };
                    if let Some(o) = journals.journal.orders.get_mut(&assetid) {
                        o.state = "failed_verified".to_owned();
                        o.note = format!("sell 未成功：{reason}；不自动重发，待人工或新订单计划");
                        o.updated_at_ms = wall_ms();
                    }
                    self.save_journal_file(&journals.journal)?;
                    submitted_results.push(json!({ "assetid": assetid, "result": "failed_no_retry", "reason": reason }));
                    if reason == "offline" {
                        break;
                    }
                }
            }
        }

        Ok(json!({
            "status": "processed",
            "submitted": submitted_results,
            "price_skips": price_skips
        }))
    }

    async fn lookup_context_for_assetid(
        &self,
        wallet: &M14WalletLite,
        assetid: &str,
    ) -> Option<String> {
        let gw = self.steam_api();
        let inv = gw.fetch_inventory(self, wallet.app_id).await.ok()?;
        inv.into_iter()
            .find(|a| a.assetid == assetid)
            .map(|a| a.contextid)
    }

    /// 组装自动上传候选列表（附预筛原因，供 status 展示与 /run 执行）。
    pub(crate) fn m14_auction_candidates(
        &self,
        open_slot_count: usize,
    ) -> Result<(Vec<CandidateContext>, Vec<Value>), AppError> {
        let settings = self.inner().settings.m14.clone();
        let snap = self.backend.snapshot()?;
        let inv = snap
            .containers
            .iter()
            .find(|c| c.kind == deskrawl_core::ContainerKind::Inventory)
            .ok_or_else(|| AppError::Game("外部快照缺少背包容器".to_owned()))?;
        let worn: HashSet<String> = self
            .backend
            .character_equipment()
            .map(|ce| ce.slots.into_iter().filter_map(|s| s.uid).collect())
            .unwrap_or_default();
        let enum_catalog = self.backend.enum_catalog().ok();
        let item_catalog = self.backend.item_catalog().ok();

        let (_, inst_json) = self.m14_query_value(M14QueryKind::InventoryInstances, 0)?;
        let inst_map: HashMap<String, Value> = inst_json
            .get("items")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|it| {
                it.get("uid")
                    .and_then(Value::as_str)
                    .map(|u| (u.to_owned(), it.clone()))
            })
            .collect();

        let mut ctxs = Vec::new();
        let mut report = Vec::new();
        let mut remaining_quota = open_slot_count;

        for slot in &inv.slots {
            let uid = slot.uid.clone().unwrap_or_default();
            let im = inst_map.get(&uid);
            let iid = im
                .and_then(|v| v.get("instance_id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let gpc_ok = im
                .and_then(|v| v.get("tradable"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let rarity = slot.instance.instance().map_or_else(
                || slot.item.as_ref().map_or(0, |d| d.base_rarity),
                |i| i.rarity,
            );
            let rarity_name = enum_catalog
                .as_ref()
                .and_then(|c| c.name_of(deskrawl_core::EnumKind::Rarity, i64::from(rarity)))
                .map(str::to_owned);
            let category = slot
                .item
                .as_ref()
                .and_then(|d| d.asset.as_deref())
                .and_then(|a| item_catalog.as_ref().and_then(|ic| ic.item_category(a)))
                .or_else(|| {
                    slot.item.as_ref().and_then(|d| {
                        enum_catalog
                            .as_ref()
                            .and_then(|ec| {
                                ec.name_of(
                                    deskrawl_core::EnumKind::ItemType,
                                    i64::from(d.item_type),
                                )
                            })
                            .map(deskrawl_core::ItemCategory::from_item_type_name)
                    })
                })
                .unwrap_or(deskrawl_core::ItemCategory::Other);
            let base_key = slot
                .item
                .as_ref()
                .and_then(|d| d.asset.clone())
                .unwrap_or_default();
            let upgrade_level = im
                .and_then(|v| v.get("upgrade_level"))
                .and_then(Value::as_i64)
                .and_then(|n| i32::try_from(n).ok())
                .unwrap_or(0);
            let socket_count = im
                .and_then(|v| v.get("socket_count"))
                .and_then(Value::as_i64)
                .and_then(|n| i32::try_from(n).ok())
                .unwrap_or(0);
            let bound = !gpc_ok;

            let input = AuctionCandidateInput {
                in_inventory: true,
                slot_index: slot.index,
                uid: uid.clone(),
                instance_id: iid.clone(),
                category,
                rarity,
                rarity_name: rarity_name.clone(),
                is_black_mist: slot.instance.instance().and_then(|i| i.is_black_mist),
                base_item_key: Some(base_key.clone()),
                catalog_item_id: None,
                worn: worn.contains(&uid),
                upgrade_level,
                socket_count,
                bound,
                open_slot_count: remaining_quota,
            };
            let dec = evaluate_auction_candidate(
                &input,
                &settings.auction_allowed_categories,
                &settings.auction_force_keep,
            );
            // 若预筛因 upgrade/socket/bound 失败但 open_slot 已满，优先报告原预筛原因；通过则扣名额计数。
            let eligible = dec.eligible;
            if eligible {
                remaining_quota += 1;
            }
            report.push(json!({
                "slot_index": slot.index,
                "uid": uid,
                "instance_id": iid,
                "base_item_key": base_key,
                "category": dec.category,
                "eligible": eligible,
                "skipped_reason": dec.skipped_reason,
                "locked": slot.slot_locked || slot.instance.instance().is_some_and(|i| i.locked),
                "gpc_tradable": gpc_ok,
            }));
            if eligible {
                ctxs.push(CandidateContext {
                    slot_index: slot.index,
                    uid,
                    instance_id: iid,
                    base_item_id: base_key,
                    rarity: rarity_name.unwrap_or_else(|| rarity.to_string()),
                    item_level: slot.instance.instance().map_or(0, |i| i.item_level),
                });
            }
        }
        Ok((ctxs, report))
    }

    /// `GET /api/v1/m14/auction/status`。
    pub fn m14_auction_status(&self) -> Result<Value, AppError> {
        let settings = self.inner().settings.m14.clone();
        let journals_result = self.m14_load_auction_journals();
        let frozen = lock(&self.m14b_cache).frozen_reason.clone();
        let (open_pending, open_intents, active_orders, all_orders_len, baseline_age_ms) =
            match &journals_result {
                Ok(j) => {
                    let op = j
                        .pending
                        .records
                        .iter()
                        .filter(|r| !is_terminal_pending(&r.state))
                        .count();
                    let oi = j
                        .intents
                        .intents
                        .iter()
                        .filter(|i| i.state == "awaiting_steam")
                        .count();
                    let ao = j
                        .journal
                        .orders
                        .values()
                        .filter(|o| {
                            !matches!(
                                o.state.as_str(),
                                "sold"
                                    | "listed_gone"
                                    | "cancelled"
                                    | "failed_verified"
                                    | "stalled"
                            )
                        })
                        .count();
                    let total = j.journal.orders.len();
                    let age = j
                        .journal
                        .baseline
                        .as_ref()
                        .map(|b| wall_ms().saturating_sub(b.captured_at_ms));
                    (op, oi, ao, total, age)
                }
                Err(_) => (0, 0, 0, 0, None),
            };
        let journal_error = journals_result.err().map(|e| e.to_string());

        let server_list = lock(&self.m14b_cache)
            .server_list_cache
            .as_ref()
            .map(|(_, v)| v.clone());
        let server_open = server_list
            .as_ref()
            .map(listing_open_on_server)
            .unwrap_or(0);

        let candidates_report: Value = match self.m14_auction_candidates(server_open + open_pending)
        {
            Ok((_, rep)) => Value::Array(rep),
            Err(e) => Value::Array(vec![json!({ "error": e.to_string() })]),
        };

        Ok(json!({
            "auction_upload_enabled": settings.auction_upload_enabled,
            "steam_auto_sell_enabled": settings.steam_auto_sell_enabled,
            "auction_allowed_categories": settings.auction_allowed_categories,
            "auction_force_keep": settings.auction_force_keep,
            "steam_pricing_mode": settings.steam_pricing_mode,
            "frozen": frozen.is_some() || journal_error.is_some(),
            "frozen_reason": frozen.or(journal_error),
            "open_counts": {
                "upload_pending": open_pending,
                "awaiting_steam_intents": open_intents,
                "active_steam_orders": active_orders,
                "total_orders": all_orders_len
            },
            "baseline_age_ms": baseline_age_ms,
            "server_list_cached": server_list,
            "candidates": candidates_report,
            "steam": self.steam_state_json()
        }))
    }

    /// 恢复并核验第一层所有未闭环上传记录（绝不重发 `AuctionUploadStart`）。
    pub(super) fn reconcile_all_open_uploads(
        &self,
        verify_rounds: u32,
        interval_ms: u64,
    ) -> Result<Vec<Value>, AppError> {
        let pending_file = self.load_pending_only()?;
        let open: Vec<PendingUpload> = pending_file
            .records
            .into_iter()
            .filter(|r| !is_terminal_pending(&r.state))
            .collect();
        if open.is_empty() {
            return Ok(Vec::new());
        }
        let server_list = self
            .m14_fetch_server_listings(true, 6)
            .unwrap_or_else(|_| json!({ "listings": [] }));
        let mut out = Vec::new();
        for rec in open {
            let (closed, after) =
                self.reconcile_upload_record(&rec, &server_list, verify_rounds, interval_ms)?;
            if after.state == "done" {
                self.async_clear_channel(3);
                let gw_wallet_ok = after.also_sell_steam
                    && (self.inner().settings.m14.steam_auto_sell_enabled
                        || after.source == "manual");
                if gw_wallet_ok {
                    self.link_upload_to_steam_intent(&after, None)?;
                }
            }
            out.push(json!({
                "intent_id": after.intent_id,
                "instance_id": after.instance_id,
                "status": after.state,
                "closed": closed,
                "server_list_seen": after.server_list_seen,
                "local_item_gone": after.local_item_gone,
                "local_remove_attempted": after.local_remove_attempted
            }));
        }
        Ok(out)
    }

    /// `POST /api/v1/m14/auction/run`：恢复旧在途 -> 核验衔接与卖单 -> 按七类名单与强制保留自动上传新候选。
    pub async fn m14_auction_run(&self, body: &Value) -> Result<Value, AppError> {
        let map = body.as_object().cloned().unwrap_or_default();
        let confirm_risk = map
            .get("confirm_risk")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let settings = self.inner().settings.m14.clone();
        // 定案（m14b-spec 6）：自动循环执行须开关开启；手动 /run 单次执行允许 confirm_risk 授权，
        // 但绝不因手动触发放开空七类名单。
        if !settings.auction_upload_enabled && !confirm_risk {
            return Err(AppError::InvalidRequest(
                "自动拍卖上传未开启（auction_upload_enabled=false）；单次手动执行须显式 confirm_risk: true，且仍只上传七类允许名单中的物品"
                    .to_owned(),
            ));
        }
        if settings.steam_auto_sell_enabled {
            // 先走网关核验 Steam 会话与账号一致性（生产网关内部核对真实会话与账号绑定）。
            let gw = self.steam_api();
            gw.wallet_session(self).await.map_err(|e| {
                AppError::Conflict(format!("Steam 自动出售前置会话/账号核验未通过：{e}"))
            })?;
        }

        self.m14_runtime_gates(true)
            .map_err(AppError::InvalidRequest)?;
        let _ = self.load_auction_journals_check()?;

        let verify_rounds = map
            .get("verify_rounds")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(6)
            .clamp(1, 45);
        let interval_ms = map
            .get("verify_interval_ms")
            .and_then(Value::as_u64)
            .unwrap_or(500)
            .min(2_000);
        let max_items = map
            .get("max_items")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(1)
            .clamp(1, 8);

        // 1. 优先恢复旧未闭环记录（只核验）。
        let recovered = self.reconcile_all_open_uploads(verify_rounds, interval_ms)?;

        // 2. 联动 Steam：只读衔接 + 卖单核验（仅当 steam_auto_sell_enabled 开启时推进新出售）。
        let mut steam_reports: Vec<Value> = Vec::new();
        if settings.steam_auto_sell_enabled {
            steam_reports.push(self.reconcile_steam_intents().await?);
            steam_reports.push(self.process_steam_sale_orders().await?);
        }

        // 3. 发起新上传（仍严格服从七类名单与强制保留）。
        let mut new_uploads: Vec<Value> = Vec::new();
        let still_open_after_recovery = self
            .load_pending_only()
            .map(|p| {
                p.records
                    .iter()
                    .filter(|r| !is_terminal_pending(&r.state))
                    .count()
            })
            .unwrap_or(0);
        let server_list = self.m14_fetch_server_listings(true, 6).ok();
        let server_open = server_list
            .as_ref()
            .map(listing_open_on_server)
            .unwrap_or(0);
        let open_unclosed = self
            .load_pending_only()
            .map(|p| {
                p.records
                    .iter()
                    .filter(|r| !is_terminal_pending(&r.state))
                    .count()
            })
            .unwrap_or(0);

        let (candidates, _) = self.m14_auction_candidates(server_open + open_unclosed)?;
        let do_upload =
            (settings.auction_upload_enabled || confirm_risk) && still_open_after_recovery == 0;
        if do_upload {
            for cand in candidates.into_iter().take(max_items) {
                // 每件上传前复核运行时门。
                self.m14_runtime_gates(true)
                    .map_err(AppError::InvalidRequest)?;
                let r = self
                    .execute_one_upload(
                        &cand,
                        "auto",
                        settings.steam_auto_sell_enabled,
                        verify_rounds,
                        interval_ms,
                    )
                    .await?;
                new_uploads.push(r);
            }
        }

        // 若开启了 Steam 出售，对本次 done 的记录再跑一轮衔接与卖单。
        if settings.steam_auto_sell_enabled && !new_uploads.is_empty() {
            steam_reports.push(self.reconcile_steam_intents().await?);
            steam_reports.push(self.process_steam_sale_orders().await?);
        }

        Ok(json!({
            "status": "completed",
            "recovered_pending": recovered,
            "new_uploads": new_uploads,
            "blocked_by_open_pending": still_open_after_recovery,
            "steam_reports": steam_reports
        }))
    }

    fn load_auction_journals_check(&self) -> Result<AuctionJournals, AppError> {
        self.m14_load_auction_journals()
    }

    // ---- 第 5 节：手动多选上架（不读改自动开关/名单，可选同时挂 Steam） ----

    /// `POST /api/v1/m14/manual-auction/preview`。
    pub async fn m14_manual_auction_preview(&self, body: &Value) -> Result<Value, AppError> {
        let map = body.as_object().cloned().unwrap_or_default();
        let also_sell_steam = map
            .get("also_sell_steam")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let auto_retrieve_storage = map
            .get("auto_retrieve_storage")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let slots_val = map
            .get("slots")
            .cloned()
            .unwrap_or(Value::Array(Vec::new()));
        let slots_arr = slots_val
            .as_array()
            .ok_or_else(|| AppError::InvalidRequest("slots 应为数组".to_owned()))?;
        if slots_arr.is_empty() || slots_arr.len() > 32 {
            return Err(AppError::InvalidRequest("slots 数量须为 1–32".to_owned()));
        }

        // 只读场景与操作槽检查（不读自动开关/七类名单）。
        self.m14_runtime_gates(true)
            .map_err(AppError::InvalidRequest)?;
        {
            let op = self.begin("executor")?;
            self.finish(&op.id, Ok("手动上架预览占用检查通过".to_owned()));
        }

        // 若 also_sell_steam：先核验 Steam 会话/账号一致与报价可用；失败直接拒绝预览，绝不静默改为 false。
        let wallet = if also_sell_steam {
            let gw = self.steam_api();
            let w = gw.wallet_session(self).await.map_err(|e| {
                AppError::InvalidRequest(format!(
                    "also_sell_steam=true 的 Steam 登录/账号核验失败，已拒绝本次预览（不静默降级为仅游戏上传）：{e}"
                ))
            })?;
            Some(w)
        } else {
            None
        };

        let worn: HashSet<String> = self
            .backend
            .character_equipment()
            .map(|ce| ce.slots.into_iter().filter_map(|s| s.uid).collect())
            .unwrap_or_default();

        let snap = self.backend.snapshot()?;
        let inv_container = snap
            .containers
            .iter()
            .find(|c| c.kind == deskrawl_core::ContainerKind::Inventory);
        let storage_container = snap
            .containers
            .iter()
            .find(|c| c.kind == deskrawl_core::ContainerKind::Storage);

        let (_, inst_json) = self.m14_query_value(M14QueryKind::InventoryInstances, 0)?;
        let inst_map: HashMap<String, Value> = inst_json
            .get("items")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|it| {
                it.get("uid")
                    .and_then(Value::as_str)
                    .map(|u| (u.to_owned(), it.clone()))
            })
            .collect();

        let mut items = Vec::new();
        for entry in slots_arr {
            let (container_name, index) = if let Some(n) = entry.as_u64() {
                (
                    "inventory".to_owned(),
                    u32::try_from(n)
                        .map_err(|_| AppError::InvalidRequest("槽号过大".to_owned()))?,
                )
            } else if let Some(obj) = entry.as_object() {
                let c = obj
                    .get("container")
                    .and_then(Value::as_str)
                    .unwrap_or("inventory");
                let idx = obj
                    .get("index")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(|| AppError::InvalidRequest("槽位对象须含整数 index".to_owned()))?;
                if c != "inventory" && c != "storage" {
                    return Err(AppError::InvalidRequest(
                        "container 只能为 inventory 或 storage".to_owned(),
                    ));
                }
                (c.to_owned(), idx)
            } else {
                return Err(AppError::InvalidRequest(
                    "slots 元素须为槽号整数或 {container, index} 对象".to_owned(),
                ));
            };

            if container_name == "storage" {
                let sslot = storage_container
                    .into_iter()
                    .flat_map(|c| c.slots.iter())
                    .find(|s| s.index == index);
                let uid = sslot.and_then(|s| s.uid.clone()).unwrap_or_default();
                let base_key = sslot
                    .and_then(|s| s.item.as_ref())
                    .and_then(|d| d.asset.clone())
                    .unwrap_or_default();
                if !auto_retrieve_storage {
                    // 未开启自动取回：仓库物品只展示并提示先取回背包。
                    items.push(ManualPreviewItem {
                        slot_index: index,
                        container: container_name,
                        uid,
                        instance_id: String::new(),
                        base_item_key: base_key,
                        market_hash_name: None,
                        eligible: false,
                        reason: Some(
                            "请先取回背包后再上架（未开启自动取回仓库物品；可在请求传 auto_retrieve_storage: true）"
                                .to_owned(),
                        ),
                        need_retrieve_from_storage: true,
                        estimated_buyer_price: None,
                        estimated_seller_price: None,
                        note: "仓库物品需先取回".to_owned(),
                    });
                    continue;
                }
                let locked = sslot.is_some_and(|s| s.is_locked());
                let mhn = if base_key.is_empty() {
                    None
                } else {
                    self.item_market_name(&base_key)
                };
                let (eligible, reason, note) = if uid.is_empty() {
                    (false, Some("empty_or_no_uid".to_owned()), String::new())
                } else if locked {
                    (
                        false,
                        Some("storage_locked".to_owned()),
                        "仓库物品已锁定，未自动取回".to_owned(),
                    )
                } else {
                    (true, None, "提交时将自动从仓库取回背包后再上架".to_owned())
                };
                let mut est_buyer = None;
                let mut est_seller = None;
                if eligible
                    && let Some(w) = &wallet
                    && let Some(name) = &mhn
                {
                    let gw = self.steam_api();
                    let pricing_mode = self.inner().settings.m14.steam_pricing_mode.clone();
                    match gw
                        .quote_buyer_price(self, w.app_id, w.currency, name, &pricing_mode)
                        .await
                    {
                        Ok(Some(q)) if q > 0 => {
                            est_buyer = Some(q);
                            est_seller = seller_price_with_policy(q, w.policy).map(|f| f.seller);
                        }
                        Ok(_) => {}
                        Err(e) => {
                            return Err(AppError::InvalidRequest(format!(
                                "also_sell_steam=true 行情报价核验失败，已拒绝本次预览（不静默降级）：{e}"
                            )));
                        }
                    }
                }
                items.push(ManualPreviewItem {
                    slot_index: index,
                    container: container_name,
                    uid,
                    instance_id: String::new(),
                    base_item_key: base_key,
                    market_hash_name: if eligible { mhn } else { None },
                    eligible,
                    reason,
                    need_retrieve_from_storage: true,
                    estimated_buyer_price: est_buyer,
                    estimated_seller_price: est_seller,
                    note,
                });
                continue;
            }

            let bslot = inv_container
                .into_iter()
                .flat_map(|c| c.slots.iter())
                .find(|s| s.index == index);
            let uid = bslot.and_then(|s| s.uid.clone()).unwrap_or_default();
            let im = inst_map.get(&uid);
            let iid = im
                .and_then(|v| v.get("instance_id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let gpc_ok = im
                .and_then(|v| v.get("tradable"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let base_key = bslot
                .and_then(|s| s.item.as_ref())
                .and_then(|d| d.asset.clone())
                .unwrap_or_default();

            let (eligible, reason) = if bslot.is_none() || uid.is_empty() {
                (false, Some("empty_or_no_uid".to_owned()))
            } else if worn.contains(&uid) {
                (false, Some("worn".to_owned()))
            } else if iid.is_empty() {
                (false, Some("no_instance_id".to_owned()))
            } else if !gpc_ok {
                (false, Some("native_untradable".to_owned()))
            } else {
                (true, None)
            };

            let mhn = self.item_market_name(&base_key);
            let mut est_buyer = None;
            let mut est_seller = None;
            let mut note = String::new();
            if eligible
                && let Some(w) = &wallet
                && let Some(name) = &mhn
            {
                let gw = self.steam_api();
                let pricing_mode = self.inner().settings.m14.steam_pricing_mode.clone();
                match gw
                    .quote_buyer_price(self, w.app_id, w.currency, name, &pricing_mode)
                    .await
                {
                    Ok(Some(q)) if q > 0 => {
                        est_buyer = Some(q);
                        est_seller = seller_price_with_policy(q, w.policy).map(|f| f.seller);
                    }
                    Ok(_) => {
                        note = "暂未查到可用市场报价，上架时将重新询价（无报价不降价）".to_owned()
                    }
                    Err(e) => {
                        return Err(AppError::InvalidRequest(format!(
                            "also_sell_steam=true 行情报价核验失败，已拒绝本次预览（不静默降级）：{e}"
                        )));
                    }
                }
            }

            items.push(ManualPreviewItem {
                slot_index: index,
                container: container_name,
                uid,
                instance_id: iid,
                base_item_key: base_key,
                market_hash_name: mhn,
                eligible,
                reason,
                need_retrieve_from_storage: false,
                estimated_buyer_price: est_buyer,
                estimated_seller_price: est_seller,
                note,
            });
        }

        let mut account_fp = self.manual_account_fp();
        if let Some(w) = &wallet {
            account_fp.push_str(&format!("|steam:{}", w.steamid));
        }
        let now = wall_ms();
        let ttl_ms = map
            .get("ttl_ms")
            .and_then(Value::as_u64)
            .unwrap_or(MANUAL_PREVIEW_TTL_MS)
            .min(MANUAL_PREVIEW_TTL_MS);
        let preview = ManualPreview {
            preview_id: unique_manual_preview_id(),
            account_fp,
            created_at_ms: now,
            expires_at_ms: now.saturating_add(ttl_ms),
            also_sell_steam,
            auto_retrieve_storage,
            cancelled: false,
            items,
            consumed_uids: Vec::new(),
        };

        let mut cache = lock(&self.m14b_cache);
        cache
            .manual_previews
            .insert(preview.preview_id.clone(), preview.clone());
        serde_json::to_value(&preview).map_err(|e| AppError::Internal(e.to_string()))
    }

    /// `POST /api/v1/m14/manual-auction/submit`。
    pub async fn m14_manual_auction_submit(&self, body: &Value) -> Result<Value, AppError> {
        let map = body.as_object().cloned().unwrap_or_default();
        let preview_id = map
            .get("preview_id")
            .and_then(Value::as_str)
            .ok_or_else(|| AppError::InvalidRequest("缺少 preview_id".to_owned()))?
            .to_owned();
        let confirm_risk = map
            .get("confirm_risk")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !confirm_risk {
            return Err(AppError::InvalidRequest(
                "手动提交上架需要 confirm_risk: true".to_owned(),
            ));
        }

        let verify_rounds = map
            .get("verify_rounds")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(6)
            .clamp(1, 45);
        let interval_ms = map
            .get("verify_interval_ms")
            .and_then(Value::as_u64)
            .unwrap_or(500)
            .min(2_000);

        // 校验预览存在、未过期、账号一致、未取消；取出快照后立即释放锁（循环内重读 cache 检查取消）。
        let preview = {
            let mut cache = lock(&self.m14b_cache);
            let p = cache
                .manual_previews
                .get(&preview_id)
                .cloned()
                .ok_or_else(|| AppError::NotFound(format!("预览 {preview_id} 不存在")))?;
            if p.cancelled || cache.cancelled_previews.contains(&preview_id) {
                return Err(AppError::Conflict(
                    "预览已取消，未提交剩余批次已停止".to_owned(),
                ));
            }
            if wall_ms() >= p.expires_at_ms {
                cache.manual_previews.remove(&preview_id);
                return Err(AppError::Conflict(
                    "预览已过期（60 秒有效），请重新预览".to_owned(),
                ));
            }
            p
        };

        self.m14_runtime_gates(true)
            .map_err(AppError::InvalidRequest)?;
        self.load_auction_journals_check()?;

        let mut current_fp = self.manual_account_fp();
        let mut wallet_checked = None;
        if preview.also_sell_steam {
            let gw = self.steam_api();
            let w = gw.wallet_session(self).await.map_err(|e| {
                // Steam 核验失效：立即停止后续同时出售任务并清除预览中的 Steam 计划。
                let mut cache = lock(&self.m14b_cache);
                if let Some(stored) = cache.manual_previews.get_mut(&preview_id) {
                    stored.also_sell_steam = false;
                }
                AppError::Conflict(format!(
                    "执行途中 Steam 登录核验失效：已停止后续同时出售任务并清除剩余 Steam 出售计划（不静默降级上传），已提交订单由三层日志核验：{e}"
                ))
            })?;
            current_fp.push_str(&format!("|steam:{}", w.steamid));
            wallet_checked = Some(w);
        }
        if current_fp != preview.account_fp {
            return Err(AppError::Conflict(
                "预览后账号/连接身份已变化，拒绝提交旧预览".to_owned(),
            ));
        }

        // 提交前完整备份存档目录（每件上传前 execute_one_upload 内还会再次按 D-016 备份）。
        let pre_backup = self.m14_backup("manual_auction_submit")?;

        // 若手动要求 Steam 出售，但全局 steam_auto_sell_enabled 关闭：联动出售仍需开启全局 Steam 出售开关吗？
        // 规范第 5 节：手动勾选 also_sell_steam 不依赖自动开关，但仍需账号核验通过——因此将手动已核验的出售意愿
        // 通过 layer2/link 参数明确推进（在下方按结果处理，不强制要求自动循环开关开启）。

        let mut results: Vec<Value> = Vec::new();
        let mut steam_aborted = false;

        // 自动取回仓库物品：上传前经搬运链路（预演、备份、回执）把选中的仓库格取回背包。
        let mut withdraw_receipt = Value::Null;
        if preview.auto_retrieve_storage {
            let indices: Vec<u32> = preview
                .items
                .iter()
                .filter(|it| it.eligible && it.need_retrieve_from_storage)
                .map(|it| it.slot_index)
                .collect();
            if !indices.is_empty() {
                withdraw_receipt = self.withdraw_storage_for_auction(indices)?;
            }
        }

        for item in preview.items.iter().filter(|it| it.eligible) {
            // 逐件检查取消标志（其它请求 /cancel 可随时终止后续未提交项）。
            {
                let cache = lock(&self.m14b_cache);
                if cache.cancelled_previews.contains(&preview_id)
                    || cache
                        .manual_previews
                        .get(&preview_id)
                        .is_some_and(|p| p.cancelled)
                {
                    results
                        .push(json!({ "uid": item.uid, "status": "cancelled_stopped_remaining" }));
                    break;
                }
            }

            // 防同预览重复提交同一件物品。
            {
                let cache = lock(&self.m14b_cache);
                if cache
                    .manual_previews
                    .get(&preview_id)
                    .is_some_and(|p| p.consumed_uids.contains(&item.uid))
                {
                    results.push(json!({ "uid": item.uid, "status": "skipped_already_submitted_in_preview" }));
                    continue;
                }
            }

            // 若联动 Steam 途中会话失效：立即停止后续 Steam 出售任务（不静默降级为纯上传）。
            if preview.also_sell_steam
                && let Err(e) = self.steam_api().wallet_session(self).await
            {
                steam_aborted = true;
                results.push(json!({
                    "uid": item.uid,
                    "status": "steam_session_lost_aborted_remaining",
                    "reason": e
                }));
                break;
            }

            // 逐件复核当前背包格 uid / instance_id 未变与 gpc 可交易。
            // 自动取回的仓库物品在预览时没有 instance_id，此时以取回后背包实例为准（仍要求 tradable）。
            let (_, inst_json) = self.m14_query_value(M14QueryKind::InventoryInstances, 0)?;
            let live_item = inst_json
                .get("items")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|it| it.get("uid").and_then(Value::as_str) == Some(item.uid.as_str()));
            let live_iid = live_item
                .and_then(|it| it.get("instance_id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let effective_iid = if item.instance_id.is_empty() {
                live_iid
            } else {
                item.instance_id.clone()
            };
            let identity_ok = !effective_iid.is_empty()
                && live_item.is_some_and(|it| {
                    it.get("instance_id").and_then(Value::as_str) == Some(effective_iid.as_str())
                        && it.get("tradable").and_then(Value::as_bool) == Some(true)
                });
            if !identity_ok {
                results.push(json!({
                    "uid": item.uid,
                    "instance_id": effective_iid,
                    "status": "skipped_identity_or_tradable_changed"
                }));
                continue;
            }

            // 标记 consumed（先落内存防并发重复），再执行三层日志上传流程。
            {
                let mut cache = lock(&self.m14b_cache);
                if let Some(stored) = cache.manual_previews.get_mut(&preview_id) {
                    stored.consumed_uids.push(item.uid.clone());
                }
            }

            let cand = CandidateContext {
                slot_index: live_item
                    .and_then(|it| it.get("slot_index"))
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(item.slot_index),
                uid: item.uid.clone(),
                instance_id: effective_iid.clone(),
                base_item_id: item.base_item_key.clone(),
                rarity: String::new(),
                item_level: 0,
            };
            // 手动勾选 also_sell_steam 且不依赖自动开关：本笔 pending 记录标记 also_sell_steam 后，
            // 若完成后执行 Steam 衔接，调用 reconcile_steam_intents 与 process_steam_sale_orders。
            let r = self
                .execute_one_manual_upload(
                    &cand,
                    preview.also_sell_steam && !steam_aborted,
                    verify_rounds,
                    interval_ms,
                )
                .await?;
            results.push(r);
        }

        let _ = wallet_checked;
        // 手动 Steam 上架收尾（不依赖自动开关）。
        if preview.also_sell_steam && !steam_aborted {
            self.reconcile_steam_intents().await?;
            self.process_steam_sale_orders().await?;
        }

        Ok(json!({
            "status": "processed",
            "preview_id": preview_id,
            "pre_backup": pre_backup,
            "withdraw_receipt": withdraw_receipt,
            "steam_aborted": steam_aborted,
            "results": results,
            "note": "取消仅停止后续未提交项；已发送的请求只走三层日志核验，已上服务器挂牌不在本期自动撤销"
        }))
    }

    /// 手动上架专用入口：强制 `source="manual"`，并在完成时按预览 also_sell_steam 进入第二层（不依赖自动出售开关）。
    async fn execute_one_manual_upload(
        &self,
        cand: &CandidateContext,
        also_sell_steam: bool,
        verify_rounds: u32,
        interval_ms: u64,
    ) -> Result<Value, AppError> {
        self.run_upload_with_link(cand, "manual", also_sell_steam, verify_rounds, interval_ms)
            .await
    }

    /// `POST /api/v1/m14/manual-auction/cancel`：只停后续未提交项，绝不强行撤销已发请求或已挂牌物品。
    pub fn m14_manual_auction_cancel(&self, body: &Value) -> Result<Value, AppError> {
        let preview_id = body
            .as_object()
            .and_then(|m| m.get("preview_id"))
            .and_then(Value::as_str)
            .ok_or_else(|| AppError::InvalidRequest("缺少 preview_id".to_owned()))?
            .to_owned();
        let mut cache = lock(&self.m14b_cache);
        let mut remaining = 0usize;
        if let Some(p) = cache.manual_previews.get_mut(&preview_id) {
            p.cancelled = true;
            remaining = p
                .items
                .iter()
                .filter(|it| it.eligible && !p.consumed_uids.contains(&it.uid))
                .count();
        } else {
            cache.cancelled_previews.insert(preview_id.clone());
        }
        cache.cancelled_previews.insert(preview_id.clone());
        Ok(json!({
            "cancelled": true,
            "preview_id": preview_id,
            "stopped_unsubmitted": remaining,
            "note": "取消仅停止后续未提交批次；已发送的请求只走三层日志核验，不强行撤销已上服务器挂牌"
        }))
    }
}

fn intent_asset_matches(it: &UploadIntent, a: &M14AssetLite) -> bool {
    if !a.marketable {
        return false;
    }
    if let Some(hint) = it.steam_def_hint {
        return a.item_def == Some(hint);
    }
    if let Some(mhn) = &it.market_hash_name {
        return a.market_hash_name.as_deref() == Some(mhn.as_str());
    }
    // 无任何市场名/定义提示时不做模糊猜测（宁可保持 awaiting_steam 等人工，也不错认资产）。
    false
}

/// 上传候选（宿主内部使用，含展示字段）。
#[derive(Debug, Clone)]
pub(crate) struct CandidateContext {
    /// 背包格下标。
    pub slot_index: u32,
    /// 背包 `ItemUid`。
    pub uid: String,
    /// 服务器实例编号。
    pub instance_id: String,
    /// 基础物品 ID。
    pub base_item_id: String,
    /// 稀有度文本。
    pub rarity: String,
    /// 物品等级。
    pub item_level: i32,
}
