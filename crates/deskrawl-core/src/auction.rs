//! 拍卖行七类互斥分类与候选预筛纯函数（`docs/m14b-spec.md` 第 1–2 节）。
//!
//! 互斥规则（每件物品至多归入一类，便于勾选理解）：
//! 金条 → 开光石 → 传说缰绳（仅 Legendary）→ 套装符文（RuneSet=5）→ 宏伟符文（Legendary/Divine 符文）
//! → 黑雾装备（`IsBlackMist == true` 优先于神圣）→ 神圣装备（Divine=4）。
//! 强制保留名单优先于任何已勾选类别；锁定状态不作为排除条件（`gpc` 原生也不读锁定）。

use serde::{Deserialize, Serialize};

use crate::ItemCategory;

/// 拍卖行允许自动上传的七个类别（默认配置列表为空，即一个类别都不自动上传）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuctionCategory {
    /// 神圣装备。
    DivineEquipment,
    /// 黑雾装备。
    BlackMistEquipment,
    /// 符文套装。
    RuneSet,
    /// 宏伟符文。
    MagnificentRune,
    /// 传说缰绳。
    LegendaryRein,
    /// 开光石。
    RevealStone,
    /// 金条。
    GoldBar,
}

impl AuctionCategory {
    /// 全部七类。
    pub const ALL: [AuctionCategory; 7] = [
        Self::DivineEquipment,
        Self::BlackMistEquipment,
        Self::RuneSet,
        Self::MagnificentRune,
        Self::LegendaryRein,
        Self::RevealStone,
        Self::GoldBar,
    ];
}

/// 判断是否为传说品质（枚举值 3 或名称 `"Legendary"`）。
fn is_legendary(rarity: i32, rarity_name: Option<&str>) -> bool {
    rarity == 3 || rarity_name == Some("Legendary")
}

/// 判断是否为神圣品质（枚举值 4 或名称 `"Divine"`）。
fn is_divine(rarity: i32, rarity_name: Option<&str>) -> bool {
    rarity == 4 || rarity_name == Some("Divine")
}

/// 计算物品所属的唯一拍卖类别；不属于七类时返回 `None`。
#[must_use]
pub fn auction_category_of(
    category: ItemCategory,
    rarity: i32,
    rarity_name: Option<&str>,
    is_black_mist: Option<bool>,
) -> Option<AuctionCategory> {
    if category == ItemCategory::GoldBar {
        return Some(AuctionCategory::GoldBar);
    }
    if category == ItemCategory::RevealStone {
        return Some(AuctionCategory::RevealStone);
    }
    if category == ItemCategory::Rein && is_legendary(rarity, rarity_name) {
        return Some(AuctionCategory::LegendaryRein);
    }
    if category == ItemCategory::Rune {
        if rarity == 5 || rarity_name == Some("RuneSet") {
            return Some(AuctionCategory::RuneSet);
        }
        if is_legendary(rarity, rarity_name) || is_divine(rarity, rarity_name) {
            return Some(AuctionCategory::MagnificentRune);
        }
        return None;
    }
    if category == ItemCategory::Equipment {
        // 黑雾优先于神圣：同时黑雾且神圣归黑雾，避免只勾神圣时上传黑雾装备。
        if is_black_mist == Some(true) {
            return Some(AuctionCategory::BlackMistEquipment);
        }
        if is_divine(rarity, rarity_name) {
            return Some(AuctionCategory::DivineEquipment);
        }
    }
    None
}

/// 服务器未完结名额上限（已挂 + 本地在途 < 8）。
pub const MAX_AUCTION_OPEN_SLOTS: usize = 8;

/// 候选预筛输入（自动上传仅背包，手动上架同样要求当前在背包格）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuctionCandidateInput {
    /// 是否在背包（仓库须先取回）。
    pub in_inventory: bool,
    /// 背包格下标。
    pub slot_index: u32,
    /// 背包 `ItemUid`。
    pub uid: String,
    /// `gen.InstanceId`（空表示无独立服务器实例号）。
    pub instance_id: String,
    /// 细分类。
    pub category: ItemCategory,
    /// 品质数值。
    pub rarity: i32,
    /// 品质名。
    pub rarity_name: Option<String>,
    /// 黑雾标记。
    pub is_black_mist: Option<bool>,
    /// 基础物品资源键（与强制保留名单比对）。
    pub base_item_key: Option<String>,
    /// 目录商品 ID（与强制保留名单比对）。
    pub catalog_item_id: Option<String>,
    /// 是否已穿戴。
    pub worn: bool,
    /// 强化等级（原生要求 `<= 0`）。
    pub upgrade_level: i32,
    /// 孔位数（原生要求 `<= 0`）。
    pub socket_count: i32,
    /// 是否绑定（原生要求 `Bound == false`）。
    pub bound: bool,
    /// 服务器未完结 listing 数 + 本地已落盘在途数。
    pub open_slot_count: usize,
}

/// 预筛结果：要么给出类别与通过标记，要么给出稳定的跳过原因代码。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuctionCandidateDecision {
    /// 是否通过预筛（最终上传前组件仍会调用 `gpc` 复核）。
    pub eligible: bool,
    /// 所属拍卖类别（若有）。
    pub category: Option<AuctionCategory>,
    /// 跳过原因代码（`eligible == true` 时为 `None`）。
    pub skipped_reason: Option<String>,
}

