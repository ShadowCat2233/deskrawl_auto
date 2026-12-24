//! RFC 3339 UTC 时间的格式化与校验。

use std::time::{SystemTime, UNIX_EPOCH};

const SECONDS_PER_DAY: u64 = 86_400;

/// 当前 UTC 时间，格式 `YYYY-MM-DDTHH:MM:SSZ`。
pub fn now_rfc3339() -> String {
    format_rfc3339(SystemTime::now())
}

/// 把时间格式化为 `YYYY-MM-DDTHH:MM:SSZ`（UTC，秒精度）。早于 1970 年的时间按 1970 年处理。
pub fn format_rfc3339(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = seconds / SECONDS_PER_DAY;
    let rest = seconds % SECONDS_PER_DAY;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// 紧凑格式 `YYYYMMDDTHHMMSSZ`，用于文件名。
pub fn compact_rfc3339(time: SystemTime) -> String {
    format_rfc3339(time).replace(['-', ':'], "")
}

// 1970-01-01 起的天数转换为公历日期（Howard Hinnant 的 civil_from_days 算法）。
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

fn is_leap(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// 校验 RFC 3339 UTC 时间：`YYYY-MM-DDTHH:MM:SS[.小数]Z`，日期与时间各字段在有效范围内。
pub fn validate_rfc3339_utc(text: &str) -> Result<(), String> {
    let invalid = || format!("{text:?} 不是 RFC 3339 UTC 时间（形如 2026-12-24T00:00:00Z）");
    let bytes = text.as_bytes();
    if bytes.len() < 20 || bytes.len() > 30 {
        return Err(invalid());
    }
    let number = |range: std::ops::Range<usize>| -> Option<u32> {
        let part = bytes.get(range)?;
        if !part.iter().all(u8::is_ascii_digit) {
            return None;
        }
        part.iter()
            .try_fold(0u32, |acc, b| Some(acc * 10 + u32::from(b - b'0')))
    };
    let separators = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')];
    if separators.iter().any(|&(i, c)| bytes.get(i) != Some(&c)) {
        return Err(invalid());
    }
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        number(0..4),
        number(5..7),
        number(8..10),
        number(11..13),
        number(14..16),
        number(17..19),
    ) else {
        return Err(invalid());
    };
    if !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return Err(invalid());
    }
    let tail = &bytes[19..];
    let fraction_ok = match tail {
        [b'Z'] => true,
        [b'.', digits @ .., b'Z'] => {
            (1..=9).contains(&digits.len()) && digits.iter().all(u8::is_ascii_digit)
        }
        _ => false,
    };
    if fraction_ok { Ok(()) } else { Err(invalid()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn formats_known_instants() {
        assert_eq!(format_rfc3339(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        let t = UNIX_EPOCH + Duration::from_secs(1_798_070_400 + 3_661);
        assert_eq!(format_rfc3339(t), "2026-12-24T01:01:01Z");
        assert_eq!(compact_rfc3339(t), "20261224T010101Z");
        let leap = UNIX_EPOCH + Duration::from_secs(951_782_400);
        assert_eq!(format_rfc3339(leap), "2000-02-29T00:00:00Z");
        assert!(validate_rfc3339_utc(&now_rfc3339()).is_ok());
    }

    #[test]
    fn validates_utc_timestamps() {
        for ok in [
            "2026-12-24T00:00:00Z",
            "2024-02-29T23:59:60Z",
            "2026-12-24T00:00:00.123456789Z",
        ] {
            assert!(validate_rfc3339_utc(ok).is_ok(), "{ok}");
        }
        for bad in [
            "2026-12-24 00:00:00Z",
            "2026-12-24T00:00:00",
            "2026-12-24T00:00:00+00:00",
            "2026-12-24t00:00:00z",
            "2023-02-29T00:00:00Z",
            "2026-13-01T00:00:00Z",
            "2026-12-24T24:00:00Z",
            "2026-12-24T00:00:00.Z",
            "2026-12-24T00:00:00.1234567890Z",
            "２026-12-24T00:00:00Z",
            "",
        ] {
            assert!(validate_rfc3339_utc(bad).is_err(), "{bad}");
        }
    }
}
