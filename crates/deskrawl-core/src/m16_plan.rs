//! M16 纯规划器：宝石 10 合 1 制作规划与按等级技能预设规划（`docs/m16-spec.md` 第 4 节）。
//!
//! 无 I/O、无系统调用：只根据传入的只读快照摘要计算下一步计划。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// 制作材料视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CraftIngredientView {
    /// 材料物品资源名 `asset`。
    pub asset: String,
    /// 数量。
    pub amount: i32,
}

/// 制作配方视图（对应组件 `M16Query(CraftRecipes)` 的单项摘要）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CraftRecipeView {
    /// 产出物品资源名 `asset`。
    pub output_asset: String,
    /// 单次产出数量。
    pub output_qty: i32,
    /// 金币成本。
    pub gold_cost: i64,
    /// 查询时刻的可制作纯检查结果。
    #[serde(default)]
    pub can_craft: bool,
    /// 材料列表。
    pub ingredients: Vec<CraftIngredientView>,
}

/// 宝石 10 合 1 规划输入。
#[derive(Debug, Clone, PartialEq)]
pub struct GemRecipePlanInput<'a> {
    /// 实机全部配方列表。
    pub recipes: &'a [CraftRecipeView],
    /// 目标产出宝石 `output_asset`。
    pub output_asset: &'a str,
    /// 背包内按 `asset` 聚合的材料总持有数（只含背包，不含仓库）。
    pub inventory_counts: &'a BTreeMap<String, i64>,
    /// 当前金币。
    pub gold: i64,
    /// 保留金币（动用金币下限）。
    pub reserve_gold: i64,
    /// 本次最多执行次数（调用方限制在 1..=10）。
    pub max_times: u32,
}

/// 宝石制作计划。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GemRecipePlan {
    /// 是否可执行（`times > 0`）。
    pub executable: bool,
    /// 计划执行次数（每次按 `count=1` 逐步执行并回读）。
    pub times: u32,
    /// 选中的配方（未找到时 `None`）。
    pub recipe: Option<CraftRecipeView>,
    /// 不可执行时的原因码（可执行时为 `None`）。
    pub reason: Option<String>,
    /// 输入材料在背包的持有数。
    pub material_before: i64,
    /// 当前金币。
    pub gold_before: i64,
}

/// 宝石 10 合 1 规划：只选“单材料 ×10、产出同系宝石”的唯一配方。
pub fn plan_gem_recipe(input: &GemRecipePlanInput<'_>) -> GemRecipePlan {
    let matches: Vec<&CraftRecipeView> = input
        .recipes
        .iter()
        .filter(|r| {
            r.output_asset == input.output_asset
                && r.output_qty == 1
                && r.gold_cost >= 0
                && r.ingredients.len() == 1
                && r.ingredients[0].amount == 10
                && r.ingredients[0].asset != r.output_asset
        })
        .collect();
    let Some(first) = matches.first().copied() else {
        return GemRecipePlan {
            executable: false,
            times: 0,
            recipe: None,
            reason: Some("no_gem_10in1_recipe".to_owned()),
            material_before: 0,
            gold_before: input.gold,
        };
    };
    let ing_asset = &first.ingredients[0].asset;
    let material_before = input
        .inventory_counts
        .get(ing_asset)
        .copied()
        .unwrap_or(0)
        .max(0);
    let base = GemRecipePlan {
        executable: false,
        times: 0,
        recipe: Some(first.clone()),
        reason: None,
        material_before,
        gold_before: input.gold,
    };
    if matches.len() != 1 {
        return GemRecipePlan {
            reason: Some("ambiguous_recipe".to_owned()),
            ..base
        };
    }
    let cap = i64::from(input.max_times.min(10));
    let by_mat = material_before / 10;
    let spendable_gold = input.gold.saturating_sub(input.reserve_gold).max(0);
    let by_gold = if first.gold_cost <= 0 {
        cap
    } else {
        spendable_gold / first.gold_cost
    };
    let n = cap.min(by_mat).min(by_gold);
    if n <= 0 {
        let reason = if by_mat < 1 {
            "insufficient_material"
        } else if by_gold < 1 {
            "insufficient_gold_after_reserve"
        } else {
            "max_times_zero"
        };
        return GemRecipePlan {
            reason: Some(reason.to_owned()),
            ..base
        };
    }
    GemRecipePlan {
        executable: true,
        times: n.min(cap) as u32,
        reason: None,
        ..base
    }
}

