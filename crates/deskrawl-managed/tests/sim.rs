//! 托管状态机在模拟后端上的测试：完整一轮、限额、在线拒绝、暂停与恢复、回滚，以及
//! “每个步骤 × 每种故障”的失败注入（`docs/managed-spike.md` 第 5.4 节）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use deskrawl_managed::sim::{Fault, GRAND, PLAIN, SimGame, SimSlot};
use deskrawl_managed::{
    BulkAction, Command, CommandError, LockOutcome, Machine, MachineState, ManagedBackend,
    ManagedSettings, RoundOutcome, RoundReceipt, Status, StepOutcome, StopOutcome, restore_state,
};

const MAX_TICKS: usize = 2_000;

fn settings(action: BulkAction, max_cycles: u32) -> ManagedSettings {
    ManagedSettings {
        action,
        salvage_rarity: (action == BulkAction::Salvage).then(|| "TierGrand".to_owned()),
        max_cycles,
        ..ManagedSettings::default()
    }
}

fn machine(action: BulkAction, max_cycles: u32) -> Machine {
    Machine::new(settings(action, max_cycles), MachineState::default())
}

fn run(m: &mut Machine, game: &SimGame) -> Vec<RoundReceipt> {
    m.command(Command::Run, &game.now()).unwrap().receipts
}

/// 模拟用户：在 `AwaitingUser` 中等待 `delay` 次推进后按下批量按钮。
struct User {
    delay: usize,
    waited: usize,
    presses: usize,
}

impl User {
    fn prompt() -> Self {
        Self {
            delay: 1,
            waited: 0,
            presses: 0,
        }
    }

    fn act(&mut self, m: &Machine, game: &mut SimGame) {
        if m.state.status != Status::AwaitingUser {
            self.waited = 0;
            return;
        }
        self.waited += 1;
        if self.waited > self.delay {
            let rarity = (m.settings.action == BulkAction::Salvage).then_some(GRAND);
            game.bulk(m.settings.action, rarity);
            self.presses += 1;
            self.waited = 0;
        }
    }
}

/// 推进直到不再运行；返回期间写出的全部轮次回执。
fn drive(
    m: &mut Machine,
    game: &mut SimGame,
    user: &mut User,
    mut before: impl FnMut(&Machine, &mut SimGame),
) -> Vec<RoundReceipt> {
    let mut receipts = Vec::new();
    for _ in 0..MAX_TICKS {
        if !m.state.status.is_active() {
            return receipts;
        }
        before(m, game);
        user.act(m, game);
        let report = m.tick(game);
        receipts.extend(report.receipts);
    }
    panic!("状态机卡住：{:?} {:?}", m.state.status, m.state.waiting);
}

fn drive_plain(m: &mut Machine, game: &mut SimGame) -> Vec<RoundReceipt> {
    drive(m, game, &mut User::prompt(), |_, _| {})
}

/// 推进直到满足条件（仍在运行）。
fn drive_until(m: &mut Machine, game: &mut SimGame, cond: impl Fn(&Machine) -> bool) {
    for _ in 0..MAX_TICKS {
        if cond(m) {
            return;
        }
        assert!(m.state.status.is_active(), "提前结束：{:?}", m.state);
        let _ = m.tick(game);
    }
    panic!("条件未满足：{:?}", m.state.status);
}

