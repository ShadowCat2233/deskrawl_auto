//! 包容器（`docs/gap-spec.md` 第 1 节）：zip 与已解开目录的读取、条目与大小限制，以及确定性打包。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::Path;

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, System, ZipArchive, ZipWriter};

use crate::error::{AdaptError, Step, io_error};

/// 整包大小上限。
pub const MAX_PACKAGE_BYTES: u64 = 16 * 1024 * 1024;
/// 单个条目解压后的大小上限。
pub const MAX_ENTRY_BYTES: u64 = 8 * 1024 * 1024;
/// `manifest.json` 与 `.sig` 的大小上限。
pub const MAX_SMALL_ENTRY_BYTES: u64 = 64 * 1024;
/// 全部条目解压后的合计上限。
pub const MAX_TOTAL_BYTES: u64 = 32 * 1024 * 1024;

/// manifest 条目名。
pub const MANIFEST: &str = "manifest.json";
/// 签名目录名。
pub const SIGNATURES_DIR: &str = "signatures";
/// 数据目录名。
pub const DATA_DIR: &str = "data";
/// `data/layouts.json`。
pub const LAYOUTS: &str = "data/layouts.json";
/// `data/statics.json`。
pub const STATICS: &str = "data/statics.json";
/// `data/enums.json`。
pub const ENUMS: &str = "data/enums.json";
/// `data/actions.json`（可选）。
pub const ACTIONS: &str = "data/actions.json";
/// 必须存在的 data 条目。
pub const REQUIRED_DATA: [&str; 3] = [LAYOUTS, STATICS, ENUMS];
/// 允许的全部 data 条目。
pub const DATA_ENTRIES: [&str; 4] = [LAYOUTS, STATICS, ENUMS, ACTIONS];

// 打包时固定的 Unix 权限（普通文件 0644），使同一内容在任何平台都得到相同字节。
const PACKED_MODE: u32 = 0o644;
const PACKED_LEVEL: i64 = 6;
const UNIX_TYPE_MASK: u32 = 0o170_000;
const UNIX_TYPE_REGULAR: u32 = 0o100_000;
const DOS_DIRECTORY: u32 = 0x10;
const MAX_KEY_ID_LEN: usize = 64;

/// `key_id` 是否满足 `^[a-z0-9][a-z0-9_-]{0,63}$`。
pub fn is_valid_key_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    match bytes.split_first() {
        Some((first, rest)) => {
            bytes.len() <= MAX_KEY_ID_LEN
                && (first.is_ascii_lowercase() || first.is_ascii_digit())
                && rest.iter().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-'
                })
        }
        None => false,
    }
}

/// 签名条目名 `signatures/<key_id>.sig`。
pub fn signature_entry(key_id: &str) -> String {
    format!("{SIGNATURES_DIR}/{key_id}.sig")
}

/// 已通过第 1 节检查的包条目（签名可以为空，见 [`PackageFiles::require_signature`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageFiles {
    /// `manifest.json` 字节。
    pub manifest: Vec<u8>,
    /// `key_id` 到 `.sig` 字节。
    pub signatures: BTreeMap<String, Vec<u8>>,
    /// data 条目名（如 `data/layouts.json`）到字节。
    pub data: BTreeMap<String, Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum EntryKind {
    Manifest,
    Signature(String),
    Data(String),
}

impl EntryKind {
    fn limit(&self) -> u64 {
        match self {
            Self::Manifest | Self::Signature(_) => MAX_SMALL_ENTRY_BYTES,
            Self::Data(_) => MAX_ENTRY_BYTES,
        }
    }
}

