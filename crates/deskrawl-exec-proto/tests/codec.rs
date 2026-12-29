//! 共享内存布局的编解码：往返、魔数、版本、保留区、种类、参数、状态组合、响应与载荷。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{HOST_PID, all_commands, arm_payload, put_u32, put_u64, request, requested};
use deskrawl_exec_proto::layout::*;
use deskrawl_exec_proto::{
    ActionsError, Block, Command, ComponentVersion, FailureReason, MoveDirection, Outcome,
    ProtoError, Rarity, RefusedReason, Request, Response, SHM_SIZE, State, adapter_digest,
    component_claim, component_respond, host_init,
};

fn done_with(response: &Response) -> Box<ShmBuf> {
    let mut buf = requested(Command::Probe);
    component_claim(&mut buf).unwrap();
    component_respond(&mut buf, response).unwrap();
    buf
}

fn full_response() -> Response {
    Response {
        outcome: Outcome::Ok,
        returned_a: 17,
        returned_b: -3,
        main_thread_ok: true,
        armed: true,
        managed_armed: true,
        m14_armed: true,
        m16_armed: true,
        result: Some("{\"fixture\":true}".to_owned()),
        callback_thread_id: 0x1111,
        window_thread_id: 0x2222,
        elapsed_us: 345,
        component_version: ComponentVersion {
            major: 1,
            minor: 2,
            patch: 3,
        },
        before_signature: 0xAAAA_BBBB_CCCC_DDDD,
        after_signature: 0x1234_5678_9ABC_DEF0,
        exception: Some("虚构异常：Fixture.Boom".to_owned()),
    }
}

#[test]
fn layout_offsets_match_spec_table() {
    // 布局常量是权威定义；这里逐项固定第 3.2 节表格中的偏移，防止被误改。
    let table = [
        (OFF_MAGIC, 0),
        (OFF_VERSION, 8),
        (OFF_HOST_PID, 12),
        (OFF_REQUEST_SEQ, 16),
        (OFF_DONE_SEQ, 24),
        (OFF_STATE, 32),
        (OFF_KIND, 36),
        (OFF_ARG, 40),
        (OFF_RESERVED_44, 44),
        (OFF_ADAPTER_DIGEST, 48),
        (OFF_EXPECTED_SIGNATURE, 80),
        (OFF_DEADLINE_MS, 88),
        (OFF_MOVE_DIR, 96),
        (OFF_MOVE_FROM, 100),
        (OFF_MOVE_TO, 104),
        (OFF_MOVE_COUNT, 108),
        (OFF_PARAM_0, 96),
        (OFF_PARAM_1, 100),
        (OFF_PARAM_2, 104),
        (OFF_PARAM_3, 108),
        (OFF_MAP_ID_LEN, 112),
        (OFF_MAP_ID, 116),
        (OFF_RESERVED_180, 180),
        (OFF_OUTCOME, 256),
        (OFF_REASON, 260),
        (OFF_RETURNED_A, 264),
        (OFF_RETURNED_B, 268),
        (OFF_FLAGS, 272),
        (OFF_CALLBACK_TID, 276),
        (OFF_WINDOW_TID, 280),
        (OFF_ELAPSED_US, 284),
        (OFF_COMPONENT_VERSION, 288),
        (OFF_EXCEPTION_LEN, 292),
        (OFF_BEFORE_SIGNATURE, 296),
        (OFF_AFTER_SIGNATURE, 304),
        (OFF_EXCEPTION_TEXT, 312),
        (OFF_RESERVED_568, 568),
        (OFF_PAYLOAD, 1024),
    ];
    for (actual, expected) in table {
        assert_eq!(actual, expected);
    }
    assert_eq!(SHM_SIZE, 65536);
    assert_eq!(LEN_RESERVED_180, 76);
    assert_eq!(MAP_ID_CAPACITY, 64);
    assert_eq!(LEN_MOVE_FIELDS, 16);
    assert_eq!(LEN_RESERVED_568, 456);
    assert_eq!(PAYLOAD_CAPACITY, 48128);
    assert_eq!(PAYLOAD_MAX_JSON, 48124);
    assert_eq!(RESULT_CAPACITY, 16384);
    assert_eq!(RESULT_MAX_JSON, 16380);
    assert_eq!(OFF_RESULT_LEN, 49152);
    assert_eq!(OFF_RESULT_TEXT, 49156);
    assert_eq!(EXCEPTION_MAX_UNITS, 128);
    assert_eq!(&MAGIC, b"DKEXEC02");
    assert_eq!(PROTOCOL_VERSION, 4);
}

