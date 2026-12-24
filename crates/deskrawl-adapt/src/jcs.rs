//! RFC 8785 JSON 规范化（JCS）：对象键按 UTF-16 码元排序，字符串按 ECMAScript
//! `JSON.stringify` 转义，数值按 ECMAScript `Number::toString` 输出，不含任何空白。

use serde_json::{Number, Value};

// I-JSON（RFC 7493）只保证 ±(2^53 − 1) 以内的整数能被双精度精确表示。
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// 返回 `value` 的 JCS 规范化字节。超出 ±(2^53 − 1) 的整数无法精确表示，返回错误。
pub fn canonicalize(value: &Value) -> Result<Vec<u8>, String> {
    let mut out = String::new();
    write_value(value, &mut out)?;
    Ok(out.into_bytes())
}

fn write_value(value: &Value, out: &mut String) -> Result<(), String> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => write_number(number, out)?,
        Value::String(text) => write_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_value(item, out)?;
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
            out.push('{');
            for (i, (key, item)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_string(key, out);
                out.push(':');
                write_value(item, out)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

fn write_number(number: &Number, out: &mut String) -> Result<(), String> {
    if let Some(n) = number.as_u64() {
        if n > MAX_SAFE_INTEGER {
            return Err(format!("整数 {n} 超出双精度可精确表示的范围"));
        }
        out.push_str(&n.to_string());
    } else if let Some(n) = number.as_i64() {
        if n.unsigned_abs() > MAX_SAFE_INTEGER {
            return Err(format!("整数 {n} 超出双精度可精确表示的范围"));
        }
        out.push_str(&n.to_string());
    } else {
        match number.as_f64() {
            Some(f) if f.is_finite() => out.push_str(&format_number(f)),
            _ => return Err("数值不是有限的双精度数".to_owned()),
        }
    }
    Ok(())
}

/// 按 ECMAScript `Number::toString`（ECMA-262 第 6.1.6.1.20 节）格式化有限双精度数。
pub fn format_number(value: f64) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    if value < 0.0 {
        return format!("-{}", format_number(-value));
    }
    // Rust 的 `{:e}` 输出能往返的最短十进制有效数字，与 ECMAScript 对 k 的要求一致。
    let scientific = format!("{value:e}");
    let Some((mantissa, exponent)) = scientific.split_once('e') else {
        return scientific;
    };
    let Ok(exponent) = exponent.parse::<i32>() else {
        return scientific;
    };
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let k = digits.len() as i32;
    let n = exponent + 1;
    if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        let (int, frac) = digits.split_at(n as usize);
        format!("{int}.{frac}")
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let e = n - 1;
        let sign = if e >= 0 { '+' } else { '-' };
        let mantissa = if k == 1 {
            digits
        } else {
            let (first, rest) = digits.split_at(1);
            format!("{first}.{rest}")
        };
        format!("{mantissa}e{sign}{}", e.abs())
    }
}

fn write_string(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::parse_strict;

    fn jcs(text: &str) -> String {
        String::from_utf8(canonicalize(&parse_strict(text.as_bytes()).unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn rfc8785_section_3_2_2_example() {
        let input = r#"{
  "numbers": [333333333.33333329, 1E30, 4.50, 2e-3, 0.000000000000000000000000001],
  "string": "\u20ac$\u000F\u000aA'\u0042\u0022\u005c\\\"\/",
  "literals": [null, true, false]
}"#;
        assert_eq!(
            jcs(input),
            r#"{"literals":[null,true,false],"numbers":[333333333.3333333,1e+30,4.5,0.002,1e-27],"string":"€$\u000f\nA'B\"\\\\\"/"}"#
        );
    }

    #[test]
    fn sorts_keys_by_utf16_code_units() {
        let input = r#"{"\u20ac":"Euro Sign","\r":"Carriage Return","\ufb33":"Hebrew Letter Dalet With Dagesh","1":"One","\ud83d\ude00":"Emoji: Grinning Face","\u0080":"Control","\u00f6":"Latin Small Letter O With Diaeresis"}"#;
        let expected = "{\"\\r\":\"Carriage Return\",\"1\":\"One\",\"\u{80}\":\"Control\",\"ö\":\"Latin Small Letter O With Diaeresis\",\"€\":\"Euro Sign\",\"😀\":\"Emoji: Grinning Face\",\"\u{fb33}\":\"Hebrew Letter Dalet With Dagesh\"}";
        assert_eq!(jcs(input), expected);
    }

    #[test]
    fn formats_numbers_like_ecmascript() {
        let cases: [(u64, &str); 16] = [
            (0x0000000000000000, "0"),
            (0x8000000000000000, "0"),
            (0x0000000000000001, "5e-324"),
            (0x8000000000000001, "-5e-324"),
            (0x7fefffffffffffff, "1.7976931348623157e+308"),
            (0xffefffffffffffff, "-1.7976931348623157e+308"),
            (0x4340000000000000, "9007199254740992"),
            (0xc340000000000000, "-9007199254740992"),
            (0x4430000000000000, "295147905179352830000"),
            (0x44b52d02c7e14af5, "9.999999999999997e+22"),
            (0x44b52d02c7e14af6, "1e+23"),
            (0x444b1ae4d6e2ef50, "1e+21"),
            (0x444b1ae4d6e2ef4f, "999999999999999900000"),
            (0x3eb0c6f7a0b5ed8d, "0.000001"),
            (0x3eb0c6f7a0b5ed8c, "9.999999999999997e-7"),
            (0x41b3de4355555555, "333333333.3333333"),
        ];
        for (bits, expected) in cases {
            assert_eq!(format_number(f64::from_bits(bits)), expected, "{bits:016x}");
        }
        assert_eq!(format_number(1e-7), "1e-7");
        assert_eq!(format_number(0.5), "0.5");
        assert_eq!(format_number(1.05), "1.05");
        assert_eq!(format_number(-12.0), "-12");
    }

    #[test]
    fn integers_and_escapes() {
        assert_eq!(
            jcs("[0, -0, 1.0, 9007199254740991, -9007199254740991]"),
            "[0,0,1,9007199254740991,-9007199254740991]"
        );
        assert!(canonicalize(&serde_json::json!(9_007_199_254_740_992u64)).is_err());
        assert!(canonicalize(&serde_json::json!(-9_007_199_254_740_992i64)).is_err());
        assert_eq!(
            jcs(r#""\u0001\u001f\b\f\t\u2028<>&""#),
            "\"\\u0001\\u001f\\b\\f\\t\u{2028}<>&\""
        );
        assert_eq!(jcs(r#"{ "b" : [ ], "a" : { } }"#), r#"{"a":{},"b":[]}"#);
    }
}