#[test]
fn full_round_locks_keepers_waits_for_user_and_verifies() {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    let mut user = User::prompt();
    let receipts = drive(&mut m, &mut game, &mut user, |_, _| {});

    assert_eq!(m.state.status, Status::Stopped);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert_eq!(m.state.cycles, 1);
    assert_eq!(user.presses, 1);
    // 两件要保留的物品（含 Unknown）被锁定并留下；用户原有的锁不变；其余被存入。
    let left: Vec<u32> = game.inventory.keys().copied().collect();
    assert_eq!(left, [0, 1, 4, 5]);
    assert!(game.inventory.values().all(|s| s.locked));
    assert_eq!(game.writes.len(), 2);
    assert!(
        game.writes
            .iter()
            .all(|w| w.value && w.outcome == LockOutcome::Written)
    );

    let plan = m.state.last_plan.as_ref().unwrap();
    assert_eq!(
        (plan.keep, plan.already_locked, plan.locks.len()),
        (3, 1, 2)
    );
    assert_eq!(plan.affected.len(), 3);
    assert!(plan.locks.iter().any(|s| s.unknown));

    let last = receipts.last().unwrap();
    assert!(last.id.starts_with("managed-"));
    assert_eq!(last.round.outcome, Some(RoundOutcome::Completed));
    assert!(!last.critical);
    let verification = last.round.verification.as_ref().unwrap();
    assert_eq!((verification.checked, verification.processed), (2, 3));
    assert!(verification.missing.is_empty());
    let commit = last.round.commit.as_ref().unwrap();
    assert_eq!((commit.button.as_str(), commit.affected), ("全部存入", 3));
    // 每个锁定步骤都对应一条成功写入的 M7 回执。
    for step in &last.round.steps {
        assert_eq!(step.outcome, StepOutcome::Locked);
        let receipt = step.receipt.as_deref().unwrap();
        assert!(game.writes.iter().any(|w| w.receipt == receipt));
    }
    // 提交点也写出过一次回执（等待用户时）。
    assert!(receipts.iter().any(|r| r.status == Status::AwaitingUser));
}

#[test]
fn salvage_only_protects_items_of_the_chosen_rarity() {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Salvage, 1);
    run(&mut m, &game);
    drive_plain(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    let plan = m.state.last_plan.as_ref().unwrap();
    assert_eq!(plan.locks.len(), 2);
    assert_eq!(plan.affected.len(), 1);
    assert_eq!(plan.button, "全部分解（TierGrand）");
    // 普通品质与可堆叠物品不受分解影响。
    let left: Vec<u32> = game.inventory.keys().copied().collect();
    assert_eq!(left, [0, 1, 2, 4, 5, 6]);
}

#[test]
fn nothing_to_do_returns_to_observing_until_inventory_changes() {
    let mut game = SimGame::default();
    game.inventory
        .insert(4, SimSlot::gear("uid-e", GRAND, Some(20.0), true));
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    let mut receipts = Vec::new();
    for _ in 0..20 {
        receipts.extend(m.tick(&mut game).receipts);
    }
    assert_eq!(m.state.status, Status::Observing);
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].round.outcome, Some(RoundOutcome::NothingToDo));
    assert!(m.state.waiting.as_deref().unwrap().contains("等待背包变化"));
    assert_eq!(m.state.cycles, 0);
    // 回城卸货：背包出现新物品后开始下一轮。
    game.inventory
        .insert(9, SimSlot::gear("uid-new", PLAIN, Some(1.0), false));
    let receipts = drive_plain(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert_eq!(m.state.rounds, 2);
    assert_eq!(receipts.last().unwrap().round.number, 2);
}

#[test]
fn rounds_wait_for_town_and_inventory_change() {
    let mut game = SimGame::standard();
    game.area = "Combat".to_owned();
    let mut m = machine(BulkAction::Deposit, 2);
    run(&mut m, &game);
    for _ in 0..5 {
        let _ = m.tick(&mut game);
    }
    assert_eq!(m.state.status, Status::Observing);
    assert!(m.state.round.is_none());
    assert!(m.state.waiting.as_deref().unwrap().contains("不在城镇"));
    game.area = "Town".to_owned();
    let mut user = User::prompt();
    while !(m.state.cycles == 1 && m.state.status == Status::Observing) {
        assert!(m.state.status.is_active(), "{:?}", m.state.reason);
        user.act(&m, &mut game);
        let _ = m.tick(&mut game);
    }
    // 第二轮需要新物品。
    for _ in 0..5 {
        user.act(&m, &mut game);
        let _ = m.tick(&mut game);
    }
    assert_eq!(m.state.status, Status::Observing);
    game.inventory
        .insert(20, SimSlot::gear("uid-g", GRAND, Some(9.0), false));
    game.inventory
        .insert(21, SimSlot::gear("uid-h", PLAIN, Some(9.0), false));
    drive(&mut m, &mut game, &mut user, |_, _| {});
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert_eq!(m.state.cycles, 2);
    assert!(game.inventory.contains_key(&20) && !game.inventory.contains_key(&21));
}

