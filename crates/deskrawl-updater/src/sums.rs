//! `SHA256SUMS`（`docs/release.md` 第 2 节）：每行 `<SHA-256 小写十六进制><两个空格><文件名>`。

use std::fs::File;
use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::error::{UpdateError, io_error};

/// 在 `SHA256SUMS` 中查找 `name` 的记录，返回小写十六进制摘要。
///
/// 每一非空行都必须符合格式；同一文件名出现多次视为无效。
pub fn expected_digest(sums: &[u8], name: &str) -> Result<String, UpdateError> {
    let text = std::str::from_utf8(sums)
        .map_err(|_| UpdateError::Hash("SHA256SUMS 不是 UTF-8 文本".to_owned()))?;
    let mut found = None;
    for (number, line) in text.lines().enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            continue;
        }
        let invalid = || UpdateError::Hash(format!("SHA256SUMS 第 {} 行格式无效", number + 1));
        let (digest, file) = line.split_once("  ").ok_or_else(invalid)?;
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || file.is_empty()
        {
            return Err(invalid());
        }
        if file == name {
            if found.is_some() {
                return Err(UpdateError::Hash(format!(
                    "SHA256SUMS 中 {name} 出现了多次"
                )));
            }
            found = Some(digest.to_owned());
        }
    }
    found.ok_or_else(|| UpdateError::Hash(format!("SHA256SUMS 中没有 {name} 的记录")))
}

/// 文件内容的 SHA-256（小写十六进制）。
pub fn file_digest(path: &Path) -> Result<String, UpdateError> {
    let mut file = File::open(path).map_err(io_error(path))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(io_error(path))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

/// 字节的小写十六进制。
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_digest_and_rejects_bad_lines() {
        let a = "ab".repeat(32);
        let sums = format!("{a}  x.zip\n{}  y.zip\n", "cd".repeat(32));
        assert_eq!(expected_digest(sums.as_bytes(), "x.zip").unwrap(), a);
        assert!(expected_digest(sums.as_bytes(), "z.zip").is_err());
        assert!(expected_digest(format!("{a} x.zip\n").as_bytes(), "x.zip").is_err());
        assert!(
            expected_digest(format!("{}  x.zip\n", "AB".repeat(32)).as_bytes(), "x.zip").is_err()
        );
        assert!(expected_digest(format!("{a}  x.zip\n{a}  x.zip\n").as_bytes(), "x.zip").is_err());
        assert!(expected_digest(b"\xff", "x.zip").is_err());
        assert_eq!(
            expected_digest(format!("{a}  x.zip\r\n").as_bytes(), "x.zip").unwrap(),
            a
        );
    }

    #[test]
    fn digests_files() {
        let path =
            std::env::temp_dir().join(format!("deskrawl-updater-sum-{}", std::process::id()));
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(
            file_digest(&path).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        std::fs::remove_file(&path).unwrap();
    }
}
