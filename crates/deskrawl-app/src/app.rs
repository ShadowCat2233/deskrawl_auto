//! 应用状态（`docs/app-spec.md` 第 2 节）：文档、游戏连接、耗时操作、适配、监控与事件。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use deskrawl_adapt::data::LayoutsData;
use deskrawl_adapt::{
    PackageInput, PackageSource, SignatureState, StepStatus, TrustDocument, TrustStore,
    VerifyOptions, check_runtime, verify,
};
use deskrawl_core::{
    AffixComboDoc, EnumCatalog, ItemCatalog, Preview, RuleSet, Snapshot, label_preview, preview,
};
use deskrawl_exec_proto::ActionsFile;
use deskrawl_http::ShutdownHandle;
use deskrawl_steam::{SteamClient, SteamConfig};
use deskrawl_store::{
    ActionLog, DocumentKind, DocumentValue, Loaded, LogLevel, LogRecord, Store, StoreError,
};
use deskrawl_updater::Updater;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast};

use crate::backend::{Desktop, GameBackend};
use crate::error::AppError;
use crate::executor::{Executor, Win32Executor};
use crate::revision::{DocStatus, check_revision, current_revision};
use crate::settings::{MonitorSettings, Settings, WindowSettings};

mod affix_combos;
mod farm;
pub use farm::FarmQuery;
mod m14;
pub use m14::{CubePendingRecord, M14_DEFAULT_CUBE_VERIFY_MS, M14_RISK_TEXT};
mod m14b;
mod m16;
pub use m14b::{
    M14AssetLite, M14BoxFuture, M14ListingLite, M14SellError, M14SellOutcome, M14SteamApi,
    M14WalletLite,
};
pub use m16::{
    M16_RISK_TEXT, M16CraftPendingRecord, M16MerchantPendingRecord, MerchantBuyRunParams,
};
mod managed;
mod native;
pub(crate) mod parity;
mod steam;
mod storage;
mod update;
mod writes;

pub use steam::{
    CookieSource, INVENTORY_TTL, LoginPoll, MAX_STEAM_ITEMS, QUOTE_TTL, SaleItem, parse_sale_items,
};
pub use storage::{
    StorageMoveSpec, TransferSpec, parse_direction, parse_transfer_direction,
    parse_transfer_indices,
};
pub use update::{AUTO_CHECK_DELAY, AUTO_CHECK_INTERVAL, UpdateStatus};
pub use writes::{
    BatchOutcome, BatchReceipt, ItemOutcome, MAX_BATCH, Persistence, RECEIPT_SCHEMA, WriteMode,
    WriteRequest, WriteSource, WriteTarget, add_uid_digests, parse_items, receipt_entry,
};

const EVENT_CAPACITY: usize = 64;
const MONITOR_IDLE: Duration = Duration::from_secs(3600);

/// 推送给 `GET /api/v1/events` 订阅者的事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// 事件名：`state`、`operation`、`snapshot`、`receipt`、`update`、`managed` 或 `steam`。
    pub name: &'static str,
    /// JSON 文本。
    pub data: String,
}

/// 耗时操作的状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationStatus {
    /// 进行中。
    Running,
    /// 成功结束。
    Done,
    /// 失败。
    Failed,
}

/// 一次耗时操作。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OperationRecord {
    /// 操作 ID（UUID v4）。
    pub id: String,
    /// 种类：`connect`、`refresh`、`adapt_load`、`adapt_verify`、`write`、`storage`、`update_install`、
    /// `steam_sell` 或 `steam_cancel`。
    pub kind: &'static str,
    /// 状态。
    pub status: OperationStatus,
    /// 结果说明。
    pub message: Option<String>,
    /// 写操作的回执 ID（仅 `write`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum GameState {
    Disconnected,
    Connecting,
    Connected {
        pid: u32,
        game_build: Option<String>,
    },
    Failed {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CatalogStatus {
    None,
    Loading,
    Ready,
    Failed(String),
}

/// 一条校验步骤记录，供 `GET /api/v1/adapt` 展示。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepView {
    /// 步骤序号（1–7）。
    pub number: u8,
    /// 机器可读的步骤名。
    pub code: &'static str,
    /// 步骤名称。
    pub title: &'static str,
    /// `passed`、`skipped` 或 `failed`。
    pub status: &'static str,
    /// 说明。
    pub detail: String,
}

#[derive(Debug, Clone)]
struct ActivePackage {
    id: String,
    revision: u64,
    signer: Vec<String>,
    source: String,
    runtime_verified: bool,
    layouts: LayoutsData,
    /// 适配包自带的 `actions.json`（缺失时外部包模式严格拒绝启用执行器，不回退本机发现）。
    actions: Option<ActionsFile>,
}

impl ActivePackage {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "revision": self.revision,
            "signer": self.signer,
            "source": self.source,
            "runtime_verified": self.runtime_verified,
            "has_actions": self.actions.is_some(),
        })
    }
}

#[derive(Debug, Default)]
struct AdaptState {
    package: Option<ActivePackage>,
    /// 上一套已加载的适配包（供“回退上一套”互换）。
    previous: Option<ActivePackage>,
    message: Option<String>,
    steps: Vec<StepView>,
    checked_source: Option<String>,
}

struct Inner {
    game: GameState,
    snapshot: Option<Snapshot>,
    enum_catalog: Option<EnumCatalog>,
    item_catalog: Option<ItemCatalog>,
    catalog: CatalogStatus,
    settings: Settings,
    settings_status: DocStatus,
    rules: RuleSet,
    rules_status: DocStatus,
    affix_combos: AffixComboDoc,
    affix_combos_status: DocStatus,
    operation: Option<OperationRecord>,
    adapt: AdaptState,
    monitor_error: Option<String>,
    session: u64,
    /// 写入支持不可用的原因（连接时取得）。
    write_blocker: Option<String>,
    /// 最近一次读到的写入前置状态。
    save_state: Option<Result<deskrawl_game::SaveState, String>>,
    /// 最近一次观察到的游戏场景（仅内存缓存，供托盘摘要每 2 秒读取）。
    last_area: Option<String>,
    update: update::UpdateState,
    shell: ShellStatus,
}

/// 托盘与老板键的状态，由可执行文件在创建托盘、注册热键后报告（`docs/m9-spec.md` 第 2 节）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ShellStatus {
    /// 是否有窗口（`--no-window` 时为 `false`）。
    pub window: bool,
    /// 托盘图标是否已创建。
    pub tray: bool,
    /// 托盘创建失败的原因。
    pub tray_error: Option<String>,
    /// 设置中的老板键（规范写法）。
    pub hotkey: Option<String>,
    /// 老板键是否已注册成功。
    pub hotkey_registered: bool,
    /// 注册失败（例如被占用）的原因。
    pub hotkey_error: Option<String>,
}

/// 构造 [`App`] 所需的组件。
pub struct AppParts {
    /// 数据目录中的文档存储。
    pub store: Store,
    /// 游戏访问。
    pub backend: Arc<dyn GameBackend>,
    /// 桌面集成。
    pub desktop: Arc<dyn Desktop>,
    /// 服务退出句柄（SSE 在退出时结束）。
    pub shutdown: ShutdownHandle,
    /// 命令行 `--offline`。
    pub offline: bool,
    /// 更新器。
    pub updater: Updater,
    /// 当前可执行文件；安装更新时替换其所在目录中的文件。`None` 时不能安装更新。
    pub executable: Option<PathBuf>,
    /// Steam 社区客户端参数（`docs/steam-spec.md`）。
    pub steam: SteamConfig,
    /// 进程内执行器宿主端；`None` 时使用默认的 [`Win32Executor`]。
    pub executor: Option<Arc<dyn Executor>>,
}

