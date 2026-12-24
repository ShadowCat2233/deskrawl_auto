//! Ed25519 签名（`docs/gap-spec.md` 第 4 节）与私钥文件（第 9 节）。

use std::fmt;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::container::is_valid_key_id;
use crate::error::{AdaptError, io_error};
use crate::json::parse_strict;

/// 被签名消息的域前缀。
pub const SIGNING_DOMAIN: &[u8] = b"deskrawl-gap/v1\n";
/// 发布签名（`docs/app-spec.md` 第 4 节）的域前缀。与 [`SIGNING_DOMAIN`] 不同，
/// 因此适配包签名与发布签名不能互相冒充。
pub const RELEASE_SIGNING_DOMAIN: &[u8] = b"deskrawl-release/v1\n";
/// 签名算法名。
pub const ALGORITHM: &str = "ed25519";

const SEED_LEN: usize = 32;
const PUBLIC_KEY_LEN: usize = 32;
const SIGNATURE_LEN: usize = 64;
const MAX_KEY_FILE_BYTES: u64 = 1024;

/// `signatures/<key_id>.sig` 的内容。不允许出现未列出的字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignatureFile {
    /// 签名者 ID，必须与文件名一致。
    pub key_id: String,
    /// 固定为 `"ed25519"`。
    pub alg: String,
    /// 64 字节签名的标准 base64（带填充）。
    pub sig: String,
}

/// 通过格式检查的签名。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSignature {
    /// 签名者 ID。
    pub key_id: String,
    /// 签名值。
    pub signature: Signature,
}

impl SignatureFile {
    /// 严格解析 `signatures/<file_key_id>.sig` 的字节并检查第 4 节的格式要求。
    pub fn parse(file_key_id: &str, bytes: &[u8]) -> Result<ParsedSignature, String> {
        let entry = format!("signatures/{file_key_id}.sig");
        let value = parse_strict(bytes).map_err(|e| format!("{entry}：{e}"))?;
        let file = Self::deserialize(&value).map_err(|e| format!("{entry} 字段不符合要求：{e}"))?;
        if file.key_id != file_key_id {
            return Err(format!(
                "{entry} 中的 key_id {:?} 与文件名不符",
                file.key_id
            ));
        }
        if file.alg != ALGORITHM {
            return Err(format!("{entry} 的 alg {:?} 不是 \"ed25519\"", file.alg));
        }
        let raw =
            decode_base64(&file.sig, SIGNATURE_LEN).map_err(|e| format!("{entry} 的 sig {e}"))?;
        let mut bytes = [0u8; SIGNATURE_LEN];
        bytes.copy_from_slice(&raw);
        Ok(ParsedSignature {
            key_id: file.key_id,
            signature: Signature::from_bytes(&bytes),
        })
    }

    /// 序列化为写入包内的字节（紧凑 JSON，末尾换行）。
    pub fn to_bytes(&self) -> Result<Vec<u8>, AdaptError> {
        let mut bytes = serde_json::to_vec(self).map_err(|e| AdaptError::Pack {
            reason: e.to_string(),
        })?;
        bytes.push(b'\n');
        Ok(bytes)
    }
}

/// 被签名的消息：域前缀后接 `JCS(manifest.json)`。
pub fn signing_message(canonical_manifest: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(SIGNING_DOMAIN.len() + canonical_manifest.len());
    message.extend_from_slice(SIGNING_DOMAIN);
    message.extend_from_slice(canonical_manifest);
    message
}

/// 发布签名的消息：域前缀后接文件原始字节。
pub fn release_message(file: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(RELEASE_SIGNING_DOMAIN.len() + file.len());
    message.extend_from_slice(RELEASE_SIGNING_DOMAIN);
    message.extend_from_slice(file);
    message
}

/// 解析发布签名文件：64 字节签名的标准 base64，单行，可带一个行尾换行。
pub fn parse_release_signature(text: &str) -> Result<Signature, String> {
    let line = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    if line.contains(['\r', '\n']) {
        return Err("必须只有一行".to_owned());
    }
    let raw = decode_base64(line, SIGNATURE_LEN)?;
    let mut bytes = [0u8; SIGNATURE_LEN];
    bytes.copy_from_slice(&raw);
    Ok(Signature::from_bytes(&bytes))
}

