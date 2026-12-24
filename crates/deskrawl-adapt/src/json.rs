//! 严格 JSON 解析（`docs/gap-spec.md` 第 2 节）：UTF-8、无 BOM、对象内无重复键、无 NaN/Infinity。

use std::fmt;

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::error::Category;
use serde_json::{Map, Number, Value};

const MAX_KEY_IN_MESSAGE: usize = 64;

/// 按第 2 节规则解析 JSON。失败原因为中文，不包含文件内容（重复键除外，会截断显示键名）。
pub fn parse_strict(bytes: &[u8]) -> Result<Value, String> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Err("不得以 UTF-8 BOM 开头".to_owned());
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|e| format!("不是有效的 UTF-8（第 {} 字节附近）", e.valid_up_to()))?;
    serde_json::from_str::<Strict>(text)
        .map(|strict| strict.0)
        .map_err(|e| describe(&e))
}

fn describe(error: &serde_json::Error) -> String {
    let at = format!("第 {} 行第 {} 列", error.line(), error.column());
    match error.classify() {
        Category::Data => {
            let text = error.to_string();
            let message = text.split(" at line ").next().unwrap_or_default();
            format!("{message}（{at}）")
        }
        Category::Eof => format!("JSON 意外结束（{at}）"),
        Category::Syntax | Category::Io => {
            format!("JSON 语法错误、数值超出范围或嵌套过深（{at}）")
        }
    }
}

struct Strict(Value);

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(StrictVisitor).map(Strict)
    }
}

struct StrictVisitor;

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON 值")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Value, E> {
        Ok(Value::Number(v.into()))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Value, E> {
        Ok(Value::Number(v.into()))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Value, E> {
        Number::from_f64(v)
            .map(Value::Number)
            .ok_or_else(|| E::custom("不允许 NaN 或 Infinity"))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Value, E> {
        Ok(Value::String(v.to_owned()))
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Value, E> {
        Ok(Value::String(v))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_none<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut items = Vec::new();
        while let Some(Strict(item)) = seq.next_element()? {
            items.push(item);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut object = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if object.contains_key(&key) {
                let shown: String = key.chars().take(MAX_KEY_IN_MESSAGE).collect();
                return Err(de::Error::custom(format!("对象中有重复的键 {shown:?}")));
            }
            let Strict(value) = map.next_value()?;
            object.insert(key, value);
        }
        Ok(Value::Object(object))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_plain_json() {
        let value = parse_strict(br#" {"a": [1, -2, 3.5, true, null, "x"], "b": {}} "#).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"a": [1, -2, 3.5, true, null, "x"], "b": {}})
        );
    }

    #[test]
    fn rejects_duplicate_keys_at_any_depth() {
        let error = parse_strict(br#"{"a": 1, "a": 2}"#).unwrap_err();
        assert!(error.contains("重复的键 \"a\""), "{error}");
        assert!(error.contains("第 1 行"), "{error}");
        assert!(parse_strict(br#"{"x": [{"k": 1, "k": 1}]}"#).is_err());
        assert!(parse_strict(br#"{"a": 1, "b": {"a": 2}}"#).is_ok());
    }

    #[test]
    fn rejects_bom_invalid_utf8_and_non_finite_numbers() {
        assert!(parse_strict(b"\xEF\xBB\xBF{}").unwrap_err().contains("BOM"));
        assert!(
            parse_strict(b"{\"a\": \"\xff\"}")
                .unwrap_err()
                .contains("UTF-8")
        );
        for bad in [
            &b"NaN"[..],
            b"Infinity",
            b"-Infinity",
            b"1e400",
            b"{\"a\": 1,}",
            b"[1] x",
            b"{",
            b"",
        ] {
            assert!(
                parse_strict(bad).is_err(),
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn deep_nesting_is_an_error_not_a_crash() {
        let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        assert!(parse_strict(deep.as_bytes()).is_err());
    }
}