#[test]
fn online_character_refuses_locks_but_still_plans() {
    let mut game = SimGame::standard();
    game.online = true;
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    let receipts = drive_plain(&mut m, &mut game);
    assert_eq!(m.state.status, Status::Paused);
    let reason = m.state.reason.as_deref().unwrap();
    assert!(reason.contains("若允许，将锁定 2 件"), "{reason}");
    assert!(game.writes.is_empty());
    let plan = m.state.last_plan.as_ref().unwrap();
    assert_eq!(plan.locks.len(), 2);
    assert!(plan.write_refusal.is_some());
    assert!(plan.summary().starts_with("若允许，将锁定 2 件"));
    assert_eq!(receipts.last().unwrap().status, Status::Paused);

    // 允许在线写入后继续：重新规划并完成。
    game.allow_online = true;
    run(&mut m, &game);
    drive_plain(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert_eq!(game.writes.len(), 2);
}

#[test]
fn first_managed_lock_is_limited_to_one_item() {
    let mut game = SimGame::standard();
    game.applied_before = false;
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive_plain(&mut m, &mut game);
    assert_eq!(m.state.status, Status::Paused);
    assert!(
        m.state
            .reason
            .as_deref()
            .unwrap()
            .contains("第一次锁定只允许 1 件")
    );
    assert_eq!(game.writes.len(), 1);
    run(&mut m, &game);
    drive_plain(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert_eq!(game.writes.len(), 2);
}

#[test]
fn at_most_fifty_locks_per_round() {
    let mut game = SimGame::default();
    for i in 0..60 {
        game.inventory.insert(
            i,
            SimSlot::gear(&format!("uid-{i}"), GRAND, Some(9.0), false),
        );
    }
    game.inventory.insert(70, SimSlot::stack(3));
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive_plain(&mut m, &mut game);
    assert_eq!(m.state.status, Status::Paused);
    assert_eq!(game.writes.len(), 50);
    // 继续：本轮已用完限额，仍然暂停，不写入。
    run(&mut m, &game);
    drive_plain(&mut m, &mut game);
    assert_eq!(m.state.status, Status::Paused);
    assert!(m.state.reason.as_deref().unwrap().contains("仍有 10 件"));
    assert_eq!(game.writes.len(), 50);
    // 用户在游戏中手动锁定剩余物品后继续。
    for slot in game.inventory.values_mut().filter(|s| s.uid.is_some()) {
        slot.locked = true;
    }
    run(&mut m, &game);
    let receipts = drive_plain(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    let round = &receipts.last().unwrap().round;
    assert_eq!(round.locked.len(), 50);
    assert_eq!(round.verification.as_ref().unwrap().checked, 50);
    assert_eq!(game.inventory.len(), 60);
}

#[test]
fn pause_and_resume_replans_without_repeating_locks() {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive_until(&mut m, &mut game, |m| m.state.step == Some(1));
    let report = m.command(Command::Pause, &game.now()).unwrap();
    assert_eq!(m.state.status, Status::Paused);
    assert_eq!(report.receipts.len(), 1);
    assert_eq!(game.writes.len(), 1);
    // 暂停期间不推进。
    assert!(!m.tick(&mut game).changed);
    run(&mut m, &game);
    let receipts = drive_plain(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert_eq!(game.writes.len(), 2);
    let round = &receipts.last().unwrap().round;
    let plan = round.plan.as_ref().unwrap();
    assert_eq!((plan.locks.len(), plan.already_locked), (1, 2));
    assert_eq!(round.locked.len(), 2);
    assert_eq!(round.pauses.len(), 1);
}

#[test]
fn rollback_before_commit_only_unlocks_managed_locks() {
    let mut game = SimGame::standard();
    let initial = game.locked_by_uid();
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive_until(&mut m, &mut game, |m| m.state.step == Some(1));
    let report = m
        .command(Command::Stop { rollback: true }, &game.now())
        .unwrap();
    assert!(report.receipts.is_empty());
    assert_eq!(m.state.status, Status::RollingBack);
    let receipts = drive_plain(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::RolledBack));
    assert_eq!(game.locked_by_uid(), initial);
    let unlocks: Vec<_> = game.writes.iter().filter(|w| !w.value).collect();
    assert_eq!(unlocks.len(), 1);
    assert_eq!(unlocks[0].uid.as_deref(), Some("uid-a"));
    let round = &receipts.last().unwrap().round;
    assert_eq!(round.outcome, Some(RoundOutcome::RolledBack));
    assert_eq!(round.rollback.len(), 1);
    assert!(round.rollback[0].ok);
}

#[test]
fn rollback_is_refused_after_the_commit_point() {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive_until(&mut m, &mut game, |m| {
        m.state.status == Status::AwaitingUser
    });
    let error = m
        .command(Command::Stop { rollback: true }, &game.now())
        .unwrap_err();
    assert!(matches!(error, CommandError::Conflict(_)));
    m.command(Command::Stop { rollback: false }, &game.now())
        .unwrap();
    assert_eq!(m.state.stop, Some(StopOutcome::UserStopped));
    // 托管加的锁保留。
    assert_eq!(game.managed_locked().len(), 2);
    assert!(game.inventory[&0].locked && game.inventory[&1].locked);
}

#[test]
fn awaiting_user_times_out_into_paused_and_resumes() {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Deposit, 1);
    m.settings.await_timeout_minutes = 1;
    run(&mut m, &game);
    drive_until(&mut m, &mut game, |m| {
        m.state.status == Status::AwaitingUser
    });
    let mut idle = User {
        delay: usize::MAX,
        waited: 0,
        presses: 0,
    };
    drive(&mut m, &mut game, &mut idle, |_, _| {});
    assert_eq!(m.state.status, Status::Paused);
    assert!(m.state.reason.as_deref().unwrap().contains("等待用户超时"));
    run(&mut m, &game);
    drive_until(&mut m, &mut game, |m| {
        m.state.status == Status::AwaitingUser
    });
    drive_plain(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
}

#[test]
fn losing_a_managed_lock_is_critical() {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive_until(&mut m, &mut game, |m| {
        m.state.status == Status::AwaitingUser
    });
    game.inventory.get_mut(&1).unwrap().locked = false;
    let receipts = drive_plain(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::Critical));
    let last = receipts.last().unwrap();
    assert!(last.critical);
    let missing = &last.round.verification.as_ref().unwrap().missing;
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].index, 1);
}

