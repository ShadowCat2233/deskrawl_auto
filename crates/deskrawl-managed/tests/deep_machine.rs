//! M13 `DeepMachine` 端到端模拟与失败注入测试（`docs/m13-spec.md` 7.5、9.4）。
//!
//! 全部测试离线运行（`SimGame` 虚构原生模拟后端），`step_ms = 0` 由测试显式推进时钟以精确断言时间窗口。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use deskrawl_core::RuleSet;
use deskrawl_managed::sim::{SimGame, SimSlot};
use deskrawl_managed::{
    BulkAction, BulkOutcome, Command, DeepSettings, DispositionAction, FarmPriority, FarmStrategy,
    Machine, MachineState, ManagedSettings, MapCandidateLite, NativeAction, NativeResult,
    ObserveMissAction, OverflowPolicy, Status, StopOutcome, TownAfterIntent, restore_state,
};
use std::collections::VecDeque;

fn native_rules_keep_rarity(rarity: Option<&str>, min_might: f32) -> RuleSet {
    let rar_json = match rarity {
        Some(r) => format!("[\"{r}\"]"),
        None => "[]".to_owned(),
    };
    let text = format!(
        r#"{{
        "schema": 1,
        "affix_capacity": {{}},
        "rules": [{{
            "id": "keep-r",
            "name": "保留规则",
            "enabled": true,
            "action": "lock",
            "filter": {{
                "containers": [], "item_types": [], "equip_slots": [],
                "rarities": {rar_json}, "classes": [],
                "level": {{ "min": null, "max": null }}, "locked": null, "ancient": null
            }},
            "stats": [{{"stat": "WeaponDamage", "kind": null, "op": "gte", "value": {min_might}}}],
            "min_hits": 1
        }}]
    }}"#
    );
    RuleSet::from_json_str(&text).unwrap()
}

fn map_cand(id: &str, map_type: &str, lv: i32) -> MapCandidateLite {
    MapCandidateLite {
        map_id: id.to_owned(),
        map_type: map_type.to_owned(),
        prereq_exact: true,
        is_unavailable: false,
        is_locked_in_demo: false,
        material_ok: true,
        mythic_min_diff_ok: true,
        mythic_max_unlocked_tier: None,
        enemy_min_level: lv,
        enemy_max_level: lv + 5,
        world_boss_used: None,
        world_boss_daily_limit: None,
        world_boss_day: None,
    }
}

fn deep_game() -> SimGame {
    let mut g = SimGame {
        native_mode: true,
        step_ms: 0,
        ..SimGame::default()
    };
    g.drag_confirmed = true;
    g.auto_allow_online_for_tests();
    g.area = "Town".to_owned();
    g.game_state = "Playing".to_owned();
    g.rules = native_rules_keep_rarity(None, 1_000_000.0); // 默认无装备 Match（避免随机 keeper 干扰基础循环）。
    let mut myth = map_cand("MythA", "Mythic", 40);
    myth.mythic_max_unlocked_tier = Some(5);
    g.maps = vec![
        map_cand("MapA", "Normal", 10),
        map_cand("MapB", "Normal", 20),
        map_cand("MythA", "Mythic", 40),
        map_cand("WBoss", "WorldBoss", 50),
    ];
    let _ = myth;
    g.maps[2].mythic_max_unlocked_tier = Some(5);
    g
}

trait SimTestExt {
    fn auto_allow_online_for_tests(&mut self);
}

impl SimTestExt for SimGame {
    fn auto_allow_online_for_tests(&mut self) {
        // 默认离线角色；Online 测试单独开启 allow_online。
    }
}

fn deep_settings() -> ManagedSettings {
    let ds = DeepSettings {
        enabled: true,
        strategy: FarmStrategy::SingleMap,
        primary_map_id: "MapA".to_owned(),
        auto_open_chests: false,
        pickup_ground: true,
        carriage_collect: true,
        ..Default::default()
    };
    ManagedSettings {
        action: BulkAction::Deposit,
        auto_execute: true,
        max_cycles: 0,
        time_budget_minutes: 0,
        deep: ds,
        ..Default::default()
    }
}

fn now(g: &SimGame) -> deskrawl_managed::Now {
    deskrawl_managed::ManagedBackend::now(g)
}

fn tick_dt(m: &mut Machine, g: &mut SimGame, dt_ms: u64) {
    g.clock_ms = g.clock_ms.saturating_add(dt_ms);
    m.tick(g);
}

fn drive_until<F>(
    m: &mut Machine,
    g: &mut SimGame,
    max_ticks: usize,
    dt_ms: u64,
    label: &str,
    mut pred: F,
) where
    F: FnMut(&Machine, &SimGame) -> bool,
{
    for _ in 0..max_ticks {
        if pred(m, g) {
            return;
        }
        tick_dt(m, g, dt_ms);
    }
    if pred(m, g) {
        return;
    }
    panic!(
        "drive_until 超时未达成 [{label}]：status={:?} reason={:?} step={} area={} gs={} map={:?} native_calls={} round_step={:?}",
        m.state.status,
        m.state.reason,
        m.state.deep.town_prep_step,
        g.area,
        g.game_state,
        g.sim_active_map_key,
        g.native_calls.len(),
        m.state.deep.town_prep_step
    );
}

fn count_native<F: Fn(&NativeAction) -> bool>(g: &SimGame, f: F) -> usize {
    g.native_calls.iter().filter(|a| f(a)).count()
}

fn run_to_in_combat(m: &mut Machine, g: &mut SimGame) {
    m.command(Command::Run, &now(g)).unwrap();
    drive_until(m, g, 200, 600, "进入 InCombat", |m, _g| {
        m.state.status == Status::InCombat
    });
}

#[test]
fn legacy_machine_untouched_when_deep_disabled_and_return_stop_rejected() {
    let mut s = deep_settings();
    s.deep.enabled = false;
    s.deep.primary_map_id = String::new(); // 即使 deep 配置无效只要未启用也不影响旧状态机校验？validate 仍会查范围，合法空主图。
    let mut m = Machine::new(s, MachineState::default());
    let g = SimGame::standard();
    let err = m.command(Command::ReturnTownAndStop, &now(&g)).unwrap_err();
    assert!(err.to_string().contains("深度托管未开启"));
}

#[test]
fn single_map_full_cycle_stabilizes_and_waits_while_scene_unstable() {
    let mut g = deep_game();
    g.ground_drops_sim = 3; // 城镇地面有掉落可观察拾取步骤。
    let mut m = Machine::new(deep_settings(), MachineState::default());
    m.command(Command::Run, &now(&g)).unwrap();

    // 到首次进入地图前的准备阶段（TownNativePrep），断言地面拾取发生过。
    drive_until(
        &mut m,
        &mut g,
        100,
        600,
        "完成首次 TownNativePrep 并进图",
        |m, _g| m.state.status == Status::InCombat,
    );
    assert_eq!(
        count_native(
            &g,
            |a| matches!(a, NativeAction::EnterMap { map_id, .. } if map_id == "MapA")
        ),
        1
    );
    assert!(count_native(&g, |a| matches!(a, NativeAction::PickupGround { .. })) >= 1);
    assert!(g.ground_drops_sim < 3, "地面掉落被拾取减少");

    // 模拟普通图完成 → 回城。
    g.map_completion_shown = true;
    g.completion_shown_sim = true;
    drive_until(
        &mut m,
        &mut g,
        50,
        600,
        "发起回城进入 Stabilizing(Town)",
        |m, _g| {
            m.state.status == Status::Stabilizing && m.state.deep.stabilize_target_area == "Town"
        },
    );
    assert_eq!(
        count_native(&g, |a| matches!(
            a,
            NativeAction::ReturnTown { cancel: false }
        )),
        1
    );

    // 切场残留：读条未结束或 scene_busy 为 true 时连续采样不推进到整理/入图。
    g.area = "Town".to_owned();
    g.portal_casting_ms_remaining = 5_000; // 5s 后自然清零（用 cancel 或直接清零模拟完成读条）。
    g.scene_switch_busy = true;
    let before_prep_status = m.state.status;
    for _ in 0..8 {
        tick_dt(&mut m, &mut g, 100); // 总推进 800ms < 5s 读条。
        assert_eq!(
            m.state.status,
            Status::Stabilizing,
            "portal_casting=true 或 scene_busy=true 时不得推进"
        );
        assert_ne!(m.state.status, Status::TownNativePrep);
    }
    g.portal_casting_ms_remaining = 0;
    g.scene_switch_busy = true; // 仍忙继续等
    for _ in 0..5 {
        tick_dt(&mut m, &mut g, 600);
        assert_eq!(m.state.status, Status::Stabilizing);
    }
    g.scene_switch_busy = false; // 现在清理完成 → 稳定后重新入图。
    drive_until(&mut m, &mut g, 100, 600, "二次入图完成", |m, _g| {
        m.state.status == Status::InCombat
    });
    assert_eq!(
        count_native(&g, |a| matches!(a, NativeAction::EnterMap { .. })),
        2
    );
    let _ = before_prep_status;
}

