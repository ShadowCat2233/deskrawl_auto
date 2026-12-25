//! 自动执行（`ExecutingBulk`，`docs/executor-spec.md` 第 6 节）在模拟后端上的测试：成功路径、
//! 退回人工步骤的各个原因、首次只允许存入、每类执行失败，以及“每一步 × 每类失败”的穷举注入。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use deskrawl_managed::sim::{ExecFault, Fault, GRAND, PLAIN, SimGame, SimSlot};
use deskrawl_managed::{
    BulkAction, BulkMode, BulkOutcome, BulkRequest, Command, CommandError, ExecutorStatus,
    LockRequest, LockResult, MAX_NOT_STARTED, Machine, MachineState, ManagedBackend, ManagedError,
    ManagedSettings, ManualReason, Now, Observation, RoundOutcome, RoundReceipt, Status,
    StopOutcome, UnavailableReason, restore_state,
};

const MAX_TICKS: usize = 3_000;

fn settings(action: BulkAction, max_cycles: u32, auto_execute: bool) -> ManagedSettings {
    ManagedSettings {
        action,
        salvage_rarity: (action == BulkAction::Salvage).then(|| "TierGrand".to_owned()),
        max_cycles,
        auto_execute,
        ..ManagedSettings::default()
    }
}

/// 打开自动执行的状态机。
fn machine(action: BulkAction, max_cycles: u32) -> Machine {
    Machine::new(settings(action, max_cycles, true), MachineState::default())
}

fn run(m: &mut Machine, game: &SimGame) -> Vec<RoundReceipt> {
    m.command(Command::Run, &game.now()).unwrap().receipts
}

/// 推进直到不再运行。`press` 为真时模拟用户在 `AwaitingUser` 中按下按钮。
fn drive_with(
    m: &mut Machine,
    game: &mut SimGame,
    press: bool,
    mut before: impl FnMut(&Machine, &mut SimGame),
) -> Vec<RoundReceipt> {
    let mut receipts = Vec::new();
    for _ in 0..MAX_TICKS {
        if !m.state.status.is_active() {
            return receipts;
        }
        before(m, game);
        if press && m.state.status == Status::AwaitingUser {
            let rarity = (m.settings.action == BulkAction::Salvage).then_some(GRAND);
            game.bulk(m.settings.action, rarity);
        }
        receipts.extend(m.tick(game).receipts);
    }
    panic!("状态机卡住：{:?} {:?}", m.state.status, m.state.waiting);
}

fn drive(m: &mut Machine, game: &mut SimGame) -> Vec<RoundReceipt> {
    drive_with(m, game, false, |_, _| {})
}

/// 推进直到满足条件（仍在运行）。
fn drive_until(
    m: &mut Machine,
    game: &mut SimGame,
    cond: impl Fn(&Machine) -> bool,
) -> Vec<RoundReceipt> {
    let mut receipts = Vec::new();
    for _ in 0..MAX_TICKS {
        if cond(m) {
            return receipts;
        }
        assert!(m.state.status.is_active(), "提前结束：{:?}", m.state.reason);
        receipts.extend(m.tick(game).receipts);
    }
    panic!("条件未满足：{:?}", m.state.status);
}

fn at(status: Status) -> impl Fn(&Machine) -> bool {
    move |m: &Machine| m.state.status == status
}

/// 只有已锁定的保留物品与一件普通物品：不需要锁定，规划后直接到提交点。
fn no_locks_needed() -> SimGame {
    let mut game = SimGame::default();
    game.inventory
        .insert(4, SimSlot::gear("uid-e", GRAND, Some(20.0), true));
    game.inventory
        .insert(2, SimSlot::gear("uid-c", PLAIN, Some(12.0), false));
    game
}

fn last_round(receipts: &[RoundReceipt]) -> &deskrawl_managed::Round {
    &receipts.last().unwrap().round
}

// ---- 成功路径 ----

#[test]
fn auto_deposit_executes_once_and_verifies() {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    let receipts = drive(&mut m, &mut game);

    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert_eq!(m.state.cycles, 1);
    assert_eq!(game.performs.len(), 1);
    let perform = &game.performs[0];
    assert_eq!(perform.outcome, BulkOutcome::Ok);
    assert_eq!(perform.request.mode, BulkMode::Apply);
    assert_eq!(perform.request.action, BulkAction::Deposit);
    // 托管锁与用户原有的锁留下，其余存入仓库。
    let left: Vec<u32> = game.inventory.keys().copied().collect();
    assert_eq!(left, [0, 1, 4, 5]);
    assert_eq!(game.storage.len(), 3);

    let round = last_round(&receipts);
    assert_eq!(round.outcome, Some(RoundOutcome::Completed));
    let commit = round.commit.as_ref().unwrap();
    assert!(commit.auto);
    assert_eq!(commit.manual, None);
    assert_eq!(round.bulk.len(), 1);
    assert_eq!(
        round.bulk[0].receipt.as_deref(),
        Some(perform.receipt.as_str())
    );
    assert_eq!(round.bulk[0].returned, Some((3, 0)));
    let verification = round.verification.as_ref().unwrap();
    assert_eq!((verification.checked, verification.processed), (2, 3));
    assert!(verification.warnings.is_empty());
    assert!(
        round
            .plan
            .as_ref()
            .unwrap()
            .execution
            .as_deref()
            .unwrap()
            .contains("自动执行")
    );
    // 提交点写出过一次回执，状态为自动执行中。
    assert!(receipts.iter().any(|r| r.status == Status::ExecutingBulk));
    assert!(!receipts.last().unwrap().check_game);
}