#[test]
fn time_budget_stops_the_run() {
    let mut game = SimGame::standard();
    game.area = "Combat".to_owned();
    let mut m = machine(BulkAction::Deposit, 0);
    m.settings.time_budget_minutes = 1;
    run(&mut m, &game);
    drive_plain(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::TimeBudget));
}

#[test]
fn invalid_setup_pauses_in_checking() {
    let mut game = SimGame::standard();
    game.rules.rules.clear();
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive_plain(&mut m, &mut game);
    assert_eq!(m.state.status, Status::Paused);
    assert!(
        m.state
            .reason
            .as_deref()
            .unwrap()
            .contains("没有启用的规则")
    );

    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Salvage, 1);
    m.settings.salvage_rarity = Some("TierMissing".to_owned());
    run(&mut m, &game);
    drive_plain(&mut m, &mut game);
    assert!(m.state.reason.as_deref().unwrap().contains("TierMissing"));
}

#[test]
fn commands_are_checked_against_the_state() {
    let game = SimGame::standard();
    let now = game.now();
    let mut m = machine(BulkAction::Deposit, 1);
    for command in [
        Command::Pause,
        Command::Stop { rollback: false },
        Command::Reset,
    ] {
        assert!(matches!(
            m.command(command, &now),
            Err(CommandError::Conflict(_))
        ));
    }
    m.command(Command::Run, &now).unwrap();
    assert!(m.command(Command::Run, &now).is_err());
    // M10b：运行中修改设置不再报错，而是暂存为 pending_settings，待核验完成后生效。
    assert!(!m.set_settings(ManagedSettings::default()).unwrap());
    assert!(m.state.pending_settings.is_some());
    assert!(m.state.pending_replan);
    m.command(Command::Pause, &now).unwrap();
    assert!(m.set_settings(settings(BulkAction::Sell, 3)).unwrap());
    assert!(m.state.pending_settings.is_none());
    assert!(
        m.set_settings(ManagedSettings {
            await_timeout_minutes: 0,
            ..ManagedSettings::default()
        })
        .is_err()
    );
    m.command(Command::Reset, &now).unwrap();
    assert_eq!(m.state.status, Status::Idle);
    m.command(Command::Run, &now).unwrap();
    m.command(Command::Stop { rollback: false }, &now).unwrap();
    assert!(m.command(Command::Run, &now).is_err());
    m.command(Command::Reset, &now).unwrap();
    assert_eq!(m.state.status, Status::Idle);
}

