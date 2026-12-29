//! M13 协议 v3 与 `ManagedActions`/`ManagedArmPayload` 编解码及离线校验测试（`docs/m13-spec.md` 第 9.1 节）。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{
    ADAPTER_ID, HOST_PID, actions, actions_value, managed_actions, managed_arm_payload, put_u32,
    request, requested,
};
use deskrawl_exec_proto::layout::*;
use deskrawl_exec_proto::{
    Block, Command, CommandKind, FailureReason, FieldKey, ManagedKey, ManagedMethodMode, Outcome,
    ProtoError, RefusedReason, Request, Response, SHM_SIZE, SingletonKey, State, adapter_digest,
    host_init, validate_map_id,
};

fn decode_err(command: Command, off: usize, raw: u32) -> ProtoError {
    let mut buf = requested(command);
    put_u32(&mut buf, off, raw);
    Block::decode(&buf).expect_err("篡改后的请求必须被拒绝")
}

fn enter_map_cmd(map_id: &str, mythic_tier: u32) -> Command {
    Command::EnterMap {
        map_id: map_id.to_owned(),
        mythic_tier,
        require_town: true,
    }
}

fn encode_err(command: Command) -> ProtoError {
    let req = Request {
        command,
        adapter_digest: adapter_digest(ADAPTER_ID),
        expected_signature: 0,
        deadline_ms: 500,
    };
    let mut buf = [0u8; SHM_SIZE];
    host_init(&mut buf, HOST_PID);
    let before = buf;
    let err = req.encode(&mut buf).expect_err("非法参数编码必须失败");
    assert_eq!(buf, before, "编码失败时缓冲区不得被部分修改");
    err
}

#[test]
fn v4_layout_and_constants_are_exact() {
    assert_eq!(SHM_SIZE, 65536);
    assert_eq!(&MAGIC, b"DKEXEC02");
    assert_eq!(PROTOCOL_VERSION, 4);
    assert_eq!(OFF_PARAM_0, 96);
    assert_eq!(OFF_PARAM_1, 100);
    assert_eq!(OFF_PARAM_2, 104);
    assert_eq!(OFF_PARAM_3, 108);
    assert_eq!(OFF_MAP_ID_LEN, 112);
    assert_eq!(OFF_MAP_ID, 116);
    assert_eq!(MAP_ID_CAPACITY, 64);
    assert_eq!(OFF_MAP_ID + 64, OFF_RESERVED_180);
    assert_eq!(OFF_RESERVED_180, 180);
    assert_eq!(LEN_RESERVED_180, 76);
    assert_eq!(OFF_RESERVED_180 + 76, OFF_RESPONSE);
    assert_eq!(OFF_RESPONSE, 256);
    assert_eq!(OFF_PAYLOAD, 1024);
    assert_eq!(PAYLOAD_CAPACITY, 48128);
    assert_eq!(PAYLOAD_MAX_JSON, 48124);
    assert_eq!(OFF_PAYLOAD + PAYLOAD_CAPACITY, OFF_RESULT_LEN);
    assert_eq!(OFF_RESULT_LEN, 49152);
    assert_eq!(OFF_RESULT_TEXT, 49156);
    assert_eq!(RESULT_CAPACITY, 16384);
    assert_eq!(RESULT_MAX_JSON, 16380);
    assert_eq!(OFF_RESULT_LEN + RESULT_CAPACITY, SHM_SIZE);
    assert_eq!(FLAG_MANAGED_ARMED, 1 << 3);
    assert_eq!(FLAG_RESULT_PRESENT, 1 << 4);
    assert_eq!(FLAG_M14_ARMED, 1 << 5);
    assert_eq!(FLAG_M16_ARMED, 1 << 6);
    assert_eq!(FLAGS_KNOWN, 0b111_1111);
}

#[test]
fn command_kind_codes_8_to_18_are_contiguous_and_unique() {
    let expected = [
        (8, CommandKind::ArmManaged),
        (9, CommandKind::PickupGround),
        (10, CommandKind::CarriageCollect),
        (11, CommandKind::OpenNextChest),
        (12, CommandKind::ReturnTown),
        (13, CommandKind::EnterMap),
        (14, CommandKind::SetDifficulty),
        (15, CommandKind::EquipItem),
        (16, CommandKind::MythicAdvance),
        (17, CommandKind::RecoverDeath),
        (18, CommandKind::ReconnectSlot),
        (19, CommandKind::SetAutoRun),
        (20, CommandKind::ArmM14),
        (21, CommandKind::M14Query),
        (22, CommandKind::CubeTransmute),
        (23, CommandKind::AuctionUploadStart),
        (24, CommandKind::AuctionLocalRemove),
        (25, CommandKind::TalentAddPoint),
        (26, CommandKind::LifeSkillLearn),
        (27, CommandKind::ArmM16),
        (28, CommandKind::M16Query),
        (29, CommandKind::M16CraftRecipe),
        (30, CommandKind::M16EquipSkill),
    ];
    for (code, kind) in expected {
        assert_eq!(kind.code(), code);
        assert_eq!(CommandKind::from_code(code), Some(kind));
    }
    assert_eq!(
        CommandKind::from_code(31),
        Some(CommandKind::M16MerchantBuy)
    );
    assert_eq!(CommandKind::from_code(32), None);
    assert_eq!(CommandKind::from_code(0), None);
}

