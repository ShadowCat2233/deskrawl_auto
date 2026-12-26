//! 神秘商人灵魂碎片消费纯规划器（`docs/m14a-spec.md` 第 5 节）。
//!
//! M14a 交付边界为**只读规划**（`execution_mode = "plan_only"`）：不调用任何原生购买方法。

use serde::{Deserialize, Serialize};

/// 在线库存报价最大允许年龄（毫秒）：30 秒。
pub const MAX_ONLINE_QUOTE_AGE_MS: i64 = 30_000;
/// 同一部位同一价格单批连续购买最多次数上限。
pub const MAX_SAME_PRICE_BATCH: i64 = 10;

/// 灵魂圣匣容量：`min(3000, 2000 + [0,100,200,300,400][tier.clamp(0,4)])`。
#[must_use]
pub fn soul_shard_capacity(relic_tier: u32) -> i64 {
    const BONUS: [i64; 5] = [0, 100, 200, 300, 400];
    let idx = relic_tier.clamp(0, 4) as usize;
    (2_000 + BONUS[idx]).min(3_000)
}

/// 一个部位的配置采购件数（由宿主按 10 部位菜单固定顺序传入 10 条）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MerchantSlotQuota {
    /// 部位字符串标识（与库存报价中的 `slot` 对应）。
    pub slot: String,
    /// 本轮目标采购件数（0 表示本轮不买该部位）。
    pub count: u32,
}

/// 商人库存中的实时报价条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MerchantQuote {
    /// 部位字符串。
    pub slot: String,
    /// 单价（灵魂碎片）；必须 `> 0` 才允许采纳。
    pub price: i64,
    /// 可购数量上限（未知时由调用方传较大安全值）。
    pub available_count: i64,
    /// 基础物品资源键（仅展示与回执记录用）。
    pub base_item_id: Option<String>,
}

/// 商人规划输入。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MerchantPlanInput {
    /// 商人功能是否已原生解锁（未解锁直接拒绝，工具不代解锁）。
    pub unlocked: bool,
    /// 当前灵魂碎片数量。
    pub shards: i64,
    /// 灵魂圣匣容量等级。
    pub relic_tier: u32,
    /// 回城触发比例（0..=100，默认 85）。
    pub return_town_ratio_pct: u32,
    /// 保留线比例（0..=100，默认 0）。
    pub reserve_ratio_pct: u32,
    /// 10 部位固定顺序配额。
    pub slot_quotas: Vec<MerchantSlotQuota>,
    /// 库存报价列表。
    pub quotes: Vec<MerchantQuote>,
    /// 背包剩余空格数（满包信号触发 `NeedTidy`）。
    pub bag_free_slots: i64,
    /// 报价是否来自在线实时拉取。
    pub online: bool,
    /// 报价缓存年龄（毫秒）；`online == true` 时要求 `<= MAX_ONLINE_QUOTE_AGE_MS`。
    pub quote_age_ms: i64,
    /// 已在商人窗口内的用户手动触发（跳过回城触发线判断，但仍严守保留线）。
    pub manual_trigger: bool,
}

/// 一个同部位同价采购批次（`buy_count` 恒在 `1..=10`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MerchantBatch {
    /// 部位字符串。
    pub slot: String,
    /// 本批件数（1..=10）。
    pub buy_count: i64,
    /// 单价。
    pub unit_price: i64,
    /// 本批总价。
    pub total_price: i64,
    /// 对应基础物品资源键。
    pub base_item_id: Option<String>,
}

/// 商人规划结果（恒为 `plan_only`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MerchantPlanResult {
    /// 固定 `"plan_only"`：本期不开放原生自动购买。
    pub execution_mode: String,
    /// 状态码：`ok` / `not_triggered` / `need_tidy` / `rejected`。
    pub status: String,
    /// 动态灵魂碎片容量。
    pub capacity: i64,
    /// 回城触发线（`capacity * return_town_ratio_pct / 100`）。
    pub trigger_line: i64,
    /// 碎片保留线（`capacity * reserve_ratio_pct / 100`）。
    pub reserve_line: i64,
    /// 本轮可花费预算（`max(0, shards - reserve_line)`）。
    pub budget_available: i64,
    /// 计划花费合计。
    pub total_spent: i64,
    /// 预计剩余碎片（`shards - total_spent`，不低于 `reserve_line` 除非原本低于保留线）。
    pub estimated_remaining_shards: i64,
    /// 有序轮换采购批次列表（每项 ≤10 件）。
    pub batches: Vec<MerchantBatch>,
    /// 状态与跳过原因说明。
    pub reasons: Vec<String>,
}