/// 预筛一件物品（顺序严格遵循 `docs/m14b-spec.md` 第 2 节 1–6）。
#[must_use]
pub fn evaluate_auction_candidate(
    input: &AuctionCandidateInput,
    allowed: &[AuctionCategory],
    force_keep: &[String],
) -> AuctionCandidateDecision {
    let category = auction_category_of(
        input.category,
        input.rarity,
        input.rarity_name.as_deref(),
        input.is_black_mist,
    );
    let reject = |reason: &str| AuctionCandidateDecision {
        eligible: false,
        category,
        skipped_reason: Some(reason.to_owned()),
    };

    if !input.in_inventory {
        return reject("need_retrieve_from_storage");
    }
    if input.uid.is_empty() {
        return reject("empty_or_no_uid");
    }
    if input.worn {
        return reject("worn");
    }
    let keep_hit = force_keep.iter().any(|k| {
        input.base_item_key.as_deref() == Some(k.as_str())
            || input.catalog_item_id.as_deref() == Some(k.as_str())
            || k == &input.instance_id
    });
    if keep_hit {
        return reject("force_keep");
    }
    let Some(cat) = category else {
        return reject("category_not_in_seven");
    };
    if !allowed.contains(&cat) {
        return reject("category_not_allowed");
    }
    if input.instance_id.is_empty() {
        return reject("no_instance_id");
    }
    // 原生可交易硬条件预筛：锁定不在内（上传不改锁）。
    if input.upgrade_level > 0 || input.socket_count > 0 || input.bound {
        return reject("native_untradable");
    }
    if input.open_slot_count >= MAX_AUCTION_OPEN_SLOTS {
        return reject("auction_slots_full");
    }
    AuctionCandidateDecision {
        eligible: true,
        category: Some(cat),
        skipped_reason: None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    fn base_item() -> AuctionCandidateInput {
        AuctionCandidateInput {
            in_inventory: true,
            slot_index: 0,
            uid: "uid1".to_owned(),
            instance_id: "inst1".to_owned(),
            category: ItemCategory::Equipment,
            rarity: 4,
            rarity_name: Some("Divine".to_owned()),
            is_black_mist: Some(false),
            base_item_key: Some("sword".to_owned()),
            catalog_item_id: None,
            worn: false,
            upgrade_level: 0,
            socket_count: 0,
            bound: false,
            open_slot_count: 0,
        }
    }

    #[test]
    fn exclusive_category_priority() {
        assert_eq!(
            auction_category_of(ItemCategory::Equipment, 4, Some("Divine"), Some(true)),
            Some(AuctionCategory::BlackMistEquipment)
        );
        assert_eq!(
            auction_category_of(ItemCategory::Equipment, 4, Some("Divine"), Some(false)),
            Some(AuctionCategory::DivineEquipment)
        );
        assert_eq!(
            auction_category_of(ItemCategory::Rune, 5, Some("RuneSet"), None),
            Some(AuctionCategory::RuneSet)
        );
        assert_eq!(
            auction_category_of(ItemCategory::Rune, 3, Some("Legendary"), None),
            Some(AuctionCategory::MagnificentRune)
        );
        assert_eq!(
            auction_category_of(ItemCategory::Rein, 4, Some("Divine"), None),
            None,
            "神圣品质缰绳不归入传说缰绳类"
        );
        assert_eq!(
            auction_category_of(ItemCategory::Rein, 3, Some("Legendary"), None),
            Some(AuctionCategory::LegendaryRein)
        );
    }

    #[test]
    fn default_empty_allowed_zero_candidates_and_force_keep_wins() {
        let item = base_item();
        let d0 = evaluate_auction_candidate(&item, &[], &[]);
        assert!(!d0.eligible);
        assert_eq!(d0.skipped_reason.as_deref(), Some("category_not_allowed"));

        let allowed = [AuctionCategory::DivineEquipment];
        let forced = evaluate_auction_candidate(&item, &allowed, &["sword".to_owned()]);
        assert!(!forced.eligible);
        assert_eq!(forced.skipped_reason.as_deref(), Some("force_keep"));

        // 锁定不参与排除；强化/孔/绑定排除；无 InstanceId 报 no_instance_id。
        let mut locked_only = item.clone();
        locked_only.upgrade_level = 1;
        assert_eq!(
            evaluate_auction_candidate(&locked_only, &allowed, &[])
                .skipped_reason
                .as_deref(),
            Some("native_untradable")
        );

        let mut no_iid = item.clone();
        no_iid.instance_id = String::new();
        assert_eq!(
            evaluate_auction_candidate(&no_iid, &allowed, &[])
                .skipped_reason
                .as_deref(),
            Some("no_instance_id")
        );

        let mut full = item;
        full.open_slot_count = 8;
        assert_eq!(
            evaluate_auction_candidate(&full, &allowed, &[])
                .skipped_reason
                .as_deref(),
            Some("auction_slots_full")
        );
    }
}
