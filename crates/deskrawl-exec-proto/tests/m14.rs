//! 协议 v4 结果区与 M14 白名单/命令编解码测试（虚构数据）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{ADAPTER_ID, HOST_PID};
use deskrawl_exec_proto::layout::*;
use deskrawl_exec_proto::{
    Block, ClassRef, Command, ExecutorEntry, M14Actions, M14ArmPayload, M14Constants, M14MethodKey,
    M14QueryKind, M14SingletonKey, ManagedFieldRead, ManagedMethodMode, ManagedSingleton,
    MethodSig, Outcome, ProtoError, ReceiverRef, Request, Response, State, adapter_digest,
    component_claim, component_respond, host_begin, host_begin_at, host_init, m14_field_specs,
};

fn cls(name: &str) -> ClassRef {
    ClassRef {
        image: "Fixture.Game.dll".to_owned(),
        namespace: String::new(),
        name: name.to_owned(),
    }
}

/// 构造虚构的 M14 测试白名单夹具（19/8/51/3 结构满足离线校验）。
pub fn m14_actions() -> M14Actions {
    let mut singletons = Vec::new();
    for sk in M14SingletonKey::ALL {
        singletons.push(ManagedSingleton {
            key: sk.as_str().to_owned(),
            class: cls(sk.class_name()),
            static_field: format!("inst_{}", sk.as_str()),
        });
    }
    let singletons_for = |cls_name: &str| {
        singletons
            .iter()
            .find(|s| s.class.name == cls_name)
            .map(|s| ReceiverRef {
                class: s.class.clone(),
                static_field: s.static_field.clone(),
            })
            .unwrap()
    };

    let mut methods = Vec::new();
    for (idx, key) in M14MethodKey::ALL.into_iter().enumerate() {
        let class_name = key.expected_class_name().unwrap_or("ItemRegistry");
        let mode = key.mode();
        let params: Vec<String> = match key {
            M14MethodKey::CubeTransmute => vec![
                "System.String[]".to_owned(),
                "System.Action<System.Boolean,CubeResult,System.String>".to_owned(),
            ],
            M14MethodKey::RemoveByUidPred => {
                vec!["System.Func<System.String,System.Boolean>".to_owned()]
            }
            M14MethodKey::AuctionListFetch => {
                vec!["System.Action<System.Boolean,AuctionListResponse,System.String>".to_owned()]
            }
            M14MethodKey::AuctionUpload => vec![
                "System.String".to_owned(),
                "System.String".to_owned(),
                "System.Action<System.Boolean,AuctionActionResponse,AuctionErrorResponse>"
                    .to_owned(),
            ],
            _ => key
                .expected_params()
                .iter()
                .map(|p| (*p).to_owned())
                .collect(),
        };
        let receiver = match mode {
            ManagedMethodMode::Singleton => {
                Some(singletons_for(key.singleton_key().unwrap().class_name()))
            }
            _ => None,
        };
        methods.push(ExecutorEntry {
            key: key.as_str().to_owned(),
            class: cls(class_name),
            method: MethodSig {
                token: 0x0600_1000 + idx as u32,
                is_static: mode == ManagedMethodMode::Static,
                params,
                returns: key.expected_returns().to_owned(),
            },
            rva: 0x1000 + (idx as u32) * 0x100,
            code_sha256_16: "0123456789abcdef0123456789abcdef".to_owned(),
            receiver,
            args: vec![],
        });
    }

    let specs = m14_field_specs();
    let fields = specs
        .iter()
        .enumerate()
        .map(|(i, s)| ManagedFieldRead {
            key: s.key.to_owned(),
            class: cls(s.class_name),
            field_offset: 16 + (i as u32) * 8,
            value_type: s
                .value_type
                .map(str::to_owned)
                .unwrap_or_else(|| "Fixture.EnumType".to_owned()),
            is_static: false,
        })
        .collect();

    let file = ActionsFile {
        m16: None,
        schema: 1,
        executor: common::actions().executor,
        moves: None,
        reads: None,
        managed: None,
        m14: Some(M14Actions {
            methods,
            singletons,
            fields,
            constants: M14Constants {
                game_state_playing: 1,
                game_area_town: 1,
                character_mode_online: 1,
            },
            reads: common::actions().reads.unwrap(),
        }),
    };
    file.validate().expect("M14 夹具合法");
    file.m14.unwrap()
}