#[test]
fn init_block_decodes_as_idle() {
    let mut buf = [0xAAu8; SHM_SIZE];
    host_init(&mut buf, HOST_PID);
    let block = Block::decode(&buf).unwrap();
    assert_eq!(block.state, State::Idle);
    assert_eq!(block.host_pid, HOST_PID);
    assert_eq!((block.request_seq, block.done_seq), (0, 0));
    assert!(block.request.is_none() && block.response.is_none());
    assert_eq!(Request::decode(&buf), Err(ProtoError::NoRequest));
    assert_eq!(Response::decode(&buf), Err(ProtoError::NoResponse));
}

#[test]
fn every_command_round_trips() {
    for command in all_commands() {
        let req = request(command.clone());
        let buf = requested(command);
        assert_eq!(Request::decode(&buf).unwrap(), req);
    }
}

#[test]
fn arm_round_trips_with_payload_in_payload_area() {
    let buf = requested(Command::Arm(arm_payload()));
    let len = u32::from_le_bytes(buf[OFF_PAYLOAD..OFF_PAYLOAD + 4].try_into().unwrap()) as usize;
    assert!(len > 0 && len <= PAYLOAD_MAX_JSON);
    assert_eq!(buf[OFF_PAYLOAD + 4], b'{');
    assert_eq!(buf[OFF_KIND], 1);
    match Request::decode(&buf).unwrap().command {
        Command::Arm(p) => assert_eq!(p, arm_payload()),
        other => panic!("应为 Arm：{other:?}"),
    }
}

#[test]
fn salvage_writes_rarity_into_arg() {
    for rarity in Rarity::ALL {
        let buf = requested(Command::SalvageAll { rarity });
        assert_eq!(buf[OFF_KIND], 3);
        assert_eq!(u32::from(buf[OFF_ARG]), rarity.value());
    }
}

#[test]
fn non_arm_commands_leave_payload_zero() {
    for command in all_commands()
        .into_iter()
        .filter(|c| !matches!(c, Command::Arm(_) | Command::ArmManaged(_)))
    {
        let buf = requested(command);
        assert!(buf[OFF_PAYLOAD..].iter().all(|&b| b == 0));
    }
}

#[test]
fn every_outcome_round_trips() {
    let mut outcomes = vec![
        Outcome::Ok,
        Outcome::NoOp,
        Outcome::NotStarted,
        Outcome::Unknown,
        Outcome::Failed(FailureReason::ManagedException),
        Outcome::Failed(FailureReason::Internal),
        Outcome::Failed(FailureReason::NativeRejected),
        Outcome::Failed(FailureReason::PartialEquip),
    ];
    for code in 1..=17 {
        outcomes.push(Outcome::Refused(RefusedReason::from_code(code).unwrap()));
    }
    for outcome in outcomes {
        let response = Response::with_outcome(outcome);
        let buf = done_with(&response);
        assert_eq!(Response::decode(&buf).unwrap(), response);
        assert_eq!(read(&buf, OFF_OUTCOME), outcome.code());
        assert_eq!(read(&buf, OFF_REASON), outcome.reason_code());
    }
}

fn read(buf: &ShmBuf, off: usize) -> u32 {
    u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
}

