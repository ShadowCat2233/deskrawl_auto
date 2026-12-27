//! 宝石 / 符文 / 装备合成材料纯规划器（`docs/m14a-spec.md` 第 3.2 节、M15 可变槽位扩展）。
//!
//! 纯计算：不读内存、不做 I/O。按实时配方的 `count`（协议允许 1–10 个互异背包格）规划单批材料，
//! 绝不把不足 `count` 件的材料补满提交；不足时返回空批次。

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::ItemCategory;

/// 合成类别（分别受 `gem_cube_enabled` / `rune_cube_enabled` / `equip_cube_enabled` 独立开关控制）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CubeKind {
    /// 宝石合成。
    Gem,
    /// 符文合成。
    Rune,
    /// 装备合成。
    Equip,
}

impl CubeKind {
    fn matches_category(self, cat: ItemCategory) -> bool {
        match self {
            Self::Gem => cat == ItemCategory::Gem,
            Self::Rune => cat == ItemCategory::Rune,
            Self::Equip => cat == ItemCategory::Equipment,
        }
    }
}

/// `M14Query::CubeRecipes` 单条配方视图。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CubeRecipeView {
    /// 输入稀有度或基础资源名标识。
    pub from: String,
    /// 输出稀有度或类别文本标识。
    pub to: String,
    /// 原生材料个数要求；只有 `== 9` 才由 `CubeTransmute` 执行。
    pub count: i32,
    /// 成功率（0.0..=1.0 原样透传展示）。
    pub chance: f64,
    /// 单次金币花费。
    pub gold_cost: i64,
    /// 材料最低物品等级。
    pub min_item_level: i32,
}

/// 一个候选背包格（由宿主从外部只读快照与实例详情构造）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CubeCandidateItem {
    /// 背包格下标。
    pub slot_index: u32,
    /// 背包 `ItemUid`。
    pub uid: String,
    /// 细分类（宝石 / 符文 / 装备）。
    pub category: ItemCategory,
    /// 基础物品资源名（同名神圣配方核对用）。
    pub base_item_key: Option<String>,
    /// 品质枚举数值。
    pub rarity: i32,
    /// 品质名（如 `"Legendary"`、`"Divine"`）；缺失时不得作为同名品质批次匹配。
    pub rarity_name: Option<String>,
    /// 物品等级。
    pub item_level: i32,
    /// 槽位锁定或实例锁定。
    pub locked: bool,
    /// 槽位数量（`<= 0` 跳过）。
    pub count: i64,
    /// 强化等级（缺失视为 0，由调用方保守填充）。
    pub upgrade_level: i32,
    /// 强化尝试次数（缺失视为 0）。
    pub upgrade_attempts: i32,
    /// 孔位数（缺失视为 0）。
    pub socket_count: i32,
    /// 是否命中不可关闭的硬保护谓词。
    pub hard_protected: bool,
}

impl CubeCandidateItem {
    fn invested(&self) -> bool {
        self.upgrade_level > 0 || self.upgrade_attempts > 0 || self.socket_count > 0
    }
}

/// 材料纯规划输入。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CubePlanInput {
    /// 合成类别。
    pub kind: CubeKind,
    /// 当前背包候选物品列表。
    pub items: Vec<CubeCandidateItem>,
    /// 原生只读配方列表。
    pub recipes: Vec<CubeRecipeView>,
    /// 当前金币余额。
    pub gold: i64,
    /// 已穿戴（角色与仆从装备槽）uid 集合。
    pub worn_uids: HashSet<String>,
    /// 用户强制保留 uid 集合。
    pub force_keep_uids: HashSet<String>,
    /// 目标配方 `from` 过滤（`None` 表示按配方列表顺序自动选首个可成批配方）。
    pub target_from: Option<String>,
    /// 高级选项：显式允许把已投资装备放入普通材料（默认 `false`，神圣同名规则仍优先限制）。
    #[serde(default)]
    pub allow_invested: bool,
    /// 跳过合成的符文基础资源键（仅 `CubeKind::Rune` 生效；命中者不作材料）。
    #[serde(default)]
    pub skip_base_keys: HashSet<String>,
    /// 允许消耗锁定物品（默认 `false`；为 `true` 时锁定物品可作材料，批次在 `locked_slots` 标出待解锁槽位，强制保留与硬保护仍优先）。
    #[serde(default)]
    pub allow_consume_locked: bool,
    /// 命中已启用规则的物品 `ItemUid` 集合（由宿主只读预演得出）。
    #[serde(default)]
    pub rule_matched_uids: HashSet<String>,
    /// 命中规则的物品是否参与合成（默认 `false`：命中规则的物品排除，绝不误消耗）。
    #[serde(default)]
    pub rule_matched_participate: bool,
}