/// 按第 1 节检查条目名并分类。
fn classify(name: &str) -> Result<EntryKind, String> {
    if name.is_empty() {
        return Err("条目名为空".to_owned());
    }
    if name.contains('\\') {
        return Err(format!("条目名 {name:?} 含反斜杠"));
    }
    if name.starts_with('/') || name.as_bytes().get(1) == Some(&b':') {
        return Err(format!("条目名 {name:?} 是绝对路径"));
    }
    if name.split('/').any(|part| part == "..") {
        return Err(format!("条目名 {name:?} 含 .. 路径"));
    }
    if name.ends_with('/') {
        return Err(format!("不允许目录条目 {name:?}"));
    }
    if name.chars().any(char::is_control) {
        return Err(format!("条目名 {name:?} 含控制字符"));
    }
    if name == MANIFEST {
        return Ok(EntryKind::Manifest);
    }
    if DATA_ENTRIES.contains(&name) {
        return Ok(EntryKind::Data(name.to_owned()));
    }
    if let Some(id) = name
        .strip_prefix("signatures/")
        .and_then(|rest| rest.strip_suffix(".sig"))
        && is_valid_key_id(id)
    {
        return Ok(EntryKind::Signature(id.to_owned()));
    }
    Err(format!("不允许的多余条目 {name:?}"))
}

#[derive(Default)]
struct Collector {
    seen: BTreeSet<String>,
    total: u64,
    manifest: Option<Vec<u8>>,
    signatures: BTreeMap<String, Vec<u8>>,
    data: BTreeMap<String, Vec<u8>>,
}

impl Collector {
    /// 按条目名与声明大小预检，返回条目类型。
    fn precheck(&mut self, name: &str, declared: u64) -> Result<EntryKind, String> {
        let kind = classify(name)?;
        if !self.seen.insert(name.to_owned()) {
            return Err(format!("条目名 {name:?} 重复"));
        }
        if declared > kind.limit() {
            return Err(format!(
                "条目 {name} 声明大小 {declared} 字节超过上限 {} 字节",
                kind.limit()
            ));
        }
        self.total = self.total.saturating_add(declared);
        if self.total > MAX_TOTAL_BYTES {
            return Err(format!("全部条目合计超过上限 {MAX_TOTAL_BYTES} 字节"));
        }
        Ok(kind)
    }

