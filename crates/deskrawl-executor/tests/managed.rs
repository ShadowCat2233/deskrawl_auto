//! M13 组件托管原语、`ArmManaged` 状态隔离与失败注入测试（`docs/m13-spec.md` 第 9.2 节）。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::managed_sim::{armed_world, sim_mut, sim_of, world};
use common::{BEFORE_SIG, MAIN_TID, NOW_MS, World};
use deskrawl_exec_proto::{
    Command, FailureReason, FieldKey, ManagedKey, Outcome, RefusedReason, SingletonKey,
    adapter_digest,
};
use deskrawl_executor::{Arg, ManagedObject, ObjectHandle, ReturnKind, StaticFieldRead, Value};

fn run_cmd(w: &mut World, cmd: Command) -> deskrawl_exec_proto::Response {
    let (_, r) = w.run(cmd);
    r
}

fn set_singleton_null(w: &mut World, key: SingletonKey) {
    let sk = key.class_name();
    let class =
        w.rt.classes
            .get(&(common::IMAGE.to_owned(), "".to_owned(), sk.to_owned()))
            .copied()
            .unwrap();
    w.rt.statics.insert(
        (class, "Instance".to_owned()),
        StaticFieldRead {
            self_typed: true,
            object: None,
        },
    );
}

fn all_native_commands() -> Vec<Command> {
    vec![
        Command::PickupGround { max_pickups: 4 },
        Command::CarriageCollect { max_collect: 4 },
        Command::OpenNextChest {
            min_slot_plus_one: 0,
        },
        Command::ReturnTown { mode: 0 },
        Command::EnterMap {
            map_id: "MapA".to_owned(),
            mythic_tier: 0,
            require_town: true,
        },
        Command::SetDifficulty { difficulty: 1 },
        Command::EquipItem {
            equip_slot_id: 2,
            src_index: 5,
        },
        Command::MythicAdvance { next_tier: true },
        Command::RecoverDeath { retreat: false },
        Command::ReconnectSlot {
            mode: 0,
            slot_index: 1,
        },
        Command::SetAutoRun { mode: 0 },
    ]
}

// ===================== ArmManaged 与槽位隔离 =====================

#[test]
fn arm_managed_success_flag_and_probe_ok() {
    let mut w = world();
    let p = common::managed_sim::managed_payload(sim_of(&w));
    let (_, r) = w.run(Command::ArmManaged(p));
    assert_eq!(r.outcome, Outcome::Ok, "{:?}", r.exception);
    assert!(r.managed_armed);
    assert!(!r.armed);
    assert!(w.state.is_managed_armed());

    let (_, probe) = w.run(Command::Probe);
    assert_eq!(probe.outcome, Outcome::Ok);
    assert!(probe.managed_armed);
}

#[test]
fn arm_managed_repeat_success_atomically_replaces_set() {
    let mut w = armed_world();
    let mut payload = common::managed_sim::managed_payload(sim_of(&w));
    // 更换 TownPortalSystem 单例字段名为另一个已存在的自类型静态字段名。
    let tp_cls = payload
        .managed
        .singleton(SingletonKey::TownPortal)
        .unwrap()
        .class
        .clone();
    let class_h =
        w.rt.classes
            .get(&(
                tp_cls.image.clone(),
                tp_cls.namespace.clone(),
                tp_cls.name.clone(),
            ))
            .copied()
            .unwrap();
    let old_obj = sim_of(&w).sing(SingletonKey::TownPortal);
    w.rt.statics.insert(
        (class_h, "Secondary".to_owned()),
        StaticFieldRead {
            self_typed: true,
            object: Some(ManagedObject {
                handle: old_obj,
                alive: true,
            }),
        },
    );
    for s in &mut payload.managed.singletons {
        if s.class == tp_cls {
            s.static_field = "Secondary".to_owned();
        }
    }
    for m in &mut payload.managed.methods {
        if let Some(r) = &mut m.receiver
            && r.class == tp_cls
        {
            r.static_field = "Secondary".to_owned();
        }
    }
    let (_, r) = w.run(Command::ArmManaged(payload));
    assert_eq!(r.outcome, Outcome::Ok, "{:?}", r.exception);
    assert_eq!(
        w.state
            .managed()
            .unwrap()
            .get_singleton(SingletonKey::TownPortal)
            .unwrap()
            .static_field,
        "Secondary"
    );
}

#[test]
fn arm_managed_failed_replacement_keeps_previous_working_set() {
    let mut w = armed_world();
    let mut bad = common::managed_sim::managed_payload(sim_of(&w));
    bad.managed.methods[0].code_sha256_16 = "0".repeat(32);
    let (_, r) = w.run(Command::ArmManaged(bad));
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::ArmCheckFailed));
    assert!(r.managed_armed, "失败重启用必须保留旧托管集合");
    let ex = r.exception.unwrap_or_default();
    assert!(
        !ex.contains("0x"),
        "异常文本不得包含地址或十六进制偏移：{ex}"
    );
    assert!(ex.contains("pickup_drop"));

    // 旧集合仍可正常执行。
    sim_mut(&mut w).add_ground_drop();
    let r2 = run_cmd(&mut w, Command::PickupGround { max_pickups: 4 });
    assert_eq!(r2.outcome, Outcome::Ok);
}

#[test]
fn arm_managed_rejects_assembly_size_and_mtime_mismatch() {
    let mut w = world();
    let mut p = common::managed_sim::managed_payload(sim_of(&w));
    p.assembly_size += 1;
    let (_, r) = w.run(Command::ArmManaged(p));
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::ArmCheckFailed));

    let mut w = world();
    let mut p = common::managed_sim::managed_payload(sim_of(&w));
    p.assembly_mtime_unix += 1;
    let (_, r) = w.run(Command::ArmManaged(p));
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::ArmCheckFailed));
}

#[test]
fn arm_managed_rejects_code_digest_and_runtime_token_mismatch() {
    let mut w = world();
    let target = sim_of(&w).actions.methods[3].rva;
    w.rt.code
        .get_mut(&(common::BASE + target as usize))
        .unwrap()[0] ^= 0xFF;
    let p = common::managed_sim::managed_payload(sim_of(&w));
    let (_, r) = w.run(Command::ArmManaged(p));
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::ArmCheckFailed));

    let mut w = world();
    let m0 = &sim_of(&w).actions.methods[0];
    let cls =
        w.rt.classes
            .get(&(
                m0.class.image.clone(),
                m0.class.namespace.clone(),
                m0.class.name.clone(),
            ))
            .copied()
            .unwrap();
    w.rt.method_mut(cls, m0.method.token).token += 1;
    let p = common::managed_sim::managed_payload(sim_of(&w));
    let (_, r) = w.run(Command::ArmManaged(p));
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::ArmCheckFailed));
}

#[test]
fn arm_managed_rejects_open_chest_non_reference_third_param() {
    let mut w = world();
    sim_mut(&mut w).param2_ref_flag = Some(false);
    let p = common::managed_sim::managed_payload(sim_of(&w));
    let (_, r) = w.run(Command::ArmManaged(p));
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::ArmCheckFailed));
    assert!(r.exception.unwrap_or_default().contains("open_chest"));
}

#[test]
fn arm_managed_rejects_field_type_and_static_flag_mismatch() {
    let mut w = world();
    let f = sim_of(&w).fh(FieldKey::GmGameState).0;
    sim_mut(&mut w).fields_meta.get_mut(&f).unwrap().type_name = "System.String".to_owned();
    let p = common::managed_sim::managed_payload(sim_of(&w));
    let (_, r) = w.run(Command::ArmManaged(p));
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::ArmCheckFailed));

    let mut w = world();
    let f = sim_of(&w).fh(FieldKey::GmGameState).0;
    sim_mut(&mut w).fields_meta.get_mut(&f).unwrap().is_static = true;
    let p = common::managed_sim::managed_payload(sim_of(&w));
    let (_, r) = w.run(Command::ArmManaged(p));
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::ArmCheckFailed));
}

#[test]
fn arm_managed_static_block_offset_collision_with_instance_offset_succeeds() {
    // IL2CPP 静态字段 offset 是静态块内相对偏移，可能与同类的实例字段偏移数值相同。
    let mut w = world();
    let base = sim_of(&w).fields_meta[&sim_of(&w).fh(FieldKey::GmGameState).0].clone();
    let extra_handle = sim_of(&w).next_field;
    {
        let sim = sim_mut(&mut w);
        sim.next_field += 8;
        sim.fields_meta.insert(
            extra_handle,
            common::managed_sim::SimFieldMeta {
                class: base.class,
                offset: base.offset,
                type_name: "System.Int32".to_owned(),
                is_static: true,
            },
        );
    }
    let p = common::managed_sim::managed_payload(sim_of(&w));
    let (_, r) = w.run(Command::ArmManaged(p));
    assert_eq!(r.outcome, Outcome::Ok, "{:?}", r.exception);
    assert!(r.managed_armed);
}

