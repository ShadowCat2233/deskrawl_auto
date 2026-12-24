use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use crate::atomic::{random_hex, write_atomic};
use crate::error::{StoreError, io_error};
use crate::time::UtcTime;

/// [`crate::Store::list_receipts`] 单次最多返回的条数。
pub const MAX_RECEIPT_LIMIT: usize = 200;

const EXTENSION: &str = ".json";

/// 一份写入回执文件。
#[derive(Debug, Clone, PartialEq)]
pub struct ReceiptFile {
    /// 回执 ID（批次 ID）。
    pub id: String,
    /// 解析后的内容；文件损坏时为原因说明。
    pub content: Result<serde_json::Value, String>,
}

/// 生成新的回执 ID：`<UTC 时间 YYYYMMDDTHHMMSSmmmZ>-<8 位随机十六进制>`，按字典序即按时间排序。
pub(crate) fn new_id(now: UtcTime) -> Result<String, StoreError> {
    Ok(format!("{}-{}", now.to_compact_millis(), random_hex(4)?))
}

/// 校验回执 ID 格式；只接受 [`new_id`] 产生的格式，不接受路径。
pub fn is_receipt_id(id: &str) -> bool {
    let b = id.as_bytes();
    b.len() == 28
        && b[19] == b'-'
        && UtcTime::parse_compact_millis(&id[..19]).is_some()
        && b[20..]
            .iter()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
}

pub(crate) fn write(dir: &Path, id: &str, value: &serde_json::Value) -> Result<(), StoreError> {
    if !is_receipt_id(id) {
        return Err(StoreError::InvalidReceiptId);
    }
    if !value.is_object() {
        return Err(StoreError::CorruptReceipt {
            id: id.to_owned(),
            reason: "回执必须是 JSON 对象".to_owned(),
        });
    }
    let mut text = serde_json::to_string_pretty(value).map_err(|e| StoreError::CorruptReceipt {
        id: id.to_owned(),
        reason: e.to_string(),
    })?;
    text.push('\n');
    fs::create_dir_all(dir).map_err(io_error(dir))?;
    write_atomic(&dir.join(format!("{id}{EXTENSION}")), text.as_bytes())
}

pub(crate) fn read(dir: &Path, id: &str) -> Result<Option<serde_json::Value>, StoreError> {
    if !is_receipt_id(id) {
        return Err(StoreError::InvalidReceiptId);
    }
    let path = dir.join(format!("{id}{EXTENSION}"));
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(&path)(e)),
    };
    parse(&bytes)
        .map(Some)
        .map_err(|reason| StoreError::CorruptReceipt {
            id: id.to_owned(),
            reason,
        })
}

fn parse(bytes: &[u8]) -> Result<serde_json::Value, String> {
    match serde_json::from_slice::<serde_json::Value>(bytes) {
        Ok(value) if value.is_object() => Ok(value),
        Ok(_) => Err("回执不是 JSON 对象".to_owned()),
        Err(e) => Err(format!("JSON 无效（第 {} 行）", e.line())),
    }
}

/// 列出回执 ID 小于 `before` 的最多 `limit` 份，新到旧。
pub(crate) fn list(
    dir: &Path,
    limit: usize,
    before: Option<&str>,
) -> Result<Vec<ReceiptFile>, StoreError> {
    if limit == 0 || limit > MAX_RECEIPT_LIMIT {
        return Err(StoreError::InvalidReceiptQuery {
            reason: format!("limit 必须在 1–{MAX_RECEIPT_LIMIT} 之间"),
        });
    }
    if let Some(before) = before
        && !is_receipt_id(before)
    {
        return Err(StoreError::InvalidReceiptId);
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io_error(dir)(e)),
    };
    let mut ids = Vec::new();
    for entry in entries {
        let entry = entry.map_err(io_error(dir))?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|n| n.strip_suffix(EXTENSION)) else {
            continue;
        };
        if is_receipt_id(id) && before.is_none_or(|b| id < b) {
            ids.push(id.to_owned());
        }
    }
    ids.sort_unstable_by(|a, b| b.cmp(a));
    ids.truncate(limit);
    ids.into_iter()
        .map(|id| {
            let path = dir.join(format!("{id}{EXTENSION}"));
            let content = match fs::read(&path) {
                Ok(bytes) => parse(&bytes),
                Err(e) => Err(format!("无法读取：{e}")),
            };
            Ok(ReceiptFile { id, content })
        })
        .collect()
}