/// 一个 9 件合成批次。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CubeBatch {
    /// 选中的配方。
    pub recipe: CubeRecipeView,
    /// 9 个互异背包格下标（按格号升序）。
    pub slots: Vec<u32>,
    /// 与 `slots` 一一对应的 9 个 `ItemUid`。
    pub uids: Vec<String>,
    /// 分组一致性标识（品质名或同名基础资源键）。
    pub group_label: String,
    /// 选择后预计剩余金币（仅预算参考，实际由原生扣除结果为准）。
    pub gold_after_estimate: i64,
    /// 批次内当前处于锁定状态、执行前须解锁的背包格下标（升序；`allow_consume_locked` 且确实命中锁定物品时非空）。
    #[serde(default)]
    pub locked_slots: Vec<u32>,
}

/// 被跳过的非 9 槽配方说明。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedRecipeNote {
    /// 配方 `from`。
    pub from: String,
    /// 配方 `to`。
    pub to: String,
    /// 原生 `count` 值。
    pub count: i32,
    /// 固定为 `"unsupported_slot_count"`。
    pub reason: String,
}

/// 候选排除原因统计（不泄露任何内存地址）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkipReasonCount {
    /// 原因代码。
    pub reason: String,
    /// 物品件数。
    pub count: usize,
}

/// 材料规划结果：至多一个 9 件批次，未凑齐时 `batch == None` 并给出原因。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CubePlanResult {
    /// 规划出的 9 件批次；不足 9 件或金币不足时为 `None`（绝不部分提交）。
    pub batch: Option<CubeBatch>,
    /// 已按配方过滤后最接近成批的一组已有多少件合格材料。
    pub best_group_ready: usize,
    /// 未产出批次时的中文原因说明。
    pub reason: Option<String>,
    /// 因 `count != 9` 被跳过的配方列表。
    pub unsupported_recipes: Vec<SkippedRecipeNote>,
    /// 通用排除原因计数。
    pub skipped_summary: Vec<SkipReasonCount>,
}