#[test]
fn arm_managed_duplicate_instance_offset_remains_non_unique_rejected() {
    let mut w = world();
    let base = sim_of(&w).fields_meta[&sim_of(&w).fh(FieldKey::GmGameState).0].clone();
    let extra_handle = sim_of(&w).next_field;
    {
        let sim = sim_mut(&mut w);
        sim.next_field += 8;
        sim.fields_meta.insert(
            extra_handle,
            common::managed_sim::SimFieldMeta {
                class: base.class,
                offset: base.offset,
                type_name: base.type_name.clone(),
                is_static: false,
            },
        );
    }
    let p = common::managed_sim::managed_payload(sim_of(&w));
    let (_, r) = w.run(Command::ArmManaged(p));
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::ArmCheckFailed));
}

#[test]
fn arm_managed_rejects_non_self_typed_singleton_field() {
    let mut w = world();
    let cls = sim_of(&w)
        .actions
        .singleton(SingletonKey::Inventory)
        .map(|s| s.class.clone())
        .unwrap();
    let ch =
        w.rt.classes
            .get(&(cls.image, cls.namespace, cls.name))
            .copied()
            .unwrap();
    w.rt.statics.insert(
        (ch, "Instance".to_owned()),
        StaticFieldRead {
            self_typed: false,
            object: None,
        },
    );
    let p = common::managed_sim::managed_payload(sim_of(&w));
    let (_, r) = w.run(Command::ArmManaged(p));
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::ArmCheckFailed));
}

#[test]
fn arm_managed_ok_with_null_singletons_but_commands_report_receiver_missing() {
    let mut w = world();
    for sk in SingletonKey::ALL {
        set_singleton_null(&mut w, sk);
    }
    let p = common::managed_sim::managed_payload(sim_of(&w));
    let (_, r) = w.run(Command::ArmManaged(p));
    assert_eq!(
        r.outcome,
        Outcome::Ok,
        "主菜单下单例为空也应允许 ArmManaged：{:?}",
        r.exception
    );
    let r2 = run_cmd(&mut w, Command::PickupGround { max_pickups: 4 });
    assert_eq!(r2.outcome, Outcome::Refused(RefusedReason::ReceiverMissing));
    let mode_l = sim_of(&w).constants.character_mode_local as u32;
    let r3 = run_cmd(
        &mut w,
        Command::ReconnectSlot {
            mode: mode_l,
            slot_index: 0,
        },
    );
    assert_eq!(r3.outcome, Outcome::Refused(RefusedReason::ReceiverMissing));
}

#[test]
fn arm_and_arm_managed_coexist_and_unload_clears_both() {
    let mut w = world();
    w.arm();
    let p = common::managed_sim::managed_payload(sim_of(&w));
    let (_, r) = w.run(Command::ArmManaged(p));
    assert_eq!(r.outcome, Outcome::Ok);
    assert!(r.armed && r.managed_armed);
    assert!(w.state.is_armed() && w.state.is_managed_armed());

    let (_, pr) = w.run(Command::Probe);
    assert_eq!(pr.outcome, Outcome::Ok);
    assert!(pr.armed && pr.managed_armed);

    let (_, un) = w.run(Command::Unload);
    assert_eq!(un.outcome, Outcome::Ok);
    assert!(!w.state.is_armed() && !w.state.is_managed_armed());
    assert!(w.state.managed().is_none());
}

#[test]
fn arm_managed_does_not_wipe_existing_armed_set_on_failure() {
    let mut w = world();
    w.arm();
    let mut p = common::managed_sim::managed_payload(sim_of(&w));
    p.managed.methods[0].code_sha256_16 = "0".repeat(32); // 组件进程内代码摘要核对失败
    let (_, r) = w.run(Command::ArmManaged(p));
    assert!(r.armed, "ArmManaged 失败不能清除已启用的批量集合");
    assert!(w.state.is_armed());
}

#[test]
fn only_arm_without_arm_managed_refuses_all_new_commands_without_invoke() {
    let mut w = world();
    w.arm();
    for cmd in all_native_commands() {
        let r = run_cmd(&mut w, cmd);
        assert_eq!(r.outcome, Outcome::Refused(RefusedReason::NotArmed));
        assert!(!r.managed_armed);
    }
    assert!(sim_of(&w).invoke_log.is_empty());
}

#[test]
fn managed_adapter_digest_mismatch_returns_arm_check_failed() {
    let mut w = armed_world();
    let mut req = w.request(Command::PickupGround { max_pickups: 2 });
    req.adapter_digest = [0xAB; 32];
    let (_, r) = w.run_request(&req);
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::ArmCheckFailed));
    assert!(sim_of(&w).invoke_log.is_empty());
}

#[test]
fn probe_rechecks_managed_and_clears_broken_managed_slot() {
    let mut w = armed_world();
    // 篡改已核对方法的运行时 token 使 Probe 重核对失败。
    let m0 = &sim_of(&w).actions.methods[0];
    let cls =
        w.rt.classes
            .get(&(
                m0.class.image.clone(),
                m0.class.namespace.clone(),
                m0.class.name.clone(),
            ))
            .copied()
            .unwrap();
    w.rt.method_mut(cls, m0.method.token).token += 5;
    let (_, pr) = w.run(Command::Probe);
    assert_eq!(pr.outcome, Outcome::Refused(RefusedReason::ArmCheckFailed));
    assert!(!pr.managed_armed);
    assert!(!w.state.is_managed_armed());
}

// ===================== 4.1 PickupGround =====================

#[test]
fn pickup_ground_empty_and_null_and_all_picked_return_noop() {
    let mut w = armed_world();
    let r = run_cmd(&mut w, Command::PickupGround { max_pickups: 8 });
    assert_eq!(r.outcome, Outcome::NoOp);
    assert_eq!((r.returned_a, r.returned_b), (0, 0));
    assert!(sim_of(&w).calls(ManagedKey::PickupDrop).is_empty());

    let gm = sim_of(&w).sing(SingletonKey::GameManager);
    sim_mut(&mut w).set_r(gm, FieldKey::GmGroundDrops, ObjectHandle(0));
    let r2 = run_cmd(&mut w, Command::PickupGround { max_pickups: 8 });
    assert_eq!(r2.outcome, Outcome::NoOp);

    // 已拾取列表不重复拾取。
    let mut w = armed_world();
    let d = sim_mut(&mut w).add_ground_drop();
    sim_mut(&mut w).set_b(d, FieldKey::LootDropPicked, true);
    let r3 = run_cmd(&mut w, Command::PickupGround { max_pickups: 8 });
    assert_eq!(r3.outcome, Outcome::NoOp);
}

#[test]
fn pickup_ground_stops_at_max_pickups() {
    let mut w = armed_world();
    let mut drops = Vec::new();
    for _ in 0..5 {
        drops.push(sim_mut(&mut w).add_ground_drop());
    }
    let r = run_cmd(&mut w, Command::PickupGround { max_pickups: 2 });
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!((r.returned_a, r.returned_b), (2, 0));
    let calls = sim_of(&w).calls(ManagedKey::PickupDrop);
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].receiver, Some(drops[0]));
    assert_eq!(calls[1].receiver, Some(drops[1]));
    assert_eq!(
        sim_of(&w).get_b(drops[2], FieldKey::LootDropPicked),
        Some(false)
    );
}

#[test]
fn pickup_ground_bag_full_native_keeps_items_and_component_does_not_loop() {
    let mut w = armed_world();
    sim_mut(&mut w).bag_full = true;
    let d0 = sim_mut(&mut w).add_ground_drop();
    sim_mut(&mut w).add_ground_drop();
    let r = run_cmd(&mut w, Command::PickupGround { max_pickups: 1 });
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!(sim_of(&w).calls(ManagedKey::PickupDrop).len(), 1);
    assert_eq!(sim_of(&w).get_b(d0, FieldKey::LootDropPicked), Some(false));
}

#[test]
fn pickup_ground_scene_busy_or_huge_list_refused_without_writes() {
    let mut w = armed_world();
    let gm = sim_of(&w).sing(SingletonKey::GameManager);
    sim_mut(&mut w).set_b(gm, FieldKey::GmSceneBusy, true);
    let r = run_cmd(&mut w, Command::PickupGround { max_pickups: 8 });
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::SceneBusy));

    let mut w = armed_world();
    let gm = sim_of(&w).sing(SingletonKey::GameManager);
    let list = sim_of(&w).get_r(gm, FieldKey::GmGroundDrops).unwrap();
    sim_mut(&mut w).list_size_override.insert(list.0, 300);
    let r2 = run_cmd(&mut w, Command::PickupGround { max_pickups: 8 });
    assert_eq!(r2.outcome, Outcome::Refused(RefusedReason::ReceiverMissing));
    assert!(sim_of(&w).calls(ManagedKey::PickupDrop).is_empty());
}

// ===================== 4.2 CarriageCollect =====================

