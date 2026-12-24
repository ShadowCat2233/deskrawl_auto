//! `docs/store-spec.md` 第 6 节：JSONL 操作日志的写入格式、脱敏、按天分文件与查询。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::Arc;
use std::thread;

use deskrawl_store::{
    ActionLog, DataDir, LogLevel, LogQuery, LogRecord, MAX_MESSAGE_CHARS, StoreError, UtcTime,
};
use serde_json::{Value, json};
use support::{ManualClock, TempDir, file_names};

struct Fixture {
    tmp: TempDir,
    clock: Arc<ManualClock>,
    log: ActionLog,
}

fn fixture() -> Fixture {
    let tmp = TempDir::new();
    let dir = DataDir::resolve_from(Some(tmp.path()), None).unwrap();
    let clock = Arc::new(ManualClock::at("2026-12-24T06:30:00.123Z"));
    let log = ActionLog::with_clock(&dir, clock.clone());
    Fixture { tmp, clock, log }
}

impl Fixture {
    fn logs(&self) -> std::path::PathBuf {
        self.tmp.path().join("logs")
    }

    fn info(&self, category: &str, event: &str, message: &str) {
        self.log
            .append(LogRecord::new(LogLevel::Info, category, event, message))
            .unwrap();
    }
}

fn ts(text: &str) -> UtcTime {
    UtcTime::parse_rfc3339(text).unwrap()
}

#[test]
fn appended_line_matches_documented_format() {
    let f = fixture();
    f.log
        .append(
            LogRecord::new(LogLevel::Info, "rules", "rule_saved", "保存规则。")
                .field("rule_id", "r-1"),
        )
        .unwrap();
    assert_eq!(file_names(&f.logs()), ["actions-20261224.jsonl"]);
    let text = fs::read_to_string(f.logs().join("actions-20261224.jsonl")).unwrap();
    assert_eq!(
        text,
        "{\"ts\":\"2026-12-24T06:30:00.123Z\",\"level\":\"info\",\"category\":\"rules\",\
         \"event\":\"rule_saved\",\"message\":\"保存规则。\",\"fields\":{\"rule_id\":\"r-1\"}}\n"
    );
}

#[test]
fn files_are_split_by_utc_day() {
    let f = fixture();
    f.clock.set("2026-12-24T23:59:59.999Z");
    f.info("app", "a", "第一天");
    f.clock.advance_millis(1);
    f.info("app", "b", "第二天");
    f.clock.set("2027-01-01T00:00:00.000Z");
    f.info("app", "c", "新年");
    assert_eq!(
        file_names(&f.logs()),
        [
            "actions-20261224.jsonl",
            "actions-20261225.jsonl",
            "actions-20270101.jsonl"
        ]
    );
    assert_eq!(
        f.log.file_path(ts("2026-12-25T08:00:00.000Z")),
        f.logs().join("actions-20261225.jsonl")
    );
}

