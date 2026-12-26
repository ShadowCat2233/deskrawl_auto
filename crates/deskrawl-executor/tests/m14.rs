//! M14 命令原语与桥状态的离线模拟测试（经真实共享内存 `handle_request` 往返）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Mutex;

use common::m14_sim::CubeBehavior;
use common::{World, managed_sim};
use deskrawl_exec_proto::{
    Command, FieldKey, M14QueryKind, Outcome, RefusedReason, Response, SingletonKey,
    layout::RESULT_MAX_JSON,
};
use deskrawl_executor::bridge::{self, BRIDGE_TIMEOUT_MS, BridgeListingData};

static TEST_LOCK: Mutex<()> = Mutex::new(());

fn new_world() -> World {
    bridge::set_bridge_enabled(false);
    let mut w = managed_sim::world();
    // 跨测试清理静态桥槽与残留的 GC 句柄，避免上一个测试失败或超时遗留占用。
    bridge::release_all(&mut w.rt);
    let mut sim = w.rt.managed.take().expect("managed sim");
    sim.install_m14(&mut w.rt);
    w.rt.managed = Some(sim);
    w.platform.now_ms.set(common::NOW_MS);
    w
}

fn arm(w: &mut World) {
    let p = managed_sim_for(w).m14_payload();
    let (_, r) = w.run(Command::ArmM14(p));
    assert_eq!(r.outcome, Outcome::Ok, "ArmM14 失败：{:?}", r.exception);
    assert!(r.m14_armed);
}

fn managed_sim_for(w: &World) -> &managed_sim::ManagedSim {
    w.rt.managed.as_ref().expect("managed sim installed")
}

fn sim_mut(w: &mut World) -> &mut managed_sim::ManagedSim {
    w.rt.managed.as_mut().expect("managed sim installed")
}

fn setup_9_items(w: &mut World) -> Vec<String> {
    let sim = sim_mut(w);
    let mut uids = Vec::new();
    for i in 0..9 {
        let u = format!("uid_cube_{i}");
        sim.add_inv_item(i, 3, 2, 0, 1, false, &u);
        uids.push(u);
    }
    uids
}

fn inv_slot_obj(w: &mut World, idx: usize) -> deskrawl_executor::ObjectHandle {
    let sim = sim_mut(w);
    let inv = sim.sing(SingletonKey::Inventory);
    let arr = sim
        .get_r(inv, FieldKey::InventorySlots)
        .unwrap_or(deskrawl_executor::ObjectHandle(0));
    sim.arrays
        .get(&arr.0)
        .and_then(|v| v.get(idx))
        .copied()
        .unwrap_or(deskrawl_executor::ObjectHandle(0))
}

fn bag_uids(w: &mut World) -> Vec<String> {
    let sim = sim_mut(w);
    let inv = sim.sing(SingletonKey::Inventory);
    let arr = sim
        .get_r(inv, FieldKey::InventorySlots)
        .unwrap_or(deskrawl_executor::ObjectHandle(0));
    let len = sim.arrays.get(&arr.0).map(|v| v.len()).unwrap_or(0);
    let mut out = Vec::new();
    for i in 0..len {
        if let Some(slot) = sim.arrays.get(&arr.0).and_then(|v| v.get(i))
            && let Some(uh) = sim.get_r(*slot, FieldKey::InvSlotUid)
            && let Some(s) = sim.strings.get(&uh.0)
            && !s.is_empty()
        {
            out.push(s.clone());
        }
    }
    out
}

fn poll_json(w: &mut World, channel: u32) -> (i32, serde_json::Value, Response) {
    // 超时时钟推进会超出默认请求截止时间（NOW_MS+2000），这里按当前假时钟顺延请求截止时间。
    let mut req = w.request(Command::M14Query {
        kind: M14QueryKind::AsyncPoll,
        channel,
    });
    req.deadline_ms = w.platform.now_ms.get() + 2_000;
    let (_, r) = w.run_request(&req);
    assert_eq!(
        r.outcome,
        Outcome::Ok,
        "AsyncPoll 未成功执行: {:?}",
        r.exception
    );
    let v: serde_json::Value = r
        .result
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or(serde_json::Value::Null);
    (r.returned_a, v, r)
}