#[test]
fn full_response_round_trips() {
    let response = full_response();
    let buf = done_with(&response);
    assert_eq!(Response::decode(&buf).unwrap(), response);
    assert_eq!(read(&buf, OFF_COMPONENT_VERSION), (1 << 16) | (2 << 8) | 3);
    assert_eq!(read(&buf, OFF_FLAGS), 0b111_1111);
}

#[test]
fn component_version_packing() {
    for v in [0u32, 1, 0x0001_0203, 0xFFFF_FFFF, 0x00AB_CDEF] {
        assert_eq!(ComponentVersion::from_u32(v).to_u32(), v);
    }
}

#[test]
fn exception_text_of_zero_units() {
    let mut response = Response::with_outcome(Outcome::Failed(FailureReason::ManagedException));
    response.exception = Some(String::new());
    let buf = done_with(&response);
    assert_eq!(read(&buf, OFF_EXCEPTION_LEN), 0);
    assert_eq!(
        read(&buf, OFF_FLAGS) & FLAG_EXCEPTION_PRESENT,
        FLAG_EXCEPTION_PRESENT
    );
    assert_eq!(Response::decode(&buf).unwrap(), response);
    // 没有异常与“空异常文本”是两种不同的编码。
    let none = done_with(&Response::with_outcome(Outcome::Ok));
    assert_eq!(Response::decode(&none).unwrap().exception, None);
}

#[test]
fn exception_text_of_exactly_128_units() {
    let text: String = "异".repeat(128);
    let mut response = Response::with_outcome(Outcome::Failed(FailureReason::ManagedException));
    response.exception = Some(text.clone());
    let buf = done_with(&response);
    assert_eq!(read(&buf, OFF_EXCEPTION_LEN), 128);
    assert_eq!(Response::decode(&buf).unwrap().exception, Some(text));
}

#[test]
fn exception_text_over_128_units_is_truncated() {
    let text: String = "x".repeat(300);
    let mut response = Response::with_outcome(Outcome::Failed(FailureReason::ManagedException));
    response.exception = Some(text);
    let buf = done_with(&response);
    assert_eq!(read(&buf, OFF_EXCEPTION_LEN), 128);
    assert_eq!(
        Response::decode(&buf).unwrap().exception,
        Some("x".repeat(128))
    );
}

#[test]
fn truncation_never_splits_a_surrogate_pair() {
    // 127 个单元之后是一个需要两个单元的字符，放不下就整体舍弃。
    let text = format!("{}{}", "a".repeat(127), '\u{1F600}');
    let mut response = Response::with_outcome(Outcome::Failed(FailureReason::Internal));
    response.exception = Some(text);
    let buf = done_with(&response);
    assert_eq!(read(&buf, OFF_EXCEPTION_LEN), 127);
    assert_eq!(
        Response::decode(&buf).unwrap().exception,
        Some("a".repeat(127))
    );
}

#[test]
fn bad_magic_is_rejected() {
    let mut buf = requested(Command::Probe);
    buf[0] = b'X';
    assert_eq!(Block::decode(&buf), Err(ProtoError::BadMagic));
}

#[test]
fn unsupported_version_is_rejected() {
    let mut buf = requested(Command::Probe);
    put_u32(&mut buf, OFF_VERSION, 1);
    assert_eq!(Block::decode(&buf), Err(ProtoError::UnsupportedVersion(1)));
    put_u32(&mut buf, OFF_VERSION, 3);
    assert_eq!(Block::decode(&buf), Err(ProtoError::UnsupportedVersion(3)));
    put_u32(&mut buf, OFF_VERSION, 2);
    assert_eq!(Block::decode(&buf), Err(ProtoError::UnsupportedVersion(2)));
}