    /// 按实际字节再检后收下条目。
    fn insert(
        &mut self,
        name: &str,
        kind: EntryKind,
        declared: u64,
        bytes: Vec<u8>,
    ) -> Result<(), String> {
        let actual = bytes.len() as u64;
        if actual > kind.limit() {
            return Err(format!(
                "条目 {name} 实际大小超过上限 {} 字节",
                kind.limit()
            ));
        }
        if actual != declared {
            return Err(format!(
                "条目 {name} 实际大小 {actual} 字节与声明值 {declared} 字节不符"
            ));
        }
        match kind {
            EntryKind::Manifest => self.manifest = Some(bytes),
            EntryKind::Signature(id) => {
                self.signatures.insert(id, bytes);
            }
            EntryKind::Data(entry) => {
                self.data.insert(entry, bytes);
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<PackageFiles, String> {
        let manifest = self
            .manifest
            .ok_or_else(|| format!("缺少条目 {MANIFEST}"))?;
        for required in REQUIRED_DATA {
            if !self.data.contains_key(required) {
                return Err(format!("缺少条目 {required}"));
            }
        }
        Ok(PackageFiles {
            manifest,
            signatures: self.signatures,
            data: self.data,
        })
    }
}

/// 最多读取 `limit + 1` 字节，以便判断是否超限而不必读完。
fn read_limited(reader: impl Read, limit: u64, capacity: u64) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(usize::try_from(capacity.min(limit)).unwrap_or(0));
    reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn container_error(reason: String) -> AdaptError {
    AdaptError::rejected(Step::Container, reason)
}

impl PackageFiles {
    /// 从 zip 字节读取并执行第 1 节检查（不要求签名存在）。
    pub fn from_zip(bytes: &[u8]) -> Result<Self, AdaptError> {
        read_zip(bytes).map_err(container_error)
    }

    /// 从已解开的包目录读取并执行与 zip 相同的条目与大小检查（不要求签名存在）。
    ///
    /// 目录中只能有 `manifest.json`、`signatures/`、`data/` 及其中允许的文件；符号链接、
    /// 嵌套目录与其他文件都被拒绝。
    pub fn from_dir(root: &Path) -> Result<Self, AdaptError> {
        let mut collector = Collector::default();
        read_dir_level(root, None, &mut collector)?;
        collector.finish().map_err(container_error)
    }

    /// 第 1 节“至少 1 个签名”的检查。
    pub fn require_signature(&self) -> Result<(), AdaptError> {
        if self.signatures.is_empty() {
            return Err(container_error(
                "缺少签名条目 signatures/<key_id>.sig（至少需要 1 个）".to_owned(),
            ));
        }
        Ok(())
    }

    /// 按固定顺序列出全部条目：`manifest.json`、`signatures/*`（按名）、`data/*`（按名）。
    pub fn entries(&self) -> Vec<(String, &[u8])> {
        let mut entries = vec![(MANIFEST.to_owned(), self.manifest.as_slice())];
        entries.extend(
            self.signatures
                .iter()
                .map(|(id, bytes)| (signature_entry(id), bytes.as_slice())),
        );
        entries.extend(
            self.data
                .iter()
                .map(|(name, bytes)| (name.clone(), bytes.as_slice())),
        );
        entries
    }

    /// 打包为 zip：条目顺序固定、时间戳固定为 1980-01-01、权限固定，同一内容得到逐字节相同的结果。
    pub fn to_zip(&self) -> Result<Vec<u8>, AdaptError> {
        let pack_error = |e: &dyn std::fmt::Display| AdaptError::Pack {
            reason: e.to_string(),
        };
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .compression_level(Some(PACKED_LEVEL))
            .last_modified_time(DateTime::DEFAULT)
            .system(System::Unix)
            .unix_permissions(PACKED_MODE)
            .large_file(false);
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in self.entries() {
            writer
                .start_file(name.as_str(), options)
                .map_err(|e| pack_error(&e))?;
            writer.write_all(bytes).map_err(|e| pack_error(&e))?;
        }
        let bytes = writer.finish().map_err(|e| pack_error(&e))?.into_inner();
        if bytes.len() as u64 > MAX_PACKAGE_BYTES {
            return Err(AdaptError::Pack {
                reason: format!("生成的 zip 超过整包上限 {MAX_PACKAGE_BYTES} 字节"),
            });
        }
        Ok(bytes)
    }

    /// 写出为包目录。`out` 必须不存在或为空目录；不覆盖任何已有文件。
    pub fn write_dir(&self, out: &Path) -> Result<(), AdaptError> {
        if out.exists() {
            let mut entries = fs::read_dir(out).map_err(io_error(out))?;
            if entries.next().is_some() {
                return Err(AdaptError::AlreadyExists {
                    path: out.to_path_buf(),
                });
            }
        }
        for (name, bytes) in self.entries() {
            classify(&name).map_err(|reason| AdaptError::Pack { reason })?;
            let path = out.join(name.replace('/', "\\"));
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(io_error(parent))?;
            }
            let mut file = File::options()
                .write(true)
                .create_new(true)
                .open(&path)
                .map_err(io_error(&path))?;
            file.write_all(bytes).map_err(io_error(&path))?;
            file.sync_all().map_err(io_error(&path))?;
        }
        Ok(())
    }
}

fn read_zip(bytes: &[u8]) -> Result<PackageFiles, String> {
    if bytes.len() as u64 > MAX_PACKAGE_BYTES {
        return Err(format!(
            "整包大小 {} 字节超过上限 {MAX_PACKAGE_BYTES} 字节",
            bytes.len()
        ));
    }
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("不是有效的 zip：{e}"))?;
    const MAX_ARCHIVE_ENTRIES: usize = 64;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(format!(
            "zip 条目数 {} 超过上限 {MAX_ARCHIVE_ENTRIES}",
            archive.len()
        ));
    }
    if archive.has_duplicate_names() {
        return Err("zip 中有重复的条目名".to_owned());
    }
    let mut collector = Collector::default();
    let mut plan = Vec::with_capacity(archive.len());
    for index in 0..archive.len() {
        let entry = archive
            .by_index_raw(index)
            .map_err(|e| format!("无法读取第 {index} 个条目：{e}"))?;
        let name = std::str::from_utf8(entry.name_raw())
            .map_err(|_| format!("第 {index} 个条目名不是有效的 UTF-8"))?
            .to_owned();
        match entry.name() {
            Ok(decoded) if decoded == name => {}
            _ => return Err(format!("条目 {name:?} 的名称与 Unicode 路径扩展字段不一致")),
        }
        match entry.compression() {
            CompressionMethod::Stored | CompressionMethod::Deflated => {}
            other => {
                return Err(format!(
                    "条目 {name:?} 的压缩方式 {other:?} 不允许（只允许 stored 或 deflate）"
                ));
            }
        }
        if entry.encrypted() {
            return Err(format!("不允许加密条目 {name:?}"));
        }
        let attributes = entry.external_attributes();
        if entry.is_dir() || attributes & DOS_DIRECTORY != 0 {
            return Err(format!("不允许目录条目 {name:?}"));
        }
        let unix_type = (attributes >> 16) & UNIX_TYPE_MASK;
        if unix_type != 0 && unix_type != UNIX_TYPE_REGULAR {
            return Err(format!("条目 {name:?} 不是普通文件（符号链接或特殊文件）"));
        }
        let declared = entry.size();
        let kind = collector.precheck(&name, declared)?;
        plan.push((index, name, kind, declared));
    }
    archive
        .validate_header_consistency()
        .map_err(|e| format!("本地文件头与中央目录不一致：{e}"))?;
    for (index, name, kind, declared) in plan {
        let entry = archive
            .by_index(index)
            .map_err(|e| format!("无法解压条目 {name}：{e}"))?;
        let bytes = read_limited(entry, kind.limit(), declared)
            .map_err(|e| format!("解压条目 {name} 失败：{e}"))?;
        collector.insert(&name, kind, declared, bytes)?;
    }
    collector.finish()
}