/// 应用状态，由 `Arc` 共享；内部状态只在短时间内加锁，从不跨越 `.await` 持有。
pub struct App {
    store: Store,
    log: ActionLog,
    backend: Arc<dyn GameBackend>,
    desktop: Arc<dyn Desktop>,
    shutdown: ShutdownHandle,
    offline_cli: bool,
    updater: Updater,
    executable: Option<PathBuf>,
    inner: Mutex<Inner>,
    documents: Mutex<()>,
    events: broadcast::Sender<Event>,
    monitor_wake: Notify,
    update_wake: Notify,
    /// 本数据目录中是否已有成功的 `apply`（首次扫描回执后缓存）。
    applied: Mutex<Option<bool>>,
    /// 本数据目录中是否已有成功的执行器 `apply`（与 M7 `applied` 隔离，首次只允许存入，D-023）。
    bulk_applied: Mutex<Option<bool>>,
    /// 本数据目录中是否已有成功的仓库批量搬运（首次扫描回执后缓存，D-023）。
    transfer_done: Mutex<Option<bool>>,
    /// 进程内执行器宿主端。
    executor: Arc<dyn Executor>,
    /// 本会话用户是否已确认“没有在拖拽物品”（D-023）。
    drag_confirmed: AtomicBool,
    /// 串行化托管驱动 tick，避免在 `perform` 期间长时间持有 `self.managed` 锁。
    managed_tick_lock: Mutex<()>,
    /// 托管状态机（加锁顺序在内部状态之前，见 `managed` 模块）。
    managed: Mutex<managed::ManagedSlot>,
    /// 托管摘要，供 `state_json` 读取。
    managed_summary: Mutex<Value>,
    managed_wake: Notify,
    /// 托管当前轮次共用的存档备份。
    managed_backup: Mutex<Option<(String, writes::BackupInfo)>>,
    /// Steam 社区客户端；每次请求前经 `network_off` 与 `offline_cli` 判断是否离线。
    steam_client: SteamClient,
    /// Steam 功能状态（与内部状态锁不嵌套持有）。
    steam: Mutex<steam::SteamState>,
    /// settings 中 `network.enabled` 为假（供 Steam 客户端在请求前查询）。
    network_off: Arc<AtomicBool>,
    /// M12b 刷图统计会话、局计时与校准（独立锁，不进 `Inner`、不触发快照 SSE）。
    farm: Mutex<farm::FarmAppState>,
    /// 刷图后台采样循环是否已启动（保证只启动一次）。
    farm_sampler_started: AtomicBool,
    /// M13 长驻原生执行器会话缓存（`App::begin("executor")` 串行化下复用）。
    native_session: Mutex<native::NativeSessionCache>,
    m14_cache: Mutex<m14::M14HostCache>,
    m14b_cache: Mutex<m14b::M14bHostCache>,
    m14_steam_gateway: Mutex<Option<Arc<dyn m14b::M14SteamApi>>>,
    /// M13 原生观察用枚举常量表与地图 5 秒 TTL 缓存（独立锁，避免被 `send` 阻塞）。
    native_meta: Mutex<native::NativeMetaCache>,
    /// 物品流转台账与持续监控状态（M15）。
    parity: Mutex<parity::ParityState>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 读取 settings；损坏或版本过新时使用默认值并报告状态。
fn load_settings(store: &Store) -> Result<(Settings, DocStatus), AppError> {
    match store.load(DocumentKind::Settings) {
        Ok(Loaded::Missing) => Ok((Settings::default(), DocStatus::Ok)),
        Ok(Loaded::Present(doc)) => match &doc.value {
            DocumentValue::Json(value) => Ok(match Settings::from_value(value) {
                Ok(settings) => (settings, DocStatus::Ok),
                Err(_) => (Settings::default(), DocStatus::Corrupt),
            }),
            DocumentValue::Toml(_) => Ok((Settings::default(), DocStatus::Corrupt)),
        },
        Err(StoreError::Corrupt { .. } | StoreError::Migration { .. }) => {
            Ok((Settings::default(), DocStatus::Corrupt))
        }
        Err(StoreError::TooNew { .. }) => Ok((Settings::default(), DocStatus::TooNew)),
        Err(other) => Err(AppError::from_store(other)),
    }
}

/// 读取规则文档；无法通过校验的文档视为损坏。
fn load_rules(store: &Store) -> Result<(RuleSet, DocStatus), AppError> {
    match store.load(DocumentKind::Rules) {
        Ok(Loaded::Missing) => Ok((RuleSet::default(), DocStatus::Ok)),
        Ok(Loaded::Present(doc)) => match &doc.value {
            DocumentValue::Json(value) => Ok(match RuleSet::from_value(value) {
                Ok(rules) => (rules, DocStatus::Ok),
                Err(_) => (RuleSet::default(), DocStatus::Corrupt),
            }),
            DocumentValue::Toml(_) => Ok((RuleSet::default(), DocStatus::Corrupt)),
        },
        Err(StoreError::Corrupt { .. } | StoreError::Migration { .. }) => {
            Ok((RuleSet::default(), DocStatus::Corrupt))
        }
        Err(StoreError::TooNew { .. }) => Ok((RuleSet::default(), DocStatus::TooNew)),
        Err(other) => Err(AppError::from_store(other)),
    }
}

/// 读取词条组合文档；无法通过校验的文档视为损坏（不覆盖原文件）。
fn load_affix_combos(store: &Store) -> Result<(AffixComboDoc, DocStatus), AppError> {
    match store.load(DocumentKind::AffixCombos) {
        Ok(Loaded::Missing) => Ok((AffixComboDoc::default(), DocStatus::Ok)),
        Ok(Loaded::Present(doc)) => match &doc.value {
            DocumentValue::Json(value) => Ok(match AffixComboDoc::from_value(value) {
                Ok(doc) => (doc, DocStatus::Ok),
                Err(_) => (AffixComboDoc::default(), DocStatus::Corrupt),
            }),
            DocumentValue::Toml(_) => Ok((AffixComboDoc::default(), DocStatus::Corrupt)),
        },
        Err(StoreError::Corrupt { .. } | StoreError::Migration { .. }) => {
            Ok((AffixComboDoc::default(), DocStatus::Corrupt))
        }
        Err(StoreError::TooNew { .. }) => Ok((AffixComboDoc::default(), DocStatus::TooNew)),
        Err(other) => Err(AppError::from_store(other)),
    }
}

/// 生成 UUID v4 文本。
pub fn new_operation_id() -> Result<String, AppError> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| AppError::Internal(format!("无法生成随机数：{e}")))?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

fn step_views(steps: &[deskrawl_adapt::StepRecord]) -> Vec<StepView> {
    steps
        .iter()
        .map(|record| {
            let (status, detail) = match &record.status {
                StepStatus::Passed(d) => ("passed", d.clone()),
                StepStatus::Skipped(d) => ("skipped", d.clone()),
                StepStatus::Failed(d) => ("failed", d.clone()),
            };
            StepView {
                number: record.step.number(),
                code: record.step.code(),
                title: record.step.title(),
                status,
                detail,
            }
        })
        .collect()
}

fn runtime_step(result: &Result<(), deskrawl_adapt::AdaptError>) -> StepView {
    let step = deskrawl_adapt::Step::Runtime;
    let (status, detail) = match result {
        Ok(()) => ("passed", "运行时布局与 layouts.json 一致".to_owned()),
        Err(deskrawl_adapt::AdaptError::Rejected { reason, .. }) => ("failed", reason.clone()),
        Err(other) => ("failed", other.to_string()),
    };
    StepView {
        number: step.number(),
        code: step.code(),
        title: step.title(),
        status,
        detail,
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, AppError> + Send + 'static,
) -> Result<T, AppError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| AppError::Internal(format!("后台任务异常结束：{e}")))?
}

impl App {
    /// 加载 settings 与规则文档并构造应用状态。文档损坏时以默认值运行，不覆盖文件。
    pub fn new(parts: AppParts) -> Result<Arc<Self>, AppError> {
        let (settings, settings_status) = load_settings(&parts.store)?;
        let (rules, rules_status) = load_rules(&parts.store)?;
        let (affix_combos, affix_combos_status) = load_affix_combos(&parts.store)?;
        let managed = managed::load(&parts.store)?;
        let managed_summary = managed::summary(managed.machine());
        let log = ActionLog::new(parts.store.data_dir());
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        let network_off = Arc::new(AtomicBool::new(!settings.network.enabled));
        let probe = {
            let network_off = Arc::clone(&network_off);
            let offline_cli = parts.offline;
            Arc::new(move || offline_cli || network_off.load(Ordering::SeqCst))
        };
        let steam_client = SteamClient::new(parts.steam, probe)
            .map_err(|e| AppError::Internal(format!("无法创建 Steam 客户端：{e}")))?;
        let steam = steam::load_state(&parts.store);
        let farm_state = farm::FarmAppState::load(
            parts
                .store
                .data_dir()
                .runtime_dir()
                .join("map_efficiency.json"),
        );
        let ledger_path = parts
            .store
            .data_dir()
            .runtime_dir()
            .join("item-ledger.jsonl");
        Ok(Arc::new(Self {
            store: parts.store,
            log,
            backend: parts.backend,
            desktop: parts.desktop,
            shutdown: parts.shutdown,
            offline_cli: parts.offline,
            updater: parts.updater,
            executable: parts.executable,
            inner: Mutex::new(Inner {
                game: GameState::Disconnected,
                snapshot: None,
                enum_catalog: None,
                item_catalog: None,
                catalog: CatalogStatus::None,
                settings,
                settings_status,
                rules,
                rules_status,
                affix_combos,
                affix_combos_status,
                operation: None,
                adapt: AdaptState::default(),
                monitor_error: None,
                session: 0,
                write_blocker: None,
                save_state: None,
                last_area: None,
                update: update::UpdateState::default(),
                shell: ShellStatus::default(),
            }),
            documents: Mutex::new(()),
            events,
            monitor_wake: Notify::new(),
            update_wake: Notify::new(),
            applied: Mutex::new(None),
            bulk_applied: Mutex::new(None),
            transfer_done: Mutex::new(None),
            executor: parts
                .executor
                .unwrap_or_else(|| Arc::new(Win32Executor::new())),
            drag_confirmed: AtomicBool::new(false),
            managed_tick_lock: Mutex::new(()),
            managed: Mutex::new(managed),
            managed_summary: Mutex::new(managed_summary),
            managed_wake: Notify::new(),
            managed_backup: Mutex::new(None),
            steam_client,
            steam: Mutex::new(steam),
            network_off,
            farm: Mutex::new(farm_state),
            farm_sampler_started: AtomicBool::new(false),
            native_session: Mutex::new(native::NativeSessionCache::default()),
            m14_cache: Mutex::new(m14::M14HostCache::default()),
            m14b_cache: Mutex::new(m14b::M14bHostCache::default()),
            m14_steam_gateway: Mutex::new(None),
            native_meta: Mutex::new(native::NativeMetaCache::default()),
            parity: Mutex::new(parity::ParityState::load(ledger_path)),
        }))
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        lock(&self.inner)
    }

    /// 文档存储。
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// 桌面集成。
    pub fn desktop(&self) -> &dyn Desktop {
        self.desktop.as_ref()
    }

    /// 服务退出句柄。
    pub fn shutdown_handle(&self) -> ShutdownHandle {
        self.shutdown.clone()
    }

    /// 订阅事件。
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    fn emit(&self, name: &'static str, data: String) {
        // 没有订阅者时发送失败，属于正常情况。
        let _ = self.events.send(Event { name, data });
    }

    fn publish_state(&self) {
        self.emit("state", self.state_json().to_string());
    }

    fn publish_operation(&self, op: &OperationRecord) {
        self.emit("operation", json!(op).to_string());
    }

    fn publish_snapshot(&self, captured_at: &str) {
        self.emit(
            "snapshot",
            json!({ "captured_at": captured_at }).to_string(),
        );
    }

    /// 写操作日志。写入失败不影响已经完成的操作，因此忽略错误。
    pub fn log(&self, category: &str, event: &str, message: String, fields: Value) {
        let mut record = LogRecord::new(LogLevel::Info, category, event, message);
        if let Value::Object(map) = fields {
            record.fields = map;
        }
        let _ = self.log.append(record);
    }

    /// 操作日志。
    pub fn action_log(&self) -> &ActionLog {
        &self.log
    }