#[test]
fn every_reserved_byte_must_be_zero() {
    let header = (OFF_RESERVED_44..OFF_RESERVED_44 + 4)
        .chain(OFF_RESERVED_180..OFF_RESERVED_180 + LEN_RESERVED_180);
    for off in header {
        let mut buf = requested(Command::Probe);
        buf[off] = 1;
        assert_eq!(
            Block::decode(&buf),
            Err(ProtoError::NonZeroReserved { offset: off })
        );
    }
    // 非搬运命令的通用参数区也必须为 0（报告 InvalidParam）。
    for off in OFF_PARAM_0..OFF_PARAM_0 + LEN_PARAM_WORDS {
        let mut buf = requested(Command::Probe);
        buf[off] = 1;
        assert!(matches!(
            Block::decode(&buf),
            Err(ProtoError::InvalidParam { .. })
        ));
    }
    for off in OFF_RESERVED_568..OFF_RESERVED_568 + LEN_RESERVED_568 {
        let mut buf = done_with(&Response::with_outcome(Outcome::Ok));
        buf[off] = 1;
        assert_eq!(
            Block::decode(&buf),
            Err(ProtoError::NonZeroReserved { offset: off })
        );
    }
}

#[test]
fn unknown_kind_is_rejected() {
    for kind in [32u32, 255, u32::MAX] {
        let mut buf = requested(Command::Probe);
        put_u32(&mut buf, OFF_KIND, kind);
        assert_eq!(Block::decode(&buf), Err(ProtoError::UnknownKind(kind)));
    }
}

#[test]
fn invalid_arg_is_rejected() {
    let mut buf = requested(Command::SalvageAll {
        rarity: Rarity::Epic,
    });
    put_u32(&mut buf, OFF_ARG, 4);
    assert_eq!(
        Block::decode(&buf),
        Err(ProtoError::InvalidArg { kind: 3, arg: 4 })
    );
    for (command, kind) in [
        (Command::Probe, 2),
        (Command::SellAll, 4),
        (Command::DepositAll, 5),
        (Command::Unload, 6),
    ] {
        let mut buf = requested(command);
        put_u32(&mut buf, OFF_ARG, 1);
        assert_eq!(
            Block::decode(&buf),
            Err(ProtoError::InvalidArg { kind, arg: 1 })
        );
    }
    // 搬运命令的方向编码只接受 1–3。
    for arg in [0u32, 4, u32::MAX] {
        let mut buf = requested(Command::MoveSlot {
            direction: MoveDirection::InventoryToStorage,
            from: 1,
            to: 2,
            count: 3,
        });
        put_u32(&mut buf, OFF_ARG, arg);
        assert_eq!(
            Block::decode(&buf),
            Err(ProtoError::InvalidArg { kind: 7, arg })
        );
    }
}

#[test]
fn move_slot_fields_round_trip_and_zero_count_is_rejected() {
    for direction in MoveDirection::ALL {
        let command = Command::MoveSlot {
            direction,
            from: 0x1234_5678,
            to: 0x9ABC_DEF0,
            count: 0x00FF_00FF,
        };
        let buf = requested(command.clone());
        assert_eq!(
            u32::from_le_bytes(buf[OFF_KIND..OFF_KIND + 4].try_into().unwrap()),
            7
        );
        assert_eq!(
            u32::from_le_bytes(buf[OFF_ARG..OFF_ARG + 4].try_into().unwrap()),
            direction.code()
        );
        assert_eq!(
            u32::from_le_bytes(buf[OFF_MOVE_FROM..OFF_MOVE_FROM + 4].try_into().unwrap()),
            0x1234_5678
        );
        assert_eq!(
            u32::from_le_bytes(buf[OFF_MOVE_TO..OFF_MOVE_TO + 4].try_into().unwrap()),
            0x9ABC_DEF0
        );
        assert_eq!(
            u32::from_le_bytes(buf[OFF_MOVE_COUNT..OFF_MOVE_COUNT + 4].try_into().unwrap()),
            0x00FF_00FF
        );
        let block = Block::decode(&buf).unwrap();
        assert_eq!(block.request.unwrap().command, command);
    }
    let mut zero_buf = [0u8; SHM_SIZE];
    host_init(&mut zero_buf, HOST_PID);
    let zero_req = Request {
        command: Command::MoveSlot {
            direction: MoveDirection::StorageToInventory,
            from: 1,
            to: 2,
            count: 0,
        },
        adapter_digest: [0u8; 32],
        expected_signature: 0,
        deadline_ms: 1000,
    };
    assert_eq!(
        deskrawl_exec_proto::host_begin(&mut zero_buf, &zero_req),
        Err(ProtoError::InvalidMoveValue {
            field: "count",
            value: 0
        })
    );
    // 编码被拒绝时缓冲区仍处于合法空闲态，不会被卡死。
    assert!(Block::decode(&zero_buf).is_ok());

    let mut tampered = requested(Command::MoveSlot {
        direction: MoveDirection::StorageToInventory,
        from: 1,
        to: 2,
        count: 1,
    });
    put_u32(&mut tampered, OFF_MOVE_COUNT, 0);
    assert_eq!(
        Block::decode(&tampered),
        Err(ProtoError::InvalidMoveValue {
            field: "count",
            value: 0
        })
    );
}