fn clear_ch(w: &mut World, channel: u32) {
    let mut req = w.request(Command::M14Query {
        kind: M14QueryKind::AsyncClear,
        channel,
    });
    req.deadline_ms = w.platform.now_ms.get() + 2_000;
    let (_, r) = w.run_request(&req);
    assert_eq!(r.outcome, Outcome::Ok);
}

#[test]
fn arm_m14_probe_and_atomic_replace_rules() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut w = new_world();
    // 未启用时查询返回 NotArmed。
    let (_, r0) = w.run(Command::M14Query {
        kind: M14QueryKind::CubeRecipes,
        channel: 0,
    });
    assert_eq!(r0.outcome, Outcome::Refused(RefusedReason::NotArmed));

    arm(&mut w);
    // Probe 通过。
    let (_, rp) = w.run(Command::Probe);
    assert_eq!(rp.outcome, Outcome::Ok);
    assert!(rp.m14_armed);

    // ArmM14 失败保持旧集合不变（篡改字段类型）。
    let mut bad = managed_sim_for(&w).m14_payload();
    bad.m14.fields[0].value_type = "System.String".to_owned();
    // 重新构造能通过离线校验但进程内核对失败的载荷：改代码摘要。
    bad = managed_sim_for(&w).m14_payload();
    bad.m14.methods[0].code_sha256_16 = "0".repeat(32);
    let (_, rb) = w.run(Command::ArmM14(bad));
    assert_eq!(rb.outcome, Outcome::Refused(RefusedReason::ArmCheckFailed));
    assert!(rb.m14_armed, "失败的 ArmM14 必须保持旧槽");

    // 破坏进程内代码字节使 Probe 重核对失败并清空 M14 槽。
    let first_rva = managed_sim_for(&w).m14.actions.methods[0].rva as usize;
    if let Some(code) = w.rt.code.get_mut(&(common::BASE + first_rva)) {
        code[0] ^= 0xFF;
    }
    let (_, rp2) = w.run(Command::Probe);
    assert_eq!(rp2.outcome, Outcome::Refused(RefusedReason::ArmCheckFailed));
    assert!(!rp2.m14_armed);
}

#[test]
fn cube_sync_success_reentrant_clear_and_recipes() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    bridge::set_bridge_enabled(false);
    let mut w = new_world();
    arm(&mut w);

    // 只读配方查询。
    let (_, rr) = w.run(Command::M14Query {
        kind: M14QueryKind::CubeRecipes,
        channel: 0,
    });
    assert_eq!(rr.outcome, Outcome::Ok);
    let v: serde_json::Value = serde_json::from_str(rr.result.as_deref().unwrap_or("")).unwrap();
    assert_eq!(v["recipes"].as_array().map(|a| a.len()), Some(4));
    assert_eq!(v["recipes"][0]["count"], 9);

    let uids = setup_9_items(&mut w);
    let slots: Vec<u32> = (0..9).collect();
    let (_, r1) = w.run(Command::CubeTransmute {
        slots: slots.clone(),
        uids: uids.clone(),
    });
    assert_eq!(r1.outcome, Outcome::Ok, "{:?}", r1.exception);
    assert_eq!(r1.returned_a, 1, "同步回调应立即返回 1");
    assert_eq!(
        managed_sim_for(&w).m14_calls(deskrawl_exec_proto::M14MethodKey::CubeTransmute),
        1
    );

    let after_bag = bag_uids(&mut w);
    for u in &uids {
        assert!(!after_bag.contains(u), "原材料应被消耗: {u}");
    }
    assert!(after_bag.contains(&"out_uid_sync".to_owned()));

    // 未 AsyncClear 前重复发起被拒绝为 Reentrant。
    let (_, r2) = w.run(Command::CubeTransmute { slots, uids });
    assert_eq!(r2.outcome, Outcome::Refused(RefusedReason::Reentrant));

    let (code, j, _) = poll_json(&mut w, 1);
    assert_eq!(code, 1);
    assert_eq!(j["ok"], true);
    assert_eq!(j["output_uid"], "out_uid_sync");
    assert!(j.to_string().len() <= RESULT_MAX_JSON);

    clear_ch(&mut w, 1);
    assert!(bridge::slot_idle(1));
}