/// 解码标准 base64（带填充），要求恰好 `len` 字节且编码是规范形式。
pub fn decode_base64(text: &str, len: usize) -> Result<Vec<u8>, String> {
    let bytes = STANDARD
        .decode(text)
        .map_err(|_| "不是标准 base64（带填充）".to_owned())?;
    if bytes.len() != len {
        return Err(format!("解码后为 {} 字节，应为 {len} 字节", bytes.len()));
    }
    if STANDARD.encode(&bytes) != text {
        return Err("不是规范的 base64 编码".to_owned());
    }
    Ok(bytes)
}

/// Ed25519 公钥。
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PublicKey(VerifyingKey);

impl PublicKey {
    /// 解析 32 字节公钥的标准 base64；拒绝小阶（弱）公钥。
    pub fn from_base64(text: &str) -> Result<Self, String> {
        let raw = decode_base64(text, PUBLIC_KEY_LEN)?;
        let mut bytes = [0u8; PUBLIC_KEY_LEN];
        bytes.copy_from_slice(&raw);
        let key =
            VerifyingKey::from_bytes(&bytes).map_err(|_| "不是有效的 Ed25519 公钥".to_owned())?;
        if key.is_weak() {
            return Err("是小阶的弱公钥，拒绝使用".to_owned());
        }
        Ok(Self(key))
    }

    /// 标准 base64（带填充）。
    pub fn to_base64(&self) -> String {
        STANDARD.encode(self.0.as_bytes())
    }

    /// 用严格验证（拒绝可延展签名与弱公钥）检查对 manifest 的签名。
    pub fn verify_manifest(&self, canonical_manifest: &[u8], signature: &Signature) -> bool {
        self.0
            .verify_strict(&signing_message(canonical_manifest), signature)
            .is_ok()
    }

    /// 用严格验证检查对发布文件（如 `SHA256SUMS`）原始字节的发布签名。
    pub fn verify_release(&self, file: &[u8], signature: &Signature) -> bool {
        self.0
            .verify_strict(&release_message(file), signature)
            .is_ok()
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({})", self.to_base64())
    }
}

impl fmt::Display for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_base64())
    }
}

/// Ed25519 私钥（32 字节种子）。内存中的种子在释放时清零。
pub struct SecretKey(SigningKey);

impl SecretKey {
    /// 从系统随机数源生成新私钥。
    pub fn generate() -> Result<Self, AdaptError> {
        let mut seed = Zeroizing::new([0u8; SEED_LEN]);
        getrandom::fill(seed.as_mut()).map_err(|e| AdaptError::Random {
            reason: e.to_string(),
        })?;
        Ok(Self::from_seed(&seed))
    }

    /// 由 32 字节种子构造。
    pub fn from_seed(seed: &[u8; SEED_LEN]) -> Self {
        Self(SigningKey::from_bytes(seed))
    }

    /// 解析私钥文件内容：32 字节种子的标准 base64，单行，可带一个行尾换行。
    pub fn parse(text: &str) -> Result<Self, String> {
        let line = text
            .strip_suffix("\r\n")
            .or_else(|| text.strip_suffix('\n'))
            .unwrap_or(text);
        if line.contains(['\r', '\n']) {
            return Err("必须只有一行".to_owned());
        }
        let raw = Zeroizing::new(decode_base64(line, SEED_LEN)?);
        let mut seed = Zeroizing::new([0u8; SEED_LEN]);
        seed.copy_from_slice(&raw);
        Ok(Self::from_seed(&seed))
    }

    /// 私钥文件内容（种子的标准 base64 加换行）。
    pub fn to_file_contents(&self) -> Zeroizing<String> {
        let seed = Zeroizing::new(self.0.to_bytes());
        Zeroizing::new(format!("{}\n", STANDARD.encode(seed.as_ref())))
    }