#[test]
fn arm_managed_round_trips_in_payload_area_and_keeps_adapter_digest_rule() {
    let payload = managed_arm_payload();
    let req = request(Command::ArmManaged(payload.clone()));
    let mut buf = [0u8; SHM_SIZE];
    host_init(&mut buf, HOST_PID);
    let seq = deskrawl_exec_proto::host_begin(&mut buf, &req).unwrap();
    assert_eq!(seq, 1);
    let decoded = Request::decode(&buf).unwrap();
    assert_eq!(decoded, req);
    assert_eq!(decoded.command.kind(), CommandKind::ArmManaged);

    // ArmPayload 本身不含 managed 键（M13 白名单不进旧批量载荷）。
    let arm_json = String::from_utf8(arm_payload_bytes()).unwrap();
    assert!(
        !arm_json.contains("\"managed\""),
        "ArmPayload JSON 不应含 managed：{arm_json}"
    );
}

fn arm_payload_bytes() -> Vec<u8> {
    common::arm_payload().encode().unwrap()
}

#[test]
fn old_v2_magic_and_version_are_rejected() {
    let mut buf = requested(Command::Probe);
    buf[..8].copy_from_slice(b"DKEXEC01");
    assert_eq!(Block::decode(&buf), Err(ProtoError::BadMagic));

    let mut buf2 = requested(Command::Probe);
    put_u32(&mut buf2, OFF_VERSION, 2);
    assert_eq!(Block::decode(&buf2), Err(ProtoError::UnsupportedVersion(2)));
}

#[test]
fn pickup_and_carriage_boundary_values_round_trip() {
    for max in [1u32, 64] {
        for cmd in [
            Command::PickupGround { max_pickups: max },
            Command::CarriageCollect { max_collect: max },
        ] {
            let buf = requested(cmd.clone());
            assert_eq!(Request::decode(&buf).unwrap().command, cmd);
            assert_eq!(cmd.arg(), 0);
            assert_eq!(cmd.param_words()[0], max);
        }
        assert!(
            encode_err(Command::PickupGround { max_pickups: 0 })
                .to_string()
                .contains("参数")
        );
    }
    for bad in [0, 65, u32::MAX] {
        assert!(
            !encode_err(Command::PickupGround { max_pickups: bad })
                .to_string()
                .is_empty()
        );
        assert!(
            !encode_err(Command::CarriageCollect { max_collect: bad })
                .to_string()
                .is_empty()
        );
    }
    for p0 in [65, 1000] {
        let err = decode_err(Command::PickupGround { max_pickups: 8 }, OFF_PARAM_0, p0);
        assert!(matches!(err, ProtoError::InvalidParam { .. }));
        let err2 = decode_err(Command::CarriageCollect { max_collect: 8 }, OFF_PARAM_0, p0);
        assert!(matches!(err2, ProtoError::InvalidParam { .. }));
    }
}

#[test]
fn open_next_chest_bounds_round_trip() {
    for v in [0u32, 1, 4096] {
        let cmd = Command::OpenNextChest {
            min_slot_plus_one: v,
        };
        assert_eq!(
            Request::decode(&requested(cmd.clone())).unwrap().command,
            cmd
        );
    }
    assert!(matches!(
        encode_err(Command::OpenNextChest {
            min_slot_plus_one: 4097
        }),
        ProtoError::InvalidParam {
            field: "min_slot_plus_one",
            ..
        }
    ));
}

#[test]
fn return_town_mode_and_cancel_values() {
    for mode in [0u32, 1] {
        let cmd = Command::ReturnTown { mode };
        let buf = requested(cmd.clone());
        assert_eq!(Request::decode(&buf).unwrap().command, cmd);
        assert_eq!(read_u32_local(&buf, OFF_ARG), 0);
        assert_eq!(read_u32_local(&buf, OFF_PARAM_0), mode);
    }
    assert!(matches!(
        encode_err(Command::ReturnTown { mode: 2 }),
        ProtoError::InvalidParam { value: 2, .. }
    ));
    assert!(
        !decode_err(Command::ReturnTown { mode: 0 }, OFF_PARAM_0, 2)
            .to_string()
            .is_empty()
    );
}

fn read_u32_local(buf: &ShmBuf, off: usize) -> u32 {
    u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
}

#[test]
fn enter_map_normal_and_mythic_round_trip() {
    let normal = enter_map_cmd("Forest_Map-01", 0);
    let b1 = requested(normal.clone());
    assert_eq!(Request::decode(&b1).unwrap().command, normal);
    assert_eq!(b1[OFF_MAP_ID_LEN], 13);
    assert!(b1[OFF_MAP_ID + 13..OFF_MAP_ID + 64].iter().all(|&b| b == 0));

    let myth = enter_map_cmd("MythicRift_A", 100);
    assert_eq!(
        Request::decode(&requested(myth.clone())).unwrap().command,
        myth
    );
    assert_eq!(myth.arg(), 100);
    assert_eq!(myth.param_words(), [1, 0, 0, 0]);

    let mut not_town = enter_map_cmd("Town", 1);
    if let Command::EnterMap {
        ref mut require_town,
        ..
    } = not_town
    {
        *require_town = false;
    }
    assert_eq!(
        Request::decode(&requested(not_town.clone()))
            .unwrap()
            .command,
        not_town
    );
    assert_eq!(not_town.param_words(), [0, 0, 0, 0]);
}

