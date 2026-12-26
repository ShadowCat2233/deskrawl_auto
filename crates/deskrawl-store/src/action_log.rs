use std::cmp::Reverse;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::data_dir::DataDir;
use crate::error::{StoreError, io_error};
use crate::time::{Clock, SystemClock, UtcTime};

/// `message` 允许的最大字符数，超出部分截断。
pub const MAX_MESSAGE_CHARS: usize = 2000;

/// [`LogQuery::limit`] 的上限。
pub const MAX_QUERY_LIMIT: usize = 500;

/// 脱敏后替换敏感字段值的字符串。
pub const REDACTED: &str = "***";

const SENSITIVE_KEYS: [&str; 11] = [
    "token",
    "cookie",
    "password",
    "secret",
    "session",
    "credential",
    "authorization",
    "steamloginsecure",
    "sessionid",
    "steamid",
    "steam_id",
];

const FILE_PREFIX: &str = "actions-";
const FILE_SUFFIX: &str = ".jsonl";

// 同进程内所有 ActionLog 实例共用，保证每条记录的追加互不交错。
static APPEND_LOCK: Mutex<()> = Mutex::new(());

/// 日志级别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    /// 调试。
    Debug,
    /// 信息。
    Info,
    /// 警告。
    Warn,
    /// 错误。
    Error,
}

/// 待写入的日志记录；时间戳由 [`ActionLog`] 的时钟生成。
#[derive(Debug, Clone, PartialEq)]
pub struct LogRecord {
    /// 级别。
    pub level: LogLevel,
    /// 分类，须匹配 `^[a-z][a-z0-9_]{0,31}$`。
    pub category: String,
    /// 事件名，须匹配 `^[a-z][a-z0-9_]{0,63}$`。
    pub event: String,
    /// 面向用户的说明，超过 [`MAX_MESSAGE_CHARS`] 个字符时截断。
    pub message: String,
    /// 附加字段；写入前递归脱敏。
    pub fields: Map<String, Value>,
}

impl LogRecord {
    /// 构造不带附加字段的记录。
    pub fn new(
        level: LogLevel,
        category: impl Into<String>,
        event: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            level,
            category: category.into(),
            event: event.into(),
            message: message.into(),
            fields: Map::new(),
        }
    }

    /// 添加一个附加字段。
    #[must_use]
    pub fn field(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        self.fields.insert(key.into(), value.into());
        self
    }
}

/// 日志文件中的一行。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogEntry {
    /// 时间戳（UTC，毫秒精度）。
    pub ts: UtcTime,
    /// 级别。
    pub level: LogLevel,
    /// 分类。
    pub category: String,
    /// 事件名。
    pub event: String,
    /// 说明。
    pub message: String,
    /// 附加字段（已脱敏）。
    #[serde(default)]
    pub fields: Map<String, Value>,
}

/// 日志查询条件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogQuery {
    /// 只返回该分类。
    pub category: Option<String>,
    /// 对 `message` 做不区分大小写的子串匹配。
    pub text: Option<String>,
    /// 时间上界（不含）。
    pub before: Option<UtcTime>,
    /// 最多返回条数，1 到 [`MAX_QUERY_LIMIT`]。
    pub limit: usize,
}

impl LogQuery {
    /// 无过滤条件、返回最近 `limit` 条的查询。
    pub fn latest(limit: usize) -> Self {
        Self {
            category: None,
            text: None,
            before: None,
            limit,
        }
    }
}

/// 日志查询结果。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LogQueryResult {
    /// 匹配的记录，新到旧。
    pub entries: Vec<LogEntry>,
    /// 读取过程中跳过的损坏行数（只统计实际读过的文件）。
    pub skipped_lines: usize,
}

/// `logs/actions-<YYYYMMDD>.jsonl` 操作日志。按天分文件，不自动删除旧文件。
pub struct ActionLog {
    dir: PathBuf,
    clock: Arc<dyn Clock>,
}

impl ActionLog {
    /// 使用系统时钟。
    pub fn new(data_dir: &DataDir) -> Self {
        Self::with_clock(data_dir, Arc::new(SystemClock))
    }

