//! Steam 社区市场的费用换算（`docs/steam-spec.md` 第 5.1 节）。纯函数，金额一律为最小货币单位。
//!
//! - 买家支付价 = 卖家实得 + Steam 手续费 + 游戏手续费；
//! - 每项费用 = `max(1, floor(卖家实得 × 费率))`；
//! - 由买家价反推卖家实得：取换算出的买家价不超过目标买家价的最大卖家实得。
//!
//! 费率以百万分之一为单位的整数保存，换算全部用整数完成，避免浮点舍入让 `floor` 少算 1。

use serde::Serialize;

/// 费率的分母：费率以百万分之一为单位保存。
pub const RATE_SCALE: u64 = 1_000_000;
/// 单项费率的上限（50%）。
pub const MAX_RATE: f64 = 0.5;
/// 卖家实得的上限（防止溢出与明显错误的输入）。
pub const MAX_PRICE: u64 = 1_000_000_000_000;

/// 两项手续费的费率。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeeRates {
    steam_ppm: u64,
    publisher_ppm: u64,
}

impl FeeRates {
    /// 默认费率：Steam 5%，游戏 10%。
    pub const DEFAULT: Self = Self {
        steam_ppm: 50_000,
        publisher_ppm: 100_000,
    };

    /// 由小数形式的费率构造（如 `0.05`）。必须是 0 到 [`MAX_RATE`] 之间的有限数，
    /// 按百万分之一四舍五入。
    pub fn from_fractions(steam: f64, publisher: f64) -> Result<Self, String> {
        Ok(Self {
            steam_ppm: to_ppm(steam, "steam_fee")?,
            publisher_ppm: to_ppm(publisher, "publisher_fee")?,
        })
    }

    /// Steam 手续费率（百万分之一）。
    pub fn steam_ppm(self) -> u64 {
        self.steam_ppm
    }

    /// 游戏手续费率（百万分之一）。
    pub fn publisher_ppm(self) -> u64 {
        self.publisher_ppm
    }
}

impl Default for FeeRates {
    fn default() -> Self {
        Self::DEFAULT
    }
}

fn to_ppm(rate: f64, name: &str) -> Result<u64, String> {
    if !rate.is_finite() || !(0.0..=MAX_RATE).contains(&rate) {
        return Err(format!("{name} 必须在 0 到 {MAX_RATE} 之间"));
    }
    // 已限制在 0–0.5，乘以 10^6 后在 u64 范围内。
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let ppm = (rate * RATE_SCALE as f64).round() as u64;
    Ok(ppm)
}

/// 动态费率策略（M10c）：除比例费率外，支持 Steam 下发的最低手续费与货币最小步长。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeePolicy {
    /// Steam 与游戏手续费率。
    pub rates: FeeRates,
    /// 单项最低手续费（最小货币单位，默认 1）。
    pub min_fee: u64,
    /// 货币最小步长（最小货币单位，默认 1）。
    pub increment: u64,
}

impl Default for FeePolicy {
    fn default() -> Self {
        Self {
            rates: FeeRates::DEFAULT,
            min_fee: 1,
            increment: 1,
        }
    }
}

/// 常见 Steam 钱包货币 ID 的中文显示名。
pub fn currency_label(currency: u32) -> String {
    match currency {
        1 => "美元 (USD)".to_owned(),
        2 => "英镑 (GBP)".to_owned(),
        3 => "欧元 (EUR)".to_owned(),
        4 => "瑞士法郎 (CHF)".to_owned(),
        5 => "卢布 (RUB)".to_owned(),
        7 => "巴西雷亚尔 (BRL)".to_owned(),
        8 => "日元 (JPY)".to_owned(),
        9 => "挪威克朗 (NOK)".to_owned(),
        11 => "马来西亚林吉特 (MYR)".to_owned(),
        12 => "菲律宾比索 (PHP)".to_owned(),
        13 => "新加坡元 (SGD)".to_owned(),
        14 => "泰铢 (THB)".to_owned(),
        17 => "土耳其里拉 (TRY)".to_owned(),
        20 => "加元 (CAD)".to_owned(),
        21 => "澳元 (AUD)".to_owned(),
        22 => "新西兰元 (NZD)".to_owned(),
        23 => "人民币 (CNY)".to_owned(),
        24 => "印度卢比 (INR)".to_owned(),
        28 => "韩元 (KRW)".to_owned(),
        30 => "港币 (HKD)".to_owned(),
        31 => "新台币 (TWD)".to_owned(),
        other => format!("货币 #{other}"),
    }
}

/// 一次换算的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct FeeBreakdown {
    /// 卖家实得。
    pub seller: u64,
    /// Steam 手续费。
    pub steam_fee: u64,
    /// 游戏手续费。
    pub publisher_fee: u64,
    /// 买家支付价。
    pub buyer: u64,
}

