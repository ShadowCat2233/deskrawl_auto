use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};

const MILLIS_PER_DAY: i64 = 86_400_000;

/// UTC 时间点，精度为毫秒，内部存储自 Unix 纪元起的毫秒数。
///
/// 序列化为 RFC 3339 文本 `YYYY-MM-DDTHH:MM:SS.mmmZ`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UtcTime {
    millis: i64,
}

struct Civil {
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    milli: u32,
}

impl UtcTime {
    /// 由自 Unix 纪元起的毫秒数构造。
    pub const fn from_unix_millis(millis: i64) -> Self {
        Self { millis }
    }

    /// 自 Unix 纪元起的毫秒数。
    pub const fn unix_millis(self) -> i64 {
        self.millis
    }

    /// 由 UTC 日历字段构造；年份限定 0–9999，字段越界时返回 `None`。
    pub fn from_ymd_hms_milli(
        year: i32,
        month: u32,
        day: u32,
        hour: u32,
        minute: u32,
        second: u32,
        milli: u32,
    ) -> Option<Self> {
        if !(0..=9999).contains(&year)
            || !(1..=12).contains(&month)
            || day == 0
            || day > days_in_month(i64::from(year), month)
            || hour > 23
            || minute > 59
            || second > 59
            || milli > 999
        {
            return None;
        }
        let days = days_from_civil(i64::from(year), month, day);
        let millis = days * MILLIS_PER_DAY
            + i64::from(hour) * 3_600_000
            + i64::from(minute) * 60_000
            + i64::from(second) * 1_000
            + i64::from(milli);
        Some(Self { millis })
    }

    /// 当前系统时间。
    pub fn now() -> Self {
        let millis = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(after) => i64::try_from(after.as_millis()).unwrap_or(i64::MAX),
            Err(before) => {
                i64::try_from(before.duration().as_millis()).map_or(i64::MIN, |value| -value)
            }
        };
        Self { millis }
    }

    /// 格式化为 `YYYY-MM-DDTHH:MM:SS.mmmZ`。
    pub fn to_rfc3339(self) -> String {
        let c = self.civil();
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            c.year, c.month, c.day, c.hour, c.minute, c.second, c.milli
        )
    }

    /// 解析 [`UtcTime::to_rfc3339`] 产生的格式；只接受该固定格式。
    pub fn parse_rfc3339(text: &str) -> Option<Self> {
        let b = text.as_bytes();
        if b.len() != 24
            || b[4] != b'-'
            || b[7] != b'-'
            || b[10] != b'T'
            || b[13] != b':'
            || b[16] != b':'
            || b[19] != b'.'
            || b[23] != b'Z'
        {
            return None;
        }
        Self::from_ymd_hms_milli(
            i32::try_from(digits(&b[0..4])?).ok()?,
            digits(&b[5..7])?,
            digits(&b[8..10])?,
            digits(&b[11..13])?,
            digits(&b[14..16])?,
            digits(&b[17..19])?,
            digits(&b[20..23])?,
        )
    }

    /// 格式化为备份文件名使用的 `YYYYMMDDTHHMMSSZ`（截断到秒）。
    pub(crate) fn to_compact(self) -> String {
        let c = self.civil();
        format!(
            "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
            c.year, c.month, c.day, c.hour, c.minute, c.second
        )
    }

    /// 解析 `YYYYMMDDTHHMMSSZ`。
    pub(crate) fn parse_compact(text: &str) -> Option<Self> {
        let b = text.as_bytes();
        if b.len() != 16 || b[8] != b'T' || b[15] != b'Z' {
            return None;
        }
        Self::from_ymd_hms_milli(
            i32::try_from(digits(&b[0..4])?).ok()?,
            digits(&b[4..6])?,
            digits(&b[6..8])?,
            digits(&b[9..11])?,
            digits(&b[11..13])?,
            digits(&b[13..15])?,
            0,
        )
    }

    /// 格式化为回执 ID 使用的 `YYYYMMDDTHHMMSSmmmZ`。
    pub(crate) fn to_compact_millis(self) -> String {
        let c = self.civil();
        format!(
            "{:04}{:02}{:02}T{:02}{:02}{:02}{:03}Z",
            c.year, c.month, c.day, c.hour, c.minute, c.second, c.milli
        )
    }

    /// 解析 `YYYYMMDDTHHMMSSmmmZ`。
    pub(crate) fn parse_compact_millis(text: &str) -> Option<Self> {
        let b = text.as_bytes();
        if b.len() != 19 || b[8] != b'T' || b[18] != b'Z' {
            return None;
        }
        Self::from_ymd_hms_milli(
            i32::try_from(digits(&b[0..4])?).ok()?,
            digits(&b[4..6])?,
            digits(&b[6..8])?,
            digits(&b[9..11])?,
            digits(&b[11..13])?,
            digits(&b[13..15])?,
            digits(&b[15..18])?,
        )
    }

    /// 格式化为日志文件名使用的 `YYYYMMDD`。
    pub(crate) fn to_compact_date(self) -> String {
        let c = self.civil();
        format!("{:04}{:02}{:02}", c.year, c.month, c.day)
    }

    fn civil(self) -> Civil {
        let days = self.millis.div_euclid(MILLIS_PER_DAY);
        let in_day = self.millis.rem_euclid(MILLIS_PER_DAY);
        let (year, month, day) = civil_from_days(days);
        Civil {
            year,
            month,
            day,
            hour: (in_day / 3_600_000) as u32,
            minute: (in_day / 60_000 % 60) as u32,
            second: (in_day / 1_000 % 60) as u32,
            milli: (in_day % 1_000) as u32,
        }
    }
}

