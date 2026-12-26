use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

use crate::atomic::write_atomic;
use crate::error::{StoreError, io_error};
use crate::sys;

/// 用 DPAPI 加密保存的二进制文档。不备份、不迁移，内容格式由调用方决定。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretDocument {
    /// `config/steam-session.bin`：Steam 会话（`docs/steam-spec.md` 第 2 节）。
    SteamSession,
}

impl SecretDocument {
    /// 文件名。
    pub const fn file_name(self) -> &'static str {
        match self {
            Self::SteamSession => "steam-session.bin",
        }
    }

    /// 相对数据目录根的路径，例如 `config\steam-session.bin`。
    pub fn relative_path(self) -> PathBuf {
        PathBuf::from("config").join(self.file_name())
    }

    /// `CryptProtectData` 的附加熵。
    pub const fn entropy(self) -> &'static [u8] {
        match self {
            Self::SteamSession => b"deskrawl_auto/steam-session/v1",
        }
    }
}

impl fmt::Display for SecretDocument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.file_name())
    }
}

pub(crate) fn save(path: &Path, kind: SecretDocument, plain: &[u8]) -> Result<(), StoreError> {
    let cipher = sys::protect(plain, kind.entropy()).map_err(|e| StoreError::Secret {
        kind,
        reason: format!("加密失败：{e}"),
    })?;
    write_atomic(path, &cipher)
}

pub(crate) fn load(
    path: &Path,
    kind: SecretDocument,
) -> Result<Option<Zeroizing<Vec<u8>>>, StoreError> {
    const MAX_SECRET_BYTES: u64 = 1024 * 1024;
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(path)(e)),
    };
    if meta.len() > MAX_SECRET_BYTES {
        return Err(StoreError::Secret {
            kind,
            reason: format!("凭据文件过大（{} 字节）", meta.len()),
        });
    }
    let cipher = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(path)(e)),
    };
    sys::unprotect(&cipher, kind.entropy())
        .map(Some)
        .map_err(|e| StoreError::Secret {
            kind,
            reason: format!("解密失败（文件损坏或不属于当前 Windows 用户）：{e}"),
        })
}

pub(crate) fn delete(path: &Path) -> Result<bool, StoreError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_error(path)(e)),
    }
}

pub(crate) fn remove_dir(path: &Path) -> Result<bool, StoreError> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_error(path)(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_session_has_fixed_path_and_entropy() {
        let kind = SecretDocument::SteamSession;
        assert_eq!(
            kind.relative_path(),
            PathBuf::from("config\\steam-session.bin")
        );
        assert_eq!(kind.entropy(), b"deskrawl_auto/steam-session/v1");
        assert_eq!(kind.to_string(), "steam-session.bin");
    }
}