use deskrawl_exec_proto::ActionsFile;

fn arm_payload() -> M14ArmPayload {
    M14ArmPayload {
        adapter_id: ADAPTER_ID.to_owned(),
        assembly_size: 123_456_789,
        assembly_mtime_unix: 1_700_000_000,
        m14: m14_actions(),
    }
}

fn all_m14_commands() -> Vec<Command> {
    vec![
        Command::ArmM14(arm_payload()),
        Command::M14Query {
            kind: M14QueryKind::CubeRecipes,
            channel: 0,
        },
        Command::M14Query {
            kind: M14QueryKind::TalentState,
            channel: 0,
        },
        Command::M14Query {
            kind: M14QueryKind::LifeSkillState,
            channel: 0,
        },
        Command::M14Query {
            kind: M14QueryKind::MerchantState,
            channel: 0,
        },
        Command::M14Query {
            kind: M14QueryKind::AuctionListStart,
            channel: 2,
        },
        Command::M14Query {
            kind: M14QueryKind::AsyncPoll,
            channel: 1,
        },
        Command::M14Query {
            kind: M14QueryKind::AsyncClear,
            channel: 3,
        },
        Command::M14Query {
            kind: M14QueryKind::InventoryInstances,
            channel: 0,
        },
        Command::CubeTransmute {
            slots: (0..9).collect(),
            uids: (0..9).map(|i| format!("uid_{i}")).collect(),
        },
        Command::AuctionUploadStart {
            slot_index: 4,
            uid: "uid_A-1".to_owned(),
            instance_id: "inst_001".to_owned(),
        },
        Command::AuctionLocalRemove {
            slot_index: 4,
            uid: "uid_A-1".to_owned(),
        },
        Command::TalentAddPoint {
            key: "talent.key_1".to_owned(),
            max_points_cap: 70,
        },
        Command::LifeSkillLearn {
            key: "skill.key_2".to_owned(),
            max_cost: 50_000,
        },
    ]
}

#[test]
fn m14_commands_round_trip_through_shared_memory() {
    for cmd in all_m14_commands() {
        let digest = match &cmd {
            Command::ArmM14(p) => adapter_digest(&p.adapter_id),
            _ => adapter_digest(ADAPTER_ID),
        };
        let req = Request {
            command: cmd.clone(),
            adapter_digest: digest,
            expected_signature: 42,
            deadline_ms: 999_999,
        };
        let mut buf = Box::new([0u8; SHM_SIZE]);
        host_init(&mut buf, HOST_PID);
        let seq = host_begin(&mut buf, &req).unwrap();
        assert_eq!(seq, 1);
        let claimed = component_claim(&mut buf).unwrap();
        assert_eq!(claimed.request.command, cmd);

        let mut resp = Response::with_outcome(Outcome::Ok);
        resp.m14_armed = true;
        resp.returned_a = 1;
        resp.result = Some("{\"ok\":true,\"items\":[]}".to_owned());
        component_respond(&mut buf, &resp).unwrap();
        let decoded = Block::decode(&buf).unwrap();
        assert_eq!(decoded.state, State::Done);
        assert_eq!(decoded.request.unwrap().command, cmd);
        assert_eq!(decoded.response.unwrap(), resp);
    }
}

