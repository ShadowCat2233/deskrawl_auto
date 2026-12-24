//! 信任库（`docs/gap-spec.md` 第 5 节）。
//!
//! 文件格式与 `docs/store-spec.md` 的 `Trust` 文档一致：顶层整数 `schema = 1`，加若干
//! `[[keys]]`。读取时缺少 `schema` 视为 1（兼容第 5 节示例），写出时总是带上。

use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::container::is_valid_key_id;
use crate::error::{AdaptError, io_error};
use crate::signature::PublicKey;
use crate::time::{now_rfc3339, validate_rfc3339_utc};

/// 信任库文档当前的 schema。
pub const TRUST_SCHEMA: i64 = 1;

const MAX_LABEL_CHARS: usize = 200;
const MAX_TRUST_FILE_BYTES: u64 = 1024 * 1024;

/// 内置默认信任项的描述。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinKey {
    /// 签名者 ID。
    pub id: &'static str,
    /// 说明。
    pub label: &'static str,
    /// 32 字节公钥的标准 base64。
    pub public_key: &'static str,
}

/// 内置默认信任项（D-014）。项目适配包公钥由维护者离线保管私钥（D-017）。只在信任库文件
/// 不存在时作为默认内容，用户删除后不会自动恢复。
pub const BUILTIN_TRUSTED_KEYS: &[BuiltinKey] = &[BuiltinKey {
    id: "deskrawl-auto-project",
    label: "deskrawl_auto 项目适配包签名",
    public_key: "Nl4UUPZySbRWgmnlytQ2Gl7DwhiXrvgLccrg5klBYmg=",
}];

/// 信任库中的一把公钥。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustedKey {
    /// 签名者 ID，与签名文件的 `key_id` 对应。
    pub id: String,
    /// 说明。
    pub label: String,
    /// 32 字节公钥的标准 base64。
    pub public_key: String,
    /// 加入时间（RFC 3339 UTC）。
    pub added_at: String,
}

impl TrustedKey {
    /// 构造并校验一项。
    pub fn new(
        id: &str,
        label: &str,
        public_key: &str,
        added_at: &str,
    ) -> Result<Self, AdaptError> {
        let key = Self {
            id: id.to_owned(),
            label: label.to_owned(),
            public_key: public_key.to_owned(),
            added_at: added_at.to_owned(),
        };
        key.validate()?;
        Ok(key)
    }

    fn validate(&self) -> Result<(), AdaptError> {
        let invalid = |reason: String| AdaptError::Trust { reason };
        if !is_valid_key_id(&self.id) {
            return Err(invalid(format!(
                "id {:?} 不符合 ^[a-z0-9][a-z0-9_-]{{0,63}}$",
                self.id
            )));
        }
        if self.label.chars().count() > MAX_LABEL_CHARS || self.label.chars().any(char::is_control)
        {
            return Err(invalid(format!(
                "{} 的 label 必须不超过 {MAX_LABEL_CHARS} 个字符且不含控制字符",
                self.id
            )));
        }
        PublicKey::from_base64(&self.public_key)
            .map_err(|e| invalid(format!("{} 的 public_key {e}", self.id)))?;
        validate_rfc3339_utc(&self.added_at)
            .map_err(|e| invalid(format!("{} 的 added_at：{e}", self.id)))
    }

    /// 解析后的公钥。
    pub fn key(&self) -> Result<PublicKey, AdaptError> {
        PublicKey::from_base64(&self.public_key).map_err(|e| AdaptError::Trust {
            reason: format!("{} 的 public_key {e}", self.id),
        })
    }
}

/// 信任库文件的序列化形式，可直接交给 `deskrawl-store` 的 `Trust` 文档保存。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustDocument {
    /// 文档 schema，当前为 1。
    #[serde(default = "default_schema")]
    pub schema: i64,
    /// 全部公钥。
    #[serde(default)]
    pub keys: Vec<TrustedKey>,
}

fn default_schema() -> i64 {
    TRUST_SCHEMA
}

/// 已校验的信任库：`id` 与公钥均不重复。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustStore {
    keys: Vec<TrustedKey>,
}

impl TrustStore {
    /// 空信任库。
    pub fn empty() -> Self {
        Self::default()
    }

    /// 信任库文件不存在时使用的默认内容：[`BUILTIN_TRUSTED_KEYS`]，加入时间为 `added_at`。
    pub fn builtin(added_at: &str) -> Result<Self, AdaptError> {
        let mut store = Self::empty();
        for builtin in BUILTIN_TRUSTED_KEYS {
            store.add(TrustedKey::new(
                builtin.id,
                builtin.label,
                builtin.public_key,
                added_at,
            )?)?;
        }
        Ok(store)
    }

    /// 由文档构造并校验。
    pub fn from_document(document: TrustDocument) -> Result<Self, AdaptError> {
        if document.schema != TRUST_SCHEMA {
            return Err(AdaptError::Trust {
                reason: format!(
                    "schema {} 不受支持（当前为 {TRUST_SCHEMA}）",
                    document.schema
                ),
            });
        }
        let mut store = Self::empty();
        for key in document.keys {
            store.add(key)?;
        }
        Ok(store)
    }

    /// 文档形式（`schema` 为当前版本）。
    pub fn to_document(&self) -> TrustDocument {
        TrustDocument {
            schema: TRUST_SCHEMA,
            keys: self.keys.clone(),
        }
    }

