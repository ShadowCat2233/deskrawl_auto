//! 天赋预设与生活技能预设纯规划器（`docs/m14a-spec.md` 第 4 节）。
//!
//! 只加不减：本模块不存在任何减点 / 洗点概念，已投入点数高于目标时原样保留并给出提示。
//! 宿主每次真实执行单步前仍须重新读取实时 `can_add` / `can_learn` 与价格状态。

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

/// 天赋单节点只读状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TalentNodeView {
    /// 天赋字典 key。
    pub key: String,
    /// 前置节点 key。
    pub prereq: Option<String>,
    /// 当前已投入点数。
    pub invested: i32,
    /// 节点点数上限。
    pub max_points: i32,
    /// 所需人物等级。
    pub level_req: i32,
    /// 组件 `gij` 实时可加点判定（仅作参考，宿主执行前仍须重读）。
    pub can_add: bool,
    /// demo 专用节点（必须排除）。
    pub demo: bool,
}

/// 天赋分配规划输入。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TalentPlanInput {
    /// 实时天赋节点列表。
    pub nodes: Vec<TalentNodeView>,
    /// 当前可用剩余点数。
    pub remaining: i32,
    /// 目标分配：key -> 期望总点数（只加不减，低于当前已投入时保持不动）。
    pub desired: BTreeMap<String, i32>,
    /// 计划总投入上限（默认 70，函数内强制夹取到 `0..=70`）。
    pub max_total: i32,
}

/// 单步天赋加点指令（只加 1 点）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TalentStep {
    /// 目标节点 key。
    pub key: String,
    /// 执行后该节点预期总投入点数。
    pub expected_after: i32,
}

/// 天赋规划输出。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TalentPlan {
    /// 有序只加 1 点队列（拓扑前置优先）。
    pub steps: Vec<TalentStep>,
    /// 点数预算不足导致只规划了部分目标。
    pub partial: bool,
    /// 状态说明（如 `partial_needs_more_points`、只加不减提示或正常 `ok`）。
    pub note: String,
    /// 模拟结束时的计划总投入点数（不含任何减点）。
    pub total_invested_after: i32,
    /// 未纳入计划的目标 key（例如 demo 节点或字典中不存在的 key）。
    pub skipped_targets: Vec<String>,
}

struct TalentCtx<'a> {
    map: HashMap<&'a str, &'a TalentNodeView>,
    sim_invested: HashMap<String, i32>,
    budget: i32,
    total_invested: i32,
    partial: bool,
    skipped: Vec<String>,
    steps: Vec<TalentStep>,
}

/// 规划天赋只加不减序列：按 `desired`（BTreeMap 字典序稳定）拓扑补前置，受剩余点与 70 点上限约束。
#[must_use]
pub fn plan_talent_alloc(input: &TalentPlanInput) -> TalentPlan {
    let map: HashMap<&str, &TalentNodeView> = input
        .nodes
        .iter()
        .filter(|n| !n.demo)
        .map(|n| (n.key.as_str(), n))
        .collect();
    let total_invested: i32 = map.values().map(|n| n.invested.max(0)).sum();
    let max_total = input.max_total.clamp(0, 70);
    let budget = input
        .remaining
        .max(0)
        .min((max_total - total_invested).max(0));

    let mut ctx = TalentCtx {
        map,
        sim_invested: HashMap::new(),
        budget,
        total_invested,
        partial: false,
        skipped: Vec::new(),
        steps: Vec::new(),
    };

    let desired_snapshot = input.desired.clone();
    for (key, want) in &desired_snapshot {
        if *want <= 0 {
            continue;
        }
        if ctx
            .map
            .get(key.as_str())
            .is_none_or(|n| n.invested >= *want)
        {
            // 已投入达到或超过目标：只加不减，保持不动（若低于目标才需要规划）。
            if !ctx.map.contains_key(key.as_str()) {
                ctx.skipped.push(key.clone());
            }
            continue;
        }
        visit_talent(&mut ctx, key, &desired_snapshot, *want, &mut HashSet::new());
        if ctx.budget <= 0 {
            ctx.partial = true;
            break;
        }
    }

    // 检查是否仍有未达成的非 demo 目标，以便如实标注 partial。
    for (key, want) in &desired_snapshot {
        if *want <= 0 {
            continue;
        }
        if let Some(node) = ctx.map.get(key.as_str()) {
            let sim_now = ctx.sim_invested.get(key).copied().unwrap_or(node.invested);
            if sim_now < (*want).min(node.max_points) {
                ctx.partial = true;
            }
        }
    }

    let note = if ctx.partial {
        "partial_needs_more_points：点数不足，剩余目标保留到下次执行；工具只加不减".to_owned()
    } else {
        "ok：只加不减，已投入高于目标的部分保持不变".to_owned()
    };

    TalentPlan {
        steps: ctx.steps,
        partial: ctx.partial,
        note,
        total_invested_after: ctx.total_invested,
        skipped_targets: ctx.skipped,
    }
}