#[test]
fn restart_never_resumes_automatically() {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive_until(&mut m, &mut game, |m| m.state.step == Some(1));
    let saved: MachineState =
        serde_json::from_value(serde_json::to_value(&m.state).unwrap()).unwrap();
    let restored = restore_state(saved, "later");
    assert_eq!(restored.status, Status::Paused);
    assert!(restored.reason.as_deref().unwrap().contains("程序重启"));
    assert_eq!(restored.round.as_ref().unwrap().locked.len(), 1);
    let mut m = Machine::new(m.settings.clone(), restored);
    run(&mut m, &game);
    drive_plain(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert_eq!(game.writes.len(), 2);

    let stopped = restore_state(m.state.clone(), "later");
    assert_eq!(stopped.status, Status::Idle);
    assert!(stopped.round.is_none() && stopped.stop.is_none());
    assert_eq!(stopped.rounds, 1);
}

// ---- 失败注入 ----

const STEPS: [Status; 6] = [
    Status::Checking,
    Status::Observing,
    Status::Planning,
    Status::Executing,
    Status::AwaitingUser,
    Status::Verifying,
];

/// 在 `step` 首次出现时注入 `fault`，跑到暂停或停止。
fn inject(step: Status, fault: Fault) -> (Machine, SimGame, Vec<RoundReceipt>, bool) {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Deposit, 1);
    // 观察中离开城镇或开始保存是正常等待，用运行时间上限结束。
    m.settings.time_budget_minutes = 30;
    run(&mut m, &game);
    let mut injected = false;
    let mut user = User::prompt();
    let receipts = drive(&mut m, &mut game, &mut user, |m, game| {
        if !injected && m.state.status == step {
            fault.apply(game);
            injected = true;
        }
    });
    (m, game, receipts, injected)
}

/// 回执与模拟游戏一致；用户原有的锁从未被改动。
fn check_consistency(label: &str, m: &Machine, game: &SimGame, receipts: &[RoundReceipt]) {
    let status = m.state.status;
    assert!(
        matches!(status, Status::Paused | Status::Stopped),
        "{label}：结束于 {status:?}"
    );
    for uid in ["uid-e", "uid-f"] {
        assert!(
            !game.writes.iter().any(|w| w.uid.as_deref() == Some(uid)),
            "{label}：改动了用户原有的锁 {uid}"
        );
    }
    let Some(round) = m.state.round.as_ref() else {
        return;
    };
    let last = receipts
        .iter()
        .rev()
        .find(|r| r.round.id == round.id)
        .unwrap_or_else(|| panic!("{label}：本轮没有回执"));
    assert_eq!(last.status, status, "{label}：回执状态与状态机不一致");
    assert_eq!(&last.round, round, "{label}：回执内容与状态机不一致");
    let written: Vec<&str> = game
        .writes
        .iter()
        .filter(|w| w.value && w.outcome == LockOutcome::Written)
        .map(|w| w.receipt.as_str())
        .collect();
    let recorded: Vec<&str> = round
        .locked
        .iter()
        .map(|r| r.receipt.as_deref().unwrap())
        .collect();
    assert_eq!(written, recorded, "{label}：托管锁与写入记录不一致");
    for step in &round.steps {
        if let Some(receipt) = &step.receipt {
            assert!(
                game.writes.iter().any(|w| &w.receipt == receipt),
                "{label}：步骤回执 {receipt} 没有对应写入"
            );
        }
    }
    // 仍在背包中的托管锁都处于锁定状态（回滚过的除外）。
    let rolled: Vec<_> = round
        .rollback
        .iter()
        .filter(|e| e.ok)
        .map(|e| &e.item)
        .collect();
    for record in &round.locked {
        let present = game
            .inventory
            .values()
            .find(|s| s.uid.as_deref().map(deskrawl_game::uid_digest) == record.item.uid_digest);
        if let Some(slot) = present
            && !rolled.contains(&&record.item)
        {
            assert!(
                slot.locked,
                "{label}：托管锁 {:?} 已解锁",
                record.item.index
            );
        }
    }
}

fn expected_after_fault(step: Status, fault: Fault) -> Option<StopOutcome> {
    match (step, fault) {
        (_, Fault::GameUpdate) if step != Status::Checking => Some(StopOutcome::Failed),
        (Status::AwaitingUser | Status::Verifying, Fault::UserProcessesLocked) => {
            Some(StopOutcome::Critical)
        }
        (Status::Checking | Status::Observing, Fault::LeaveTown | Fault::SavingStarts) => {
            Some(StopOutcome::TimeBudget)
        }
        _ => None,
    }
}

