//! 发布包解压（`docs/m9-spec.md` 第 1.3 节第 4 步）。
//!
//! zip 由 `scripts/package-release.ps1` 生成，条目为 `<包目录名>/<文件名>`。解压前先检查全部条目：
//! 拒绝绝对路径、`..`、反斜杠、重复条目、目录以外的嵌套、符号链接与加密条目，文件名只接受
//! `app-spec.md` 第 6 节列出的发布包文件。任一条目不合格时整个包被拒绝，暂存目录中不留下文件。

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use zip::{CompressionMethod, ZipArchive};

use crate::error::{UpdateError, io_error};

/// 发布包中允许出现的文件（`app-spec.md` 第 6 节、`executor-spec.md` 第 8 节）。
pub const BUNDLE_FILES: [&str; 11] = [
    "deskrawl_auto.exe",
    "deskrawl-adapt.exe",
    "deskrawl_executor.dll",
    "deskrawl_executor.dll.sha256",
    "LICENSE-MIT",
    "LICENSE-APACHE",
    "NOTICE",
    "README.md",
    "README.en.md",
    "CHANGELOG.md",
    "THIRD_PARTY_LICENSES.md",
];
/// 发布包必须包含的主程序。
pub const MAIN_EXECUTABLE: &str = "deskrawl_auto.exe";
/// 单个文件解压后的大小上限。
pub const MAX_ENTRY_BYTES: u64 = 256 * 1024 * 1024;
/// 整包解压后的总大小上限。
pub const MAX_TOTAL_BUNDLE_BYTES: u64 = 256 * 1024 * 1024;

const UNIX_TYPE_MASK: u32 = 0o170_000;
const UNIX_TYPE_REGULAR: u32 = 0o100_000;
const UNIX_TYPE_DIRECTORY: u32 = 0o040_000;
const DOS_DIRECTORY: u32 = 0x10;

/// 是否为发布包中的文件名（区分大小写）。
pub fn is_bundle_file(name: &str) -> bool {
    BUNDLE_FILES.contains(&name)
}