    /// 本次运行是否禁止远程请求（`--offline` 或 `network.enabled = false`）。
    pub fn offline(&self) -> bool {
        self.offline_cli || !self.inner().settings.network.enabled
    }

    /// 完整 state（`GET /api/v1/state` 与 `state` 事件）。
    pub fn state_json(&self) -> Value {
        let inner = self.inner();
        let game = match &inner.game {
            GameState::Disconnected => json!({ "status": "disconnected" }),
            GameState::Connecting => json!({ "status": "connecting" }),
            GameState::Connected { pid, game_build } => json!({
                "status": "connected",
                "pid": pid,
                "game_build": game_build,
                "snapshot_at": inner.snapshot.as_ref().map(|s| s.captured_at.clone()),
            }),
            GameState::Failed { message } => json!({ "status": "failed", "message": message }),
        };
        let (catalog_status, catalog_message) = match &inner.catalog {
            CatalogStatus::None => ("none", None),
            CatalogStatus::Loading => ("loading", None),
            CatalogStatus::Ready => ("ready", None),
            CatalogStatus::Failed(message) => ("failed", Some(message.clone())),
        };
        let languages = inner
            .item_catalog
            .as_ref()
            .map(|c| c.languages.clone())
            .unwrap_or_default();
        let write_blockers = Self::write_blockers(&inner);
        let online = match &inner.save_state {
            Some(Ok(state)) => Some(state.online),
            _ => None,
        };
        json!({
            "game": game,
            "monitor": {
                "enabled": inner.settings.monitor.enabled,
                "interval_secs": inner.settings.monitor.interval_secs,
                "auto_lock_new": inner.settings.monitor.auto_lock_new,
                "error": inner.monitor_error,
            },
            "operation": inner.operation,
            "adapt": adapt_json(&inner.adapt),
            "catalog": {
                "status": catalog_status,
                "languages": languages,
                "language": effective_language(&inner),
                "message": catalog_message,
            },
            "documents": {
                "settings": inner.settings_status,
                "rules": inner.rules_status,
                "affix_combos": inner.affix_combos_status,
            },
            "offline": self.offline_cli || !inner.settings.network.enabled,
            "write_allowed": write_blockers.is_empty(),
            "write_blockers": write_blockers,
            "writes": {
                "online": online,
                "allow_online": inner.settings.writes.allow_online,
                "applied_before": *lock(&self.applied),
            },
            "shell": inner.shell,
            "managed": lock(&self.managed_summary).clone(),
            "update": {
                "status": inner.update.status(),
                "available": inner.update.available_version(),
            },
        })
    }

    /// 托盘与老板键状态。
    pub fn shell_status(&self) -> ShellStatus {
        self.inner().shell.clone()
    }

    /// 可执行文件报告托盘与老板键状态；有变化时推送 state。
    pub fn set_shell_status(&self, status: ShellStatus) {
        let changed = {
            let mut inner = self.inner();
            let changed = inner.shell != status;
            inner.shell = status;
            changed
        };
        if changed {
            self.publish_state();
        }
    }

    // ---- 耗时操作 ----

    fn begin(&self, kind: &'static str) -> Result<OperationRecord, AppError> {
        self.begin_operation(kind, None)
    }

    fn begin_with_receipt(
        &self,
        kind: &'static str,
        receipt: &str,
    ) -> Result<OperationRecord, AppError> {
        self.begin_operation(kind, Some(receipt.to_owned()))
    }

    fn begin_operation(
        &self,
        kind: &'static str,
        receipt: Option<String>,
    ) -> Result<OperationRecord, AppError> {
        let op = {
            let mut inner = self.inner();
            if inner
                .operation
                .as_ref()
                .is_some_and(|op| op.status == OperationStatus::Running)
            {
                return Err(AppError::Busy);
            }
            let op = OperationRecord {
                id: new_operation_id()?,
                kind,
                status: OperationStatus::Running,
                message: None,
                receipt,
            };
            inner.operation = Some(op.clone());
            op
        };
        self.publish_operation(&op);
        self.publish_state();
        Ok(op)
    }

    fn finish(&self, id: &str, result: Result<String, String>) {
        let op = {
            let mut inner = self.inner();
            let Some(op) = inner.operation.as_mut().filter(|op| op.id == id) else {
                return;
            };
            match result {
                Ok(message) => {
                    op.status = OperationStatus::Done;
                    op.message = Some(message);
                }
                Err(message) => {
                    op.status = OperationStatus::Failed;
                    op.message = Some(message);
                }
            }
            op.clone()
        };
        self.publish_operation(&op);
        self.publish_state();
    }

    fn require_idle(&self) -> Result<(), AppError> {
        let busy = self
            .inner()
            .operation
            .as_ref()
            .is_some_and(|op| op.status == OperationStatus::Running);
        if busy { Err(AppError::Busy) } else { Ok(()) }
    }

    // ---- 游戏连接 ----

    /// 开始连接操作，返回操作 ID。
    pub fn start_connect(self: &Arc<Self>, pid: Option<u32>) -> Result<String, AppError> {
        let op = self.begin("connect")?;
        let session = {
            let mut inner = self.inner();
            inner.session += 1;
            inner.game = GameState::Connecting;
            inner.snapshot = None;
            inner.enum_catalog = None;
            inner.item_catalog = None;
            inner.catalog = CatalogStatus::None;
            inner.monitor_error = None;
            inner.write_blocker = None;
            inner.save_state = None;
            if let Some(package) = inner.adapt.package.as_mut() {
                package.runtime_verified = false;
            }
            inner.session
        };
        self.publish_state();
        let app = Arc::clone(self);
        let id = op.id.clone();
        tokio::spawn(async move {
            let result = app.run_connect(pid, session).await;
            app.finish(&id, result);
        });
        Ok(op.id)
    }

    async fn run_connect(
        self: &Arc<Self>,
        pid: Option<u32>,
        session: u64,
    ) -> Result<String, String> {
        let backend = Arc::clone(&self.backend);
        let outcome = blocking(move || {
            let info = backend.connect(pid)?;
            let catalog = backend.enum_catalog()?;
            let snapshot = backend.snapshot()?;
            let runtime = backend.runtime_types()?;
            let writes = write_status(backend.as_ref());
            Ok((info, catalog, snapshot, runtime, writes))
        })
        .await;
        let (info, catalog, snapshot, runtime, (write_blocker, save_state)) = match outcome {
            Ok(values) => values,
            Err(error) => {
                self.backend.disconnect();
                let message = error.to_string();
                let mut inner = self.inner();
                if inner.session == session {
                    inner.game = GameState::Failed {
                        message: message.clone(),
                    };
                }
                return Err(message);
            }
        };
        let captured_at = snapshot.captured_at.clone();
        let mut runtime_note = None;
        {
            let mut inner = self.inner();
            inner.game = GameState::Connected {
                pid: info.pid,
                game_build: info.game_build.clone(),
            };
            inner.snapshot = Some(snapshot);
            inner.enum_catalog = Some(catalog);
            inner.catalog = CatalogStatus::Loading;
            inner.write_blocker = write_blocker;
            inner.save_state = save_state;
            if let Some(package) = inner.adapt.package.clone() {
                let result = check_runtime(&package.layouts, &runtime);
                inner.adapt.steps.retain(|s| s.number != 7);
                inner.adapt.steps.push(runtime_step(&result));
                match result {
                    Ok(()) => {
                        if let Some(active) = inner.adapt.package.as_mut() {
                            active.runtime_verified = true;
                        }
                    }
                    Err(error) => {
                        let message = format!(
                            "适配包 {} 未通过第 7 步，已回退到本机生成：{error}",
                            package.id
                        );
                        inner.adapt.package = None;
                        inner.adapt.message = Some(message.clone());
                        runtime_note = Some(message);
                    }
                }
            }
        }
        if let Some(note) = &runtime_note {
            self.log("adapt", "package_rejected", note.clone(), json!({}));
        }
        self.publish_snapshot(&captured_at);
        self.spawn_item_catalog(session);
        self.monitor_wake.notify_one();
        let mut message = format!("已连接游戏（PID {}）", info.pid);
        if let Some(note) = runtime_note {
            message.push('；');
            message.push_str(&note);
        }
        Ok(message)
    }

    fn spawn_item_catalog(self: &Arc<Self>, session: u64) {
        let app = Arc::clone(self);
        tokio::spawn(async move {
            let backend = Arc::clone(&app.backend);
            let result = blocking(move || backend.item_catalog()).await;
            {
                let mut inner = app.inner();
                if inner.session != session {
                    return;
                }
                match result {
                    Ok(catalog) => {
                        inner.item_catalog = Some(catalog);
                        inner.catalog = CatalogStatus::Ready;
                    }
                    Err(error) => inner.catalog = CatalogStatus::Failed(error.to_string()),
                }
            }
            app.publish_state();
        });
    }

    /// 断开连接。有操作进行中时返回 `busy`。
    pub fn disconnect(&self) -> Result<(), AppError> {
        self.require_idle()?;
        self.drag_confirmed.store(false, Ordering::SeqCst);
        self.backend.disconnect();
        {
            let mut inner = self.inner();
            inner.session += 1;
            inner.game = GameState::Disconnected;
            inner.snapshot = None;
            inner.enum_catalog = None;
            inner.item_catalog = None;
            inner.catalog = CatalogStatus::None;
            inner.monitor_error = None;
            inner.write_blocker = None;
            inner.save_state = None;
            inner.last_area = None;
            if let Some(package) = inner.adapt.package.as_mut() {
                package.runtime_verified = false;
            }
        }
        self.publish_state();
        Ok(())
    }