    /// 读取私钥文件。
    pub fn read_file(path: &Path) -> Result<Self, AdaptError> {
        let file = File::open(path).map_err(io_error(path))?;
        let mut bytes = Zeroizing::new(Vec::new());
        file.take(MAX_KEY_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(io_error(path))?;
        let key_error = |reason: String| AdaptError::KeyFile {
            path: path.to_path_buf(),
            reason,
        };
        if bytes.len() as u64 > MAX_KEY_FILE_BYTES {
            return Err(key_error("文件过大".to_owned()));
        }
        let text =
            std::str::from_utf8(&bytes).map_err(|_| key_error("不是 UTF-8 文本".to_owned()))?;
        Self::parse(text).map_err(key_error)
    }

    /// 写入新的私钥文件；文件已存在时拒绝覆盖。
    pub fn write_new_file(&self, path: &Path) -> Result<(), AdaptError> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(io_error(parent))?;
        }
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| {
                if e.kind() == ErrorKind::AlreadyExists {
                    AdaptError::AlreadyExists {
                        path: path.to_path_buf(),
                    }
                } else {
                    io_error(path)(e)
                }
            })?;
        file.write_all(self.to_file_contents().as_bytes())
            .map_err(io_error(path))?;
        file.sync_all().map_err(io_error(path))
    }

    /// 对应的公钥。
    pub fn public_key(&self) -> PublicKey {
        PublicKey(self.0.verifying_key())
    }

    /// 按第 4 节为 manifest 签名。
    pub fn sign_manifest(
        &self,
        key_id: &str,
        canonical_manifest: &[u8],
    ) -> Result<SignatureFile, AdaptError> {
        if !is_valid_key_id(key_id) {
            return Err(AdaptError::InvalidArgument {
                reason: format!("key_id {key_id:?} 不符合 ^[a-z0-9][a-z0-9_-]{{0,63}}$"),
            });
        }
        let signature = self.0.sign(&signing_message(canonical_manifest));
        Ok(SignatureFile {
            key_id: key_id.to_owned(),
            alg: ALGORITHM.to_owned(),
            sig: STANDARD.encode(signature.to_bytes()),
        })
    }

    /// 为发布文件的原始字节签名，返回签名文件内容（标准 base64 加换行）。
    pub fn sign_release(&self, file: &[u8]) -> String {
        let signature = self.0.sign(&release_message(file));
        format!("{}\n", STANDARD.encode(signature.to_bytes()))
    }
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretKey(公钥 {})", self.public_key())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc8032_test_vector_1() {
        let seed: [u8; 32] = [
            0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec,
            0x2c, 0xc4, 0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03,
            0x1c, 0xae, 0x7f, 0x60,
        ];
        let key = SecretKey::from_seed(&seed);
        assert_eq!(
            key.public_key().to_base64(),
            STANDARD.encode([
                0xd7, 0x5a, 0x98, 0x01, 0x82, 0xb1, 0x0a, 0xb7, 0xd5, 0x4b, 0xfe, 0xd3, 0xc9, 0x64,
                0x07, 0x3a, 0x0e, 0xe1, 0x72, 0xf3, 0xda, 0xa6, 0x23, 0x25, 0xaf, 0x02, 0x1a, 0x68,
                0xf7, 0x07, 0x51, 0x1a,
            ])
        );
        let signature: String = key
            .0
            .sign(b"")
            .to_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(
            signature,
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
        );
    }

    #[test]
    fn sign_and_verify_with_domain_prefix() {
        let key = SecretKey::generate().unwrap();
        let manifest = br#"{"a":1}"#;
        let file = key.sign_manifest("alice", manifest).unwrap();
        let parsed = SignatureFile::parse("alice", &file.to_bytes().unwrap()).unwrap();
        let public = key.public_key();
        assert!(public.verify_manifest(manifest, &parsed.signature));
        assert!(!public.verify_manifest(br#"{"a":2}"#, &parsed.signature));
        let other = SecretKey::generate().unwrap().public_key();
        assert!(!other.verify_manifest(manifest, &parsed.signature));
        let raw = key.0.sign(manifest);
        assert!(
            !public.verify_manifest(manifest, &raw),
            "缺少域前缀的签名必须失败"
        );
        assert!(key.sign_manifest("Alice", manifest).is_err());
    }

    #[test]
    fn release_signatures_round_trip_and_are_domain_separated() {
        let key = SecretKey::generate().unwrap();
        let public = key.public_key();
        let file = b"0123  deskrawl_auto-0.1.0-windows-x64.zip\n";
        let text = key.sign_release(file);
        assert_eq!(text.lines().count(), 1);
        assert!(text.ends_with('\n'));
        let signature = parse_release_signature(&text).unwrap();
        assert!(public.verify_release(file, &signature));
        assert!(public.verify_release(file, &parse_release_signature(text.trim_end()).unwrap()));
        assert!(!public.verify_release(b"tampered", &signature));
        let other = SecretKey::generate().unwrap().public_key();
        assert!(!other.verify_release(file, &signature));

        assert!(
            !public.verify_manifest(file, &signature),
            "发布签名不能当作适配包签名"
        );
        let gap = key.sign_manifest("alice", file).unwrap();
        let gap_signature = parse_release_signature(&gap.sig).unwrap();
        assert!(
            !public.verify_release(file, &gap_signature),
            "适配包签名不能当作发布签名"
        );
        assert!(!public.verify_release(file, &key.0.sign(file)));

        assert!(parse_release_signature(&format!("{text}\n")).is_err());
        assert!(parse_release_signature("").is_err());
        assert!(parse_release_signature(&STANDARD.encode([0u8; 63])).is_err());
    }

    #[test]
    fn signature_file_format_is_checked() {
        let key = SecretKey::generate().unwrap();
        let good = key.sign_manifest("alice", b"{}").unwrap();
        assert!(
            SignatureFile::parse("bob", &good.to_bytes().unwrap())
                .unwrap_err()
                .contains("与文件名不符")
        );
        let mut alg = good.clone();
        alg.alg = "rsa".to_owned();
        assert!(SignatureFile::parse("alice", &alg.to_bytes().unwrap()).is_err());
        let mut short = good.clone();
        short.sig = STANDARD.encode([0u8; 63]);
        assert!(SignatureFile::parse("alice", &short.to_bytes().unwrap()).is_err());
        let mut unpadded = good.clone();
        unpadded.sig = unpadded.sig.trim_end_matches('=').to_owned();
        assert!(SignatureFile::parse("alice", &unpadded.to_bytes().unwrap()).is_err());
        assert!(
            SignatureFile::parse(
                "alice",
                br#"{"key_id":"alice","alg":"ed25519","sig":"","x":1}"#
            )
            .is_err()
        );
        assert!(
            SignatureFile::parse(
                "alice",
                br#"{"key_id":"alice","key_id":"alice","alg":"ed25519","sig":""}"#
            )
            .is_err()
        );
    }

    #[test]
    fn key_file_round_trip_and_no_overwrite() {
        let dir = std::env::temp_dir().join(format!("deskrawl-adapt-key-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("nested").join("key.txt");
        let key = SecretKey::generate().unwrap();
        key.write_new_file(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 1);
        assert!(text.ends_with('\n'));
        let back = SecretKey::read_file(&path).unwrap();
        assert_eq!(back.public_key(), key.public_key());
        assert!(matches!(
            SecretKey::generate().unwrap().write_new_file(&path),
            Err(AdaptError::AlreadyExists { .. })
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert!(SecretKey::parse(&text.replace('\n', "\r\n")).is_ok());
        assert!(SecretKey::parse(&format!("{text}\n")).is_err());
        assert!(SecretKey::parse("AAAA\n").is_err());
        fs::write(&path, b"\xff\xfe").unwrap();
        assert!(matches!(
            SecretKey::read_file(&path),
            Err(AdaptError::KeyFile { .. })
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn public_key_parsing() {
        let key = SecretKey::generate().unwrap().public_key();
        assert_eq!(PublicKey::from_base64(&key.to_base64()).unwrap(), key);
        assert!(PublicKey::from_base64(&STANDARD.encode([0u8; 31])).is_err());
        let identity = {
            let mut bytes = [0u8; 32];
            bytes[0] = 1;
            STANDARD.encode(bytes)
        };
        assert!(
            PublicKey::from_base64(&identity)
                .unwrap_err()
                .contains("弱公钥")
        );
        assert!(PublicKey::from_base64("not base64!").is_err());
    }
}
