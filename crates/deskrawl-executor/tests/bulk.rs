//! 三个批量命令：成功路径、每种拒绝与失败、返回值解释与不重试。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::*;
use deskrawl_exec_proto::{Command, FailureReason, Outcome, Rarity, RefusedReason, adapter_digest};
use deskrawl_executor::{Arg, InvokeResult, ManagedObject, MethodHandle, ReturnKind, Value};

fn refused(r: RefusedReason) -> Outcome {
    Outcome::Refused(r)
}

fn salvage(rarity: Rarity) -> Command {
    Command::SalvageAll { rarity }
}

fn armed() -> World {
    let mut w = World::new();
    w.arm();
    w
}

#[test]
fn salvage_success_returns_count_and_signatures() {
    let mut w = armed();
    w.rt.invoke_result = InvokeResult::Ok(Value::Int32(5));
    let (_, r) = w.run(salvage(Rarity::Rare));
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!(r.returned_a, 5);
    assert_eq!(r.returned_b, 0);
    assert_eq!(r.before_signature, BEFORE_SIG);
    assert_eq!(r.after_signature, AFTER_SIG);
    assert!(r.main_thread_ok);
    assert!(r.armed);
    assert!(r.elapsed_us > 0);
    assert_eq!(
        w.rt.invocations,
        vec![(
            MethodHandle(0x100),
            None,
            vec![Arg::Int32(2)],
            ReturnKind::Int32
        )]
    );
}

#[test]
fn salvage_every_rarity_passes_its_value() {
    for rarity in Rarity::ALL {
        let mut w = armed();
        w.rt.invoke_result = InvokeResult::Ok(Value::Int32(1));
        let (_, r) = w.run(salvage(rarity));
        assert_eq!(r.outcome, Outcome::Ok);
        assert_eq!(
            w.rt.invocations[0].2,
            vec![Arg::Int32(rarity.value() as i32)]
        );
    }
}

#[test]
fn salvage_zero_count_is_noop() {
    let mut w = armed();
    w.rt.invoke_result = InvokeResult::Ok(Value::Int32(0));
    w.rt.inventory_after = Some(BEFORE_SIG);
    let (_, r) = w.run(salvage(Rarity::Common));
    assert_eq!(r.outcome, Outcome::NoOp);
}

#[test]
fn sell_success_uses_receiver_and_reports_ok() {
    let mut w = armed();
    let (_, r) = w.run(Command::SellAll);
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!(
        w.rt.invocations,
        vec![(
            MethodHandle(0x200),
            Some(TRADER_OBJ),
            vec![],
            ReturnKind::Void
        )]
    );
    assert_eq!(r.returned_a, 0);
}

#[test]
fn sell_without_inventory_change_is_noop() {
    let mut w = armed();
    w.rt.inventory_after = Some(BEFORE_SIG);
    let (_, r) = w.run(Command::SellAll);
    assert_eq!(r.outcome, Outcome::NoOp);
}

#[test]
fn deposit_success_returns_pair() {
    let mut w = armed();
    w.rt.invoke_result = InvokeResult::Ok(Value::Int32Pair(7, 2));
    let (_, r) = w.run(Command::DepositAll);
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!((r.returned_a, r.returned_b), (7, 2));
    assert_eq!(w.rt.invocations[0].1, Some(VAULT_OBJ));
    assert_eq!(w.rt.invocations[0].3, ReturnKind::Int32Pair);
}

#[test]
fn deposit_nothing_stored_is_noop() {
    let mut w = armed();
    w.rt.invoke_result = InvokeResult::Ok(Value::Int32Pair(0, 3));
    let (_, r) = w.run(Command::DepositAll);
    assert_eq!(r.outcome, Outcome::NoOp);
    assert_eq!(r.returned_b, 3);
}

#[test]
fn bulk_without_arm_is_not_armed() {
    for command in [
        salvage(Rarity::Common),
        Command::SellAll,
        Command::DepositAll,
    ] {
        let mut w = World::new();
        let (_, r) = w.run(command);
        assert_eq!(r.outcome, refused(RefusedReason::NotArmed));
        assert!(w.rt.invocations.is_empty());
    }
}