#[test]
fn invalid_state_kind_combinations() {
    // 非空闲状态但没有命令。
    let mut buf = requested(Command::Probe);
    put_u32(&mut buf, OFF_KIND, 0);
    assert_eq!(
        Block::decode(&buf),
        Err(ProtoError::InvalidState { state: 1, kind: 0 })
    );
    // 空闲状态却有命令。
    let mut idle = [0u8; SHM_SIZE];
    host_init(&mut idle, HOST_PID);
    put_u32(&mut idle, OFF_KIND, 2);
    assert_eq!(
        Block::decode(&idle),
        Err(ProtoError::InvalidState { state: 0, kind: 2 })
    );
}

#[test]
fn unknown_state_value_is_rejected() {
    let mut buf = requested(Command::Probe);
    put_u32(&mut buf, OFF_STATE, 5);
    assert_eq!(Block::decode(&buf), Err(ProtoError::UnknownState(5)));
}

#[test]
fn idle_request_area_must_be_empty() {
    let mut idle = [0u8; SHM_SIZE];
    host_init(&mut idle, HOST_PID);
    idle[OFF_ADAPTER_DIGEST] = 1;
    assert_eq!(
        Block::decode(&idle),
        Err(ProtoError::IdleNotEmpty {
            offset: OFF_ADAPTER_DIGEST
        })
    );
}

#[test]
fn response_area_must_be_zero_until_done() {
    let mut buf = requested(Command::Probe);
    buf[OFF_ELAPSED_US] = 9;
    assert_eq!(
        Block::decode(&buf),
        Err(ProtoError::UnexpectedResponse {
            state: State::Requested,
            offset: OFF_ELAPSED_US
        })
    );
}

#[test]
fn unknown_outcome_and_bad_reasons_are_rejected() {
    let base = done_with(&Response::with_outcome(Outcome::Ok));
    let mut buf = base.clone();
    put_u32(&mut buf, OFF_OUTCOME, 6);
    assert_eq!(Block::decode(&buf), Err(ProtoError::UnknownOutcome(6)));
    for (outcome, reason) in [
        (0, 1),
        (1, 3),
        (2, 1),
        (4, 9),
        (5, 0),
        (5, 18),
        (3, 0),
        (3, 5),
    ] {
        let mut buf = base.clone();
        put_u32(&mut buf, OFF_OUTCOME, outcome);
        put_u32(&mut buf, OFF_REASON, reason);
        assert_eq!(
            Block::decode(&buf),
            Err(ProtoError::InvalidReason { outcome, reason })
        );
    }
}

#[test]
fn unknown_flag_bits_are_rejected() {
    let mut buf = done_with(&Response::with_outcome(Outcome::Ok));
    put_u32(&mut buf, OFF_FLAGS, 1 << 7);
    assert_eq!(Block::decode(&buf), Err(ProtoError::UnknownFlags(128)));
}