#[test]
fn map_id_validation_rejects_illegal_characters_and_lengths() {
    for bad in [
        "",
        &"a".repeat(65),
        "has space",
        "has.dot",
        "has/slash",
        "中文地图",
        "nul\0id",
        "..",
        "a+b",
        "a:b",
    ] {
        assert!(validate_map_id(bad).is_err(), "{bad:?} 必须被拒绝");
        assert!(matches!(
            encode_err(enter_map_cmd(bad, 0)),
            ProtoError::InvalidMapId(_)
        ));
    }
    assert!(validate_map_id(&"Z9_-".repeat(16)).is_ok());
    assert!(validate_map_id(&"x".repeat(64)).is_ok());
}

#[test]
fn enter_map_rejects_nonzero_map_id_tail_on_decode() {
    let buf = requested(enter_map_cmd("MapA", 0));
    for off in [OFF_MAP_ID + 4, OFF_MAP_ID + 63] {
        let mut t = buf.clone();
        t[off] = 1;
        assert_eq!(
            Block::decode(&t),
            Err(ProtoError::NonZeroReserved { offset: off })
        );
    }
}

#[test]
fn non_enter_map_commands_reject_map_id_fields() {
    for cmd in [
        Command::Probe,
        Command::PickupGround { max_pickups: 5 },
        Command::ArmManaged(managed_arm_payload()),
        Command::ReconnectSlot {
            mode: 0,
            slot_index: 1,
        },
    ] {
        assert_ne!(cmd.kind(), CommandKind::EnterMap);
        assert!(matches!(
            decode_err(cmd.clone(), OFF_MAP_ID_LEN, 1),
            ProtoError::InvalidMapId(_)
        ));
        let mut b = requested(cmd);
        b[OFF_MAP_ID] = b'M';
        assert!(matches!(
            Block::decode(&b),
            Err(ProtoError::NonZeroReserved { .. })
        ));
    }
}

#[test]
fn nonzero_forbidden_arg_and_p_slots_are_rejected_per_command() {
    let cases: Vec<(Command, Vec<(usize, u32)>)> = vec![
        (
            Command::ArmManaged(managed_arm_payload()),
            vec![
                (OFF_ARG, 1),
                (OFF_PARAM_0, 1),
                (OFF_PARAM_1, 1),
                (OFF_PARAM_2, 1),
                (OFF_PARAM_3, 1),
            ],
        ),
        (
            Command::PickupGround { max_pickups: 4 },
            vec![
                (OFF_ARG, 1),
                (OFF_PARAM_1, 1),
                (OFF_PARAM_2, 1),
                (OFF_PARAM_3, 1),
            ],
        ),
        (
            Command::CarriageCollect { max_collect: 4 },
            vec![
                (OFF_ARG, 1),
                (OFF_PARAM_1, 1),
                (OFF_PARAM_2, 1),
                (OFF_PARAM_3, 1),
            ],
        ),
        (
            Command::OpenNextChest {
                min_slot_plus_one: 3,
            },
            vec![
                (OFF_ARG, 1),
                (OFF_PARAM_1, 1),
                (OFF_PARAM_2, 1),
                (OFF_PARAM_3, 1),
            ],
        ),
        (
            Command::ReturnTown { mode: 1 },
            vec![
                (OFF_ARG, 1),
                (OFF_PARAM_1, 1),
                (OFF_PARAM_2, 1),
                (OFF_PARAM_3, 1),
            ],
        ),
        (
            enter_map_cmd("MapB", 2),
            vec![(OFF_PARAM_1, 1), (OFF_PARAM_2, 1), (OFF_PARAM_3, 1)],
        ),
        (
            Command::SetDifficulty { difficulty: 2 },
            vec![
                (OFF_PARAM_0, 1),
                (OFF_PARAM_1, 1),
                (OFF_PARAM_2, 1),
                (OFF_PARAM_3, 1),
            ],
        ),
        (
            Command::EquipItem {
                equip_slot_id: 3,
                src_index: 10,
            },
            vec![(OFF_PARAM_1, 1), (OFF_PARAM_2, 1), (OFF_PARAM_3, 1)],
        ),
        (
            Command::MythicAdvance { next_tier: false },
            vec![
                (OFF_ARG, 1),
                (OFF_PARAM_1, 1),
                (OFF_PARAM_2, 1),
                (OFF_PARAM_3, 1),
            ],
        ),
        (
            Command::RecoverDeath { retreat: false },
            vec![
                (OFF_PARAM_0, 1),
                (OFF_PARAM_1, 1),
                (OFF_PARAM_2, 1),
                (OFF_PARAM_3, 1),
            ],
        ),
        (
            Command::ReconnectSlot {
                mode: 1,
                slot_index: 3,
            },
            vec![(OFF_PARAM_1, 1), (OFF_PARAM_2, 1), (OFF_PARAM_3, 1)],
        ),
    ];
    for (cmd, slots) in cases {
        for (off, val) in slots {
            assert!(
                !decode_err(cmd.clone(), off, val).to_string().is_empty(),
                "{:?} 在偏移 {} 写入 {} 不应解码成功",
                cmd,
                off,
                val
            );
        }
        if cmd.map_id().is_none() {
            assert!(matches!(
                decode_err(cmd, OFF_MAP_ID_LEN, 3),
                ProtoError::InvalidMapId(_)
            ));
        }
    }
}

