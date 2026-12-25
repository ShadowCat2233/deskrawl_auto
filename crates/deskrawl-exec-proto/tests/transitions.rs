//! 序号与状态转换：一问一答、重复投递、撤销、乱序序号与序号上限。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{HOST_PID, put_u64, request, requested};
use deskrawl_exec_proto::layout::{OFF_DONE_SEQ, OFF_REQUEST_SEQ};
use deskrawl_exec_proto::{
    Block, Command, Outcome, ProtoError, Rarity, RefusedReason, Response, SHM_SIZE, State,
    component_claim, component_respond, host_begin, host_cancel, host_init,
};

#[test]
fn normal_request_and_response() {
    let mut buf = [0u8; SHM_SIZE];
    host_init(&mut buf, HOST_PID);
    let req = request(Command::DepositAll);
    let seq = host_begin(&mut buf, &req).unwrap();
    assert_eq!(seq, 1);
    assert_eq!(Block::decode(&buf).unwrap().state, State::Requested);

    let claimed = component_claim(&mut buf).unwrap();
    assert_eq!(claimed.seq, 1);
    assert_eq!(claimed.host_pid, HOST_PID);
    assert_eq!(claimed.request, req);
    assert_eq!(Block::decode(&buf).unwrap().state, State::Executing);

    let mut response = Response::with_outcome(Outcome::Ok);
    response.returned_a = 5;
    response.returned_b = 1;
    assert_eq!(component_respond(&mut buf, &response).unwrap(), 1);
    let block = Block::decode(&buf).unwrap();
    assert_eq!(block.state, State::Done);
    assert_eq!((block.request_seq, block.done_seq), (1, 1));
    assert_eq!(block.response, Some(response));
    assert_eq!(block.request, Some(req));
}

#[test]
fn consecutive_rounds_increment_sequence_and_clear_response() {
    let mut buf = [0u8; SHM_SIZE];
    host_init(&mut buf, HOST_PID);
    for expected in 1..=5u64 {
        let seq = host_begin(
            &mut buf,
            &request(Command::SalvageAll {
                rarity: Rarity::Common,
            }),
        )
        .unwrap();
        assert_eq!(seq, expected);
        // 新请求开始时旧响应已清空。
        assert!(Block::decode(&buf).unwrap().response.is_none());
        component_claim(&mut buf).unwrap();
        component_respond(&mut buf, &Response::with_outcome(Outcome::NoOp)).unwrap();
    }
}

#[test]
fn duplicate_delivery_is_not_executed_twice() {
    let mut buf = requested(Command::SellAll);
    component_claim(&mut buf).unwrap();
    component_respond(&mut buf, &Response::with_outcome(Outcome::Ok)).unwrap();
    let after = *buf;
    // 同一条消息再次到达：组件再领取一次只会得到 AlreadyDone，缓冲区不变。
    assert_eq!(
        component_claim(&mut buf),
        Err(ProtoError::AlreadyDone {
            request_seq: 1,
            done_seq: 1
        })
    );
    assert_eq!(*buf, after);
}

#[test]
fn claim_while_executing_is_rejected() {
    let mut buf = requested(Command::SellAll);
    component_claim(&mut buf).unwrap();
    assert_eq!(
        component_claim(&mut buf),
        Err(ProtoError::InvalidTransition {
            from: State::Executing,
            action: "领取请求"
        })
    );
}

#[test]
fn cancelled_request_cannot_be_claimed() {
    let mut buf = requested(Command::SellAll);
    assert_eq!(host_cancel(&mut buf).unwrap(), 1);
    let after = *buf;
    assert_eq!(
        component_claim(&mut buf),
        Err(ProtoError::Cancelled { seq: 1 })
    );
    assert_eq!(*buf, after);
    assert_eq!(Block::decode(&buf).unwrap().state, State::Cancelled);
}

#[test]
fn cannot_cancel_after_claim_or_when_idle() {
    let mut buf = requested(Command::DepositAll);
    component_claim(&mut buf).unwrap();
    assert_eq!(
        host_cancel(&mut buf),
        Err(ProtoError::InvalidTransition {
            from: State::Executing,
            action: "撤销请求"
        })
    );
    let mut idle = [0u8; SHM_SIZE];
    host_init(&mut idle, HOST_PID);
    assert!(matches!(
        host_cancel(&mut idle),
        Err(ProtoError::InvalidTransition {
            from: State::Idle,
            ..
        })
    ));
}

#[test]
fn new_request_after_cancel_uses_next_sequence() {
    let mut buf = requested(Command::SellAll);
    host_cancel(&mut buf).unwrap();
    let seq = host_begin(&mut buf, &request(Command::Probe)).unwrap();
    assert_eq!(seq, 2);
    let block = Block::decode(&buf).unwrap();
    assert_eq!((block.request_seq, block.done_seq), (2, 0));
    let claimed = component_claim(&mut buf).unwrap();
    assert_eq!(claimed.seq, 2);
    assert_eq!(claimed.request.command, Command::Probe);
}

#[test]
fn cannot_begin_while_request_outstanding() {
    let mut buf = requested(Command::Probe);
    let before = *buf;
    assert_eq!(
        host_begin(&mut buf, &request(Command::SellAll)),
        Err(ProtoError::InvalidTransition {
            from: State::Requested,
            action: "开始请求"
        })
    );
    assert_eq!(*buf, before);
    component_claim(&mut buf).unwrap();
    assert!(matches!(
        host_begin(&mut buf, &request(Command::SellAll)),
        Err(ProtoError::InvalidTransition {
            from: State::Executing,
            ..
        })
    ));
}

