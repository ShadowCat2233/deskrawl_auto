use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process;

use windows_sys::Win32::Foundation::{ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};

use crate::document::DocumentKind;
use crate::error::{StoreError, io_error};
use crate::secret::SecretDocument;
use crate::sys;

/// 指定数据目录的环境变量名。
pub const DATA_DIR_ENV: &str = "DESKRAWL_AUTO_DATA_DIR";

/// 默认数据目录在 `FOLDERID_LocalAppData` 下的子目录名。
pub const APP_DIR_NAME: &str = "deskrawl_auto";

const LOCK_FILE: &str = ".lock";
const CONFIG_DIR: &str = "config";
const BACKUPS_DIR: &str = "backups";
const LOGS_DIR: &str = "logs";
const RUNTIME_DIR: &str = "runtime";
const GAME_SAVES_DIR: &str = "game-saves";
const RECEIPTS_DIR: &str = "receipts";
const STEAM_WEBVIEW_DIR: &str = "steam-webview";

/// 数据目录路径的来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataDirSource {
    /// 命令行参数 `--data-dir`。
    CommandLine,
    /// 环境变量 [`DATA_DIR_ENV`]。
    Environment,
    /// Windows 已知文件夹 `FOLDERID_LocalAppData` 下的 [`APP_DIR_NAME`]。
    KnownFolder,
}

impl fmt::Display for DataDirSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::CommandLine => "命令行参数 --data-dir ",
            Self::Environment => "环境变量 DESKRAWL_AUTO_DATA_DIR ",
            Self::KnownFolder => "Windows 本地应用数据目录",
        })
    }
}

/// 已确定但尚未创建的数据目录位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDirLocation {
    /// 数据目录根路径。
    pub path: PathBuf,
    /// 路径来源。
    pub source: DataDirSource,
}

/// 已创建好目录结构的数据目录。
///
/// ```text
/// <root>/
///   .lock  config/  backups/<文档名>/  backups/game-saves/  logs/  logs/receipts/  runtime/
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDir {
    root: PathBuf,
    source: DataDirSource,
}

impl DataDir {
    /// 按“命令行参数 → 环境变量 [`DATA_DIR_ENV`] → 本地应用数据目录”的顺序确定数据目录并创建目录结构。
    pub fn resolve(cli: Option<&Path>) -> Result<Self, StoreError> {
        let env = std::env::var_os(DATA_DIR_ENV);
        Self::resolve_from(cli, env.as_deref())
    }

    /// 同 [`DataDir::resolve`]，但环境变量的值由调用方给出。
    pub fn resolve_from(cli: Option<&Path>, env: Option<&OsStr>) -> Result<Self, StoreError> {
        Self::create(Self::locate(cli, env)?)
    }

    /// 只确定数据目录位置，不创建任何文件或目录。
    ///
    /// 命令行参数或环境变量给出的路径不是绝对路径时返回 [`StoreError::InvalidDataDir`]，
    /// 不回退到下一来源；环境变量为空字符串视为未设置。
    pub fn locate(cli: Option<&Path>, env: Option<&OsStr>) -> Result<DataDirLocation, StoreError> {
        if let Some(path) = cli {
            return explicit(path, DataDirSource::CommandLine);
        }
        if let Some(value) = env.filter(|value| !value.is_empty()) {
            return explicit(Path::new(value), DataDirSource::Environment);
        }
        let base = sys::local_app_data().map_err(|code| StoreError::KnownFolder { code })?;
        Ok(DataDirLocation {
            path: base.join(APP_DIR_NAME),
            source: DataDirSource::KnownFolder,
        })
    }

    /// 在给定位置创建数据目录及全部子目录（已存在则保留）。
    pub fn create(location: DataDirLocation) -> Result<Self, StoreError> {
        if !location.path.is_absolute() {
            return Err(StoreError::InvalidDataDir {
                origin: location.source,
                path: location.path,
            });
        }
        let dir = Self {
            root: location.path,
            source: location.source,
        };
        dir.ensure_layout()?;
        Ok(dir)
    }