#[test]
fn stabilization_requires_500ms_spacing() {
    let mut g = deep_game();
    let mut m = Machine::new(deep_settings(), MachineState::default());
    m.command(Command::Run, &now(&g)).unwrap();
    tick_dt(&mut m, &mut g, 0); // Checking -> Stabilizing
    assert_eq!(m.state.status, Status::Stabilizing);
    tick_dt(&mut m, &mut g, 10); // 第 1 个样本 stable_count=1
    assert_eq!(m.state.deep.stable_count, 1);
    assert_eq!(m.state.status, Status::Stabilizing);
    // 间隔仅 100ms（< 500ms）不增加 stable_count。
    tick_dt(&mut m, &mut g, 100);
    assert_eq!(m.state.deep.stable_count, 1);
    assert_eq!(m.state.status, Status::Stabilizing);
    // 间隔 ≥500ms 后达到 2 个样本推进到 TownNativePrep。
    tick_dt(&mut m, &mut g, 600);
    assert_eq!(m.state.status, Status::TownNativePrep);
}

#[test]
fn dual_map_alternates_a_b_a_without_double_cursor_flip() {
    let mut g = deep_game();
    let mut s = deep_settings();
    s.deep.strategy = FarmStrategy::DualMap;
    s.deep.primary_map_id = "MapA".to_owned();
    s.deep.secondary_map_id = "MapB".to_owned();
    let mut m = Machine::new(s, MachineState::default());
    run_to_in_combat(&mut m, &mut g);

    for want_next in ["MapB", "MapA", "MapB"] {
        g.map_completion_shown = true;
        g.completion_shown_sim = true;
        tick_dt(&mut m, &mut g, 10); // 完成检测 → ReturningTown
        assert_eq!(m.state.status, Status::ReturningTown);
        drive_until(
            &mut m,
            &mut g,
            200,
            600,
            "下一双图入图 InCombat",
            |m, _g| m.state.status == Status::InCombat,
        );
        assert_eq!(g.sim_active_map_key.as_deref(), Some(want_next));
    }
    let entered: Vec<String> = g
        .native_calls
        .iter()
        .filter_map(|a| match a {
            NativeAction::EnterMap { map_id, .. } => Some(map_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(entered, vec!["MapA", "MapB", "MapA", "MapB"]);
}

#[test]
fn push_map_stays_until_next_prereq_unlocked_then_enters_next() {
    let mut g = deep_game();
    g.maps[1].prereq_exact = false; // MapB 初始未解锁
    let mut s = deep_settings();
    s.deep.strategy = FarmStrategy::PushMap;
    s.deep.primary_map_id = "MapA".to_owned();
    let mut m = Machine::new(s, MachineState::default());
    run_to_in_combat(&mut m, &mut g);
    assert_eq!(g.sim_active_map_key.as_deref(), Some("MapA"));

    // 完成 MapA 但 MapB 未解锁 → 回城整理后仍进 MapA（序列中最高可用图）。
    g.map_completion_shown = true;
    g.completion_shown_sim = true;
    drive_until(
        &mut m,
        &mut g,
        200,
        600,
        "未解锁时重进最高可用图",
        |m, g| {
            m.state.status == Status::InCombat
                && count_native(g, |a| matches!(a, NativeAction::EnterMap { .. })) >= 2
        },
    );
    assert_eq!(g.sim_active_map_key.as_deref(), Some("MapA"));

    // 解锁 MapB 后再完成一次 → 自动进 MapB。
    g.maps[1].prereq_exact = true;
    g.map_completion_shown = true;
    g.completion_shown_sim = true;
    drive_until(&mut m, &mut g, 200, 600, "解锁后进入 MapB", |m, g| {
        m.state.status == Status::InCombat && g.sim_active_map_key.as_deref() == Some("MapB")
    });
}

#[test]
fn cross_difficulty_switch_order_and_rollback_to_old_difficulty_on_entry_refused() {
    let mut g = deep_game();
    let mut s = deep_settings();
    s.deep.strategy = FarmStrategy::CrossDifficulty;
    s.deep.primary_map_id = "MapA".to_owned();
    s.deep.runs_per_difficulty = 1;
    s.deep.target_difficulty = Some("Nightmare".to_owned());
    let mut m = Machine::new(s, MachineState::default());
    run_to_in_combat(&mut m, &mut g);

    // 完成 Normal 一局：回城后先 SetDifficulty(1) 再 EnterMap。
    g.map_completion_shown = true;
    g.completion_shown_sim = true;
    drive_until(
        &mut m,
        &mut g,
        250,
        600,
        "切换到 Nightmare 并入图",
        |m, g| m.state.status == Status::InCombat && g.selected_difficulty == "Nightmare",
    );
    // 校验顺序：最后一次 SetDifficulty(1) 发生在最后一次进 Nightmare 的 EnterMap 之前。
    let pos_set = g
        .native_calls
        .iter()
        .rposition(|a| matches!(a, NativeAction::SetDifficulty { difficulty: 1 }))
        .unwrap();
    let pos_enter = g
        .native_calls
        .iter()
        .rposition(|a| matches!(a, NativeAction::EnterMap { .. }))
        .unwrap();
    assert!(pos_set < pos_enter, "必须先 SetDifficulty 再 EnterMap");

    // 在 Nightmare 刷满局数后尝试升 Inferno1（未配置 Inferno1 为目标封顶，把封顶改为 Inferno1 并排队一次新难度入图拒绝）。
    m.state.deep.diff_stage_runs = 1;
    // 直接测试：当前在 Nightmare，把封顶改到 Inferno1 并触发下一次难度切换后入图被拒 → 回退到 Nightmare。
    m.settings.deep.target_difficulty = Some("Inferno1".to_owned());
    // 造一局完成触发回城。
    g.map_completion_shown = true;
    g.completion_shown_sim = true;
    // 先等到完成本次回城切到 Inferno1 之前把 EnterMap 故障入队（只弹队首一次拒绝）。
    drive_until(
        &mut m,
        &mut g,
        200,
        600,
        "进入 Inferno1 前的难度切换完成",
        |m, _g| {
            m.state.deep.rollback_diff_to.is_some()
                || m.state.deep.diff_target_diff.is_some()
                || m.state.deep.rollback_pending_replan
                || m.state.status == Status::TownNativePrep
        },
    );
    // 在 EnterMap(Inferno1) 投递前注入一次拒绝。
    let mut q = VecDeque::new();
    q.push_back(NativeResult::refused(
        "entry_requirements_failed",
        "新难度材料不足",
    ));
    g.native_faults.insert("enter_map".to_owned(), q);
    drive_until(
        &mut m,
        &mut g,
        250,
        600,
        "入图被拒后回退难度并重新入图",
        |m, _g| {
            m.state.status == Status::InCombat
                || m.state.status == Status::Paused
                || (m.state.status == Status::TownNativePrep && m.state.deep.town_prep_step == 5)
        },
    );
    // 继续跑到 InCombat 或稳定完成一次入图。
    drive_until(
        &mut m,
        &mut g,
        250,
        600,
        "回退后重新进入 InCombat",
        |m, _g| m.state.status == Status::InCombat || m.state.status == Status::Paused,
    );
    assert_ne!(
        m.state.status,
        Status::Paused,
        "回退后不应暂停：{:?}",
        m.state.reason
    );
    assert_eq!(
        g.selected_difficulty, "Nightmare",
        "Inferno1 入图被拒应自动切回旧难度 Nightmare"
    );
    assert!(
        m.state.deep.difficulty_cooldown_until_ms > g.clock_ms,
        "回退后进入 30 分钟难度冷却"
    );
}

#[test]
fn cross_difficulty_set_difficulty_refused_enters_cooldown_without_looping() {
    let mut g = deep_game();
    let mut s = deep_settings();
    s.deep.strategy = FarmStrategy::CrossDifficulty;
    s.deep.primary_map_id = "MapA".to_owned();
    s.deep.runs_per_difficulty = 1;
    s.deep.target_difficulty = Some("Nightmare".to_owned());
    let mut m = Machine::new(s, MachineState::default());
    run_to_in_combat(&mut m, &mut g);
    let mut q = VecDeque::new();
    q.push_back(NativeResult::refused("difficulty_locked", "难度超上限"));
    g.native_faults.insert("set_difficulty".to_owned(), q);

    g.map_completion_shown = true;
    g.completion_shown_sim = true;
    tick_dt(&mut m, &mut g, 10);
    assert_eq!(
        m.state.status,
        Status::ReturningTown,
        "完成检测先进入回城状态"
    );
    drive_until(
        &mut m,
        &mut g,
        250,
        600,
        "SetDifficulty 被拒后回到入图并冷却",
        |m, _g| m.state.status == Status::InCombat,
    );
    assert_eq!(g.selected_difficulty, "Normal", "难度切换被拒后保持原难度");
    assert_eq!(
        count_native(&g, |a| matches!(a, NativeAction::SetDifficulty { .. })),
        1,
        "拒绝后不反复重试 SetDifficulty"
    );
    assert!(m.state.deep.difficulty_cooldown_until_ms > g.clock_ms);
}

#[test]
fn world_boss_first_refusal_cools_down_and_falls_back_then_retries_after_cooldown() {
    let mut g = deep_game();
    let mut s = deep_settings();
    s.deep.priority = FarmPriority::WorldBossFirst;
    s.deep.world_boss_map_id = "WBoss".to_owned();
    let mut m = Machine::new(s, MachineState::default());
    run_to_in_combat(&mut m, &mut g);
    assert_eq!(
        g.sim_active_map_key.as_deref(),
        Some("WBoss"),
        "优先首领入首领图"
    );

    // 首领图完成或主动回城 → 下次首领入图被组件拒绝 → 10 分钟冷却回退 MapA。
    g.refuse_enter_map_ids
        .insert("WBoss".to_owned(), "entry_requirements_failed".to_owned());
    g.map_completion_shown = true;
    g.completion_shown_sim = true;
    drive_until(
        &mut m,
        &mut g,
        250,
        600,
        "首领被拒后回退进 MapA",
        |m, g| {
            m.state.status == Status::InCombat && g.sim_active_map_key.as_deref() == Some("MapA")
        },
    );
    assert!(m.state.deep.priority_cooldown_until_ms > g.clock_ms);

    // 冷却期再次回城整理，仍然选 MapA（即使移除拒绝配置也不回首领）。
    g.refuse_enter_map_ids.clear();
    g.map_completion_shown = true;
    g.completion_shown_sim = true;
    drive_until(
        &mut m,
        &mut g,
        250,
        600,
        "冷却期内仍刷 MapA",
        |m, _g| m.state.status == Status::InCombat,
    );
    assert_eq!(g.sim_active_map_key.as_deref(), Some("MapA"));

    // 快进到冷却结束后回城 → 重新尝试首领。
    g.clock_ms = m.state.deep.priority_cooldown_until_ms + 1;
    g.map_completion_shown = true;
    g.completion_shown_sim = true;
    drive_until(
        &mut m,
        &mut g,
        250,
        600,
        "冷却到期重新进首领",
        |m, g| {
            m.state.status == Status::InCombat && g.sim_active_map_key.as_deref() == Some("WBoss")
        },
    );
}

#[test]
fn mythic_first_uses_start_tier_and_falls_back_when_material_insufficient() {
    let mut g = deep_game();
    let mut s = deep_settings();
    s.deep.priority = FarmPriority::MythicFirst;
    s.deep.mythic_map_id = "MythA".to_owned();
    s.deep.mythic_start_tier = 2;
    s.deep.mythic_max_tier = 4;
    let mut m = Machine::new(s, MachineState::default());
    run_to_in_combat(&mut m, &mut g);
    assert_eq!(g.sim_active_map_key.as_deref(), Some("MythA"));
    assert_eq!(g.mythic_target_tier, 2);

    // 材料不足 → 回城后回退 MapA 并设优先冷却。
    g.maps[2].material_ok = false;
    g.return_town_casting_ms = 0;
    let _ = m.command(Command::ReturnTownAndStop, &now(&g));
    // 取消上面的停止意图（测试只想回城后重选而非停止），直接改用传送回城状态驱动。
    m.state.deep.stop_after_town_intent = false;
    m.state.deep.settle_intent_after_town = Some(deskrawl_managed::TownAfterIntent::EnterTarget);
    drive_until(
        &mut m,
        &mut g,
        250,
        600,
        "材料不足回退 MapA",
        |m, g| {
            m.state.status == Status::InCombat && g.sim_active_map_key.as_deref() == Some("MapA")
        },
    );
}

#[test]
fn death_revive_in_place_first_then_retreat_town_forces_ground_pickup() {
    let mut g = deep_game();
    let mut s = deep_settings();
    s.deep.max_deaths_per_map = 2;
    s.deep.pickup_ground = false; // 正常关地面拾取，验证回城恢复后的强制拾取一次。
    let mut m = Machine::new(s, MachineState::default());
    run_to_in_combat(&mut m, &mut g);

    // 第一次死亡：原地复活（retreat=false）。
    g.player_dead = true;
    tick_dt(&mut m, &mut g, 10);
    assert_eq!(
        m.state.status,
        Status::RecoveringDeath,
        "死亡全局分支进入死亡恢复状态"
    );
    drive_until(
        &mut m,
        &mut g,
        200,
        600,
        "首次原地复活后回到 InCombat",
        |m, _g| m.state.status == Status::InCombat,
    );
    let revives1: Vec<bool> = g
        .native_calls
        .iter()
        .filter_map(|a| match a {
            NativeAction::RecoverDeath { retreat } => Some(*retreat),
            _ => None,
        })
        .collect();
    assert_eq!(
        revives1,
        vec![false],
        "第一次死亡只投递一次原地复活且不重复投递"
    );

    // 第二次死亡达到 max_deaths_per_map=2：回城恢复（retreat=true）+ 回城后强制地面拾取一次。
    g.player_dead = true;
    tick_dt(&mut m, &mut g, 10);
    assert_eq!(
        m.state.status,
        Status::RecoveringDeath,
        "第二次死亡也先进入 RecoveringDeath"
    );
    g.ground_drops_sim = 4; // 抛撒货物在地上。
    drive_until(
        &mut m,
        &mut g,
        250,
        600,
        "第二次死亡回城恢复并完成强制拾取",
        |m, _g| {
            m.state.status == Status::InCombat
                || (m.state.deep.town_prep_step >= 1 && m.state.status == Status::TownNativePrep)
        },
    );
    let all_rev: Vec<bool> = g
        .native_calls
        .iter()
        .filter_map(|a| match a {
            NativeAction::RecoverDeath { retreat } => Some(*retreat),
            _ => None,
        })
        .collect();
    assert_eq!(all_rev, vec![false, true], "第二次改为回城恢复");
    assert!(
        count_native(&g, |a| matches!(a, NativeAction::PickupGround { .. })) >= 1,
        "强制地面拾取已执行"
    );
}

#[test]
fn mythic_advance_respects_next_tier_cap_and_town_every_runs_reenters() {
    let mut g = deep_game();
    let mut s = deep_settings();
    s.deep.primary_map_id = "MythA".to_owned();
    s.deep.mythic_start_tier = 1;
    s.deep.mythic_max_tier = 1; // 已达本循环上限 → 每次重刷当前层（next_tier=false），层数不变。
    s.deep.mythic_town_every_runs = 2;
    let mut m = Machine::new(s, MachineState::default());
    run_to_in_combat(&mut m, &mut g);
    assert_eq!(g.mythic_target_tier, 1);

    for round in 1..=2 {
        g.map_completion_shown = true;
        g.completion_shown_sim = true;
        if round < 2 {
            drive_until(
                &mut m,
                &mut g,
                100,
                600,
                "第 1 次神话重刷回到 InCombat",
                |m, g| {
                    m.state.status == Status::InCombat
                        && !g.map_completion_shown
                        && !m.state.deep.mythic_advance_sent
                },
            );
            assert_eq!(g.mythic_target_tier, 1, "重刷层数不变");
            assert_eq!(
                count_native(&g, |a| matches!(a, NativeAction::MythicAdvance { .. })),
                1,
                "每次结算只推进一次"
            );
        }
    }
    // 第 2 次完成累计达 mythic_town_every_runs=2 → 回城整理后重进同神话图同层。
    drive_until(
        &mut m,
        &mut g,
        300,
        600,
        "神话累计回城后重进 MythA 层 1",
        |m, g| {
            m.state.status == Status::InCombat
                && count_native(
                    g,
                    |a| matches!(a, NativeAction::EnterMap { map_id, mythic_tier: 1, .. } if map_id == "MythA"),
                ) >= 2
        },
    );
    assert_eq!(g.sim_active_map_key.as_deref(), Some("MythA"));
    assert_eq!(m.state.deep.mythic_runs_since_town, 0, "回城后累计计数清零");
}

#[test]
fn stop_after_return_town_via_setting_button_and_budget() {
    // (a) 设置项 stop_after_return_town：每刷完一局回城整理后停。
    let mut g1 = deep_game();
    let mut s1 = deep_settings();
    s1.deep.stop_after_return_town = true;
    let mut m1 = Machine::new(s1, MachineState::default());
    run_to_in_combat(&mut m1, &mut g1);
    g1.map_completion_shown = true;
    g1.completion_shown_sim = true;
    drive_until(
        &mut m1,
        &mut g1,
        200,
        600,
        "设置项回城整理后停止",
        |m, _g| m.state.status == Status::Stopped,
    );
    assert_eq!(m1.state.stop, Some(StopOutcome::ReturnedToTown));
    let enter_cnt = count_native(&g1, |a| matches!(a, NativeAction::EnterMap { .. }));
    for _ in 0..5 {
        tick_dt(&mut m1, &mut g1, 600);
    }
    assert_eq!(
        count_native(&g1, |a| matches!(a, NativeAction::EnterMap { .. })),
        enter_cnt,
        "Stopped 后绝不再入图"
    );

    // (b) 用户在战斗图点 ReturnTownAndStop 命令：先回城整理后才 Stopped。
    let mut g2 = deep_game();
    let mut m2 = Machine::new(deep_settings(), MachineState::default());
    run_to_in_combat(&mut m2, &mut g2);
    m2.command(Command::ReturnTownAndStop, &now(&g2)).unwrap();
    assert_eq!(
        m2.state.status,
        Status::ReturningTown,
        "在战斗图请求后立即转回城流程"
    );
    drive_until(
        &mut m2,
        &mut g2,
        200,
        600,
        "命令回城整理后停止",
        |m, _g| m.state.status == Status::Stopped,
    );
    assert_eq!(m2.state.stop, Some(StopOutcome::ReturnedToTown));

    // (c) 时间预算到达：回城整理后停止（不是在战斗图直接 Stopped）。
    let mut g3 = deep_game();
    let mut s3 = deep_settings();
    s3.time_budget_minutes = 1;
    let mut m3 = Machine::new(s3, MachineState::default());
    run_to_in_combat(&mut m3, &mut g3);
    g3.clock_ms += 61_000; // 超过 1 分钟预算。
    m3.tick(&mut g3);
    assert_eq!(
        m3.state.status,
        Status::ReturningTown,
        "时间预算到达先回城而非原地 Stopped"
    );
    drive_until(
        &mut m3,
        &mut g3,
        200,
        600,
        "预算回城整理后停止",
        |m, _g| m.state.status == Status::Stopped,
    );
    assert_eq!(m3.state.stop, Some(StopOutcome::ReturnedToTown));
}

#[test]
fn stuck_portal_cancels_once_and_second_timeout_pauses() {
    let mut g = deep_game();
    let mut s = deep_settings();
    s.deep.return_town_timeout_seconds = 30;
    let mut m = Machine::new(s, MachineState::default());
    // 直接进入 ReturningTown 状态并造一个永不结束的读条。
    g.area = "Town".to_owned();
    g.portal_casting_ms_remaining = 9_999_999;
    let mut q = VecDeque::new();
    q.push_back(NativeResult::ok());
    q.push_back(NativeResult::ok());
    g.native_faults.insert("return_town".to_owned(), q);
    m.state.status = Status::ReturningTown;
    m.state.deep.return_town_issued = false;
    m.state.deep.settle_intent_after_town = Some(deskrawl_managed::TownAfterIntent::StopAfterSort);

    tick_dt(&mut m, &mut g, 0); // 投递 ReturnTown（队列消耗 1）→ Stabilizing
    assert_eq!(m.state.status, Status::Stabilizing);
    assert_eq!(
        count_native(&g, |a| matches!(
            a,
            NativeAction::ReturnTown { cancel: true }
        )),
        0
    );

    tick_dt(&mut m, &mut g, 31_000); // 第一次超时 → 投递 cancel 一次
    assert_eq!(
        count_native(&g, |a| matches!(
            a,
            NativeAction::ReturnTown { cancel: true }
        )),
        1,
        "卡读条超时只取消一次"
    );
    assert_eq!(m.state.status, Status::Stabilizing);

    tick_dt(&mut m, &mut g, 31_000); // 第二次超时 → Paused
    assert_eq!(m.state.status, Status::Paused);
    assert_eq!(
        count_native(&g, |a| matches!(
            a,
            NativeAction::ReturnTown { cancel: true }
        )),
        1,
        "绝不反复取消读条"
    );
}

#[test]
fn reconnect_default_off_pauses_without_native_call() {
    let mut g = deep_game();
    let mut m = Machine::new(deep_settings(), MachineState::default());
    run_to_in_combat(&mut m, &mut g);
    g.native_calls.clear();
    g.game_state = "MainMenu".to_owned();
    m.tick(&mut g);
    assert_eq!(m.state.status, Status::Paused);
    assert!(
        g.native_calls.is_empty(),
        "未开启自动重连时不投递任何原生动作"
    );
}

#[test]
fn reconnect_flow_backoff_respects_interval_and_success_returns_to_checking() {
    let mut g = deep_game();
    let mut s = deep_settings();
    s.deep.auto_reconnect = true;
    s.deep.reconnect_mode = Some("Local".to_owned());
    s.deep.reconnect_slot_index = Some(1);
    s.deep.max_reconnect_attempts = 3;
    s.deep.reconnect_base_delay_seconds = 5;
    let mut m = Machine::new(s, MachineState::default());
    run_to_in_combat(&mut m, &mut g);
    g.native_calls.clear();

    // 断线回主菜单。
    g.game_state = "MainMenu".to_owned();
    m.tick(&mut g);
    assert_eq!(m.state.status, Status::Reconnecting);

    // 第一次投递注入一次 Refused 以观察退避。
    let mut q = VecDeque::new();
    q.push_back(NativeResult::refused("cooldown_or_not_ready", "暂时未就绪"));
    g.native_faults.insert("reconnect_slot".to_owned(), q);
    tick_dt(&mut m, &mut g, 0);
    assert_eq!(
        count_native(&g, |a| matches!(a, NativeAction::ReconnectSlot { .. })),
        1
    );
    assert_eq!(m.state.deep.reconnect_attempts, 1);
    let next_ms = m.state.deep.next_reconnect_ms;
    assert!(next_ms > g.clock_ms);

    // 退避间隔未到绝不重发。
    while g.clock_ms + 1_000 < next_ms {
        tick_dt(&mut m, &mut g, 500);
    }
    assert_eq!(
        count_native(&g, |a| matches!(a, NativeAction::ReconnectSlot { .. })),
        1,
        "退避间隔内不重发"
    );

    // 到点第二次投递默认模拟成功 → 进入 Playing 并稳定后回 Checking 而非直接 InCombat。
    g.clock_ms = next_ms;
    m.tick(&mut g);
    assert_eq!(
        count_native(&g, |a| matches!(a, NativeAction::ReconnectSlot { .. })),
        2
    );
    drive_until(
        &mut m,
        &mut g,
        50,
        600,
        "重连成功回到 Checking",
        |m, _g| m.state.status == Status::Checking,
    );
    assert_eq!(m.state.deep.reconnect_attempts, 0);
    assert_eq!(
        count_native(&g, |a| matches!(a, NativeAction::ReconnectSlot { .. })),
        2,
        "重连成功不再重复投递加载"
    );
}

#[test]
fn reconnect_mode_mismatch_and_missing_slot_and_max_attempts_pause() {
    // 模式不匹配拒绝自动重连。
    let mut g1 = deep_game();
    let mut s1 = deep_settings();
    s1.deep.auto_reconnect = true;
    s1.deep.reconnect_mode = Some("Local".to_owned());
    s1.deep.reconnect_slot_index = Some(0);
    let mut m1 = Machine::new(s1, MachineState::default());
    run_to_in_combat(&mut m1, &mut g1);
    g1.native_calls.clear();
    g1.online = true; // 断线前是在线角色
    m1.state.deep.last_character_mode = Some("Online".to_owned());
    g1.game_state = "MainMenu".to_owned();
    m1.tick(&mut g1);
    assert_eq!(m1.state.status, Status::Paused);
    assert!(m1.state.reason.as_deref().unwrap_or("").contains("不一致"));
    assert!(g1.native_calls.is_empty());

    // 槽位不存在立即暂停不重试（slot_index < 16 通过设置校验但模拟槽位总数只有 4）。
    let mut g2 = deep_game();
    let mut s2 = deep_settings();
    s2.deep.auto_reconnect = true;
    s2.deep.reconnect_mode = Some("Local".to_owned());
    s2.deep.reconnect_slot_index = Some(9);
    let mut m2 = Machine::new(s2, MachineState::default());
    run_to_in_combat(&mut m2, &mut g2);
    g2.native_calls.clear();
    m2.state.deep.last_character_mode = Some("Local".to_owned());
    g2.game_state = "MainMenu".to_owned();
    m2.tick(&mut g2); // → Reconnecting
    tick_dt(&mut m2, &mut g2, 0); // 投递第 1 次（被拒）
    assert_eq!(m2.state.status, Status::Paused);
    assert_eq!(
        count_native(&g2, |a| matches!(a, NativeAction::ReconnectSlot { .. })),
        1
    );
    for _ in 0..10 {
        tick_dt(&mut m2, &mut g2, 10_000);
    }
    assert_eq!(
        count_native(&g2, |a| matches!(a, NativeAction::ReconnectSlot { .. })),
        1,
        "槽位不存在绝不重试"
    );

    // 达最大尝试次数暂停。
    let mut g3 = deep_game();
    let mut s3 = deep_settings();
    s3.deep.auto_reconnect = true;
    s3.deep.reconnect_mode = Some("Local".to_owned());
    s3.deep.reconnect_slot_index = Some(0);
    s3.deep.max_reconnect_attempts = 2;
    s3.deep.reconnect_base_delay_seconds = 5;
    let mut m3 = Machine::new(s3, MachineState::default());
    run_to_in_combat(&mut m3, &mut g3);
    m3.state.deep.last_character_mode = Some("Local".to_owned());
    let mut q = VecDeque::new();
    for _ in 0..5 {
        q.push_back(NativeResult::refused("cooldown_or_not_ready", "忙"));
    }
    g3.native_faults.insert("reconnect_slot".to_owned(), q);
    g3.game_state = "MainMenu".to_owned();
    m3.tick(&mut g3); // → Reconnecting
    for _ in 0..5 {
        if m3.state.status == Status::Paused {
            break;
        }
        if m3.state.status == Status::Reconnecting && g3.clock_ms < m3.state.deep.next_reconnect_ms
        {
            g3.clock_ms = m3.state.deep.next_reconnect_ms;
        }
        m3.tick(&mut g3);
    }
    assert_eq!(m3.state.status, Status::Paused);
    assert_eq!(
        count_native(&g3, |a| matches!(a, NativeAction::ReconnectSlot { .. })),
        2
    );
    assert!(
        m3.state
            .reason
            .as_deref()
            .unwrap_or("")
            .contains("最大尝试次数")
    );
}

#[test]
fn equip_partial_equip_and_unknown_pause_immediately_without_retry() {
    for (outcome, is_partial) in [(BulkOutcome::Failed, true), (BulkOutcome::Unknown, false)] {
        let mut g = deep_game();
        let mut s = deep_settings();
        s.deep.equip_upgrade.enabled = true;
        s.deep.equip_upgrade.min_power_gain = 1.0;
        let mut m = Machine::new(s, MachineState::default());
        // 背包有一件高词条普通品质武器（equip_slot_type = 1 = Weapon），已穿戴空槽（Weapon slot_value = 0）。
        g.inventory.insert(
            3,
            SimSlot::gear("strong-w", 0, Some(500.0), false).with_equip_slot(1),
        );
        g.equipped.slots.clear();
        g.equipped.hero_class = Some(1);

        // 从 Idle 启动，在第一次到 TownNativePrep 之前预排原生故障（只影响 EquipItem tag，不影响拾取等）。
        let mut q = VecDeque::new();
        let mut fault = NativeResult {
            outcome,
            receipt: "rcpt-eq-1".to_owned(),
            detail: Some("注入换装故障".to_owned()),
            ..NativeResult::default()
        };
        fault.partial_equip = is_partial;
        q.push_back(fault);
        g.native_faults.insert("equip_item".to_owned(), q);

        m.command(Command::Run, &now(&g)).unwrap();
        drive_until(
            &mut m,
            &mut g,
            150,
            600,
            "换装故障导致暂停",
            |m, _g| m.state.status == Status::Paused,
        );
        let eq_calls = count_native(&g, |a| matches!(a, NativeAction::EquipItem { .. }));
        assert_eq!(eq_calls, 1, "换装失败后只投递一次绝不重试");
        let reason = m.state.reason.clone().unwrap_or_default();
        assert!(
            reason.contains("检查") && reason.contains("装备"),
            "暂停原因提示检查装备：{reason}"
        );
        let writes_cnt = g.writes.len();
        for _ in 0..5 {
            tick_dt(&mut m, &mut g, 600);
        }
        assert_eq!(m.state.status, Status::Paused);
        assert_eq!(
            count_native(&g, |a| matches!(a, NativeAction::EquipItem { .. })),
            1
        );
        assert_eq!(g.writes.len(), writes_cnt, "暂停后不再发锁定写入");
    }
}

#[test]
fn equip_success_replaces_slot_and_old_item_returns_to_bag() {
    let mut g = deep_game();
    let mut s = deep_settings();
    s.deep.equip_upgrade.enabled = true;
    s.deep.equip_upgrade.min_power_gain = 5.0;
    let mut m = Machine::new(s, MachineState::default());
    g.inventory.clear();
    // 已穿戴武器 slot_value = 0（Weapon），uid eq-old，词条 10 分（当前穿戴 affixes 在 EquippedSummary 中显式给出）。
    g.equipped.slots = vec![deskrawl_managed::EquippedSummarySlot {
        slot_value: 0,
        slot_name: "Weapon".to_owned(),
        uid: Some("old-weapon".to_owned()),
        affixes: vec![deskrawl_core::Affix {
            stat: 1,
            kind: 0,
            value: Some(10.0),
        }],
    }];
    // 背包源格 4 放强武器（might 200 → delta 190）。
    g.inventory.insert(
        4,
        SimSlot::gear("new-weapon", 0, Some(200.0), false).with_equip_slot(1),
    );
    m.command(Command::Run, &now(&g)).unwrap();
    // 在进图前停止推进以检查换装结果：等待装备投递成功并核对。
    drive_until(
        &mut m,
        &mut g,
        150,
        600,
        "装备换装投递完成",
        |m, _g| m.state.deep.equip_index >= 1 || m.state.status == Status::Paused,
    );
    assert_ne!(
        m.state.status,
        Status::Paused,
        "正常换装不应暂停：{:?}",
        m.state.reason
    );
    assert_eq!(
        count_native(&g, |a| matches!(a, NativeAction::EquipItem { .. })),
        1
    );
    assert_eq!(
        g.equipped
            .slots
            .iter()
            .find(|s| s.slot_value == 0)
            .and_then(|s| s.uid.as_deref()),
        Some("new-weapon")
    );
}

#[test]
fn buckets_preserve_user_locks_and_only_unlock_round_locked() {
    let mut g = deep_game();
    g.inventory.clear();
    // 3 件 Common(0) 未命中装备（保留规则只保留 Legendary(3)）。
    g.rules = native_rules_keep_rarity(Some("Legendary"), 0.0);
    // Legendary 规则 stats 需要 might >= 0.0：SimSlot 装备 might 给 Some(10.0)。
    for (idx, rar, might, locked, uid) in [
        (0, 0, 10.0, false, "c-nomatch-1"),
        (1, 0, 10.0, false, "c-nomatch-2"),
        (2, 0, 10.0, true, "c-user-locked"), // 用户手动锁定的非目标装备 → 不在 affected、不被卖也不被解。
        (3, 3, 10.0, false, "leg-match"), // Legendary 命中保留规则 → keeper 临时锁后必须还原为未锁。
        (4, 2, 10.0, false, "r-nonbucket"), // Rare 非本桶 → keeper 临时锁后必须还原。
    ] {
        let mut s = SimSlot::gear(uid, rar, Some(might), locked).with_equip_slot(1);
        s.asset = format!("asset-{uid}");
        g.inventory.insert(idx, s);
    }
    let mut ds = deep_settings();
    ds.action = BulkAction::Deposit; // 外层 action 非 Sell。
    ds.deep.disposition.enabled = true;
    ds.deep.disposition.common = DispositionAction::Sell;
    ds.deep.stop_after_return_town = true; // 一局结束整理完停，便于观察桶完成后的锁状态。
    let mut m = Machine::new(ds, MachineState::default());
    m.command(Command::Run, &now(&g)).unwrap();

    // 直接从城镇进 TownNativePrep 完成第 4 步（不等刷图局数，驱动到第 4 步完成或 Stopped/Paused）。
    drive_until(
        &mut m,
        &mut g,
        300,
        600,
        "分桶完成到第 5 步/Stopped",
        |m, _g| {
            (m.state.deep.town_prep_step == 5 && m.state.status == Status::TownNativePrep)
                || m.state.status == Status::Stopped
                || m.state.status == Status::Paused
        },
    );
    assert_ne!(
        m.state.status,
        Status::Paused,
        "分桶不应失败暂停：{:?}",
        m.state.reason
    );

    // 用户手动锁定的 item 2 仍锁定且仍在背包。
    assert_eq!(
        g.inventory.get(&2).map(|s| s.locked),
        Some(true),
        "用户原有锁绝不被解"
    );
    assert_eq!(
        g.inventory.get(&2).map(|s| s.uid.as_deref()),
        Some(Some("c-user-locked"))
    );
    // keeper item 3、4 仍在背包且锁已还原为 false。
    assert_eq!(
        g.inventory.get(&3).map(|s| s.locked),
        Some(false),
        "keeper 临时锁已还原"
    );
    assert_eq!(
        g.inventory.get(&4).map(|s| s.locked),
        Some(false),
        "非本桶临时锁已还原"
    );
    // 未锁定的非本桶物品绝不被出售：SimGame bulk Sell 只卖 sell_rarities 内品质，但第 0 步我们所有非本桶都被临时锁了。
    assert!(g.inventory.contains_key(&3) && g.inventory.contains_key(&4));
    // 桶确实发起过 Sell 批量动作。
    assert!(
        g.performs
            .iter()
            .any(|p| p.request.action == BulkAction::Sell),
        "执行了 Sell 桶批量命令"
    );
}

#[test]
fn bucket_no_affected_skips_without_any_lock_write() {
    let mut g = deep_game();
    g.inventory.clear();
    g.rules = native_rules_keep_rarity(Some("Common"), 0.0); // 所有 Common 都 Match → Common 桶 affected 为空。
    let mut s = SimSlot::gear("c-keep", 0, Some(10.0), false).with_equip_slot(1);
    s.asset = "asset-c".to_owned();
    g.inventory.insert(0, s);
    let mut ds = deep_settings();
    ds.deep.disposition.enabled = true;
    ds.deep.disposition.common = DispositionAction::Sell;
    let mut m = Machine::new(ds, MachineState::default());
    m.command(Command::Run, &now(&g)).unwrap();
    drive_until(
        &mut m,
        &mut g,
        150,
        600,
        "空桶跳过进入第 5 步",
        |m, _g| m.state.deep.town_prep_step == 5 || m.state.status == Status::InCombat,
    );
    assert!(g.writes.is_empty(), "空桶不写任何锁");
    assert!(g.performs.is_empty(), "空桶不调用批量 perform");
}

#[test]
fn deposit_only_overflow_skips_sell_salvage_buckets_and_pauses() {
    let mut g = deep_game();
    g.inventory.clear();
    g.rules = native_rules_keep_rarity(Some("Legendary"), 0.0);
    for i in 0..3u32 {
        let mut s = SimSlot::gear(&format!("u-{i}"), 0, Some(10.0), false).with_equip_slot(1);
        s.asset = format!("asset-u-{i}");
        g.inventory.insert(i, s); // 3 件 Common 未命中装备。
    }
    // 仓库塞满使 Deposit 存入 0 件。
    g.storage_size = 4;
    for i in 0..4u32 {
        g.storage.insert(i, SimSlot::stack(10));
    }
    // 即使面板有 Sell 开关也不执行 Sell/Salvage 桶（由 DepositOnly 剔除）。
    g.sell_rarities = vec![0, 1, 2, 3, 4];

    let mut s = deep_settings();
    s.deep.disposition.enabled = true;
    s.deep.disposition.common = DispositionAction::Sell;
    s.deep.disposition.rare = DispositionAction::Deposit; // 目标改成 Rare 桶无物品？要让 Deposit 桶有物品：放 1 件 Rare 未命中装备。
    s.deep.disposition.common = DispositionAction::Keep; // 只留 Rare 桶看是否执行？为同时验证 Sell 被剔除，保留 Sell common + Deposit rare。
    s.deep.disposition.common = DispositionAction::Sell;
    // 加一件 Rare(2) 未命中装备。
    let mut rs = SimSlot::gear("r-dep", 2, Some(10.0), false).with_equip_slot(1);
    rs.asset = "asset-r".to_owned();
    g.inventory.insert(10, rs);
    s.deep.disposition.overflow_policy = OverflowPolicy::DepositOnly;

    let mut m = Machine::new(s, MachineState::default());
    m.command(Command::Run, &now(&g)).unwrap();
    drive_until(
        &mut m,
        &mut g,
        300,
        600,
        "DepositOnly 满仓暂停",
        |m, _g| m.state.status == Status::Paused,
    );
    assert!(
        g.performs
            .iter()
            .all(|p| p.request.action == BulkAction::Deposit),
        "DepositOnly 绝不调用 Sell/Salvage perform"
    );
    assert!(m.state.reason.as_deref().unwrap_or("").contains("满"));
    // 临时锁已清理（解锁后用户无残留托管锁）。
    assert!(
        g.writes.iter().any(|w| !w.value),
        "暂停前已执行临时锁清理解锁"
    );
}

#[test]
fn restore_state_from_m13_active_statuses_pauses_clears_pending_and_rechecks_on_run() {
    let mut g = deep_game();
    let mut m = Machine::new(deep_settings(), MachineState::default());
    run_to_in_combat(&mut m, &mut g);

    // 构造带 pending_native 的活动状态（EnteringMap / Stabilizing / Reconnecting 等循环验证）。
    let statuses = [
        Status::Stabilizing,
        Status::EnteringMap,
        Status::InCombat,
        Status::AdvancingMythic,
        Status::RecoveringDeath,
        Status::ReturningTown,
        Status::TownNativePrep,
        Status::UnlockingBatch,
        Status::Reconnecting,
    ];
    for st in statuses {
        let mut st_state = m.state.clone();
        st_state.status = st;
        st_state.deep.pending_native = Some(deskrawl_managed::PendingNative {
            action_label: "测试".to_owned(),
            sent_ms: 1,
            deadline_ms: 100_000,
            kind_tag: "enter_map".to_owned(),
            param_summary: String::new(),
            target: deskrawl_managed::PendingTarget::EnterMap {
                map_id: "MapA".to_owned(),
                mythic_tier: 0,
            },
        });
        let json = serde_json::to_value(&st_state).unwrap();
        // serde(skip) 不持久化 pending_native，反序列化后也为 None；再手动塞入内存 pending 模拟运行态恢复调用。
        let mut de_state: MachineState = serde_json::from_value(json).unwrap();
        assert!(
            de_state.deep.pending_native.is_none(),
            "pending_native 不跨重启持久化"
        );
        de_state.deep.pending_native = st_state.deep.pending_native.clone();
        let restored = restore_state(de_state, "2026-12-26T00:00:00Z");
        assert_eq!(
            restored.status,
            Status::Paused,
            "{st:?} 重启后必须恢复 Paused"
        );
        assert!(
            restored.deep.pending_native.is_none(),
            "pending_native 被清空"
        );

        let mut m2 = Machine::new(deep_settings(), restored);
        g.native_calls.clear();
        m2.command(Command::Run, &now(&g)).unwrap();
        assert_eq!(
            m2.state.status,
            Status::Checking,
            "恢复点继续后从 Checking 重新评估"
        );
        m2.tick(&mut g);
        assert_eq!(
            count_native(&g, |a| matches!(
                a,
                NativeAction::EquipItem { .. } | NativeAction::ReconnectSlot { .. }
            )),
            0,
            "恢复继续首轮绝不盲目发换装或重连"
        );
    }
}

#[test]
fn max_cycles_budget_returns_town_and_stops() {
    let mut g = deep_game();
    let mut s = deep_settings();
    s.max_cycles = 1;
    let mut m = Machine::new(s, MachineState::default());
    run_to_in_combat(&mut m, &mut g);
    g.map_completion_shown = true;
    g.completion_shown_sim = true;
    drive_until(
        &mut m,
        &mut g,
        200,
        600,
        "max_cycles=1 完成一局后回城整理停止",
        |m, _g| m.state.status == Status::Stopped,
    );
    assert_eq!(m.state.stop, Some(StopOutcome::ReturnedToTown));
    assert_eq!(
        count_native(&g, |a| matches!(a, NativeAction::EnterMap { .. })),
        1,
        "没有开启第二局"
    );
}

#[test]
fn deep_run_suppresses_game_auto_run_before_enter_map() {
    let mut g = deep_game();
    g.native_auto_run_mode = 2; // NextStage 自动推进初始开启。
    let m_settings = deep_settings();
    let mut m = Machine::new(m_settings, MachineState::default());
    run_to_in_combat(&mut m, &mut g);
    assert_eq!(
        g.native_auto_run_mode, 0,
        "进入战斗前必须把原生 AutoRunMode 压为 Off"
    );
    assert!(m.state.deep.auto_run_suppressed);
    let pos_auto = g
        .native_calls
        .iter()
        .position(|a| matches!(a, NativeAction::SetAutoRunMode { mode: 0 }))
        .expect("应投递过 SetAutoRunMode(mode=0)");
    let pos_enter = g
        .native_calls
        .iter()
        .position(|a| matches!(a, NativeAction::EnterMap { .. }))
        .expect("应投递过 EnterMap");
    assert!(pos_auto < pos_enter, "关闭自动推进必须先于首次 EnterMap");
}

#[test]
fn deep_run_pauses_if_auto_run_suppression_rejected() {
    let mut g = deep_game();
    g.native_auto_run_mode = 2;
    g.native_faults.insert(
        "set_auto_run_mode".to_owned(),
        VecDeque::from([NativeResult::refused(
            "receiver_missing",
            "自动推进设置单例不可用",
        )]),
    );
    let mut m = Machine::new(deep_settings(), MachineState::default());
    m.command(Command::Run, &now(&g)).unwrap();
    drive_until(
        &mut m,
        &mut g,
        200,
        600,
        "因自动推进关闭失败而暂停",
        |m, _| m.state.status == Status::Paused,
    );
    assert!(m.state.reason.as_deref().unwrap_or("").contains("自动推进"));
    assert_eq!(
        count_native(&g, |a| matches!(a, NativeAction::EnterMap { .. })),
        0,
        "自动推进未关闭前绝不能投递 EnterMap"
    );
}

#[test]
fn resume_from_pause_rechecks_auto_run_mode() {
    let mut g = deep_game();
    let mut m = Machine::new(deep_settings(), MachineState::default());
    run_to_in_combat(&mut m, &mut g);
    assert!(m.state.deep.auto_run_suppressed);
    // 外部在暂停期间重新打开自动推进：恢复运行后状态机必须重新核对并压回 Off。
    m.command(Command::Pause, &now(&g)).unwrap();
    g.native_auto_run_mode = 2;
    m.command(Command::Run, &now(&g)).unwrap();
    assert!(!m.state.deep.auto_run_suppressed);
    drive_until(
        &mut m,
        &mut g,
        200,
        600,
        "恢复后重新关闭自动推进",
        |_, g| g.native_auto_run_mode == 0,
    );
}

#[test]
fn field_pickup_stops_on_no_progress() {
    let mut g = deep_game();
    let mut s = deep_settings();
    s.deep.pickup_in_field = true;
    s.deep.field_pickup_threshold = 2;
    s.deep.field_pickup_max_rounds = 4;
    let mut m = Machine::new(s, MachineState::default());
    run_to_in_combat(&mut m, &mut g);
    g.ground_drops_sim = 50;
    g.ground_pickup_blocked = true; // 背包满拾取不掉落数。
    for _ in 0..10 {
        tick_dt(&mut m, &mut g, 10);
    }
    assert!(
        count_native(&g, |a| matches!(a, NativeAction::PickupGround { .. })) <= 2,
        "零进展时场中拾取自动停止，不陷入拾取死循环"
    );
}

#[test]
fn return_on_full_chests_triggers_town_return_before_completion() {
    let mut g = deep_game();
    let mut catalog = deskrawl_core::ItemCatalog::default();
    catalog
        .item_categories
        .insert("chest_a".to_owned(), deskrawl_core::ItemCategory::Chest);
    g.item_catalog = Some(catalog);
    for i in 0..3 {
        let mut s = SimSlot::stack(1);
        s.uid = Some(format!("chest-{i}"));
        s.asset = "chest_a".to_owned();
        g.inventory.insert(60 + i, s);
    }
    let mut base = deep_settings();
    base.deep.auto_open_chests = true;
    base.deep.return_on_full_chests = 3;
    base.deep.pickup_ground = false;
    base.deep.carriage_collect = false;
    let mut m = Machine::new(base, MachineState::default());
    run_to_in_combat(&mut m, &mut g);
    drive_until(
        &mut m,
        &mut g,
        200,
        600,
        "宝箱满阈值回城",
        |_m, g| {
            count_native(g, |a| {
                matches!(a, NativeAction::ReturnTown { cancel: false })
            }) >= 1
        },
    );
    assert_eq!(
        m.state.deep.settle_intent_after_town,
        Some(TownAfterIntent::ContinueSameMap),
        "宝箱阈值回城后应继续同一地图（非结算回城）"
    );
}

#[test]
fn return_on_full_chests_zero_keeps_old_flow() {
    let mut g = deep_game();
    let mut catalog = deskrawl_core::ItemCatalog::default();
    catalog
        .item_categories
        .insert("chest_a".to_owned(), deskrawl_core::ItemCategory::Chest);
    g.item_catalog = Some(catalog);
    for i in 0..5 {
        let mut s = SimSlot::stack(1);
        s.uid = Some(format!("chest-{i}"));
        s.asset = "chest_a".to_owned();
        g.inventory.insert(60 + i, s);
    }
    let mut base = deep_settings();
    base.deep.auto_open_chests = true;
    base.deep.return_on_full_chests = 0;
    base.deep.pickup_ground = false;
    base.deep.carriage_collect = false;
    let mut m = Machine::new(base, MachineState::default());
    run_to_in_combat(&mut m, &mut g);
    // 阈值关闭：不会仅因背包有宝箱而回城。
    for _ in 0..20 {
        tick_dt(&mut m, &mut g, 600);
        assert_ne!(
            m.state.status,
            Status::ReturningTown,
            "关闭阈值时不应因背包宝箱回城"
        );
    }
}

#[test]
fn observe_miss_skips_round_and_reenters_same_map() {
    let mut g = deep_game();
    let mut s = deep_settings();
    s.deep.observe_stars = true;
    s.deep.pickup_ground = false;
    s.deep.carriage_collect = false;
    let mut m = Machine::new(s, MachineState::default());
    run_to_in_combat(&mut m, &mut g);
    g.map_completion_shown = true;
    tick_dt(&mut m, &mut g, 600);
    assert_eq!(m.state.cycles, 0, "观星未命中跳过局不计轮次");
    assert_eq!(m.state.deep.observe_missed_runs, 1);
    assert_eq!(m.state.status, Status::ReturningTown);
    assert_eq!(
        m.state.deep.settle_intent_after_town,
        Some(TownAfterIntent::ContinueSameMap)
    );
    drive_until(&mut m, &mut g, 400, 600, "回城后重进 MapA", |m, g| {
        m.state.status == Status::InCombat
            && count_native(
                g,
                |a| matches!(a, NativeAction::EnterMap { map_id, .. } if map_id == "MapA"),
            ) >= 2
    });
    assert_eq!(m.state.cycles, 0, "重进后仍未计轮次");
}

#[test]
fn observe_hit_counts_cycle_when_divine_gained() {
    let mut g = deep_game();
    let mut s = deep_settings();
    s.deep.observe_stars = true;
    s.deep.pickup_ground = false;
    s.deep.carriage_collect = false;
    let mut m = Machine::new(s, MachineState::default());
    run_to_in_combat(&mut m, &mut g);
    // 模拟本局获得一件神圣（Divine=4）装备。
    g.inventory
        .insert(70, SimSlot::gear("loot-divine", 4, Some(5.0), false));
    g.map_completion_shown = true;
    tick_dt(&mut m, &mut g, 600);
    assert_eq!(m.state.cycles, 1, "命中高价值奖励应正常计轮次");
    assert_eq!(m.state.deep.observe_missed_runs, 0);
    assert_eq!(m.state.status, Status::ReturningTown);
    assert_eq!(
        m.state.deep.settle_intent_after_town,
        Some(TownAfterIntent::EnterTarget)
    );
}

#[test]
fn observe_miss_switch_map_reenters_other_map() {
    let mut g = deep_game();
    let mut s = deep_settings();
    s.deep.strategy = FarmStrategy::DualMap;
    s.deep.primary_map_id = "MapA".to_owned();
    s.deep.secondary_map_id = "MapB".to_owned();
    s.deep.observe_stars = true;
    s.deep.observe_miss_action = ObserveMissAction::SwitchMap;
    s.deep.pickup_ground = false;
    s.deep.carriage_collect = false;
    let mut m = Machine::new(s, MachineState::default());
    run_to_in_combat(&mut m, &mut g);
    g.map_completion_shown = true;
    tick_dt(&mut m, &mut g, 600);
    assert_eq!(m.state.cycles, 0);
    assert_eq!(m.state.deep.observe_next_map.as_deref(), Some("MapB"));
    drive_until(&mut m, &mut g, 400, 600, "改刷 MapB", |m, g| {
        m.state.status == Status::InCombat
            && count_native(
                g,
                |a| matches!(a, NativeAction::EnterMap { map_id, .. } if map_id == "MapB"),
            ) >= 1
    });
}

#[test]
fn full_bag_pauses_or_returns_according_to_player_choice() {
    for (choice, expected) in [
        ("pause", Status::Paused),
        ("return_town", Status::ReturningTown),
    ] {
        let mut g = deep_game();
        let mut settings = deep_settings();
        settings.deep.full_bag = serde_json::from_value(serde_json::json!(choice)).unwrap();
        let mut m = Machine::new(settings, MachineState::default());
        run_to_in_combat(&mut m, &mut g);
        for i in 0..g.inventory_size {
            g.inventory.insert(i, SimSlot::stack(1));
        }
        drive_until(&mut m, &mut g, 20, 600, choice, |m, _| {
            m.state.status == expected
        });
    }
}

#[test]
fn mythic_single_run_returns_before_paying_for_another_challenge() {
    let mut g = deep_game();
    let mut s = deep_settings();
    s.deep.primary_map_id = "MythA".to_owned();
    s.deep.stop_after_return_town = true;
    let mut m = Machine::new(s, MachineState::default());
    run_to_in_combat(&mut m, &mut g);
    g.map_completion_shown = true;
    g.completion_shown_sim = true;
    drive_until(&mut m, &mut g, 160, 600, "回城停止", |m, _| {
        m.state.status == Status::Stopped
    });
    assert_eq!(m.state.cycles, 1);
    assert_eq!(
        count_native(&g, |a| matches!(a, NativeAction::MythicAdvance { .. })),
        0
    );
    assert_eq!(
        count_native(&g, |a| matches!(a, NativeAction::EnterMap { .. })),
        1
    );
}

#[test]
fn mythic_loot_is_collected_and_unlocked_gear_deposited_before_stop() {
    let mut g = deep_game();
    let mut s = deep_settings();
    s.deep.primary_map_id = "MythA".to_owned();
    s.deep.pickup_in_field = true;
    s.deep.field_pickup_threshold = 1;
    s.deep.stop_after_return_town = true;
    let mut m = Machine::new(s, MachineState::default());
    run_to_in_combat(&mut m, &mut g);
    g.ground_drops_sim = 3;
    drive_until(&mut m, &mut g, 20, 600, "场中拾取", |_, g| {
        g.ground_drops_sim == 0
    });
    g.inventory
        .insert(70, SimSlot::gear("rift-loot", 0, Some(5.0), false));
    g.inventory
        .insert(71, SimSlot::gear("rift-keep", 2, Some(9.0), true));
    g.carriage_items_sim = 2;
    g.ground_drops_sim = 1;
    g.map_completion_shown = true;
    g.completion_shown_sim = true;
    drive_until(&mut m, &mut g, 160, 600, "回城清包停止", |m, _| {
        m.state.status == Status::Stopped
    });
    assert_eq!(g.ground_drops_sim, 0);
    assert_eq!(g.carriage_items_sim, 0);
    assert!(
        g.storage
            .values()
            .any(|s| s.uid.as_deref() == Some("rift-loot"))
    );
    assert_eq!(g.inventory[&71].uid.as_deref(), Some("rift-keep"));
}

#[test]
fn same_size_drop_after_empty_ground_is_new_loot() {
    let mut g = deep_game();
    let mut s = deep_settings();
    s.deep.pickup_in_field = true;
    s.deep.field_pickup_threshold = 1;
    let mut m = Machine::new(s, MachineState::default());
    run_to_in_combat(&mut m, &mut g);
    for expected in 1..=2 {
        g.ground_drops_sim = 1;
        tick_dt(&mut m, &mut g, 600);
        assert_eq!(g.ground_drops_sim, 0);
        assert_eq!(m.state.deep.field_pickup_count, expected);
        tick_dt(&mut m, &mut g, 600);
    }
}

#[test]
fn rift_without_panel_waits_for_stable_stop_then_collects_without_reentry() {
    let mut g = deep_game();
    let mut s = deep_settings();
    s.deep.primary_map_id = "MythA".to_owned();
    let mut m = Machine::new(s, MachineState::default());
    run_to_in_combat(&mut m, &mut g);
    tick_dt(&mut m, &mut g, 600);
    g.stopped_in_combat = true;
    for _ in 0..10 {
        tick_dt(&mut m, &mut g, 1000);
        assert_eq!(m.state.status, Status::InCombat);
    }
    g.stopped_in_combat = false;
    tick_dt(&mut m, &mut g, 600);
    g.stopped_in_combat = true;
    g.ground_drops_sim = 4;
    g.carriage_items_sim = 4;
    for _ in 0..10 {
        tick_dt(&mut m, &mut g, 1000);
        assert_eq!(m.state.status, Status::InCombat);
    }
    drive_until(&mut m, &mut g, 150, 600, "无结算回城", |m, _| {
        m.state.status == Status::Stopped
    });
    assert_eq!(m.state.cycles, 0);
    assert_eq!(g.ground_drops_sim, 0);
    assert_eq!(g.carriage_items_sim, 0);
    assert_eq!(
        count_native(&g, |a| matches!(a, NativeAction::EnterMap { .. })),
        1
    );
}

#[test]
fn interrupted_return_town_retries_automatically_and_caps_at_three() {
    let mut g = deep_game();
    let mut s = deep_settings();
    s.deep.return_town_timeout_seconds = 30;
    let mut m = Machine::new(s, MachineState::default());
    run_to_in_combat(&mut m, &mut g);

    // 模拟第 1 次回城 ok 但传送被打断（未切场且不在读条），第 2 次重试后正常回城。
    let mut q = VecDeque::new();
    q.push_back(NativeResult::ok());
    g.native_faults.insert("return_town".to_owned(), q);
    g.map_completion_shown = true;
    g.completion_shown_sim = true;

    drive_until(
        &mut m,
        &mut g,
        50,
        600,
        "首次回城进入 Stabilizing",
        |m, _| {
            m.state.status == Status::Stabilizing && m.state.deep.stabilize_target_area == "Town"
        },
    );
    assert_eq!(g.area, "Combat");
    assert_eq!(
        count_native(&g, |a| matches!(
            a,
            NativeAction::ReturnTown { cancel: false }
        )),
        1
    );

    // 6s 后检测到仍在 Combat 且未读条，自动重试回城并成功切回城镇。
    tick_dt(&mut m, &mut g, 6_500);
    assert_eq!(m.state.status, Status::ReturningTown);
    assert_eq!(m.state.deep.return_town_retries, 1);
    drive_until(
        &mut m,
        &mut g,
        50,
        600,
        "重试回城后完成整理并二次进图",
        |m, _| m.state.status == Status::InCombat && m.state.cycles >= 1,
    );
    assert_eq!(
        count_native(&g, |a| matches!(
            a,
            NativeAction::ReturnTown { cancel: false }
        )),
        2
    );
    assert_eq!(m.state.deep.return_town_retries, 0);

    // 连续 4 次回城均被打断：最多自动重试 3 次，随后安全暂停。
    let mut q2 = VecDeque::new();
    for _ in 0..4 {
        q2.push_back(NativeResult::ok());
    }
    g.native_faults.insert("return_town".to_owned(), q2);
    g.map_completion_shown = true;
    g.completion_shown_sim = true;
    drive_until(
        &mut m,
        &mut g,
        400,
        2_500,
        "超过 3 次重试后安全暂停",
        |m, _| m.state.status == Status::Paused,
    );
    assert_eq!(m.state.deep.return_town_retries, 3);
    assert_eq!(
        count_native(&g, |a| matches!(
            a,
            NativeAction::ReturnTown { cancel: false }
        )),
        6,
        "前 2 次 + 本轮首次 1 次 + 自动重试 3 次 = 6 次"
    );
}
