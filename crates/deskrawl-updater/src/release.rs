//! 发布签名（`docs/app-spec.md` 第 4 节）：`SHA256SUMS.sig` 是对 `deskrawl-release/v1\n` 加
//! `SHA256SUMS` 原始字节的 Ed25519 签名，内容为 64 字节签名的标准 base64，单行。
//!
//! 更新器与 `deskrawl-adapt release-sign` / `release-verify` 共用本模块。

use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

/// 发布签名的域前缀。与适配包签名的前缀（`deskrawl-gap/v1\n`）不同，两种签名不能互相冒充。
pub const RELEASE_SIGNING_DOMAIN: &[u8] = b"deskrawl-release/v1\n";
/// 内置发布公钥的 ID（`SECURITY.md`）。
pub const RELEASE_KEY_ID: &str = "deskrawl-auto-release";
/// 内置发布公钥的标准 base64（`SECURITY.md`）。
pub const RELEASE_PUBLIC_KEY: &str = "0r6NZ9uK6IQGj7HeiMgK9XdNe6LUEUNACBNueBrUkkM=";
/// 内置发布公钥的原始字节，与 [`RELEASE_PUBLIC_KEY`] 相同（由测试核对）。
pub const RELEASE_PUBLIC_KEY_BYTES: [u8; 32] = [
    0xd2, 0xbe, 0x8d, 0x67, 0xdb, 0x8a, 0xe8, 0x84, 0x06, 0x8f, 0xb1, 0xde, 0x88, 0xc8, 0x0a, 0xf5,
    0x77, 0x4d, 0x7b, 0xa2, 0xd4, 0x11, 0x43, 0x40, 0x08, 0x13, 0x6e, 0x78, 0x1a, 0xd4, 0x92, 0x43,
];

const SIGNATURE_LEN: usize = 64;

/// 发布签名的消息：域前缀后接文件原始字节。
pub fn release_message(file: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(RELEASE_SIGNING_DOMAIN.len() + file.len());
    message.extend_from_slice(RELEASE_SIGNING_DOMAIN);
    message.extend_from_slice(file);
    message
}

/// 解析发布签名文件：64 字节签名的标准 base64（带填充、规范编码），单行，可带一个行尾换行。
pub fn parse_release_signature(text: &str) -> Result<Signature, String> {
    let line = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    if line.contains(['\r', '\n']) {
        return Err("必须只有一行".to_owned());
    }
    let raw = STANDARD
        .decode(line)
        .map_err(|_| "不是标准 base64（带填充）".to_owned())?;
    let bytes: [u8; SIGNATURE_LEN] = raw
        .as_slice()
        .try_into()
        .map_err(|_| format!("解码后为 {} 字节，应为 {SIGNATURE_LEN} 字节", raw.len()))?;
    if STANDARD.encode(bytes) != line {
        return Err("不是规范的 base64 编码".to_owned());
    }
    Ok(Signature::from_bytes(&bytes))
}

/// 为发布文件的原始字节签名，返回签名文件内容（标准 base64 加换行）。
pub fn sign_release(key: &SigningKey, file: &[u8]) -> String {
    let signature = key.sign(&release_message(file));
    format!("{}\n", STANDARD.encode(signature.to_bytes()))
}

/// 用于验证发布签名的公钥。
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ReleaseKey(VerifyingKey);

impl ReleaseKey {
    /// 内置的发布公钥 `deskrawl-auto-release`。
    pub fn builtin() -> Result<Self, String> {
        Self::from_bytes(&RELEASE_PUBLIC_KEY_BYTES)
    }

    /// 由 32 字节公钥构造；拒绝无效点与小阶（弱）公钥。
    pub fn from_bytes(bytes: &[u8; 32]) -> Result<Self, String> {
        let key =
            VerifyingKey::from_bytes(bytes).map_err(|_| "不是有效的 Ed25519 公钥".to_owned())?;
        if key.is_weak() {
            return Err("是小阶的弱公钥，拒绝使用".to_owned());
        }
        Ok(Self(key))
    }

    /// 公钥的标准 base64。
    pub fn to_base64(&self) -> String {
        STANDARD.encode(self.0.as_bytes())
    }

    /// 用严格验证（拒绝可延展签名）检查对文件原始字节的发布签名。
    pub fn verify(&self, file: &[u8], signature: &Signature) -> bool {
        self.0
            .verify_strict(&release_message(file), signature)
            .is_ok()
    }

    /// 解析签名文件内容并验证；失败时给出中文原因。
    pub fn verify_file(&self, file: &[u8], signature_file: &[u8]) -> Result<(), String> {
        let text = std::str::from_utf8(signature_file)
            .map_err(|_| "签名文件不是 UTF-8 文本".to_owned())?;
        let signature =
            parse_release_signature(text).map_err(|e| format!("签名文件格式无效：{e}"))?;
        if self.verify(file, &signature) {
            Ok(())
        } else {
            Err("签名与文件或公钥不符".to_owned())
        }
    }
}

impl fmt::Debug for ReleaseKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ReleaseKey({})", self.to_base64())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signing_key(byte: u8) -> SigningKey {
        SigningKey::from_bytes(&[byte; 32])
    }

    fn release_key(key: &SigningKey) -> ReleaseKey {
        ReleaseKey::from_bytes(key.verifying_key().as_bytes()).unwrap()
    }

    #[test]
    fn builtin_key_matches_security_md() {
        let key = ReleaseKey::builtin().unwrap();
        assert_eq!(key.to_base64(), RELEASE_PUBLIC_KEY);
        assert_eq!(
            STANDARD.encode(RELEASE_PUBLIC_KEY_BYTES),
            RELEASE_PUBLIC_KEY
        );
    }

    #[test]
    fn release_signatures_round_trip_and_are_domain_separated() {
        let key = signing_key(7);
        let public = release_key(&key);
        let file = b"0123  deskrawl_auto-0.1.0-windows-x64.zip\n";
        let text = sign_release(&key, file);
        assert_eq!(text.lines().count(), 1);
        assert!(text.ends_with('\n'));
        let signature = parse_release_signature(&text).unwrap();
        assert!(public.verify(file, &signature));
        assert!(public.verify(file, &parse_release_signature(text.trim_end()).unwrap()));
        assert!(public.verify_file(file, text.as_bytes()).is_ok());
        assert!(!public.verify(b"tampered", &signature));
        assert!(!release_key(&signing_key(8)).verify(file, &signature));

        let mut gap_message = b"deskrawl-gap/v1\n".to_vec();
        gap_message.extend_from_slice(file);
        assert!(
            !public.verify(file, &key.sign(&gap_message)),
            "适配包签名不能当作发布签名"
        );
        assert!(
            !public.verify(file, &key.sign(file)),
            "缺少域前缀的签名必须失败"
        );

        assert!(parse_release_signature(&format!("{text}\n")).is_err());
        assert!(parse_release_signature("").is_err());
        assert!(parse_release_signature(&STANDARD.encode([0u8; 63])).is_err());
        let unpadded = text.trim_end().trim_end_matches('=').to_owned();
        assert!(parse_release_signature(&unpadded).is_err());
        assert!(public.verify_file(file, b"\xff").is_err());
    }

    #[test]
    fn weak_keys_are_rejected() {
        let mut identity = [0u8; 32];
        identity[0] = 1;
        assert!(
            ReleaseKey::from_bytes(&identity)
                .unwrap_err()
                .contains("弱公钥")
        );
    }
}
