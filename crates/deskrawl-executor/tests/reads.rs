//! M8c-4a：保存忙标志由组件按 `reads.save_busy` 自己读取，背包摘要可交给宿主（`expected_signature == 0`），
//! 以及类型全名约定在组件侧是逐字比较。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::*;
use deskrawl_exec_proto::{ActionKey, ArmPayload, Command, Outcome, Rarity, RefusedReason};
use deskrawl_executor::{
    ArmCheckError, FieldHandle, InvokeResult, ManagedObject, StaticFieldRead, Value,
};

fn refused(r: RefusedReason) -> Outcome {
    Outcome::Refused(r)
}

fn arm_refused_with(w: &mut World, payload: ArmPayload, expected: ArmCheckError) {
    let (_, r) = w.run(Command::Arm(payload));
    assert_eq!(r.outcome, refused(RefusedReason::ArmCheckFailed));
    assert_eq!(r.exception.as_deref(), Some(expected.to_string().as_str()));
    assert!(!r.armed);
    assert!(!w.state.is_armed());
}

fn archivist(w: &mut World) -> &mut StaticFieldRead {
    w.rt.statics
        .get_mut(&(ARCHIVIST_CLASS, ARCHIVIST_FIELD.to_owned()))
        .unwrap()
}

/// 宿主按 D-024 的做法：`expected_signature` 写 0，背包一致性在投递前后自己只读核对。
fn host_checked(w: &World, command: Command) -> deskrawl_exec_proto::Request {
    let mut request = w.request(command);
    request.expected_signature = 0;
    request
}

#[test]
fn arm_without_reads_is_refused() {
    let mut w = World::new();
    let mut payload = arm_payload();
    payload.reads = None;
    arm_refused_with(&mut w, payload, ArmCheckError::ReadsMissing);
    assert_eq!(
        ArmCheckError::ReadsMissing.to_string(),
        "缺少保存忙读取规则"
    );
}

#[test]
fn arm_save_system_class_missing_is_refused() {
    let mut w = World::new();
    w.rt.classes.retain(|_, v| *v != ARCHIVIST_CLASS);
    arm_refused_with(&mut w, arm_payload(), ArmCheckError::SaveBusyClassNotFound);
}

#[test]
fn arm_save_system_static_field_missing_is_refused() {
    let mut w = World::new();
    w.rt.statics
        .remove(&(ARCHIVIST_CLASS, ARCHIVIST_FIELD.to_owned()));
    arm_refused_with(&mut w, arm_payload(), ArmCheckError::SaveBusyFieldMissing);
}

#[test]
fn arm_save_system_field_not_self_typed_is_refused() {
    let mut w = World::new();
    archivist(&mut w).self_typed = false;
    arm_refused_with(&mut w, arm_payload(), ArmCheckError::SaveBusyFieldType);
}

#[test]
fn arm_busy_offset_without_bool_field_is_refused() {
    let mut w = World::new();
    let mut payload = arm_payload();
    payload.reads.as_mut().unwrap().save_busy.field_offset = BUSY_OFFSET + 1;
    arm_refused_with(&mut w, payload, ArmCheckError::SaveBusyFlagMissing);
}

#[test]
fn arm_busy_flag_unreadable_on_live_singleton_is_refused() {
    let mut w = World::new();
    w.rt.save_busy = None;
    arm_refused_with(&mut w, arm_payload(), ArmCheckError::SaveBusyUnreadable);
}