#[test]
fn carriage_collect_only_reads_real_cargo_list() {
    let mut w = armed_world();
    let gm = sim_of(&w).sing(SingletonKey::GameManager);
    let carriage = sim_of(&w).get_r(gm, FieldKey::GmHorseCarriage).unwrap();
    // 真实载货列表为空；另一候选缓冲不放进来（组件没有该字段键）。
    let r = run_cmd(&mut w, Command::CarriageCollect { max_collect: 8 });
    assert_eq!(r.outcome, Outcome::NoOp);
    assert!(sim_of(&w).calls(ManagedKey::PickupDrop).is_empty());
    assert!(
        sim_of(&w)
            .get_r(carriage, FieldKey::CarriageCargoList)
            .is_some()
    );
}

#[test]
fn carriage_collect_filters_picked_and_prunes_once() {
    let mut w = armed_world();
    let d0 = sim_mut(&mut w).add_cargo_drop();
    let d1 = sim_mut(&mut w).add_cargo_drop();
    let d2 = sim_mut(&mut w).add_cargo_drop();
    sim_mut(&mut w).set_b(d1, FieldKey::LootDropPicked, true);
    let gm = sim_of(&w).sing(SingletonKey::GameManager);
    let carriage = sim_of(&w).get_r(gm, FieldKey::GmHorseCarriage).unwrap();
    let cargo_list = sim_of(&w)
        .get_r(carriage, FieldKey::CarriageCargoList)
        .unwrap();

    let r = run_cmd(&mut w, Command::CarriageCollect { max_collect: 16 });
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!(r.returned_a, 2);
    let picked = sim_of(&w).calls(ManagedKey::PickupDrop);
    assert_eq!(picked.len(), 2);
    assert_eq!(picked[0].receiver, Some(d0));
    assert_eq!(picked[1].receiver, Some(d2));
    let prunes = sim_of(&w).calls(ManagedKey::CarriagePrune);
    assert_eq!(prunes.len(), 1);
    assert_eq!(prunes[0].receiver, Some(carriage));
    // 剪枝移除已收取销毁的 d0/d2；d1 虽已被外部标记但对象仍存活（非销毁引用）予以保留。
    let (_, size_after) = sim_mut(&mut w).list_snapshot(cargo_list).unwrap();
    assert_eq!(size_after, 1);
}

#[test]
fn carriage_collect_respects_max_collect_and_stops_on_exception_without_prune() {
    let mut w = armed_world();
    for _ in 0..3 {
        sim_mut(&mut w).add_cargo_drop();
    }
    let r = run_cmd(&mut w, Command::CarriageCollect { max_collect: 1 });
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!(r.returned_a, 1);
    assert_eq!(sim_of(&w).calls(ManagedKey::PickupDrop).len(), 1);

    let mut w = armed_world();
    for _ in 0..3 {
        sim_mut(&mut w).add_cargo_drop();
    }
    sim_mut(&mut w).queue_throw(ManagedKey::PickupDrop, "拾取托管异常");
    let r2 = run_cmd(&mut w, Command::CarriageCollect { max_collect: 3 });
    assert_eq!(r2.outcome, Outcome::Failed(FailureReason::ManagedException));
    assert_eq!(r2.exception.as_deref(), Some("拾取托管异常"));
    assert_eq!(sim_of(&w).calls(ManagedKey::PickupDrop).len(), 1);
    assert!(sim_of(&w).calls(ManagedKey::CarriagePrune).is_empty());
}

#[test]
fn carriage_collect_inconsistent_list_refused() {
    let mut w = armed_world();
    sim_mut(&mut w).add_cargo_drop();
    let gm = sim_of(&w).sing(SingletonKey::GameManager);
    let carriage = sim_of(&w).get_r(gm, FieldKey::GmHorseCarriage).unwrap();
    let cargo_list = sim_of(&w)
        .get_r(carriage, FieldKey::CarriageCargoList)
        .unwrap();
    sim_mut(&mut w).list_size_override.insert(cargo_list.0, 99);
    let r = run_cmd(&mut w, Command::CarriageCollect { max_collect: 8 });
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::ReceiverMissing));
    assert!(sim_of(&w).calls(ManagedKey::PickupDrop).is_empty());
}

// ===================== 4.3 OpenNextChest =====================

#[test]
fn open_next_chest_skips_slot_locked_gen_locked_and_missing_gen_opens_first_valid_once() {
    let mut w = armed_world();
    let c = sim_of(&w).constants.clone();
    // 格 0：slot.Locked = true
    sim_mut(&mut w).add_inv_item(
        0,
        c.item_type_consumable,
        1,
        c.item_effect_open_chest,
        1,
        true,
        "u0",
    );
    // 格 1：gen.Locked = true
    let (_, _, _, g1) = sim_mut(&mut w).add_inv_item(
        1,
        c.item_type_consumable,
        1,
        c.item_effect_open_chest,
        1,
        false,
        "u1",
    );
    sim_mut(&mut w).set_b(g1, FieldKey::GenLocked, true);
    // 格 2：item_by_uid 查不到
    let (_, _, u2, _) = sim_mut(&mut w).add_inv_item(
        2,
        c.item_type_consumable,
        1,
        c.item_effect_open_chest,
        1,
        false,
        "u2",
    );
    sim_mut(&mut w).items_by_uid.remove(&u2.0);
    // 格 3：有效候选
    sim_mut(&mut w).add_inv_item(
        3,
        c.item_type_consumable,
        1,
        c.item_effect_open_chest,
        1,
        false,
        "u3",
    );
    // 格 4：另一个有效候选（本次不应被打开）
    sim_mut(&mut w).add_inv_item(
        4,
        c.item_type_consumable,
        1,
        c.item_effect_open_chest,
        1,
        false,
        "u4",
    );

    let r = run_cmd(
        &mut w,
        Command::OpenNextChest {
            min_slot_plus_one: 0,
        },
    );
    assert_eq!(r.outcome, Outcome::Ok, "{:?}", r.exception);
    assert_eq!((r.returned_a, r.returned_b), (3, 1));
    let opens = sim_of(&w).calls(ManagedKey::OpenChest);
    assert_eq!(opens.len(), 1);
    assert_eq!(
        opens[0].args,
        vec![Arg::Int32(3), Arg::Bool(false), Arg::Ref(ObjectHandle(0))]
    );
    assert_eq!(opens[0].ret, ReturnKind::Bool);
}

#[test]
fn open_next_chest_open_false_maps_to_cooldown_refused() {
    let mut w = armed_world();
    let c = sim_of(&w).constants.clone();
    sim_mut(&mut w).add_inv_item(
        7,
        c.item_type_consumable,
        1,
        c.item_effect_open_chest,
        1,
        false,
        "cu7",
    );
    sim_mut(&mut w).queue_ret(ManagedKey::OpenChest, Value::Bool(false));
    let r = run_cmd(
        &mut w,
        Command::OpenNextChest {
            min_slot_plus_one: 0,
        },
    );
    assert_eq!(
        r.outcome,
        Outcome::Refused(RefusedReason::CooldownOrNotReady)
    );
    assert_eq!((r.returned_a, r.returned_b), (7, 0));
    assert_eq!(sim_of(&w).calls(ManagedKey::OpenChest).len(), 1);
}

#[test]
fn open_next_chest_no_candidate_noop_and_respects_start_index() {
    let mut w = armed_world();
    let c = sim_of(&w).constants.clone();
    sim_mut(&mut w).add_inv_item(
        0,
        c.item_type_consumable,
        1,
        c.item_effect_open_chest,
        1,
        false,
        "c0",
    );
    sim_mut(&mut w).add_inv_item(1, 99, 1, 99, 1, false, "sword");
    let r = run_cmd(
        &mut w,
        Command::OpenNextChest {
            min_slot_plus_one: 1,
        },
    );
    assert_eq!(r.outcome, Outcome::NoOp);
    assert!(sim_of(&w).calls(ManagedKey::OpenChest).is_empty());
}

#[test]
fn open_next_chest_gen_locked_unreadable_skips_conservatively() {
    let mut w = armed_world();
    let c = sim_of(&w).constants.clone();
    let (_, _, _, g) = sim_mut(&mut w).add_inv_item(
        2,
        c.item_type_consumable,
        1,
        c.item_effect_open_chest,
        1,
        false,
        "ck",
    );
    sim_mut(&mut w).set_b_opt(g, FieldKey::GenLocked, None);
    let r = run_cmd(
        &mut w,
        Command::OpenNextChest {
            min_slot_plus_one: 0,
        },
    );
    assert_eq!(r.outcome, Outcome::NoOp);
    assert!(sim_of(&w).calls(ManagedKey::OpenChest).is_empty());
}

#[test]
fn open_next_chest_item_by_uid_exception_stops_before_any_open() {
    let mut w = armed_world();
    let c = sim_of(&w).constants.clone();
    sim_mut(&mut w).add_inv_item(
        2,
        c.item_type_consumable,
        1,
        c.item_effect_open_chest,
        1,
        false,
        "ce",
    );
    sim_mut(&mut w).queue_throw(ManagedKey::ItemByUid, "查表异常");
    let r = run_cmd(
        &mut w,
        Command::OpenNextChest {
            min_slot_plus_one: 0,
        },
    );
    assert_eq!(r.outcome, Outcome::Failed(FailureReason::ManagedException));
    assert!(sim_of(&w).calls(ManagedKey::OpenChest).is_empty());
}