#[test]
fn exception_area_consistency() {
    let with_text = done_with(&full_response());
    // 长度超过 128。
    let mut buf = with_text.clone();
    put_u32(&mut buf, OFF_EXCEPTION_LEN, 129);
    assert_eq!(Block::decode(&buf), Err(ProtoError::ExceptionTooLong(129)));
    // 清除标志但保留文本。
    let mut buf = with_text.clone();
    put_u32(&mut buf, OFF_FLAGS, FLAG_MAIN_THREAD_OK | FLAG_ARMED);
    assert_eq!(Block::decode(&buf), Err(ProtoError::ExceptionMismatch));
    // 长度之后还有非零单元。
    let mut buf = with_text.clone();
    buf[OFF_EXCEPTION_TEXT + 2 * 127] = b'z';
    assert_eq!(Block::decode(&buf), Err(ProtoError::ExceptionMismatch));
    // 孤立的高代理项。
    let mut buf = with_text;
    put_u32(&mut buf, OFF_EXCEPTION_LEN, 1);
    buf[OFF_EXCEPTION_TEXT..OFF_EXCEPTION_TEXT + 256].fill(0);
    buf[OFF_EXCEPTION_TEXT..OFF_EXCEPTION_TEXT + 2].copy_from_slice(&0xD800u16.to_le_bytes());
    assert_eq!(Block::decode(&buf), Err(ProtoError::InvalidExceptionText));
}

#[test]
fn oversized_arm_payload_is_rejected_on_encode() {
    let mut payload = common::managed_arm_payload();
    let long = "N".repeat(256);
    for e in &mut payload.managed.methods {
        e.class.image = long.clone();
        e.class.namespace = long.clone();
        if let Some(r) = &mut e.receiver {
            r.class.image = long.clone();
            r.class.namespace = long.clone();
        }
    }
    for s in &mut payload.managed.singletons {
        s.class.image = long.clone();
        s.class.namespace = long.clone();
    }
    for f in &mut payload.managed.fields {
        f.class.image = long.clone();
        f.class.namespace = long.clone();
        f.value_type = long.clone();
    }
    // 所有字符串仍 <= 256 且签名合法，只触发载荷字节数超限。
    payload.validate().unwrap();
    let req = request(Command::ArmManaged(payload));
    let mut buf = [0u8; SHM_SIZE];
    host_init(&mut buf, HOST_PID);
    let before = buf;
    match req.encode(&mut buf) {
        Err(ProtoError::PayloadTooLarge { len, max }) => {
            assert!(len > max);
            assert_eq!(max, PAYLOAD_MAX_JSON);
        }
        other => panic!("应为 PayloadTooLarge：{other:?}"),
    }
    assert_eq!(buf, before, "出错时缓冲区不变");
}

#[test]
fn declared_payload_length_is_bounded() {
    let mut buf = requested(Command::Arm(arm_payload()));
    put_u32(&mut buf, OFF_PAYLOAD, (PAYLOAD_MAX_JSON + 1) as u32);
    assert_eq!(
        Block::decode(&buf),
        Err(ProtoError::PayloadTooLarge {
            len: PAYLOAD_MAX_JSON + 1,
            max: PAYLOAD_MAX_JSON
        })
    );
    put_u32(&mut buf, OFF_PAYLOAD, u32::MAX);
    assert!(matches!(
        Block::decode(&buf),
        Err(ProtoError::PayloadTooLarge { .. })
    ));
}

#[test]
fn payload_bytes_after_json_must_be_zero() {
    let mut buf = requested(Command::Arm(arm_payload()));
    buf[OFF_RESULT_LEN - 1] = 1;
    assert_eq!(
        Block::decode(&buf),
        Err(ProtoError::NonZeroPayload {
            offset: OFF_RESULT_LEN - 1
        })
    );
    let mut result_dirty = requested(Command::Probe);
    result_dirty[OFF_RESULT_LEN + 10] = 1;
    assert_eq!(
        Block::decode(&result_dirty),
        Err(ProtoError::UnexpectedResponse {
            state: State::Requested,
            offset: OFF_RESULT_LEN + 10
        })
    );
    let mut probe = requested(Command::Probe);
    probe[OFF_PAYLOAD + 10] = 1;
    assert_eq!(
        Block::decode(&probe),
        Err(ProtoError::NonZeroPayload {
            offset: OFF_PAYLOAD + 10
        })
    );
}