#[test]
fn auto_salvage_skips_locked_protected_and_other_rarities() {
    let mut game = SimGame::standard();
    game.inventory.insert(
        7,
        SimSlot::gear("uid-p", GRAND, Some(1.0), false).protected(),
    );
    let mut m = machine(BulkAction::Salvage, 1);
    run(&mut m, &game);
    let receipts = drive(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert_eq!(
        game.performs[0].request.rarity.as_deref(),
        Some("TierGrand")
    );
    // 只有未锁定、未受保护的高级装备（第 3 格）被分解。
    let left: Vec<u32> = game.inventory.keys().copied().collect();
    assert_eq!(left, [0, 1, 2, 4, 5, 6, 7]);
    let round = last_round(&receipts);
    assert_eq!(round.bulk[0].returned, Some((1, 0)));
    assert!(round.verification.as_ref().unwrap().warnings.is_empty());
}

#[test]
fn auto_sell_follows_the_panel_toggles() {
    let mut game = SimGame::standard();
    game.sell_consumables = false;
    game.sell_rarities = vec![GRAND];
    let mut m = machine(BulkAction::Sell, 1);
    run(&mut m, &game);
    let receipts = drive(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    // 普通品质装备与消耗品不在开关范围内，留在背包。
    let left: Vec<u32> = game.inventory.keys().copied().collect();
    assert_eq!(left, [0, 1, 2, 4, 5, 6]);
    let round = last_round(&receipts);
    assert_eq!(round.bulk[0].returned, None);
    assert!(round.verification.as_ref().unwrap().warnings.is_empty());
}

#[test]
fn auto_deposit_respects_storage_capacity_and_combat_consumables() {
    let mut game = SimGame::standard();
    game.inventory.insert(6, SimSlot::stack(5).combat());
    game.storage_size = 1;
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    let receipts = drive(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    let round = last_round(&receipts);
    assert_eq!(round.bulk[0].returned, Some((1, 1)));
    assert_eq!(game.storage.len(), 1);
    assert!(game.inventory.contains_key(&6), "战斗自动化的消耗品不存入");
    assert!(round.verification.as_ref().unwrap().warnings.is_empty());
}

#[test]
fn no_op_result_still_verifies_and_completes() {
    let mut game = SimGame::standard();
    game.sell_gear = false;
    game.sell_consumables = false;
    let mut m = machine(BulkAction::Sell, 1);
    run(&mut m, &game);
    let receipts = drive(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert_eq!(game.performs[0].outcome, BulkOutcome::NoOp);
    let round = last_round(&receipts);
    assert_eq!(round.outcome, Some(RoundOutcome::Completed));
    assert_eq!(round.verification.as_ref().unwrap().processed, 0);
}

#[test]
fn several_auto_rounds_each_execute_once() {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Deposit, 2);
    run(&mut m, &game);
    let mut added = false;
    drive_with(&mut m, &mut game, false, |m, game| {
        if !added && m.state.cycles == 1 && m.state.status == Status::Observing {
            game.inventory
                .insert(20, SimSlot::gear("uid-g", GRAND, Some(9.0), false));
            game.inventory
                .insert(21, SimSlot::gear("uid-h", PLAIN, Some(9.0), false));
            added = true;
        }
    });
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert_eq!(m.state.cycles, 2);
    assert_eq!(game.performs.len(), 2);
    assert!(game.inventory.contains_key(&20) && !game.inventory.contains_key(&21));
}

// ---- 退回人工步骤 ----

#[test]
fn auto_execute_off_keeps_the_manual_step() {
    let mut game = SimGame::standard();
    let mut m = Machine::new(
        settings(BulkAction::Deposit, 1, false),
        MachineState::default(),
    );
    run(&mut m, &game);
    drive_until(&mut m, &mut game, at(Status::AwaitingUser));
    assert_eq!(m.state.manual, Some(ManualReason::AutoExecuteOff));
    let round = m.state.round.as_ref().unwrap();
    assert!(!round.commit.as_ref().unwrap().auto);
    // 未打开自动执行时计划与提示保持 M8 原样。
    assert_eq!(round.plan.as_ref().unwrap().execution, None);
    let step = m.step_text().unwrap();
    assert!(!step.contains("未自动执行"), "{step}");
    drive_with(&mut m, &mut game, true, |_, _| {});
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert!(game.performs.is_empty());
}

#[test]
fn unavailable_executor_keeps_the_manual_step() {
    let mut game = SimGame::standard();
    game.executor = ExecutorStatus::Unavailable(UnavailableReason::Other(
        "模拟：没有 actions.json".to_owned(),
    ));
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive_until(&mut m, &mut game, at(Status::AwaitingUser));
    assert!(matches!(
        m.state.manual,
        Some(ManualReason::ExecutorUnavailable { .. })
    ));
    let step = m.step_text().unwrap();
    assert!(step.contains("执行器不可用"), "{step}");
    assert!(step.contains("没有 actions.json"), "{step}");
    let round = m.state.round.as_ref().unwrap();
    assert!(
        round
            .plan
            .as_ref()
            .unwrap()
            .summary()
            .contains("保持人工步骤")
    );
    drive_with(&mut m, &mut game, true, |_, _| {});
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert!(game.performs.is_empty());
}

#[test]
fn online_character_without_permission_keeps_the_manual_step() {
    let mut game = no_locks_needed();
    game.online = true;
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive_until(&mut m, &mut game, at(Status::AwaitingUser));
    assert_eq!(m.state.manual, Some(ManualReason::OnlineNotAllowed));
    assert!(game.performs.is_empty());
}

#[test]
fn online_character_with_permission_executes() {
    let mut game = no_locks_needed();
    game.online = true;
    game.allow_online = true;
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert_eq!(game.performs.len(), 1);
    assert_eq!(game.storage.len(), 1);
}

#[test]
fn unconfirmed_drag_keeps_the_manual_step() {
    let mut game = SimGame::standard();
    game.drag_confirmed = false;
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive_until(&mut m, &mut game, at(Status::AwaitingUser));
    assert_eq!(m.state.manual, Some(ManualReason::DragNotConfirmed));
    assert!(m.step_text().unwrap().contains("拖拽"));
    assert!(game.performs.is_empty());
}

/// 只实现必需方法的后端：其余走 trait 的默认实现。
struct Minimal(SimGame);

impl ManagedBackend for Minimal {
    fn now(&self) -> Now {
        self.0.now()
    }
    fn observe(&mut self) -> Result<Observation, ManagedError> {
        self.0.observe()
    }
    fn set_lock(&mut self, request: &LockRequest) -> Result<LockResult, ManagedError> {
        self.0.set_lock(request)
    }
    fn new_round_id(&mut self) -> Result<String, ManagedError> {
        self.0.new_round_id()
    }
    fn item_name(&self, asset: &str) -> Option<String> {
        self.0.item_name(asset)
    }
    fn button_label(&self, action: BulkAction, rarity: Option<&str>) -> String {
        self.0.button_label(action, rarity)
    }
}

#[test]
fn default_backend_methods_keep_the_manual_step() {
    let mut backend = Minimal(SimGame::standard());
    assert_eq!(
        backend.executor_status(),
        ExecutorStatus::Unavailable(UnavailableReason::NotImplemented)
    );
    let request = BulkRequest {
        round_id: "r".to_owned(),
        action: BulkAction::Deposit,
        rarity: None,
        mode: BulkMode::Apply,
        expected_signature: backend.0.signature(),
    };
    assert_eq!(
        backend.perform(&request),
        Err(ManagedError::ExecutorUnavailable)
    );
    assert!(!backend.drag_confirmed());
    assert!(!backend.writes_allow_online());
    assert!(!backend.bulk_applied_before());

    let mut m = machine(BulkAction::Deposit, 1);
    m.command(Command::Run, &backend.now()).unwrap();
    for _ in 0..50 {
        if m.state.status == Status::AwaitingUser {
            break;
        }
        let _ = m.tick(&mut backend);
    }
    assert_eq!(m.state.status, Status::AwaitingUser);
    assert_eq!(
        m.state.manual,
        Some(ManualReason::ExecutorUnavailable {
            reason: UnavailableReason::NotImplemented
        })
    );
}

// ---- 首次只允许存入 ----

#[test]
fn first_apply_keeps_salvage_manual_and_says_why_in_the_plan() {
    let mut game = SimGame::standard();
    game.bulk_applied_before = false;
    let mut m = machine(BulkAction::Salvage, 1);
    run(&mut m, &game);
    drive_until(&mut m, &mut game, at(Status::AwaitingUser));
    assert_eq!(m.state.manual, Some(ManualReason::FirstApplyDepositOnly));
    let plan = m.state.round.as_ref().unwrap().plan.as_ref().unwrap();
    let note = plan.execution.as_deref().unwrap();
    assert!(
        note.contains("只允许全部存入") && note.contains("D-023"),
        "{note}"
    );
    assert_eq!(
        m.state.last_plan.as_ref().unwrap().execution.as_deref(),
        Some(note)
    );
    assert!(game.performs.is_empty());
}

#[test]
fn first_apply_keeps_sell_manual() {
    let mut game = SimGame::standard();
    game.bulk_applied_before = false;
    let mut m = machine(BulkAction::Sell, 1);
    run(&mut m, &game);
    drive_until(&mut m, &mut game, at(Status::AwaitingUser));
    assert_eq!(m.state.manual, Some(ManualReason::FirstApplyDepositOnly));
    drive_with(&mut m, &mut game, true, |_, _| {});
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert!(game.performs.is_empty());
    assert!(!game.bulk_applied_before);
}

#[test]
fn first_successful_deposit_unlocks_salvage() {
    let mut game = SimGame::standard();
    game.bulk_applied_before = false;
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert!(game.bulk_applied_before);

    game.inventory
        .insert(9, SimSlot::gear("uid-n", GRAND, Some(1.0), false));
    let mut m = machine(BulkAction::Salvage, 1);
    run(&mut m, &game);
    drive(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert_eq!(game.performs.len(), 2);
    assert_eq!(game.performs[1].request.action, BulkAction::Salvage);
    assert!(!game.inventory.contains_key(&9));
}

// ---- 执行失败 ----

/// 到达 `ExecutingBulk` 后注入执行故障并推进到结束。
fn fail_at_execution(fault: ExecFault) -> (Machine, SimGame, Vec<RoundReceipt>) {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    let mut receipts = drive_until(&mut m, &mut game, at(Status::ExecutingBulk));
    game.next_exec_fault = Some(fault);
    receipts.extend(drive(&mut m, &mut game));
    (m, game, receipts)
}

#[test]
fn not_started_pauses_and_a_retry_succeeds() {
    let (mut m, mut game, receipts) = fail_at_execution(ExecFault::NotStarted);
    assert_eq!(m.state.status, Status::Paused);
    assert_eq!(m.state.not_started, 1);
    assert!(m.state.reason.as_deref().unwrap().contains("未开始执行"));
    assert_eq!(
        last_round(&receipts).bulk[0].outcome,
        Some(BulkOutcome::NotStarted)
    );
    assert_eq!(game.storage.len(), 0, "未开始执行时游戏没有变化");
    run(&mut m, &game);
    let receipts = drive(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert_eq!(m.state.not_started, 0);
    let round = last_round(&receipts);
    assert_eq!(round.bulk.len(), 2);
    assert_eq!(round.bulk[1].outcome, Some(BulkOutcome::Ok));
}

#[test]
fn three_consecutive_not_started_results_stop() {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    let mut receipts = Vec::new();
    for n in 1..=MAX_NOT_STARTED {
        receipts.extend(drive_until(&mut m, &mut game, at(Status::ExecutingBulk)));
        game.next_exec_fault = Some(ExecFault::NotStarted);
        receipts.extend(m.tick(&mut game).receipts);
        if n < MAX_NOT_STARTED {
            assert_eq!(m.state.status, Status::Paused);
            assert_eq!(m.state.not_started, n);
            run(&mut m, &game);
        }
    }
    assert_eq!(m.state.status, Status::Stopped);
    assert_eq!(m.state.stop, Some(StopOutcome::ExecutorNotStarted));
    assert_eq!(game.performs.len(), 3);
    assert_eq!(last_round(&receipts).bulk.len(), 3);
    assert_eq!(last_round(&receipts).outcome, Some(RoundOutcome::Stopped));
}

#[test]
fn failed_execution_stops_with_the_exception() {
    let (m, game, receipts) = fail_at_execution(ExecFault::Failed);
    assert_eq!(m.state.stop, Some(StopOutcome::ExecutorFailed));
    assert!(m.state.reason.as_deref().unwrap().contains("模拟托管异常"));
    let attempt = &last_round(&receipts).bulk[0];
    assert_eq!(attempt.outcome, Some(BulkOutcome::Failed));
    assert!(attempt.exception.is_some());
    assert!(!receipts.last().unwrap().check_game);
    assert!(game.storage.is_empty());
}

#[test]
fn refused_execution_stops() {
    let (m, _, receipts) = fail_at_execution(ExecFault::Refused);
    assert_eq!(m.state.stop, Some(StopOutcome::ExecutorRefused));
    assert!(m.state.reason.as_deref().unwrap().contains("拒绝"));
    assert_eq!(
        last_round(&receipts).bulk[0].outcome,
        Some(BulkOutcome::Refused)
    );
}

#[test]
fn unknown_result_stops_and_asks_the_user_to_check_the_game() {
    let (m, _, receipts) = fail_at_execution(ExecFault::Unknown);
    assert_eq!(m.state.stop, Some(StopOutcome::ExecutorUnknown));
    assert!(m.state.reason.as_deref().unwrap().contains("检查"));
    let last = receipts.last().unwrap();
    assert!(last.check_game);
    assert!(last.summary_text().contains("unknown"));
    // 不知道是否执行时不能停在可继续的状态。
    let mut m = m;
    assert!(matches!(
        m.command(Command::Run, &SimGame::standard().now()),
        Err(CommandError::Conflict(_))
    ));
}

#[test]
fn perform_error_stops() {
    let (m, _, receipts) = fail_at_execution(ExecFault::Error);
    assert_eq!(m.state.stop, Some(StopOutcome::ExecutorFailed));
    assert!(
        m.state
            .reason
            .as_deref()
            .unwrap()
            .contains("调用执行器出错")
    );
    let attempt = &last_round(&receipts).bulk[0];
    assert_eq!(attempt.outcome, None);
    assert_eq!(attempt.receipt, None);
    assert_eq!(attempt.outcome_name(), "error");
}

#[test]
fn wrong_return_value_is_only_a_warning() {
    let (m, _, receipts) = fail_at_execution(ExecFault::WrongReturn);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    let round = last_round(&receipts);
    assert_eq!(round.outcome, Some(RoundOutcome::Completed));
    let warnings = &round.verification.as_ref().unwrap().warnings;
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("报告处理 4 件"), "{warnings:?}");
}

#[test]
fn losing_a_managed_lock_during_execution_is_critical() {
    let (m, _, receipts) = fail_at_execution(ExecFault::LosesLocked);
    assert_eq!(m.state.stop, Some(StopOutcome::Critical));
    let last = receipts.last().unwrap();
    assert!(last.critical);
    assert_eq!(last.round.verification.as_ref().unwrap().missing.len(), 1);
}

// ---- 执行时机 ----

#[test]
fn saving_while_executing_waits_and_then_pauses() {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive_until(&mut m, &mut game, at(Status::ExecutingBulk));
    game.saving = true;
    drive(&mut m, &mut game);
    assert_eq!(m.state.status, Status::Paused);
    assert!(m.state.reason.as_deref().unwrap().contains("正在保存"));
    assert!(game.performs.is_empty());
    game.saving = false;
    run(&mut m, &game);
    drive(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert_eq!(game.performs.len(), 1);
}

#[test]
fn inventory_change_before_execution_goes_straight_to_verifying() {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive_until(&mut m, &mut game, at(Status::ExecutingBulk));
    // 用户自己按了按钮。
    game.bulk(BulkAction::Deposit, None);
    let _ = m.tick(&mut game);
    assert_eq!(m.state.status, Status::Verifying);
    let receipts = drive(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert!(game.performs.is_empty());
    assert!(last_round(&receipts).bulk.is_empty());
}

#[test]
fn executor_lost_after_the_commit_falls_back_to_the_user() {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive_until(&mut m, &mut game, at(Status::ExecutingBulk));
    game.executor = ExecutorStatus::Unavailable(UnavailableReason::Other("已卸载".to_owned()));
    let report = m.tick(&mut game);
    assert_eq!(m.state.status, Status::AwaitingUser);
    assert_eq!(report.receipts.len(), 1);
    assert!(
        !m.state
            .round
            .as_ref()
            .unwrap()
            .commit
            .as_ref()
            .unwrap()
            .auto
    );
    drive_with(&mut m, &mut game, true, |_, _| {});
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert!(game.performs.is_empty());
}

#[test]
fn pause_works_in_executing_bulk_but_rollback_is_refused() {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive_until(&mut m, &mut game, at(Status::ExecutingBulk));
    let error = m
        .command(Command::Stop { rollback: true }, &game.now())
        .unwrap_err();
    assert!(matches!(error, CommandError::Conflict(_)));
    m.command(Command::Pause, &game.now()).unwrap();
    assert_eq!(m.state.status, Status::Paused);
    assert!(!m.tick(&mut game).changed);
    run(&mut m, &game);
    drive(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert_eq!(game.performs.len(), 1);
}

#[test]
fn enabling_auto_execute_while_paused_switches_to_execution() {
    let mut game = SimGame::standard();
    let mut m = Machine::new(
        settings(BulkAction::Deposit, 1, false),
        MachineState::default(),
    );
    run(&mut m, &game);
    drive_until(&mut m, &mut game, at(Status::AwaitingUser));
    m.command(Command::Pause, &game.now()).unwrap();
    m.set_settings(settings(BulkAction::Deposit, 1, true))
        .unwrap();
    run(&mut m, &game);
    let receipts = drive(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert_eq!(game.performs.len(), 1);
    assert!(last_round(&receipts).commit.as_ref().unwrap().auto);
}

#[test]
fn step_text_describes_the_execution() {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive_until(&mut m, &mut game, at(Status::ExecutingBulk));
    let step = m.step_text().unwrap();
    assert!(step.contains("自动执行“全部存入”"), "{step}");
    assert_eq!(Status::ExecutingBulk.label(), "自动执行中");
    assert!(Status::ExecutingBulk.is_active());
}

// ---- 重启 ----

#[test]
fn restart_while_executing_restores_paused_and_resumes() {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive_until(&mut m, &mut game, at(Status::ExecutingBulk));
    let saved: MachineState =
        serde_json::from_value(serde_json::to_value(&m.state).unwrap()).unwrap();
    let restored = restore_state(saved, "later");
    assert_eq!(restored.status, Status::Paused);
    assert!(restored.reason.as_deref().unwrap().contains("正在自动执行"));
    let mut m = Machine::new(m.settings.clone(), restored);
    assert!(!m.tick(&mut game).changed, "重启后不会自动继续");
    run(&mut m, &game);
    drive(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert_eq!(game.performs.len(), 1);
}

#[test]
fn restart_after_an_unsaved_execution_never_executes_twice() {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive_until(&mut m, &mut game, at(Status::ExecutingBulk));
    // 执行完成但状态还没保存时程序退出：恢复的是执行前的状态。
    let saved = m.state.clone();
    let _ = m.tick(&mut game);
    assert_eq!(game.performs.len(), 1);
    let mut m = Machine::new(m.settings.clone(), restore_state(saved, "later"));
    run(&mut m, &game);
    let receipts = drive(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert_eq!(game.performs.len(), 1, "不得重复执行");
    assert_eq!(last_round(&receipts).outcome, Some(RoundOutcome::Completed));
}

// ---- 文档形状 ----

#[test]
fn state_and_receipts_have_the_documented_shape() {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive_until(&mut m, &mut game, at(Status::ExecutingBulk));
    let state = serde_json::to_value(&m.state).unwrap();
    assert_eq!(state["status"], "executing_bulk");
    assert_eq!(state["manual"], serde_json::Value::Null);
    assert_eq!(state["not_started"], 0);
    let receipts = drive(&mut m, &mut game);
    let value = serde_json::to_value(receipts.last().unwrap()).unwrap();
    assert_eq!(value["check_game"], false);
    assert_eq!(value["round"]["commit"]["auto"], true);
    assert_eq!(value["round"]["bulk"][0]["outcome"], "ok");
    assert_eq!(value["round"]["bulk"][0]["mode"], "apply");
    assert_eq!(value["round"]["bulk"][0]["action"], "deposit");
    assert!(
        value["round"]["bulk"][0]["receipt"]
            .as_str()
            .unwrap()
            .starts_with("exec-")
    );
    assert!(value["round"]["verification"]["warnings"].is_array());
    assert!(
        !value.to_string().contains("uid-a"),
        "回执不得包含 uid 原文"
    );
    for (stop, name) in [
        (StopOutcome::ExecutorNotStarted, "executor_not_started"),
        (StopOutcome::ExecutorFailed, "executor_failed"),
        (StopOutcome::ExecutorRefused, "executor_refused"),
        (StopOutcome::ExecutorUnknown, "executor_unknown"),
    ] {
        assert_eq!(serde_json::to_value(stop).unwrap(), name);
    }
    let manual = MachineState {
        manual: Some(ManualReason::DragNotConfirmed),
        ..MachineState::default()
    };
    let value = serde_json::to_value(&manual).unwrap();
    assert_eq!(value["manual"]["kind"], "drag_not_confirmed");
}

// ---- 模拟执行器本身 ----

fn request(game: &SimGame, action: BulkAction, mode: BulkMode) -> BulkRequest {
    BulkRequest {
        round_id: "sim-round".to_owned(),
        action,
        rarity: (action == BulkAction::Salvage).then(|| "TierGrand".to_owned()),
        mode,
        expected_signature: game.signature(),
    }
}

#[test]
fn sim_executor_refuses_when_busy_mismatched_or_unavailable() {
    let mut game = SimGame::standard();
    let base = request(&game, BulkAction::Deposit, BulkMode::Apply);
    game.saving = true;
    let result = game.perform(&base).unwrap();
    assert_eq!(result.outcome, BulkOutcome::Refused);
    assert!(result.detail.unwrap().contains("忙"));
    game.saving = false;
    let stale = BulkRequest {
        expected_signature: "0000000000000000".to_owned(),
        ..base.clone()
    };
    let result = game.perform(&stale).unwrap();
    assert!(result.detail.unwrap().contains("摘要"));
    game.executor = ExecutorStatus::Unavailable(UnavailableReason::NotImplemented);
    assert_eq!(game.perform(&base).unwrap().outcome, BulkOutcome::Refused);
    assert_eq!(game.inventory.len(), 7, "拒绝时背包不变");
    assert!(game.storage.is_empty());
    assert!(game.performs.iter().all(|p| p.processed == 0));
}

#[test]
fn sim_executor_dry_run_and_test_modes() {
    let mut game = SimGame::standard();
    let dry = request(&game, BulkAction::Sell, BulkMode::DryRun);
    let result = game.perform(&dry).unwrap();
    assert_eq!(result.outcome, BulkOutcome::NoOp);
    assert_eq!(result.before_signature, result.after_signature);
    assert_eq!(game.inventory.len(), 7);

    // test 只允许存入，且背包恰好一件未锁定物品。
    let test = request(&game, BulkAction::Deposit, BulkMode::Test);
    assert_eq!(game.perform(&test).unwrap().outcome, BulkOutcome::Refused);
    let salvage = request(&game, BulkAction::Salvage, BulkMode::Test);
    assert_eq!(
        game.perform(&salvage).unwrap().outcome,
        BulkOutcome::Refused
    );
    for slot in game.inventory.values_mut() {
        slot.locked = true;
    }
    game.inventory.get_mut(&2).unwrap().locked = false;
    let test = request(&game, BulkAction::Deposit, BulkMode::Test);
    let result = game.perform(&test).unwrap();
    assert_eq!(result.outcome, BulkOutcome::Ok);
    assert_eq!(result.returned, Some((1, 0)));
    assert!(!game.inventory.contains_key(&2));
    // test 模式的成功不算首次 apply。
    game.bulk_applied_before = false;
    game.inventory
        .insert(30, SimSlot::gear("uid-t", PLAIN, None, false));
    let test = request(&game, BulkAction::Deposit, BulkMode::Test);
    assert_eq!(game.perform(&test).unwrap().outcome, BulkOutcome::Ok);
    assert!(!game.bulk_applied_before);
}

#[test]
fn sim_salvage_needs_a_known_rarity() {
    let mut game = SimGame::standard();
    let mut bad = request(&game, BulkAction::Salvage, BulkMode::Apply);
    bad.rarity = Some("TierMissing".to_owned());
    let result = game.perform(&bad).unwrap();
    assert_eq!(result.outcome, BulkOutcome::Refused);
    let good = request(&game, BulkAction::Salvage, BulkMode::Apply);
    let result = game.perform(&good).unwrap();
    assert_eq!(result.outcome, BulkOutcome::Ok);
    assert_eq!(result.returned, Some((3, 0)));
    // 锁定的第 4 格与普通品质不受影响。
    assert!(game.inventory.contains_key(&4) && game.inventory.contains_key(&2));
}

// ---- 穷举 ----

const AUTO_STEPS: [Status; 5] = [
    Status::Checking,
    Status::Observing,
    Status::Planning,
    Status::Executing,
    Status::ExecutingBulk,
];

/// 回执与模拟游戏一致；用户原有的锁从未被改动；每一轮至多真正执行一次。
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
    if let Some(round) = m.state.round.as_ref() {
        let last = receipts
            .iter()
            .rev()
            .find(|r| r.round.id == round.id)
            .unwrap_or_else(|| panic!("{label}：本轮没有回执"));
        assert_eq!(last.status, status, "{label}：回执状态与状态机不一致");
        assert_eq!(&last.round, round, "{label}：回执内容与状态机不一致");
    }
    // 每次模拟执行都出现在某一轮回执的执行记录里。
    for perform in &game.performs {
        assert!(
            receipts.iter().any(|r| r
                .round
                .bulk
                .iter()
                .any(|a| a.receipt.as_deref() == Some(perform.receipt.as_str()))),
            "{label}：执行回执 {} 没有写入轮次回执",
            perform.receipt
        );
    }
    let mut executed: Vec<&str> = game
        .performs
        .iter()
        .filter(|p| {
            matches!(
                p.outcome,
                BulkOutcome::Ok | BulkOutcome::NoOp | BulkOutcome::Unknown
            )
        })
        .map(|p| p.request.round_id.as_str())
        .collect();
    let total = executed.len();
    executed.dedup();
    assert_eq!(executed.len(), total, "{label}：同一轮执行了不止一次");
}

fn expected_exec(fault: ExecFault) -> (Status, Option<StopOutcome>) {
    match fault {
        ExecFault::NotStarted => (Status::Paused, None),
        ExecFault::Refused => (Status::Stopped, Some(StopOutcome::ExecutorRefused)),
        ExecFault::Failed | ExecFault::Error => {
            (Status::Stopped, Some(StopOutcome::ExecutorFailed))
        }
        ExecFault::Unknown => (Status::Stopped, Some(StopOutcome::ExecutorUnknown)),
        ExecFault::WrongReturn => (Status::Stopped, Some(StopOutcome::CycleLimit)),
        ExecFault::LosesLocked => (Status::Stopped, Some(StopOutcome::Critical)),
    }
}

#[test]
fn every_exec_fault_at_every_step_for_every_action() {
    let mut combos = 0;
    for action in [BulkAction::Deposit, BulkAction::Salvage, BulkAction::Sell] {
        for step in AUTO_STEPS {
            for fault in ExecFault::ALL {
                let label = format!("{action:?} × {step:?} × {fault:?}");
                let mut game = SimGame::standard();
                let mut m = machine(action, 1);
                let mut receipts = run(&mut m, &game);
                let mut injected = false;
                receipts.extend(drive_with(&mut m, &mut game, false, |m, game| {
                    if !injected && m.state.status == step {
                        game.next_exec_fault = Some(fault);
                        injected = true;
                    }
                }));
                assert!(injected, "{label}：未到达该步骤");
                check_consistency(&label, &m, &game, &receipts);
                let (status, stop) = expected_exec(fault);
                assert_eq!(m.state.status, status, "{label}：{:?}", m.state.reason);
                assert_eq!(m.state.stop, stop, "{label}：{:?}", m.state.reason);
                // 后端错误发生在模拟执行器记录之前。
                let calls = usize::from(fault != ExecFault::Error);
                assert_eq!(game.performs.len(), calls, "{label}");
                let last = receipts.last().unwrap();
                assert_eq!(last.check_game, fault == ExecFault::Unknown, "{label}");
                let attempt = last.round.bulk.last().unwrap();
                assert_eq!(attempt.action, action, "{label}");
                if fault == ExecFault::WrongReturn {
                    let warnings = &last.round.verification.as_ref().unwrap().warnings;
                    // 出售没有返回值，无从对照。
                    let expected = usize::from(action != BulkAction::Sell);
                    assert_eq!(warnings.len(), expected, "{label}：{warnings:?}");
                }
                if fault == ExecFault::NotStarted {
                    // 未开始执行可以重试并完成。
                    run(&mut m, &game);
                    let more = drive(&mut m, &mut game);
                    receipts.extend(more);
                    check_consistency(&format!("{label} → 重试"), &m, &game, &receipts);
                    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit), "{label}");
                }
                combos += 1;
            }
        }
    }
    assert_eq!(combos, 3 * AUTO_STEPS.len() * ExecFault::ALL.len());
}

const READ_STEPS: [Status; 6] = [
    Status::Checking,
    Status::Observing,
    Status::Planning,
    Status::Executing,
    Status::ExecutingBulk,
    Status::Verifying,
];

#[test]
fn every_read_fault_at_every_step_with_auto_execute() {
    let mut paused = 0;
    for step in READ_STEPS {
        for fault in Fault::ALL {
            let label = format!("{step:?} × {fault:?}");
            let mut game = SimGame::standard();
            let mut m = machine(BulkAction::Deposit, 1);
            // 观察中离开城镇或开始保存是正常等待，用运行时间上限结束。
            m.settings.time_budget_minutes = 30;
            let mut receipts = run(&mut m, &game);
            let mut injected = false;
            receipts.extend(drive_with(&mut m, &mut game, true, |m, game| {
                if !injected && m.state.status == step {
                    fault.apply(game);
                    injected = true;
                }
            }));
            assert!(injected, "{label}：未到达该步骤");
            check_consistency(&label, &m, &game, &receipts);
            assert!(game.performs.len() <= 1, "{label}");
            match (step, fault) {
                (Status::Checking, Fault::GameUpdate) => {}
                (_, Fault::GameUpdate) => {
                    assert_eq!(m.state.stop, Some(StopOutcome::Failed), "{label}");
                }
                (Status::ExecutingBulk | Status::Verifying, Fault::UserProcessesLocked) => {
                    assert_eq!(m.state.stop, Some(StopOutcome::Critical), "{label}");
                }
                _ => {}
            }
            if m.state.status != Status::Paused {
                continue;
            }
            paused += 1;
            // 排除问题后继续：完成本轮，且不会重复执行。
            Fault::heal(&mut game);
            run(&mut m, &game);
            receipts.extend(drive_with(&mut m, &mut game, true, |_, _| {}));
            check_consistency(&format!("{label} → 继续"), &m, &game, &receipts);
            assert_eq!(
                m.state.stop,
                Some(StopOutcome::CycleLimit),
                "{label} → 继续：{:?}",
                m.state.reason
            );
        }
    }
    assert!(paused > 20, "暂停的组合太少：{paused}");
}

#[test]
fn execute_bulk_stops_critical_if_locked_item_was_unlocked_before_perform() {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Salvage, 1);
    run(&mut m, &game);
    drive_until(&mut m, &mut game, at(Status::ExecutingBulk));
    // 模拟在进入 ExecutingBulk 后、调用 perform 前，保留装备的锁定标志被意外解开。
    // inventory_signature 不包含 locked 位，因此必须靠 execute_bulk 逐项核对锁定位才能拦住。
    let locked_index = m.state.round.as_ref().unwrap().locked[0].item.index;
    game.inventory.get_mut(&locked_index).unwrap().locked = false;
    let receipts = drive(&mut m, &mut game);
    assert_eq!(m.state.status, Status::Stopped);
    assert_eq!(m.state.stop, Some(StopOutcome::Critical));
    assert!(
        game.performs.is_empty(),
        "保留物品被解锁时绝不能调用 perform"
    );
    assert_eq!(last_round(&receipts).outcome, Some(RoundOutcome::Critical));
}

#[test]
fn restart_after_noop_bulk_verifies_without_calling_perform_again() {
    let mut game = SimGame::standard();
    let mut m = machine(BulkAction::Deposit, 1);
    run(&mut m, &game);
    drive_until(&mut m, &mut game, at(Status::ExecutingBulk));
    // 构造一次 NoOp 结果（背包摘要不变）并停留在 ExecutingBulk 前的保存点上。
    let round = m.state.round.as_mut().unwrap();
    let sig = round.commit.as_ref().unwrap().signature.clone();
    round.bulk.push(deskrawl_managed::BulkAttempt {
        at: "t0".to_owned(),
        action: BulkAction::Deposit,
        rarity: None,
        mode: BulkMode::Apply,
        outcome: Some(BulkOutcome::NoOp),
        returned: Some((0, 0)),
        before_signature: Some(sig.clone()),
        after_signature: Some(sig),
        exception: None,
        detail: Some("无变化".to_owned()),
        receipt: Some("exec-noop-1".to_owned()),
    });
    let restored = restore_state(m.state.clone(), "later");
    assert_eq!(restored.status, Status::Paused);
    let mut m = Machine::new(m.settings.clone(), restored);
    run(&mut m, &game);
    let receipts = drive(&mut m, &mut game);
    assert_eq!(m.state.stop, Some(StopOutcome::CycleLimit));
    assert!(
        game.performs.is_empty(),
        "已有 NoOp 记录时重启恢复不得二次调用 perform"
    );
    assert_eq!(last_round(&receipts).outcome, Some(RoundOutcome::Completed));
}