// ===================== 4.4 ReturnTown =====================

#[test]
fn return_town_already_in_town_noop_and_casting_noop_b2() {
    let mut w = armed_world();
    let r = run_cmd(&mut w, Command::ReturnTown { mode: 0 });
    assert_eq!(r.outcome, Outcome::NoOp);
    assert_eq!((r.returned_a, r.returned_b), (0, 0));
    assert!(sim_of(&w).calls(ManagedKey::ReturnTown).is_empty());

    let tps = sim_of(&w).sing(SingletonKey::TownPortal);
    sim_mut(&mut w).set_b(tps, FieldKey::PortalCasting, true);
    let r2 = run_cmd(&mut w, Command::ReturnTown { mode: 0 });
    assert_eq!(r2.outcome, Outcome::NoOp);
    assert_eq!((r2.returned_a, r2.returned_b), (0, 2));
    assert!(sim_of(&w).calls(ManagedKey::ReturnTown).is_empty());
}

#[test]
fn set_auto_run_writes_verifies_and_rejects_invalid_mode() {
    let mut w = armed_world();
    sim_mut(&mut w).auto_run_mode = 2;
    // 非法模式 3：协议层编码即拒绝，不进组件 invoke。
    let mut shm = [0u8; deskrawl_exec_proto::SHM_SIZE];
    assert!(
        deskrawl_exec_proto::Request {
            command: Command::SetAutoRun { mode: 3 },
            adapter_digest: [0; 32],
            expected_signature: 0,
            deadline_ms: 0,
        }
        .encode(&mut shm)
        .is_err()
    );
    assert_eq!(sim_of(&w).calls(ManagedKey::SetAutoRun).len(), 0);

    // 2 -> 0：Ok，写入并回读为 0。
    let r = run_cmd(&mut w, Command::SetAutoRun { mode: 0 });
    assert_eq!(r.outcome, Outcome::Ok, "{:?}", r.exception);
    assert_eq!((r.returned_a, r.returned_b), (0, 1));
    assert_eq!(sim_of(&w).auto_run_mode, 0);
    assert_eq!(sim_of(&w).calls(ManagedKey::GetAutoRun).len(), 2);
    assert_eq!(sim_of(&w).calls(ManagedKey::SetAutoRun).len(), 1);

    // 已是 0：NoOp，不再调 setter。
    let r2 = run_cmd(&mut w, Command::SetAutoRun { mode: 0 });
    assert_eq!(r2.outcome, Outcome::NoOp);
    assert_eq!((r2.returned_a, r2.returned_b), (0, 0));
    assert_eq!(sim_of(&w).calls(ManagedKey::SetAutoRun).len(), 1);
}

#[test]
fn return_town_suppresses_auto_run_before_channel_and_while_channeling() {
    let mut w = armed_world();
    let c = sim_of(&w).constants.clone();
    let area = sim_of(&w).sing(SingletonKey::AreaManager);
    sim_mut(&mut w).set_i(area, FieldKey::AreaGameArea, c.game_area_combat);
    sim_mut(&mut w).auto_run_mode = 2;

    let r = run_cmd(&mut w, Command::ReturnTown { mode: 0 });
    assert_eq!(r.outcome, Outcome::Ok, "{:?}", r.exception);
    assert_eq!(
        sim_of(&w).auto_run_mode,
        0,
        "发起读条前必须把自动推进压为 Off"
    );
    // SetAutoRun 必须先于 ReturnTown 调用（结算倒计时不会在回城读条途中跳图）。
    let log = &sim_of(&w).invoke_log;
    let pos_set = log
        .iter()
        .position(|e| e.key == Some(ManagedKey::SetAutoRun))
        .expect("应调用 SetAutoRun");
    let pos_rt = log
        .iter()
        .position(|e| e.key == Some(ManagedKey::ReturnTown))
        .expect("应调用 ReturnTown");
    assert!(pos_set < pos_rt, "SetAutoRun 必须先于 ReturnTown 调用");

    // 已在读条中：即使自动推进又被打开，ReturnTown 返回 NoOp 前也会把它压回 Off。
    sim_mut(&mut w).auto_run_mode = 1;
    let r2 = run_cmd(&mut w, Command::ReturnTown { mode: 0 });
    assert_eq!(r2.outcome, Outcome::NoOp);
    assert_eq!((r2.returned_a, r2.returned_b), (0, 2));
    assert_eq!(
        sim_of(&w).auto_run_mode,
        0,
        "读条中 NoOp 分支也要关掉自动推进"
    );
}

#[test]
fn return_town_in_combat_starts_cast_or_refuses_when_native_false() {
    let mut w = armed_world();
    let c = sim_of(&w).constants.clone();
    let area = sim_of(&w).sing(SingletonKey::AreaManager);
    sim_mut(&mut w).set_i(area, FieldKey::AreaGameArea, c.game_area_combat);
    let r = run_cmd(&mut w, Command::ReturnTown { mode: 0 });
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!((r.returned_a, r.returned_b), (1, 1));
    assert_eq!(sim_of(&w).calls(ManagedKey::ReturnTown).len(), 1);

    let mut w = armed_world();
    let area = sim_of(&w).sing(SingletonKey::AreaManager);
    sim_mut(&mut w).set_i(area, FieldKey::AreaGameArea, c.game_area_combat);
    sim_mut(&mut w).queue_ret(ManagedKey::ReturnTown, Value::Bool(false));
    let r2 = run_cmd(&mut w, Command::ReturnTown { mode: 0 });
    assert_eq!(
        r2.outcome,
        Outcome::Refused(RefusedReason::CooldownOrNotReady)
    );
}

#[test]
fn return_town_mode1_cancels_cast_even_when_scene_busy_and_noop_when_idle() {
    let mut w = armed_world();
    let tps = sim_of(&w).sing(SingletonKey::TownPortal);
    sim_mut(&mut w).set_b(tps, FieldKey::PortalCasting, true);
    let gm = sim_of(&w).sing(SingletonKey::GameManager);
    sim_mut(&mut w).set_b(gm, FieldKey::GmSceneBusy, true);
    let r = run_cmd(&mut w, Command::ReturnTown { mode: 1 });
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!((r.returned_a, r.returned_b), (1, 0));
    assert_eq!(sim_of(&w).calls(ManagedKey::CancelPortal).len(), 1);
    assert_eq!(sim_of(&w).get_b(tps, FieldKey::PortalCasting), Some(false));

    let r2 = run_cmd(&mut w, Command::ReturnTown { mode: 1 });
    assert_eq!(r2.outcome, Outcome::NoOp);
    assert_eq!(sim_of(&w).calls(ManagedKey::CancelPortal).len(), 1);
}

#[test]
fn return_town_mode0_refuses_cloud_pending_or_scene_busy_without_call() {
    let mut w = armed_world();
    let area = sim_of(&w).sing(SingletonKey::AreaManager);
    let c = sim_of(&w).constants.clone();
    sim_mut(&mut w).set_i(area, FieldKey::AreaGameArea, c.game_area_combat);
    sim_mut(&mut w).cloud_pending = true;
    let r = run_cmd(&mut w, Command::ReturnTown { mode: 0 });
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::SceneBusy));
    assert!(sim_of(&w).calls(ManagedKey::ReturnTown).is_empty());
}

// ===================== 4.5 EnterMap =====================

#[test]
fn enter_map_normal_map_happy_and_entry_ok_false_blocks_travel() {
    let mut w = armed_world();
    sim_mut(&mut w).add_map("Forest_1", 1);
    let r = run_cmd(
        &mut w,
        Command::EnterMap {
            map_id: "Forest_1".to_owned(),
            mythic_tier: 0,
            require_town: true,
        },
    );
    assert_eq!(r.outcome, Outcome::Ok, "{:?}", r.exception);
    assert_eq!((r.returned_a, r.returned_b), (1, 1));
    assert_eq!(sim_of(&w).calls(ManagedKey::MapEntryOk).len(), 1);
    assert_eq!(sim_of(&w).calls(ManagedKey::TravelToMap).len(), 1);

    sim_mut(&mut w).queue_ret(ManagedKey::MapEntryOk, Value::Bool(false));
    let r2 = run_cmd(
        &mut w,
        Command::EnterMap {
            map_id: "Forest_1".to_owned(),
            mythic_tier: 0,
            require_town: true,
        },
    );
    assert_eq!(
        r2.outcome,
        Outcome::Refused(RefusedReason::EntryRequirementsFailed)
    );
    assert_eq!(
        sim_of(&w).calls(ManagedKey::TravelToMap).len(),
        1,
        "材料不足时绝不调 travel_to_map"
    );
}