    /// 使用指定时钟。
    pub fn with_clock(data_dir: &DataDir, clock: Arc<dyn Clock>) -> Self {
        Self {
            dir: data_dir.logs_dir(),
            clock,
        }
    }

    /// 某 UTC 日期对应的日志文件路径。
    pub fn file_path(&self, day: UtcTime) -> PathBuf {
        self.dir.join(format!(
            "{FILE_PREFIX}{}{FILE_SUFFIX}",
            day.to_compact_date()
        ))
    }

    /// 校验、截断、脱敏后以一次 `write_all` 追加一行，返回实际写入的记录。
    pub fn append(&self, record: LogRecord) -> Result<LogEntry, StoreError> {
        if !is_identifier(&record.category, 32) {
            return Err(StoreError::InvalidLogRecord {
                reason: "category 须为小写字母开头、仅含小写字母数字下划线、最长 32 个字符"
                    .to_owned(),
            });
        }
        if !is_identifier(&record.event, 64) {
            return Err(StoreError::InvalidLogRecord {
                reason: "event 须为小写字母开头、仅含小写字母数字下划线、最长 64 个字符".to_owned(),
            });
        }
        let mut fields = record.fields;
        redact_map(&mut fields);
        let message = truncate_chars(record.message, MAX_MESSAGE_CHARS);

        let _guard = APPEND_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = LogEntry {
            ts: self.clock.now(),
            level: record.level,
            category: record.category,
            event: record.event,
            message,
            fields,
        };
        let mut line = serde_json::to_vec(&entry).map_err(|e| StoreError::InvalidLogRecord {
            reason: e.to_string(),
        })?;
        line.push(b'\n');

        let path = self.file_path(entry.ts);
        fs::create_dir_all(&self.dir).map_err(io_error(&self.dir))?;
        let mut file = OpenOptions::new()
            .append(true)
            .create(true)
            .open(&path)
            .map_err(io_error(&path))?;
        file.write_all(&line).map_err(io_error(&path))?;
        Ok(entry)
    }

    /// 按时间新到旧查询。损坏的行跳过并计数，不报错。
    pub fn query(&self, query: &LogQuery) -> Result<LogQueryResult, StoreError> {
        if !(1..=MAX_QUERY_LIMIT).contains(&query.limit) {
            return Err(StoreError::InvalidLogQuery {
                reason: format!("limit 必须在 1 到 {MAX_QUERY_LIMIT} 之间"),
            });
        }
        let text = query.text.as_deref().map(str::to_lowercase);
        let before_day = query.before.map(UtcTime::to_compact_date);
        let mut result = LogQueryResult::default();
        for day in self.days_newest_first()? {
            // 文件中的记录都不早于当天 00:00，整天晚于上界的文件可直接跳过。
            if before_day.as_ref().is_some_and(|before| day > *before) {
                continue;
            }
            let path = self.dir.join(format!("{FILE_PREFIX}{day}{FILE_SUFFIX}"));
            let bytes = match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(io_error(&path)(e)),
            };
            let mut matched = Vec::new();
            for (index, raw) in bytes.split(|&b| b == b'\n').enumerate() {
                let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
                if raw.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                let Ok(entry) = serde_json::from_slice::<LogEntry>(raw) else {
                    result.skipped_lines += 1;
                    continue;
                };
                if matches(&entry, query, text.as_deref()) {
                    matched.push((index, entry));
                }
            }
            matched.sort_by(|(ai, a), (bi, b)| b.ts.cmp(&a.ts).then(bi.cmp(ai)));
            result.entries.extend(matched.into_iter().map(|(_, e)| e));
            if result.entries.len() >= query.limit {
                break;
            }
        }
        // 文件内时间戳与文件名日期不一致（例如被手动编辑）时，整体再排一次保证顺序。
        result.entries.sort_by_key(|entry| Reverse(entry.ts));
        result.entries.truncate(query.limit);
        Ok(result)
    }

    fn days_newest_first(&self) -> Result<Vec<String>, StoreError> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(io_error(&self.dir)(e)),
        };
        let mut days = Vec::new();
        for entry in entries {
            let entry = entry.map_err(io_error(&self.dir))?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let Some(day) = name
                .strip_prefix(FILE_PREFIX)
                .and_then(|rest| rest.strip_suffix(FILE_SUFFIX))
            else {
                continue;
            };
            if UtcTime::parse_compact(&format!("{day}T000000Z")).is_some() {
                days.push(day.to_owned());
            }
        }
        days.sort_unstable_by(|a, b| b.cmp(a));
        Ok(days)
    }
}