#[test]
fn noncanonical_bool_two_is_rejected_on_decode() {
    assert!(matches!(
        decode_err(Command::MythicAdvance { next_tier: true }, OFF_PARAM_0, 2),
        ProtoError::InvalidParam {
            field: "p0",
            value: 2,
            ..
        }
    ));
    assert!(matches!(
        decode_err(Command::RecoverDeath { retreat: false }, OFF_ARG, 2),
        ProtoError::InvalidArg { kind: 17, arg: 2 }
    ));
    assert!(matches!(
        decode_err(enter_map_cmd("MapC", 1), OFF_PARAM_0, 2),
        ProtoError::InvalidParam { .. }
    ));
}

#[test]
fn set_difficulty_and_equip_and_reconnect_bounds() {
    assert!(matches!(
        encode_err(Command::SetDifficulty { difficulty: 1025 }),
        ProtoError::InvalidParam { value: 1025, .. }
    ));
    assert_eq!(
        Request::decode(&requested(Command::SetDifficulty { difficulty: 1024 }))
            .unwrap()
            .command,
        Command::SetDifficulty { difficulty: 1024 }
    );
    assert!(matches!(
        encode_err(Command::EquipItem {
            equip_slot_id: 65,
            src_index: 0
        }),
        ProtoError::InvalidParam {
            field: "equip_slot_id",
            ..
        }
    ));
    assert!(matches!(
        encode_err(Command::EquipItem {
            equip_slot_id: 0,
            src_index: 65_536
        }),
        ProtoError::InvalidParam {
            field: "src_index",
            ..
        }
    ));
    assert_eq!(
        Request::decode(&requested(Command::EquipItem {
            equip_slot_id: 64,
            src_index: 65_535
        }))
        .unwrap()
        .command,
        Command::EquipItem {
            equip_slot_id: 64,
            src_index: 65_535
        }
    );
    for slot in [0u32, 15] {
        let cmd = Command::ReconnectSlot {
            mode: 1,
            slot_index: slot,
        };
        assert_eq!(
            Request::decode(&requested(cmd.clone())).unwrap().command,
            cmd
        );
    }
    assert!(matches!(
        encode_err(Command::ReconnectSlot {
            mode: 1,
            slot_index: 16
        }),
        ProtoError::InvalidParam {
            field: "slot_index",
            ..
        }
    ));
}

#[test]
fn arm_managed_with_nonzero_scalar_params_rejected_and_payload_only_for_arm_types() {
    let payload = managed_arm_payload();
    for off in [OFF_ARG, OFF_PARAM_0, OFF_PARAM_1, OFF_PARAM_2, OFF_PARAM_3] {
        let mut b = requested(Command::ArmManaged(payload.clone()));
        put_u32(&mut b, off, 7);
        assert!(Block::decode(&b).is_err());
    }
    for cmd in [
        Command::Probe,
        enter_map_cmd("MapZ", 0),
        Command::PickupGround { max_pickups: 1 },
    ] {
        let mut b = requested(cmd);
        b[OFF_PAYLOAD + 20] = 1;
        assert!(matches!(
            Block::decode(&b),
            Err(ProtoError::NonZeroPayload { offset }) if offset == OFF_PAYLOAD + 20
        ));
    }
}

#[test]
fn arm_managed_adapter_digest_and_size_errors() {
    let mut req = request(Command::ArmManaged(managed_arm_payload()));
    req.adapter_digest = adapter_digest("different-id");
    let mut buf = [0u8; SHM_SIZE];
    host_init(&mut buf, HOST_PID);
    assert_eq!(req.encode(&mut buf), Err(ProtoError::AdapterDigestMismatch));

    let mut t = requested(Command::ArmManaged(managed_arm_payload()));
    put_u32(&mut t, OFF_PAYLOAD, (PAYLOAD_MAX_JSON + 1) as u32);
    assert!(matches!(
        Block::decode(&t),
        Err(ProtoError::PayloadTooLarge { max, .. }) if max == PAYLOAD_MAX_JSON
    ));
}

#[test]
fn managed_payload_fits_with_large_margin() {
    let mut m = managed_actions();
    // 最坏长度类名（动态难度/注册表类名 256 字节）下编码仍远小于上限。
    let long_cls = "D".repeat(240);
    for e in &mut m.methods {
        if e.key == "set_difficulty" || e.key == "item_by_uid" {
            e.class.name = long_cls.clone();
            if let Some(r) = &mut e.receiver {
                r.class.name = long_cls.clone();
            }
        }
    }
    for f in &mut m.fields {
        if f.key.starts_with("selected_") || f.key.starts_with("max_") {
            f.class.name = long_cls.clone();
        }
    }
    let payload = deskrawl_exec_proto::ManagedArmPayload {
        adapter_id: ADAPTER_ID.to_owned(),
        assembly_size: 1,
        assembly_mtime_unix: 2,
        managed: m,
    };
    let bytes = payload.encode().unwrap();
    assert!(
        bytes.len() < PAYLOAD_MAX_JSON - 4096,
        "载荷 {} 字节应留至少 4 KiB 余量",
        bytes.len()
    );
    let decoded = deskrawl_exec_proto::ManagedArmPayload::decode(&bytes).unwrap();
    assert_eq!(decoded, payload);
}

#[test]
fn managed_from_actions_requires_managed_section() {
    let f = actions();
    assert!(f.managed.is_none());
    assert_eq!(
        deskrawl_exec_proto::ManagedArmPayload::from_actions(ADAPTER_ID, 100, 200, &f),
        Err(ProtoError::MissingManagedActions)
    );
    let mut with_m = f;
    with_m.managed = Some(managed_actions());
    let p = deskrawl_exec_proto::ManagedArmPayload::from_actions(ADAPTER_ID, 100, 200, &with_m)
        .unwrap();
    assert_eq!(p.managed, with_m.managed.unwrap());
}

