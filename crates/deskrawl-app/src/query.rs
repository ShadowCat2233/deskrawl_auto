//! `GET /api/v1/logs` 的查询串解析。

use deskrawl_store::{LogQuery, MAX_QUERY_LIMIT, UtcTime};

use crate::error::AppError;

/// 未指定 `limit` 时返回的条数。
pub const DEFAULT_LOG_LIMIT: usize = 50;

/// 解码 `application/x-www-form-urlencoded` 的一个分量（`+` 为空格）。
pub fn decode_component(text: &str) -> Result<String, AppError> {
    let invalid = || AppError::InvalidRequest("查询串的百分号编码无效".to_owned());
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        match byte {
            b'+' => out.push(b' '),
            b'%' => {
                let hex = bytes.get(i + 1..i + 3).ok_or_else(invalid)?;
                let hex = std::str::from_utf8(hex).map_err(|_| invalid())?;
                out.push(u8::from_str_radix(hex, 16).map_err(|_| invalid())?);
                i += 2;
            }
            other => out.push(other),
        }
        i += 1;
    }
    String::from_utf8(out).map_err(|_| AppError::InvalidRequest("查询串不是 UTF-8".to_owned()))
}

/// 解析 `category`、`query`、`before`、`limit`；空值视为未给出，未知参数拒绝。
pub fn parse_log_query(raw: Option<&str>) -> Result<LogQuery, AppError> {
    let mut query = LogQuery::latest(DEFAULT_LOG_LIMIT);
    for pair in raw.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = decode_component(key)?;
        let value = decode_component(value)?;
        if value.is_empty() {
            continue;
        }
        match key.as_str() {
            "category" => query.category = Some(value),
            "query" => query.text = Some(value),
            "before" => {
                query.before = Some(UtcTime::parse_rfc3339(&value).ok_or_else(|| {
                    AppError::InvalidRequest(
                        "before 应为日志条目 ts 的格式 YYYY-MM-DDTHH:MM:SS.mmmZ".to_owned(),
                    )
                })?);
            }
            "limit" => {
                query.limit = value
                    .parse()
                    .ok()
                    .filter(|n| (1..=MAX_QUERY_LIMIT).contains(n))
                    .ok_or_else(|| {
                        AppError::InvalidRequest(format!("limit 应为 1–{MAX_QUERY_LIMIT} 的整数"))
                    })?;
            }
            other => {
                return Err(AppError::InvalidRequest(format!("未知查询参数 {other}")));
            }
        }
    }
    Ok(query)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_components() {
        assert_eq!(decode_component("a+b%E8%A7%84").unwrap(), "a b规");
        assert!(decode_component("%zz").is_err());
        assert!(decode_component("%e").is_err());
        assert!(decode_component("%ff").is_err());
    }

    #[test]
    fn parses_all_parameters() {
        let query = parse_log_query(Some(
            "category=rules&query=%E4%BF%9D%E5%AD%98&before=2026-12-24T00%3A00%3A00.000Z&limit=10",
        ))
        .unwrap();
        assert_eq!(query.category.as_deref(), Some("rules"));
        assert_eq!(query.text.as_deref(), Some("保存"));
        assert!(query.before.is_some());
        assert_eq!(query.limit, 10);
        assert_eq!(parse_log_query(None).unwrap().limit, DEFAULT_LOG_LIMIT);
        assert_eq!(parse_log_query(Some("category=")).unwrap().category, None);
    }

    #[test]
    fn rejects_bad_parameters() {
        for bad in [
            "limit=0",
            "limit=501",
            "limit=x",
            "before=yesterday",
            "before=2026-12-24T00:00:00Z",
            "page=2",
        ] {
            assert!(parse_log_query(Some(bad)).is_err(), "{bad}");
        }
    }
}