#[test]
fn cube_deferred_async_and_timeout_late_callback_ignored() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    bridge::set_bridge_enabled(false);
    let mut w = new_world();
    arm(&mut w);
    sim_mut(&mut w).m14.cube_behavior = CubeBehavior::Deferred;
    let uids = setup_9_items(&mut w);
    let slots: Vec<u32> = (0..9).collect();

    let (_, r1) = w.run(Command::CubeTransmute {
        slots: slots.clone(),
        uids: uids.clone(),
    });
    assert_eq!(r1.outcome, Outcome::Ok);
    assert_eq!(r1.returned_a, 0, "延迟回调应在途返回 0");
    let (c0, _, _) = poll_json(&mut w, 1);
    assert_eq!(c0, 0);

    // 完成回调并消耗材料。
    sim_mut(&mut w).fire_cube_callback(true, false, true);
    let (c1, j1, _) = poll_json(&mut w, 1);
    assert_eq!(c1, 1);
    assert_eq!(j1["upgraded"], false);
    assert_eq!(j1["output_uid"], "out_uid_900");
    clear_ch(&mut w, 1);

    // 超时后迟到回调被忽略。
    let more: Vec<String> = (0..9).map(|i| format!("uid_more_{i}")).collect();
    for (i, u) in more.iter().enumerate() {
        sim_mut(&mut w).add_inv_item(i + 10, 3, 2, 0, 1, false, u);
    }
    let slots2: Vec<u32> = (10..19).collect();
    let (_, r2) = w.run(Command::CubeTransmute {
        slots: slots2,
        uids: more.clone(),
    });
    assert_eq!(r2.outcome, Outcome::Ok);
    assert_eq!(r2.returned_a, 0);
    w.platform
        .now_ms
        .set(common::NOW_MS + BRIDGE_TIMEOUT_MS + 50);
    let (ct, jt, _) = poll_json(&mut w, 1);
    assert_eq!(ct, 4);
    assert_eq!(jt["state"], "timeout");

    sim_mut(&mut w).fire_cube_callback(true, true, true);
    let (ct2, _, _) = poll_json(&mut w, 1);
    assert_eq!(ct2, 4, "超时后迟到回调不得改写槽状态");
    let bag_after_timeout = bag_uids(&mut w);
    // 迟到回调不执行游戏内消耗（材料移除只由游戏方法自身执行，这里迟到回调也不应产生材料变化以外的假象）。
    assert!(bag_after_timeout.contains(&"out_uid_900".to_owned()));
    clear_ch(&mut w, 1);
}

