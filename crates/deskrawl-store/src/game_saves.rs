use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::atomic::random_hex;
use crate::error::{StoreError, io_error};
use crate::time::UtcTime;

/// 游戏存档备份清单的文件名。
pub const MANIFEST_FILE: &str = "manifest.json";

const COPY_BUFFER: usize = 64 * 1024;
const MAX_DEPTH: usize = 16;
const MAX_BACKUP_FILES: usize = 50_000;
const MAX_BACKUP_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Windows 上同时拦截符号链接与 NTFS 目录联接（`FILE_ATTRIBUTE_REPARSE_POINT`）。
fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Windows 目录重命名遇杀软/索引器短暂占用时重试。
fn rename_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    for attempt in 0..6u64 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) if matches!(err.raw_os_error(), Some(5 | 32)) && attempt < 5 => {
                std::thread::sleep(std::time::Duration::from_millis(10 * (attempt + 1)));
            }
            Err(err) => return Err(err),
        }
    }
    fs::rename(from, to)
}

/// 一次游戏存档备份的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameSaveBackup {
    /// 备份 ID，即备份目录名 `<UTC 时间 YYYYMMDDTHHMMSSZ>-<8 位随机十六进制>`。
    pub id: String,
    /// 备份目录的绝对路径。
    pub path: PathBuf,
    /// 复制的文件数。
    pub files: usize,
    /// 复制的总字节数。
    pub bytes: u64,
}

#[derive(Serialize)]
struct Manifest<'a> {
    schema: u32,
    id: &'a str,
    created_at: UtcTime,
    context: &'a serde_json::Value,
    sources: Vec<ManifestSource>,
    files: Vec<ManifestFile>,
}

#[derive(Serialize)]
struct ManifestSource {
    dir: String,
    path: String,
}

#[derive(Serialize)]
struct ManifestFile {
    path: String,
    size: u64,
    modified: Option<UtcTime>,
    sha256: String,
}

/// 文件大小与修改时间，用于判断复制期间文件是否被改动。
#[derive(PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<UtcTime>,
}

fn stamp(path: &Path) -> Result<Stamp, StoreError> {
    let meta = fs::metadata(path).map_err(io_error(path))?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .map(UtcTime::from_unix_millis);
    Ok(Stamp {
        len: meta.len(),
        modified,
    })
}

fn failure(reason: impl Into<String>) -> StoreError {
    StoreError::GameSaveBackup {
        reason: reason.into(),
    }
}

/// 生成新的备份 ID。
pub(crate) fn new_id(now: UtcTime) -> Result<String, StoreError> {
    Ok(format!("{}-{}", now.to_compact(), random_hex(4)?))
}

/// 把 `sources` 中每个目录的全部文件复制到 `root/<id>/s<序号>/` 下，并写入带 SHA-256 的清单。
///
/// 先写入同级临时目录 `.tmp-<id>`，全部完成后再重命名为 `<id>`；任一步失败都会删除该临时目录，
/// 不留下半成品。源文件只读打开。
pub(crate) fn backup(
    root: &Path,
    sources: &[PathBuf],
    context: &serde_json::Value,
    now: UtcTime,
) -> Result<GameSaveBackup, StoreError> {
    if sources.is_empty() {
        return Err(failure("没有可备份的存档目录"));
    }
    for source in sources {
        if !source.is_absolute() {
            return Err(failure(format!(
                "存档目录必须是绝对路径：{}",
                source.display()
            )));
        }
        if !source.is_dir() {
            return Err(failure(format!("存档目录不存在：{}", source.display())));
        }
    }
    fs::create_dir_all(root).map_err(io_error(root))?;
    if let Ok(canon_root) = fs::canonicalize(root) {
        for source in sources {
            if let Ok(canon_src) = fs::canonicalize(source)
                && (canon_root.starts_with(&canon_src) || canon_src.starts_with(&canon_root))
            {
                return Err(failure(format!(
                    "备份目录与存档目录互相包含，已拒绝备份：{}",
                    source.display()
                )));
            }
        }
    }
    let mut id = new_id(now)?;
    while root.join(&id).exists() || root.join(format!(".tmp-{id}")).exists() {
        id = new_id(now)?;
    }
    let tmp = root.join(format!(".tmp-{id}"));
    let target = root.join(&id);
    fs::create_dir(&tmp).map_err(io_error(&tmp))?;
    let result = fill(&tmp, sources, context, &id, now).and_then(|totals| {
        rename_with_retry(&tmp, &target)
            .map_err(io_error(&target))
            .map(|()| totals)
    });
    match result {
        Ok((files, bytes)) => Ok(GameSaveBackup {
            id,
            path: target,
            files,
            bytes,
        }),
        Err(e) => {
            let _ = fs::remove_dir_all(&tmp);
            Err(e)
        }
    }
}

