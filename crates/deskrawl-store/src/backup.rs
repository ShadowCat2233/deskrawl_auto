use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::time::SystemTime;

use crate::atomic::random_hex;
use crate::document::DocumentKind;
use crate::error::{StoreError, io_error};
use crate::time::UtcTime;

const STAMP_LEN: usize = 16;
const SUFFIX_LEN: usize = 8;

/// 一份备份的信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupInfo {
    /// 备份 ID，即文件名，例如 `20261224T063000Z-0a1b2c3d.json`。
    pub id: String,
    /// 创建时间（UTC，精确到秒）。
    pub created_at: UtcTime,
    /// 字节数。
    pub size: u64,
}

/// 某文档备份占用的空间，供界面提示用户手动清理。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BackupUsage {
    /// 备份数量。
    pub count: usize,
    /// 总字节数。
    pub total_bytes: u64,
}

/// 生成新的备份 ID：`<YYYYMMDDTHHMMSSZ>-<8 位随机十六进制>.<扩展名>`。
pub(crate) fn new_id(kind: DocumentKind, now: UtcTime) -> Result<String, StoreError> {
    Ok(format!(
        "{}-{}.{}",
        now.to_compact(),
        random_hex(SUFFIX_LEN / 2)?,
        kind.extension()
    ))
}

/// 校验备份 ID 严格符合 `^\d{8}T\d{6}Z-[0-9a-f]{8}\.<扩展名>$` 且时间有效；
/// 因此不可能包含路径分隔符、`..` 或盘符。
pub(crate) fn parse_id(kind: DocumentKind, id: &str) -> Option<UtcTime> {
    let stamp = id.get(..STAMP_LEN)?;
    let rest = id.get(STAMP_LEN..)?;
    let rest = rest.strip_prefix('-')?;
    let suffix = rest.get(..SUFFIX_LEN)?;
    let ext = rest.get(SUFFIX_LEN..)?.strip_prefix('.')?;
    let hex_ok = suffix
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !hex_ok || ext != kind.extension() {
        return None;
    }
    UtcTime::parse_compact(stamp)
}

/// 列出备份，新到旧。忽略不符合 ID 格式的文件（如残留的临时文件）。
pub(crate) fn list(dir: &Path, kind: DocumentKind) -> Result<Vec<BackupInfo>, StoreError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io_error(dir)(e)),
    };
    let mut found: Vec<(BackupInfo, Option<SystemTime>)> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(io_error(dir))?;
        let Ok(id) = entry.file_name().into_string() else {
            continue;
        };
        let Some(created_at) = parse_id(kind, &id) else {
            continue;
        };
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let info = BackupInfo {
            id,
            created_at,
            size: meta.len(),
        };
        found.push((info, meta.modified().ok()));
    }
    // 文件名只精确到秒，同一秒内的多份备份再按修改时间区分先后。
    found.sort_by(|(a, a_mtime), (b, b_mtime)| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| b_mtime.cmp(a_mtime))
            .then_with(|| b.id.cmp(&a.id))
    });
    Ok(found.into_iter().map(|(info, _)| info).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_ids_are_accepted() {
        let now = UtcTime::parse_rfc3339("2026-12-24T06:30:00.123Z").unwrap();
        let id = new_id(DocumentKind::Rules, now).unwrap();
        assert!(id.starts_with("20261224T063000Z-"));
        assert!(id.ends_with(".json"));
        assert_eq!(
            parse_id(DocumentKind::Rules, &id),
            UtcTime::parse_rfc3339("2026-12-24T06:30:00.000Z")
        );
        let toml_id = new_id(DocumentKind::Trust, now).unwrap();
        assert!(toml_id.ends_with(".toml"));
    }

    #[test]
    fn malformed_ids_are_rejected() {
        let kind = DocumentKind::Rules;
        for id in [
            "..\\x",
            "../x",
            "C:\\Windows\\win.ini",
            "\\\\server\\share\\20261224T063000Z-0a1b2c3d.json",
            "20261224T063000Z-0a1b2c3d.toml",
            "20261224T063000Z-0A1B2C3D.json",
            "20261224T063000Z-0a1b2c3.json",
            "20261224T063000Z-0a1b2c3d.json.tmp-0011223344556677",
            "20261324T063000Z-0a1b2c3d.json",
            "20261224T063000Z-0a1b2c3d.json\\..\\..\\x",
            "20261224T063000Z_0a1b2c3d.json",
            "rules.json",
            "",
            "２0261224T063000Z-0a1b2c3d.json",
        ] {
            assert!(parse_id(kind, id).is_none(), "{id}");
        }
        assert!(parse_id(kind, "20261224T063000Z-0a1b2c3d.json").is_some());
    }
}