#[test]
fn cube_failure_keeps_materials_and_precheck_gates_block_without_invoke() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    bridge::set_bridge_enabled(false);
    let mut w = new_world();
    arm(&mut w);
    sim_mut(&mut w).m14.cube_behavior = CubeBehavior::SyncFail("not_enough_gold".to_owned());
    let uids = setup_9_items(&mut w);
    let slots: Vec<u32> = (0..9).collect();

    let (_, rf) = w.run(Command::CubeTransmute {
        slots: slots.clone(),
        uids: uids.clone(),
    });
    assert_eq!(rf.outcome, Outcome::Ok);
    assert_eq!(rf.returned_a, 1);
    let (code, j, _) = poll_json(&mut w, 1);
    assert_eq!(code, 2);
    assert_eq!(j["ok"], false);
    assert_eq!(j["error"], "not_enough_gold");
    let bag = bag_uids(&mut w);
    for u in &uids {
        assert!(bag.contains(u), "概率失败材料不应消失");
    }
    clear_ch(&mut w, 1);
    assert!(!bridge::bridge_enabled() || bridge::slot_idle(1));

    // 锁定格拒绝且未调用 ewo。
    let s0 = inv_slot_obj(&mut w, 0);
    sim_mut(&mut w).set_b(s0, FieldKey::InvSlotLocked, true);
    let base_calls =
        managed_sim_for(&w).m14_calls(deskrawl_exec_proto::M14MethodKey::CubeTransmute);
    let (_, rl) = w.run(Command::CubeTransmute {
        slots: slots.clone(),
        uids: uids.clone(),
    });
    assert_eq!(
        rl.outcome,
        Outcome::Refused(RefusedReason::LockedOrProtected)
    );
    assert_eq!(
        managed_sim_for(&w).m14_calls(deskrawl_exec_proto::M14MethodKey::CubeTransmute),
        base_calls
    );
    sim_mut(&mut w).set_b(s0, FieldKey::InvSlotLocked, false);

    // 错 uid 拒绝。
    let mut wrong_uids = uids.clone();
    wrong_uids[3] = "wrong_uid".to_owned();
    let (_, ru) = w.run(Command::CubeTransmute {
        slots: slots.clone(),
        uids: wrong_uids,
    });
    assert_eq!(ru.outcome, Outcome::Refused(RefusedReason::ItemNotFound));

    // 非主城拒绝。
    let area_obj = sim_mut(&mut w).m14_obj_of(deskrawl_exec_proto::M14SingletonKey::AreaManager);
    sim_mut(&mut w).set_m14_i(area_obj, "area_game_area", 20);
    let (_, rt) = w.run(Command::CubeTransmute {
        slots: slots.clone(),
        uids: uids.clone(),
    });
    assert_eq!(
        rt.outcome,
        Outcome::Refused(RefusedReason::WrongGameStateOrArea)
    );
    sim_mut(&mut w).set_m14_i(area_obj, "area_game_area", 10);

    // 切图忙与云请求未决拒绝。
    let gm = sim_mut(&mut w).sing(SingletonKey::GameManager);
    sim_mut(&mut w).set_b(gm, FieldKey::GmSceneBusy, true);
    let (_, rs) = w.run(Command::CubeTransmute {
        slots: slots.clone(),
        uids: uids.clone(),
    });
    assert_eq!(rs.outcome, Outcome::Refused(RefusedReason::SceneBusy));
    sim_mut(&mut w).set_b(gm, FieldKey::GmSceneBusy, false);

    sim_mut(&mut w).cloud_pending = true;
    let (_, rc) = w.run(Command::CubeTransmute {
        slots: slots.clone(),
        uids: uids.clone(),
    });
    assert_eq!(rc.outcome, Outcome::Refused(RefusedReason::SceneBusy));
    sim_mut(&mut w).cloud_pending = false;

    w.rt.save_busy = Some(true);
    let (_, rsb) = w.run(Command::CubeTransmute { slots, uids });
    assert_eq!(rsb.outcome, Outcome::Refused(RefusedReason::SaveBusy));
    w.rt.save_busy = Some(false);
}