#[test]
fn arm_payload_must_match_adapter_digest() {
    let mut req = request(Command::Arm(arm_payload()));
    req.adapter_digest = adapter_digest("other-adapter");
    let mut buf = [0u8; SHM_SIZE];
    host_init(&mut buf, HOST_PID);
    assert_eq!(req.encode(&mut buf), Err(ProtoError::AdapterDigestMismatch));

    let mut buf = requested(Command::Arm(arm_payload()));
    buf[OFF_ADAPTER_DIGEST] ^= 0xFF;
    assert_eq!(Block::decode(&buf), Err(ProtoError::AdapterDigestMismatch));
}

#[test]
fn arm_payload_with_invalid_entries_is_rejected_in_decode() {
    let mut buf = requested(Command::Arm(arm_payload()));
    let len = read(&buf, OFF_PAYLOAD) as usize;
    let json = String::from_utf8(buf[OFF_PAYLOAD + 4..OFF_PAYLOAD + 4 + len].to_vec()).unwrap();
    // 等长替换，长度前缀不变：把分解条目的品质值 3 改成越界的 9。
    let tampered = json.replacen("[0,1,2,3]", "[0,1,2,9]", 1);
    assert_eq!(tampered.len(), json.len());
    buf[OFF_PAYLOAD + 4..OFF_PAYLOAD + 4 + len].copy_from_slice(tampered.as_bytes());
    match Block::decode(&buf) {
        Err(ProtoError::Actions(ActionsError::Field { field, .. })) => assert_eq!(field, "args"),
        other => panic!("应为 args 错误：{other:?}"),
    }
}

#[test]
fn request_expiry_helper() {
    let req = request(Command::Probe);
    assert!(!req.is_expired(req.deadline_ms));
    assert!(req.is_expired(req.deadline_ms + 1));
}

#[test]
fn signature_and_deadline_fields_are_little_endian() {
    let buf = requested(Command::Probe);
    assert_eq!(
        &buf[OFF_EXPECTED_SIGNATURE..OFF_EXPECTED_SIGNATURE + 8],
        &0x0102_0304_0506_0708u64.to_le_bytes()
    );
    assert_eq!(buf[OFF_EXPECTED_SIGNATURE], 0x08);
    let mut copy = buf.clone();
    put_u64(&mut copy, OFF_DEADLINE_MS, 5);
    assert_eq!(Request::decode(&copy).unwrap().deadline_ms, 5);
}

#[test]
fn host_begin_at_advances_seq_from_idle_and_rejects_non_monotonic() {
    let mut buf = [0u8; SHM_SIZE];
    host_init(&mut buf, HOST_PID);
    let req = request(Command::Probe);

    // 序号 0 不合法。
    assert_eq!(
        deskrawl_exec_proto::host_begin_at(&mut buf, &req, 0),
        Err(ProtoError::SeqOrder {
            state: State::Idle,
            request_seq: 0,
            done_seq: 0,
        })
    );

    // 从 Idle 直接跳到 17，后续领取、响应与 host_begin 均严格合法。
    assert_eq!(
        deskrawl_exec_proto::host_begin_at(&mut buf, &req, 17),
        Ok(17)
    );
    let claimed = component_claim(&mut buf).unwrap();
    assert_eq!(claimed.seq, 17);
    let resp = Response::with_outcome(Outcome::Ok);
    component_respond(&mut buf, &resp).unwrap();

    // 不允许回退或重复序号。
    assert_eq!(
        deskrawl_exec_proto::host_begin_at(&mut buf, &req, 17),
        Err(ProtoError::SeqOrder {
            state: State::Done,
            request_seq: 17,
            done_seq: 17,
        })
    );

    // 后续正常 host_begin 递增到 18。
    assert_eq!(deskrawl_exec_proto::host_begin(&mut buf, &req), Ok(18));
    assert_eq!(component_claim(&mut buf).unwrap().seq, 18);
}