#[test]
fn levels_serialize_lowercase() {
    let f = fixture();
    for level in [
        LogLevel::Debug,
        LogLevel::Info,
        LogLevel::Warn,
        LogLevel::Error,
    ] {
        f.log
            .append(LogRecord::new(level, "app", "level_test", "x"))
            .unwrap();
    }
    let text = fs::read_to_string(f.logs().join("actions-20261224.jsonl")).unwrap();
    let levels: Vec<String> = text
        .lines()
        .map(|l| {
            serde_json::from_str::<Value>(l).unwrap()["level"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(levels, ["debug", "info", "warn", "error"]);
}

#[test]
fn sensitive_fields_are_redacted_recursively() {
    let f = fixture();
    let entry = f
        .log
        .append(
            LogRecord::new(LogLevel::Warn, "steam", "login", "登录")
                .field("user", "alice")
                .field("Session_Cookie", "abc")
                .field(
                    "request",
                    json!({"headers": {"Authorization": "Bearer x", "accept": "json"},
                           "items": [{"api_token": 1}]}),
                ),
        )
        .unwrap();
    let expected = json!({
        "user": "alice",
        "Session_Cookie": "***",
        "request": {"headers": {"Authorization": "***", "accept": "json"},
                    "items": [{"api_token": "***"}]},
    });
    assert_eq!(Value::Object(entry.fields.clone()), expected);
    let text = fs::read_to_string(f.logs().join("actions-20261224.jsonl")).unwrap();
    assert!(!text.contains("abc") && !text.contains("Bearer"));
    let stored: Value = serde_json::from_str(text.trim_end()).unwrap();
    assert_eq!(stored["fields"], expected);
}

#[test]
fn long_message_is_truncated() {
    let f = fixture();
    let entry = f
        .log
        .append(LogRecord::new(
            LogLevel::Info,
            "app",
            "long",
            "长".repeat(2500),
        ))
        .unwrap();
    assert_eq!(entry.message.chars().count(), MAX_MESSAGE_CHARS);
}

#[test]
fn invalid_category_or_event_is_rejected() {
    let f = fixture();
    for (category, event) in [
        ("Rules", "ok"),
        ("rules", "Bad-Event"),
        ("", "ok"),
        ("ok", ""),
    ] {
        let err = f
            .log
            .append(LogRecord::new(LogLevel::Info, category, event, "x"))
            .unwrap_err();
        assert!(matches!(err, StoreError::InvalidLogRecord { .. }), "{err}");
    }
    assert!(file_names(&f.logs()).is_empty());
}

#[test]
fn query_returns_newest_first_across_files() {
    let f = fixture();
    f.clock.set("2026-12-23T10:00:00.000Z");
    f.info("rules", "e1", "一");
    f.clock.set("2026-12-24T09:00:00.000Z");
    f.info("rules", "e2", "二");
    f.clock.set("2026-12-24T08:00:00.000Z");
    f.info("rules", "e3", "时钟回拨");
    f.clock.set("2026-12-25T00:00:00.000Z");
    f.info("rules", "e4", "四");

    let result = f.log.query(&LogQuery::latest(10)).unwrap();
    let events: Vec<_> = result.entries.iter().map(|e| e.event.as_str()).collect();
    assert_eq!(events, ["e4", "e2", "e3", "e1"]);
    assert_eq!(result.skipped_lines, 0);
}

#[test]
fn query_filters_by_category_text_and_before() {
    let f = fixture();
    f.info("rules", "rule_saved", "保存规则 Alpha");
    f.clock.advance_millis(10);
    f.info("steam", "price", "查询价格 alpha");
    f.clock.advance_millis(10);
    f.info("rules", "rule_deleted", "删除规则 Beta");
    f.clock.advance_millis(10);
    f.info("rules", "rule_saved", "保存规则 ALPHA 2");

    let by_category = f
        .log
        .query(&LogQuery {
            category: Some("rules".to_owned()),
            ..LogQuery::latest(10)
        })
        .unwrap();
    assert_eq!(by_category.entries.len(), 3);
    assert!(by_category.entries.iter().all(|e| e.category == "rules"));

    let by_text = f
        .log
        .query(&LogQuery {
            text: Some("AlPhA".to_owned()),
            ..LogQuery::latest(10)
        })
        .unwrap();
    let messages: Vec<_> = by_text.entries.iter().map(|e| e.message.as_str()).collect();
    assert_eq!(
        messages,
        ["保存规则 ALPHA 2", "查询价格 alpha", "保存规则 Alpha"]
    );

    let combined = f
        .log
        .query(&LogQuery {
            category: Some("rules".to_owned()),
            text: Some("alpha".to_owned()),
            before: Some(ts("2026-12-24T06:30:00.153Z")),
            limit: 10,
        })
        .unwrap();
    let messages: Vec<_> = combined
        .entries
        .iter()
        .map(|e| e.message.as_str())
        .collect();
    assert_eq!(messages, ["保存规则 Alpha"]);

    // 上界不含：恰好等于某条时间戳时不返回该条。
    let exclusive = f
        .log
        .query(&LogQuery {
            before: Some(ts("2026-12-24T06:30:00.133Z")),
            ..LogQuery::latest(10)
        })
        .unwrap();
    let events: Vec<_> = exclusive
        .entries
        .iter()
        .map(|e| e.message.as_str())
        .collect();
    assert_eq!(events, ["保存规则 Alpha"]);

    let before_any = f
        .log
        .query(&LogQuery {
            before: Some(ts("2026-12-01T00:00:00.000Z")),
            ..LogQuery::latest(10)
        })
        .unwrap();
    assert!(before_any.entries.is_empty());
}

#[test]
fn query_limit_bounds() {
    let f = fixture();
    for i in 0..600 {
        f.clock.advance_millis(1);
        f.info("app", "tick", &format!("第 {i} 条"));
    }
    for bad in [0, 501] {
        let err = f.log.query(&LogQuery::latest(bad)).unwrap_err();
        assert!(matches!(err, StoreError::InvalidLogQuery { .. }), "{err}");
    }
    let one = f.log.query(&LogQuery::latest(1)).unwrap();
    assert_eq!(one.entries.len(), 1);
    assert_eq!(one.entries[0].message, "第 599 条");
    let max = f.log.query(&LogQuery::latest(500)).unwrap();
    assert_eq!(max.entries.len(), 500);
    assert_eq!(max.entries[499].message, "第 100 条");
}

#[test]
fn corrupt_lines_are_skipped_and_counted() {
    let f = fixture();
    f.info("app", "good_one", "一");
    let path = f.logs().join("actions-20261224.jsonl");
    let mut file = OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(b"not json\n").unwrap();
    file.write_all(b"{\"ts\":\"yesterday\",\"level\":\"info\",\"category\":\"app\",\"event\":\"x\",\"message\":\"m\"}\n").unwrap();
    file.write_all(b"{\"ts\":\"2026-12-24T06:30:00.200Z\",\"level\":\"loud\",\"category\":\"app\",\"event\":\"x\",\"message\":\"m\"}\n").unwrap();
    file.write_all(b"\xff\xfe\n\n").unwrap();
    file.write_all(b"{\"ts\":\"2026-12-24T06:30:00.300Z\",\"level\":\"info\",\"category\":\"app\",\"event\":\"x\",\"message\":\"m\",\"fields\":{}}\r\n").unwrap();
    file.write_all(b"{\"truncated\":").unwrap();
    drop(file);
    fs::write(f.logs().join("unrelated.txt"), b"ignored").unwrap();
    fs::write(f.logs().join("actions-2026122x.jsonl"), b"ignored").unwrap();

    let result = f.log.query(&LogQuery::latest(10)).unwrap();
    assert_eq!(result.skipped_lines, 5);
    let events: Vec<_> = result.entries.iter().map(|e| e.event.as_str()).collect();
    assert_eq!(events, ["x", "good_one"]);
}

#[test]
fn empty_log_directory_returns_nothing() {
    let f = fixture();
    let result = f.log.query(&LogQuery::latest(5)).unwrap();
    assert!(result.entries.is_empty());
    assert_eq!(result.skipped_lines, 0);
}

#[test]
fn concurrent_appends_do_not_interleave() {
    let f = fixture();
    let dir = DataDir::resolve_from(Some(f.tmp.path()), None).unwrap();
    let padding = "填充".repeat(900);
    let handles: Vec<_> = (0..8)
        .map(|t| {
            // 每个线程使用独立实例，验证进程级串行而非实例级。
            let log = ActionLog::with_clock(&dir, f.clock.clone());
            let padding = padding.clone();
            thread::spawn(move || {
                for i in 0..50 {
                    log.append(
                        LogRecord::new(LogLevel::Debug, "stress", "append", padding.as_str())
                            .field("thread", t)
                            .field("i", i),
                    )
                    .unwrap();
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    let text = fs::read_to_string(f.logs().join("actions-20261224.jsonl")).unwrap();
    assert!(text.ends_with('\n'));
    let mut seen = HashSet::new();
    for line in text.lines() {
        let value: Value = serde_json::from_str(line).unwrap();
        assert_eq!(value["message"], Value::from(padding.as_str()));
        let key = (
            value["fields"]["thread"].as_u64().unwrap(),
            value["fields"]["i"].as_u64().unwrap(),
        );
        assert!(seen.insert(key));
    }
    assert_eq!(seen.len(), 400);
    let result = f.log.query(&LogQuery::latest(500)).unwrap();
    assert_eq!(result.entries.len(), 400);
    assert_eq!(result.skipped_lines, 0);
}
