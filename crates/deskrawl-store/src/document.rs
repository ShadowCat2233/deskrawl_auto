use std::fmt;
use std::path::PathBuf;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::StoreError;

/// 允许读写的固定文档。API 不接受任意文件名或路径。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DocumentKind {
    /// `config/settings.json`
    Settings,
    /// `config/rules.json`
    Rules,
    /// `config/managed.json`
    Managed,
    /// `config/trust.toml`
    Trust,
    /// `config/affix-combos.json`
    AffixCombos,
}

/// 文档的文件格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentFormat {
    /// JSON，顶层为对象。
    Json,
    /// TOML。
    Toml,
}

impl DocumentKind {
    /// 全部文档。
    pub const ALL: [Self; 5] = [
        Self::Settings,
        Self::Rules,
        Self::Managed,
        Self::Trust,
        Self::AffixCombos,
    ];

    /// 枚举名的小写形式，也是备份子目录名。
    pub const fn name(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Rules => "rules",
            Self::Managed => "managed",
            Self::Trust => "trust",
            Self::AffixCombos => "affix_combos",
        }
    }

    /// 文件格式。
    pub const fn format(self) -> DocumentFormat {
        match self {
            Self::Trust => DocumentFormat::Toml,
            Self::Settings | Self::Rules | Self::Managed | Self::AffixCombos => {
                DocumentFormat::Json
            }
        }
    }

    /// 扩展名（不含点）。
    pub const fn extension(self) -> &'static str {
        match self.format() {
            DocumentFormat::Json => "json",
            DocumentFormat::Toml => "toml",
        }
    }

    /// 文件名，例如 `settings.json`。
    pub const fn file_name(self) -> &'static str {
        match self {
            Self::Settings => "settings.json",
            Self::Rules => "rules.json",
            Self::Managed => "managed.json",
            Self::Trust => "trust.toml",
            Self::AffixCombos => "affix-combos.json",
        }
    }

    /// 相对数据目录根的路径，例如 `config\settings.json`。
    pub fn relative_path(self) -> PathBuf {
        PathBuf::from("config").join(self.file_name())
    }

    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Settings => 0,
            Self::Rules => 1,
            Self::Managed => 2,
            Self::Trust => 3,
            Self::AffixCombos => 4,
        }
    }
}

impl fmt::Display for DocumentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.file_name())
    }
}

/// 文档内容：JSON 文档为 [`serde_json::Value`]，TOML 文档为 [`toml::Table`]。
#[derive(Debug, Clone, PartialEq)]
pub enum DocumentValue {
    /// JSON 文档内容。
    Json(serde_json::Value),
    /// TOML 文档内容。
    Toml(toml::Table),
}

impl DocumentValue {
    /// 内容的格式。
    pub fn format(&self) -> DocumentFormat {
        match self {
            Self::Json(_) => DocumentFormat::Json,
            Self::Toml(_) => DocumentFormat::Toml,
        }
    }

    /// 顶层 `schema` 字段；缺失、不是整数或小于 1 时返回 `None`。
    pub fn schema(&self) -> Option<u64> {
        self.read_schema().ok()
    }

    /// 设置顶层 `schema` 字段；JSON 顶层不是对象时不做任何改动。
    pub fn set_schema(&mut self, schema: u32) {
        match self {
            Self::Json(serde_json::Value::Object(map)) => {
                map.insert("schema".to_owned(), serde_json::Value::from(schema));
            }
            Self::Json(_) => {}
            Self::Toml(table) => {
                table.insert("schema".to_owned(), toml::Value::Integer(i64::from(schema)));
            }
        }
    }

    /// 把可序列化的值转换为指定文档格式的内容。
    pub fn from_serialize<T: Serialize + ?Sized>(
        kind: DocumentKind,
        value: &T,
    ) -> Result<Self, StoreError> {
        let serialize_error = |reason: String| StoreError::Serialize { kind, reason };
        match kind.format() {
            DocumentFormat::Json => serde_json::to_value(value)
                .map(Self::Json)
                .map_err(|e| serialize_error(e.to_string())),
            DocumentFormat::Toml => toml::Table::try_from(value)
                .map(Self::Toml)
                .map_err(|e| serialize_error(e.to_string())),
        }
    }

