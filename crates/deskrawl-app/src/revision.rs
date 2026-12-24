//! 文档 `revision`：当前文件内容 SHA-256 的前 16 位十六进制。

use std::fs;
use std::io::ErrorKind;

use deskrawl_store::{DocumentKind, Store};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::error::AppError;

const REVISION_HEX_LEN: usize = 16;

/// 启动时读取到的文档状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DocStatus {
    /// 正常（含文件不存在、使用默认值）。
    Ok,
    /// 损坏：以默认值运行，文件保持原样，等待用户从备份恢复或重新保存。
    Corrupt,
    /// 版本过新：以默认值运行，禁止覆盖。
    TooNew,
}

/// 字节内容的 revision；文件不存在按空内容计算。
pub fn revision_of(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut text = String::with_capacity(REVISION_HEX_LEN);
    for byte in digest.iter().take(REVISION_HEX_LEN / 2) {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

/// 读取文档文件当前的 revision。
pub fn current_revision(store: &Store, kind: DocumentKind) -> Result<String, AppError> {
    let path = store.data_dir().root().join(kind.relative_path());
    match fs::read(&path) {
        Ok(bytes) => Ok(revision_of(&bytes)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(revision_of(&[])),
        Err(e) => Err(AppError::Internal(format!(
            "读取 {} 失败：{e}",
            path.display()
        ))),
    }
}

/// `expected_revision` 与当前文件不符时返回 409 `conflict`。
pub fn check_revision(store: &Store, kind: DocumentKind, expected: &str) -> Result<(), AppError> {
    let current = current_revision(store, kind)?;
    if current == expected {
        Ok(())
    } else {
        Err(AppError::Conflict(format!(
            "{kind} 已被修改（当前 revision {current}），请刷新后重试"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revision_is_sha256_prefix() {
        assert_eq!(revision_of(b""), "e3b0c44298fc1c14");
        assert_eq!(revision_of(b"abc"), "ba7816bf8f01cfea");
    }
}
