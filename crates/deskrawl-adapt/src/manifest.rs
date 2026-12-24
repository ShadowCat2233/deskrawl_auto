//! `manifest.json`（`docs/gap-spec.md` 第 3 节）。

use std::collections::BTreeMap;

use deskrawl_game::install::{GAME_ASSEMBLY, GLOBAL_METADATA};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::container::{DATA_ENTRIES, MAX_ENTRY_BYTES, PackageFiles, REQUIRED_DATA};
use crate::jcs;
use crate::json::parse_strict;
use crate::time::validate_rfc3339_utc;
use crate::version::Version;

/// 当前唯一支持的 manifest `schema`。
pub const SCHEMA: u64 = 1;
/// 包内 manifest 的 `origin` 固定值。
pub const ORIGIN_SIGNED: &str = "signed";
/// `game.files` 必须恰好包含的两个键。
pub const GAME_FILE_KEYS: [&str; 2] = [GAME_ASSEMBLY, GLOBAL_METADATA];

const MAX_REVISION: u64 = 1_000_000;
const MAX_ID_LEN: usize = 80;
const MAX_BUILD_LEN: usize = 20;
const MAX_GENERATOR_FIELD: usize = 64;

/// `manifest.json` 的内容。不允许出现未列出的字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// 必须为 1。
    pub schema: u64,
    /// 包 ID。
    pub id: String,
    /// 修订号，1–1 000 000。
    pub revision: u64,
    /// 包内固定为 `"signed"`。
    pub origin: String,
    /// 游戏版本指纹。
    pub game: GameFingerprint,
    /// 适用的工具版本范围。
    pub tool: ToolRange,
    /// `data/` 条目的大小与 SHA-256。
    pub files: BTreeMap<String, FileDigest>,
    /// 生成工具。
    pub generator: Generator,
    /// 生成时间（RFC 3339 UTC）。
    pub created_at: String,
}

/// `game` 字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GameFingerprint {
    /// Steam build ID；读不到时为空字符串。
    pub build: String,
    /// 游戏文件（相对游戏目录，`/` 分隔）到 SHA-256 小写十六进制的映射。
    pub files: BTreeMap<String, String>,
}

/// `tool` 字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolRange {
    /// 最低版本（含）。
    pub min: String,
    /// 最高版本（含）；`null` 表示不限。
    pub max: Option<String>,
}

/// `files` 中的一项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileDigest {
    /// SHA-256 小写十六进制。
    pub sha256: String,
    /// 字节数。
    pub size: u64,
}

/// `generator` 字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Generator {
    /// 工具名。
    pub name: String,
    /// 工具版本。
    pub version: String,
}

/// 已通过第 2、3 节校验的 manifest，以及签名所用的 JCS 规范化字节。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedManifest {
    /// manifest 内容。
    pub manifest: Manifest,
    /// `JCS(manifest.json)`。
    pub canonical: Vec<u8>,
}

impl Manifest {
    /// 严格解析并校验 `manifest.json` 字节，同时计算 JCS 规范化字节。
    pub fn parse(bytes: &[u8]) -> Result<ParsedManifest, String> {
        let value = parse_strict(bytes)?;
        let tool_has_max = value
            .get("tool")
            .and_then(Value::as_object)
            .is_some_and(|tool| tool.contains_key("max"));
        let manifest = Self::deserialize(&value).map_err(|e| format!("字段不符合要求：{e}"))?;
        if !tool_has_max {
            return Err("tool.max 必须出现（可为 null）".to_owned());
        }
        manifest.validate()?;
        let canonical = jcs::canonicalize(&value)?;
        Ok(ParsedManifest {
            manifest,
            canonical,
        })
    }

    /// 校验第 3 节的字段约束（不含与包内条目集合的比对）。
    pub fn validate(&self) -> Result<(), String> {
        if self.schema != SCHEMA {
            return Err(format!("schema 必须为 {SCHEMA}，实际为 {}", self.schema));
        }
        if !is_valid_id(&self.id) {
            return Err(format!(
                "id {:?} 不符合 ^[a-z0-9][a-z0-9.-]{{0,79}}$",
                self.id
            ));
        }
        if !(1..=MAX_REVISION).contains(&self.revision) {
            return Err(format!("revision {} 不在 1–1000000 内", self.revision));
        }
        if self.origin != ORIGIN_SIGNED {
            return Err(format!(
                "origin 必须为 \"signed\"，实际为 {:?}",
                self.origin
            ));
        }
        self.game.validate()?;
        self.tool.validate()?;
        validate_files(&self.files)?;
        self.generator.validate()?;
        validate_rfc3339_utc(&self.created_at).map_err(|e| format!("created_at：{e}"))
    }