#[test]
fn actions_file_with_managed_round_trips_and_validates() {
    let mut f = actions();
    f.managed = Some(managed_actions());
    let pretty = f.to_json_pretty().unwrap();
    let parsed = deskrawl_exec_proto::ActionsFile::parse(pretty.as_bytes()).unwrap();
    assert_eq!(parsed, f);
    assert!(parsed.managed_entry(ManagedKey::PickupDrop).is_some());
    assert!(
        parsed
            .managed_entry(ManagedKey::ReconnectLoadSlot)
            .is_some()
    );

    // 旧 actions.json（无 managed）同样解析且 managed 为 None。
    let plain = deskrawl_exec_proto::ActionsFile::parse(
        serde_json::to_string(&actions_value()).unwrap().as_bytes(),
    )
    .unwrap();
    assert!(plain.managed.is_none());
}

#[test]
fn managed_deny_unknown_fields_enforced() {
    let payload = managed_arm_payload();
    let mut v: serde_json::Value = serde_json::from_slice(&payload.encode().unwrap()).unwrap();
    v["extra"] = serde_json::json!(1);
    assert!(matches!(
        deskrawl_exec_proto::ManagedArmPayload::decode(&serde_json::to_vec(&v).unwrap()),
        Err(ProtoError::PayloadJson(_))
    ));

    let mut v2: serde_json::Value =
        serde_json::from_slice(&serde_json::to_vec(&managed_actions()).unwrap()).unwrap();
    v2["extra_field"] = serde_json::json!(true);
    assert!(serde_json::from_value::<deskrawl_exec_proto::ManagedActions>(v2).is_err());

    let mut v3: serde_json::Value = serde_json::to_value(&managed_actions().constants).unwrap();
    v3["extra_const"] = serde_json::json!(1);
    assert!(serde_json::from_value::<deskrawl_exec_proto::ManagedConstants>(v3).is_err());
}

#[test]
fn methods_count_missing_and_duplicate_keys_rejected() {
    let mut m = managed_actions();
    m.methods.pop();
    assert!(m.validate().is_err());

    let mut m2 = managed_actions();
    m2.methods.push(m2.methods[0].clone());
    assert!(m2.validate().is_err());

    let mut m3 = managed_actions();
    m3.methods[0].key = "unknown_method".to_owned();
    assert!(m3.validate().is_err());

    let mut m4 = managed_actions();
    m4.methods[1].key = m4.methods[0].key.clone();
    assert!(m4.validate().is_err());
}

#[test]
fn every_managed_key_checks_params_and_returns_and_mode() {
    // 对全部键逐一篡改返回类型、删参数（无参键加参数）、翻转 is_static 或清空 token/RVA/args。
    for key in ManagedKey::ALL {
        let mut m = managed_actions();
        let idx = m
            .methods
            .iter()
            .position(|e| e.key == key.as_str())
            .unwrap();
        m.methods[idx].method.returns = "System.StringWrong".to_owned();
        assert!(m.validate().is_err(), "{:?} 返回类型校验失效", key);

        let mut m2 = managed_actions();
        m2.methods[idx].args = vec![0];
        assert!(m2.validate().is_err(), "{:?} 非空 args 应拒绝", key);

        let mut m3 = managed_actions();
        m3.methods[idx].rva = 0;
        assert!(m3.validate().is_err(), "{:?} rva=0 应拒绝", key);

        let mut m4 = managed_actions();
        m4.methods[idx].method.token = 0;
        assert!(m4.validate().is_err(), "{:?} token=0 应拒绝", key);

        let mut m5 = managed_actions();
        m5.methods[idx].code_sha256_16 = "ABCDEF".repeat(5) + "AB";
        assert!(m5.validate().is_err(), "{:?} 大写 digest 应拒绝", key);

        let mut m6 = managed_actions();
        m6.methods[idx].method.params.push("ExtraParam".to_owned());
        assert!(m6.validate().is_err(), "{:?} 多参数应拒绝", key);

        let mut m7 = managed_actions();
        m7.methods[idx].method.is_static = !m7.methods[idx].method.is_static;
        assert!(m7.validate().is_err(), "{:?} is_static 翻转应拒绝", key);
    }
}

#[test]
fn singleton_receiver_class_must_match_entry_class_and_singleton_table() {
    let mut m = managed_actions();
    m.methods[2].receiver.as_mut().unwrap().class.name = "OtherClass".to_owned();
    assert!(m.validate().is_err());

    let mut m2 = managed_actions();
    m2.methods[2].receiver.as_mut().unwrap().static_field = "OtherField".to_owned();
    assert!(
        m2.validate().is_err(),
        "receiver.static_field 与单例表不一致应拒绝"
    );

    let mut m3 = managed_actions();
    m3.methods[2].receiver = None;
    assert!(m3.validate().is_err());

    let mut m4 = managed_actions();
    m4.methods[0].receiver = Some(deskrawl_exec_proto::ReceiverRef {
        class: m4.methods[0].class.clone(),
        static_field: "S".to_owned(),
    });
    assert!(m4.validate().is_err(), "Dynamic 方法带 receiver 应拒绝");
}