enum Entry {
    Directory,
    File(&'static str),
}

/// 检查条目名：只允许 `<bundle>/` 与 `<bundle>/<发布包文件名>`。
fn classify(name: &str, bundle: &str) -> Result<Entry, String> {
    if name.contains('\\') || name.contains(':') || name.starts_with('/') {
        return Err(format!("条目 {name:?} 是绝对路径或含有反斜杠、冒号"));
    }
    let (path, is_dir) = match name.strip_suffix('/') {
        Some(rest) => (rest, true),
        None => (name, false),
    };
    let parts: Vec<&str> = path.split('/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == "." || *p == "..")
    {
        return Err(format!("条目 {name:?} 含有空段、`.` 或 `..`"));
    }
    match (parts.as_slice(), is_dir) {
        ([top], true) if *top == bundle => Ok(Entry::Directory),
        ([top, file], false) if *top == bundle => BUNDLE_FILES
            .iter()
            .find(|allowed| **allowed == *file)
            .map(|allowed| Entry::File(allowed))
            .ok_or_else(|| format!("条目 {name:?} 不是发布包中列出的文件")),
        _ => Err(format!("条目 {name:?} 不在 {bundle}/ 目录下或层级不符")),
    }
}

/// 检查并解压 `zip_path` 到 `staging`（先清空）；返回解压出的文件名（按名称排序）。
pub fn extract_bundle(
    zip_path: &Path,
    bundle: &str,
    staging: &Path,
) -> Result<Vec<String>, UpdateError> {
    let archive_error = |reason: String| UpdateError::Archive(reason);
    let file = File::open(zip_path).map_err(io_error(zip_path))?;
    let mut archive =
        ZipArchive::new(file).map_err(|e| archive_error(format!("不是有效的 zip：{e}")))?;
    if archive.has_duplicate_names() {
        return Err(archive_error("zip 中有重复的条目".to_owned()));
    }
    let mut plan = Vec::new();
    let mut seen = BTreeSet::new();
    let mut total_uncompressed = 0u64;
    for index in 0..archive.len() {
        let entry = archive
            .by_index_raw(index)
            .map_err(|e| archive_error(format!("无法读取第 {index} 个条目：{e}")))?;
        let name = std::str::from_utf8(entry.name_raw())
            .map_err(|_| archive_error(format!("第 {index} 个条目名不是 UTF-8")))?
            .to_owned();
        match entry.name() {
            Ok(decoded) if decoded == name => {}
            _ => {
                return Err(archive_error(format!(
                    "条目 {name:?} 的名称与 Unicode 路径扩展字段不一致"
                )));
            }
        }
        if !seen.insert(name.to_ascii_lowercase()) {
            return Err(archive_error(format!("重复的条目 {name:?}")));
        }
        if entry.encrypted() {
            return Err(archive_error(format!("不允许加密条目 {name:?}")));
        }
        if !matches!(
            entry.compression(),
            CompressionMethod::Stored | CompressionMethod::Deflated
        ) {
            return Err(archive_error(format!("条目 {name:?} 的压缩方式不受支持")));
        }
        let attributes = entry.external_attributes();
        let unix_type = (attributes >> 16) & UNIX_TYPE_MASK;
        let dir_flag = attributes & DOS_DIRECTORY != 0 || unix_type == UNIX_TYPE_DIRECTORY;
        match classify(&name, bundle).map_err(archive_error)? {
            Entry::Directory => {}
            Entry::File(file_name) => {
                if dir_flag || (unix_type != 0 && unix_type != UNIX_TYPE_REGULAR) {
                    return Err(archive_error(format!(
                        "条目 {name:?} 不是普通文件（目录、符号链接或特殊文件）"
                    )));
                }
                if entry.size() > MAX_ENTRY_BYTES {
                    return Err(archive_error(format!(
                        "条目 {name:?} 解压后为 {} 字节，超过上限 {MAX_ENTRY_BYTES} 字节",
                        entry.size()
                    )));
                }
                total_uncompressed = total_uncompressed.saturating_add(entry.size());
                if total_uncompressed > MAX_TOTAL_BUNDLE_BYTES {
                    return Err(archive_error(format!(
                        "发布包解压总大小超过上限 {MAX_TOTAL_BUNDLE_BYTES} 字节"
                    )));
                }
                plan.push((index, file_name, entry.size()));
            }
        }
    }
    if !plan.iter().any(|(_, name, _)| *name == MAIN_EXECUTABLE) {
        return Err(archive_error(format!("发布包中没有 {MAIN_EXECUTABLE}")));
    }
    archive
        .validate_header_consistency()
        .map_err(|e| archive_error(format!("本地文件头与中央目录不一致：{e}")))?;

    reset_dir(staging)?;
    let mut written = Vec::new();
    let result = (|| {
        for (index, name, declared) in &plan {
            let entry = archive
                .by_index(*index)
                .map_err(|e| archive_error(format!("无法解压 {name}：{e}")))?;
            let target = staging.join(name);
            write_entry(entry, &target, *declared).map_err(|e| match e {
                EntryError::Io(source) => UpdateError::Io {
                    path: target.clone(),
                    source,
                },
                EntryError::Size(actual) => archive_error(format!(
                    "条目 {name} 实际大小 {actual} 字节与声明的 {declared} 字节不符"
                )),
            })?;
            written.push((*name).to_owned());
        }
        Ok(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_dir_all(staging);
        return Err(error);
    }
    written.sort();
    Ok(written)
}

enum EntryError {
    Io(io::Error),
    Size(u64),
}

fn write_entry(entry: impl Read, target: &PathBuf, declared: u64) -> Result<(), EntryError> {
    let mut out = File::options()
        .write(true)
        .create_new(true)
        .open(target)
        .map_err(EntryError::Io)?;
    let copied = io::copy(&mut entry.take(declared + 1), &mut out).map_err(EntryError::Io)?;
    if copied != declared {
        return Err(EntryError::Size(copied));
    }
    out.flush().map_err(EntryError::Io)?;
    out.sync_all().map_err(EntryError::Io)
}

/// 删除并重新创建目录（只用于更新器自己生成的暂存目录）。
pub(crate) fn reset_dir(dir: &Path) -> Result<(), UpdateError> {
    match fs::remove_dir_all(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_error(dir)(e)),
    }
    fs::create_dir_all(dir).map_err(io_error(dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_entry_names() {
        let b = "deskrawl_auto-0.2.0-windows-x64";
        assert!(matches!(
            classify(&format!("{b}/"), b),
            Ok(Entry::Directory)
        ));
        assert!(matches!(
            classify(&format!("{b}/deskrawl_auto.exe"), b),
            Ok(Entry::File("deskrawl_auto.exe"))
        ));
        assert!(matches!(
            classify(&format!("{b}/deskrawl_executor.dll"), b),
            Ok(Entry::File("deskrawl_executor.dll"))
        ));
        assert!(matches!(
            classify(&format!("{b}/deskrawl_executor.dll.sha256"), b),
            Ok(Entry::File("deskrawl_executor.dll.sha256"))
        ));
        for bad in [
            format!("{b}/../deskrawl_auto.exe"),
            format!("{b}/./README.md"),
            format!("/{b}/README.md"),
            format!("C:/{b}/README.md"),
            format!("{b}\\README.md"),
            format!("{b}//README.md"),
            format!("{b}/sub/README.md"),
            format!("{b}/evil.dll"),
            format!("{b}/readme.md"),
            "README.md".to_owned(),
            "other/README.md".to_owned(),
            format!("{b}/README.md/"),
        ] {
            assert!(classify(&bad, b).is_err(), "{bad}");
        }
    }
}