#[test]
fn talent_and_life_skill_read_state_and_point_gates() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    bridge::set_bridge_enabled(false);
    let mut w = new_world();
    arm(&mut w);

    let (_, rt) = w.run(Command::M14Query {
        kind: M14QueryKind::TalentState,
        channel: 0,
    });
    assert_eq!(rt.outcome, Outcome::Ok);
    let tj: serde_json::Value = serde_json::from_str(rt.result.as_deref().unwrap_or("")).unwrap();
    assert_eq!(tj["book_ready"], true);
    assert_eq!(tj["remaining"], 5);
    let nodes = tj["nodes"].as_array().expect("nodes array");
    assert_eq!(nodes.len(), 3);
    let child = nodes
        .iter()
        .find(|n| n["key"] == "t_child")
        .expect("child node");
    assert_eq!(child["prereq"], "t_root");

    let (_, r1) = w.run(Command::TalentAddPoint {
        key: "t_child".to_owned(),
        max_points_cap: 70,
    });
    assert_eq!(r1.outcome, Outcome::Ok, "{:?}", r1.exception);
    assert_eq!((r1.returned_a, r1.returned_b), (1, 4));

    // demo 节点拒绝。
    let (_, rd) = w.run(Command::TalentAddPoint {
        key: "t_demo".to_owned(),
        max_points_cap: 70,
    });
    assert_eq!(
        rd.outcome,
        Outcome::Refused(RefusedReason::LockedOrProtected)
    );

    // 剩余点数为 0 时拒绝且点数不变。
    sim_mut(&mut w).sync_tal_remaining(0);
    let before = sim_mut(&mut w).m14.talent_points["t_child"];
    let (_, r0) = w.run(Command::TalentAddPoint {
        key: "t_child".to_owned(),
        max_points_cap: 70,
    });
    assert_eq!(
        r0.outcome,
        Outcome::Refused(RefusedReason::CooldownOrNotReady)
    );
    assert_eq!(sim_mut(&mut w).m14.talent_points["t_child"], before);
    sim_mut(&mut w).sync_tal_remaining(5);

    // 生活技能状态与预算门。
    let (_, ls) = w.run(Command::M14Query {
        kind: M14QueryKind::LifeSkillState,
        channel: 0,
    });
    assert_eq!(ls.outcome, Outcome::Ok);
    let lj: serde_json::Value = serde_json::from_str(ls.result.as_deref().unwrap_or("")).unwrap();
    assert_eq!(lj["nodes"].as_array().map(|a| a.len()), Some(3));

    let (_, over) = w.run(Command::LifeSkillLearn {
        key: "ls_a".to_owned(),
        max_cost: 50,
    });
    assert_eq!(
        over.outcome,
        Outcome::Refused(RefusedReason::CooldownOrNotReady)
    );

    let (_, ok) = w.run(Command::LifeSkillLearn {
        key: "ls_a".to_owned(),
        max_cost: 100,
    });
    assert_eq!(ok.outcome, Outcome::Ok);
    assert_eq!((ok.returned_a, ok.returned_b), (1, 100));
    assert_eq!(sim_mut(&mut w).m14.life_level["ls_a"], 1);

    // 学习返回 false 或回读不符归 Unknown，绝不重发。
    sim_mut(&mut w).m14.force_learn_false = true;
    let calls_before =
        managed_sim_for(&w).m14_calls(deskrawl_exec_proto::M14MethodKey::LifeSkillLearn);
    let (_, unk) = w.run(Command::LifeSkillLearn {
        key: "ls_c".to_owned(),
        max_cost: 500,
    });
    assert_eq!(unk.outcome, Outcome::Unknown);
    assert_eq!(
        managed_sim_for(&w).m14_calls(deskrawl_exec_proto::M14MethodKey::LifeSkillLearn),
        calls_before + 1
    );
    sim_mut(&mut w).m14.force_learn_false = false;
}