    /// 解析 TOML 文本（忽略开头的 UTF-8 BOM）。错误信息不回显文件内容。
    pub fn from_toml(text: &str) -> Result<Self, AdaptError> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let document: TrustDocument = toml::from_str(text).map_err(|e| AdaptError::Trust {
            reason: format!("TOML 格式或字段不符合要求：{}", e.message()),
        })?;
        Self::from_document(document)
    }

    /// 序列化为 TOML 文本（末尾换行）。
    pub fn to_toml(&self) -> Result<String, AdaptError> {
        let mut text = toml::to_string(&self.to_document()).map_err(|e| AdaptError::Trust {
            reason: e.to_string(),
        })?;
        if !text.ends_with('\n') {
            text.push('\n');
        }
        Ok(text)
    }

    /// 读取信任库文件；文件不存在时返回 [`TrustStore::builtin`]。
    pub fn load(path: &Path) -> Result<Self, AdaptError> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Self::builtin(&now_rfc3339()),
            Err(e) => return Err(io_error(path)(e)),
        };
        let mut bytes = Vec::new();
        file.take(MAX_TRUST_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(io_error(path))?;
        if bytes.len() as u64 > MAX_TRUST_FILE_BYTES {
            return Err(AdaptError::Trust {
                reason: format!("{} 超过 {MAX_TRUST_FILE_BYTES} 字节", path.display()),
            });
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| AdaptError::Trust {
            reason: format!("{} 不是 UTF-8 文本", path.display()),
        })?;
        Self::from_toml(text)
    }

    /// 全部公钥。
    pub fn keys(&self) -> &[TrustedKey] {
        &self.keys
    }

    /// 按 `id` 查找。
    pub fn get(&self, id: &str) -> Option<&TrustedKey> {
        self.keys.iter().find(|k| k.id == id)
    }

    /// 加入一把公钥。`id` 或公钥与已有项重复时报错。
    pub fn add(&mut self, key: TrustedKey) -> Result<(), AdaptError> {
        key.validate()?;
        if self.get(&key.id).is_some() {
            return Err(AdaptError::Trust {
                reason: format!("id {} 已在信任库中", key.id),
            });
        }
        let public = key.key()?;
        for existing in &self.keys {
            if existing.key()? == public {
                return Err(AdaptError::Trust {
                    reason: format!("该公钥已以 id {} 在信任库中", existing.id),
                });
            }
        }
        self.keys.push(key);
        Ok(())
    }

    /// 按 `id` 删除并返回被删除的项。
    pub fn remove(&mut self, id: &str) -> Result<TrustedKey, AdaptError> {
        let index = self
            .keys
            .iter()
            .position(|k| k.id == id)
            .ok_or_else(|| AdaptError::Trust {
                reason: format!("信任库中没有 id {id}"),
            })?;
        Ok(self.keys.remove(index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signature::SecretKey;

    fn key(id: &str) -> TrustedKey {
        let public = SecretKey::generate().unwrap().public_key().to_base64();
        TrustedKey::new(id, "测试", &public, "2026-12-24T00:00:00Z").unwrap()
    }

    #[test]
    fn builtin_list_contains_project_key() {
        assert_eq!(BUILTIN_TRUSTED_KEYS.len(), 1);
        let store = TrustStore::builtin("2026-12-24T00:00:00Z").unwrap();
        assert_eq!(store.keys().len(), 1);
        assert_eq!(store.keys()[0].id, "deskrawl-auto-project");
        let missing = std::env::temp_dir().join("deskrawl-adapt-no-such-trust.toml");
        assert_eq!(TrustStore::load(&missing).unwrap().keys().len(), 1);
    }

    #[test]
    fn toml_round_trip_add_remove() {
        let mut store = TrustStore::empty();
        let alice = key("alice");
        store.add(alice.clone()).unwrap();
        store.add(key("bob")).unwrap();
        let text = store.to_toml().unwrap();
        assert!(text.starts_with("schema = 1\n"), "{text}");
        assert!(text.contains("[[keys]]"));
        let back = TrustStore::from_toml(&text).unwrap();
        assert_eq!(back, store);
        assert!(matches!(
            store.add(key("alice")),
            Err(AdaptError::Trust { .. })
        ));
        let mut duplicate = alice.clone();
        duplicate.id = "carol".to_owned();
        assert!(
            store
                .add(duplicate)
                .unwrap_err()
                .to_string()
                .contains("alice")
        );
        assert_eq!(store.remove("alice").unwrap(), alice);
        assert!(store.remove("alice").is_err());
        assert_eq!(store.keys().len(), 1);
    }

    #[test]
    fn accepts_spec_example_without_schema_and_rejects_bad_files() {
        let public = SecretKey::generate().unwrap().public_key().to_base64();
        let example = format!(
            "[[keys]]\nid = \"alice\"\nlabel = \"Alice 的社区包签名密钥\"\npublic_key = \"{public}\"\nadded_at = \"2026-12-24T00:00:00Z\"\n"
        );
        let store = TrustStore::from_toml(&format!("\u{feff}{example}")).unwrap();
        assert_eq!(
            store.get("alice").unwrap().key().unwrap().to_base64(),
            public
        );
        for bad in [
            format!("schema = 2\n{example}"),
            format!("{example}extra = 1\n"),
            example.replace("alice", "Alice"),
            example.replace(&public, "AAAA"),
            example.replace("2026-12-24T00:00:00Z", "yesterday"),
            format!("{example}{example}"),
            "keys = = 1".to_owned(),
        ] {
            assert!(TrustStore::from_toml(&bad).is_err(), "{bad}");
        }
    }
}
