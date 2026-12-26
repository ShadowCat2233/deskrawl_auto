use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::Path;

use crate::error::{StoreError, io_error};
use crate::sys;

/// 用操作系统安全随机数生成 `bytes` 字节，编码为小写十六进制。
pub(crate) fn random_hex(bytes: usize) -> Result<String, StoreError> {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut raw = vec![0u8; bytes];
    getrandom::fill(&mut raw)?;
    let mut out = String::with_capacity(bytes * 2);
    for byte in raw {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    Ok(out)
}

/// 先写同目录临时文件 `<文件名>.tmp-<16 位十六进制>` 并 `sync_all`，再用 `MoveFileExW` 替换目标。
///
/// 任一步失败都会尽力删除本次创建的临时文件，目标保持原内容。
pub(crate) fn write_atomic(target: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(StoreError::Io {
            path: target.to_path_buf(),
            source: std::io::Error::new(std::io::ErrorKind::InvalidInput, "目标路径缺少文件名"),
        });
    };
    let mut tmp_name = name.to_os_string();
    tmp_name.push(format!(".tmp-{}", random_hex(8)?));
    let tmp = dir.join(tmp_name);
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(io_error(&tmp))?;
    let result = fill_and_replace(file, &tmp, target, bytes);
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// 把 JSON 序列化为紧凑字节后用 `write_atomic` 原子替换目标文件；失败不改动旧文件。
pub fn write_json_atomic<T: serde::Serialize + ?Sized>(
    target: &Path,
    value: &T,
) -> Result<(), StoreError> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| StoreError::Io {
        path: target.to_path_buf(),
        source: std::io::Error::new(std::io::ErrorKind::InvalidData, e),
    })?;
    write_atomic(target, &bytes)
}

fn fill_and_replace(
    mut file: File,
    tmp: &Path,
    target: &Path,
    bytes: &[u8],
) -> Result<(), StoreError> {
    file.write_all(bytes).map_err(io_error(tmp))?;
    file.sync_all().map_err(io_error(tmp))?;
    drop(file);
    sys::replace_file(tmp, target).map_err(io_error(target))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_hex_has_requested_length() {
        let hex = random_hex(8).unwrap();
        assert_eq!(hex.len(), 16);
        assert!(
            hex.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        assert_ne!(random_hex(8).unwrap(), hex);
    }
}