#[test]
fn enter_map_travel_false_and_missing_map_and_non_mythic_tier_refused() {
    let mut w = armed_world();
    sim_mut(&mut w).add_map("Forest_1", 1);
    sim_mut(&mut w).queue_ret(ManagedKey::TravelToMap, Value::Bool(false));
    let r = run_cmd(
        &mut w,
        Command::EnterMap {
            map_id: "Forest_1".to_owned(),
            mythic_tier: 0,
            require_town: true,
        },
    );
    assert_eq!(
        r.outcome,
        Outcome::Refused(RefusedReason::EntryRequirementsFailed)
    );

    let r2 = run_cmd(
        &mut w,
        Command::EnterMap {
            map_id: "NoSuchMap".to_owned(),
            mythic_tier: 0,
            require_town: true,
        },
    );
    assert_eq!(r2.outcome, Outcome::Refused(RefusedReason::ItemNotFound));

    let r3 = run_cmd(
        &mut w,
        Command::EnterMap {
            map_id: "Forest_1".to_owned(),
            mythic_tier: 2,
            require_town: true,
        },
    );
    assert_eq!(
        r3.outcome,
        Outcome::Refused(RefusedReason::EntryRequirementsFailed)
    );
}

#[test]
fn enter_map_mythic_boundaries_and_unlock_and_readback() {
    let c = {
        let w = world();
        sim_of(&w).constants.clone()
    };
    for tier in [1u32, 100u32] {
        let mut w = armed_world();
        sim_mut(&mut w).add_map("MythicA", c.combat_map_type_mythic);
        let r = run_cmd(
            &mut w,
            Command::EnterMap {
                map_id: "MythicA".to_owned(),
                mythic_tier: tier,
                require_town: true,
            },
        );
        assert_eq!(
            r.outcome,
            Outcome::Ok,
            "tier={tier} 应可入：{:?}",
            r.exception
        );
        assert_eq!(r.returned_a, tier as i32);
    }

    let mut w = armed_world();
    sim_mut(&mut w).add_map("MythicA", c.combat_map_type_mythic);
    // tier 0 对神话图非法 → EntryRequirementsFailed。
    let r0 = run_cmd(
        &mut w,
        Command::EnterMap {
            map_id: "MythicA".to_owned(),
            mythic_tier: 0,
            require_town: true,
        },
    );
    assert_eq!(
        r0.outcome,
        Outcome::Refused(RefusedReason::EntryRequirementsFailed)
    );
    // tier 101 由协议粗筛拒绝（Command::validate_params）。
    assert!(
        Command::EnterMap {
            map_id: "MythicA".to_owned(),
            mythic_tier: 101,
            require_town: true,
        }
        .validate_params()
        .is_err()
    );

    // 层数未解锁 → 拒绝且不调 enter_mythic_map。
    sim_mut(&mut w).queue_ret(ManagedKey::MythicTierUnlocked, Value::Bool(false));
    let ru = run_cmd(
        &mut w,
        Command::EnterMap {
            map_id: "MythicA".to_owned(),
            mythic_tier: 20,
            require_town: true,
        },
    );
    assert_eq!(
        ru.outcome,
        Outcome::Refused(RefusedReason::EntryRequirementsFailed)
    );
    assert!(sim_of(&w).calls(ManagedKey::EnterMythicMap).is_empty());

    // 原生调用返回但层数未写入 → NativeRejected。
    sim_mut(&mut w).queue_ret(ManagedKey::EnterMythicMap, Value::Void);
    let rr = run_cmd(
        &mut w,
        Command::EnterMap {
            map_id: "MythicA".to_owned(),
            mythic_tier: 20,
            require_town: true,
        },
    );
    assert_eq!(rr.outcome, Outcome::Failed(FailureReason::NativeRejected));
    assert_eq!(sim_of(&w).calls(ManagedKey::EnterMythicMap).len(), 1);
}

#[test]
fn enter_map_unclaimed_loot_and_wrong_area_and_casting_refused() {
    let mut w = armed_world();
    sim_mut(&mut w).add_map("Forest_1", 1);
    sim_mut(&mut w).add_ground_drop();
    let r = run_cmd(
        &mut w,
        Command::EnterMap {
            map_id: "Forest_1".to_owned(),
            mythic_tier: 0,
            require_town: true,
        },
    );
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::UnclaimedLoot));
    assert!(sim_of(&w).calls(ManagedKey::TravelToMap).is_empty());

    let mut w = armed_world();
    sim_mut(&mut w).add_map("Forest_1", 1);
    let area = sim_of(&w).sing(SingletonKey::AreaManager);
    let c = sim_of(&w).constants.clone();
    sim_mut(&mut w).set_i(area, FieldKey::AreaGameArea, c.game_area_combat);
    let r2 = run_cmd(
        &mut w,
        Command::EnterMap {
            map_id: "Forest_1".to_owned(),
            mythic_tier: 0,
            require_town: true,
        },
    );
    assert_eq!(
        r2.outcome,
        Outcome::Refused(RefusedReason::WrongGameStateOrArea)
    );

    // require_town=false 允许在战斗区域发起普通图。
    let r3 = run_cmd(
        &mut w,
        Command::EnterMap {
            map_id: "Forest_1".to_owned(),
            mythic_tier: 0,
            require_town: false,
        },
    );
    assert_eq!(r3.outcome, Outcome::Ok);
}

// ===================== 4.6 SetDifficulty =====================

#[test]
fn set_difficulty_noop_locked_success_and_native_rejected() {
    let mut w = armed_world();
    sim_mut(&mut w).set_static_i(FieldKey::SelectedDifficulty, 2);
    sim_mut(&mut w).set_static_i(FieldKey::MaxDifficulty, 4);
    let noop = run_cmd(&mut w, Command::SetDifficulty { difficulty: 2 });
    assert_eq!(noop.outcome, Outcome::NoOp);
    assert_eq!((noop.returned_a, noop.returned_b), (2, 0));
    assert!(sim_of(&w).calls(ManagedKey::SetDifficulty).is_empty());

    let locked = run_cmd(&mut w, Command::SetDifficulty { difficulty: 5 });
    assert_eq!(
        locked.outcome,
        Outcome::Refused(RefusedReason::DifficultyLocked)
    );

    let ok = run_cmd(&mut w, Command::SetDifficulty { difficulty: 3 });
    assert_eq!(ok.outcome, Outcome::Ok);
    assert_eq!((ok.returned_a, ok.returned_b), (3, 1));
    assert_eq!(sim_of(&w).calls(ManagedKey::SetDifficulty).len(), 1);
    assert_eq!(
        sim_of(&w).calls(ManagedKey::SetDifficulty)[0].args,
        vec![Arg::Int32(3)]
    );

    sim_mut(&mut w).queue_ret(ManagedKey::SetDifficulty, Value::Void);
    let rej = run_cmd(&mut w, Command::SetDifficulty { difficulty: 4 });
    assert_eq!(rej.outcome, Outcome::Failed(FailureReason::NativeRejected));
}

// ===================== 4.7 EquipItem =====================

fn setup_equip() -> (World, ObjectHandle, ObjectHandle, ObjectHandle) {
    let mut w = armed_world();
    let c = sim_of(&w).constants.clone();
    let (_, item, uid, gen_obj) =
        sim_mut(&mut w).add_inv_item(5, c.item_type_equipment, 2, 0, 1, false, "eq_uid_5");
    (w, item, uid, gen_obj)
}

#[test]
fn equip_item_rejects_divine_locked_count_and_item_type_without_writes() {
    let c = {
        let w = world();
        sim_of(&w).constants.clone()
    };
    // 神圣装备无论如何拒绝。
    let (mut w, _, _, _) = setup_equip();
    let slot5 = slot5_of(&w, 5);
    let item_h = sim_of(&w).get_r(slot5, FieldKey::InvSlotItem).unwrap();
    sim_mut(&mut w).set_i(item_h, FieldKey::ItemRarity, c.item_rarity_divine);
    let r = run_cmd(
        &mut w,
        Command::EquipItem {
            equip_slot_id: 2,
            src_index: 5,
        },
    );
    assert_eq!(
        r.outcome,
        Outcome::Refused(RefusedReason::LockedOrProtected)
    );
    assert!(sim_of(&w).calls(ManagedKey::EquipWrite).is_empty());

    // 锁定源格。
    let (mut w, _, _, _) = setup_equip();
    let s5 = slot5_of(&w, 5);
    sim_mut(&mut w).set_b(s5, FieldKey::InvSlotLocked, true);
    let r = run_cmd(
        &mut w,
        Command::EquipItem {
            equip_slot_id: 2,
            src_index: 5,
        },
    );
    assert_eq!(
        r.outcome,
        Outcome::Refused(RefusedReason::LockedOrProtected)
    );

    // Count != 1。
    for cnt in [0, 2] {
        let (mut w, _, _, _) = setup_equip();
        let s5 = slot5_of(&w, 5);
        sim_mut(&mut w).set_i(s5, FieldKey::InvSlotCount, cnt);
        let r = run_cmd(
            &mut w,
            Command::EquipItem {
                equip_slot_id: 2,
                src_index: 5,
            },
        );
        assert_eq!(
            r.outcome,
            Outcome::Refused(RefusedReason::LockedOrProtected)
        );
        assert!(sim_of(&w).calls(ManagedKey::EquipWrite).is_empty());
    }

    // 非装备类型。
    let (mut w, _, _, _) = setup_equip();
    let it5 = item_of(&w, 5);
    sim_mut(&mut w).set_i(it5, FieldKey::ItemType, c.item_type_consumable);
    let r = run_cmd(
        &mut w,
        Command::EquipItem {
            equip_slot_id: 2,
            src_index: 5,
        },
    );
    assert_eq!(
        r.outcome,
        Outcome::Refused(RefusedReason::LockedOrProtected)
    );
}