/// 单个技能预设配置（4 个槽位，空串 `""` 表示该槽保持当前不变）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillPreset {
    /// 预设名称。
    pub name: String,
    /// 最低角色等级（1..=200）。
    pub min_player_level: i32,
    /// 4 个槽位对应的技能 key（`""` 表示保持当前槽位不变）。
    pub slots: [String; 4],
}

/// 实机技能状态视图（对应组件 `M16Query(AbilityBook)` 的 `abilities[]` 项）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AbilityStateView {
    /// 技能字典 key。
    pub key: String,
    /// 显示名。
    #[serde(default)]
    pub name: String,
    /// 学习/装配等级需求。
    pub level_req: i32,
    /// 是否已学习。
    pub learned: bool,
    /// 已学习等级。
    #[serde(default)]
    pub learned_level: i32,
    /// 当前装备所在槽位（-1 表示未装备，0..=3 为槽位号）。
    #[serde(default)]
    pub equipped_slot: i64,
}

/// 技能装备步骤。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillEquipStep {
    /// 槽位索引（0..=3）。
    pub slot: u32,
    /// 目标技能 key。
    pub ability_key: String,
    /// 当前槽位技能 key（空串表示当前为空槽）。
    pub previous_key: String,
}

/// 技能预设规划结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillPresetPlan {
    /// 选中的预设名（无完全可执行预设时为 `None`）。
    pub preset: Option<String>,
    /// 状态：`planned` / `already_active` / `no_executable_preset`。
    pub status: String,
    /// 需要执行的单槽步骤（只列与当前槽不同的非空槽）。
    pub steps: Vec<SkillEquipStep>,
}

fn preset_valid(p: &SkillPreset) -> bool {
    if p.name.trim().is_empty() || !(1..=200).contains(&p.min_player_level) {
        return false;
    }
    let mut seen = BTreeMap::new();
    for s in &p.slots {
        if s.is_empty() {
            continue;
        }
        if seen.insert(s.as_str(), ()).is_some() {
            return false;
        }
    }
    true
}

/// 按解锁等级自动切换规划：候选按 `min_player_level` 降序、同等级按配置顺序取第一个**完全可执行**预设。
pub fn plan_skill_preset(
    player_level: i32,
    presets: &[SkillPreset],
    ability_states: &[AbilityStateView],
    current_slots: &[String; 4],
) -> SkillPresetPlan {
    let state_of = |key: &str| ability_states.iter().find(|a| a.key == key);
    let mut candidates: Vec<(usize, &SkillPreset)> = presets
        .iter()
        .enumerate()
        .filter(|(_, p)| preset_valid(p) && p.min_player_level <= player_level)
        .filter(|(_, p)| {
            p.slots.iter().all(|s| {
                if s.is_empty() {
                    return true;
                }
                state_of(s).is_some_and(|a| a.learned && a.level_req <= player_level)
            })
        })
        .collect();
    candidates.sort_by(|(ia, a), (ib, b)| {
        b.min_player_level
            .cmp(&a.min_player_level)
            .then_with(|| ia.cmp(ib))
    });
    let Some((_, chosen)) = candidates.first() else {
        return SkillPresetPlan {
            preset: None,
            status: "no_executable_preset".to_owned(),
            steps: Vec::new(),
        };
    };
    let steps: Vec<SkillEquipStep> = chosen
        .slots
        .iter()
        .enumerate()
        .filter(|(slot, key)| !key.is_empty() && key.as_str() != current_slots[*slot].as_str())
        .map(|(slot, key)| SkillEquipStep {
            slot: slot as u32,
            ability_key: key.clone(),
            previous_key: current_slots[slot].clone(),
        })
        .collect();
    let status = if steps.is_empty() {
        "already_active"
    } else {
        "planned"
    };
    SkillPresetPlan {
        preset: Some(chosen.name.clone()),
        status: status.to_owned(),
        steps,
    }
}

/// 神秘商人报价条目（供自动购买规划）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MerchantBuyQuote {
    /// 商品基础资源名 `asset`（`baseItemId`）。
    pub base_item_id: String,
    /// 部位字符串。
    #[serde(default)]
    pub slot: String,
    /// 报价单价。
    pub price: i64,
}

