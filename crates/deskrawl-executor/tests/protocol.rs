//! 共享内存协议层面的行为：截止时间、重复投递、撤销、序号回退、重入、panic 注入、卸载。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::*;
use deskrawl_exec_proto::layout::{OFF_ARG, OFF_MAGIC};
use deskrawl_exec_proto::{
    Block, Command, FailureReason, Outcome, PROTOCOL_VERSION, ProtoError, Rarity, RefusedReason,
    Response, State, host_cancel,
};
use deskrawl_executor::{
    COMPONENT_VERSION, HOOK_MESSAGE_NAME, HandleReport, ReentryFlag, SHM_NAME_PREFIX, SkipReason,
    deskrawl_executor_version, shm_name,
};

#[test]
fn expired_request_is_refused_without_calling() {
    let mut w = World::new();
    w.arm();
    let mut request = w.request(Command::DepositAll);
    request.deadline_ms = NOW_MS - 1;
    let (_, r) = w.run_request(&request);
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::Expired));
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn deadline_equal_to_now_is_not_expired() {
    let mut w = World::new();
    let mut request = w.request(Command::Probe);
    request.deadline_ms = NOW_MS;
    assert_eq!(w.run_request(&request).1.outcome, Outcome::Ok);
}

#[test]
fn duplicate_delivery_is_not_executed_twice() {
    let mut w = World::new();
    w.arm();
    w.rt.invoke_result = deskrawl_executor::InvokeResult::Ok(deskrawl_executor::Value::Int32(1));
    w.run(Command::SalvageAll {
        rarity: Rarity::Common,
    });
    let before = w.shm.clone();
    let report = w.handle();
    assert_eq!(
        report,
        HandleReport::Skipped(SkipReason::AlreadyDone {
            request_seq: 2,
            done_seq: 2
        })
    );
    assert_eq!(w.shm, before, "重复投递不得修改缓冲区");
    assert_eq!(w.rt.invocations.len(), 1);
}

#[test]
fn cancelled_request_is_not_executed() {
    let mut w = World::new();
    w.arm();
    let request = w.request(Command::DepositAll);
    w.begin(&request);
    host_cancel(&mut w.shm).unwrap();
    let before = w.shm.clone();
    assert_eq!(
        w.handle(),
        HandleReport::Skipped(SkipReason::Cancelled { seq: 2 })
    );
    assert_eq!(w.shm, before);
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn replayed_sequence_is_skipped_without_claiming() {
    let mut w = World::new();
    w.run(Command::Probe);
    w.run(Command::Probe);
    assert_eq!(w.state.last_seq(), 2);
    // 宿主把缓冲区回退到更早的序号（例如重新初始化而组件仍持有旧状态）。
    w.shm = {
        let mut shm = Box::new([0u8; deskrawl_exec_proto::SHM_SIZE]);
        deskrawl_exec_proto::host_init(&mut shm, HOST_PID);
        shm
    };
    let request = w.request(Command::Probe);
    w.begin(&request);
    let before = w.shm.clone();
    assert_eq!(
        w.handle(),
        HandleReport::Skipped(SkipReason::Replayed { seq: 1 })
    );
    assert_eq!(w.shm, before);
}

#[test]
fn reentrant_call_is_skipped_without_touching_buffer() {
    let mut w = World::new();
    let request = w.request(Command::Probe);
    w.begin(&request);
    w.state.set_in_progress(true);
    let before = w.shm.clone();
    assert_eq!(w.handle(), HandleReport::Skipped(SkipReason::Reentrant));
    assert_eq!(w.shm, before);
    w.state.set_in_progress(false);
    assert!(matches!(w.handle(), HandleReport::Responded { .. }));
}

#[test]
fn reentry_flag_admits_one_holder() {
    let flag = ReentryFlag::new();
    let token = flag.try_enter().unwrap();
    assert!(flag.is_entered());
    assert!(flag.try_enter().is_none(), "处理期间再进入必须被拒绝");
    drop(token);
    assert!(!flag.is_entered());
    assert!(flag.try_enter().is_some());
}

#[test]
fn reentry_flag_is_released_on_panic() {
    let flag = ReentryFlag::new();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _token = flag.try_enter().unwrap();
        panic!("展开时令牌必须释放");
    }));
    assert!(result.is_err());
    assert!(flag.try_enter().is_some());
}

#[test]
fn invalid_buffer_is_skipped() {
    let mut w = World::new();
    let request = w.request(Command::Probe);
    w.begin(&request);
    w.shm[OFF_MAGIC] ^= 0xFF;
    let before = w.shm.clone();
    assert_eq!(
        w.handle(),
        HandleReport::Skipped(SkipReason::Invalid(ProtoError::BadMagic))
    );
    assert_eq!(w.shm, before);
}

