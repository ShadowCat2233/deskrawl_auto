//! 观星（`M15` 对照补齐）：按本局新增的高价值奖励判定是否值得完成结算。
//!
//! 纯只读计算：入图时记录背包中高价值物品的基线（键为 uid 摘要或资源名计数），
//! 结算时重新计算并与基线比较；出现新增键或同键数量增加即视为命中高价值奖励。
//! 不写内存、不做 I/O、不落盘 uid 明文。

use std::collections::{BTreeMap, HashSet};

use deskrawl_core::{ContainerKind, EnumKind, ItemCategory, Outcome, Snapshot, preview};
use deskrawl_game::uid_digest;

use crate::backend::Observation;

/// 允许的高价值奖励类别键（与前端与设置校验共用）。
pub const OBSERVE_CATEGORY_KEYS: [&str; 9] = [
    "divine",
    "black_mist",
    "four_affix_legendary",
    "rule_legendary",
    "rune",
    "gem",
    "chest",
    "legendary_rein",
    "gold_bar",
];

/// 类别键是否合法。
pub fn valid_observe_category(key: &str) -> bool {
    OBSERVE_CATEGORY_KEYS.contains(&key)
}

fn selected_categories(config: &[String]) -> Vec<&str> {
    if config.is_empty() {
        OBSERVE_CATEGORY_KEYS.to_vec()
    } else {
        config.iter().map(String::as_str).collect()
    }
}

fn rule_matched_uids(obs: &Observation, snapshot: &Snapshot) -> HashSet<String> {
    let Ok(compiled) = obs.rules.compile(&obs.catalog) else {
        return HashSet::new();
    };
    let result = preview(snapshot, &compiled, &obs.catalog);
    result
        .slots
        .iter()
        .filter(|s| s.outcome == Outcome::Match)
        .filter_map(|s| s.item.uid.clone())
        .collect()
}

/// 计算当前背包中命中观星高价值类别的物品计数映射。
///
/// 键：有 `uid` 的物品用 `u:<uid 摘要>`（每个计数 1）；无 `uid` 的可堆叠物品用 `s:<资源名>` 累加数量。
/// `categories` 为空表示全部 [`OBSERVE_CATEGORY_KEYS`]。
#[must_use]
pub fn observe_snapshot(obs: &Observation, categories: &[String]) -> BTreeMap<String, u32> {
    let cats = selected_categories(categories);
    let mut out: BTreeMap<String, u32> = BTreeMap::new();
    let Ok(snapshot) = &obs.snapshot else {
        return out;
    };
    let rule_matched = if cats.contains(&"rule_legendary") {
        rule_matched_uids(obs, snapshot)
    } else {
        HashSet::new()
    };
    let Some(inv) = snapshot
        .containers
        .iter()
        .find(|c| c.kind == ContainerKind::Inventory && c.available)
    else {
        return out;
    };
    for slot in &inv.slots {
        let Some(def) = &slot.item else { continue };
        let asset = def.asset.as_deref();
        let category = asset
            .and_then(|a| obs.item_catalog.as_ref().and_then(|c| c.item_category(a)))
            .or_else(|| {
                obs.catalog
                    .name_of(EnumKind::ItemType, i64::from(def.item_type))
                    .map(ItemCategory::from_item_type_name)
            })
            .unwrap_or(ItemCategory::Other);
        let inst = slot.instance.instance();
        let rarity = inst.map_or(def.base_rarity, |i| i.rarity);
        let rarity_name = obs.catalog.name_of(EnumKind::Rarity, i64::from(rarity));
        let is_legendary = rarity_name == Some("Legendary");
        let black_mist =
            inst.and_then(|i| i.is_black_mist) == Some(true) || rarity_name == Some("BlackMist");
        let hit = cats.iter().any(|c| match *c {
            "divine" => rarity_name == Some("Divine"),
            "black_mist" => black_mist,
            "four_affix_legendary" => is_legendary && inst.is_some_and(|i| i.affixes.len() >= 4),
            "rule_legendary" => {
                is_legendary
                    && slot
                        .uid
                        .as_deref()
                        .is_some_and(|u| rule_matched.contains(u))
            }
            "rune" => category == ItemCategory::Rune,
            "gem" => category == ItemCategory::Gem,
            "chest" => category == ItemCategory::Chest,
            "legendary_rein" => category == ItemCategory::Rein && is_legendary,
            "gold_bar" => category == ItemCategory::GoldBar,
            _ => false,
        });
        if !hit {
            continue;
        }
        match slot.uid.as_deref() {
            Some(uid) if !uid.is_empty() => {
                *out.entry(format!("u:{}", uid_digest(uid))).or_insert(0) += 1;
            }
            _ => {
                let key = format!("s:{}", asset.unwrap_or(""));
                let count = u32::try_from(slot.count.max(1)).unwrap_or(1);
                *out.entry(key).or_insert(0) += count;
            }
        }
    }
    out
}

/// 与入图基线比较：出现新增键，或同键数量大于基线，即命中高价值奖励。
#[must_use]
pub fn observe_gain(baseline: &BTreeMap<String, u32>, current: &BTreeMap<String, u32>) -> bool {
    current
        .iter()
        .any(|(key, now)| baseline.get(key).is_none_or(|old| now > old))
}