#[test]
fn open_chest_param_rules() {
    let open_idx = ManagedKey::ALL
        .iter()
        .position(|k| *k == ManagedKey::OpenChest)
        .unwrap();
    let mut m = managed_actions();
    m.methods[open_idx].method.params[0] = "System.Int64".to_owned();
    assert!(m.validate().is_err());

    let mut m2 = managed_actions();
    m2.methods[open_idx].method.params[1] = "System.Int32".to_owned();
    assert!(m2.validate().is_err());

    let mut m3 = managed_actions();
    m3.methods[open_idx].method.params[2] = String::new();
    assert!(m3.validate().is_err());

    let mut m4 = managed_actions();
    m4.methods[open_idx].method.params[2] = "Bad\0Type".to_owned();
    assert!(m4.validate().is_err());

    let mut ok = managed_actions();
    ok.methods[open_idx].method.params[2] = "Some.Other.Context".to_owned();
    assert!(ok.validate().is_ok(), "第三参为任意非空引用类型名时应合法");

    let mut short = managed_actions();
    short.methods[open_idx].method.params.pop();
    assert!(short.validate().is_err());
}

#[test]
fn singletons_count_duplicate_unknown_and_class_checks() {
    assert_eq!(SingletonKey::ALL.len(), 9);
    for s in [
        {
            let mut x = managed_actions();
            x.singletons.pop();
            x
        },
        {
            let mut x = managed_actions();
            x.singletons.push(x.singletons[0].clone());
            x
        },
        {
            let mut x = managed_actions();
            x.singletons[0].key = "bad".to_owned();
            x
        },
        {
            let mut x = managed_actions();
            x.singletons[1].key = x.singletons[0].key.clone();
            x
        },
        {
            let mut x = managed_actions();
            x.singletons[0].class.name = "Wrong".to_owned();
            x
        },
        {
            let mut x = managed_actions();
            x.singletons[0].static_field = String::new();
            x
        },
        {
            let mut x = managed_actions();
            x.singletons[0].static_field = "a\0b".to_owned();
            x
        },
    ] {
        assert!(s.validate().is_err());
    }
    assert!(managed_actions().validate().is_ok());
}

#[test]
fn fields_count_offsets_static_flag_and_class_checks() {
    assert_eq!(FieldKey::ALL.len(), 29);
    assert_eq!(
        FieldKey::ALL.iter().filter(|k| k.is_static_key()).count(),
        2
    );
    assert!(managed_actions().validate().is_ok());

    let mut a = managed_actions();
    a.fields.pop();
    assert!(a.validate().is_err());

    let mut b = managed_actions();
    b.fields.push(b.fields[0].clone());
    assert!(b.validate().is_err());

    let mut c = managed_actions();
    c.fields[0].key = "nope".to_owned();
    assert!(c.validate().is_err());

    for bad_off in [0u32, 65_536, u32::MAX] {
        let mut d = managed_actions();
        d.fields[2].field_offset = bad_off;
        assert!(d.validate().is_err());
    }

    let mut empty_type = managed_actions();
    empty_type.fields[3].value_type = String::new();
    assert!(empty_type.validate().is_err());

    // 所有 27 个非静态键设成 true 都必须拒绝。
    for (i, f) in managed_actions().fields.iter().enumerate() {
        if !f.is_static {
            let mut m = managed_actions();
            m.fields[i].is_static = true;
            assert!(
                m.validate().is_err(),
                "字段 {} 不应允许 is_static=true",
                m.fields[i].key
            );
        }
    }
    // 两个静态难度键设成 false 都必须拒绝。
    for (i, f) in managed_actions().fields.iter().enumerate() {
        if f.is_static {
            let mut m = managed_actions();
            m.fields[i].is_static = false;
            assert!(m.validate().is_err());
        }
    }

    let mut cls_wrong = managed_actions();
    cls_wrong.fields[0].class.name = "WrongClass".to_owned();
    assert!(cls_wrong.validate().is_err());

    let mut diff_diff_cls = managed_actions();
    diff_diff_cls
        .fields
        .iter_mut()
        .find(|f| f.key == "max_difficulty")
        .unwrap()
        .class
        .name = "AnotherDiffClass".to_owned();
    assert!(diff_diff_cls.validate().is_err());
}

#[test]
fn constants_range_and_inequality_checks() {
    let base = managed_actions();
    for i in 0..13 {
        let mut m = base.clone();
        match i {
            0 => m.constants.game_state_main_menu = -1,
            1 => m.constants.game_state_playing = 1_000_000,
            2 => m.constants.game_area_town = -5,
            3 => m.constants.game_area_combat = i32::MIN,
            4 => m.constants.item_type_consumable = 1_000_001,
            5 => m.constants.item_type_equipment = -1,
            6 => m.constants.item_effect_open_chest = 0,
            7 => m.constants.item_rarity_divine = -2,
            8 => m.constants.equip_slot_type_none = 1_000_000,
            9 => m.constants.character_mode_local = -3,
            10 => m.constants.character_mode_online = 1_000_005,
            11 => m.constants.player_state_dead = -1,
            _ => m.constants.combat_map_type_mythic = -1,
        }
        assert!(m.validate().is_err(), "第 {i} 个常量非法值应被拒绝");
    }

    // 4 组交叉不等断言逐一设为相等。
    let mut c1 = base.clone();
    c1.constants.game_state_main_menu = c1.constants.game_state_playing;
    assert!(c1.validate().is_err());

    let mut c2 = base.clone();
    c2.constants.game_area_town = c2.constants.game_area_combat;
    assert!(c2.validate().is_err());

    let mut c3 = base.clone();
    c3.constants.item_type_consumable = c3.constants.item_type_equipment;
    assert!(c3.validate().is_err());

    let mut c4 = base;
    c4.constants.character_mode_local = c4.constants.character_mode_online;
    assert!(c4.validate().is_err());
}

