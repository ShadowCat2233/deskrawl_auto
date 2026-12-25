//! `Probe` 与 `Arm`：线程核对与逐项核对的成功与每种失败。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::*;
use deskrawl_exec_proto::{ActionKey, Command, Outcome, RefusedReason};
use deskrawl_executor::{ArmCheckError, COMPONENT_VERSION, HandleReport, ThreadRecord};

fn refused(r: RefusedReason) -> Outcome {
    Outcome::Refused(r)
}

/// 用篡改后的运行时执行 Arm，断言被拒绝且错误文本包含期望的检查项。
fn arm_refused_with(world: &mut World, expected: ArmCheckError) {
    let (report, r) = world.run(Command::Arm(arm_payload()));
    assert!(matches!(report, HandleReport::Responded { .. }));
    assert_eq!(r.outcome, refused(RefusedReason::ArmCheckFailed));
    assert_eq!(r.exception.as_deref(), Some(expected.to_string().as_str()));
    assert!(!r.armed);
    assert!(!world.state.is_armed());
}

#[test]
fn probe_unarmed_reports_threads_and_version() {
    let mut w = World::new();
    let (report, r) = w.run(Command::Probe);
    assert_eq!(
        report,
        HandleReport::Responded {
            seq: 1,
            outcome: Outcome::Ok,
            unload: false
        }
    );
    assert_eq!(r.outcome, Outcome::Ok);
    assert!(r.main_thread_ok);
    assert!(!r.armed);
    assert_eq!(r.callback_thread_id, MAIN_TID);
    assert_eq!(r.window_thread_id, MAIN_TID);
    assert_eq!(r.component_version, COMPONENT_VERSION);
    assert!(r.exception.is_none());
    assert!(w.rt.invocations.is_empty(), "Probe 不得调用游戏方法");
}

#[test]
fn probe_records_threads_on_first_call() {
    let mut w = World::new();
    assert!(w.state.threads().is_none());
    w.run(Command::Probe);
    assert_eq!(
        w.state.threads(),
        Some(ThreadRecord {
            callback: MAIN_TID,
            window: MAIN_TID
        })
    );
}

#[test]
fn probe_window_thread_differs_is_thread_mismatch() {
    let mut w = World::new();
    w.platform.window_tid.set(Some(MAIN_TID + 1));
    let (_, r) = w.run(Command::Probe);
    assert_eq!(r.outcome, refused(RefusedReason::ThreadMismatch));
    assert!(!r.main_thread_ok);
    assert_eq!(r.callback_thread_id, MAIN_TID);
    assert_eq!(r.window_thread_id, MAIN_TID + 1);
}

#[test]
fn probe_without_window_is_thread_mismatch() {
    let mut w = World::new();
    w.platform.window_tid.set(None);
    let (_, r) = w.run(Command::Probe);
    assert_eq!(r.outcome, refused(RefusedReason::ThreadMismatch));
    assert_eq!(r.window_thread_id, 0);
    assert!(w.state.threads().is_none(), "找不到窗口时不记录线程");
}

#[test]
fn probe_not_vm_thread_is_thread_mismatch() {
    let mut w = World::new();
    w.rt.vm_thread = false;
    let (_, r) = w.run(Command::Probe);
    assert_eq!(r.outcome, refused(RefusedReason::ThreadMismatch));
    assert!(!r.main_thread_ok);
}

#[test]
fn probe_thread_not_attached_is_thread_mismatch() {
    let mut w = World::new();
    w.rt.attached = false;
    let (_, r) = w.run(Command::Probe);
    assert_eq!(r.outcome, refused(RefusedReason::ThreadMismatch));
}

#[test]
fn thread_change_after_first_record_is_detected() {
    let mut w = World::new();
    assert_eq!(w.run(Command::Probe).1.outcome, Outcome::Ok);
    // 回调线程与窗口线程仍彼此相等，但与第一次记录的不同。
    w.platform.current_tid.set(MAIN_TID + 7);
    w.platform.window_tid.set(Some(MAIN_TID + 7));
    let (_, r) = w.run(Command::Probe);
    assert_eq!(r.outcome, refused(RefusedReason::ThreadMismatch));
}