fn visit_talent(
    ctx: &mut TalentCtx<'_>,
    key: &str,
    desired: &BTreeMap<String, i32>,
    goal: i32,
    visiting: &mut HashSet<String>,
) {
    if ctx.budget <= 0 {
        ctx.partial = true;
        return;
    }
    if !visiting.insert(key.to_owned()) {
        // 前置环保护：不无限递归。
        ctx.partial = true;
        ctx.skipped.push(key.to_owned());
        return;
    }
    let Some(node) = ctx.map.get(key).copied() else {
        ctx.skipped.push(key.to_owned());
        visiting.remove(key);
        return;
    };
    if node.demo || node.max_points <= 0 {
        visiting.remove(key);
        return;
    }

    // 先补前置：前置未指定显式目标时按 max_points 补齐（受预算门控），指定了 desired 则按 desired。
    if let Some(p) = &node.prereq {
        let p_goal = desired
            .get(p)
            .copied()
            .unwrap_or(node_max_of(ctx, p))
            .min(node_max_of(ctx, p));
        let p_cur = sim_points(ctx, p);
        if p_cur < p_goal {
            visit_talent(ctx, p, desired, p_goal, visiting);
        }
    }

    let target_cap = goal
        .min(node.max_points)
        .max(node.invested.min(node.max_points));
    let cur = sim_points(ctx, key);
    if cur < target_cap {
        for _ in cur..target_cap {
            if ctx.budget <= 0 {
                ctx.partial = true;
                break;
            }
            let next = sim_points(ctx, key) + 1;
            ctx.sim_invested.insert(key.to_owned(), next);
            ctx.budget -= 1;
            ctx.total_invested += 1;
            ctx.steps.push(TalentStep {
                key: key.to_owned(),
                expected_after: next,
            });
        }
    }
    visiting.remove(key);
}

fn node_max_of(ctx: &TalentCtx<'_>, key: &str) -> i32 {
    ctx.map.get(key).map_or(0, |n| n.max_points.max(0))
}

fn sim_points(ctx: &TalentCtx<'_>, key: &str) -> i32 {
    if let Some(v) = ctx.sim_invested.get(key) {
        return *v;
    }
    ctx.map.get(key).map_or(0, |n| n.invested.max(0))
}

/// 生活技能单节点只读状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifeSkillNodeView {
    /// 节点 key。
    pub key: String,
    /// 前置节点 key。
    pub prereq: Option<String>,
    /// 当前等级。
    pub level: i32,
    /// 等级上限。
    pub max_level: i32,
    /// 下一级金币费用。
    pub next_cost: i32,
    /// 组件 `ggp` 实时可学习判定。
    pub can_learn: bool,
    /// demo 锁或锁定节点。
    #[serde(default)]
    pub locked_demo: bool,
}

/// 生活技能规划输入。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifeSkillPlanInput {
    /// 全部生活技能节点（原生列表顺序）。
    pub nodes: Vec<LifeSkillNodeView>,
    /// 当前金币。
    pub gold: i64,
    /// 必须保留的金币预算（绝不被击穿）。
    pub reserve_gold: i64,
    /// 优先目标 key 优先级列表；空列表时只执行 `fill_rest`（若开启）。
    pub priority_targets: Vec<String>,
    /// 优先目标完成后是否继续按原生顺序点满其余非 demo 节点。
    pub fill_rest: bool,
    /// 指定节点的目标等级（缺省目标为 `max_level`）。
    pub target_levels: BTreeMap<String, i32>,
}

/// 生活技能单步学习指令。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifeSkillStep {
    /// 节点 key。
    pub key: String,
    /// 执行后预期等级。
    pub expected_level_after: i32,
    /// 传给组件 `max_cost` 的单点费用上限（取本步只读价格）。
    pub max_cost: u32,
}

/// 未规划节点及原因。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifeSkillSkipNote {
    /// 节点 key。
    pub key: String,
    /// 跳过原因代码。
    pub reason: String,
}

/// 生活技能规划输出。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifeSkillPlan {
    /// 有序单步学习队列。
    pub steps: Vec<LifeSkillStep>,
    /// 跳过项及原因。
    pub skipped: Vec<LifeSkillSkipNote>,
    /// 模拟扣费后的预计剩余金币（不低于 `reserve_gold`）。
    pub gold_after_estimate: i64,
}

