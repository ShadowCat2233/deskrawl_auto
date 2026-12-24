//! 信任库文件的定位、读取与保存。
//!
//! 默认位置 `<数据目录>\config\trust.toml` 由 `deskrawl-store` 管理：写入时持有数据目录单写者
//! 锁，经 `Store` 备份并原子替换。用 `--trust` 指定的文件不属于数据目录，写入前在同目录复制
//! 一份 `<文件名>.<UTC 时间>.bak`，再原子替换。

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result};
use deskrawl_adapt::fsutil::write_atomic;
use deskrawl_adapt::time::compact_rfc3339;
use deskrawl_adapt::{AdaptError, TrustStore};
use deskrawl_store::{DataDir, DocumentKind, Store};

use crate::cli::TrustArgs;

/// 信任库文件位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustLocation {
    /// 用 `--trust` 指定的文件。
    Explicit(PathBuf),
    /// 数据目录中的默认文件。
    DataDir {
        /// `--data-dir` 参数。
        data_dir: Option<PathBuf>,
        /// 默认文件的完整路径。
        path: PathBuf,
    },
}

impl TrustLocation {
    /// 按参数确定位置；只计算路径，不创建任何文件或目录。
    pub fn resolve(args: &TrustArgs) -> Result<Self> {
        if let Some(path) = &args.trust {
            return Ok(Self::Explicit(path.clone()));
        }
        let env = std::env::var_os(deskrawl_store::DATA_DIR_ENV);
        let location = DataDir::locate(args.data_dir.as_deref(), env.as_deref())?;
        Ok(Self::DataDir {
            data_dir: args.data_dir.clone(),
            path: location.path.join(DocumentKind::Trust.relative_path()),
        })
    }

    /// 文件路径。
    pub fn path(&self) -> &Path {
        match self {
            Self::Explicit(path) | Self::DataDir { path, .. } => path,
        }
    }

    /// 读取；文件不存在时得到内置默认信任项（当前为空）。
    pub fn load(&self) -> Result<TrustStore> {
        Ok(TrustStore::load(self.path())?)
    }

    /// 读取、修改并保存。修改闭包返回的值原样返回。
    pub fn update<T>(&self, change: impl FnOnce(&mut TrustStore) -> Result<T>) -> Result<T> {
        match self {
            Self::Explicit(path) => {
                let mut trust = TrustStore::load(path)?;
                let value = change(&mut trust)?;
                backup_existing(path)?;
                write_atomic(path, trust.to_toml()?.as_bytes())?;
                Ok(value)
            }
            Self::DataDir { data_dir, .. } => {
                let dir = DataDir::resolve(data_dir.as_deref())?;
                let _lock = dir.lock()?;
                let path = dir.root().join(DocumentKind::Trust.relative_path());
                let mut trust = TrustStore::load(&path)?;
                let value = change(&mut trust)?;
                let store = Store::open(dir)?;
                store.save_as(DocumentKind::Trust, &trust.to_document())?;
                Ok(value)
            }
        }
    }
}

fn backup_existing(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "trust.toml".to_owned());
    let stamp = compact_rfc3339(SystemTime::now());
    let bytes = std::fs::read(path).map_err(|source| AdaptError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    for attempt in 0..MAX_BACKUP_ATTEMPTS {
        let suffix = if attempt == 0 {
            String::new()
        } else {
            format!("-{attempt}")
        };
        let backup = path.with_file_name(format!("{name}.{stamp}{suffix}.bak"));
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&backup);
        match file {
            Ok(mut file) => {
                use std::io::Write;
                return file
                    .write_all(&bytes)
                    .and_then(|()| file.sync_all())
                    .map_err(|source| AdaptError::Io {
                        path: backup.clone(),
                        source,
                    })
                    .with_context(|| format!("备份信任库到 {} 失败", backup.display()));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(source) => {
                return Err(AdaptError::Io {
                    path: backup,
                    source,
                }
                .into());
            }
        }
    }
    Err(AdaptError::AlreadyExists {
        path: path.with_file_name(format!("{name}.{stamp}.bak")),
    }
    .into())
}

const MAX_BACKUP_ATTEMPTS: u32 = 100;

#[cfg(test)]
mod tests {
    use super::*;
    use deskrawl_adapt::{SecretKey, TrustedKey};

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "deskrawl-adapt-cli-{name}-{}-{}",
            std::process::id(),
            compact_rfc3339(SystemTime::now())
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn key(id: &str) -> TrustedKey {
        let public = SecretKey::generate().unwrap().public_key().to_base64();
        TrustedKey::new(id, "", &public, "2026-12-24T00:00:00Z").unwrap()
    }

    #[test]
    fn explicit_file_is_backed_up_and_replaced() {
        let dir = temp_dir("explicit");
        let path = dir.join("trust.toml");
        let location = TrustLocation::Explicit(path.clone());
        let builtin = deskrawl_adapt::BUILTIN_TRUSTED_KEYS.len();
        assert_eq!(location.load().unwrap().keys().len(), builtin);
        location.update(|t| Ok(t.add(key("alice"))?)).unwrap();
        assert!(
            !dir.read_dir()
                .unwrap()
                .any(|e| { e.unwrap().file_name().to_string_lossy().ends_with(".bak") })
        );
        location.update(|t| Ok(t.add(key("bob"))?)).unwrap();
        let backups = dir
            .read_dir()
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".bak")
            })
            .count();
        assert_eq!(backups, 1);
        assert_eq!(location.load().unwrap().keys().len(), builtin + 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn data_dir_file_is_written_through_the_store() {
        let dir = temp_dir("store");
        let args = TrustArgs {
            trust: None,
            data_dir: Some(dir.clone()),
        };
        let location = TrustLocation::resolve(&args).unwrap();
        assert_eq!(location.path(), dir.join("config").join("trust.toml"));
        assert!(!location.path().exists(), "只读操作不创建文件");
        location.update(|t| Ok(t.add(key("alice"))?)).unwrap();
        let text = std::fs::read_to_string(location.path()).unwrap();
        assert!(text.contains("schema = 1"), "{text}");
        let loaded = location.load().unwrap();
        assert!(loaded.keys().iter().any(|k| k.id == "alice"));
        location.update(|t| Ok(t.remove("alice")?)).unwrap();
        assert!(
            !location
                .load()
                .unwrap()
                .keys()
                .iter()
                .any(|k| k.id == "alice")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn relative_data_dir_is_a_usage_error() {
        let args = TrustArgs {
            trust: None,
            data_dir: Some(PathBuf::from("relative")),
        };
        let error = TrustLocation::resolve(&args).unwrap_err();
        assert_eq!(crate::exit::code_of(&error), 2);
    }
}