/// 规划单批 9 件材料合成。
#[must_use]
pub fn plan_cube_batch(input: &CubePlanInput) -> CubePlanResult {
    let mut skip_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut unsupported_recipes = Vec::new();

    let mut bump = |reason: &str| {
        *skip_counts.entry(reason.to_owned()).or_insert(0) += 1;
    };

    // 1. 先过滤材料通用排除项（锁定 / 穿戴 / 强制保留 / 硬保护 / 已投资 / 类别不符）。
    let mut eligible: Vec<&CubeCandidateItem> = Vec::new();
    for item in &input.items {
        if item.count <= 0 || item.uid.is_empty() {
            bump("empty_or_zero_count");
        } else if input.worn_uids.contains(&item.uid) {
            bump("worn");
        } else if input.force_keep_uids.contains(&item.uid) {
            bump("force_keep");
        } else if item.hard_protected {
            bump("hard_protection");
        } else if item.locked && !input.allow_consume_locked {
            bump("locked");
        } else if !input.kind.matches_category(item.category) {
            bump("category_mismatch");
        } else if input.kind == CubeKind::Rune
            && item
                .base_item_key
                .as_deref()
                .is_some_and(|base| input.skip_base_keys.contains(base))
        {
            bump("skip_rune_base");
        } else if input.rule_matched_uids.contains(&item.uid) && !input.rule_matched_participate {
            bump("rule_matched");
        } else if item.invested() && !input.allow_invested {
            bump("invested");
        } else {
            eligible.push(item);
        }
    }

    // 2. 遍历配方（target_from 优先过滤），仅考虑 count == 9 的配方。
    let mut best_group_ready = 0usize;
    let mut saw_level_short = false;
    for recipe in &input.recipes {
        if let Some(want) = &input.target_from
            && recipe.from != *want
        {
            continue;
        }
        if !(1..=10).contains(&recipe.count) {
            unsupported_recipes.push(SkippedRecipeNote {
                from: recipe.from.clone(),
                to: recipe.to.clone(),
                count: recipe.count,
                reason: "unsupported_slot_count".to_owned(),
            });
            continue;
        }
        let need = recipe.count as usize;
        if recipe.gold_cost < 0 || input.gold < recipe.gold_cost {
            // 记录金币不足但仍统计材料组，便于界面提示缺材料还是缺金币。
            best_group_ready = best_group_ready.max(
                count_recipe_group(input.kind, recipe, &eligible, input.target_from.as_deref())
                    .len(),
            );
            continue;
        }

        let groups = group_by_rarity(input.kind, recipe, &eligible);
        let mut groups_sorted: Vec<(GroupKey, Vec<&CubeCandidateItem>)> =
            groups.into_iter().collect();
        // 稳定排序：优先凑满组，再按组键字典序，保证离线结果确定。
        groups_sorted.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));

        for (gkey, mut members) in groups_sorted {
            best_group_ready = best_group_ready.max(members.len());
            let low_level = members
                .iter()
                .filter(|m| m.item_level < recipe.min_item_level)
                .count();
            if low_level > 0 && members.len() >= need {
                saw_level_short = true;
            }
            members.retain(|m| m.item_level >= recipe.min_item_level);
            if members.len() < need {
                continue;
            }
            members.sort_by_key(|m| m.slot_index);
            let chosen: Vec<&CubeCandidateItem> = members.into_iter().take(need).collect();
            let slots: Vec<u32> = chosen.iter().map(|m| m.slot_index).collect();
            let uids: Vec<String> = chosen.iter().map(|m| m.uid.clone()).collect();
            let mut locked_slots: Vec<u32> = chosen
                .iter()
                .filter(|m| m.locked)
                .map(|m| m.slot_index)
                .collect();
            locked_slots.sort_unstable();
            locked_slots.dedup();
            let skipped_summary = skip_counts
                .into_iter()
                .map(|(reason, count)| SkipReasonCount { reason, count })
                .collect();
            return CubePlanResult {
                batch: Some(CubeBatch {
                    recipe: recipe.clone(),
                    slots,
                    uids,
                    group_label: gkey.label.clone(),
                    gold_after_estimate: input.gold - recipe.gold_cost,
                    locked_slots,
                }),
                best_group_ready,
                reason: None,
                unsupported_recipes,
                skipped_summary,
            };
        }
    }

    let skipped_summary = skip_counts
        .into_iter()
        .map(|(reason, count)| SkipReasonCount { reason, count })
        .collect();
    let reason = if best_group_ready == 0 {
        "没有符合当前配方与保护规则的材料".to_owned()
    } else if best_group_ready < 10 {
        format!("同组合格材料仅 {best_group_ready} 件，不足配方所需件数不部分提交")
    } else if saw_level_short {
        "同组材料等级未全部达到 minItemLevel".to_owned()
    } else {
        "金币不足或未找到满足金币预算的配方".to_owned()
    };

    CubePlanResult {
        batch: None,
        best_group_ready,
        reason: Some(reason),
        unsupported_recipes,
        skipped_summary,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct GroupKey {
    label: String,
}

fn item_matches_recipe(item: &CubeCandidateItem, from: &str) -> Option<GroupKey> {
    // 装备品质与黑雾同名标识：稀有度文本匹配时归品质组；基础资源键匹配时归同名组（神圣同名要求）。
    let rarity_match = item.rarity_name.as_deref() == Some(from);
    let base_match = item.base_item_key.as_deref() == Some(from);
    if rarity_match {
        return Some(GroupKey {
            label: from.to_owned(),
        });
    }
    if base_match {
        return Some(GroupKey {
            label: format!("base:{from}"),
        });
    }
    None
}

fn is_divine_item(item: &CubeCandidateItem) -> bool {
    item.rarity_name.as_deref() == Some("Divine") || item.rarity == 4
}

fn group_by_rarity<'a>(
    kind: CubeKind,
    recipe: &CubeRecipeView,
    eligible: &[&'a CubeCandidateItem],
) -> BTreeMap<GroupKey, Vec<&'a CubeCandidateItem>> {
    let mut out: BTreeMap<GroupKey, Vec<&'a CubeCandidateItem>> = BTreeMap::new();
    for item in eligible {
        // 神圣装备不作普通材料：只有配方 `from` 精确等于其基础资源键（同名神圣合成）才允许。
        if kind == CubeKind::Equip
            && is_divine_item(item)
            && item.base_item_key.as_deref() != Some(recipe.from.as_str())
        {
            continue;
        }
        if let Some(gkey) = item_matches_recipe(item, &recipe.from) {
            out.entry(gkey).or_default().push(*item);
        }
    }
    out
}

