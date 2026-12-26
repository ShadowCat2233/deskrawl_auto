//! Steam 钱包币种与动态费率解析（`docs/m10-spec.md` 第 3.1 节）。
//!
//! 登录后从 `steamcommunity.com/market/` 页面只读解析 `g_rgWalletInfo`，
//! 严格校验币种与费率；缺失或非法时不猜测，直接返回错误以阻止出售。

use deskrawl_core::market::{FeePolicy, FeeRates, MAX_RATE};
use serde::Serialize;
use serde_json::Value;

const MAX_MIN_FEE: u64 = 100_000;
const MAX_INCREMENT: u64 = 100_000;

/// 核验后的账号钱包信息与默认市场费率策略。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WalletInfo {
    /// Steam 钱包币种编号（1–255，如 23 为 CNY，1 为 USD）。
    pub currency: u32,
    /// Steam 平台手续费率（小数形式，如 `0.05`）。
    pub steam_fee: f64,
    /// 账号页下发的默认发行商手续费率（小数形式，如 `0.10`）。
    pub publisher_fee: f64,
    /// 单项最低手续费（最小货币单位）。
    pub min_fee: u64,
    /// 货币最小步长（最小货币单位）。
    pub increment: u64,
}

impl WalletInfo {
    /// 为具体商品生成最终费率策略：商品有明确发行商费率时优先使用，否则回退到账号页默认值；
    /// 任一费率非法时返回错误，绝不猜测。
    pub fn policy_for_item(&self, item_publisher_fee: Option<f64>) -> Result<FeePolicy, String> {
        let publisher = match item_publisher_fee {
            Some(rate) => validate_rate(rate, "item publisher_fee")?,
            None => validate_rate(self.publisher_fee, "wallet_publisher_fee_percent_default")?,
        };
        let steam = validate_rate(self.steam_fee, "wallet_fee_percent")?;
        let rates = FeeRates::from_fractions(steam, publisher)?;
        Ok(FeePolicy {
            rates,
            min_fee: self.min_fee.max(1),
            increment: self.increment.max(1),
        })
    }
}

fn validate_rate(rate: f64, field: &str) -> Result<f64, String> {
    if !rate.is_finite() || !(0.0..=MAX_RATE).contains(&rate) {
        return Err(format!("Steam 费率字段 {field} 非法（{rate}）"));
    }
    Ok(rate)
}

fn json_u64(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn json_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// 从 `steamcommunity.com/market/` HTML 提取 `var g_rgWalletInfo = { ... };` 并严格校验。
pub fn parse_wallet_info(html: &str) -> Result<WalletInfo, String> {
    // 优先匹配严格的 `var g_rgWalletInfo = {` 声明，避免被页面前面的文本或条件表达式误匹配。
    let slice = find_wallet_object_slice(html)
        .ok_or_else(|| "市场页面缺少 g_rgWalletInfo（可能未登录或会话失效）".to_owned())?;
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escape = false;
    let mut end = None;
    for (idx, ch) in slice.char_indices() {
        if in_str {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    end = Some(idx + ch.len_utf8());
                    break;
                }
            }
            _ => {}
        }
    }
    let end = end.ok_or_else(|| "g_rgWalletInfo JSON 未闭合".to_owned())?;
    let value: Value = serde_json::from_str(&slice[..end])
        .map_err(|_| "g_rgWalletInfo JSON 解析失败".to_owned())?;
    parse_wallet_json(&value)
}

fn find_wallet_object_slice(html: &str) -> Option<&str> {
    let marker = "g_rgWalletInfo";
    let mut offset = 0usize;
    while let Some(pos) = html[offset..].find(marker) {
        let abs = offset + pos;
        offset = abs + marker.len();
        // 检查前缀是否为合法标识符边界（如 `var `、空白、`;` 或行首）。
        let prefix_ok = abs == 0
            || !html[..abs]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
        if !prefix_ok {
            continue;
        }
        let after = html[offset..].trim_start();
        let Some(after_eq) = after.strip_prefix('=') else {
            continue;
        };
        // 排除 `==` / `===` 比较表达式。
        if after_eq.starts_with('=') {
            continue;
        }
        let rest = after_eq.trim_start();
        if rest.starts_with('{') {
            return Some(rest);
        }
    }
    None
}