fn read_dir_level(
    dir: &Path,
    prefix: Option<&str>,
    collector: &mut Collector,
) -> Result<(), AdaptError> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir).map_err(io_error(dir))? {
        let entry = entry.map_err(io_error(dir))?;
        entries.push(entry);
    }
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            return Err(container_error(format!(
                "{} 中有名称不是有效 Unicode 的条目",
                dir.display()
            )));
        };
        let name = match prefix {
            Some(prefix) => format!("{prefix}/{file_name}"),
            None => file_name.to_owned(),
        };
        let file_type = entry.file_type().map_err(io_error(&path))?;
        if file_type.is_symlink() {
            return Err(container_error(format!("不允许符号链接 {name:?}")));
        }
        if file_type.is_dir() {
            if prefix.is_none() && (file_name == SIGNATURES_DIR || file_name == DATA_DIR) {
                read_dir_level(&path, Some(file_name), collector)?;
                continue;
            }
            return Err(container_error(format!("不允许目录条目 {name:?}")));
        }
        if !file_type.is_file() {
            return Err(container_error(format!("条目 {name:?} 不是普通文件")));
        }
        let declared = entry.metadata().map_err(io_error(&path))?.len();
        let kind = collector
            .precheck(&name, declared)
            .map_err(container_error)?;
        let file = File::open(&path).map_err(io_error(&path))?;
        let bytes = read_limited(file, kind.limit(), declared).map_err(io_error(&path))?;
        collector
            .insert(&name, kind, declared, bytes)
            .map_err(container_error)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> PackageFiles {
        PackageFiles {
            manifest: b"{}".to_vec(),
            signatures: BTreeMap::from([
                ("bob".to_owned(), b"b".to_vec()),
                ("alice".to_owned(), b"a".to_vec()),
            ]),
            data: REQUIRED_DATA
                .iter()
                .map(|n| ((*n).to_owned(), n.as_bytes().repeat(100)))
                .collect(),
        }
    }

    #[test]
    fn classifies_entry_names() {
        assert_eq!(classify("manifest.json"), Ok(EntryKind::Manifest));
        assert_eq!(
            classify("signatures/alice_1-x.sig"),
            Ok(EntryKind::Signature("alice_1-x".to_owned()))
        );
        assert_eq!(classify(ACTIONS), Ok(EntryKind::Data(ACTIONS.to_owned())));
        for (bad, reason) in [
            ("data/", "目录"),
            ("data\\layouts.json", "反斜杠"),
            ("/manifest.json", "绝对路径"),
            ("C:/x", "绝对路径"),
            ("data/../manifest.json", ".."),
            ("signatures/Alice.sig", "多余"),
            ("signatures/.sig", "多余"),
            ("signatures/a/b.sig", "多余"),
            ("data/other.json", "多余"),
            ("Manifest.json", "多余"),
            ("", "为空"),
        ] {
            let error = classify(bad).unwrap_err();
            assert!(error.contains(reason), "{bad:?}: {error}");
        }
        assert!(is_valid_key_id(&"a".repeat(64)));
        assert!(!is_valid_key_id(&"a".repeat(65)));
        assert!(!is_valid_key_id("_a"));
    }

    #[test]
    fn zip_round_trip_is_deterministic() {
        let files = sample();
        let first = files.to_zip().unwrap();
        let second = files.to_zip().unwrap();
        assert_eq!(first, second);
        let back = PackageFiles::from_zip(&first).unwrap();
        assert_eq!(back, files);
        let names: Vec<String> = files.entries().into_iter().map(|(n, _)| n).collect();
        assert_eq!(
            names,
            [
                "manifest.json",
                "signatures/alice.sig",
                "signatures/bob.sig",
                "data/enums.json",
                "data/layouts.json",
                "data/statics.json"
            ]
        );
        let mut archive = ZipArchive::new(Cursor::new(first.as_slice())).unwrap();
        let entry = archive.by_index(0).unwrap();
        assert_eq!(entry.last_modified(), Some(DateTime::DEFAULT));
        assert_eq!(entry.compression(), CompressionMethod::Deflated);
    }

    #[test]
    fn missing_entries_and_signature_requirement() {
        let mut files = sample();
        files.signatures.clear();
        let zip = files.to_zip().unwrap();
        let back = PackageFiles::from_zip(&zip).unwrap();
        let error = back.require_signature().unwrap_err();
        assert_eq!(error.step(), Some(Step::Container));
        files.data.remove(STATICS);
        let error = PackageFiles::from_zip(&files.to_zip().unwrap()).unwrap_err();
        assert!(
            error.to_string().contains("缺少条目 data/statics.json"),
            "{error}"
        );
    }

    #[test]
    fn rejects_oversized_and_garbage_input() {
        let error = PackageFiles::from_zip(&vec![0u8; MAX_PACKAGE_BYTES as usize + 1]).unwrap_err();
        assert!(error.to_string().contains("整包大小"), "{error}");
        let error = PackageFiles::from_zip(b"not a zip").unwrap_err();
        assert_eq!(error.step(), Some(Step::Container));
        let mut files = sample();
        files.manifest = vec![b' '; MAX_SMALL_ENTRY_BYTES as usize + 1];
        let error = PackageFiles::from_zip(&files.to_zip().unwrap()).unwrap_err();
        assert!(error.to_string().contains("超过上限"), "{error}");
    }

    #[test]
    fn dir_round_trip_and_rejections() {
        let root =
            std::env::temp_dir().join(format!("deskrawl-adapt-container-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let files = sample();
        files.write_dir(&root).unwrap();
        assert_eq!(PackageFiles::from_dir(&root).unwrap(), files);
        assert!(matches!(
            files.write_dir(&root),
            Err(AdaptError::AlreadyExists { .. })
        ));

        fs::create_dir(root.join("data").join("nested")).unwrap();
        let error = PackageFiles::from_dir(&root).unwrap_err();
        assert!(error.to_string().contains("目录条目"), "{error}");
        fs::remove_dir(root.join("data").join("nested")).unwrap();

        fs::write(root.join("extra.txt"), b"x").unwrap();
        let error = PackageFiles::from_dir(&root).unwrap_err();
        assert!(error.to_string().contains("多余条目"), "{error}");
        fs::remove_file(root.join("extra.txt")).unwrap();

        fs::remove_file(root.join("data").join("layouts.json")).unwrap();
        let error = PackageFiles::from_dir(&root).unwrap_err();
        assert!(
            error.to_string().contains("缺少条目 data/layouts.json"),
            "{error}"
        );

        assert!(matches!(
            PackageFiles::from_dir(&root.join("missing")),
            Err(AdaptError::Io { .. })
        ));
        let _ = fs::remove_dir_all(&root);
    }
}