#[test]
fn managed_reads_save_busy_validated() {
    let mut m = managed_actions();
    m.reads.save_busy.field_offset = 0;
    assert!(m.validate().is_err());
    let mut m2 = managed_actions();
    m2.reads.save_busy.static_field = String::new();
    assert!(m2.validate().is_err());
    let mut m3 = managed_actions();
    m3.reads.save_busy.class.name = String::new();
    assert!(m3.validate().is_err());
}

#[test]
fn refused_and_failure_reasons_full_roundtrip_and_invalid_combos() {
    for code in 1u32..=17 {
        let r = RefusedReason::from_code(code).unwrap();
        assert_eq!(r.code(), code);
        let o = Outcome::Refused(r);
        assert_eq!(Outcome::from_codes(o.code(), o.reason_code()).unwrap(), o);
    }
    assert_eq!(RefusedReason::from_code(18), None);
    assert_eq!(RefusedReason::from_code(0), None);
    for code in 1u32..=4 {
        let f = FailureReason::from_code(code).unwrap();
        assert_eq!(f.code(), code);
        let o = Outcome::Failed(f);
        assert_eq!(Outcome::from_codes(o.code(), o.reason_code()).unwrap(), o);
    }
    assert_eq!(FailureReason::from_code(5), None);

    for (outcome, reason) in [
        (0u32, 1u32),
        (1, 17),
        (2, 3),
        (4, 2),
        (5, 0),
        (5, 18),
        (3, 0),
        (3, 5),
        (3, 18),
    ] {
        assert!(Outcome::from_codes(outcome, reason).is_err());
    }
}

#[test]
fn managed_armed_flag_round_trips_independently_of_batch_armed() {
    for (armed, managed_armed) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut r = Response::with_outcome(Outcome::Ok);
        r.armed = armed;
        r.managed_armed = managed_armed;
        let mut buf = requested(Command::ArmManaged(managed_arm_payload()));
        deskrawl_exec_proto::component_claim(&mut buf).unwrap();
        deskrawl_exec_proto::component_respond(&mut buf, &r).unwrap();
        let got = Response::decode(&buf).unwrap();
        assert_eq!(got.armed, armed);
        assert_eq!(got.managed_armed, managed_armed);
        let expected_flags = (if armed { FLAG_ARMED } else { 0 })
            | (if managed_armed { FLAG_MANAGED_ARMED } else { 0 });
        assert_eq!(read_u32_local(&buf, OFF_FLAGS), expected_flags);
    }
}

#[test]
fn key_enums_all_round_trip_and_cover_exact_sets() {
    assert_eq!(ManagedKey::ALL.len(), 33);
    for k in ManagedKey::ALL {
        assert_eq!(ManagedKey::parse(k.as_str()), Some(k));
    }
    assert_eq!(ManagedKey::parse("unknown"), None);
    let dynamic_count = ManagedKey::ALL
        .iter()
        .filter(|k| k.mode() == ManagedMethodMode::Dynamic)
        .count();
    let static_count = ManagedKey::ALL
        .iter()
        .filter(|k| k.mode() == ManagedMethodMode::Static)
        .count();
    let singleton_count = ManagedKey::ALL
        .iter()
        .filter(|k| k.mode() == ManagedMethodMode::Singleton)
        .count();
    assert_eq!((dynamic_count, static_count, singleton_count), (2, 12, 19));

    for k in SingletonKey::ALL {
        assert_eq!(SingletonKey::parse(k.as_str()), Some(k));
    }
    for k in FieldKey::ALL {
        assert_eq!(FieldKey::parse(k.as_str()), Some(k));
    }
}

#[test]
fn reserved_180_region_checked_in_all_states_including_idle_and_done() {
    // 空闲态
    let mut idle = [0u8; SHM_SIZE];
    host_init(&mut idle, HOST_PID);
    idle[OFF_RESERVED_180 + 30] = 1;
    assert_eq!(
        Block::decode(&idle),
        Err(ProtoError::NonZeroReserved {
            offset: OFF_RESERVED_180 + 30
        })
    );

    // 空闲态参数区非零报 IdleNotEmpty
    let mut idle2 = [0u8; SHM_SIZE];
    host_init(&mut idle2, HOST_PID);
    idle2[OFF_MAP_ID + 5] = 1;
    assert_eq!(
        Block::decode(&idle2),
        Err(ProtoError::IdleNotEmpty {
            offset: OFF_MAP_ID + 5
        })
    );

    // Done 态
    let mut done = requested(Command::PickupGround { max_pickups: 3 });
    deskrawl_exec_proto::component_claim(&mut done).unwrap();
    deskrawl_exec_proto::component_respond(&mut done, &Response::with_outcome(Outcome::Ok))
        .unwrap();
    done[OFF_RESERVED_180 + 75] = 1;
    assert_eq!(
        Block::decode(&done),
        Err(ProtoError::NonZeroReserved {
            offset: OFF_RESERVED_180 + 75
        })
    );
}