struct LifeCtx<'a> {
    map: HashMap<&'a str, &'a LifeSkillNodeView>,
    sim_level: HashMap<String, i32>,
    gold: i64,
    reserve: i64,
    target_levels: BTreeMap<String, i32>,
    steps: Vec<LifeSkillStep>,
    skipped: Vec<LifeSkillSkipNote>,
}

/// 规划生活技能学习队列：DFS 展开前置链，严格满足 `gold >= next_cost + reserve_gold`。
#[must_use]
pub fn plan_life_skill_learn(input: &LifeSkillPlanInput) -> LifeSkillPlan {
    let map: HashMap<&str, &LifeSkillNodeView> =
        input.nodes.iter().map(|n| (n.key.as_str(), n)).collect();
    let mut ctx = LifeCtx {
        map,
        sim_level: HashMap::new(),
        gold: input.gold,
        reserve: input.reserve_gold.max(0),
        target_levels: input.target_levels.clone(),
        steps: Vec::new(),
        skipped: Vec::new(),
    };

    let mut done_targets = HashSet::new();
    for target in &input.priority_targets {
        visit_life(&mut ctx, target, &mut HashSet::new());
        done_targets.insert(target.clone());
    }

    if input.fill_rest {
        let order: Vec<String> = input.nodes.iter().map(|n| n.key.clone()).collect();
        for key in order {
            if !done_targets.contains(&key) {
                visit_life(&mut ctx, &key, &mut HashSet::new());
            }
        }
    }

    LifeSkillPlan {
        steps: ctx.steps,
        skipped: ctx.skipped,
        gold_after_estimate: ctx.gold,
    }
}

fn visit_life(ctx: &mut LifeCtx<'_>, key: &str, visiting: &mut HashSet<String>) -> bool {
    if !visiting.insert(key.to_owned()) {
        ctx.skipped.push(LifeSkillSkipNote {
            key: key.to_owned(),
            reason: "prereq_cycle".to_owned(),
        });
        return false;
    }
    let Some(node) = ctx.map.get(key).copied() else {
        ctx.skipped.push(LifeSkillSkipNote {
            key: key.to_owned(),
            reason: "node_not_found".to_owned(),
        });
        visiting.remove(key);
        return false;
    };
    if node.locked_demo {
        ctx.skipped.push(LifeSkillSkipNote {
            key: key.to_owned(),
            reason: "demo_or_locked".to_owned(),
        });
        visiting.remove(key);
        return false;
    }

    let goal = ctx
        .target_levels
        .get(key)
        .copied()
        .unwrap_or(node.max_level)
        .clamp(0, node.max_level);
    let mut prereq_ok = true;
    if let Some(p) = &node.prereq {
        // 前置默认补到满级（或由调用方在 target_levels 中显式指定较低等级）。
        prereq_ok = visit_life(ctx, p, visiting);
    }

    let mut ok = prereq_ok;
    while sim_life_level(ctx, key) < goal {
        let cur = sim_life_level(ctx, key);
        // 多级模拟沿用当前只读 next_cost 作为保守单价参考；宿主每步执行前都会重读实时价格并以
        // max_cost 封顶（组件内部强制 cost <= max_cost，不会超支）。
        let price = node.next_cost;
        let affordable =
            i64::from(price) > 0 && ctx.gold >= i64::from(price).saturating_add(ctx.reserve);
        if !affordable {
            ctx.skipped.push(LifeSkillSkipNote {
                key: key.to_owned(),
                reason: if price <= 0 {
                    "invalid_cost"
                } else {
                    "insufficient_gold"
                }
                .to_owned(),
            });
            ok = false;
            break;
        }
        let next_level = cur + 1;
        ctx.sim_level.insert(key.to_owned(), next_level);
        ctx.gold -= i64::from(price);
        let max_cost = u32::try_from(price).unwrap_or(u32::MAX);
        ctx.steps.push(LifeSkillStep {
            key: key.to_owned(),
            expected_level_after: next_level,
            max_cost,
        });
    }
    visiting.remove(key);
    ok
}