    /// 数据目录根路径。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 路径来源。
    pub fn source(&self) -> DataDirSource {
        self.source
    }

    /// 可再生的运行时文件目录，丢失无害。
    pub fn runtime_dir(&self) -> PathBuf {
        self.root.join(RUNTIME_DIR)
    }

    /// Steam 登录窗口独立的 WebView2 用户数据目录 `runtime\steam-webview`。
    pub fn steam_webview_dir(&self) -> PathBuf {
        self.runtime_dir().join(STEAM_WEBVIEW_DIR)
    }

    /// 单写者锁文件路径。
    pub fn lock_path(&self) -> PathBuf {
        self.root.join(LOCK_FILE)
    }

    /// 以共享模式 0 打开锁文件并持有，直到返回值被丢弃。
    ///
    /// 锁文件已被其他句柄占用时返回 [`StoreError::AlreadyLocked`]。
    pub fn lock(&self) -> Result<DataLock, StoreError> {
        let path = self.lock_path();
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .share_mode(0)
            .open(&path)
            .map_err(|source| {
                let code = source.raw_os_error();
                if code == Some(ERROR_SHARING_VIOLATION as i32)
                    || code == Some(ERROR_LOCK_VIOLATION as i32)
                {
                    StoreError::AlreadyLocked { path: path.clone() }
                } else {
                    StoreError::Io {
                        path: path.clone(),
                        source,
                    }
                }
            })?;
        file.write_all(process::id().to_string().as_bytes())
            .map_err(io_error(&path))?;
        Ok(DataLock { _file: file, path })
    }

    pub(crate) fn config_dir(&self) -> PathBuf {
        self.root.join(CONFIG_DIR)
    }

    pub(crate) fn secret_path(&self, kind: SecretDocument) -> PathBuf {
        self.config_dir().join(kind.file_name())
    }

    pub(crate) fn document_path(&self, kind: DocumentKind) -> PathBuf {
        self.config_dir().join(kind.file_name())
    }

    pub(crate) fn backup_dir(&self, kind: DocumentKind) -> PathBuf {
        self.root.join(BACKUPS_DIR).join(kind.name())
    }

    pub(crate) fn logs_dir(&self) -> PathBuf {
        self.root.join(LOGS_DIR)
    }

    /// 游戏存档备份目录 `backups/game-saves`；本程序从不自动删除其中内容。
    pub fn game_saves_backup_dir(&self) -> PathBuf {
        self.root.join(BACKUPS_DIR).join(GAME_SAVES_DIR)
    }

    /// 写入回执目录 `logs/receipts`；本程序从不自动删除其中内容。
    pub fn receipts_dir(&self) -> PathBuf {
        self.logs_dir().join(RECEIPTS_DIR)
    }

    pub(crate) fn ensure_layout(&self) -> Result<(), StoreError> {
        let mut dirs = vec![
            self.root.clone(),
            self.config_dir(),
            self.root.join(BACKUPS_DIR),
            self.game_saves_backup_dir(),
            self.logs_dir(),
            self.receipts_dir(),
            self.runtime_dir(),
        ];
        dirs.extend(DocumentKind::ALL.iter().map(|&kind| self.backup_dir(kind)));
        for dir in dirs {
            fs::create_dir_all(&dir).map_err(io_error(&dir))?;
        }
        Ok(())
    }
}

fn explicit(path: &Path, source: DataDirSource) -> Result<DataDirLocation, StoreError> {
    if path.is_absolute() {
        Ok(DataDirLocation {
            path: path.to_path_buf(),
            source,
        })
    } else {
        Err(StoreError::InvalidDataDir {
            origin: source,
            path: path.to_path_buf(),
        })
    }
}

/// 数据目录单写者锁；丢弃时关闭句柄即释放。锁文件本身保留。
#[derive(Debug)]
#[must_use = "丢弃锁会立即释放数据目录"]
pub struct DataLock {
    _file: File,
    path: PathBuf,
}

impl DataLock {
    /// 锁文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }
}