#[test]
fn auction_upload_list_local_remove_and_predicate_gc_cleanup() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    bridge::set_bridge_enabled(false);
    let mut w = new_world();
    arm(&mut w);
    {
        let sim = sim_mut(&mut w);
        sim.add_inv_item(0, 1, 4, 0, 1, false, "auc_uid_1");
        sim.set_gen_instance_id("auc_uid_1", "inst_10001");
        sim.m14.list_items = vec![BridgeListingData {
            instance_id: "inst_10001".to_owned(),
            base_item_id: "base_sword".to_owned(),
            rarity: "Divine".to_owned(),
            cancel_in: 0,
            pending: false,
            received: false,
        }];
        sim.m14.list_total_count = 1;
    }

    // 可交易检查失败（returned_b = 1）。
    sim_mut(&mut w)
        .m14
        .tradable
        .insert("auc_uid_1".to_owned(), false);
    let (_, rtr) = w.run(Command::AuctionUploadStart {
        slot_index: 0,
        uid: "auc_uid_1".to_owned(),
        instance_id: "inst_10001".to_owned(),
    });
    assert_eq!(
        rtr.outcome,
        Outcome::Refused(RefusedReason::LockedOrProtected)
    );
    assert_eq!(rtr.returned_b, 1);
    sim_mut(&mut w)
        .m14
        .tradable
        .insert("auc_uid_1".to_owned(), true);

    // instance_id 不符拒绝。
    let (_, rbad) = w.run(Command::AuctionUploadStart {
        slot_index: 0,
        uid: "auc_uid_1".to_owned(),
        instance_id: "inst_wrong".to_owned(),
    });
    assert_eq!(rbad.outcome, Outcome::Refused(RefusedReason::ItemNotFound));

    // 只读枚举背包实例：返回精确 instance_id 与 gpc 预检结果。
    sim_mut(&mut w)
        .m14
        .tradable
        .insert("auc_uid_1".to_owned(), true);
    let (_, rinv) = w.run(Command::M14Query {
        kind: M14QueryKind::InventoryInstances,
        channel: 0,
    });
    assert_eq!(rinv.outcome, Outcome::Ok);
    let iv: serde_json::Value = serde_json::from_str(rinv.result.as_deref().unwrap_or("")).unwrap();
    let found = iv["items"]
        .as_array()
        .and_then(|arr| arr.iter().find(|it| it["uid"] == "auc_uid_1"))
        .expect("背包中应能找到 auc_uid_1");
    assert_eq!(found["instance_id"], "inst_10001");
    assert_eq!(found["tradable"], true);

    // 正确上传（同步回调成功）。
    let (_, ru) = w.run(Command::AuctionUploadStart {
        slot_index: 0,
        uid: "auc_uid_1".to_owned(),
        instance_id: "inst_10001".to_owned(),
    });
    assert_eq!(ru.outcome, Outcome::Ok, "{:?}", ru.exception);
    assert_eq!(ru.returned_a, 1);
    let (code, j, _) = poll_json(&mut w, 3);
    assert_eq!(code, 1);
    assert_eq!(j["ok"], true);
    assert_eq!(j["mail_unclaimed"], 1);
    clear_ch(&mut w, 3);

    // 拍卖列表通道 2。
    let (_, rls) = w.run(Command::M14Query {
        kind: M14QueryKind::AuctionListStart,
        channel: 2,
    });
    assert_eq!(rls.outcome, Outcome::Ok);
    assert_eq!(rls.returned_a, 1);
    let (lc, lj, _) = poll_json(&mut w, 2);
    assert_eq!(lc, 1);
    assert_eq!(lj["listings"][0]["instance_id"], "inst_10001");
    clear_ch(&mut w, 2);

    // 本地精确移除 + 保存 + fuo 复核。
    let (_, rrem) = w.run(Command::AuctionLocalRemove {
        slot_index: 0,
        uid: "auc_uid_1".to_owned(),
    });
    assert_eq!(rrem.outcome, Outcome::Ok, "{:?}", rrem.exception);
    assert_eq!(rrem.returned_a, 1);
    assert_eq!(sim_mut(&mut w).m14.cube_save_calls, 1);
    assert!(bridge::slot_idle(4), "谓词通道 4 调用后必须释放");
    assert!(
        sim_mut(&mut w).m14.gc_live.is_empty(),
        "GC 句柄必须全部释放"
    );

    // 再次移除同一 uid 幂等 NoOp 且不再调用 euu。
    let euu_before =
        managed_sim_for(&w).m14_calls(deskrawl_exec_proto::M14MethodKey::RemoveByUidPred);
    let (_, rrem2) = w.run(Command::AuctionLocalRemove {
        slot_index: 0,
        uid: "auc_uid_1".to_owned(),
    });
    assert_eq!(rrem2.outcome, Outcome::NoOp);
    assert_eq!(
        managed_sim_for(&w).m14_calls(deskrawl_exec_proto::M14MethodKey::RemoveByUidPred),
        euu_before
    );

    // euu 抛托管异常时也释放通道 4 与 GC 句柄。
    sim_mut(&mut w).add_inv_item(1, 1, 4, 0, 1, false, "auc_uid_2");
    sim_mut(&mut w).queue_m14_throw(
        deskrawl_exec_proto::M14MethodKey::RemoveByUidPred,
        "sim exception",
    );
    let (_, rex) = w.run(Command::AuctionLocalRemove {
        slot_index: 1,
        uid: "auc_uid_2".to_owned(),
    });
    assert_eq!(
        rex.outcome,
        Outcome::Failed(deskrawl_exec_proto::FailureReason::ManagedException)
    );
    assert!(bridge::slot_idle(4));
    assert!(sim_mut(&mut w).m14.gc_live.is_empty());
}

