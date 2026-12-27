use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use serde::de::DeserializeOwned;
use zeroize::Zeroizing;

use crate::atomic::write_atomic;
use crate::backup::{self, BackupInfo, BackupUsage};
use crate::data_dir::DataDir;
use crate::document::{self, DocumentKind, DocumentValue};
use crate::error::{StoreError, io_error};
use crate::game_saves::{self, GameSaveBackup};
use crate::migration::MigrationTable;
use crate::receipts::{self, ReceiptFile};
use crate::secret::{self, SecretDocument};
use crate::time::{Clock, SystemClock};

// 同一进程内对同一文档的保存与恢复必须串行；放在进程级而非实例级，多个 Store 实例同样互斥。
static DOCUMENT_LOCKS: [Mutex<()>; 5] = [const { Mutex::new(()) }; 5];
static RECEIPT_LOCK: Mutex<()> = Mutex::new(());
static SECRET_LOCK: Mutex<()> = Mutex::new(());

/// 打开 [`Store`] 的可选参数。
pub struct StoreOptions {
    /// 备份文件名使用的时钟。
    pub clock: Arc<dyn Clock>,
    /// 迁移表。
    pub migrations: MigrationTable,
}

impl Default for StoreOptions {
    fn default() -> Self {
        Self {
            clock: Arc::new(SystemClock),
            migrations: MigrationTable::builtin(),
        }
    }
}

/// [`Store::load`] 的结果。
#[derive(Debug, Clone, PartialEq)]
pub enum Loaded {
    /// 文件不存在，调用方应使用默认值；不会创建文件。
    Missing,
    /// 读取成功（可能已在内存中迁移）。
    Present(LoadedDocument),
}

/// 成功读取的文档。
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedDocument {
    /// 文档类型。
    pub kind: DocumentKind,
    /// 内容；已迁移到当前版本。
    pub value: DocumentValue,
    /// 文件中原本的 schema 版本。
    pub found_schema: u32,
    /// 是否执行过迁移。读取本身不写盘，由调用方决定何时保存。
    pub migrated: bool,
}

impl LoadedDocument {
    /// 把内容反序列化为具体类型。
    pub fn deserialize<T: DeserializeOwned>(&self) -> Result<T, StoreError> {
        self.value.deserialize(self.kind)
    }
}

/// [`Store::save`] 与 [`Store::restore`] 的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveOutcome {
    /// 新内容与现有文件逐字节相同，未写盘、未备份。
    Unchanged,
    /// 已原子替换。
    Saved {
        /// 本次新建的备份 ID；目标原先不存在或与最新备份相同时为 `None`。
        backup: Option<String>,
    },
}

/// 固定文档的读写、备份、恢复与迁移。
pub struct Store {
    dir: DataDir,
    clock: Arc<dyn Clock>,
    migrations: MigrationTable,
    refused: Mutex<[bool; 5]>,
}

impl Store {
    /// 使用系统时钟与内置迁移表打开；缺失的子目录会被补建。
    pub fn open(dir: DataDir) -> Result<Self, StoreError> {
        Self::open_with(dir, StoreOptions::default())
    }

    /// 使用指定参数打开。
    pub fn open_with(dir: DataDir, options: StoreOptions) -> Result<Self, StoreError> {
        dir.ensure_layout()?;
        Ok(Self {
            dir,
            clock: options.clock,
            migrations: options.migrations,
            refused: Mutex::new([false; 5]),
        })
    }

    /// 所在数据目录。
    pub fn data_dir(&self) -> &DataDir {
        &self.dir
    }

    /// 某文档的当前 schema 版本。
    pub fn current_schema(&self, kind: DocumentKind) -> u32 {
        self.migrations.current_schema(kind)
    }