    /// 通过 Steam 协议启动游戏（M10c；AppID 来自本机 `appmanifest_*.acf`，不写死）。
    pub fn launch_game(&self) -> Result<Value, AppError> {
        let connected = matches!(self.inner().game, GameState::Connected { .. });
        if connected {
            return Ok(json!({
                "ok": true,
                "already_running": true,
                "message": "游戏已在运行",
            }));
        }
        let app_id = self
            .backend
            .steam_app_id()
            .ok_or_else(|| AppError::NotFound("无法从本机 Steam 清单读取游戏 AppID".to_owned()))?;
        self.desktop
            .launch_steam_game(app_id)
            .map_err(AppError::Internal)?;
        self.log(
            "game",
            "launch",
            format!("已请求通过 Steam 启动游戏（AppID {app_id}）"),
            json!({ "app_id": app_id }),
        );
        Ok(json!({
            "ok": true,
            "already_running": false,
            "app_id": app_id,
            "message": "已发送启动请求",
        }))
    }

    /// 向已连接的游戏主窗口发送 `WM_CLOSE` 正常关闭（M10c；保存中或无法确认存档状态时拒绝，绝不强杀）。
    pub fn close_game(&self) -> Result<Value, AppError> {
        self.require_idle()?;
        if lock(&self.managed).machine().state.status.is_active() {
            return Err(AppError::Busy);
        }
        let pid = match self.inner().game {
            GameState::Connected { pid, .. } => pid,
            _ => return Err(AppError::NotConnected),
        };
        let save = self.backend.save_state().map_err(|err| {
            AppError::Conflict(format!("无法确认游戏存档状态，已拒绝关闭：{err}"))
        })?;
        if save.saving {
            return Err(AppError::Conflict(
                "存档系统正在保存，请等待保存完成后再关闭游戏".to_owned(),
            ));
        }
        self.desktop
            .close_game_window(pid)
            .map_err(AppError::Internal)?;
        self.log(
            "game",
            "close",
            format!("已向游戏窗口发送正常关闭请求（PID {pid}）"),
            json!({ "pid": pid }),
        );
        Ok(json!({ "ok": true, "pid": pid }))
    }

    /// 清理主窗口内置 WebView2 磁盘缓存（M10c；`--no-window` 模式返回 410）。
    pub fn clear_cache(&self) -> Result<Value, AppError> {
        let result = self
            .desktop
            .clear_webview_cache()
            .ok_or_else(|| AppError::Disabled("无窗口模式下没有内置界面缓存".to_owned()))?;
        let cleared = result.map_err(AppError::Internal)?;
        self.log(
            "settings",
            "clear_cache",
            format!("已清理内置界面磁盘缓存（{cleared} 个目录）"),
            json!({ "cleared": cleared }),
        );
        Ok(json!({ "ok": true, "cleared": cleared }))
    }

    /// 供托盘菜单每 2 秒刷新的只读状态摘要（仅读取内存缓存，绝不发网络请求）。
    pub fn tray_summary(&self) -> (String, String) {
        let (connected, area) = {
            let inner = self.inner();
            (
                matches!(inner.game, GameState::Connected { .. }),
                inner.last_area.clone(),
            )
        };
        let slot = lock(&self.managed);
        let state = &slot.machine().state;
        let round = state.round.as_ref().map_or(state.rounds, |r| r.number);
        let locked = state.round.as_ref().map_or(0, |r| r.locked.len());
        let processed = state
            .round
            .as_ref()
            .and_then(|r| r.verification.as_ref())
            .map_or(0, |v| v.processed as usize);
        let status = match state.status {
            deskrawl_managed::Status::Idle => "idle",
            deskrawl_managed::Status::Paused => "paused",
            deskrawl_managed::Status::Stopped => "stopped",
            _ => "running",
        };
        crate::format_tray_summary(
            connected,
            area.as_deref(),
            Some(status),
            round,
            locked,
            processed,
        )
    }

    fn connected_session(&self) -> Option<u64> {
        let inner = self.inner();
        matches!(inner.game, GameState::Connected { .. }).then_some(inner.session)
    }

    /// 开始刷新快照操作。
    pub fn start_refresh(self: &Arc<Self>) -> Result<String, AppError> {
        if self.connected_session().is_none() {
            return Err(AppError::NotConnected);
        }
        let op = self.begin("refresh")?;
        let app = Arc::clone(self);
        let id = op.id.clone();
        tokio::spawn(async move {
            let result = app.refresh_snapshot().await.map_err(|e| e.to_string());
            app.finish(&id, result.map(|at| format!("快照已更新（{at}）")));
        });
        Ok(op.id)
    }

    /// 读取一次快照并保存；返回快照时间。游戏退出时进入失败状态。
    async fn refresh_snapshot(&self) -> Result<String, AppError> {
        let session = self.connected_session().ok_or(AppError::NotConnected)?;
        let backend = Arc::clone(&self.backend);
        let result = blocking(move || {
            let snapshot = backend.snapshot()?;
            Ok((snapshot, write_status(backend.as_ref())))
        })
        .await;
        let captured_at = {
            let mut inner = self.inner();
            if inner.session != session {
                return Err(AppError::NotConnected);
            }
            match result {
                Ok((snapshot, (write_blocker, save_state))) => {
                    let at = snapshot.captured_at.clone();
                    inner.snapshot = Some(snapshot);
                    inner.monitor_error = None;
                    inner.write_blocker = write_blocker;
                    inner.save_state = save_state;
                    at
                }
                Err(error) => {
                    drop(inner);
                    if let AppError::GameLost { .. } = error {
                        self.mark_game_lost(session, &error);
                    }
                    self.publish_state();
                    return Err(error);
                }
            }
        };
        self.publish_snapshot(&captured_at);
        self.publish_state();
        Ok(captured_at)
    }

    /// 游戏已退出：进入失败状态并清空与连接相关的数据（`session` 不变时）。
    fn mark_game_lost(&self, session: u64, error: &AppError) {
        let mut inner = self.inner();
        if inner.session != session {
            return;
        }
        self.drag_confirmed.store(false, Ordering::SeqCst);
        inner.session += 1;
        inner.game = GameState::Failed {
            message: error.to_string(),
        };
        inner.snapshot = None;
        inner.enum_catalog = None;
        inner.item_catalog = None;
        inner.catalog = CatalogStatus::None;
        inner.write_blocker = None;
        inner.save_state = None;
    }

    // ---- 监控 ----