    /// 把内容反序列化为具体类型。
    pub fn deserialize<T: DeserializeOwned>(&self, kind: DocumentKind) -> Result<T, StoreError> {
        let invalid = |reason: String| StoreError::InvalidDocument { kind, reason };
        match self {
            Self::Json(value) => {
                T::deserialize(value).map_err(|e| invalid(format!("字段不符合要求：{e}")))
            }
            Self::Toml(table) => table
                .clone()
                .try_into()
                .map_err(|e: toml::de::Error| invalid(format!("字段不符合要求：{}", e.message()))),
        }
    }

    pub(crate) fn read_schema(&self) -> Result<u64, &'static str> {
        match self {
            Self::Json(serde_json::Value::Object(map)) => match map.get("schema") {
                None => Err("缺少 schema 字段"),
                Some(value) => value
                    .as_u64()
                    .filter(|&n| n >= 1)
                    .ok_or("schema 不是正整数"),
            },
            Self::Json(_) => Err("顶层不是 JSON 对象"),
            Self::Toml(table) => match table.get("schema") {
                None => Err("缺少 schema 键"),
                Some(toml::Value::Integer(n)) => u64::try_from(*n)
                    .ok()
                    .filter(|&n| n >= 1)
                    .ok_or("schema 不是正整数"),
                Some(_) => Err("schema 不是正整数"),
            },
        }
    }
}

/// 按 3.1 规则解析文档字节，返回内容与 `schema`；失败原因不含文件内容。
pub(crate) fn parse(kind: DocumentKind, bytes: &[u8]) -> Result<(DocumentValue, u64), String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|e| format!("不是有效的 UTF-8（第 {} 字节附近）", e.valid_up_to()))?;
    // 记事本等编辑器可能写入 UTF-8 BOM，解析时忽略，不改动文件。
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let value = match kind.format() {
        DocumentFormat::Json => serde_json::from_str::<serde_json::Value>(text)
            .map(DocumentValue::Json)
            .map_err(|e| format!("JSON 语法错误（第 {} 行第 {} 列）", e.line(), e.column()))?,
        DocumentFormat::Toml => toml::from_str::<toml::Table>(text)
            .map(DocumentValue::Toml)
            .map_err(|e| toml_reason(text, &e))?,
    };
    let schema = value.read_schema()?;
    Ok((value, schema))
}

/// 序列化为 UTF-8 字节：JSON 两空格缩进，统一以换行结尾。
pub(crate) fn serialize(kind: DocumentKind, value: &DocumentValue) -> Result<Vec<u8>, StoreError> {
    let serialize_error = |reason: String| StoreError::Serialize { kind, reason };
    let mut bytes = match value {
        DocumentValue::Json(json) => {
            serde_json::to_vec_pretty(json).map_err(|e| serialize_error(e.to_string()))?
        }
        DocumentValue::Toml(table) => toml::to_string(table)
            .map_err(|e| serialize_error(e.to_string()))?
            .into_bytes(),
    };
    if bytes.last() != Some(&b'\n') {
        bytes.push(b'\n');
    }
    Ok(bytes)
}

