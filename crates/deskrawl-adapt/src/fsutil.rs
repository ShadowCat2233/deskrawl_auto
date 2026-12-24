//! 原子写文件。

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::error::{AdaptError, io_error};

/// 原子替换 `path` 的内容：在同一目录写入临时文件并 `sync_all`，再重命名为目标。
/// 任一步失败时尽力删除临时文件，目标保持原内容。
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), AdaptError> {
    let file_name =
        path.file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| AdaptError::InvalidArgument {
                reason: format!("{} 不是有效的文件路径", path.display()),
            })?;
    let dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let mut suffix = [0u8; 8];
    getrandom::fill(&mut suffix).map_err(|e| AdaptError::Random {
        reason: e.to_string(),
    })?;
    let hex: String = suffix.iter().map(|b| format!("{b:02x}")).collect();
    let temp = dir.join(format!("{file_name}.tmp-{hex}"));
    let result = write_and_rename(&temp, path, bytes);
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn write_and_rename(temp: &Path, target: &Path, bytes: &[u8]) -> Result<(), AdaptError> {
    let mut file = File::options()
        .write(true)
        .create_new(true)
        .open(temp)
        .map_err(io_error(temp))?;
    file.write_all(bytes).map_err(io_error(temp))?;
    file.sync_all().map_err(io_error(temp))?;
    drop(file);
    fs::rename(temp, target).map_err(io_error(target))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_content_without_leftovers() {
        let dir =
            std::env::temp_dir().join(format!("deskrawl-adapt-atomic-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("out.zip");
        write_atomic(&target, b"one").unwrap();
        write_atomic(&target, b"two").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"two");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        assert!(write_atomic(&dir.join("missing").join("x"), b"x").is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