    /// 两空格缩进、末尾换行的 JSON，写入包目录使用。
    pub fn to_pretty_json(&self) -> Result<Vec<u8>, String> {
        let mut bytes = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        Ok(bytes)
    }
}

impl ParsedManifest {
    /// `files` 的键集合必须与包内 data 条目集合完全相同。
    pub fn check_entries(&self, files: &PackageFiles) -> Result<(), String> {
        let declared: Vec<&String> = self.manifest.files.keys().collect();
        let present: Vec<&String> = files.data.keys().collect();
        if declared != present {
            let list = |names: &[&String]| {
                names
                    .iter()
                    .map(|n| n.as_str())
                    .collect::<Vec<_>>()
                    .join("、")
            };
            return Err(format!(
                "manifest.files 的键（{}）与包内 data 条目（{}）不一致",
                list(&declared),
                list(&present)
            ));
        }
        Ok(())
    }
}

impl GameFingerprint {
    fn validate(&self) -> Result<(), String> {
        let build_ok = self.build.is_empty()
            || (self.build.len() <= MAX_BUILD_LEN
                && self.build.bytes().all(|b| b.is_ascii_digit()));
        if !build_ok {
            return Err(format!(
                "game.build {:?} 必须为 1–20 位数字或空字符串",
                self.build
            ));
        }
        let keys: Vec<&str> = self.files.keys().map(String::as_str).collect();
        let mut expected = GAME_FILE_KEYS.to_vec();
        expected.sort_unstable();
        if keys != expected {
            return Err(format!(
                "game.files 必须恰好包含 {} 两个键",
                GAME_FILE_KEYS.join("、")
            ));
        }
        for (name, hash) in &self.files {
            if !is_sha256_hex(hash) {
                return Err(format!("game.files[{name:?}] 不是 64 位小写十六进制"));
            }
        }
        Ok(())
    }
}

impl ToolRange {
    /// 解析 `min` 与 `max`。
    pub fn parse(&self) -> Result<(Version, Option<Version>), String> {
        let min = self.min.parse().map_err(|e| format!("tool.min：{e}"))?;
        let max = match &self.max {
            Some(max) => Some(max.parse().map_err(|e| format!("tool.max：{e}"))?),
            None => None,
        };
        Ok((min, max))
    }

    fn validate(&self) -> Result<(), String> {
        let (min, max) = self.parse()?;
        match max {
            Some(max) if max < min => Err(format!("tool.max {max} 小于 tool.min {min}")),
            _ => Ok(()),
        }
    }

    /// `version` 是否在范围内（两端都含）。
    pub fn contains(&self, version: Version) -> Result<bool, String> {
        let (min, max) = self.parse()?;
        Ok(version >= min && max.is_none_or(|max| version <= max))
    }
}

impl Generator {
    fn validate(&self) -> Result<(), String> {
        for (field, value) in [("name", &self.name), ("version", &self.version)] {
            let ok = !value.is_empty()
                && value.chars().count() <= MAX_GENERATOR_FIELD
                && !value.chars().any(char::is_control);
            if !ok {
                return Err(format!(
                    "generator.{field} 必须为 1–{MAX_GENERATOR_FIELD} 个非控制字符"
                ));
            }
        }
        Ok(())
    }
}

fn validate_files(files: &BTreeMap<String, FileDigest>) -> Result<(), String> {
    for (name, digest) in files {
        if !DATA_ENTRIES.contains(&name.as_str()) {
            return Err(format!("files 中的键 {name:?} 不是允许的 data 条目"));
        }
        if !is_sha256_hex(&digest.sha256) {
            return Err(format!("files[{name:?}].sha256 不是 64 位小写十六进制"));
        }
        if digest.size > MAX_ENTRY_BYTES {
            return Err(format!(
                "files[{name:?}].size 超过单条目上限 {MAX_ENTRY_BYTES}"
            ));
        }
    }
    for required in REQUIRED_DATA {
        if !files.contains_key(required) {
            return Err(format!("files 缺少 {required}"));
        }
    }
    Ok(())
}

/// `id` 是否满足 `^[a-z0-9][a-z0-9.-]{0,79}$`。
pub fn is_valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    match bytes.split_first() {
        Some((first, rest)) => {
            bytes.len() <= MAX_ID_LEN
                && (first.is_ascii_lowercase() || first.is_ascii_digit())
                && rest.iter().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'.' || *b == b'-'
                })
        }
        None => false,
    }
}