#[test]
fn m16_commands_roundtrip_and_validate() {
    use deskrawl_exec_proto::{M16IngredientSpec, M16QueryKind};

    let cmds = vec![
        Command::M16Query {
            kind: M16QueryKind::CraftRecipes,
            offset: 4,
            limit: 32,
        },
        Command::M16Query {
            kind: M16QueryKind::AbilityBook,
            offset: 0,
            limit: 1,
        },
        Command::M16CraftRecipe {
            output_asset: "GemRuby2".to_owned(),
            ingredients: vec![M16IngredientSpec {
                asset: "GemRuby1".to_owned(),
                amount: 10,
            }],
            gold_cost: 300,
            count: 1,
        },
        Command::M16EquipSkill {
            slot: 2,
            ability_key: "Flame Strike".to_owned(),
            player_level: 10,
        },
    ];
    for c in cmds {
        let mut buf = [0u8; SHM_SIZE];
        host_init(&mut buf, HOST_PID);
        let req = request(c);
        deskrawl_exec_proto::host_begin(&mut buf, &req).unwrap();
        let block = Block::decode(&buf).unwrap();
        assert_eq!(block.request.unwrap().command, req.command);
    }

    // 非法参数：limit=0、slot=4、空 ingredients、level 越界。
    let bad = [
        Command::M16Query {
            kind: M16QueryKind::CraftRecipes,
            offset: 0,
            limit: 0,
        },
        Command::M16EquipSkill {
            slot: 4,
            ability_key: "Valiant Strike".to_owned(),
            player_level: 10,
        },
        Command::M16CraftRecipe {
            output_asset: "GemRuby2".to_owned(),
            ingredients: Vec::new(),
            gold_cost: 300,
            count: 1,
        },
        Command::M16EquipSkill {
            slot: 0,
            ability_key: "Valiant Strike".to_owned(),
            player_level: 0,
        },
    ];
    assert!(bad.iter().all(|c| c.validate_params().is_err()));

    // 合法编码后篡改字节再解码，验证解码端同样拒绝非法参数。
    let mut b1 = requested(Command::M16Query {
        kind: M16QueryKind::CraftRecipes,
        offset: 0,
        limit: 8,
    });
    put_u32(&mut b1, OFF_PARAM_1, 0);
    assert!(matches!(
        Block::decode(&b1),
        Err(ProtoError::InvalidParam { field: "limit", .. })
    ));

    let mut b2 = requested(Command::M16EquipSkill {
        slot: 1,
        ability_key: "Valiant Strike".to_owned(),
        player_level: 10,
    });
    // slot 放在 JSON 载荷中：直接篡改载荷里的 slot 数值位置。
    let text = String::from_utf8_lossy(&b2[OFF_PAYLOAD + 4..OFF_PAYLOAD + 60]).into_owned();
    if let Some(pos) = text.find("\"slot\":1") {
        b2[OFF_PAYLOAD + 4 + pos + 7] = b'4';
        assert!(Block::decode(&b2).is_err());
    } else {
        panic!("载荷中未找到 slot 字段: {text}");
    }

    // M16Query 禁止非零保留参数 p2/p3，禁止载荷区非零。
    let mut buf = requested(Command::M16Query {
        kind: M16QueryKind::CraftRecipes,
        offset: 0,
        limit: 8,
    });
    put_u32(&mut buf, OFF_PARAM_2, 1);
    assert!(matches!(
        Block::decode(&buf),
        Err(ProtoError::InvalidParam { field: "p2", .. })
    ));

    // CommandKind 编号连续性：27..=30 映射正确，31 未知。
    for code in 27u32..=30 {
        let k = deskrawl_exec_proto::CommandKind::from_code(code).unwrap();
        assert_eq!(k.code(), code);
    }
    assert!(deskrawl_exec_proto::CommandKind::from_code(32).is_none());
}
