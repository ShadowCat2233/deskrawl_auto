//! deskrawl_auto 的本机数据存储。
//!
//! 本 crate 实现 `docs/store-spec.md`：数据目录解析与单写者锁、固定文档的读取与原子写、
//! 备份与恢复、schema 迁移、按天分文件的 JSONL 操作日志，游戏存档备份与写入回执，以及用 DPAPI
//! 加密的敏感文档（[`SecretDocument`]）。
//! 其他 crate 不得直接写数据目录。
//!
//! ```no_run
//! use deskrawl_store::{ActionLog, DataDir, DocumentKind, Loaded, LogLevel, LogRecord, Store};
//!
//! # fn run() -> Result<(), deskrawl_store::StoreError> {
//! let dir = DataDir::resolve(None)?;
//! let _lock = dir.lock()?;
//! let store = Store::open(dir)?;
//! match store.load(DocumentKind::Settings)? {
//!     Loaded::Missing => println!("使用默认设置"),
//!     Loaded::Present(doc) => println!("schema {}", doc.found_schema),
//! }
//! store.save_as(DocumentKind::Settings, &serde_json::json!({ "schema": 1 }))?;
//!
//! let log = ActionLog::new(store.data_dir());
//! log.append(LogRecord::new(LogLevel::Info, "settings", "settings_saved", "保存设置。"))?;
//! # Ok(())
//! # }
//! ```

mod action_log;
mod atomic;
mod backup;
mod data_dir;
mod document;
mod error;
mod game_saves;
mod migration;
mod receipts;
mod secret;
mod store;
mod sys;
mod time;

pub use action_log::{
    ActionLog, LogEntry, LogLevel, LogQuery, LogQueryResult, LogRecord, MAX_MESSAGE_CHARS,
    MAX_QUERY_LIMIT, REDACTED,
};
pub use atomic::write_json_atomic;
pub use backup::{BackupInfo, BackupUsage};
pub use data_dir::{APP_DIR_NAME, DATA_DIR_ENV, DataDir, DataDirLocation, DataDirSource, DataLock};
pub use document::{DocumentFormat, DocumentKind, DocumentValue};
pub use error::StoreError;
pub use game_saves::{GameSaveBackup, MANIFEST_FILE};
pub use migration::{MigrationError, MigrationFn, MigrationTable};
pub use receipts::{
    MANAGED_RECEIPT_PREFIX, MAX_RECEIPT_LIMIT, ReceiptFile, is_managed_receipt_id, is_receipt_id,
};
pub use secret::SecretDocument;
pub use store::{Loaded, LoadedDocument, SaveOutcome, Store, StoreOptions};
pub use time::{Clock, SystemClock, UtcTime};
pub use zeroize::Zeroizing;