    /// 读取文档。
    ///
    /// 损坏时返回 [`StoreError::Corrupt`] 且不改动文件；版本过新时返回 [`StoreError::TooNew`]，
    /// 此后本实例拒绝写入该文档；版本较旧时在内存中迁移，不写盘。
    pub fn load(&self, kind: DocumentKind) -> Result<Loaded, StoreError> {
        let path = self.dir.document_path(kind);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Loaded::Missing),
            Err(e) => return Err(io_error(&path)(e)),
        };
        let (value, schema) = document::parse(kind, &bytes).map_err(|reason| {
            let backups = self
                .list_backups(kind)
                .map(|list| list.into_iter().map(|b| b.id).collect())
                .unwrap_or_default();
            StoreError::Corrupt {
                kind,
                reason,
                backups,
            }
        })?;
        let supported = self.current_schema(kind);
        let found_schema = match u32::try_from(schema) {
            Ok(found) if found <= supported => found,
            _ => {
                self.refuse(kind);
                return Err(StoreError::TooNew {
                    kind,
                    found: schema,
                    supported,
                });
            }
        };
        let value = self.migrations.migrate(kind, value, found_schema)?;
        Ok(Loaded::Present(LoadedDocument {
            kind,
            value,
            found_schema,
            migrated: found_schema < supported,
        }))
    }

    /// 原子保存文档。内容必须与文档格式一致，且 `schema` 等于当前版本。
    pub fn save(
        &self,
        kind: DocumentKind,
        value: &DocumentValue,
    ) -> Result<SaveOutcome, StoreError> {
        if value.format() != kind.format() {
            return Err(StoreError::InvalidDocument {
                kind,
                reason: "内容格式与文档不符".to_owned(),
            });
        }
        let current = self.current_schema(kind);
        if value.schema() != Some(u64::from(current)) {
            return Err(StoreError::InvalidDocument {
                kind,
                reason: format!("schema 必须为当前版本 {current}"),
            });
        }
        let bytes = document::serialize(kind, value)?;
        let _guard = lock_document(kind);
        self.commit(kind, &bytes, true)
    }

    /// 原子保存 [`DocumentKind::Managed`]，不先备份旧文件。托管状态在每次状态转换时写入，
    /// 逐次备份会无限增长；其余规则（格式、schema、版本过新拒绝写入）同 [`Store::save`]。
    pub fn save_managed_as<T: Serialize + ?Sized>(
        &self,
        value: &T,
    ) -> Result<SaveOutcome, StoreError> {
        let kind = DocumentKind::Managed;
        let value = DocumentValue::from_serialize(kind, value)?;
        let current = self.current_schema(kind);
        if value.schema() != Some(u64::from(current)) {
            return Err(StoreError::InvalidDocument {
                kind,
                reason: format!("schema 必须为当前版本 {current}"),
            });
        }
        let bytes = document::serialize(kind, &value)?;
        let _guard = lock_document(kind);
        self.commit(kind, &bytes, false)
    }

    /// 把可序列化的值按文档格式转换后保存，规则同 [`Store::save`]。
    pub fn save_as<T: Serialize + ?Sized>(
        &self,
        kind: DocumentKind,
        value: &T,
    ) -> Result<SaveOutcome, StoreError> {
        self.save(kind, &DocumentValue::from_serialize(kind, value)?)
    }

    /// 列出备份，新到旧。
    pub fn list_backups(&self, kind: DocumentKind) -> Result<Vec<BackupInfo>, StoreError> {
        backup::list(&self.dir.backup_dir(kind), kind)
    }

    /// 备份数量与总字节数。本 crate 不会自动删除任何备份。
    pub fn backup_usage(&self, kind: DocumentKind) -> Result<BackupUsage, StoreError> {
        let list = self.list_backups(kind)?;
        Ok(BackupUsage {
            count: list.len(),
            total_bytes: list.iter().map(|b| b.size).sum(),
        })
    }

    /// 从备份恢复：备份必须能按读取规则解析，随后原子写入目标（会先备份当前文件，即使它已损坏）。
    pub fn restore(&self, kind: DocumentKind, backup_id: &str) -> Result<SaveOutcome, StoreError> {
        if backup::parse_id(kind, backup_id).is_none() {
            return Err(StoreError::InvalidBackupId { kind });
        }
        let path = self.dir.backup_dir(kind).join(backup_id);
        let bytes = fs::read(&path).map_err(io_error(&path))?;
        let (_, schema) =
            document::parse(kind, &bytes).map_err(|reason| StoreError::CorruptBackup {
                kind,
                id: backup_id.to_owned(),
                reason,
            })?;
        let supported = self.current_schema(kind);
        if schema > u64::from(supported) {
            return Err(StoreError::TooNew {
                kind,
                found: schema,
                supported,
            });
        }
        let _guard = lock_document(kind);
        self.commit(kind, &bytes, true)
    }

    /// 在持有文档锁的前提下写入：相同则跳过，否则（`backup` 为真时先备份）原子替换。
    fn commit(
        &self,
        kind: DocumentKind,
        bytes: &[u8],
        backup: bool,
    ) -> Result<SaveOutcome, StoreError> {
        if self.is_refused(kind) {
            return Err(StoreError::WriteRefused { kind });
        }
        let target = self.dir.document_path(kind);
        let current = match fs::read(&target) {
            Ok(current) => Some(current),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(io_error(&target)(e)),
        };
        let backup_id = match current {
            Some(current) if current == bytes => return Ok(SaveOutcome::Unchanged),
            Some(current) => {
                // 即使调用方没有先 load，也不能让旧版本覆盖新版本写入的文件。
                if let Ok((_, schema)) = document::parse(kind, &current)
                    && schema > u64::from(self.current_schema(kind))
                {
                    self.refuse(kind);
                    return Err(StoreError::WriteRefused { kind });
                }
                if backup {
                    self.backup(kind, &current)?
                } else {
                    None
                }
            }
            None => None,
        };
        fs::create_dir_all(self.dir.config_dir()).map_err(io_error(&self.dir.config_dir()))?;
        write_atomic(&target, bytes)?;
        Ok(SaveOutcome::Saved { backup: backup_id })
    }

    /// 备份当前文件字节；与最新备份相同则不新建。
    fn backup(&self, kind: DocumentKind, current: &[u8]) -> Result<Option<String>, StoreError> {
        let dir = self.dir.backup_dir(kind);
        if let Some(latest) = self.list_backups(kind)?.first() {
            let latest_path = dir.join(&latest.id);
            match fs::read(&latest_path) {
                Ok(bytes) if bytes == current => return Ok(None),
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(io_error(&latest_path)(e)),
            }
        }
        fs::create_dir_all(&dir).map_err(io_error(&dir))?;
        let now = self.clock.now();
        let mut id = backup::new_id(kind, now)?;
        // 替换写会覆盖同名文件；随机后缀碰撞时换一个名字，绝不覆盖已有备份。
        while dir.join(&id).exists() {
            id = backup::new_id(kind, now)?;
        }
        write_atomic(&dir.join(&id), current)?;
        Ok(Some(id))
    }

    /// 把游戏存档目录完整复制到 `backups/game-saves/<id>/`，并写入含每个文件 SHA-256 的清单。
    ///
    /// `sources` 必须是存在的绝对目录路径，只读访问；`context` 原样写入清单。先复制到临时目录，
    /// 成功后再重命名；失败时删除临时目录并返回 [`StoreError::GameSaveBackup`] 或
    /// [`StoreError::Io`]。不自动删除任何游戏存档备份。
    pub fn backup_game_saves(
        &self,
        sources: &[PathBuf],
        context: &serde_json::Value,
    ) -> Result<GameSaveBackup, StoreError> {
        game_saves::backup(
            &self.dir.game_saves_backup_dir(),
            sources,
            context,
            self.clock.now(),
        )
    }

    /// 生成新的回执 ID。
    pub fn new_receipt_id(&self) -> Result<String, StoreError> {
        receipts::new_id(self.clock.now())
    }

    /// 原子写入（或覆盖）回执 `logs/receipts/<id>.json`；内容必须是 JSON 对象。
    pub fn write_receipt(&self, id: &str, value: &serde_json::Value) -> Result<(), StoreError> {
        let _guard = RECEIPT_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        receipts::write(&self.dir.receipts_dir(), id, value)
    }

    /// 读取回执；不存在时返回 `None`，损坏时返回 [`StoreError::CorruptReceipt`]。
    pub fn read_receipt(&self, id: &str) -> Result<Option<serde_json::Value>, StoreError> {
        receipts::read(&self.dir.receipts_dir(), id)
    }

    /// 列出 ID 小于 `before` 的最多 `limit`（1–[`crate::MAX_RECEIPT_LIMIT`]）份回执，新到旧。
    pub fn list_receipts(
        &self,
        limit: usize,
        before: Option<&str>,
    ) -> Result<Vec<ReceiptFile>, StoreError> {
        receipts::list(&self.dir.receipts_dir(), limit, before, false)
    }

    /// 列出托管摘要回执（`managed-<id>`），规则同 [`Store::list_receipts`]；`before` 也必须是
    /// 托管摘要回执 ID。写入与读取沿用 [`Store::write_receipt`]、[`Store::read_receipt`]。
    pub fn list_managed_receipts(
        &self,
        limit: usize,
        before: Option<&str>,
    ) -> Result<Vec<ReceiptFile>, StoreError> {
        receipts::list(&self.dir.receipts_dir(), limit, before, true)
    }

    /// 用 DPAPI（当前 Windows 用户、固定附加熵）加密后原子写入加密文档；不备份。
    pub fn save_secret(&self, kind: SecretDocument, plain: &[u8]) -> Result<(), StoreError> {
        let _guard = SECRET_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        secret::save(&self.dir.secret_path(kind), kind, plain)
    }

    /// 读取并解密加密文档；不存在时返回 `None`，无法解密时返回 [`StoreError::Secret`]。
    pub fn load_secret(
        &self,
        kind: SecretDocument,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, StoreError> {
        let _guard = SECRET_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        secret::load(&self.dir.secret_path(kind), kind)
    }

    /// 删除加密文档；返回文件原先是否存在。
    pub fn delete_secret(&self, kind: SecretDocument) -> Result<bool, StoreError> {
        let _guard = SECRET_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        secret::delete(&self.dir.secret_path(kind))
    }

    /// 删除整个 [`DataDir::steam_webview_dir`]（可再生的运行时数据）；返回目录原先是否存在。
    pub fn clear_steam_webview(&self) -> Result<bool, StoreError> {
        secret::remove_dir(&self.dir.steam_webview_dir())
    }

    fn refused_flags(&self) -> MutexGuard<'_, [bool; 5]> {
        self.refused.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn refuse(&self, kind: DocumentKind) {
        self.refused_flags()[kind.index()] = true;
    }

    fn is_refused(&self, kind: DocumentKind) -> bool {
        self.refused_flags()[kind.index()]
    }
}

fn lock_document(kind: DocumentKind) -> MutexGuard<'static, ()> {
    DOCUMENT_LOCKS[kind.index()]
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}