fn fee_with_min(seller: u64, ppm: u64, min_fee: u64, step: u64) -> u64 {
    if ppm == 0 {
        return 0;
    }
    let raw = u128::from(seller) * u128::from(ppm) / u128::from(RATE_SCALE);
    // seller 不超过 MAX_PRICE、费率不超过 0.5，结果小于 seller，可以安全转换。
    let mut fee = u64::try_from(raw).unwrap_or(u64::MAX);
    // 非分货币（例如 JPY/KRW，步长 100 且最低手续费也是步长整数倍）按步长向下量化，
    // 保证每项手续费与买家总价均落在合法货币步长上。
    if step > 1 && min_fee >= step && min_fee.is_multiple_of(step) {
        fee = (fee / step) * step;
    }
    fee.max(min_fee.max(1))
}

/// 按动态费率策略由卖家实得计算两项手续费与买家支付价。
pub fn buyer_price_with_policy(seller: u64, policy: FeePolicy) -> Option<FeeBreakdown> {
    if seller == 0 || seller > MAX_PRICE {
        return None;
    }
    let step = policy.increment.max(1);
    if !seller.is_multiple_of(step) {
        return None;
    }
    let steam_fee = fee_with_min(seller, policy.rates.steam_ppm, policy.min_fee, step);
    let publisher_fee = fee_with_min(seller, policy.rates.publisher_ppm, policy.min_fee, step);
    Some(FeeBreakdown {
        seller,
        steam_fee,
        publisher_fee,
        buyer: seller.checked_add(steam_fee)?.checked_add(publisher_fee)?,
    })
}

/// 按动态费率策略由目标买家价反推最大的合法卖家实得（满足 `seller` 是步长整数倍且买家价 ≤ `buyer`）。
pub fn seller_price_with_policy(buyer: u64, policy: FeePolicy) -> Option<FeeBreakdown> {
    let step = policy.increment.max(1);
    let lowest = buyer_price_with_policy(step, policy)?;
    if buyer < lowest.buyer {
        return None;
    }
    let max_units = buyer.min(MAX_PRICE) / step;
    let (mut low, mut high) = (1u64, max_units);
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        match buyer_price_with_policy(mid * step, policy) {
            Some(b) if b.buyer <= buyer => low = mid,
            _ => high = mid - 1,
        }
    }
    buyer_price_with_policy(low * step, policy)
}

/// 由卖家实得计算两项手续费与买家支付价。`seller` 为 0 或超过 [`MAX_PRICE`] 时返回 `None`。
pub fn buyer_price(seller: u64, rates: FeeRates) -> Option<FeeBreakdown> {
    buyer_price_with_policy(
        seller,
        FeePolicy {
            rates,
            min_fee: 1,
            increment: 1,
        },
    )
}