#[test]
fn every_fault_at_every_step_ends_paused_or_stopped_with_consistent_receipts() {
    let mut paused = 0;
    for step in STEPS {
        for fault in Fault::ALL {
            let label = format!("{step:?} × {fault:?}");
            let (m, game, receipts, injected) = inject(step, fault);
            assert!(injected, "{label}：未到达该步骤");
            check_consistency(&label, &m, &game, &receipts);
            if let Some(expected) = expected_after_fault(step, fault) {
                assert_eq!(m.state.stop, Some(expected), "{label}");
            }
            if m.state.status != Status::Paused {
                continue;
            }
            paused += 1;

            // 排除问题后继续：重新检查、重新计划并跑完一轮。
            let mut resumed = m.clone();
            let mut healed = game.clone();
            Fault::heal(&mut healed);
            run(&mut resumed, &healed);
            let more = drive_plain(&mut resumed, &mut healed);
            let mut all = receipts.clone();
            all.extend(more);
            check_consistency(&format!("{label} → 继续"), &resumed, &healed, &all);
            assert_eq!(
                resumed.state.stop,
                Some(StopOutcome::CycleLimit),
                "{label} → 继续：{:?}",
                resumed.state.reason
            );

            // 提交点之前回滚：模拟游戏的锁定状态回到运行前（按 uid 比较）。
            let committed = m.state.round.as_ref().is_some_and(|r| r.commit.is_some());
            let mut rolled = m.clone();
            let mut healed = game.clone();
            Fault::heal(&mut healed);
            let result = rolled.command(Command::Stop { rollback: true }, &healed.now());
            if committed {
                assert!(result.is_err(), "{label}：提交点之后不应允许回滚");
                continue;
            }
            let mut all = receipts.clone();
            all.extend(result.unwrap().receipts);
            all.extend(drive_plain(&mut rolled, &mut healed));
            check_consistency(&format!("{label} → 回滚"), &rolled, &healed, &all);
            assert_eq!(rolled.state.stop, Some(StopOutcome::RolledBack), "{label}");
            let initial = SimGame::standard().locked_by_uid();
            for (uid, locked) in healed.locked_by_uid() {
                assert_eq!(Some(&locked), initial.get(&uid), "{label} → 回滚：{uid}");
            }
        }
    }
    assert!(paused > 20, "暂停的组合太少：{paused}");
}

#[test]
fn faults_have_receipts_in_document_shape() {
    let (m, _, receipts, _) = inject(Status::Executing, Fault::WriteFailure);
    assert_eq!(m.state.status, Status::Paused);
    let last = receipts.last().unwrap();
    let value = serde_json::to_value(last).unwrap();
    assert_eq!(value["schema"], 1);
    assert_eq!(value["status"], "paused");
    assert_eq!(value["mode"], "live");
    assert_eq!(value["round"]["steps"][0]["outcome"], "failed");
    assert!(value["round"]["steps"][0]["item"]["uid_digest"].is_string());
    assert!(
        !value.to_string().contains("uid-a"),
        "回执不得包含 uid 原文"
    );
    assert_eq!(value["round"]["pauses"].as_array().unwrap().len(), 1);
}

#[test]
fn snapshot_failure_while_awaiting_user_pauses_after_grace() {
    let (m, _, _, _) = inject(Status::AwaitingUser, Fault::SnapshotFailure);
    assert_eq!(m.state.status, Status::Paused);
    assert!(m.state.reason.as_deref().unwrap().contains("模拟快照失败"));
}