/// 是否为 64 位小写十六进制。
pub fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn sample() -> Value {
        let hash = "0".repeat(64);
        serde_json::json!({
            "schema": 1,
            "id": "deskrawl-123-abc",
            "revision": 1,
            "origin": "signed",
            "game": {
                "build": "123",
                "files": { GAME_ASSEMBLY: hash, GLOBAL_METADATA: hash }
            },
            "tool": { "min": "0.1.0", "max": null },
            "files": {
                "data/layouts.json": { "sha256": hash, "size": 1 },
                "data/statics.json": { "sha256": hash, "size": 1 },
                "data/enums.json": { "sha256": hash, "size": 1 }
            },
            "generator": { "name": "deskrawl-adapt", "version": "0.1.0" },
            "created_at": "2026-12-24T00:00:00Z"
        })
    }

    fn parse_value(value: &Value) -> Result<ParsedManifest, String> {
        Manifest::parse(&serde_json::to_vec(value).unwrap())
    }

    fn with(path: &[&str], replacement: Value) -> Value {
        let mut value = sample();
        let mut target = &mut value;
        for key in &path[..path.len() - 1] {
            target = target.get_mut(*key).unwrap();
        }
        target[path[path.len() - 1]] = replacement;
        value
    }

    #[test]
    fn accepts_sample_and_round_trips_canonical_form() {
        let parsed = parse_value(&sample()).unwrap();
        assert_eq!(parsed.manifest.tool.max, None);
        let pretty = parsed.manifest.to_pretty_json().unwrap();
        let again = Manifest::parse(&pretty).unwrap();
        assert_eq!(again.canonical, parsed.canonical);
        assert!(parsed.canonical.starts_with(b"{\"created_at\":"));
    }

    #[test]
    fn rejects_constraint_violations() {
        let cases: Vec<(&[&str], Value)> = vec![
            (&["schema"], serde_json::json!(2)),
            (&["schema"], serde_json::json!(1.0)),
            (&["id"], serde_json::json!("Upper")),
            (&["id"], serde_json::json!(".start")),
            (&["id"], serde_json::json!("a".repeat(81))),
            (&["revision"], serde_json::json!(0)),
            (&["revision"], serde_json::json!(1_000_001)),
            (&["origin"], serde_json::json!("local")),
            (&["game", "build"], serde_json::json!("12a")),
            (&["game", "build"], serde_json::json!("1".repeat(21))),
            (
                &["game", "files"],
                serde_json::json!({ GAME_ASSEMBLY: "0".repeat(64) }),
            ),
            (
                &["game", "files", GAME_ASSEMBLY],
                serde_json::json!("A".repeat(64)),
            ),
            (&["tool", "min"], serde_json::json!("1.0")),
            (&["tool", "max"], serde_json::json!("0.0.9")),
            (
                &["files", "data/extra.json"],
                serde_json::json!({ "sha256": "0".repeat(64), "size": 1 }),
            ),
            (
                &["files", "data/layouts.json", "size"],
                serde_json::json!(MAX_ENTRY_BYTES + 1),
            ),
            (
                &["files", "data/layouts.json", "sha256"],
                serde_json::json!("x"),
            ),
            (&["generator", "name"], serde_json::json!("")),
            (
                &["created_at"],
                serde_json::json!("2026-12-24T00:00:00+08:00"),
            ),
            (&["unknown"], serde_json::json!(1)),
            (&["tool", "extra"], serde_json::json!(1)),
        ];
        for (path, replacement) in cases {
            let value = with(path, replacement.clone());
            assert!(parse_value(&value).is_err(), "{path:?} = {replacement}");
        }
        let mut missing_max = sample();
        missing_max["tool"].as_object_mut().unwrap().remove("max");
        assert!(parse_value(&missing_max).unwrap_err().contains("tool.max"));
        let mut missing_enums = sample();
        missing_enums["files"]
            .as_object_mut()
            .unwrap()
            .remove("data/enums.json");
        assert!(parse_value(&missing_enums).is_err());
    }

    #[test]
    fn tool_range_contains() {
        let range = ToolRange {
            min: "0.1.0".to_owned(),
            max: Some("0.2.0".to_owned()),
        };
        assert!(range.contains("0.1.0".parse().unwrap()).unwrap());
        assert!(range.contains("0.2.0".parse().unwrap()).unwrap());
        assert!(!range.contains("0.2.1".parse().unwrap()).unwrap());
        assert!(!range.contains("0.0.9".parse().unwrap()).unwrap());
    }
}
