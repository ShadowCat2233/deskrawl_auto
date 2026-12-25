//! 行情价格字符串解析（`docs/steam-spec.md` 第 4 节）。
//!
//! Steam 对所有货币都以“百分之一单位”计价（日元、韩元等没有辅币的货币同样乘以 100），
//! 因此结果统一为显示金额 × 100 的整数，与上架接口的 `price` 字段单位一致。

/// 把 `"¥ 1,234.56"`、`"1.234,56€"`、`"12,--€"`、`"R$ 1.234,56"`、`"1 234,56 pуб."` 等解析为
/// 最小货币单位的整数。
///
/// 规则：取第一个数字到最后一个数字之间的部分（`--` 先当作 `00`）；其中的空格、不换行空格、
/// 撇号视为千位分隔符；最后一个 `.` 或 `,` 之后若有 1–2 位数字即为小数分隔符，否则所有
/// 分隔符都是千位分隔符。含其他字符、分隔符相连或溢出时返回 `None`。
pub fn parse_price(text: &str) -> Option<u64> {
    let text = text.replace("--", "00");
    let first = text.find(|c: char| c.is_ascii_digit())?;
    let last = text.rfind(|c: char| c.is_ascii_digit())?;
    let body = &text[first..=last];
    let mut digits = String::new();
    // 每个分隔符的位置（以已收集的数字个数计）。
    let mut separators: Vec<usize> = Vec::new();
    let mut last_mark = None;
    for c in body.chars() {
        match c {
            '0'..='9' => digits.push(c),
            '.' | ',' => {
                if separators.last() == Some(&digits.len()) {
                    return None;
                }
                separators.push(digits.len());
                last_mark = Some(digits.len());
            }
            ' ' | '\u{a0}' | '\u{202f}' | '\'' | '\u{2019}' => {
                if separators.last() != Some(&digits.len()) {
                    separators.push(digits.len());
                }
            }
            _ => return None,
        }
    }
    let (whole, fraction) = match last_mark {
        Some(pos) if (1..=2).contains(&(digits.len() - pos)) => digits.split_at(pos),
        _ => (digits.as_str(), ""),
    };
    let whole: u64 = whole.parse().ok()?;
    let fraction: u64 = match fraction.len() {
        0 => 0,
        1 => fraction.parse::<u64>().ok()? * 10,
        _ => fraction.parse().ok()?,
    };
    whole.checked_mul(100)?.checked_add(fraction)
}

/// 成交量 `"1,234"` → 1234：只保留数字。
pub fn parse_volume(text: &str) -> Option<u64> {
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cny() {
        assert_eq!(parse_price("¥ 1.23"), Some(123));
        assert_eq!(parse_price("¥ 1,234.50"), Some(123_450));
        assert_eq!(parse_price("¥ 0.03"), Some(3));
        assert_eq!(parse_price("¥ 12"), Some(1200));
    }

    #[test]
    fn usd() {
        assert_eq!(parse_price("$0.03"), Some(3));
        assert_eq!(parse_price("$1,234.56 USD"), Some(123_456));
        assert_eq!(parse_price("$1.5"), Some(150));
    }

    #[test]
    fn eur() {
        assert_eq!(parse_price("0,03€"), Some(3));
        assert_eq!(parse_price("1.234,56€"), Some(123_456));
        assert_eq!(parse_price("12,--€"), Some(1200));
        assert_eq!(parse_price("1 234,56 €"), Some(123_456));
    }

    #[test]
    fn other_currencies() {
        // 日元：没有小数，逗号为千位分隔符。
        assert_eq!(parse_price("¥ 1,234"), Some(123_400));
        // 卢布：空格千位、逗号小数，后缀带点。
        assert_eq!(parse_price("1 234,56 pуб."), Some(123_456));
        // 巴西雷亚尔。
        assert_eq!(parse_price("R$ 1.234,56"), Some(123_456));
        // 瑞士法郎的撇号千位分隔符。
        assert_eq!(parse_price("CHF 1'234.50"), Some(123_450));
        // 英镑。
        assert_eq!(parse_price("£0.99"), Some(99));
    }

    #[test]
    fn rejects_garbage() {
        for bad in ["", "免费", "$", "1..2", "1,,2", "1x2", "$1,2a3"] {
            assert_eq!(parse_price(bad), None, "{bad}");
        }
        assert_eq!(parse_price("99999999999999999999.00"), None);
    }

    #[test]
    fn volume() {
        assert_eq!(parse_volume("1,234"), Some(1234));
        assert_eq!(parse_volume("12"), Some(12));
        assert_eq!(parse_volume(""), None);
    }
}