#[test]
fn arm_with_null_save_system_still_arms_but_bulk_is_refused() {
    // 还没进入角色时单例为空：Arm 只核对结构；执行前读不到单例就视为忙。
    let mut w = World::new();
    archivist(&mut w).object = None;
    w.arm();
    assert!(w.rt.bool_reads.is_empty(), "单例为空时 Arm 不读字段");
    let request = host_checked(&w, Command::DepositAll);
    let (_, r) = w.run_request(&request);
    assert_eq!(r.outcome, refused(RefusedReason::SaveBusy));
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn arm_reads_busy_flag_once_when_singleton_present() {
    let mut w = World::new();
    w.arm();
    assert_eq!(
        w.rt.bool_reads,
        vec![(ARCHIVIST_OBJ, ARCHIVIST_CLASS, BUSY_FIELD)]
    );
    let armed = w.state.armed().unwrap();
    assert_eq!(armed.save_busy.class, ARCHIVIST_CLASS);
    assert_eq!(armed.save_busy.field, BUSY_FIELD);
    assert_eq!(armed.save_busy.static_field, ARCHIVIST_FIELD);
}

#[test]
fn arm_succeeds_even_if_currently_busy() {
    // Arm 只要求能读出合法布尔值；忙不忙是每次执行前的判断。
    let mut w = World::new();
    w.rt.save_busy = Some(true);
    w.arm();
    let (_, r) = w.run_request(&host_checked(&w, Command::SellAll));
    assert_eq!(r.outcome, refused(RefusedReason::SaveBusy));
}

#[test]
fn bulk_rereads_busy_flag_from_singleton_every_time() {
    let mut w = World::new();
    w.arm();
    w.rt.bool_reads.clear();
    w.rt.invoke_result = InvokeResult::Ok(Value::Int32Pair(1, 0));
    assert_eq!(
        w.run_request(&host_checked(&w, Command::DepositAll))
            .1
            .outcome,
        Outcome::Ok
    );
    w.rt.save_busy = Some(true);
    assert_eq!(
        w.run_request(&host_checked(&w, Command::DepositAll))
            .1
            .outcome,
        refused(RefusedReason::SaveBusy)
    );
    assert_eq!(w.rt.bool_reads.len(), 2);
    assert_eq!(w.rt.invocations.len(), 1);
}

#[test]
fn bulk_save_system_destroyed_is_save_busy() {
    let mut w = World::new();
    w.arm();
    archivist(&mut w).object = Some(ManagedObject {
        handle: ARCHIVIST_OBJ,
        alive: false,
    });
    let (_, r) = w.run_request(&host_checked(&w, Command::DepositAll));
    assert_eq!(r.outcome, refused(RefusedReason::SaveBusy));
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn bulk_singleton_replaced_by_other_type_is_save_busy() {
    let mut w = World::new();
    w.arm();
    // 静态字段里换成了别的对象：read_bool_field 的类型核对不通过，读不出值。
    archivist(&mut w).object = Some(ManagedObject {
        handle: VAULT_OBJ,
        alive: true,
    });
    let (_, r) = w.run_request(&host_checked(&w, salvage()));
    assert_eq!(r.outcome, refused(RefusedReason::SaveBusy));
    assert!(w.rt.invocations.is_empty());
}

fn salvage() -> Command {
    Command::SalvageAll {
        rarity: Rarity::Common,
    }
}

#[test]
fn zero_expected_signature_skips_component_inventory_check() {
    // 生产运行时读不到背包（inventory_digest 为 None），宿主写 0 时仍可执行。
    let mut w = World::new();
    w.arm();
    w.rt.inventory_before = None;
    w.rt.inventory_after = None;
    w.rt.invoke_result = InvokeResult::Ok(Value::Int32(3));
    let (_, r) = w.run_request(&host_checked(&w, salvage()));
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!(r.returned_a, 3);
    assert_eq!(r.before_signature, 0);
    assert_eq!(r.after_signature, 0);
    assert_eq!(w.rt.invocations.len(), 1);
}

#[test]
fn zero_expected_signature_still_reports_readable_digests() {
    let mut w = World::new();
    w.arm();
    w.rt.inventory_before = Some(BEFORE_SIG ^ 0xFF);
    w.rt.invoke_result = InvokeResult::Ok(Value::Int32Pair(2, 0));
    let (_, r) = w.run_request(&host_checked(&w, Command::DepositAll));
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!(r.before_signature, BEFORE_SIG ^ 0xFF);
    assert_eq!(r.after_signature, AFTER_SIG);
}

#[test]
fn nonzero_expected_signature_without_inventory_is_refused() {
    // 非 0 时组件仍按 M8c-2 的接口核对；读不到背包就无法证明相等。
    let mut w = World::new();
    w.arm();
    w.rt.inventory_before = None;
    let (_, r) = w.run(Command::SellAll);
    assert_eq!(r.outcome, refused(RefusedReason::SignatureMismatch));
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn zero_expected_signature_does_not_bypass_other_checks() {
    let mut w = World::new();
    let (_, r) = w.run_request(&host_checked(&w, Command::DepositAll));
    assert_eq!(r.outcome, refused(RefusedReason::NotArmed));
    w.arm();
    w.rt.statics.remove(&(VAULT_CLASS, "Shared".to_owned()));
    let (_, r) = w.run_request(&host_checked(&w, Command::DepositAll));
    assert_eq!(r.outcome, refused(RefusedReason::ReceiverMissing));
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn probe_armed_rechecks_reads_and_disarms_on_failure() {
    let mut w = World::new();
    w.arm();
    w.rt.bool_fields.clear();
    let (_, r) = w.run(Command::Probe);
    assert_eq!(r.outcome, refused(RefusedReason::ArmCheckFailed));
    assert!(!w.state.is_armed());
}

#[test]
fn probe_armed_refreshes_save_busy_field() {
    let mut w = World::new();
    w.arm();
    let moved = FieldHandle(0x4200);
    w.rt.bool_fields
        .insert((ARCHIVIST_CLASS, BUSY_OFFSET), moved);
    w.rt.save_busy = Some(false);
    let (_, r) = w.run(Command::Probe);
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!(w.state.armed().unwrap().save_busy.field, moved);
}

#[test]
fn reads_error_texts_contain_no_offsets() {
    for err in [
        ArmCheckError::ReadsMissing,
        ArmCheckError::SaveBusyClassNotFound,
        ArmCheckError::SaveBusyFieldMissing,
        ArmCheckError::SaveBusyFieldType,
        ArmCheckError::SaveBusyFlagMissing,
        ArmCheckError::SaveBusyUnreadable,
    ] {
        let text = err.to_string();
        assert!(err.key().is_none());
        assert!(text.contains("保存忙"), "{text}");
        for value in [format!("{BUSY_OFFSET}"), format!("{BUSY_OFFSET:x}")] {
            assert!(!text.contains(&value), "{text} 含有 {value}");
        }
    }
}

/// 类型全名约定的组件侧：运行时 `il2cpp_type_get_name` 给出 IL 名称格式（泛型实参逗号后无空格、
/// 嵌套类型用 `.`），组件逐字比较，不做任何规范化；生成器必须写出同一格式。
#[test]
fn type_names_are_compared_verbatim_in_il_format() {
    const IL_PAIR: &str = "System.ValueTuple<System.Int32,System.Int32>";
    const IL_NESTED: &str = "Fixture.Outer.Tier";
    let with_names = |deposit_ret: &str, salvage_param: &str| {
        let mut file = actions();
        for e in &mut file.executor {
            match e.action() {
                Some(ActionKey::StorageDepositAll) => e.method.returns = deposit_ret.to_owned(),
                Some(ActionKey::SalvageAllByRarity) => {
                    e.method.params = vec![salvage_param.to_owned()];
                }
                _ => {}
            }
        }
        ArmPayload::from_actions(ADAPTER_ID, ASSEMBLY_SIZE, ASSEMBLY_MTIME, &file).unwrap()
    };
    let runtime = |w: &mut World| {
        w.rt.method_mut(VAULT_CLASS, DEPOSIT_TOKEN).return_type = IL_PAIR.to_owned();
        w.rt.method_mut(SALVAGE_CLASS, SALVAGE_TOKEN).param_types = vec![IL_NESTED.to_owned()];
    };

    let mut w = World::new();
    runtime(&mut w);
    let (_, r) = w.run(Command::Arm(with_names(IL_PAIR, IL_NESTED)));
    assert_eq!(r.outcome, Outcome::Ok, "{:?}", r.exception);

    let mut w = World::new();
    runtime(&mut w);
    w.rt.method_mut(VAULT_CLASS, DEPOSIT_TOKEN).return_type =
        "System.ValueTuple<System.Int32, System.Int32>".to_owned();
    arm_refused_with(
        &mut w,
        with_names(IL_PAIR, IL_NESTED),
        ArmCheckError::ReturnType(ActionKey::StorageDepositAll),
    );

    let mut w = World::new();
    runtime(&mut w);
    arm_refused_with(
        &mut w,
        with_names(IL_PAIR, "Fixture.Outer+Tier"),
        ArmCheckError::ParamTypes(ActionKey::SalvageAllByRarity),
    );
}