#[test]
fn out_of_range_rarity_in_buffer_is_rejected_before_execution() {
    let mut w = World::new();
    w.arm();
    let request = w.request(Command::SalvageAll {
        rarity: Rarity::Epic,
    });
    w.begin(&request);
    // 宿主写了 0–3 以外的品质：解码阶段就拒绝，不会到达游戏方法。
    w.shm[OFF_ARG..OFF_ARG + 4].copy_from_slice(&4u32.to_le_bytes());
    let before = w.shm.clone();
    let report = w.handle();
    assert!(matches!(
        report,
        HandleReport::Skipped(SkipReason::Invalid(ProtoError::InvalidArg { arg: 4, .. }))
    ));
    assert_eq!(w.shm, before);
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn idle_buffer_is_skipped() {
    let mut w = World::new();
    let report = w.handle();
    assert!(matches!(
        report,
        HandleReport::Skipped(SkipReason::Invalid(ProtoError::InvalidTransition {
            from: State::Idle,
            ..
        }))
    ));
}

#[test]
fn panic_in_invoke_becomes_internal_failure() {
    let mut w = World::new();
    w.arm();
    w.rt.panic_on_invoke = true;
    let (report, r) = w.run(Command::DepositAll);
    assert_eq!(
        report,
        HandleReport::Responded {
            seq: 2,
            outcome: Outcome::Failed(FailureReason::Internal),
            unload: false
        }
    );
    assert_eq!(r.outcome, Outcome::Failed(FailureReason::Internal));
    assert!(r.exception.unwrap().contains("注入的调用 panic"));
    assert!(!r.armed);
    assert_eq!(r.component_version, COMPONENT_VERSION);
    assert!(!w.state.is_armed(), "panic 后必须重新 Arm");
    assert!(!w.state.in_progress());
    let block = Block::decode(&w.shm).unwrap();
    assert_eq!(block.state, State::Done);
    assert_eq!(block.done_seq, block.request_seq);
}

#[test]
fn panic_during_arm_becomes_internal_failure() {
    let mut w = World::new();
    w.rt.panic_on_resolve = true;
    let (_, r) = w.run(Command::Arm(arm_payload()));
    assert_eq!(r.outcome, Outcome::Failed(FailureReason::Internal));
    assert!(!w.state.is_armed());
}

#[test]
fn requests_after_a_panic_are_processed_normally() {
    let mut w = World::new();
    w.rt.panic_on_resolve = true;
    w.run(Command::Arm(arm_payload()));
    w.rt.panic_on_resolve = false;
    let (_, r) = w.run(Command::Probe);
    assert_eq!(r.outcome, Outcome::Ok);
    w.arm();
}

#[test]
fn unload_clears_state_and_requests_release() {
    let mut w = World::new();
    w.arm();
    let (report, r) = w.run(Command::Unload);
    assert_eq!(
        report,
        HandleReport::Responded {
            seq: 2,
            outcome: Outcome::Ok,
            unload: true
        }
    );
    assert_eq!(r.outcome, Outcome::Ok);
    assert!(!r.armed);
    assert!(!w.state.is_armed());
    assert!(w.state.threads().is_none());
    assert_eq!(w.state.last_seq(), 0);
    assert!(w.rt.invocations.is_empty());
}

#[test]
fn commands_after_unload_require_new_arm() {
    let mut w = World::new();
    w.arm();
    w.run(Command::Unload);
    let (_, r) = w.run(Command::SellAll);
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::NotArmed));
}

#[test]
fn every_response_decodes_with_matching_sequence() {
    let mut w = World::new();
    let commands = [
        Command::Probe,
        Command::Arm(arm_payload()),
        Command::Probe,
        Command::SellAll,
        Command::DepositAll,
        Command::SalvageAll {
            rarity: Rarity::Rare,
        },
        Command::Unload,
    ];
    for (i, command) in commands.into_iter().enumerate() {
        let (report, _) = w.run(command);
        let block = Block::decode(&w.shm).unwrap();
        assert_eq!(block.state, State::Done);
        assert_eq!(block.request_seq, i as u64 + 1);
        assert_eq!(block.done_seq, i as u64 + 1);
        assert!(matches!(report, HandleReport::Responded { seq, .. } if seq == i as u64 + 1));
        assert!(Response::decode(&w.shm).is_ok());
    }
}

#[test]
fn elapsed_time_comes_from_platform_clock() {
    let mut w = World::new();
    let (_, r) = w.run(Command::Probe);
    // 假时钟每次读取前进 5 微秒：开始与结束各读一次。
    assert_eq!(r.elapsed_us, 5);
}

#[test]
fn exported_version_matches_crate_version() {
    assert_eq!(deskrawl_executor_version(), COMPONENT_VERSION.to_u32());
    assert_eq!(
        format!(
            "{}.{}.{}",
            COMPONENT_VERSION.major, COMPONENT_VERSION.minor, COMPONENT_VERSION.patch
        ),
        env!("CARGO_PKG_VERSION")
    );
}

#[test]
fn names_carry_protocol_version_and_host_pid() {
    assert!(HOOK_MESSAGE_NAME.ends_with(&format!(".v{PROTOCOL_VERSION}")));
    assert_eq!(shm_name(4242), format!("{SHM_NAME_PREFIX}4242"));
    assert!(shm_name(1).starts_with("Local\\"));
}