fn count_recipe_group<'a>(
    kind: CubeKind,
    recipe: &CubeRecipeView,
    eligible: &[&'a CubeCandidateItem],
    _target_from: Option<&str>,
) -> Vec<&'a CubeCandidateItem> {
    let groups = group_by_rarity(kind, recipe, eligible);
    groups
        .into_values()
        .map(|mut v| {
            v.retain(|m| m.item_level >= recipe.min_item_level);
            v
        })
        .max_by_key(|v| v.len())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    fn item(
        slot: u32,
        uid: &str,
        cat: ItemCategory,
        rarity: &str,
        level: i32,
    ) -> CubeCandidateItem {
        CubeCandidateItem {
            slot_index: slot,
            uid: uid.to_owned(),
            category: cat,
            base_item_key: Some(format!("base_{rarity}")),
            rarity: 3,
            rarity_name: Some(rarity.to_owned()),
            item_level: level,
            locked: false,
            count: 1,
            upgrade_level: 0,
            upgrade_attempts: 0,
            socket_count: 0,
            hard_protected: false,
        }
    }

    fn recipe(from: &str, count: i32, gold: i64, min_level: i32) -> CubeRecipeView {
        CubeRecipeView {
            from: from.to_owned(),
            to: "next".to_owned(),
            count,
            chance: 0.95,
            gold_cost: gold,
            min_item_level: min_level,
        }
    }

    #[test]
    fn gem_batch_picks_9_same_rarity_and_skips_protections() {
        let mut items: Vec<_> = (0..16)
            .map(|i| item(i, &format!("g{i}"), ItemCategory::Gem, "Rare", 50))
            .collect();
        items[0].locked = true;
        items[1].count = 0;
        let worn = HashSet::from(["g2".to_owned()]);
        let keep = HashSet::from(["g3".to_owned()]);
        items[4].hard_protected = true;
        items[5].upgrade_level = 1;

        let input = CubePlanInput {
            kind: CubeKind::Gem,
            items,
            recipes: vec![recipe("Rare", 9, 120, 40)],
            gold: 500,
            worn_uids: worn,
            force_keep_uids: keep,
            target_from: None,
            allow_invested: false,
            skip_base_keys: HashSet::new(),
            allow_consume_locked: false,
            rule_matched_uids: HashSet::new(),
            rule_matched_participate: false,
        };
        let out = plan_cube_batch(&input);
        let b = out.batch.expect("should form batch");
        assert_eq!(b.slots.len(), 9);
        let expected: Vec<u32> = (6..15).collect();
        assert_eq!(b.slots, expected, "排除前 6 件后从格 6 开始取 9 件");
        assert_eq!(b.gold_after_estimate, 380);

        // 只剩 8 件时绝不部分提交。
        let input8 = CubePlanInput {
            items: input
                .items
                .iter()
                .filter(|i| i.slot_index >= 6 && i.slot_index <= 13)
                .cloned()
                .collect(),
            ..input
        };
        let out8 = plan_cube_batch(&input8);
        assert!(out8.batch.is_none());
        assert_eq!(out8.best_group_ready, 8);
    }

    #[test]
    fn non_nine_recipe_never_padded_and_gold_budget_respected() {
        let items: Vec<_> = (0..12)
            .map(|i| {
                item(
                    i,
                    &format!("u{i}"),
                    ItemCategory::Equipment,
                    "Legendary",
                    800,
                )
            })
            .collect();
        let input = CubePlanInput {
            kind: CubeKind::Equip,
            items,
            recipes: vec![
                recipe("Legendary", 12, 10, 800),
                recipe("Legendary", 9, 2000, 800),
            ],
            gold: 100,
            worn_uids: HashSet::new(),
            force_keep_uids: HashSet::new(),
            target_from: None,
            allow_invested: false,
            skip_base_keys: HashSet::new(),
            allow_consume_locked: false,
            rule_matched_uids: HashSet::new(),
            rule_matched_participate: false,
        };
        let out = plan_cube_batch(&input);
        assert!(out.batch.is_none(), "金币不足不得出批次");
        assert_eq!(out.unsupported_recipes.len(), 1);
        assert_eq!(out.unsupported_recipes[0].reason, "unsupported_slot_count");

        // 3 合 1 配方（同名神圣→远古神圣）按 count=3 出 3 槽批次。
        let triple = CubePlanInput {
            gold: 1000,
            items: (0..5)
                .map(|i| {
                    let mut it = item(i, &format!("t{i}"), ItemCategory::Equipment, "Divine", 900);
                    it.base_item_key = Some("sword_a".to_owned());
                    it.rarity = 4;
                    it
                })
                .collect(),
            recipes: vec![recipe("sword_a", 3, 500, 1)],
            ..input.clone()
        };
        let triple_out = plan_cube_batch(&triple);
        let b = triple_out.batch.expect("3 件同名配方应成批");
        assert_eq!(b.slots.len(), 3);
        assert_eq!(b.slots, vec![0, 1, 2]);
        assert_eq!(b.uids.len(), 3);

        // 有金币但 minItemLevel 不满足也不出批次。
        let low = CubePlanInput {
            gold: 5000,
            items: (0..9)
                .map(|i| {
                    item(
                        i,
                        &format!("low{i}"),
                        ItemCategory::Equipment,
                        "Legendary",
                        799,
                    )
                })
                .collect(),
            recipes: vec![recipe("Legendary", 9, 100, 800)],
            ..input.clone()
        };
        assert!(plan_cube_batch(&low).batch.is_none());
    }

    #[test]
    fn divine_only_allowed_in_named_base_recipe() {
        let mut items: Vec<_> = (0..9)
            .map(|i| {
                let mut it = item(i, &format!("d{i}"), ItemCategory::Equipment, "Divine", 900);
                it.base_item_key = Some("sword_a".to_owned());
                it.rarity = 4;
                it
            })
            .collect();
        let by_rarity = CubePlanInput {
            kind: CubeKind::Equip,
            items: items.clone(),
            recipes: vec![recipe("Divine", 9, 100, 1)],
            gold: 1000,
            worn_uids: HashSet::new(),
            force_keep_uids: HashSet::new(),
            target_from: None,
            allow_invested: false,
            skip_base_keys: HashSet::new(),
            allow_consume_locked: false,
            rule_matched_uids: HashSet::new(),
            rule_matched_participate: false,
        };
        assert!(
            plan_cube_batch(&by_rarity).batch.is_none(),
            "神圣不可作普通品质材料"
        );

        let by_base = CubePlanInput {
            recipes: vec![recipe("sword_a", 9, 100, 1)],
            ..by_rarity
        };
        assert!(
            plan_cube_batch(&by_base).batch.is_some(),
            "同名基础资源配方允许神圣材料"
        );

        items[0].socket_count = 1;
        let invested_named = CubePlanInput {
            recipes: vec![recipe("sword_a", 9, 100, 1)],
            items,
            ..by_base
        };
        assert!(
            plan_cube_batch(&invested_named).batch.is_none(),
            "有孔装备默认排除"
        );
    }
    #[test]
    fn skip_rune_bases_excludes_listed_runes() {
        let items: Vec<_> = (0..12)
            .map(|i| {
                let mut it = item(i, &format!("r{i}"), ItemCategory::Rune, "RuneSet", 100);
                it.base_item_key = Some(if i < 6 {
                    format!("rune_skip_{i}")
                } else {
                    format!("rune_keep_{i}")
                });
                it
            })
            .collect();
        let mut input = CubePlanInput {
            kind: CubeKind::Rune,
            items,
            recipes: vec![recipe("RuneSet", 6, 500, 0)],
            gold: 10_000,
            worn_uids: HashSet::new(),
            force_keep_uids: HashSet::new(),
            target_from: None,
            allow_invested: false,
            skip_base_keys: HashSet::new(),
            allow_consume_locked: false,
            rule_matched_uids: HashSet::new(),
            rule_matched_participate: false,
        };
        let skipped: HashSet<String> = (0..6).map(|i| format!("rune_skip_{i}")).collect();
        input.skip_base_keys = skipped;
        let out = plan_cube_batch(&input);
        let b = out.batch.expect("剩余的 6 件可成批");
        assert_eq!(b.slots, vec![6, 7, 8, 9, 10, 11]);
        assert!(
            out.skipped_summary
                .iter()
                .any(|c| c.reason == "skip_rune_base" && c.count == 6)
        );
        let mut equip = input.clone();
        equip.kind = CubeKind::Equip;
        assert!(
            plan_cube_batch(&equip).batch.is_none(),
            "装备类不匹配符文类别"
        );
    }

    #[test]
    fn locked_items_require_allow_consume_locked_and_report_slots() {
        let make = |consume: bool| {
            let mut items: Vec<_> = (0..4)
                .map(|i| {
                    item(
                        i,
                        &format!("l{i}"),
                        ItemCategory::Equipment,
                        "Legendary",
                        900,
                    )
                })
                .collect();
            items[1].locked = true;
            items[2].locked = true;
            items[2].hard_protected = true;
            CubePlanInput {
                kind: CubeKind::Equip,
                items,
                recipes: vec![recipe("Legendary", 3, 100, 1)],
                gold: 1000,
                worn_uids: HashSet::new(),
                force_keep_uids: HashSet::new(),
                target_from: None,
                allow_invested: false,
                skip_base_keys: HashSet::new(),
                allow_consume_locked: consume,
                rule_matched_uids: HashSet::new(),
                rule_matched_participate: false,
            }
        };
        let denied = plan_cube_batch(&make(false));
        assert!(denied.batch.is_none());
        assert!(denied.skipped_summary.iter().any(|c| c.reason == "locked"));
        assert!(
            denied
                .skipped_summary
                .iter()
                .any(|c| c.reason == "hard_protection")
        );

        let allowed = plan_cube_batch(&make(true));
        let b = allowed.batch.expect("3 件可成批（排除硬保护）");
        assert_eq!(b.slots, vec![0, 1, 3]);
        assert_eq!(b.locked_slots, vec![1]);
    }

    #[test]
    fn rule_matched_items_excluded_unless_participating() {
        let mk = |participate: bool| CubePlanInput {
            kind: CubeKind::Gem,
            items: (0..5)
                .map(|i| item(i, &format!("u{i}"), ItemCategory::Gem, "Rare", 80))
                .collect(),
            recipes: vec![recipe("Rare", 3, 100, 0)],
            gold: 1000,
            worn_uids: HashSet::new(),
            force_keep_uids: HashSet::new(),
            target_from: None,
            allow_invested: false,
            skip_base_keys: HashSet::new(),
            allow_consume_locked: false,
            rule_matched_uids: HashSet::from(["u0".to_owned(), "u1".to_owned()]),
            rule_matched_participate: participate,
        };
        let excluded = plan_cube_batch(&mk(false));
        let b = excluded.batch.expect("剩余 u2/u3/u4 三件可成批");
        assert_eq!(b.slots, vec![2, 3, 4]);
        assert!(
            excluded
                .skipped_summary
                .iter()
                .any(|c| c.reason == "rule_matched" && c.count == 2)
        );

        let included = plan_cube_batch(&mk(true));
        let b2 = included.batch.expect("全部参与时取前三件");
        assert_eq!(b2.slots, vec![0, 1, 2]);
    }
}