impl fmt::Display for UtcTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_rfc3339())
    }
}

impl Serialize for UtcTime {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_rfc3339())
    }
}

impl<'de> Deserialize<'de> for UtcTime {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct UtcTimeVisitor;

        impl Visitor<'_> for UtcTimeVisitor {
            type Value = UtcTime;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("YYYY-MM-DDTHH:MM:SS.mmmZ 格式的 UTC 时间")
            }

            fn visit_str<E: de::Error>(self, text: &str) -> Result<UtcTime, E> {
                UtcTime::parse_rfc3339(text)
                    .ok_or_else(|| E::invalid_value(de::Unexpected::Str(text), &self))
            }
        }

        deserializer.deserialize_str(UtcTimeVisitor)
    }
}

/// 时间来源；测试可注入固定时钟以获得确定的文件名与时间戳。
pub trait Clock: Send + Sync {
    /// 当前 UTC 时间。
    fn now(&self) -> UtcTime;
}

/// 读取操作系统时间的默认时钟。
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> UtcTime {
        UtcTime::now()
    }
}

fn digits(bytes: &[u8]) -> Option<u32> {
    bytes.iter().try_fold(0u32, |acc, &b| {
        b.is_ascii_digit().then(|| acc * 10 + u32::from(b - b'0'))
    })
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if is_leap(year) => 29,
        _ => 28,
    }
}

// 公历日期与“自 1970-01-01 起天数”的互换，采用公开的 days_from_civil / civil_from_days 算法
// （以 0000-03-01 为纪元起点，400 年周期 146097 天）。
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let month = i64::from(month);
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_formats_as_rfc3339() {
        assert_eq!(
            UtcTime::from_unix_millis(0).to_rfc3339(),
            "1970-01-01T00:00:00.000Z"
        );
    }

    #[test]
    fn known_instant_round_trips() {
        let t = UtcTime::from_ymd_hms_milli(2026, 12, 24, 6, 30, 0, 123).unwrap();
        assert_eq!(t.to_rfc3339(), "2026-12-24T06:30:00.123Z");
        assert_eq!(t.to_compact(), "20261224T063000Z");
        assert_eq!(t.to_compact_date(), "20261224");
        assert_eq!(t.to_compact_millis(), "20261224T063000123Z");
        assert_eq!(
            UtcTime::parse_compact_millis("20261224T063000123Z"),
            Some(t)
        );
        assert!(UtcTime::parse_compact_millis("20261224T063000Z").is_none());
        assert_eq!(UtcTime::parse_rfc3339("2026-12-24T06:30:00.123Z"), Some(t));
        assert_eq!(
            UtcTime::parse_compact("20261224T063000Z"),
            UtcTime::from_ymd_hms_milli(2026, 12, 24, 6, 30, 0, 0)
        );
    }

    #[test]
    fn leap_days_and_negative_times() {
        let leap = UtcTime::from_ymd_hms_milli(2024, 2, 29, 23, 59, 59, 999).unwrap();
        assert_eq!(leap.to_rfc3339(), "2024-02-29T23:59:59.999Z");
        assert!(UtcTime::from_ymd_hms_milli(2023, 2, 29, 0, 0, 0, 0).is_none());
        assert!(UtcTime::from_ymd_hms_milli(1900, 2, 29, 0, 0, 0, 0).is_none());
        assert!(UtcTime::from_ymd_hms_milli(2000, 2, 29, 0, 0, 0, 0).is_some());
        assert_eq!(
            UtcTime::from_unix_millis(-1).to_rfc3339(),
            "1969-12-31T23:59:59.999Z"
        );
    }

    #[test]
    fn civil_conversion_is_consistent_over_many_days() {
        for days in -800_000..800_000 {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
    }

    #[test]
    fn parse_rejects_other_formats() {
        for text in [
            "2026-12-24T06:30:00Z",
            "2026-12-24T06:30:00.123+00:00",
            "2026-12-24 06:30:00.123Z",
            "2026-13-24T06:30:00.123Z",
            "2026-12-24T24:30:00.123Z",
            "2026-12-24T06:30:00.12aZ",
            "",
        ] {
            assert!(UtcTime::parse_rfc3339(text).is_none(), "{text}");
        }
        assert!(UtcTime::parse_compact("20261224T063000").is_none());
        assert!(UtcTime::parse_compact("20261232T063000Z").is_none());
    }

    #[test]
    fn serde_uses_rfc3339_text() {
        let t = UtcTime::from_unix_millis(1_798_093_800_123);
        let json = serde_json::to_string(&t).unwrap();
        assert_eq!(json, "\"2026-12-24T06:30:00.123Z\"");
        assert_eq!(serde_json::from_str::<UtcTime>(&json).unwrap(), t);
        assert!(serde_json::from_str::<UtcTime>("\"yesterday\"").is_err());
    }
}