fn slot5_of(w: &World, idx: usize) -> ObjectHandle {
    let arr = sim_of(w)
        .get_r(
            sim_of(w).sing(SingletonKey::Inventory),
            FieldKey::InventorySlots,
        )
        .unwrap();
    sim_of(w).arrays[&arr.0][idx]
}

fn item_of(w: &World, idx: usize) -> ObjectHandle {
    sim_of(w)
        .get_r(slot5_of(w, idx), FieldKey::InvSlotItem)
        .unwrap()
}

#[test]
fn equip_item_all_six_native_checks_and_reverse_bools_block_writes() {
    // 4 个正向布尔各自 false。
    for k in [
        ManagedKey::EquipFit,
        ManagedKey::EquipSlotUnlocked,
        ManagedKey::EquipLevelOk,
        ManagedKey::EquipClassOk,
    ] {
        let (mut w, _, _, _) = setup_equip();
        sim_mut(&mut w).equip_checks.insert(k, false);
        let r = run_cmd(
            &mut w,
            Command::EquipItem {
                equip_slot_id: 2,
                src_index: 5,
            },
        );
        assert_eq!(
            r.outcome,
            Outcome::Refused(RefusedReason::LockedOrProtected),
            "{k:?}"
        );
        assert!(
            sim_of(&w).calls(ManagedKey::EquipWrite).is_empty(),
            "{k:?} 不得写装备字典"
        );
        assert!(sim_of(&w).calls(ManagedKey::InventoryClear).is_empty());
    }
    // 黑雾反向布尔 true 拒绝。
    let (mut w, _, _, _) = setup_equip();
    sim_mut(&mut w).black_mist_hidden = true;
    let r = run_cmd(
        &mut w,
        Command::EquipItem {
            equip_slot_id: 2,
            src_index: 5,
        },
    );
    assert_eq!(
        r.outcome,
        Outcome::Refused(RefusedReason::LockedOrProtected)
    );
    assert!(sim_of(&w).calls(ManagedKey::EquipWrite).is_empty());

    // 戒指冲突反向布尔 true 拒绝。
    let (mut w, _, _, _) = setup_equip();
    sim_mut(&mut w).ring_conflict = true;
    let r = run_cmd(
        &mut w,
        Command::EquipItem {
            equip_slot_id: 2,
            src_index: 5,
        },
    );
    assert_eq!(
        r.outcome,
        Outcome::Refused(RefusedReason::LockedOrProtected)
    );
    assert!(sim_of(&w).calls(ManagedKey::EquipWrite).is_empty());

    // 部位映射 None / 实例锁定 / 越界 / 非城镇。
    let (mut w, _, _, _) = setup_equip();
    sim_mut(&mut w).slot_to_type.insert(2, 0);
    let r = run_cmd(
        &mut w,
        Command::EquipItem {
            equip_slot_id: 2,
            src_index: 5,
        },
    );
    assert_eq!(
        r.outcome,
        Outcome::Refused(RefusedReason::LockedOrProtected)
    );

    let (mut w, _, _, g) = setup_equip();
    sim_mut(&mut w).set_b(g, FieldKey::GenLocked, true);
    let r = run_cmd(
        &mut w,
        Command::EquipItem {
            equip_slot_id: 2,
            src_index: 5,
        },
    );
    assert_eq!(
        r.outcome,
        Outcome::Refused(RefusedReason::LockedOrProtected)
    );

    let (mut w, _, _, _) = setup_equip();
    let r = run_cmd(
        &mut w,
        Command::EquipItem {
            equip_slot_id: 2,
            src_index: 999,
        },
    );
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::ItemNotFound));

    let (mut w, _, _, _) = setup_equip();
    let area = sim_of(&w).sing(SingletonKey::AreaManager);
    let c = sim_of(&w).constants.clone();
    sim_mut(&mut w).set_i(area, FieldKey::AreaGameArea, c.game_area_combat);
    let r = run_cmd(
        &mut w,
        Command::EquipItem {
            equip_slot_id: 2,
            src_index: 5,
        },
    );
    assert_eq!(
        r.outcome,
        Outcome::Refused(RefusedReason::WrongGameStateOrArea)
    );
    assert!(sim_of(&w).calls(ManagedKey::EquipFit).is_empty());
}

#[test]
fn equip_item_full_chain_empty_old_slot_and_occupied_old_slot() {
    // 原槽为空 → returned_b = 2，不调 inventory_add。
    let (mut w, item, uid, _) = setup_equip();
    let r = run_cmd(
        &mut w,
        Command::EquipItem {
            equip_slot_id: 2,
            src_index: 5,
        },
    );
    assert_eq!(r.outcome, Outcome::Ok, "{:?}", r.exception);
    assert_eq!((r.returned_a, r.returned_b), (2, 2));
    let ew = sim_of(&w).calls(ManagedKey::EquipWrite);
    assert_eq!(ew.len(), 1);
    assert_eq!(
        ew[0].args,
        vec![Arg::Ref(item), Arg::Int32(2), Arg::Ref(uid)]
    );
    assert_eq!(sim_of(&w).calls(ManagedKey::InventoryClear).len(), 1);
    assert_eq!(
        sim_of(&w).calls(ManagedKey::InventoryClear)[0].args,
        vec![Arg::Int32(5)]
    );
    assert!(sim_of(&w).calls(ManagedKey::InventoryAdd).is_empty());

    // 原槽有旧装 → returned_b = 1，inventory_add 收到 (old_item, 1, old_uid)。
    let (mut w, new_item, _, _) = setup_equip();
    let old_item = sim_mut(&mut w).spawn();
    let old_uid = sim_mut(&mut w).text_handle("old_uid_str");
    sim_mut(&mut w).equip_slots.insert(2, (old_item, old_uid));
    let r2 = run_cmd(
        &mut w,
        Command::EquipItem {
            equip_slot_id: 2,
            src_index: 5,
        },
    );
    assert_eq!(r2.outcome, Outcome::Ok, "{:?}", r2.exception);
    assert_eq!((r2.returned_a, r2.returned_b), (2, 1));
    let adds = sim_of(&w).calls(ManagedKey::InventoryAdd);
    assert_eq!(adds.len(), 1);
    assert_eq!(
        adds[0].args,
        vec![Arg::Ref(old_item), Arg::Int32(1), Arg::Ref(old_uid)]
    );
    assert_ne!(new_item, old_item);
}

#[test]
fn equip_item_step3_verify_failure_never_clears_or_adds() {
    let (mut w, _, _, _) = setup_equip();
    let old_item = sim_mut(&mut w).spawn();
    let old_uid = sim_mut(&mut w).text_handle("old_u");
    sim_mut(&mut w).equip_slots.insert(2, (old_item, old_uid));
    // 脚本返回旧装指针但不执行字典写入 → 第 3 步同回调回读 item 不一致。
    sim_mut(&mut w).queue_ret(ManagedKey::EquipWrite, Value::Object(old_item));
    let r = run_cmd(
        &mut w,
        Command::EquipItem {
            equip_slot_id: 2,
            src_index: 5,
        },
    );
    assert_eq!(r.outcome, Outcome::Failed(FailureReason::NativeRejected));
    assert_eq!(r.returned_b, 1);
    assert!(sim_of(&w).calls(ManagedKey::InventoryClear).is_empty());
    assert!(sim_of(&w).calls(ManagedKey::InventoryAdd).is_empty());
}

#[test]
fn equip_item_inventory_clear_exception_aborts_before_inventory_add() {
    let (mut w, _, _, _) = setup_equip();
    let old_item = sim_mut(&mut w).spawn();
    let old_uid = sim_mut(&mut w).text_handle("old_u2");
    sim_mut(&mut w).equip_slots.insert(2, (old_item, old_uid));
    sim_mut(&mut w).queue_throw(ManagedKey::InventoryClear, "清格异常注入");
    let r = run_cmd(
        &mut w,
        Command::EquipItem {
            equip_slot_id: 2,
            src_index: 5,
        },
    );
    assert_eq!(r.outcome, Outcome::Failed(FailureReason::ManagedException));
    assert_eq!(r.exception.as_deref(), Some("清格异常注入"));
    assert_eq!(r.returned_b, 3);
    assert_eq!(sim_of(&w).calls(ManagedKey::EquipWrite).len(), 1);
    assert_eq!(sim_of(&w).calls(ManagedKey::InventoryClear).len(), 1);
    assert!(sim_of(&w).calls(ManagedKey::InventoryAdd).is_empty());
}