#[test]
fn m14_command_param_boundaries_are_enforced() {
    let valid_slots: Vec<u32> = (0..9).collect();
    let valid_uids: Vec<String> = (0..9).map(|i| format!("u{i}")).collect();
    let mut bad = vec![
        Command::CubeTransmute {
            slots: vec![0; 8],
            uids: valid_uids.clone(),
        },
        Command::CubeTransmute {
            slots: vec![1, 1, 2, 3, 4, 5, 6, 7, 8],
            uids: valid_uids.clone(),
        },
        Command::CubeTransmute {
            slots: vec![0, 1, 2, 3, 4, 5, 6, 7, 4096],
            uids: valid_uids.clone(),
        },
        Command::CubeTransmute {
            slots: valid_slots,
            uids: (0..8)
                .map(|i| format!("u{i}"))
                .chain(std::iter::once("bad uid".to_owned()))
                .collect(),
        },
        Command::AuctionUploadStart {
            slot_index: 0,
            uid: "含中文".to_owned(),
            instance_id: "inst".to_owned(),
        },
        Command::AuctionUploadStart {
            slot_index: 4096,
            uid: "u".to_owned(),
            instance_id: "i".to_owned(),
        },
        Command::AuctionLocalRemove {
            slot_index: 0,
            uid: String::new(),
        },
        Command::TalentAddPoint {
            key: "tal".to_owned(),
            max_points_cap: 0,
        },
        Command::TalentAddPoint {
            key: "tal".to_owned(),
            max_points_cap: 71,
        },
        Command::TalentAddPoint {
            key: "bad\nkey".to_owned(),
            max_points_cap: 10,
        },
        Command::LifeSkillLearn {
            key: "ls".to_owned(),
            max_cost: 0,
        },
        Command::LifeSkillLearn {
            key: "ls".to_owned(),
            max_cost: 1_000_000_001,
        },
        Command::M14Query {
            kind: M14QueryKind::CubeRecipes,
            channel: 1,
        },
        Command::M14Query {
            kind: M14QueryKind::InventoryInstances,
            channel: 1,
        },
        Command::M14Query {
            kind: M14QueryKind::AuctionListStart,
            channel: 1,
        },
        Command::M14Query {
            kind: M14QueryKind::AsyncPoll,
            channel: 0,
        },
        Command::M14Query {
            kind: M14QueryKind::AsyncPoll,
            channel: 4,
        },
    ];
    for cmd in bad.drain(..) {
        let mut buf = Box::new([0u8; SHM_SIZE]);
        host_init(&mut buf, HOST_PID);
        let req = Request {
            command: cmd,
            adapter_digest: adapter_digest(ADAPTER_ID),
            expected_signature: 0,
            deadline_ms: 1,
        };
        assert!(req.encode(&mut buf).is_err(), "非法参数不得编码");
        assert_eq!(buf[OFF_KIND..OFF_KIND + 4], [0, 0, 0, 0]);
    }
}

#[test]
fn m14_noncanonical_words_and_payload_tampering_rejected() {
    let mut buf = Box::new([0u8; SHM_SIZE]);
    host_init(&mut buf, HOST_PID);
    let req = Request {
        command: Command::M14Query {
            kind: M14QueryKind::AsyncPoll,
            channel: 2,
        },
        adapter_digest: adapter_digest(ADAPTER_ID),
        expected_signature: 0,
        deadline_ms: 100,
    };
    host_begin(&mut buf, &req).unwrap();
    // p1 非 0
    let mut t1 = buf.clone();
    t1[OFF_PARAM_1] = 1;
    assert!(matches!(
        Block::decode(&t1),
        Err(ProtoError::InvalidParam { .. })
    ));
    // 非载荷命令塞入载荷字节
    let mut t2 = buf.clone();
    t2[OFF_PAYLOAD + 20] = 1;
    assert_eq!(
        Block::decode(&t2),
        Err(ProtoError::NonZeroPayload {
            offset: OFF_PAYLOAD + 20
        })
    );
    // 载荷尾部（结果区前）非零
    let mut t3 = buf.clone();
    t3[OFF_RESULT_LEN - 1] = 1;
    assert!(Block::decode(&t3).is_err());

    // 未知字段拒绝
    let mut t4 = buf.clone();
    let extra = b"{\"slot_index\":1,\"uid\":\"abc\",\"extra\":1}";
    t4[OFF_PAYLOAD..OFF_RESULT_LEN].fill(0);
    t4[OFF_KIND..OFF_KIND + 4].copy_from_slice(&CommandKindCode::REMOVE.to_le_bytes());
    t4[OFF_ARG..OFF_ARG + 4].fill(0);
    t4[OFF_PARAM_0..OFF_PARAM_0 + 16].fill(0);
    t4[OFF_PAYLOAD..OFF_PAYLOAD + 4].copy_from_slice(&(extra.len() as u32).to_le_bytes());
    t4[OFF_PAYLOAD + 4..OFF_PAYLOAD + 4 + extra.len()].copy_from_slice(extra);
    assert!(matches!(
        Block::decode(&t4),
        Err(ProtoError::PayloadJson(_))
    ));
}