// toml 的 Display 会附带出错行原文，这里只报告行列，避免在错误信息中泄露文件内容。
fn toml_reason(text: &str, error: &toml::de::Error) -> String {
    match error.span().and_then(|span| text.get(..span.start)) {
        Some(before) => {
            let line = before.matches('\n').count() + 1;
            let column = before.rsplit('\n').next().map_or(0, |s| s.chars().count()) + 1;
            format!("TOML 语法错误（第 {line} 行第 {column} 列）")
        }
        None => "TOML 语法错误".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_map_to_fixed_files() {
        let files: Vec<_> = DocumentKind::ALL.iter().map(|k| k.file_name()).collect();
        assert_eq!(
            files,
            [
                "settings.json",
                "rules.json",
                "managed.json",
                "trust.toml",
                "affix-combos.json"
            ]
        );
        assert_eq!(DocumentKind::Rules.name(), "rules");
        assert_eq!(
            DocumentKind::Trust.relative_path(),
            PathBuf::from("config\\trust.toml")
        );
        for (i, kind) in DocumentKind::ALL.iter().enumerate() {
            assert_eq!(kind.index(), i);
        }
    }

    #[test]
    fn json_requires_object_with_positive_integer_schema() {
        let kind = DocumentKind::Settings;
        assert_eq!(parse(kind, br#"{"schema":1}"#).unwrap().1, 1);
        assert_eq!(
            parse(kind, "\u{feff}{\"schema\":2}".as_bytes()).unwrap().1,
            2
        );
        for bad in [
            &b"[1]"[..],
            br#"{"a":1}"#,
            br#"{"schema":"1"}"#,
            br#"{"schema":1.0}"#,
            br#"{"schema":0}"#,
            br#"{"schema":-1}"#,
            b"{",
            b"\xff\xfe",
        ] {
            assert!(parse(kind, bad).is_err());
        }
    }

    #[test]
    fn toml_requires_integer_schema() {
        let kind = DocumentKind::Trust;
        assert_eq!(parse(kind, b"schema = 1\n").unwrap().1, 1);
        assert!(parse(kind, b"schema = \"1\"\n").is_err());
        assert!(parse(kind, b"keys = []\n").is_err());
    }

    #[test]
    fn parse_errors_do_not_echo_content() {
        let reason = parse(DocumentKind::Trust, b"schema = 1\nsecret_value = = 3\n").unwrap_err();
        assert!(reason.starts_with("TOML 语法错误（第 2 行"), "{reason}");
        assert!(!reason.contains("secret_value"));
        let reason = parse(
            DocumentKind::Rules,
            br#"{"schema": 1, "secret_value": nope}"#,
        )
        .unwrap_err();
        assert!(!reason.contains("secret_value") && !reason.contains("nope"));
    }

    #[test]
    fn json_serializes_with_two_space_indent_and_newline() {
        let value = DocumentValue::Json(serde_json::json!({"schema": 1, "a": [1]}));
        let text = String::from_utf8(serialize(DocumentKind::Settings, &value).unwrap()).unwrap();
        assert_eq!(text, "{\n  \"a\": [\n    1\n  ],\n  \"schema\": 1\n}\n");
    }

    #[test]
    fn toml_round_trips() {
        let source = "schema = 1\n\n[[keys]]\nname = \"社区\"\nkey = \"abc\"\n";
        let (value, _) = parse(DocumentKind::Trust, source.as_bytes()).unwrap();
        let bytes = serialize(DocumentKind::Trust, &value).unwrap();
        let (again, _) = parse(DocumentKind::Trust, &bytes).unwrap();
        assert_eq!(value, again);
        assert!(bytes.ends_with(b"\n"));
    }

    #[test]
    fn set_schema_and_typed_conversion() {
        #[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
        struct Trust {
            schema: u32,
            keys: Vec<String>,
        }
        let typed = Trust {
            schema: 1,
            keys: vec!["k".to_owned()],
        };
        let mut value = DocumentValue::from_serialize(DocumentKind::Trust, &typed).unwrap();
        assert_eq!(value.schema(), Some(1));
        value.set_schema(2);
        assert_eq!(value.schema(), Some(2));
        let back: Trust = value.deserialize(DocumentKind::Trust).unwrap();
        assert_eq!(back.schema, 2);

        let mut json = DocumentValue::Json(serde_json::json!([]));
        json.set_schema(3);
        assert_eq!(json, DocumentValue::Json(serde_json::json!([])));
    }
}