#[test]
fn equip_item_inventory_add_false_reports_partial_equip_once() {
    let (mut w, _, _, _) = setup_equip();
    let old_item = sim_mut(&mut w).spawn();
    let old_uid = sim_mut(&mut w).text_handle("old_u3");
    sim_mut(&mut w).equip_slots.insert(2, (old_item, old_uid));
    sim_mut(&mut w).queue_ret(ManagedKey::InventoryAdd, Value::Bool(false));
    let r = run_cmd(
        &mut w,
        Command::EquipItem {
            equip_slot_id: 2,
            src_index: 5,
        },
    );
    assert_eq!(r.outcome, Outcome::Failed(FailureReason::PartialEquip));
    assert_eq!((r.returned_a, r.returned_b), (2, 4));
    assert_eq!(r.before_signature, BEFORE_SIG);
    assert_eq!(r.after_signature, BEFORE_SIG);
    assert_eq!(sim_of(&w).calls(ManagedKey::InventoryAdd).len(), 1);
    assert_eq!(sim_of(&w).calls(ManagedKey::EquipWrite).len(), 1);
}

// ===================== 4.8 MythicAdvance =====================

#[test]
fn mythic_advance_guard_and_cloud_checks_and_success_and_unset_guard() {
    let mut w = armed_world();
    let ui = sim_of(&w).sing(SingletonKey::MythicCompletionUi);
    sim_mut(&mut w).set_b(ui, FieldKey::MythicPanelGuard, true);
    let r = run_cmd(&mut w, Command::MythicAdvance { next_tier: true });
    assert_eq!(
        r.outcome,
        Outcome::Refused(RefusedReason::CooldownOrNotReady)
    );
    assert!(sim_of(&w).calls(ManagedKey::MythicResultAction).is_empty());

    let mut w = armed_world();
    sim_mut(&mut w).cloud_pending = true;
    let r2 = run_cmd(&mut w, Command::MythicAdvance { next_tier: true });
    assert_eq!(r2.outcome, Outcome::Refused(RefusedReason::SceneBusy));
    assert!(sim_of(&w).calls(ManagedKey::MythicResultAction).is_empty());

    let mut w = armed_world();
    let r3 = run_cmd(&mut w, Command::MythicAdvance { next_tier: false });
    assert_eq!(r3.outcome, Outcome::Ok);
    assert_eq!((r3.returned_a, r3.returned_b), (0, 1));
    assert_eq!(sim_of(&w).calls(ManagedKey::MythicResultAction).len(), 1);
    assert_eq!(
        sim_of(&w).calls(ManagedKey::MythicResultAction)[0].args,
        vec![Arg::Bool(false)]
    );

    let mut w = armed_world();
    sim_mut(&mut w).queue_ret(ManagedKey::MythicResultAction, Value::Void);
    let r4 = run_cmd(&mut w, Command::MythicAdvance { next_tier: true });
    assert_eq!(
        r4.outcome,
        Outcome::Refused(RefusedReason::CooldownOrNotReady)
    );
    assert_eq!((r4.returned_a, r4.returned_b), (1, 0));
}

// ===================== 4.9 RecoverDeath =====================

#[test]
fn recover_death_requires_dead_state_and_routes_by_retreat() {
    let mut w = armed_world();
    let pc = sim_of(&w)
        .get_r(
            sim_of(&w).sing(SingletonKey::GameManager),
            FieldKey::GmPlayerController,
        )
        .unwrap();
    sim_mut(&mut w).set_i(pc, FieldKey::PcState, 0);
    let r = run_cmd(&mut w, Command::RecoverDeath { retreat: false });
    assert_eq!(
        r.outcome,
        Outcome::Refused(RefusedReason::CooldownOrNotReady)
    );
    assert!(sim_of(&w).calls(ManagedKey::ReviveRestart).is_empty());

    let c = sim_of(&w).constants.clone();
    sim_mut(&mut w).set_i(pc, FieldKey::PcState, c.player_state_dead);
    let r1 = run_cmd(&mut w, Command::RecoverDeath { retreat: false });
    assert_eq!(r1.outcome, Outcome::Ok);
    assert_eq!((r1.returned_a, r1.returned_b), (0, 1));
    assert_eq!(sim_of(&w).calls(ManagedKey::ReviveRestart).len(), 1);
    assert!(sim_of(&w).calls(ManagedKey::DeathReturnTown).is_empty());

    let mut w = armed_world();
    let pc = sim_of(&w)
        .get_r(
            sim_of(&w).sing(SingletonKey::GameManager),
            FieldKey::GmPlayerController,
        )
        .unwrap();
    let c2 = sim_of(&w).constants.clone();
    sim_mut(&mut w).set_i(pc, FieldKey::PcState, c2.player_state_dead);
    let r2 = run_cmd(&mut w, Command::RecoverDeath { retreat: true });
    assert_eq!(r2.outcome, Outcome::Ok);
    assert_eq!((r2.returned_a, r2.returned_b), (1, 1));
    assert_eq!(sim_of(&w).calls(ManagedKey::DeathReturnTown).len(), 1);
    assert!(sim_of(&w).calls(ManagedKey::ReviveRestart).is_empty());
}

// ===================== 4.10 ReconnectSlot =====================

#[test]
fn reconnect_slot_menu_busy_session_and_slot_checks() {
    // 非主菜单拒绝。
    let mut w = armed_world();
    let r = run_cmd(
        &mut w,
        Command::ReconnectSlot {
            mode: 0,
            slot_index: 1,
        },
    );
    assert_eq!(
        r.outcome,
        Outcome::Refused(RefusedReason::WrongGameStateOrArea)
    );
    assert!(sim_of(&w).calls(ManagedKey::ReconnectLoadSlot).is_empty());

    // 主菜单但进游戏忙。
    let mut w = armed_world();
    let gm = sim_of(&w).sing(SingletonKey::GameManager);
    let c = sim_of(&w).constants.clone();
    sim_mut(&mut w).set_i(gm, FieldKey::GmGameState, c.game_state_main_menu);
    sim_mut(&mut w).set_b(gm, FieldKey::GmEnterGameBusy, true);
    let r2 = run_cmd(
        &mut w,
        Command::ReconnectSlot {
            mode: 0,
            slot_index: 1,
        },
    );
    assert_eq!(r2.outcome, Outcome::Refused(RefusedReason::SceneBusy));
    assert!(sim_of(&w).calls(ManagedKey::ReconnectLoadSlot).is_empty());

    // Online 会话未就绪拒绝。
    sim_mut(&mut w).set_b(gm, FieldKey::GmEnterGameBusy, false);
    sim_mut(&mut w).cloud_session_ready = false;
    let r3 = run_cmd(
        &mut w,
        Command::ReconnectSlot {
            mode: c.character_mode_online as u32,
            slot_index: 1,
        },
    );
    assert_eq!(
        r3.outcome,
        Outcome::Refused(RefusedReason::CooldownOrNotReady)
    );
    assert!(sim_of(&w).calls(ManagedKey::ReconnectLoadSlot).is_empty());

    // Local 不检查会话就绪：但目标槽位记录不存在 → ItemNotFound 且不发起进游戏。
    sim_mut(&mut w).set_b(gm, FieldKey::GmEnterGameBusy, false);
    let r4 = run_cmd(
        &mut w,
        Command::ReconnectSlot {
            mode: c.character_mode_local as u32,
            slot_index: 1,
        },
    );
    assert_eq!(r4.outcome, Outcome::Refused(RefusedReason::ItemNotFound));
    assert!(sim_of(&w).calls(ManagedKey::ReconnectLoadSlot).is_empty());
}

#[test]
fn reconnect_slot_local_and_online_success_hardcode_new_character_false() {
    let mut w = armed_world();
    let gm = sim_of(&w).sing(SingletonKey::GameManager);
    let c = sim_of(&w).constants.clone();
    sim_mut(&mut w).set_i(gm, FieldKey::GmGameState, c.game_state_main_menu);
    let rec = sim_mut(&mut w).spawn();
    sim_mut(&mut w)
        .slot_records
        .insert((c.character_mode_local, 3), rec);

    let r = run_cmd(
        &mut w,
        Command::ReconnectSlot {
            mode: c.character_mode_local as u32,
            slot_index: 3,
        },
    );
    assert_eq!(r.outcome, Outcome::Ok, "{:?}", r.exception);
    assert_eq!((r.returned_a, r.returned_b), (c.character_mode_local, 3));
    let calls = sim_of(&w).calls(ManagedKey::ReconnectLoadSlot);
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].args,
        vec![
            Arg::Bool(false),
            Arg::Int32(c.character_mode_local),
            Arg::Int32(3)
        ]
    );
    assert!(sim_of(&w).calls(ManagedKey::CloudSessionReady).is_empty());

    // Online 会话就绪成功。
    sim_mut(&mut w)
        .slot_records
        .insert((c.character_mode_online, 2), rec);
    let r2 = run_cmd(
        &mut w,
        Command::ReconnectSlot {
            mode: c.character_mode_online as u32,
            slot_index: 2,
        },
    );
    assert_eq!(r2.outcome, Outcome::Ok);
    let all_calls = sim_of(&w).calls(ManagedKey::ReconnectLoadSlot);
    assert_eq!(all_calls.len(), 2);
    for c_rec in all_calls {
        assert_eq!(c_rec.args[0], Arg::Bool(false));
    }
    assert_eq!(sim_of(&w).calls(ManagedKey::CloudSessionReady).len(), 1);

    // 非法 mode 枚举值直接拒绝。
    let r3 = run_cmd(
        &mut w,
        Command::ReconnectSlot {
            mode: 99,
            slot_index: 0,
        },
    );
    assert_eq!(r3.outcome, Outcome::Refused(RefusedReason::UnknownCommand));
}