#[test]
fn hot_reload_in_active_states_preserves_round_and_switches_after_verify() {
    for target in [
        Status::Executing,
        Status::AwaitingUser,
        Status::ExecutingBulk,
        Status::Verifying,
    ] {
        let mut game = SimGame::standard();
        game.executor = deskrawl_managed::ExecutorStatus::Available;
        game.drag_confirmed = true;
        game.bulk_applied_before = true;
        let initial = ManagedSettings {
            action: BulkAction::Deposit,
            auto_execute: matches!(target, Status::ExecutingBulk | Status::Verifying),
            max_cycles: 2,
            ..ManagedSettings::default()
        };
        let mut m = Machine::new(initial.clone(), MachineState::default());
        m.command(Command::Run, &game.now()).unwrap();
        drive_until(&mut m, &mut game, |m| m.state.status == target);
        assert_eq!(m.state.status, target, "{target:?}");
        let started_ms = m.state.run_started_ms;
        let round_num = m.state.rounds;

        // 在途状态下修改设置：必须暂存，不能立即篡改当前 settings。
        let updated = ManagedSettings {
            action: BulkAction::Sell,
            max_cycles: 5,
            ..initial.clone()
        };
        assert!(!m.set_settings(updated.clone()).unwrap());
        assert_eq!(m.settings.action, BulkAction::Deposit, "{target:?}");
        assert_eq!(m.state.pending_settings.as_ref(), Some(&updated));
        m.notify_rules_changed();

        if target == Status::AwaitingUser {
            game.bulk(BulkAction::Deposit, None);
        }
        // 推进直到离开当前轮并切换生效。
        for _ in 0..40 {
            m.tick(&mut game);
            if m.state.pending_settings.is_none() {
                break;
            }
            if m.state.status == Status::AwaitingUser {
                game.bulk(BulkAction::Deposit, None);
            }
        }
        assert_eq!(m.settings.action, BulkAction::Sell, "{target:?}");
        assert_eq!(m.settings.max_cycles, 5, "{target:?}");
        assert_eq!(m.state.run_started_ms, started_ms, "{target:?}");
        assert!(m.state.rounds >= round_num, "{target:?}");
    }
}

#[test]
fn hard_protection_blocks_unprotected_items_before_executing_bulk() {
    use deskrawl_core::{EnumCatalog, EnumKind, Instance, InstanceState, ItemDef, Slot};
    let mut game = SimGame::standard();
    game.executor = deskrawl_managed::ExecutorStatus::Available;
    game.drag_confirmed = true;
    game.bulk_applied_before = true;
    let mut m = Machine::new(
        ManagedSettings {
            action: BulkAction::Sell,
            auto_execute: true,
            max_cycles: 1,
            ..ManagedSettings::default()
        },
        MachineState::default(),
    );
    m.command(Command::Run, &game.now()).unwrap();
    // 使用纯硬保护测试夹具：构建含神圣/黑雾/损坏格子的观察验证 pre-flight 拦截。
    let mut catalog = EnumCatalog::new();
    catalog.insert(
        EnumKind::ItemType,
        vec![("Equipment".to_owned(), 3), ("Rune".to_owned(), 5)],
    );
    catalog.insert(
        EnumKind::Rarity,
        vec![
            ("Common".to_owned(), 0),
            ("Divine".to_owned(), 4),
            ("RuneSet".to_owned(), 5),
        ],
    );
    let mut s = Slot {
        index: 0,
        count: 1,
        uid: Some("u-divine".to_owned()),
        slot_locked: false,
        item: Some(ItemDef {
            asset: Some("FakeDivine".to_owned()),
            item_type: 3,
            equip_slot: 0,
            base_rarity: 4,
            class_mask: 0,
            max_stack: 1,
        }),
        instance: InstanceState::Present(Instance {
            item_level: 60,
            rarity: 4,
            locked: false,
            affixes: vec![],
            upgrade_level: None,
            is_ancient: Some(false),
            is_black_mist: Some(false),
        }),
        issues: vec![],
    };
    let inv = deskrawl_core::Container {
        kind: deskrawl_core::ContainerKind::Inventory,
        available: true,
        slot_count: 10,
        slots: vec![s.clone()],
    };
    assert_eq!(
        deskrawl_managed::unprotected_hard_items(&inv, BulkAction::Sell, None, &catalog, None)
            .len(),
        1
    );
    assert!(
        deskrawl_managed::unprotected_hard_items(&inv, BulkAction::Deposit, None, &catalog, None)
            .is_empty()
    );
    if let InstanceState::Present(ref mut inst) = s.instance {
        inst.locked = true;
    }
    let locked_inv = deskrawl_core::Container {
        kind: deskrawl_core::ContainerKind::Inventory,
        available: true,
        slot_count: 10,
        slots: vec![s],
    };
    assert!(
        deskrawl_managed::unprotected_hard_items(
            &locked_inv,
            BulkAction::Sell,
            None,
            &catalog,
            None
        )
        .is_empty()
    );
}