#[test]
fn merchant_state_unload_and_late_callback_safety() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    bridge::set_bridge_enabled(false);
    let mut w = new_world();
    arm(&mut w);

    // 神秘商人库存快照。
    {
        let sim = sim_mut(&mut w);
        let item = sim.spawn();
        let b = sim.text_handle("sword_base");
        let s = sim.text_handle("weapon");
        let r = sim.text_handle("Legendary");
        sim.set_m14_r(item, "gsi_base_item", b);
        sim.set_m14_r(item, "gsi_slot", s);
        sim.set_m14_r(item, "gsi_rarity", r);
        sim.set_m14_i(item, "gsi_price", 320);
        sim.set_m14_i(item, "gsi_item_level", 60);
        let arr = sim.spawn_array(vec![item]);
        let slot = sim.spawn();
        sim.set_m14_i(slot, "gst_level", 3);
        sim.set_m14_r(slot, "gst_items", arr);
        let sl_name = sim.text_handle("weapon_slot");
        sim.set_m14_r(slot, "gst_slot", sl_name);
        let stock = sim.spawn_array(vec![slot]);
        let ss = sim.m14_obj_of(deskrawl_exec_proto::M14SingletonKey::SaveSystem);
        sim.set_m14_r(ss, "gs_gamble_stock", stock);
    }
    let (_, rm) = w.run(Command::M14Query {
        kind: M14QueryKind::MerchantState,
        channel: 0,
    });
    assert_eq!(rm.outcome, Outcome::Ok);
    let mj: serde_json::Value = serde_json::from_str(rm.result.as_deref().unwrap_or("")).unwrap();
    assert_eq!(mj["slots"][0]["items"][0]["price"], 320);
    assert_eq!(mj["slots"][0]["items"][0]["item_level"], 60);

    // 在途委托在 Unload 后释放 GC 句柄、关闭桥开关、清空静态槽。
    sim_mut(&mut w).m14.cube_behavior = CubeBehavior::Deferred;
    setup_9_items(&mut w);
    let (_, rc) = w.run(Command::CubeTransmute {
        slots: (0..9).collect(),
        uids: (0..9).map(|i| format!("uid_cube_{i}")).collect(),
    });
    assert_eq!(rc.outcome, Outcome::Ok);
    assert_eq!(rc.returned_a, 0);
    assert!(!sim_mut(&mut w).m14.gc_live.is_empty());
    assert!(bridge::bridge_enabled());

    let (_, runload) = w.run(Command::Unload);
    assert_eq!(runload.outcome, Outcome::Ok);
    assert!(!runload.m14_armed);
    assert!(!bridge::bridge_enabled());
    assert!(bridge::slot_idle(1));
    assert!(sim_mut(&mut w).m14.gc_live.is_empty());

    // Unload 后到达的迟到回调被忽略（M14 槽已卸载，命令层返回 NotArmed，静态桥槽仍保持空闲）。
    sim_mut(&mut w).fire_cube_callback(true, true, true);
    assert!(bridge::slot_idle(1));
    assert!(!bridge::bridge_enabled());
    let (_, run_armed) = w.run(Command::M14Query {
        kind: M14QueryKind::AsyncPoll,
        channel: 1,
    });
    assert_eq!(run_armed.outcome, Outcome::Refused(RefusedReason::NotArmed));
}