#[test]
fn random_byte_fuzz_in_new_regions_never_panics_and_never_accepts_nonzero_reserved() {
    // 轻量确定性伪随机（xorshift64）：只要求不 panic，且若保留区非零必 Err(NonZeroReserved)。
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..2_000 {
        let mut buf = requested(Command::Probe);
        for _ in 0..4 {
            let off = match next() % 4 {
                0 => OFF_PARAM_0 + (next() % 16) as usize,
                1 => OFF_MAP_ID_LEN + (next() % 4) as usize,
                2 => OFF_MAP_ID + (next() % 64) as usize,
                _ => OFF_RESERVED_180 + (next() % 76) as usize,
            };
            buf[off] ^= (next() as u8).max(1);
        }
        let result = Block::decode(&buf);
        let any_reserved_nonzero = buf[OFF_RESERVED_180..OFF_RESERVED_180 + LEN_RESERVED_180]
            .iter()
            .any(|&b| b != 0);
        if any_reserved_nonzero {
            assert!(matches!(result, Err(ProtoError::NonZeroReserved { .. })));
        }
        // 解码成功时 encode 必须往返出完全一致的请求区字节。
        if let Ok(block) = result {
            let mut re = [0u8; SHM_SIZE];
            host_init(&mut re, block.host_pid);
            if let Some(req) = &block.request {
                // 状态为非空闲，直接复制 request 编码后对比区域字节
                req.encode(&mut re).unwrap();
                assert_eq!(&re[OFF_ARG..OFF_PAYLOAD], &buf[OFF_ARG..OFF_PAYLOAD]);
            }
        }
    }
}

#[test]
fn managed_entry_in_actions_file_is_independent_from_executor_entries() {
    let mut file = actions();
    file.managed = Some(managed_actions());
    file.validate().unwrap();
    // 顶层 reads 保持可选（兼容旧文件）；managed.reads 必填且独立。
    file.reads = None;
    assert!(file.validate().is_ok());
    assert!(file.managed.is_some());
}

#[test]
fn new_reason_codes_have_exact_pinned_discriminants() {
    assert_eq!(RefusedReason::DifficultyLocked as u32, 10);
    assert_eq!(RefusedReason::WrongGameStateOrArea as u32, 11);
    assert_eq!(RefusedReason::SceneBusy as u32, 12);
    assert_eq!(RefusedReason::UnclaimedLoot as u32, 13);
    assert_eq!(RefusedReason::EntryRequirementsFailed as u32, 14);
    assert_eq!(RefusedReason::LockedOrProtected as u32, 15);
    assert_eq!(RefusedReason::ItemNotFound as u32, 16);
    assert_eq!(RefusedReason::CooldownOrNotReady as u32, 17);
    assert_eq!(FailureReason::NativeRejected as u32, 3);
    assert_eq!(FailureReason::PartialEquip as u32, 4);
}

#[test]
fn param_words_and_arg_map_to_exact_shared_memory_offsets() {
    let cmd = enter_map_cmd("MythicA", 33);
    let b = requested(cmd.clone());
    assert_eq!(read_u32_local(&b, OFF_ARG), 33);
    assert_eq!(read_u32_local(&b, OFF_PARAM_0), 1);
    assert_eq!(read_u32_local(&b, OFF_PARAM_1), 0);
    assert_eq!(read_u32_local(&b, OFF_PARAM_2), 0);
    assert_eq!(read_u32_local(&b, OFF_PARAM_3), 0);
    assert_eq!(&b[OFF_MAP_ID..OFF_MAP_ID + 7], b"MythicA");
    assert_eq!(read_u32_local(&b, OFF_MAP_ID_LEN), 7);
    assert_eq!(OFF_MOVE_DIR, OFF_PARAM_0);
    assert_eq!(OFF_MOVE_FROM, OFF_PARAM_1);
    assert_eq!(OFF_MOVE_TO, OFF_PARAM_2);
    assert_eq!(OFF_MOVE_COUNT, OFF_PARAM_3);
}

#[test]
fn arm_managed_state_transitions_claim_cancel_and_done() {
    let mut buf = [0u8; SHM_SIZE];
    host_init(&mut buf, 99);
    let req = request(Command::ArmManaged(managed_arm_payload()));
    deskrawl_exec_proto::host_begin(&mut buf, &req).unwrap();
    let claimed = deskrawl_exec_proto::component_claim(&mut buf).unwrap();
    assert_eq!(claimed.request.command, req.command);
    assert_eq!(Block::decode(&buf).unwrap().state, State::Executing);
    deskrawl_exec_proto::component_respond(&mut buf, &Response::with_outcome(Outcome::Ok)).unwrap();
    let done = Block::decode(&buf).unwrap();
    assert_eq!(done.state, State::Done);
    assert!(done.response.unwrap().outcome == Outcome::Ok);
}

#[test]
fn static_field_offset_zero_is_allowed_but_instance_zero_rejected() {
    let mut ok_static = managed_actions();
    let sel_idx = ok_static
        .fields
        .iter()
        .position(|f| f.is_static)
        .expect("至少一个静态字段");
    ok_static.fields[sel_idx].field_offset = 0;
    assert!(
        ok_static.validate().is_ok(),
        "静态字段在静态块偏移 0 处合法"
    );

    let mut inst_zero = ok_static.clone();
    let inst_idx = inst_zero
        .fields
        .iter()
        .position(|f| !f.is_static)
        .expect("至少一个实例字段");
    inst_zero.fields[inst_idx].field_offset = 0;
    assert!(inst_zero.validate().is_err(), "实例字段偏移 0 必须拒绝");
}