/// 神秘商人只读消费规划。
#[must_use]
pub fn plan_merchant_purchase(input: &MerchantPlanInput) -> MerchantPlanResult {
    let capacity = soul_shard_capacity(input.relic_tier);
    let ret_pct = input.return_town_ratio_pct.min(100) as i64;
    let res_pct = input.reserve_ratio_pct.min(100) as i64;
    let trigger_line = capacity * ret_pct / 100;
    let reserve_line = capacity * res_pct / 100;
    let budget_available = (input.shards - reserve_line).max(0);

    let base = |status: &str, reasons: Vec<String>| MerchantPlanResult {
        execution_mode: "plan_only".to_owned(),
        status: status.to_owned(),
        capacity,
        trigger_line,
        reserve_line,
        budget_available,
        total_spent: 0,
        estimated_remaining_shards: input.shards,
        batches: Vec::new(),
        reasons,
    };

    if !input.unlocked {
        return base(
            "rejected",
            vec![
                "神秘商人尚未原生解锁（原生条件：20 级 / 2000 金 / 3 恶魔头骨），工具不代为解锁"
                    .to_owned(),
            ],
        );
    }
    if input.online && input.quote_age_ms > MAX_ONLINE_QUOTE_AGE_MS {
        return base(
            "rejected",
            vec![format!(
                "在线报价已过期（年龄 {} ms > {} ms），拒绝按陈旧报价规划",
                input.quote_age_ms, MAX_ONLINE_QUOTE_AGE_MS
            )],
        );
    }
    let triggered = input.manual_trigger || input.shards > trigger_line;
    if !triggered {
        return base(
            "not_triggered",
            vec![format!(
                "当前碎片 {} 未超过触发线 {}，且非手动触发",
                input.shards, trigger_line
            )],
        );
    }
    if budget_available <= 0 {
        return base("ok", vec!["当前碎片未超出保留线，无可花费预算".to_owned()]);
    }

    // 按部位整理有效报价（过滤非正价格与无效库存数），取每部位最低单价的一条。
    let mut best_quote: std::collections::HashMap<&str, &MerchantQuote> =
        std::collections::HashMap::new();
    let mut invalid_price_slots = std::collections::BTreeSet::new();
    for q in &input.quotes {
        if q.price <= 0 {
            invalid_price_slots.insert(q.slot.clone());
            continue;
        }
        if q.available_count <= 0 {
            continue;
        }
        let entry = best_quote.entry(q.slot.as_str()).or_insert(q);
        if q.price < entry.price {
            *entry = q;
        }
    }

    let mut batches: Vec<MerchantBatch> = Vec::new();
    let mut reasons: Vec<String> = Vec::new();
    if !invalid_price_slots.is_empty() {
        reasons.push(format!(
            "忽略非正单价报价部位：{}",
            invalid_price_slots
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(",")
        ));
    }

    let active: Vec<&MerchantSlotQuota> =
        input.slot_quotas.iter().filter(|q| q.count > 0).collect();
    let mut remaining: Vec<i64> = active.iter().map(|q| i64::from(q.count)).collect();
    let mut spent: i64 = 0;
    let mut bag_left = input.bag_free_slots.max(0);
    let mut bag_exhausted = false;

    // 轮换队列：每轮按 10 部位固定顺序各推进一个「同部位同价最多 10 件」的批次。
    loop {
        let mut progressed = false;
        for (idx, quota) in active.iter().enumerate() {
            if remaining[idx] <= 0 {
                continue;
            }
            if bag_left <= 0 {
                bag_exhausted = true;
                break;
            }
            let Some(q) = best_quote.get(quota.slot.as_str()).copied() else {
                remaining[idx] = 0;
                reasons.push(format!("部位 {} 无可用报价，跳过", quota.slot));
                continue;
            };
            let affordable = ((budget_available - spent) / q.price).max(0);
            let buy = remaining[idx]
                .min(MAX_SAME_PRICE_BATCH)
                .min(bag_left)
                .min(affordable);
            if buy <= 0 {
                // 预算不足该部位一件：预算已达保留线，不再推进该部位。
                remaining[idx] = 0;
                reasons.push(format!("部位 {} 因预算到保留线无法继续采购", quota.slot));
                continue;
            }
            let total_price = buy * q.price;
            spent += total_price;
            bag_left -= buy;
            remaining[idx] -= buy;
            batches.push(MerchantBatch {
                slot: quota.slot.clone(),
                buy_count: buy,
                unit_price: q.price,
                total_price,
                base_item_id: q.base_item_id.clone(),
            });
            progressed = true;
        }
        if !progressed || bag_exhausted {
            break;
        }
    }

    let leftover_quota: i64 = remaining.iter().map(|r| (*r).max(0)).sum();
    let status = if bag_exhausted || (bag_left <= 0 && leftover_quota > 0) {
        reasons.push("背包空格不足（满包信号 NeedTidy）：请先执行整理腾空后再继续".to_owned());
        "need_tidy"
    } else {
        "ok"
    };

    MerchantPlanResult {
        execution_mode: "plan_only".to_owned(),
        status: status.to_owned(),
        capacity,
        trigger_line,
        reserve_line,
        budget_available,
        total_spent: spent,
        estimated_remaining_shards: input.shards - spent,
        batches,
        reasons,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    fn input() -> MerchantPlanInput {
        MerchantPlanInput {
            unlocked: true,
            shards: 2_500,
            relic_tier: 0,
            return_town_ratio_pct: 85,
            reserve_ratio_pct: 10,
            slot_quotas: vec![
                MerchantSlotQuota {
                    slot: "a".to_owned(),
                    count: 12,
                },
                MerchantSlotQuota {
                    slot: "b".to_owned(),
                    count: 12,
                },
            ],
            quotes: vec![
                MerchantQuote {
                    slot: "a".to_owned(),
                    price: 100,
                    available_count: 99,
                    base_item_id: None,
                },
                MerchantQuote {
                    slot: "b".to_owned(),
                    price: 100,
                    available_count: 99,
                    base_item_id: None,
                },
            ],
            bag_free_slots: 50,
            online: true,
            quote_age_ms: 1_000,
            manual_trigger: false,
        }
    }

    #[test]
    fn capacity_formula_bounds() {
        assert_eq!(soul_shard_capacity(0), 2_000);
        assert_eq!(soul_shard_capacity(2), 2_200);
        assert_eq!(soul_shard_capacity(4), 2_400);
        assert_eq!(soul_shard_capacity(99), 2_400);
    }

    #[test]
    fn merchant_rotation_batches_cap_10_and_reserve_line() {
        let p = plan_merchant_purchase(&input());
        assert_eq!(p.status, "ok");
        assert_eq!(p.execution_mode, "plan_only");
        // 预算 = 2500 - 200 = 2300，只花 2300 不超保留线：预算只够买 23 件（a,b 配额各 12 共 24）。
        assert!(p.total_spent <= p.budget_available);
        assert_eq!(p.estimated_remaining_shards, 200);
        assert!(
            p.batches
                .iter()
                .all(|b| b.buy_count >= 1 && b.buy_count <= 10)
        );
        assert_eq!(p.batches[0].slot, "a");
        assert_eq!(p.batches[0].buy_count, 10);
        assert_eq!(p.batches[1].slot, "b");
    }

    #[test]
    fn merchant_unlock_gate_stale_quote_bag_full_and_price_guards() {
        let mut i = input();
        i.unlocked = false;
        assert_eq!(plan_merchant_purchase(&i).status, "rejected");

        let mut stale = input();
        stale.quote_age_ms = MAX_ONLINE_QUOTE_AGE_MS + 1;
        assert_eq!(plan_merchant_purchase(&stale).status, "rejected");

        let mut full = input();
        full.bag_free_slots = 3;
        full.shards = 10_000;
        let pf = plan_merchant_purchase(&full);
        assert_eq!(pf.status, "need_tidy");
        assert_eq!(pf.batches.iter().map(|b| b.buy_count).sum::<i64>(), 3);

        let mut bad_price = input();
        bad_price.quotes = vec![MerchantQuote {
            slot: "a".to_owned(),
            price: 0,
            available_count: 10,
            base_item_id: None,
        }];
        bad_price.slot_quotas = vec![MerchantSlotQuota {
            slot: "a".to_owned(),
            count: 5,
        }];
        let pb = plan_merchant_purchase(&bad_price);
        assert_eq!(pb.total_spent, 0);
        assert!(pb.batches.is_empty());

        let mut low = input();
        low.shards = 1_700; // trigger_line = 1700，严格大于才触发
        assert_eq!(plan_merchant_purchase(&low).status, "not_triggered");
    }
}
