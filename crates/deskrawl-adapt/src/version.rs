//! `MAJOR.MINOR.PATCH` 版本号。

use std::fmt;
use std::str::FromStr;

/// 本工具（与本 crate 同一 workspace 版本）的版本号，用于第 6 节第 5 步。
pub const TOOL_VERSION: &str = env!("CARGO_PKG_VERSION");

const MAX_COMPONENT_DIGITS: usize = 19;

/// 语义化版本号的 `MAJOR.MINOR.PATCH` 部分；不接受预发布与构建元数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    /// 主版本号。
    pub major: u64,
    /// 次版本号。
    pub minor: u64,
    /// 修订号。
    pub patch: u64,
}

impl FromStr for Version {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || format!("{text:?} 不是 MAJOR.MINOR.PATCH 形式的版本号");
        let mut parts = text.split('.');
        let mut next = || -> Result<u64, String> {
            let part = parts.next().ok_or_else(invalid)?;
            let valid = !part.is_empty()
                && part.len() <= MAX_COMPONENT_DIGITS
                && part.bytes().all(|b| b.is_ascii_digit())
                && (part == "0" || !part.starts_with('0'));
            if !valid {
                return Err(invalid());
            }
            part.parse().map_err(|_| invalid())
        };
        let version = Self {
            major: next()?,
            minor: next()?,
            patch: next()?,
        };
        if parts.next().is_some() {
            return Err(invalid());
        }
        Ok(version)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_orders_versions() {
        let v: Version = "1.10.0".parse().unwrap();
        assert_eq!(v.to_string(), "1.10.0");
        assert!(v > "1.9.99".parse().unwrap());
        assert!("0.1.0".parse::<Version>().unwrap() < "0.1.1".parse().unwrap());
        assert!(TOOL_VERSION.parse::<Version>().is_ok());
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "01.2.3",
            "1.2.3-rc.1",
            "1.2.3+b",
            "a.b.c",
            "1..3",
            " 1.2.3",
            "99999999999999999999.0.0",
        ] {
            assert!(bad.parse::<Version>().is_err(), "{bad}");
        }
    }
}