#[test]
fn bulk_with_other_adapter_digest_is_not_armed() {
    let mut w = armed();
    let mut request = w.request(Command::DepositAll);
    request.adapter_digest = adapter_digest("another-adapter-1");
    let (_, r) = w.run_request(&request);
    assert_eq!(r.outcome, refused(RefusedReason::NotArmed));
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn bulk_thread_mismatch_is_refused() {
    let mut w = armed();
    w.rt.vm_thread = false;
    let (_, r) = w.run(Command::SellAll);
    assert_eq!(r.outcome, refused(RefusedReason::ThreadMismatch));
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn bulk_save_busy_is_refused() {
    let mut w = armed();
    w.rt.save_busy = Some(true);
    let (_, r) = w.run(salvage(Rarity::Common));
    assert_eq!(r.outcome, refused(RefusedReason::SaveBusy));
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn bulk_save_state_unknown_is_refused() {
    let mut w = armed();
    w.rt.save_busy = None;
    let (_, r) = w.run(Command::DepositAll);
    assert_eq!(r.outcome, refused(RefusedReason::SaveBusy));
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn bulk_game_state_disallowed_is_refused() {
    let mut w = armed();
    w.rt.game_state = Some(false);
    let (_, r) = w.run(Command::DepositAll);
    assert_eq!(r.outcome, refused(RefusedReason::SaveBusy));
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn bulk_game_state_unknown_is_not_an_extra_refusal() {
    let mut w = armed();
    w.rt.game_state = None;
    w.rt.invoke_result = InvokeResult::Ok(Value::Int32Pair(1, 0));
    assert_eq!(w.run(Command::DepositAll).1.outcome, Outcome::Ok);
    let mut w = armed();
    w.rt.game_state = Some(true);
    w.rt.invoke_result = InvokeResult::Ok(Value::Int32Pair(1, 0));
    assert_eq!(w.run(Command::DepositAll).1.outcome, Outcome::Ok);
}

#[test]
fn bulk_receiver_null_is_receiver_missing() {
    let mut w = armed();
    w.rt.statics
        .get_mut(&(TRADER_CLASS, "Current".to_owned()))
        .unwrap()
        .object = None;
    let (_, r) = w.run(Command::SellAll);
    assert_eq!(r.outcome, refused(RefusedReason::ReceiverMissing));
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn bulk_receiver_destroyed_is_receiver_missing() {
    let mut w = armed();
    w.rt.statics
        .get_mut(&(VAULT_CLASS, "Shared".to_owned()))
        .unwrap()
        .object = Some(ManagedObject {
        handle: VAULT_OBJ,
        alive: false,
    });
    let (_, r) = w.run(Command::DepositAll);
    assert_eq!(r.outcome, refused(RefusedReason::ReceiverMissing));
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn bulk_receiver_field_gone_is_receiver_missing() {
    let mut w = armed();
    w.rt.statics.remove(&(VAULT_CLASS, "Shared".to_owned()));
    let (_, r) = w.run(Command::DepositAll);
    assert_eq!(r.outcome, refused(RefusedReason::ReceiverMissing));
}

#[test]
fn bulk_signature_mismatch_is_refused() {
    let mut w = armed();
    w.rt.inventory_before = Some(BEFORE_SIG ^ 1);
    let (_, r) = w.run(salvage(Rarity::Common));
    assert_eq!(r.outcome, refused(RefusedReason::SignatureMismatch));
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn bulk_unreadable_inventory_is_signature_mismatch() {
    let mut w = armed();
    w.rt.inventory_before = None;
    let (_, r) = w.run(Command::SellAll);
    assert_eq!(r.outcome, refused(RefusedReason::SignatureMismatch));
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn managed_exception_is_failed_with_text_and_not_retried() {
    let mut w = armed();
    w.rt.invoke_result = InvokeResult::ManagedException("NullReferenceException: 虚构".to_owned());
    let (_, r) = w.run(Command::DepositAll);
    assert_eq!(r.outcome, Outcome::Failed(FailureReason::ManagedException));
    assert_eq!(r.exception.as_deref(), Some("NullReferenceException: 虚构"));
    assert_eq!(w.rt.invocations.len(), 1, "失败后不得重试");
    assert_eq!(r.before_signature, BEFORE_SIG);
}

#[test]
fn long_exception_text_is_truncated_in_buffer() {
    let mut w = armed();
    w.rt.invoke_result = InvokeResult::ManagedException("异".repeat(300));
    let (_, r) = w.run(Command::SellAll);
    assert_eq!(r.exception.unwrap().chars().count(), 128);
}

#[test]
fn unexpected_return_shape_is_unknown() {
    let mut w = armed();
    w.rt.invoke_result = InvokeResult::Ok(Value::Void);
    let (_, r) = w.run(salvage(Rarity::Uncommon));
    assert_eq!(r.outcome, Outcome::Unknown);
    assert_eq!(w.rt.invocations.len(), 1);
}

#[test]
fn negative_count_is_unknown() {
    let mut w = armed();
    w.rt.invoke_result = InvokeResult::Ok(Value::Int32(-1));
    let (_, r) = w.run(salvage(Rarity::Common));
    assert_eq!(r.outcome, Outcome::Unknown);
}

#[test]
fn unreadable_after_signature_is_written_as_zero() {
    let mut w = armed();
    w.rt.invoke_result = InvokeResult::Ok(Value::Int32Pair(1, 0));
    w.rt.inventory_after = None;
    let (_, r) = w.run(Command::DepositAll);
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!(r.after_signature, 0);
}

#[test]
fn every_bulk_command_calls_its_own_method_once() {
    let cases = [
        (salvage(Rarity::Epic), MethodHandle(0x100), Value::Int32(1)),
        (Command::SellAll, MethodHandle(0x200), Value::Void),
        (
            Command::DepositAll,
            MethodHandle(0x300),
            Value::Int32Pair(1, 0),
        ),
    ];
    for (command, handle, value) in cases {
        let mut w = armed();
        w.rt.invoke_result = InvokeResult::Ok(value);
        w.run(command);
        assert_eq!(w.rt.invocations.len(), 1);
        assert_eq!(w.rt.invocations[0].0, handle);
    }
}
