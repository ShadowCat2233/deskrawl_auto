//! `MoveSlot` 搬运命令（`docs/m11b-spec.md` 第 4.3 节）：启用核对、调用参数、结果映射与拒绝路径。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use deskrawl_exec_proto::{
    ArmPayload, Command, FailureReason, MoveDirection, Outcome, RefusedReason,
};
use deskrawl_executor::{Arg, InvokeResult, MethodHandle, ReturnKind, Value};

fn move_cmd(direction: MoveDirection, from: u32, to: u32, count: u32) -> Command {
    Command::MoveSlot {
        direction,
        from,
        to,
        count,
    }
}

#[test]
fn move_requires_moves_entries_in_arm() {
    let mut w = World::new();
    w.arm();
    let (_, r) = w.run(move_cmd(MoveDirection::InventoryToStorage, 1, 50, 3));
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::NotArmed));
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn inventory_to_storage_invokes_move_in_with_three_ints() {
    let mut w = World::new();
    w.arm_with_moves();
    w.rt.invoke_result = InvokeResult::Ok(Value::Bool(true));
    let (_, r) = w.run(move_cmd(MoveDirection::InventoryToStorage, 2, 51, 9));
    assert_eq!(r.outcome, Outcome::Ok, "{:?}", r.exception);
    assert_eq!(w.rt.invocations.len(), 1);
    let (handle, receiver, args, ret) = &w.rt.invocations[0];
    assert_eq!(*handle, MethodHandle(MOVE_IN_HANDLE));
    assert_eq!(*receiver, Some(VAULT_OBJ));
    assert_eq!(args, &vec![Arg::Int32(2), Arg::Int32(51), Arg::Int32(9)]);
    assert_eq!(*ret, ReturnKind::Bool);
    assert_eq!(r.before_signature, BEFORE_SIG);
    // 返回 false 表示游戏拒绝搬运，不能当作成功。
    w.rt.invocations.clear();
    w.rt.invoke_result = InvokeResult::Ok(Value::Bool(false));
    let (_, r) = w.run(move_cmd(MoveDirection::InventoryToStorage, 2, 51, 9));
    assert_eq!(r.outcome, Outcome::NoOp);
}

#[test]
fn storage_to_inventory_uses_its_own_entry() {
    let mut w = World::new();
    w.arm_with_moves();
    w.rt.invoke_result = InvokeResult::Ok(Value::Bool(true));
    let (_, r) = w.run(move_cmd(MoveDirection::StorageToInventory, 80, 3, 4));
    assert_eq!(r.outcome, Outcome::Ok);
    let (handle, receiver, args, ret) = &w.rt.invocations[0];
    assert_eq!(*handle, MethodHandle(MOVE_OUT_HANDLE));
    assert_eq!(*receiver, Some(VAULT_OBJ));
    assert_eq!(args, &vec![Arg::Int32(80), Arg::Int32(3), Arg::Int32(4)]);
    assert_eq!(*ret, ReturnKind::Bool);
}

#[test]
fn storage_to_storage_uses_void_entry() {
    let mut w = World::new();
    w.arm_with_moves();
    w.rt.invoke_result = InvokeResult::Ok(Value::Void);
    let (_, r) = w.run(move_cmd(MoveDirection::StorageToStorage, 10, 250, 1));
    assert_eq!(r.outcome, Outcome::Ok, "{:?}", r.exception);
    let (handle, _, args, ret) = &w.rt.invocations[0];
    assert_eq!(*handle, MethodHandle(MOVE_RE_HANDLE));
    assert_eq!(args, &vec![Arg::Int32(10), Arg::Int32(250), Arg::Int32(1)]);
    assert_eq!(*ret, ReturnKind::Void);
}

#[test]
fn save_busy_or_signature_mismatch_refuses_without_invoking() {
    let mut w = World::new();
    w.arm_with_moves();
    w.rt.save_busy = Some(true);
    let (_, r) = w.run(move_cmd(MoveDirection::InventoryToStorage, 1, 50, 1));
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::SaveBusy));
    assert!(w.rt.invocations.is_empty());
    w.rt.save_busy = Some(false);
    w.rt.inventory_before = Some(0xDEAD_BEEF);
    let (_, r) = w.run(move_cmd(MoveDirection::InventoryToStorage, 1, 50, 1));
    assert_eq!(
        r.outcome,
        Outcome::Refused(RefusedReason::SignatureMismatch)
    );
    assert!(w.rt.invocations.is_empty());
    w.rt.game_state = Some(false);
    w.rt.inventory_before = Some(BEFORE_SIG);
    let (_, r) = w.run(move_cmd(MoveDirection::InventoryToStorage, 1, 50, 1));
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::SaveBusy));
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn managed_exception_and_bad_arguments() {
    let mut w = World::new();
    w.arm_with_moves();
    w.rt.invoke_result = InvokeResult::ManagedException("Fixture.Boom".to_owned());
    let (_, r) = w.run(move_cmd(MoveDirection::StorageToInventory, 1, 2, 1));
    assert_eq!(r.outcome, Outcome::Failed(FailureReason::ManagedException));
    assert_eq!(r.exception.as_deref(), Some("Fixture.Boom"));
    w.rt.invocations.clear();
    let (_, r) = w.run(move_cmd(MoveDirection::InventoryToStorage, u32::MAX, 0, 1));
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::UnknownCommand));
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn arm_checks_move_entries_and_probe_rechecks_them() {
    // 搬运条目的 token 找不到对应方法：整次 Arm 拒绝，异常文本带搬运逻辑名。
    let mut file = actions_with_moves();
    file.moves.as_mut().unwrap()[0].method.token = 0xDEAD;
    let payload =
        ArmPayload::from_actions(ADAPTER_ID, ASSEMBLY_SIZE, ASSEMBLY_MTIME, &file).unwrap();
    let mut w = World::new();
    let (_, r) = w.run(Command::Arm(payload));
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::ArmCheckFailed));
    assert_eq!(
        r.exception.as_deref(),
        Some("move_inventory_to_storage：按 token 找不到方法")
    );
    assert!(!w.state.is_armed());

    // 启用后搬运方法代码地址被改：Probe 重新核对失败并清除启用状态。
    let mut w = World::new();
    w.arm_with_moves();
    w.rt.method_mut(VAULT_CLASS, MOVE_IN_TOKEN).code_address += 1;
    let (_, r) = w.run(Command::Probe);
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::ArmCheckFailed));
    assert!(!w.state.is_armed());
    let (_, r) = w.run(move_cmd(MoveDirection::InventoryToStorage, 1, 50, 1));
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::NotArmed));
}