#[test]
fn respond_requires_executing() {
    let mut buf = requested(Command::Probe);
    assert_eq!(
        component_respond(&mut buf, &Response::with_outcome(Outcome::Ok)),
        Err(ProtoError::InvalidTransition {
            from: State::Requested,
            action: "写响应"
        })
    );
    component_claim(&mut buf).unwrap();
    component_respond(
        &mut buf,
        &Response::with_outcome(Outcome::Refused(RefusedReason::NotArmed)),
    )
    .unwrap();
    assert!(matches!(
        component_respond(&mut buf, &Response::with_outcome(Outcome::Ok)),
        Err(ProtoError::InvalidTransition {
            from: State::Done,
            ..
        })
    ));
}

#[test]
fn out_of_order_sequence_is_not_executed() {
    // 宿主写出的 request_seq 不大于 done_seq（乱序或回退）：组件不得执行。
    let mut buf = requested(Command::Probe);
    component_claim(&mut buf).unwrap();
    component_respond(&mut buf, &Response::with_outcome(Outcome::Ok)).unwrap();
    host_begin(&mut buf, &request(Command::SellAll)).unwrap();
    put_u64(&mut buf, OFF_REQUEST_SEQ, 1);
    assert_eq!(
        component_claim(&mut buf),
        Err(ProtoError::AlreadyDone {
            request_seq: 1,
            done_seq: 1
        })
    );
    put_u64(&mut buf, OFF_DONE_SEQ, 7);
    assert!(matches!(
        component_claim(&mut buf),
        Err(ProtoError::AlreadyDone { .. })
    ));
}

#[test]
fn sequence_gap_ahead_is_accepted() {
    let mut buf = requested(Command::Probe);
    put_u64(&mut buf, OFF_REQUEST_SEQ, 40);
    let claimed = component_claim(&mut buf).unwrap();
    assert_eq!(claimed.seq, 40);
    component_respond(&mut buf, &Response::with_outcome(Outcome::Ok)).unwrap();
    assert_eq!(Block::decode(&buf).unwrap().done_seq, 40);
}

#[test]
fn inconsistent_sequences_fail_decoding() {
    // 完成状态但 done_seq 与 request_seq 不等。
    let mut buf = requested(Command::Probe);
    component_claim(&mut buf).unwrap();
    component_respond(&mut buf, &Response::with_outcome(Outcome::Ok)).unwrap();
    put_u64(&mut buf, OFF_DONE_SEQ, 0);
    assert!(matches!(
        Block::decode(&buf),
        Err(ProtoError::SeqOrder {
            state: State::Done,
            ..
        })
    ));
    // 执行中但 request_seq 不大于 done_seq。
    let mut buf = requested(Command::Probe);
    component_claim(&mut buf).unwrap();
    put_u64(&mut buf, OFF_DONE_SEQ, 1);
    assert!(matches!(
        Block::decode(&buf),
        Err(ProtoError::SeqOrder {
            state: State::Executing,
            ..
        })
    ));
    // 空闲但序号非零。
    let mut idle = [0u8; SHM_SIZE];
    host_init(&mut idle, HOST_PID);
    put_u64(&mut idle, OFF_REQUEST_SEQ, 3);
    assert!(matches!(
        Block::decode(&idle),
        Err(ProtoError::SeqOrder {
            state: State::Idle,
            ..
        })
    ));
}

#[test]
fn sequence_never_wraps() {
    let mut buf = requested(Command::Probe);
    put_u64(&mut buf, OFF_REQUEST_SEQ, u64::MAX - 1);
    component_claim(&mut buf).unwrap();
    component_respond(&mut buf, &Response::with_outcome(Outcome::Ok)).unwrap();
    assert_eq!(
        host_begin(&mut buf, &request(Command::Probe)).unwrap(),
        u64::MAX
    );
    component_claim(&mut buf).unwrap();
    component_respond(&mut buf, &Response::with_outcome(Outcome::Ok)).unwrap();
    let before = *buf;
    assert_eq!(
        host_begin(&mut buf, &request(Command::Probe)),
        Err(ProtoError::SeqExhausted)
    );
    assert_eq!(*buf, before);
}

#[test]
fn failed_begin_leaves_buffer_unchanged() {
    let mut buf = [0u8; SHM_SIZE];
    host_init(&mut buf, HOST_PID);
    let before = buf;
    let mut req = request(Command::Arm(common::arm_payload()));
    req.adapter_digest = [7; 32];
    assert_eq!(
        host_begin(&mut buf, &req),
        Err(ProtoError::AdapterDigestMismatch)
    );
    assert_eq!(buf, before);
}

#[test]
fn transitions_reject_corrupt_buffers() {
    let mut buf = [0u8; SHM_SIZE];
    assert_eq!(
        host_begin(&mut buf, &request(Command::Probe)),
        Err(ProtoError::BadMagic)
    );
    assert_eq!(component_claim(&mut buf), Err(ProtoError::BadMagic));
    assert_eq!(host_cancel(&mut buf), Err(ProtoError::BadMagic));
    assert_eq!(
        component_respond(&mut buf, &Response::with_outcome(Outcome::Ok)),
        Err(ProtoError::BadMagic)
    );
}