    /// 启动定时刷新任务与托管驱动任务；服务退出时结束。需要在 tokio 运行时中调用。
    pub fn spawn_monitor(self: &Arc<Self>) {
        self.spawn_managed();
        self.spawn_farm_sampler();
        let app = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let MonitorSettings {
                    enabled,
                    interval_secs,
                    auto_lock_new,
                } = app.inner().settings.monitor;
                let active = enabled || auto_lock_new;
                let wait = if active {
                    Duration::from_secs(u64::from(interval_secs))
                } else {
                    MONITOR_IDLE
                };
                tokio::select! {
                    () = app.shutdown.triggered() => break,
                    () = app.monitor_wake.notified() => continue,
                    () = tokio::time::sleep(wait) => {}
                }
                if !active || app.connected_session().is_none() || app.require_idle().is_err() {
                    continue;
                }
                match app.refresh_snapshot().await {
                    Ok(_) => app.parity_after_refresh().await,
                    Err(error) => {
                        app.inner().monitor_error = Some(error.to_string());
                        app.publish_state();
                    }
                }
            }
        });
    }

    /// 修改监控设置：运行时立即生效，并尽量写入 settings。
    pub fn set_monitor(&self, monitor: MonitorSettings) -> Result<Value, AppError> {
        self.update_settings(None, false, |settings| {
            settings.monitor = monitor;
            Ok(())
        })?;
        self.log(
            "settings",
            "monitor_changed",
            format!(
                "监控{}，间隔 {} 秒{}",
                if monitor.enabled { "开启" } else { "关闭" },
                monitor.interval_secs,
                if monitor.auto_lock_new {
                    "，持续监控新增装备自动锁定已开启"
                } else {
                    ""
                }
            ),
            json!({ "enabled": monitor.enabled, "interval_secs": monitor.interval_secs, "auto_lock_new": monitor.auto_lock_new }),
        );
        Ok(
            json!({ "enabled": monitor.enabled, "interval_secs": monitor.interval_secs, "auto_lock_new": monitor.auto_lock_new }),
        )
    }

    // ---- 快照与预览 ----

    /// 当前快照与按设置语言附加显示名的预览。
    pub fn snapshot_with_preview(&self) -> Result<Value, AppError> {
        let inner = self.inner();
        let preview = labelled_preview(&inner, &inner.rules)?;
        let snapshot = inner.snapshot.as_ref().ok_or(AppError::NotConnected)?;
        let mut snapshot = json!(snapshot);
        add_uid_digests(&mut snapshot);
        Ok(json!({ "snapshot": snapshot, "preview": preview }))
    }

    /// 草稿规则集对当前快照的预览。
    pub fn preview_rules(&self, rules: &RuleSet) -> Result<Value, AppError> {
        let inner = self.inner();
        let preview = labelled_preview(&inner, rules)?;
        Ok(json!({ "preview": preview }))
    }

    /// `GET /api/v1/character` 的内容（M11a）：角色已穿戴装备、基础信息、换装参考战力。
    pub fn character_json(&self) -> Result<Value, AppError> {
        let equipment = self.backend.character_equipment()?;
        let inner = self.inner();
        let enums = inner.enum_catalog.as_ref().ok_or(AppError::NotConnected)?;
        let snapshot = inner.snapshot.as_ref();
        let language = effective_language(&inner);
        let language = language.as_deref();
        let item_catalog = inner.item_catalog.as_ref();
        let default_lang = item_catalog
            .and_then(|c| c.default_language())
            .unwrap_or("English");
        let lang = language.unwrap_or(default_lang);

        let named = |kind: deskrawl_core::EnumKind, value: i64| -> Value {
            let name = enums.name_of(kind, value).map(str::to_owned);
            let label = name
                .as_deref()
                .and_then(|constant| item_catalog.and_then(|c| c.enum_label(kind, constant, lang)));
            json!({ "value": value, "name": name, "label": label })
        };
        let labels = |asset: Option<&str>,
                      item_type: Option<&str>|
         -> (Option<String>, Option<deskrawl_core::ItemCategory>) {
            let name = asset.map(|a| {
                item_catalog
                    .and_then(|c| c.item_name(a, lang))
                    .map(str::to_owned)
                    .unwrap_or_else(|| a.to_owned())
            });
            let category = asset
                .and_then(|a| item_catalog.and_then(|c| c.item_category(a)))
                .or_else(|| item_type.map(deskrawl_core::ItemCategory::from_item_type_name));
            (name, category)
        };
        let minion_name = |value: i32| -> bool {
            enums.name_of(deskrawl_core::EnumKind::EquipSlot, i64::from(value)) == Some("Minion")
        };

        // 已穿戴槽位
        let mut slots = Vec::new();
        for equipped in &equipment.slots {
            let mut entry = json!({
                "slot": equipped.slot,
                "slot_value": equipped.slot_value,
                "uid": equipped.uid,
            });
            if let Some(item) = &equipped.item {
                let slot = deskrawl_core::Slot {
                    index: u32::try_from(equipped.slot_value).unwrap_or(0),
                    count: 1,
                    uid: equipped.uid.clone(),
                    slot_locked: false,
                    item: Some(item.clone()),
                    instance: equipped.instance.clone(),
                    issues: Vec::new(),
                };
                let view = deskrawl_core::item_view(&slot, enums);
                let item_type_name =
                    enums.name_of(deskrawl_core::EnumKind::ItemType, i64::from(item.item_type));
                let (name, category) = labels(item.asset.as_deref(), item_type_name);
                let item_type_view = view.definition.as_ref().map(|d| json!({
                    "item_type": named_for(enums, item_catalog, lang, deskrawl_core::EnumKind::ItemType, item.item_type),
                    "equip_slot": named_for(enums, item_catalog, lang, deskrawl_core::EnumKind::EquipSlot, item.equip_slot),
                    "base_rarity": named_for(enums, item_catalog, lang, deskrawl_core::EnumKind::Rarity, item.base_rarity),
                    "classes": d.classes,
                }));
                let power = match &equipped.instance {
                    deskrawl_core::InstanceState::Present(instance) => {
                        deskrawl_core::score_affixes(&instance.affixes, enums)
                    }
                    _ => deskrawl_core::PowerScore::default(),
                };
                let affixes: Value = match &view.instance {
                    Some(instance) => instance
                        .affixes
                        .iter()
                        .map(|a| {
                            let stat_label =
                                a.stat.name.as_deref().and_then(|c| {
                                    item_catalog.and_then(|cat| cat.stat_name(c, lang))
                                });
                            json!({
                                "stat": a.stat,
                                "stat_label": stat_label,
                                "kind": a.kind,
                                "value": a.value,
                            })
                        })
                        .collect(),
                    None => json!([]),
                };
                let instance_view = view.instance.as_ref().map(|i| {
                    json!({
                        "item_level": i.item_level,
                        "rarity": named(deskrawl_core::EnumKind::Rarity, i.rarity.value),
                        "locked": i.locked,
                        "upgrade_level": i.upgrade_level,
                        "is_ancient": i.is_ancient,
                        "is_black_mist": i.is_black_mist,
                        "affixes": affixes,
                    })
                });
                entry["name"] = json!(name);
                entry["asset"] = json!(item.asset);
                entry["category"] = json!(category);
                entry["owner"] = json!(if minion_name(item.equip_slot) {
                    "minion"
                } else {
                    "character"
                });
                entry["definition"] = json!(item_type_view);
                entry["instance_state"] = json!(view.instance_state);
                entry["instance"] = json!(instance_view);
                entry["power"] = json!(power);
            } else {
                entry["item"] = Value::Null;
            }
            slots.push(entry);
        }

        // 背包 / 仓库中可换装的候选装备与参考战力对比
        let mut candidates = Vec::new();
        if let Some(snapshot) = snapshot {
            for container in &snapshot.containers {
                if !container.available {
                    continue;
                }
                for slot in &container.slots {
                    let (Some(item), deskrawl_core::InstanceState::Present(instance)) =
                        (&slot.item, &slot.instance)
                    else {
                        continue;
                    };
                    if !slot.issues.is_empty() {
                        continue;
                    }
                    if let Some(hero_class) = equipment.hero_class
                        && item.class_mask & hero_class == 0
                    {
                        continue;
                    }
                    let Some(slot_type) = enums.name_of(
                        deskrawl_core::EnumKind::EquipSlot,
                        i64::from(item.equip_slot),
                    ) else {
                        continue;
                    };
                    let targets: &[&str] = match slot_type {
                        "Ring" => &["Ring1", "Ring2"],
                        "Weapon" => &["Weapon"],
                        "Helm" => &["Helm"],
                        "Chest" => &["Chest"],
                        "Pants" => &["Pants"],
                        "Boots" => &["Boots"],
                        "Belt" => &["Belt"],
                        "Necklace" => &["Necklace"],
                        "Shoulder" => &["Shoulder"],
                        "Gloves" => &["Gloves"],
                        "Back" => &["Back"],
                        "Minion" => &["Minion"],
                        _ => continue,
                    };
                    let mut comparisons = Vec::new();
                    for target in targets {
                        let current: &[deskrawl_core::Affix] = equipment
                            .slots
                            .iter()
                            .find(|s| s.slot == *target)
                            .and_then(|s| match &s.instance {
                                deskrawl_core::InstanceState::Present(i) => {
                                    Some(i.affixes.as_slice())
                                }
                                _ => None,
                            })
                            .unwrap_or(&[]);
                        let cmp = deskrawl_core::compare_affixes(current, &instance.affixes, enums);
                        comparisons.push(json!({
                            "slot": target,
                            "current": cmp.current,
                            "candidate": cmp.candidate,
                            "delta": (cmp.delta * 100.0).round() / 100.0,
                        }));
                    }
                    let item_type_name =
                        enums.name_of(deskrawl_core::EnumKind::ItemType, i64::from(item.item_type));
                    let (name, category) = labels(item.asset.as_deref(), item_type_name);
                    candidates.push(json!({
                        "container": container.kind,
                        "index": slot.index,
                        "name": name,
                        "asset": item.asset,
                        "category": category,
                        "owner": if minion_name(item.equip_slot) { "minion" } else { "character" },
                        "comparisons": comparisons,
                    }));
                }
            }
        }

        Ok(json!({
            "hero": {
                "class": equipment.hero_class.map(|v| named(deskrawl_core::EnumKind::HeroClass, i64::from(v))),
                "primary_stat": equipment.primary_stat.map(|v| json!({ "value": v, "name": equipment.primary_stat_name })),
                "level": equipment.level,
                "max_hp": equipment.max_hp,
                "current_hp": equipment.current_hp,
                "max_mana": equipment.max_mana,
                "current_mana": equipment.current_mana,
            },
            "slots": slots,
            "candidates": candidates,
            "issues": equipment.issues,
            "disclaimer": "换装参考战力仅供参考：仅为固定单体目标下的词条加权估算，不代表游戏实际战力，不模拟特殊装备效果。",
        }))
    }

    /// `GET /api/v1/plan/preview`：当前在线战斗关卡的掉落计划预览（M12a，纯只读、不缓存、不落盘）。
    pub fn plan_preview_json(&self) -> Result<Value, AppError> {
        use deskrawl_core::plan_preview::{
            PlanDefInput, PlanItemInput, PlanModifierInput, evaluate_plan_item,
        };
        use deskrawl_core::{EnumKind, ItemCategory, Outcome};
        use deskrawl_game::WavePlanStatus;

        let preview = self.backend.wave_plan_preview()?;
        let inner = self.inner();
        let enums = inner.enum_catalog.as_ref().ok_or(AppError::NotConnected)?;
        let item_catalog = inner.item_catalog.as_ref();
        let default_lang = item_catalog
            .and_then(|c| c.default_language())
            .unwrap_or("English");
        let lang = effective_language(&inner).unwrap_or_else(|| default_lang.to_owned());
        let lang = lang.as_str();

        let (ruleset, rules_message) = if inner.rules.rules.is_empty() {
            (None, Some("规则未编译或为空，本页暂不显示规则高亮"))
        } else {
            match inner.rules.compile(enums) {
                Ok(compiled) => (Some(compiled), None),
                Err(_) => (None, Some("规则编译失败，本页暂不显示规则高亮")),
            }
        };
        let rules_available = ruleset.is_some();
        let mut issues = preview.issues.clone();
        if let Some(msg) = rules_message {
            issues.push(msg.to_owned());
        }

        let mut valid_item_count = 0usize;
        let mut skipped_item_count = 0usize;
        let mut total_qty = 0i64;
        let mut total_gold = 0i64;
        let mut waves = Vec::new();

        if preview.status == WavePlanStatus::Ready {
            for wave in &preview.waves {
                total_gold = total_gold.saturating_add(i64::from(wave.gold.max(0)));
                let mut items = Vec::new();
                for item in &wave.items {
                    let def_input = item.def.as_ref().map(|d| PlanDefInput {
                        item_type: d.item_type,
                        base_rarity: d.base_rarity,
                        equip_slot: d.equip_slot,
                        class_mask: d.class_mask,
                        max_stack: d.max_stack,
                        has_ancient_of: d.has_ancient_of,
                    });
                    let input = PlanItemInput {
                        base_item_id: item.base_item_id.clone(),
                        slot: item.slot.clone(),
                        rarity: item.rarity.clone(),
                        item_level: item.item_level,
                        ancient: item.ancient,
                        black_mist: item.black_mist,
                        qty: item.qty,
                        modifiers: item
                            .modifiers
                            .iter()
                            .map(|m| PlanModifierInput {
                                stat: m.stat.clone(),
                                modifier_type: m.modifier_type.clone(),
                                value: m.value,
                            })
                            .collect(),
                        def: def_input,
                    };
                    let ev = evaluate_plan_item(&input, enums, ruleset.as_ref());
                    if ev.resolvable {
                        valid_item_count += 1;
                        total_qty = total_qty.saturating_add(i64::from(item.qty.max(0)));
                    } else {
                        skipped_item_count += 1;
                    }

                    let name = item_catalog
                        .and_then(|c| c.item_name(&item.base_item_id, lang))
                        .unwrap_or(&item.base_item_id);
                    let icon_asset =
                        if deskrawl_game::icons::is_valid_icon_asset(&item.base_item_id) {
                            Some(item.base_item_id.clone())
                        } else {
                            None
                        };

                    let rarity_label = ev.rarity_constant.as_deref().map_or_else(
                        || format!("#{}", ev.rarity_value),
                        |constant| {
                            item_catalog
                                .and_then(|c| c.enum_label(EnumKind::Rarity, constant, lang))
                                .unwrap_or(constant)
                                .to_owned()
                        },
                    );
                    let rarity_color = if item.black_mist {
                        item_catalog
                            .and_then(|c| c.rarity_color("BlackMist"))
                            .or_else(|| {
                                ev.rarity_constant.as_deref().and_then(|constant| {
                                    item_catalog.and_then(|c| c.rarity_color(constant))
                                })
                            })
                    } else {
                        ev.rarity_constant.as_deref().and_then(|constant| {
                            item_catalog.and_then(|c| c.rarity_color(constant))
                        })
                    };

                    let slot_name = enums
                        .name_of(EnumKind::EquipSlot, i64::from(ev.equip_slot_value))
                        .map(str::to_owned);
                    let slot_label = slot_name.as_deref().map_or_else(
                        || ev.equip_slot_value.to_string(),
                        |constant| {
                            item_catalog
                                .and_then(|c| c.enum_label(EnumKind::EquipSlot, constant, lang))
                                .unwrap_or(constant)
                                .to_owned()
                        },
                    );

                    let category = item_catalog
                        .and_then(|c| c.item_category(&item.base_item_id))
                        .or_else(|| {
                            item.def.as_ref().and_then(|d| {
                                enums
                                    .name_of(EnumKind::ItemType, i64::from(d.item_type))
                                    .map(ItemCategory::from_item_type_name)
                            })
                        })
                        .unwrap_or(ItemCategory::Other);

                    let modifiers: Vec<Value> = item
                        .modifiers
                        .iter()
                        .zip(ev.affixes.iter())
                        .map(|(m, a)| {
                            let stat_const = if a.stat_fallback {
                                None
                            } else {
                                enums.name_of(EnumKind::Stat, i64::from(a.stat))
                            };
                            let stat_label = match stat_const {
                                Some(c) => item_catalog
                                    .and_then(|cat| cat.enum_label(EnumKind::Stat, c, lang))
                                    .unwrap_or(c)
                                    .to_owned(),
                                None => item_catalog
                                    .and_then(|cat| cat.enum_label(EnumKind::Stat, &m.stat, lang))
                                    .unwrap_or(&m.stat)
                                    .to_owned(),
                            };
                            let kind_const = if a.kind_fallback {
                                None
                            } else {
                                enums.name_of(EnumKind::ModifierKind, i64::from(a.kind))
                            };
                            let kind_label = match kind_const {
                                Some(c) => item_catalog
                                    .and_then(|cat| cat.enum_label(EnumKind::ModifierKind, c, lang))
                                    .unwrap_or(c)
                                    .to_owned(),
                                None => m.modifier_type.clone(),
                            };
                            let mut warnings = Vec::new();
                            if a.stat_fallback {
                                warnings.push("属性名未识别（游戏内将按默认属性结算）");
                            }
                            if a.kind_fallback {
                                warnings.push("词条数值类型未识别（游戏内将按默认类型结算）");
                            }
                            if !a.value_valid {
                                warnings.push("词条数值非有限值，实际效果以游戏结算为准");
                            }
                            let warning = if warnings.is_empty() {
                                Value::Null
                            } else {
                                json!(warnings.join("；"))
                            };
                            json!({
                                "stat_label": stat_label,
                                "kind_label": kind_label,
                                "value": a.value,
                                "value_valid": a.value_valid,
                                "raw_stat": m.stat,
                                "raw_kind": m.modifier_type,
                                "warning": warning,
                            })
                        })
                        .collect();

                    let highlight = rules_available
                        && ev.resolvable
                        && matches!(ev.outcome, Outcome::Match | Outcome::Unknown);
                    items.push(json!({
                        "name": name,
                        "icon_asset": icon_asset,
                        "category": category.as_str(),
                        "category_label": category.label(),
                        "rarity": {
                            "value": ev.rarity_value,
                            "name": ev.rarity_constant,
                            "label": rarity_label,
                            "color": rarity_color,
                            "fallback": ev.rarity_fallback,
                            "raw": item.rarity,
                        },
                        "equip_slot": {
                            "value": ev.equip_slot_value,
                            "name": slot_name,
                            "label": slot_label,
                            "from_plan": ev.equip_slot_from_plan,
                        },
                        "item_level": item.item_level,
                        "qty": item.qty,
                        "ancient": item.ancient,
                        "black_mist": item.black_mist,
                        "sockets": item.sockets,
                        "drop_id": item.drop_id,
                        "base_item_id": item.base_item_id,
                        "resolvable": ev.resolvable,
                        "skipped_reason": if ev.resolvable {
                            Value::Null
                        } else {
                            json!("物品定义未解析，实际结算将被跳过")
                        },
                        "modifiers": modifiers,
                        "rule": {
                            "outcome": ev.outcome,
                            "decider": ev.decider_name,
                            "active_names": ev.active_names,
                            "highlight": highlight,
                        },
                    }));
                }
                waves.push(json!({
                    "wave": wave.wave,
                    "wave_type": wave.wave_type,
                    "level": wave.level,
                    "enemy_count": wave.enemy_count,
                    "boss_groups": wave.boss_groups,
                    "planned_xp": wave.planned_xp,
                    "gold": wave.gold,
                    "potion_charges": wave.potion_charges,
                    "loot_present": wave.loot_present,
                    "items": items,
                }));
            }
        }

        Ok(json!({
            "status": preview.status,
            "reason": preview.reason,
            "reason_code": preview.reason_code,
            "area": preview.area,
            "game_state": preview.game_state,
            "character_mode": preview.character_mode,
            "summary": {
                "map_id": preview.map_id,
                "difficulty": preview.difficulty,
                "mythic_tier": preview.mythic_tier,
                "is_mythic_map": preview.is_mythic_map,
                "wave_count": preview.waves.len(),
                "valid_item_count": valid_item_count,
                "skipped_item_count": skipped_item_count,
                "total_qty": total_qty,
                "total_gold": total_gold,
                "total_planned_xp": preview.total_planned_xp,
                "rules_available": rules_available,
            },
            "waves": waves,
            "issues": issues,
        }))
    }

    /// `POST /api/v1/rules/copy`：按装备复制规则（`docs/m11a-spec.md` 第 4 节）。
    pub fn copy_rule(
        &self,
        expected_revision: &str,
        source_id: &str,
        equip_slot: &str,
        name: Option<&str>,
    ) -> Result<Value, AppError> {
        let (revision, saved) = self.update_rules(expected_revision, |current, catalog| {
            let (next, new_id, index) =
                crate::rules_ops::copy_for_equipment(current, source_id, equip_slot, name)?;
            if let Some(catalog) = catalog {
                let compiled = next.compile(catalog).map_err(AppError::RuleInvalid)?;
                crate::rules_ops::require_resolved(&compiled, index, "rule")?;
            }
            let saved = next.rules.get(index).cloned();
            Ok((next, (new_id, saved)))
        })?;
        let (new_id, saved) = saved;
        self.log(
            "rules",
            "rule_copied",
            format!("按装备复制规则 {source_id} → {new_id}（{equip_slot}）"),
            json!({ "source_id": source_id, "id": new_id, "equip_slot": equip_slot, "revision": revision }),
        );
        Ok(json!({ "rule": saved, "revision": revision }))
    }

    /// 枚举目录（无连接时为 `None`）。
    pub fn enum_catalog(&self) -> Option<EnumCatalog> {
        self.inner().enum_catalog.clone()
    }

    /// `GET /api/v1/catalog` 的内容。
    pub fn catalog_json(&self) -> Result<Value, AppError> {
        let inner = self.inner();
        let enums = inner.enum_catalog.as_ref().ok_or(AppError::NotConnected)?;
        let language = effective_language(&inner);
        let mut out = serde_json::Map::new();
        for kind in deskrawl_core::EnumKind::ALL {
            let name = match serde_json::to_value(kind) {
                Ok(Value::String(name)) => name,
                _ => continue,
            };
            let entries: Vec<Value> = enums
                .constants(kind)
                .iter()
                .map(|(constant, value)| {
                    let label = inner
                        .item_catalog
                        .as_ref()
                        .zip(language.as_deref())
                        .and_then(|(catalog, language)| {
                            catalog.enum_label(kind, constant, language)
                        });
                    match label {
                        Some(label) => json!({ "name": constant, "value": value, "label": label }),
                        None => json!({ "name": constant, "value": value }),
                    }
                })
                .collect();
            out.insert(name, Value::Array(entries));
        }
        let languages = inner
            .item_catalog
            .as_ref()
            .map(|c| c.languages.clone())
            .unwrap_or_default();
        let rarity_colors = inner
            .item_catalog
            .as_ref()
            .map(|c| c.rarity_colors.clone())
            .unwrap_or_default();
        let categories: Vec<Value> = deskrawl_core::ItemCategory::ALL
            .iter()
            .map(|c| json!({ "name": c.as_str(), "label": c.label() }))
            .collect();
        let items: Vec<Value> = inner
            .item_catalog
            .as_ref()
            .map(|catalog| {
                let lang = language.as_deref().unwrap_or(deskrawl_core::ENGLISH);
                catalog
                    .definitions
                    .keys()
                    .map(|asset| {
                        let display = catalog.item_name(asset, lang).unwrap_or(asset);
                        let cat = catalog
                            .item_category(asset)
                            .map(deskrawl_core::ItemCategory::as_str)
                            .unwrap_or("other");
                        json!({
                            "asset": asset,
                            "name": display,
                            "category": cat,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let difficulties: Vec<Value> = self
            .native_game_enum_tables()
            .world_difficulty
            .into_iter()
            .map(|(name, value)| {
                let label = match name.as_str() {
                    "Normal" => "普通".to_owned(),
                    "Nightmare" => "噩梦".to_owned(),
                    "Hell" => "地狱".to_owned(),
                    other => other.to_owned(),
                };
                json!({ "name": name, "value": value, "label": label })
            })
            .collect();
        Ok(json!({
            "enums": out,
            "languages": languages,
            "language": language,
            "rarity_colors": rarity_colors,
            "categories": categories,
            "items": items,
            "difficulties": difficulties,
        }))
    }

    /// 读取运行时缓存的物品图标 PNG（严格校验资源名并防止目录穿越）。
    pub fn item_icon(&self, asset: &str) -> Result<Vec<u8>, AppError> {
        const MAX_ICON_BYTES: u64 = 2 * 1024 * 1024;
        if !deskrawl_game::icons::is_valid_icon_asset(asset) {
            return Err(AppError::InvalidRequest("图标资源名非法".to_owned()));
        }
        let dir = self
            .store
            .data_dir()
            .runtime_dir()
            .join(crate::ITEM_ICONS_DIR);
        let path = dir.join(format!("{asset}.png"));
        if !path.is_file() {
            return Err(AppError::NotFound(format!("未找到图标 {asset}")));
        }
        let canonical_dir = std::fs::canonicalize(&dir)
            .map_err(|_| AppError::NotFound(format!("未找到图标 {asset}")))?;
        let canonical_file = std::fs::canonicalize(&path)
            .map_err(|_| AppError::NotFound(format!("未找到图标 {asset}")))?;
        if !canonical_file.starts_with(&canonical_dir) {
            return Err(AppError::InvalidRequest("图标路径越界".to_owned()));
        }
        let meta = std::fs::metadata(&canonical_file)
            .map_err(|e| AppError::Internal(format!("读取图标元数据失败：{e}")))?;
        if meta.len() > MAX_ICON_BYTES {
            return Err(AppError::Internal("图标文件过大".to_owned()));
        }
        std::fs::read(&canonical_file).map_err(|e| AppError::Internal(format!("读取图标失败：{e}")))
    }

    // ---- 文档 ----

    /// 当前规则文档。
    pub fn rules(&self) -> RuleSet {
        self.inner().rules.clone()
    }

    /// `GET /api/v1/rules` 的内容。
    pub fn rules_json(&self) -> Result<Value, AppError> {
        let revision = current_revision(&self.store, DocumentKind::Rules)?;
        let inner = self.inner();
        let compiled = match &inner.enum_catalog {
            Some(catalog) => Some(
                inner
                    .rules
                    .compile(catalog)
                    .map_err(AppError::RuleInvalid)?,
            ),
            None => None,
        };
        let status: Vec<Value> = inner
            .rules
            .rules
            .iter()
            .enumerate()
            .map(|(index, rule)| {
                let entry = compiled.as_ref().and_then(|c| c.rules.get(index));
                let (valid, errors) = match entry.map(|e| &e.status) {
                    Some(deskrawl_core::RuleStatus::Valid(_)) => (json!(true), json!([])),
                    Some(deskrawl_core::RuleStatus::Invalid(errors)) => {
                        (json!(false), json!(errors))
                    }
                    None => (Value::Null, json!([])),
                };
                json!({ "id": rule.id, "valid": valid, "errors": errors })
            })
            .collect();
        Ok(json!({
            "document": inner.rules,
            "revision": revision,
            "status": status,
            "document_status": inner.rules_status,
        }))
    }

    /// 在文档锁内核对 revision、计算新规则文档并保存；返回新 revision 与 `edit` 的附带结果。
    pub fn update_rules<T>(
        &self,
        expected_revision: &str,
        edit: impl FnOnce(&RuleSet, Option<&EnumCatalog>) -> Result<(RuleSet, T), AppError>,
    ) -> Result<(String, T), AppError> {
        let _guard = lock(&self.documents);
        check_revision(&self.store, DocumentKind::Rules, expected_revision)?;
        let (current, catalog) = {
            let inner = self.inner();
            (inner.rules.clone(), inner.enum_catalog.clone())
        };
        let (next, extra) = edit(&current, catalog.as_ref())?;
        self.store.save_as(DocumentKind::Rules, &next)?;
        let revision = current_revision(&self.store, DocumentKind::Rules)?;
        {
            let mut inner = self.inner();
            inner.rules = next;
            inner.rules_status = DocStatus::Ok;
        }
        self.notify_managed_rules_changed();
        self.publish_state();
        Ok((revision, extra))
    }

    /// 当前 settings、revision 与状态。
    pub fn settings_json(&self) -> Result<Value, AppError> {
        let revision = current_revision(&self.store, DocumentKind::Settings)?;
        let inner = self.inner();
        Ok(json!({
            "settings": inner.settings,
            "revision": revision,
            "status": inner.settings_status,
        }))
    }

    /// 在文档锁内修改 settings 并保存。`expected_revision` 为 `None` 时不核对。
    ///
    /// `explicit` 表示用户明确要求保存（保存设置、重置区块）：此时总是写盘，损坏的文件由存储层
    /// 先备份，版本过新的文件被拒绝。其他修改（监控开关、窗口位置）只在文档正常时写盘，
    /// 否则只在内存中生效，以免覆盖待恢复的文件。
    pub fn update_settings(
        &self,
        expected_revision: Option<&str>,
        explicit: bool,
        edit: impl FnOnce(&mut Settings) -> Result<(), AppError>,
    ) -> Result<(Settings, String), AppError> {
        let _guard = lock(&self.documents);
        if let Some(expected) = expected_revision {
            check_revision(&self.store, DocumentKind::Settings, expected)?;
        }
        let (mut next, status) = {
            let inner = self.inner();
            (inner.settings.clone(), inner.settings_status)
        };
        edit(&mut next)?;
        next.validate().map_err(AppError::InvalidRequest)?;
        let persist = explicit || status == DocStatus::Ok;
        if persist {
            self.store.save_as(DocumentKind::Settings, &next)?;
        }
        let revision = current_revision(&self.store, DocumentKind::Settings)?;
        {
            let mut inner = self.inner();
            inner.settings = next.clone();
            if persist {
                inner.settings_status = DocStatus::Ok;
            }
        }
        self.network_off
            .store(!next.network.enabled, Ordering::SeqCst);
        self.monitor_wake.notify_one();
        self.update_wake.notify_one();
        self.desktop.settings_changed(&next);
        self.publish_state();
        Ok((next, revision))
    }

    /// 保存窗口位置与大小（窗口关闭时调用）；未变化时不写盘。`close_to_tray` 保持设置中的值。
    pub fn save_window(&self, window: WindowSettings) -> Result<(), AppError> {
        let current = self.inner().settings.window;
        let window = WindowSettings {
            close_to_tray: current.close_to_tray,
            ..window
        };
        if current == window {
            return Ok(());
        }
        self.update_settings(None, false, |settings| {
            settings.window = WindowSettings {
                close_to_tray: settings.window.close_to_tray,
                ..window
            };
            Ok(())
        })
        .map(drop)
    }

    /// 当前 settings。
    pub fn settings(&self) -> Settings {
        self.inner().settings.clone()
    }

    // ---- 适配与信任库 ----

    /// 读取信任库；文件不存在时使用内置公钥。
    pub fn load_trust(&self) -> Result<TrustStore, AppError> {
        let unusable = |reason: String| AppError::Conflict(format!("信任库无法使用：{reason}"));
        match self.store.load(DocumentKind::Trust) {
            Ok(Loaded::Missing) => TrustStore::builtin(&deskrawl_adapt::time::now_rfc3339())
                .map_err(|e| AppError::Internal(e.to_string())),
            Ok(Loaded::Present(doc)) => {
                let document: TrustDocument =
                    doc.deserialize().map_err(|e| unusable(e.to_string()))?;
                TrustStore::from_document(document).map_err(|e| unusable(e.to_string()))
            }
            Err(error) => Err(unusable(error.to_string())),
        }
    }

    /// 修改并保存信任库。
    pub fn update_trust<T>(
        &self,
        edit: impl FnOnce(&mut TrustStore) -> Result<T, AppError>,
    ) -> Result<(TrustStore, T), AppError> {
        let _guard = lock(&self.documents);
        let mut trust = self.load_trust()?;
        let extra = edit(&mut trust)?;
        self.store
            .save_as(DocumentKind::Trust, &trust.to_document())?;
        Ok((trust, extra))
    }

    /// `GET /api/v1/adapt` 的内容。
    pub fn adapt_json(&self) -> Value {
        let inner = self.inner();
        let mut value = adapt_json(&inner.adapt);
        if let Value::Object(map) = &mut value {
            map.insert("steps".to_owned(), json!(inner.adapt.steps));
            map.insert(
                "checked_source".to_owned(),
                json!(inner.adapt.checked_source),
            );
            map.insert("sources".to_owned(), json!(inner.settings.adapt.sources));
            map.insert(
                "has_previous".to_owned(),
                json!(inner.adapt.previous.is_some()),
            );
            map.insert(
                "previous".to_owned(),
                inner.adapt.previous.as_ref().map_or(Value::Null, |p| {
                    json!({
                        "id": p.id,
                        "revision": p.revision,
                        "source": p.source,
                    })
                }),
            );
        }
        value
    }

    /// 回退到上一套适配包（与当前包互换，不联网、不重新校验）。
    pub fn rollback_adapt(&self) -> Result<Value, AppError> {
        self.require_idle()?;
        {
            let mut inner = self.inner();
            let Some(prev) = inner.adapt.previous.take() else {
                return Err(AppError::Conflict("没有可回退的上一套适配包".to_owned()));
            };
            let current = inner.adapt.package.replace(prev);
            inner.adapt.previous = current;
            inner.adapt.message = None;
        }
        self.log(
            "adapt",
            "package_rolled_back",
            "已回退上一套适配包（两套互换）".to_owned(),
            json!({}),
        );
        self.publish_state();
        Ok(self.adapt_json())
    }

    /// 后台自动整理任务：按 `storage.auto_organize_interval_secs` 周期检查并提交一次搬运；默认关闭。
    pub fn spawn_auto_organize(self: &Arc<Self>) {
        let app = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let interval = {
                    let inner = app.inner();
                    u64::from(
                        inner
                            .settings
                            .storage
                            .auto_organize_interval_secs
                            .clamp(2, 60),
                    )
                };
                tokio::select! {
                    () = app.shutdown.triggered() => break,
                    () = tokio::time::sleep(Duration::from_secs(interval)) => {}
                }
                let enabled = app.inner().settings.storage.auto_organize;
                if !enabled
                    || app.connected_session().is_none()
                    || app.require_idle().is_err()
                    || lock(&app.managed).machine().state.status.is_active()
                {
                    continue;
                }
                match app.auto_organize_once().await {
                    Ok(Some(message)) => {
                        app.log("storage", "auto_organize", message, json!({}));
                    }
                    Ok(None) => {}
                    Err(error) => {
                        app.log(
                            "storage",
                            "auto_organize_failed",
                            format!("后台自动整理未执行：{error}"),
                            json!({ "error": error.to_string() }),
                        );
                    }
                }
            }
        });
    }

    /// 适配自动检查任务：启动 30 秒后一次，之后每 5 分钟一次；仅在 `adapt.auto_check` 开启且存在来源时尝试。
    pub fn spawn_adapt_checker(self: &Arc<Self>) {
        let app = Arc::clone(self);
        tokio::spawn(async move {
            let mut delay = Duration::from_secs(30);
            loop {
                tokio::select! {
                    () = app.shutdown.triggered() => break,
                    () = tokio::time::sleep(delay) => {}
                }
                delay = Duration::from_secs(300);
                let (enabled, source_text) = {
                    let inner = app.inner();
                    (
                        inner.settings.adapt.auto_check && inner.settings.network.enabled,
                        inner.settings.adapt.sources.first().cloned(),
                    )
                };
                let Some(text) = source_text else { continue };
                if !enabled {
                    continue;
                }
                let Ok(source) = PackageSource::parse(&text) else {
                    continue;
                };
                if source.is_remote() && app.offline() {
                    continue;
                }
                if app.require_idle().is_err() {
                    continue;
                }
                let _ = app.start_adapt(source, true);
            }
        });
    }

    /// 卸载适配包，回到本机生成。
    pub fn unload_package(&self) -> Result<Value, AppError> {
        self.require_idle()?;
        let previous = {
            let mut inner = self.inner();
            inner.adapt.message = None;
            inner.adapt.package.take()
        };
        if let Some(package) = previous {
            self.log(
                "adapt",
                "package_unloaded",
                format!("已卸载适配包 {}，回到本机生成", package.id),
                json!({ "id": package.id }),
            );
        }
        self.publish_state();
        Ok(self.adapt_json())
    }

    /// 开始适配包校验（`load = false`）或加载（`load = true`）操作。
    pub fn start_adapt(
        self: &Arc<Self>,
        source: PackageSource,
        load: bool,
    ) -> Result<String, AppError> {
        if source.is_remote() && self.offline() {
            return Err(AppError::Disabled(
                "当前处于离线模式，不能使用 https: 来源".to_owned(),
            ));
        }
        let op = self.begin(if load { "adapt_load" } else { "adapt_verify" })?;
        let app = Arc::clone(self);
        let id = op.id.clone();
        tokio::spawn(async move {
            let result = app.run_adapt(source, load).await;
            app.finish(&id, result);
        });
        Ok(op.id)
    }

    async fn run_adapt(&self, source: PackageSource, load: bool) -> Result<String, String> {
        let text = source.to_string();
        let result = self.adapt_steps(&source, load).await;
        let (event, level_message) = match (&result, load) {
            (Ok(message), true) => ("package_loaded", message.clone()),
            (Ok(message), false) => ("package_verified", message.clone()),
            (Err(message), true) => ("package_load_failed", message.clone()),
            (Err(message), false) => ("package_verify_failed", message.clone()),
        };
        self.log("adapt", event, level_message, json!({ "source": text }));
        self.publish_state();
        result
    }

    async fn adapt_steps(&self, source: &PackageSource, load: bool) -> Result<String, String> {
        let text = source.to_string();
        let input: PackageInput = if source.is_remote() {
            source.fetch().await.map_err(|e| e.to_string())?
        } else {
            let local = source.clone();
            blocking(move || Ok(local.read_local()))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())?
        };
        let trust = self.load_trust().map_err(|e| e.to_string())?;
        let backend = Arc::clone(&self.backend);
        let report = blocking(move || {
            let game_dir = backend.game_dir();
            let options = VerifyOptions {
                game_dir: game_dir.as_deref(),
                ..VerifyOptions::trusted(&trust)
            };
            Ok(verify(&input, &options))
        })
        .await
        .map_err(|e| e.to_string())?;
        let steps = step_views(&report.steps);
        {
            let mut inner = self.inner();
            inner.adapt.steps = steps;
            inner.adapt.checked_source = Some(text.clone());
        }
        let package = match report.outcome {
            Ok(package) => package,
            Err(error) => {
                let message = format!("适配包未通过校验：{error}");
                if load {
                    self.inner().adapt.message = Some(message.clone());
                }
                return Err(message);
            }
        };
        if !package.game_verified {
            let message = "找不到游戏安装目录，未执行第 6 步".to_owned();
            if load {
                self.inner().adapt.message = Some(format!("适配包未加载：{message}"));
                return Err(message);
            }
            return Ok(format!(
                "适配包 {} 通过第 1–5 步；{message}",
                package.manifest.id
            ));
        }
        if !load {
            return Ok(format!(
                "适配包 {} 修订 {} 通过第 1–6 步",
                package.manifest.id, package.manifest.revision
            ));
        }
        let mut active = ActivePackage {
            id: package.manifest.id.clone(),
            revision: package.manifest.revision,
            signer: package
                .signatures
                .iter()
                .filter(|s| s.state == SignatureState::Verified)
                .map(|s| s.key_id.clone())
                .collect(),
            source: text,
            runtime_verified: false,
            layouts: package.data.layouts,
            actions: package.data.actions,
        };
        if self.connected_session().is_some() {
            let backend = Arc::clone(&self.backend);
            let runtime = blocking(move || backend.runtime_types())
                .await
                .map_err(|e| e.to_string())?;
            let result = check_runtime(&active.layouts, &runtime);
            let mut inner = self.inner();
            inner.adapt.steps.retain(|s| s.number != 7);
            inner.adapt.steps.push(runtime_step(&result));
            if let Err(error) = result {
                let message = format!("适配包未通过第 7 步，继续使用本机生成：{error}");
                inner.adapt.message = Some(message.clone());
                return Err(message);
            }
            active.runtime_verified = true;
        }
        let message = format!(
            "已加载适配包 {} 修订 {}{}",
            active.id,
            active.revision,
            if active.runtime_verified {
                ""
            } else {
                "；连接游戏时执行第 7 步"
            }
        );
        let mut inner = self.inner();
        let unchanged = inner.adapt.package.as_ref().is_some_and(|cur| {
            cur.id == active.id && cur.revision == active.revision && cur.source == active.source
        });
        if unchanged {
            // 同一来源同一修订：不覆盖已激活包，也不污染回退栈。
            inner.adapt.message = None;
            return Ok(format!("{}（已是当前激活包）", message));
        }
        if let Some(old) = inner.adapt.package.replace(active) {
            inner.adapt.previous = Some(old);
        }
        inner.adapt.message = None;
        Ok(message)
    }
}

/// 写入支持与写入前置状态（连接与每次刷新时读取）。写入不可用时不读前置状态。
fn write_status(
    backend: &dyn GameBackend,
) -> (
    Option<String>,
    Option<Result<deskrawl_game::SaveState, String>>,
) {
    let blocker = backend.write_blocker();
    let state = blocker
        .is_none()
        .then(|| backend.save_state().map_err(|e| e.to_string()));
    (blocker, state)
}

fn adapt_json(adapt: &AdaptState) -> Value {
    match &adapt.package {
        Some(package) => json!({
            "source": "package",
            "package": package.to_json(),
            "message": adapt.message,
        }),
        None => json!({ "source": "local", "package": null, "message": adapt.message }),
    }
}

fn effective_language(inner: &Inner) -> Option<String> {
    inner.settings.language.clone().or_else(|| {
        inner
            .item_catalog
            .as_ref()
            .and_then(|c| c.default_language().map(str::to_owned))
    })
}

fn labelled_preview(inner: &Inner, rules: &RuleSet) -> Result<Preview, AppError> {
    let (Some(snapshot), Some(catalog)) = (&inner.snapshot, &inner.enum_catalog) else {
        return Err(AppError::NotConnected);
    };
    let compiled = rules.compile(catalog).map_err(AppError::RuleInvalid)?;
    let result = preview(snapshot, &compiled, catalog);
    Ok(match &inner.item_catalog {
        Some(items) => label_preview(result, items, inner.settings.language.as_deref()),
        None => result,
    })
}

fn named_for(
    enums: &EnumCatalog,
    item_catalog: Option<&ItemCatalog>,
    language: &str,
    kind: deskrawl_core::EnumKind,
    value: i32,
) -> Value {
    let name = enums.name_of(kind, i64::from(value)).map(str::to_owned);
    let label = name
        .as_deref()
        .and_then(|constant| item_catalog.and_then(|c| c.enum_label(kind, constant, language)));
    json!({ "value": value, "name": name, "label": label })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_ids_are_uuid_v4() {
        let id = new_operation_id().unwrap();
        assert_eq!(id.len(), 36);
        let parts: Vec<&str> = id.split('-').collect();
        assert_eq!(
            parts.iter().map(|p| p.len()).collect::<Vec<_>>(),
            vec![8, 4, 4, 4, 12]
        );
        assert!(parts[2].starts_with('4'));
        assert!(matches!(parts[3].as_bytes()[0], b'8' | b'9' | b'a' | b'b'));
        assert_ne!(id, new_operation_id().unwrap());
    }
}