/// 自动购买规划出的单件步骤。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MerchantBuyStep {
    /// 商品基础资源名 `asset`。
    pub base_item_id: String,
    /// 部位字符串。
    pub slot: String,
    /// 规划时报价（执行时作为组件 `max_unit_price` 上限，防涨价多扣）。
    pub quoted_price: i64,
}

/// 神秘商人单件自动购买预算规划（纯函数，保留线 + 单价上限 + 件数上限）。
///
/// 每轮从报价顺序中选第一个 `price > 0 && price <= max_unit_price && price <= 剩余可用预算` 的报价，
/// 直到选满 `max_count` 或一轮内没有任何报价负担得起。
#[must_use]
pub fn plan_merchant_buy_steps(
    quotes: &[MerchantBuyQuote],
    budget: i64,
    reserve: i64,
    max_count: u32,
    max_unit_price: i64,
) -> Vec<MerchantBuyStep> {
    let mut spendable = (budget.saturating_sub(reserve)).max(0);
    let cap = max_count.clamp(1, 20);
    let valid: Vec<&MerchantBuyQuote> = quotes
        .iter()
        .filter(|q| {
            !q.base_item_id.is_empty()
                && q.price > 0
                && q.price <= max_unit_price
                && q.base_item_id.len() <= 96
        })
        .collect();
    let mut steps = Vec::new();
    loop {
        if steps.len() >= cap as usize {
            break;
        }
        let Some(pick) = valid.iter().find(|q| q.price <= spendable) else {
            break;
        };
        spendable -= pick.price;
        steps.push(MerchantBuyStep {
            base_item_id: pick.base_item_id.clone(),
            slot: pick.slot.clone(),
            quoted_price: pick.price,
        });
    }
    steps
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn gem_recipes() -> Vec<CraftRecipeView> {
        serde_json::from_value(json!([
            {"output_asset": "GemRuby2", "output_qty": 1, "gold_cost": 300, "ingredients": [{"asset": "GemRuby1", "amount": 10}]},
            {"output_asset": "GemRuby3", "output_qty": 1, "gold_cost": 1300, "ingredients": [{"asset": "GemRuby2", "amount": 10}]},
            {"output_asset": "Potion", "output_qty": 2, "gold_cost": 50, "ingredients": [{"asset": "Herb", "amount": 3}]}
        ]))
        .unwrap()
    }

    #[test]
    fn gem_recipe_respects_material_gold_and_times_caps() {
        let recipes = gem_recipes();
        let mut counts = BTreeMap::new();
        counts.insert("GemRuby1".to_owned(), 35);
        // 材料够 3 次，预算只够 2 次（金币 800，保留 200，剩 600 → 2 次）
        let p1 = plan_gem_recipe(&GemRecipePlanInput {
            recipes: &recipes,
            output_asset: "GemRuby2",
            inventory_counts: &counts,
            gold: 800,
            reserve_gold: 200,
            max_times: 5,
        });
        assert_eq!(p1.times, 2);
        assert!(p1.executable);
        assert_eq!(p1.recipe.as_ref().unwrap().gold_cost, 300);

        // 金币不足但材料足够
        let p2 = plan_gem_recipe(&GemRecipePlanInput {
            recipes: &recipes,
            output_asset: "GemRuby2",
            inventory_counts: &counts,
            gold: 400,
            reserve_gold: 200,
            max_times: 10,
        });
        assert_eq!(
            p2.reason.as_deref(),
            Some("insufficient_gold_after_reserve")
        );

        // 材料不足
        let mut low = BTreeMap::new();
        low.insert("GemRuby1".to_owned(), 9);
        let p3 = plan_gem_recipe(&GemRecipePlanInput {
            recipes: &recipes,
            output_asset: "GemRuby2",
            inventory_counts: &low,
            gold: 10_000,
            reserve_gold: 0,
            max_times: 10,
        });
        assert_eq!(p3.reason.as_deref(), Some("insufficient_material"));

        // 非 10 合 1 配方不匹配
        let p4 = plan_gem_recipe(&GemRecipePlanInput {
            recipes: &recipes,
            output_asset: "Potion",
            inventory_counts: &counts,
            gold: 10_000,
            reserve_gold: 0,
            max_times: 10,
        });
        assert_eq!(p4.reason.as_deref(), Some("no_gem_10in1_recipe"));
    }

    #[test]
    fn skill_preset_skips_locked_and_picks_highest_fully_executable() {
        let abilities: Vec<AbilityStateView> = serde_json::from_value(json!([
            {"key": "Valiant Strike", "name": "VS", "level_req": 1, "learned": true, "learned_level": 1},
            {"key": "Flame Strike", "name": "FS", "level_req": 5, "learned": true, "learned_level": 1},
            {"key": "Cleave", "name": "Cl", "level_req": 15, "learned": false, "learned_level": 0}
        ]))
        .unwrap();
        let presets = vec![
            SkillPreset {
                name: "低级".to_owned(),
                min_player_level: 1,
                slots: [
                    "Valiant Strike".to_owned(),
                    "".to_owned(),
                    "".to_owned(),
                    "".to_owned(),
                ],
            },
            SkillPreset {
                name: "含未学技能".to_owned(),
                min_player_level: 5,
                slots: [
                    "Flame Strike".to_owned(),
                    "Cleave".to_owned(),
                    "".to_owned(),
                    "".to_owned(),
                ],
            },
            SkillPreset {
                name: "中级".to_owned(),
                min_player_level: 5,
                slots: [
                    "Flame Strike".to_owned(),
                    "Valiant Strike".to_owned(),
                    "".to_owned(),
                    "".to_owned(),
                ],
            },
        ];
        let cur = [
            "Valiant Strike".to_owned(),
            "".to_owned(),
            "".to_owned(),
            "".to_owned(),
        ];
        // player_level=6：中级 与 含未学技能 min_level 都是 5，前者配置顺序靠后但后者含未学 Cleave 被严格跳过 → 选中级
        let p1 = plan_skill_preset(6, &presets, &abilities, &cur);
        assert_eq!(p1.preset.as_deref(), Some("中级"));
        assert_eq!(p1.status, "planned");
        assert_eq!(p1.steps.len(), 2);
        assert_eq!(p1.steps[0].slot, 0);
        assert_eq!(p1.steps[0].ability_key, "Flame Strike");
        assert_eq!(p1.steps[1].slot, 1);
        assert_eq!(p1.steps[1].previous_key, "");

        // 达到目标槽后 already_active
        let cur2 = [
            "Flame Strike".to_owned(),
            "Valiant Strike".to_owned(),
            "".to_owned(),
            "".to_owned(),
        ];
        let p2 = plan_skill_preset(6, &presets, &abilities, &cur2);
        assert_eq!(p2.status, "already_active");
        assert!(p2.steps.is_empty());

        // 预设含重复技能或全部不可执行 → no_executable_preset
        let bad_dup = vec![SkillPreset {
            name: "重复".to_owned(),
            min_player_level: 1,
            slots: [
                "Flame Strike".to_owned(),
                "Flame Strike".to_owned(),
                "".to_owned(),
                "".to_owned(),
            ],
        }];
        let p3 = plan_skill_preset(10, &bad_dup, &abilities, &cur);
        assert_eq!(p3.status, "no_executable_preset");
    }

    #[test]
    fn merchant_buy_steps_respect_reserve_unit_cap_and_count() {
        let quotes: Vec<MerchantBuyQuote> = serde_json::from_value(json!([
            {"base_item_id": "ItemA", "slot": "Head", "price": 300},
            {"base_item_id": "ItemExpensive", "slot": "Chest", "price": 5000},
            {"base_item_id": "ItemB", "slot": "Hands", "price": 200}
        ]))
        .unwrap();
        // 预算 1000，保留 100 → 可用 900：先买 A(300)，再跳过 B? B 200 可买，再买 B(200)，再买 A(300)，花 800，剩 100 不够任何 → 3 步
        let steps = plan_merchant_buy_steps(&quotes, 1000, 100, 10, 2000);
        assert_eq!(steps.len(), 3);
        assert_eq!(steps.iter().map(|s| s.quoted_price).sum::<i64>(), 900);
        assert!(steps.iter().all(|s| s.base_item_id != "ItemExpensive"));

        // 件数上限 2 截断
        assert_eq!(
            plan_merchant_buy_steps(&quotes, 10_000, 0, 2, 2000).len(),
            2
        );
        // 单价上限拒绝高价品但仍可买低价品
        let only_b = plan_merchant_buy_steps(&quotes, 10_000, 0, 5, 250);
        assert!(only_b.iter().all(|s| s.base_item_id == "ItemB"));
        // 预算不足 → 空列表
        assert!(plan_merchant_buy_steps(&quotes, 150, 0, 5, 2000).is_empty());
    }
}