struct CommandKindCode;
impl CommandKindCode {
    const REMOVE: u32 = 24;
}

#[test]
fn result_region_consistency_and_oversize_fallback() {
    let mut buf = Box::new([0u8; SHM_SIZE]);
    host_init(&mut buf, HOST_PID);
    let req = Request {
        command: Command::M14Query {
            kind: M14QueryKind::TalentState,
            channel: 0,
        },
        adapter_digest: adapter_digest(ADAPTER_ID),
        expected_signature: 0,
        deadline_ms: 10_000,
    };
    host_begin(&mut buf, &req).unwrap();

    // 非 Done 状态结果区非零拒绝
    let mut dirty = buf.clone();
    dirty[SHM_SIZE - 1] = 1;
    assert!(matches!(
        Block::decode(&dirty),
        Err(ProtoError::UnexpectedResponse { .. })
    ));

    // 超长 result 回退为固定短 JSON 且可解码
    component_claim(&mut buf).unwrap();
    let mut oversized = Response::with_outcome(Outcome::Ok);
    oversized.result = Some("汉".repeat(RESULT_MAX_JSON));
    component_respond(&mut buf, &oversized).unwrap();
    let decoded = Response::decode(&buf).unwrap();
    assert_eq!(
        decoded.result.as_deref(),
        Some("{\"error\":\"result_too_large\"}")
    );

    // host_begin_at 清除上一轮结果区
    host_begin_at(&mut buf, &req, 2).unwrap();
    assert!(buf[OFF_RESULT_LEN..SHM_SIZE].iter().all(|&b| b == 0));
    assert_eq!(Block::decode(&buf).unwrap().state, State::Requested);
    component_claim(&mut buf).unwrap();
    let mut ok_resp = Response::with_outcome(Outcome::Ok);
    ok_resp.result = Some("{\"n\":1}".to_owned());
    component_respond(&mut buf, &ok_resp).unwrap();
    assert_eq!(
        Response::decode(&buf).unwrap().result.as_deref(),
        Some("{\"n\":1}")
    );

    // 未置 flag 但 len != 0
    let mut bad_flag = buf.clone();
    bad_flag[OFF_FLAGS] &= !(FLAG_RESULT_PRESENT as u8);
    assert_eq!(Block::decode(&bad_flag), Err(ProtoError::ResultMismatch));

    // 置 flag 但文本尾部有非零字节
    let mut bad_tail = buf.clone();
    bad_tail[OFF_RESULT_TEXT + 7] = 1;
    assert_eq!(Block::decode(&bad_tail), Err(ProtoError::ResultMismatch));

    // 非法 UTF-8
    let mut bad_utf8 = buf.clone();
    bad_utf8[OFF_RESULT_TEXT] = 0xFF;
    assert_eq!(Block::decode(&bad_utf8), Err(ProtoError::ResultMismatch));
}