/// 由目标买家价反推：换算出的买家价不超过 `buyer` 的最大卖家实得。买家价低于卖家实得为 1
/// 时的买家价（至少 3）时返回 `None`。
pub fn seller_price(buyer: u64, rates: FeeRates) -> Option<FeeBreakdown> {
    seller_price_with_policy(
        buyer,
        FeePolicy {
            rates,
            min_fee: 1,
            increment: 1,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 确定性的伪随机数（SplitMix64），让属性测试可重复。
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    fn rates_samples() -> Vec<FeeRates> {
        let mut out = vec![
            FeeRates::DEFAULT,
            FeeRates::from_fractions(0.0, 0.0).unwrap(),
            FeeRates::from_fractions(0.5, 0.5).unwrap(),
            FeeRates::from_fractions(0.29, 0.07).unwrap(),
        ];
        let mut rng = Rng(7);
        for _ in 0..12 {
            out.push(FeeRates {
                steam_ppm: rng.below(500_001),
                publisher_ppm: rng.below(500_001),
            });
        }
        out
    }

    #[test]
    fn known_values_with_default_rates() {
        let r = FeeRates::DEFAULT;
        let one = buyer_price(1, r).unwrap();
        assert_eq!((one.steam_fee, one.publisher_fee, one.buyer), (1, 1, 3));
        let b = buyer_price(100, r).unwrap();
        assert_eq!((b.steam_fee, b.publisher_fee, b.buyer), (5, 10, 115));
        let b = buyer_price(19, r).unwrap();
        assert_eq!((b.steam_fee, b.publisher_fee, b.buyer), (1, 1, 21));
        let b = buyer_price(20, r).unwrap();
        assert_eq!((b.steam_fee, b.publisher_fee, b.buyer), (1, 2, 23));
        assert_eq!(seller_price(115, r).unwrap().seller, 100);
        assert_eq!(seller_price(116, r).unwrap().seller, 101);
        assert_eq!(seller_price(114, r).unwrap().seller, 99);
        assert_eq!(seller_price(22, r).unwrap().seller, 19);
        assert_eq!(seller_price(3, r).unwrap().seller, 1);
        assert_eq!(seller_price(2, r), None);
        assert_eq!(seller_price(0, r), None);
        assert_eq!(buyer_price(0, r), None);
        assert_eq!(buyer_price(MAX_PRICE + 1, r), None);
    }

    #[test]
    fn integer_math_avoids_float_rounding() {
        // 0.29 × 100 用浮点数是 28.999…，整数换算必须得到 29。
        let r = FeeRates::from_fractions(0.29, 0.0).unwrap();
        assert_eq!(buyer_price(100, r).unwrap().steam_fee, 29);
    }

    #[test]
    fn rates_are_validated() {
        assert!(FeeRates::from_fractions(-0.01, 0.1).is_err());
        assert!(FeeRates::from_fractions(0.05, 0.51).is_err());
        assert!(FeeRates::from_fractions(f64::NAN, 0.1).is_err());
        assert!(FeeRates::from_fractions(f64::INFINITY, 0.1).is_err());
        assert_eq!(
            FeeRates::from_fractions(0.05, 0.10).unwrap(),
            FeeRates::DEFAULT
        );
    }

    #[test]
    fn fee_policy_respects_min_fee_and_increment() {
        let policy = FeePolicy {
            rates: FeeRates::DEFAULT,
            min_fee: 5,
            increment: 100,
        };
        assert_eq!(buyer_price_with_policy(50, policy), None);
        let b = buyer_price_with_policy(100, policy).unwrap();
        assert_eq!((b.steam_fee, b.publisher_fee, b.buyer), (5, 10, 115));
        assert_eq!(seller_price_with_policy(114, policy), None);
        assert_eq!(seller_price_with_policy(229, policy).unwrap().seller, 100);
        assert_eq!(seller_price_with_policy(230, policy).unwrap().seller, 200);
        assert_eq!(currency_label(23), "人民币 (CNY)");
        assert_eq!(currency_label(999), "货币 #999");

        // 0% 费率不应收取最低手续费。
        let zero_pub = FeePolicy {
            rates: FeeRates::from_fractions(0.05, 0.0).unwrap(),
            min_fee: 1,
            increment: 1,
        };
        let z = buyer_price_with_policy(100, zero_pub).unwrap();
        assert_eq!((z.steam_fee, z.publisher_fee, z.buyer), (5, 0, 105));

        // 日元/韩元等步长 100、最低手续费 100 的货币，手续费与买家价应严格对齐步长 100。
        let jpy = FeePolicy {
            rates: FeeRates::DEFAULT,
            min_fee: 100,
            increment: 100,
        };
        let j = buyer_price_with_policy(3000, jpy).unwrap();
        assert_eq!((j.steam_fee, j.publisher_fee, j.buyer), (100, 300, 3400));
        assert_eq!(j.buyer % 100, 0);
    }

    #[test]
    fn property_exhaustive_small_buyer_prices() {
        for rates in rates_samples() {
            let mut previous = 0;
            for buyer in 0..4000u64 {
                match seller_price(buyer, rates) {
                    None => assert!(buyer < buyer_price(1, rates).unwrap().buyer),
                    Some(found) => {
                        assert!(found.buyer <= buyer, "{rates:?} {buyer}");
                        assert_eq!(buyer_price(found.seller, rates), Some(found));
                        let next = buyer_price(found.seller + 1, rates).unwrap();
                        assert!(next.buyer > buyer, "{rates:?} {buyer} 不是最大值");
                        assert!(found.seller >= previous, "反推结果随买家价单调");
                        previous = found.seller;
                    }
                }
            }
        }
    }

    #[test]
    fn property_round_trip_random_prices() {
        let mut rng = Rng(42);
        for rates in rates_samples() {
            for _ in 0..2000 {
                let seller = 1 + rng.below(1_000_000_000);
                let forward = buyer_price(seller, rates).unwrap();
                assert_eq!(
                    forward.buyer,
                    forward.seller + forward.steam_fee + forward.publisher_fee
                );
                if rates.steam_ppm == 0 {
                    assert_eq!(forward.steam_fee, 0);
                } else {
                    assert!(forward.steam_fee >= 1);
                }
                if rates.publisher_ppm == 0 {
                    assert_eq!(forward.publisher_fee, 0);
                } else {
                    assert!(forward.publisher_fee >= 1);
                }
                // 正向换算的买家价再反推，必须回到同一个卖家实得。
                assert_eq!(seller_price(forward.buyer, rates), Some(forward));
                let buyer = 3 + rng.below(1_000_000_000);
                let back = seller_price(buyer, rates).unwrap();
                assert!(back.buyer <= buyer);
                assert!(buyer_price(back.seller + 1, rates).unwrap().buyer > buyer);
            }
        }
    }
}