fn fill(
    tmp: &Path,
    sources: &[PathBuf],
    context: &serde_json::Value,
    id: &str,
    now: UtcTime,
) -> Result<(usize, u64), StoreError> {
    let mut manifest = Manifest {
        schema: 1,
        id,
        created_at: now,
        context,
        sources: Vec::new(),
        files: Vec::new(),
    };
    for (index, source) in sources.iter().enumerate() {
        let dir = format!("s{index}");
        manifest.sources.push(ManifestSource {
            dir: dir.clone(),
            path: source.display().to_string(),
        });
        copy_tree(source, &tmp.join(&dir), &dir, 0, &mut manifest.files)?;
    }
    if manifest.files.is_empty() {
        return Err(failure("存档目录中没有任何文件"));
    }
    let bytes = manifest.files.iter().map(|f| f.size).sum();
    let files = manifest.files.len();
    let mut text = serde_json::to_string_pretty(&manifest).map_err(|e| failure(e.to_string()))?;
    text.push('\n');
    let path = tmp.join(MANIFEST_FILE);
    write_new(&path, text.as_bytes())?;
    Ok((files, bytes))
}

fn copy_tree(
    source: &Path,
    dest: &Path,
    relative: &str,
    depth: usize,
    files: &mut Vec<ManifestFile>,
) -> Result<(), StoreError> {
    if depth > MAX_DEPTH {
        return Err(failure(format!("存档目录层级过深：{}", source.display())));
    }
    fs::create_dir_all(dest).map_err(io_error(dest))?;
    let mut entries = fs::read_dir(source)
        .map_err(io_error(source))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(io_error(source))?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let sym_meta = fs::symlink_metadata(&path).map_err(io_error(&path))?;
        // 不跟随符号链接与 NTFS 目录联接（Windows 上检查 FILE_ATTRIBUTE_REPARSE_POINT），
        // 避免备份到存档目录以外的内容。
        if is_reparse_or_symlink(&sym_meta) {
            continue;
        }
        let kind = sym_meta.file_type();
        if files.len() >= MAX_BACKUP_FILES {
            return Err(failure(format!(
                "存档备份文件数超过安全上限（{MAX_BACKUP_FILES}）"
            )));
        }
        let total_bytes: u64 = files.iter().map(|f| f.size).sum();
        if total_bytes > MAX_BACKUP_BYTES {
            return Err(failure(format!(
                "存档备份总大小超过安全上限（{MAX_BACKUP_BYTES} 字节）"
            )));
        }
        let name = entry.file_name();
        let Some(name_text) = name.to_str() else {
            return Err(failure(format!(
                "存档文件名不是有效的 Unicode：{}",
                entry.path().display()
            )));
        };
        let path = entry.path();
        let rel = format!("{relative}/{name_text}");
        if kind.is_dir() {
            copy_tree(&path, &dest.join(&name), &rel, depth + 1, files)?;
        } else if kind.is_file() {
            let (size, modified, sha256) = copy_stable(&path, &dest.join(&name))?;
            files.push(ManifestFile {
                path: rel,
                size,
                modified,
                sha256,
            });
        }
    }
    Ok(())
}

/// 复制单个文件；复制前后大小或修改时间不同则重试一次，仍不同则失败。
fn copy_stable(src: &Path, dst: &Path) -> Result<(u64, Option<UtcTime>, String), StoreError> {
    for _ in 0..2 {
        let before = stamp(src)?;
        let (size, sha256) = copy_hash(src, dst)?;
        let after = stamp(src)?;
        if before == after && size == after.len {
            return Ok((size, after.modified, sha256));
        }
    }
    Err(failure(format!(
        "复制期间存档文件被修改：{}",
        src.display()
    )))
}

fn copy_hash(src: &Path, dst: &Path) -> Result<(u64, String), StoreError> {
    let mut input = File::open(src).map_err(io_error(src))?;
    let mut output = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(dst)
        .map_err(io_error(dst))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; COPY_BUFFER];
    let mut size = 0u64;
    loop {
        let read = input.read(&mut buffer).map_err(io_error(src))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        output.write_all(&buffer[..read]).map_err(io_error(dst))?;
        size += read as u64;
    }
    output.sync_all().map_err(io_error(dst))?;
    Ok((size, hex(&hasher.finalize())))
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(io_error(path))?;
    file.write_all(bytes).map_err(io_error(path))?;
    file.sync_all().map_err(io_error(path))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