// ===================== 失败注入与通用门禁 =====================

#[test]
fn inject_exception_at_pickup_stops_remaining_candidates() {
    let mut w = armed_world();
    sim_mut(&mut w).add_ground_drop();
    sim_mut(&mut w).add_ground_drop();
    sim_mut(&mut w).queue_throw(ManagedKey::PickupDrop, "单件拾取异常");
    let r = run_cmd(&mut w, Command::PickupGround { max_pickups: 10 });
    assert_eq!(r.outcome, Outcome::Failed(FailureReason::ManagedException));
    assert_eq!(sim_of(&w).calls(ManagedKey::PickupDrop).len(), 1);
}

#[test]
fn inject_exception_enter_map_at_map_entry_ok_never_travels_or_enters() {
    let mut w = armed_world();
    let mt_m = sim_of(&w).constants.combat_map_type_mythic;
    sim_mut(&mut w).add_map("MythicA", mt_m);
    sim_mut(&mut w).queue_throw(ManagedKey::MapEntryOk, "入场检查异常");
    let r = run_cmd(
        &mut w,
        Command::EnterMap {
            map_id: "MythicA".to_owned(),
            mythic_tier: 3,
            require_town: true,
        },
    );
    assert_eq!(r.outcome, Outcome::Failed(FailureReason::ManagedException));
    assert!(sim_of(&w).calls(ManagedKey::MythicTierUnlocked).is_empty());
    assert!(sim_of(&w).calls(ManagedKey::EnterMythicMap).is_empty());
    assert!(sim_of(&w).calls(ManagedKey::TravelToMap).is_empty());
}

#[test]
fn inject_shape_mismatch_returns_failure_and_never_panics() {
    // Bool 期望时返回 Void。
    let mut w = armed_world();
    sim_mut(&mut w).add_map("Forest_1", 1);
    sim_mut(&mut w).queue_ret(ManagedKey::MapEntryOk, Value::Void);
    let r = run_cmd(
        &mut w,
        Command::EnterMap {
            map_id: "Forest_1".to_owned(),
            mythic_tier: 0,
            require_town: true,
        },
    );
    assert_eq!(r.outcome, Outcome::Failed(FailureReason::Internal));

    // Void 期望时返回 Bool（PickUpDrop 形状错）→ 立即停止不处理第二件。
    let mut w = armed_world();
    sim_mut(&mut w).add_ground_drop();
    sim_mut(&mut w).add_ground_drop();
    sim_mut(&mut w).queue_ret(ManagedKey::PickupDrop, Value::Bool(true));
    let r2 = run_cmd(&mut w, Command::PickupGround { max_pickups: 10 });
    assert_eq!(r2.outcome, Outcome::Failed(FailureReason::Internal));
    assert_eq!(sim_of(&w).calls(ManagedKey::PickupDrop).len(), 1);

    // Object 期望时返回 Int32 → 失败。
    let mut w = armed_world();
    sim_mut(&mut w).add_map("Forest_1", 1);
    sim_mut(&mut w).queue_ret(ManagedKey::LoadMapData, Value::Int32(1));
    let r3 = run_cmd(
        &mut w,
        Command::EnterMap {
            map_id: "Forest_1".to_owned(),
            mythic_tier: 0,
            require_town: true,
        },
    );
    assert_eq!(r3.outcome, Outcome::Failed(FailureReason::Internal));
    assert!(sim_of(&w).calls(ManagedKey::TravelToMap).is_empty());
}

#[test]
fn read_none_on_gate_fields_refuses_without_blind_write() {
    let mut w = armed_world();
    let gm = sim_of(&w).sing(SingletonKey::GameManager);
    sim_mut(&mut w).set_b_opt(gm, FieldKey::GmSceneBusy, None);
    let r = run_cmd(&mut w, Command::PickupGround { max_pickups: 4 });
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::SceneBusy));
    assert!(sim_of(&w).calls(ManagedKey::PickupDrop).is_empty());

    let mut w = armed_world();
    let gm = sim_of(&w).sing(SingletonKey::GameManager);
    sim_mut(&mut w).set_i(gm, FieldKey::WmMythicTargetTier, 0); // 无关字段
    // GmGameState 读不到（未设置 None 值用 set_b_opt 不行，直接插入 I(None)）
    let gs_fh = sim_of(&w).fh(FieldKey::GmGameState).0;
    sim_mut(&mut w)
        .vals
        .insert((gm.0, gs_fh), common::managed_sim::SimVal::I(None));
    let r2 = run_cmd(&mut w, Command::RecoverDeath { retreat: false });
    assert_eq!(
        r2.outcome,
        Outcome::Refused(RefusedReason::WrongGameStateOrArea)
    );
    assert!(sim_of(&w).calls(ManagedKey::ReviveRestart).is_empty());
}

#[test]
fn expected_signature_mismatch_or_unreadable_digest_refuses() {
    let mut w = armed_world();
    sim_mut(&mut w).digest = Some(BEFORE_SIG ^ 0xFF);
    let r = run_cmd(&mut w, Command::SetDifficulty { difficulty: 1 });
    assert_eq!(
        r.outcome,
        Outcome::Refused(RefusedReason::SignatureMismatch)
    );
    assert!(sim_of(&w).invoke_log.is_empty());

    sim_mut(&mut w).digest = None;
    let r2 = run_cmd(&mut w, Command::SetDifficulty { difficulty: 1 });
    assert_eq!(
        r2.outcome,
        Outcome::Refused(RefusedReason::SignatureMismatch)
    );

    // expected_signature = 0 时由宿主核对，组件不拒绝。
    let mut req = w.request(Command::SetDifficulty { difficulty: 1 });
    req.expected_signature = 0;
    sim_mut(&mut w).digest = None;
    let (_, r3) = w.run_request(&req);
    assert_eq!(r3.outcome, Outcome::Ok);
    assert_eq!(r3.before_signature, 0);
    assert_eq!(r3.after_signature, 0);
}

#[test]
fn save_busy_true_or_none_refuses_all_native_commands_with_empty_invoke_log() {
    for busy in [Some(true), None] {
        for cmd in all_native_commands() {
            let mut w = armed_world();
            w.rt.save_busy = busy;
            let r = run_cmd(&mut w, cmd.clone());
            assert_eq!(
                r.outcome,
                Outcome::Refused(RefusedReason::SaveBusy),
                "cmd={cmd:?} busy={busy:?}"
            );
            assert!(
                sim_of(&w).invoke_log.is_empty(),
                "SaveBusy 拒绝前不得调用任何游戏方法"
            );
        }
    }
}

#[test]
fn expired_and_thread_mismatch_requests_refused_before_native_calls() {
    let mut w = armed_world();
    let mut req = w.request(Command::SetDifficulty { difficulty: 1 });
    req.deadline_ms = NOW_MS - 1;
    let (_, r) = w.run_request(&req);
    assert_eq!(r.outcome, Outcome::Refused(RefusedReason::Expired));
    assert!(sim_of(&w).invoke_log.is_empty());

    let mut w = armed_world();
    w.platform.current_tid.set(MAIN_TID + 999);
    let (_, r2) = w.run(Command::SetDifficulty { difficulty: 1 });
    assert_eq!(r2.outcome, Outcome::Refused(RefusedReason::ThreadMismatch));
    assert!(sim_of(&w).invoke_log.is_empty());
}

#[test]
fn non_managed_arm_adapter_digest_unused_for_managed_commands() {
    // ArmManaged 使用自己的 adapter_id 计算 adapter_digest，不依赖是否先 Arm。
    let mut w = world();
    let mut p = common::managed_sim::managed_payload(sim_of(&w));
    p.adapter_id = "fixture-managed-0.9".to_owned();
    let mut req = w.request(Command::ArmManaged(p));
    req.adapter_digest = adapter_digest("fixture-managed-0.9");
    let (_, r) = w.run_request(&req);
    assert_eq!(r.outcome, Outcome::Ok, "{:?}", r.exception);

    let mut req2 = w.request(Command::SetDifficulty { difficulty: 1 });
    req2.adapter_digest = adapter_digest("fixture-managed-0.9");
    let (_, r2) = w.run_request(&req2);
    assert_eq!(r2.outcome, Outcome::Ok);
}