/// 直接校验 `g_rgWalletInfo` JSON 对象。
pub fn parse_wallet_json(value: &Value) -> Result<WalletInfo, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "g_rgWalletInfo 不是对象".to_owned())?;
    let currency = obj
        .get("wallet_currency")
        .and_then(json_u64)
        .and_then(|c| u32::try_from(c).ok())
        .filter(|&c| (1..=255).contains(&c))
        .ok_or_else(|| "缺少或非法的钱包币种 wallet_currency".to_owned())?;
    let steam_fee = obj
        .get("wallet_fee_percent")
        .and_then(json_f64)
        .ok_or_else(|| "缺少 Steam 手续费率 wallet_fee_percent".to_owned())?;
    let publisher_fee = obj
        .get("wallet_publisher_fee_percent_default")
        .and_then(json_f64)
        .ok_or_else(|| "缺少发行商手续费率 wallet_publisher_fee_percent_default".to_owned())?;
    let steam_fee = validate_rate(steam_fee, "wallet_fee_percent")?;
    let publisher_fee = validate_rate(publisher_fee, "wallet_publisher_fee_percent_default")?;
    let min_fee = match obj.get("wallet_fee_minimum") {
        None => 1,
        Some(v) => json_u64(v)
            .filter(|&m| (1..=MAX_MIN_FEE).contains(&m))
            .ok_or_else(|| "最低手续费 wallet_fee_minimum 非法".to_owned())?,
    };
    let increment = match obj.get("wallet_market_minimum") {
        None => 1,
        Some(v) => json_u64(v)
            .filter(|&m| (1..=MAX_INCREMENT).contains(&m))
            .ok_or_else(|| "货币步长 wallet_market_minimum 非法".to_owned())?,
    };
    if let Some(base) = obj.get("wallet_fee_base") {
        let val = json_u64(base).ok_or_else(|| "基础手续费 wallet_fee_base 非法".to_owned())?;
        if val != 0 {
            return Err(format!(
                "账号钱包包含非零基础手续费 wallet_fee_base={val}，为防错价已拒绝出售"
            ));
        }
    }
    // 确保 FeeRates 可构造
    let _ = FeeRates::from_fractions(steam_fee, publisher_fee)?;
    Ok(WalletInfo {
        currency,
        steam_fee,
        publisher_fee,
        min_fee,
        increment,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_wallet_info_from_html() {
        let html = r#"<script>
            var g_rgWalletInfo = {"wallet_currency":23,"wallet_fee_percent":"0.05","wallet_publisher_fee_percent_default":"0.10","wallet_fee_minimum":"1","wallet_market_minimum":"1"};
        </script>"#;
        let info = parse_wallet_info(html).unwrap();
        assert_eq!(info.currency, 23);
        assert!((info.steam_fee - 0.05).abs() < 1e-9);
        assert!((info.publisher_fee - 0.10).abs() < 1e-9);
        assert_eq!(info.min_fee, 1);
        assert_eq!(info.increment, 1);
    }

    #[test]
    fn rejects_missing_or_illegal_wallet_fields() {
        assert!(parse_wallet_info("<html>no wallet</html>").is_err());
        assert!(parse_wallet_json(&json!({"wallet_currency": 0})).is_err());
        assert!(
            parse_wallet_json(&json!({
                "wallet_currency": 1,
                "wallet_fee_percent": 0.9,
                "wallet_publisher_fee_percent_default": 0.1
            }))
            .is_err()
        );
        assert!(
            parse_wallet_json(&json!({
                "wallet_currency": 1,
                "wallet_fee_percent": 0.05
            }))
            .is_err()
        );
    }

    #[test]
    fn item_fee_overrides_wallet_default_and_rejects_bad() {
        let wallet = WalletInfo {
            currency: 23,
            steam_fee: 0.05,
            publisher_fee: 0.10,
            min_fee: 2,
            increment: 5,
        };
        let default_policy = wallet.policy_for_item(None).unwrap();
        assert_eq!(default_policy.rates.publisher_ppm(), 100_000);
        assert_eq!(default_policy.min_fee, 2);
        assert_eq!(default_policy.increment, 5);

        let override_policy = wallet.policy_for_item(Some(0.08)).unwrap();
        assert_eq!(override_policy.rates.publisher_ppm(), 80_000);

        assert!(wallet.policy_for_item(Some(-0.01)).is_err());
        assert!(wallet.policy_for_item(Some(0.8)).is_err());
        assert!(wallet.policy_for_item(Some(f64::NAN)).is_err());
    }
}