fn sim_life_level(ctx: &LifeCtx<'_>, key: &str) -> i32 {
    ctx.sim_level
        .get(key)
        .copied()
        .or_else(|| ctx.map.get(key).map(|n| n.level))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    fn tnode(key: &str, prereq: Option<&str>, max: i32, demo: bool) -> TalentNodeView {
        TalentNodeView {
            key: key.to_owned(),
            prereq: prereq.map(str::to_owned),
            invested: 0,
            max_points: max,
            level_req: 1,
            can_add: true,
            demo,
        }
    }

    #[test]
    fn talent_prereq_dfs_budget_and_demo_exclusion() {
        let nodes = vec![
            tnode("root", None, 3, false),
            tnode("mid", Some("root"), 2, false),
            tnode("leaf", Some("mid"), 2, false),
            tnode("demo_node", None, 5, true),
        ];
        let input = TalentPlanInput {
            nodes,
            remaining: 5,
            desired: BTreeMap::from([("leaf".to_owned(), 2), ("demo_node".to_owned(), 3)]),
            max_total: 70,
        };
        let plan = plan_talent_alloc(&input);
        assert_eq!(plan.steps.len(), 5);
        assert_eq!(plan.steps[0].key, "root");
        assert_eq!(plan.steps[2].key, "root");
        assert_eq!(plan.steps[3].key, "mid");
        assert_eq!(plan.steps[4].key, "mid");
        assert!(
            plan.partial,
            "5 点预算不够点满 3+2+2 共 7 点链，应标 partial"
        );
        assert!(plan.skipped_targets.contains(&"demo_node".to_owned()));
    }

    #[test]
    fn talent_never_decreases_and_respects_70_cap() {
        let mut already = tnode("a", None, 5, false);
        already.invested = 4;
        let input = TalentPlanInput {
            nodes: vec![already, tnode("b", None, 5, false)],
            remaining: 100,
            desired: BTreeMap::from([("a".to_owned(), 1), ("b".to_owned(), 5)]),
            max_total: 70,
        };
        let plan = plan_talent_alloc(&input);
        assert_eq!(
            plan.steps.len(),
            5,
            "已投 4 点目标调低到 1 不应减点，只补 b 的 5 点"
        );
        assert!(plan.steps.iter().all(|s| s.key == "b"));
        assert!(!plan.partial);

        // 总投入已达 70 时不再加点。
        let capped = tnode("x", None, 5, false);
        let mut c2 = tnode("y", None, 5, false);
        c2.invested = 70;
        let over70 = TalentPlanInput {
            nodes: vec![capped, c2],
            remaining: 10,
            desired: BTreeMap::from([("x".to_owned(), 1)]),
            max_total: 70,
        };
        assert_eq!(plan_talent_alloc(&over70).steps.len(), 0);
        assert!(plan_talent_alloc(&over70).partial);
    }

    #[test]
    fn life_skill_prereq_and_reserve_budget_never_breached() {
        let nodes = vec![
            LifeSkillNodeView {
                key: "ls_a".to_owned(),
                prereq: None,
                level: 0,
                max_level: 2,
                next_cost: 100,
                can_learn: true,
                locked_demo: false,
            },
            LifeSkillNodeView {
                key: "ls_b".to_owned(),
                prereq: Some("ls_a".to_owned()),
                level: 0,
                max_level: 1,
                next_cost: 200,
                can_learn: true,
                locked_demo: false,
            },
            LifeSkillNodeView {
                key: "ls_other".to_owned(),
                prereq: None,
                level: 0,
                max_level: 1,
                next_cost: 150,
                can_learn: true,
                locked_demo: false,
            },
        ];
        let input = LifeSkillPlanInput {
            nodes,
            gold: 550,
            reserve_gold: 100,
            priority_targets: vec!["ls_b".to_owned(), "ls_other".to_owned()],
            fill_rest: false,
            target_levels: BTreeMap::new(),
        };
        let plan = plan_life_skill_learn(&input);
        // 可用 450：ls_a 两级 200 -> 余 350（含保留 100 可再花 250）；ls_b 200 -> 花 400，剩 150 < 150+100 跳过 ls_other。
        let keys: Vec<&str> = plan.steps.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, vec!["ls_a", "ls_a", "ls_b"]);
        assert_eq!(plan.gold_after_estimate, 150);
        assert_eq!(
            plan.skipped.iter().filter(|s| s.key == "ls_other").count(),
            1
        );
    }

    #[test]
    fn life_skill_insufficient_for_one_still_plans_independent_other() {
        let nodes = vec![
            LifeSkillNodeView {
                key: "expensive".to_owned(),
                prereq: None,
                level: 0,
                max_level: 1,
                next_cost: 10_000,
                can_learn: true,
                locked_demo: false,
            },
            LifeSkillNodeView {
                key: "cheap".to_owned(),
                prereq: None,
                level: 0,
                max_level: 1,
                next_cost: 50,
                can_learn: true,
                locked_demo: false,
            },
        ];
        let plan = plan_life_skill_learn(&LifeSkillPlanInput {
            nodes,
            gold: 200,
            reserve_gold: 100,
            priority_targets: vec!["expensive".to_owned(), "cheap".to_owned()],
            fill_rest: false,
            target_levels: BTreeMap::new(),
        });
        assert_eq!(plan.steps.len(), 1);
        assert_eq!(plan.steps[0].key, "cheap");
        assert_eq!(plan.gold_after_estimate, 150);
    }
}