#[test]
fn probe_armed_rechecks_and_stays_armed() {
    let mut w = World::new();
    w.arm();
    let (_, r) = w.run(Command::Probe);
    assert_eq!(r.outcome, Outcome::Ok);
    assert!(r.armed);
    assert!(w.state.is_armed());
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn probe_armed_recheck_failure_disarms() {
    let mut w = World::new();
    w.arm();
    w.rt.code.insert(BASE + SELL_RVA as usize, vec![0xCC; 80]);
    let (_, r) = w.run(Command::Probe);
    assert_eq!(r.outcome, refused(RefusedReason::ArmCheckFailed));
    assert!(!r.armed);
    assert!(!w.state.is_armed());
}

#[test]
fn probe_armed_assembly_replaced_disarms() {
    let mut w = World::new();
    w.arm();
    w.platform.module.as_mut().unwrap().size += 1;
    let (_, r) = w.run(Command::Probe);
    assert_eq!(r.outcome, refused(RefusedReason::ArmCheckFailed));
    assert!(!w.state.is_armed());
}

#[test]
fn arm_success_resolves_three_entries() {
    let mut w = World::new();
    let (_, r) = w.run(Command::Arm(arm_payload()));
    assert_eq!(r.outcome, Outcome::Ok);
    assert!(r.armed);
    assert!(r.main_thread_ok);
    let armed = w.state.armed().unwrap();
    assert_eq!(armed.resolved.len(), 3);
    for key in ActionKey::ALL {
        assert!(armed.get(key).is_some(), "{key:?}");
    }
    assert!(
        armed
            .get(ActionKey::SalvageAllByRarity)
            .unwrap()
            .receiver
            .is_none()
    );
    assert_eq!(
        armed.get(ActionKey::SalvageAllByRarity).unwrap().args,
        vec![0, 1, 2, 3]
    );
    assert!(
        armed
            .get(ActionKey::StorageDepositAll)
            .unwrap()
            .receiver
            .is_some()
    );
    assert!(w.rt.invocations.is_empty(), "Arm 不得调用游戏方法");
}

#[test]
fn arm_without_game_assembly_is_refused() {
    let mut w = World::new();
    w.platform.module = None;
    arm_refused_with(&mut w, ArmCheckError::AssemblyMissing);
}

#[test]
fn arm_assembly_size_mismatch_is_refused() {
    let mut w = World::new();
    w.platform.module.as_mut().unwrap().size = ASSEMBLY_SIZE + 1;
    arm_refused_with(&mut w, ArmCheckError::AssemblySize);
}

#[test]
fn arm_assembly_mtime_mismatch_is_refused() {
    let mut w = World::new();
    w.platform.module.as_mut().unwrap().mtime_unix = ASSEMBLY_MTIME - 1;
    arm_refused_with(&mut w, ArmCheckError::AssemblyMtime);
}

#[test]
fn arm_class_missing_is_refused() {
    let mut w = World::new();
    w.rt.classes.retain(|_, v| *v != VAULT_CLASS);
    arm_refused_with(
        &mut w,
        ArmCheckError::ClassNotFound(ActionKey::StorageDepositAll),
    );
}

#[test]
fn arm_token_not_found_is_refused() {
    let mut w = World::new();
    w.rt.methods.remove(&(SALVAGE_CLASS, SALVAGE_TOKEN));
    arm_refused_with(
        &mut w,
        ArmCheckError::MethodNotFound(ActionKey::SalvageAllByRarity),
    );
}

#[test]
fn arm_runtime_reports_other_token_is_refused() {
    let mut w = World::new();
    w.rt.method_mut(TRADER_CLASS, SELL_TOKEN).token = SELL_TOKEN + 1;
    arm_refused_with(
        &mut w,
        ArmCheckError::TokenMismatch(ActionKey::MerchantSellAll),
    );
}

#[test]
fn arm_static_mismatch_is_refused() {
    let mut w = World::new();
    w.rt.method_mut(SALVAGE_CLASS, SALVAGE_TOKEN).is_static = false;
    arm_refused_with(
        &mut w,
        ArmCheckError::StaticMismatch(ActionKey::SalvageAllByRarity),
    );
}

#[test]
fn arm_param_count_mismatch_is_refused() {
    let mut w = World::new();
    w.rt.method_mut(SALVAGE_CLASS, SALVAGE_TOKEN).param_count = 2;
    arm_refused_with(
        &mut w,
        ArmCheckError::ParamCount(ActionKey::SalvageAllByRarity),
    );
}

#[test]
fn arm_param_type_mismatch_is_refused() {
    let mut w = World::new();
    w.rt.method_mut(SALVAGE_CLASS, SALVAGE_TOKEN).param_types = vec!["System.Int32".to_owned()];
    arm_refused_with(
        &mut w,
        ArmCheckError::ParamTypes(ActionKey::SalvageAllByRarity),
    );
}

#[test]
fn arm_return_type_mismatch_is_refused() {
    let mut w = World::new();
    w.rt.method_mut(VAULT_CLASS, DEPOSIT_TOKEN).return_type = "System.Void".to_owned();
    arm_refused_with(
        &mut w,
        ArmCheckError::ReturnType(ActionKey::StorageDepositAll),
    );
}

#[test]
fn arm_code_address_not_base_plus_rva_is_refused() {
    let mut w = World::new();
    w.rt.method_mut(TRADER_CLASS, SELL_TOKEN).code_address += 0x10;
    arm_refused_with(
        &mut w,
        ArmCheckError::CodeAddress(ActionKey::MerchantSellAll),
    );
}

#[test]
fn arm_code_digest_mismatch_is_refused() {
    let mut w = World::new();
    let code = w.rt.code.get_mut(&(BASE + DEPOSIT_RVA as usize)).unwrap();
    code[CODE_BYTE_TO_FLIP] ^= 0xFF;
    arm_refused_with(
        &mut w,
        ArmCheckError::CodeDigest(ActionKey::StorageDepositAll),
    );
}

const CODE_BYTE_TO_FLIP: usize = 63;

#[test]
fn arm_code_unreadable_is_refused() {
    let mut w = World::new();
    // 只剩 10 字节可读：残缺的代码不能得出摘要。
    w.rt.code
        .insert(BASE + SALVAGE_RVA as usize, vec![0x90; 10]);
    arm_refused_with(
        &mut w,
        ArmCheckError::CodeUnreadable(ActionKey::SalvageAllByRarity),
    );
}

#[test]
fn arm_receiver_field_missing_is_refused() {
    let mut w = World::new();
    w.rt.statics.remove(&(TRADER_CLASS, "Current".to_owned()));
    arm_refused_with(
        &mut w,
        ArmCheckError::ReceiverFieldMissing(ActionKey::MerchantSellAll),
    );
}

#[test]
fn arm_receiver_not_self_typed_is_refused() {
    let mut w = World::new();
    w.rt.statics
        .get_mut(&(VAULT_CLASS, "Shared".to_owned()))
        .unwrap()
        .self_typed = false;
    arm_refused_with(
        &mut w,
        ArmCheckError::ReceiverFieldType(ActionKey::StorageDepositAll),
    );
}

#[test]
fn arm_receiver_class_missing_is_refused() {
    let mut w = World::new();
    let mut payload = arm_payload();
    let entry = payload
        .entries
        .iter_mut()
        .find(|e| e.key == "storage_deposit_all")
        .unwrap();
    entry.receiver.as_mut().unwrap().class.name = "VaultHolder".to_owned();
    let (_, r) = w.run(Command::Arm(payload));
    assert_eq!(r.outcome, refused(RefusedReason::ArmCheckFailed));
    assert_eq!(
        r.exception.as_deref(),
        Some(
            ArmCheckError::ReceiverClassNotFound(ActionKey::StorageDepositAll)
                .to_string()
                .as_str()
        )
    );
}

#[test]
fn arm_with_null_receiver_object_still_arms() {
    // 商人面板从未激活时单例为空：Arm 只核对字段，执行前再检查对象。
    let mut w = World::new();
    w.rt.statics
        .get_mut(&(TRADER_CLASS, "Current".to_owned()))
        .unwrap()
        .object = None;
    w.arm();
}

#[test]
fn failed_arm_clears_previous_armed_state() {
    let mut w = World::new();
    w.arm();
    w.platform.module.as_mut().unwrap().mtime_unix += 1;
    let (_, r) = w.run(Command::Arm(arm_payload()));
    assert_eq!(r.outcome, refused(RefusedReason::ArmCheckFailed));
    assert!(!w.state.is_armed());
}

#[test]
fn arm_on_wrong_thread_is_refused_and_not_armed() {
    let mut w = World::new();
    w.platform.window_tid.set(Some(MAIN_TID + 3));
    let (_, r) = w.run(Command::Arm(arm_payload()));
    assert_eq!(r.outcome, refused(RefusedReason::ThreadMismatch));
    assert!(!w.state.is_armed());
}

#[test]
fn arm_error_text_contains_no_values() {
    let mut w = World::new();
    w.rt.method_mut(TRADER_CLASS, SELL_TOKEN).code_address += 1;
    let (_, r) = w.run(Command::Arm(arm_payload()));
    let text = r.exception.unwrap();
    assert!(text.contains("merchant_sell_all"));
    // 回执不得含地址、token 或摘要：错误文本中不能出现这些数值。
    for value in [
        format!("{:x}", BASE + SELL_RVA as usize),
        format!("{SELL_TOKEN}"),
        format!("{SELL_TOKEN:x}"),
        format!("{SELL_RVA}"),
    ] {
        assert!(!text.contains(&value), "{text} 含有 {value}");
    }
}

#[test]
fn thread_mismatch_is_not_cached_before_first_match() {
    let mut w = World::new();
    w.platform.window_tid.set(Some(MAIN_TID + 5));
    let (_, first) = w.run(Command::Probe);
    assert_eq!(first.outcome, refused(RefusedReason::ThreadMismatch));
    // 窗口线程恢复正常后，应重新核对并通过，不能被首次不匹配永久缓存锁死。
    w.platform.window_tid.set(Some(MAIN_TID));
    let (_, second) = w.run(Command::Probe);
    assert_eq!(second.outcome, Outcome::Ok);
    assert!(second.main_thread_ok);
}