fn matches(entry: &LogEntry, query: &LogQuery, text: Option<&str>) -> bool {
    query
        .category
        .as_ref()
        .is_none_or(|category| entry.category == *category)
        && query.before.is_none_or(|before| entry.ts < before)
        && text.is_none_or(|text| entry.message.to_lowercase().contains(text))
}

fn is_identifier(value: &str, max_len: usize) -> bool {
    let bytes = value.as_bytes();
    match bytes.split_first() {
        Some((first, rest)) => {
            first.is_ascii_lowercase()
                && bytes.len() <= max_len
                && rest
                    .iter()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
        }
        None => false,
    }
}

fn truncate_chars(text: String, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((cut, _)) => text[..cut].to_owned(),
        None => text,
    }
}

fn is_sensitive(key: &str) -> bool {
    let key = key.to_lowercase();
    SENSITIVE_KEYS.iter().any(|word| key.contains(word))
}

fn redact_map(map: &mut Map<String, Value>) {
    for (key, value) in map.iter_mut() {
        if is_sensitive(key) {
            *value = Value::String(REDACTED.to_owned());
        } else {
            redact_value(value);
        }
    }
}

fn redact_value(value: &mut Value) {
    match value {
        Value::Object(map) => redact_map(map),
        Value::Array(items) => items.iter_mut().for_each(redact_value),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn identifiers_follow_pattern() {
        assert!(is_identifier("rules", 32));
        assert!(is_identifier("a", 32));
        assert!(is_identifier("rule_saved_2", 64));
        assert!(is_identifier(&"a".repeat(32), 32));
        assert!(!is_identifier(&"a".repeat(33), 32));
        assert!(is_identifier(&"a".repeat(64), 64));
        assert!(!is_identifier(&"a".repeat(65), 64));
        for bad in [
            "", "Rules", "1rules", "_rules", "rules-x", "rules x", "规则",
        ] {
            assert!(!is_identifier(bad, 32), "{bad}");
        }
    }

    #[test]
    fn truncation_counts_characters() {
        assert_eq!(truncate_chars("规则保存".to_owned(), 2), "规则");
        assert_eq!(truncate_chars("abc".to_owned(), 3), "abc");
        assert_eq!(truncate_chars(String::new(), 0), "");
    }

    #[test]
    fn redaction_is_recursive_and_case_insensitive() {
        let mut fields = json!({
            "rule_id": "r1",
            "Access_TOKEN": "t",
            "nested": {"Cookie": {"a": 1}, "keep": 1, "list": [{"password": "p"}, "plain"]},
            "x_Authorization_y": 3,
            "SessionId": null,
            "client_secret": ["s"],
            "credentials": "c",
        });
        let Value::Object(map) = &mut fields else {
            unreachable!()
        };
        redact_map(map);
        assert_eq!(
            fields,
            json!({
                "rule_id": "r1",
                "Access_TOKEN": "***",
                "nested": {"Cookie": "***", "keep": 1, "list": [{"password": "***"}, "plain"]},
                "x_Authorization_y": "***",
                "SessionId": "***",
                "client_secret": "***",
                "credentials": "***",
            })
        );
    }

    #[test]
    fn steam_cookie_names_and_ids_are_redacted() {
        let mut fields = json!({
            "steamLoginSecure": "x",
            "sessionid": "y",
            "SteamID": "z",
            "steam_id": "w",
            "steam_id_masked": "w",
            "app_id": 1,
        });
        let Value::Object(map) = &mut fields else {
            unreachable!()
        };
        redact_map(map);
        assert_eq!(
            fields,
            json!({
                "steamLoginSecure": "***",
                "sessionid": "***",
                "SteamID": "***",
                "steam_id": "***",
                "steam_id_masked": "***",
                "app_id": 1,
            })
        );
    }
}
