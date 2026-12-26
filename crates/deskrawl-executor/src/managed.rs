//! M13 深度托管原生原语（`docs/m13-spec.md` 第 4 节）。
//!
//! 全部逻辑只通过白名单内已核对的方法与字段句柄工作：不向共享内存暴露任意地址/方法，
//! 不跨回调保存托管对象句柄，任何一步托管异常或返回值形状异常立即停止后续写步骤。

use deskrawl_exec_proto::{
    Command, FailureReason, FieldKey, ManagedKey, Outcome, RefusedReason, Response, SingletonKey,
};

use crate::runtime::{
    Arg, FieldHandle, Il2cppRuntime, InvokeResult, ObjectHandle, ReturnKind, Value,
};
use crate::state::{ManagedArmedSet, ResolvedManagedMethod};

/// 原语结果：结果枚举、回传码 `returned_a`、阶段/子码 `returned_b`。
pub(crate) type PrimOut = (Outcome, i32, i32);

fn out(outcome: Outcome) -> PrimOut {
    (outcome, 0, 0)
}

fn refused(reason: RefusedReason) -> PrimOut {
    out(Outcome::Refused(reason))
}

fn failed(reason: FailureReason) -> PrimOut {
    out(Outcome::Failed(reason))
}

struct Runner<'a> {
    rt: &'a mut dyn Il2cppRuntime,
    set: &'a ManagedArmedSet,
}

impl<'a> Runner<'a> {
    fn singleton(&mut self, key: SingletonKey) -> Result<ObjectHandle, PrimOut> {
        let s = self
            .set
            .get_singleton(key)
            .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
        let class = s.class;
        let field = s.static_field.clone();
        let read = self
            .rt
            .static_field_object(class, &field)
            .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
        if !read.self_typed {
            return Err(refused(RefusedReason::ReceiverMissing));
        }
        let obj = read
            .object
            .filter(|o| o.alive)
            .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
        if !self.rt.object_alive(obj.handle) {
            return Err(refused(RefusedReason::ReceiverMissing));
        }
        Ok(obj.handle)
    }

    fn field_handle(&self, key: FieldKey) -> Result<FieldHandle, PrimOut> {
        self.set
            .get_field(key)
            .ok_or_else(|| refused(RefusedReason::ReceiverMissing))
    }

    fn rbool(&mut self, obj: ObjectHandle, key: FieldKey) -> Option<bool> {
        let fh = self.field_handle(key).ok()?;
        self.rt.read_bool(obj, fh)
    }

    fn ri32(&mut self, obj: ObjectHandle, key: FieldKey) -> Option<i32> {
        let fh = self.field_handle(key).ok()?;
        self.rt.read_i32(obj, fh)
    }

    fn rref(&mut self, obj: ObjectHandle, key: FieldKey) -> Option<ObjectHandle> {
        let fh = self.field_handle(key).ok()?;
        self.rt.read_ref(obj, fh)
    }

    fn static_i32(&mut self, key: FieldKey) -> Option<i32> {
        let fh = self.field_handle(key).ok()?;
        self.rt.read_static_i32(fh)
    }

    fn rm(&self, key: ManagedKey) -> Result<ResolvedManagedMethod, PrimOut> {
        self.set
            .get_method(key)
            .cloned()
            .ok_or_else(|| refused(RefusedReason::NotArmed))
    }

    fn receiver_for(
        &mut self,
        rm: &ResolvedManagedMethod,
        dynamic: Option<ObjectHandle>,
    ) -> Result<Option<ObjectHandle>, PrimOut> {
        match rm.mode {
            deskrawl_exec_proto::ManagedMethodMode::Static => Ok(None),
            deskrawl_exec_proto::ManagedMethodMode::Dynamic => dynamic
                .filter(|h| h.0 != 0)
                .map(Some)
                .ok_or_else(|| refused(RefusedReason::ReceiverMissing)),
            deskrawl_exec_proto::ManagedMethodMode::Singleton => {
                let r = rm
                    .receiver
                    .as_ref()
                    .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
                let read = self
                    .rt
                    .static_field_object(r.class, &r.field)
                    .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
                if !read.self_typed {
                    return Err(refused(RefusedReason::ReceiverMissing));
                }
                let obj = read
                    .object
                    .filter(|o| o.alive)
                    .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
                if !self.rt.object_alive(obj.handle) {
                    return Err(refused(RefusedReason::ReceiverMissing));
                }
                Ok(Some(obj.handle))
            }
        }
    }

    fn invoke_raw(
        &mut self,
        key: ManagedKey,
        dynamic: Option<ObjectHandle>,
        args: &[Arg],
        ret: ReturnKind,
        response: &mut Response,
    ) -> Result<Value, PrimOut> {
        let rm = self.rm(key)?;
        let recv = self.receiver_for(&rm, dynamic)?;
        match self.rt.invoke(&rm.method, recv, args, ret) {
            InvokeResult::ManagedException(text) => {
                response.exception = Some(text);
                Err(failed(FailureReason::ManagedException))
            }
            InvokeResult::Ok(v) => Ok(v),
        }
    }

    fn call_bool(
        &mut self,
        key: ManagedKey,
        dynamic: Option<ObjectHandle>,
        args: &[Arg],
        response: &mut Response,
    ) -> Result<bool, PrimOut> {
        match self.invoke_raw(key, dynamic, args, ReturnKind::Bool, response)? {
            Value::Bool(b) => Ok(b),
            _ => Err(failed(FailureReason::Internal)),
        }
    }

    fn call_void(
        &mut self,
        key: ManagedKey,
        dynamic: Option<ObjectHandle>,
        args: &[Arg],
        response: &mut Response,
    ) -> Result<(), PrimOut> {
        match self.invoke_raw(key, dynamic, args, ReturnKind::Void, response)? {
            Value::Void => Ok(()),
            _ => Err(failed(FailureReason::Internal)),
        }
    }

    fn call_i32(
        &mut self,
        key: ManagedKey,
        dynamic: Option<ObjectHandle>,
        args: &[Arg],
        response: &mut Response,
    ) -> Result<i32, PrimOut> {
        match self.invoke_raw(key, dynamic, args, ReturnKind::Int32, response)? {
            Value::Int32(n) => Ok(n),
            _ => Err(failed(FailureReason::Internal)),
        }
    }

    fn call_obj(
        &mut self,
        key: ManagedKey,
        dynamic: Option<ObjectHandle>,
        args: &[Arg],
        response: &mut Response,
    ) -> Result<ObjectHandle, PrimOut> {
        match self.invoke_raw(key, dynamic, args, ReturnKind::Object, response)? {
            Value::Object(h) => Ok(h),
            Value::Void => Ok(ObjectHandle(0)),
            _ => Err(failed(FailureReason::Internal)),
        }
    }

    fn gm_playing(&mut self) -> Result<ObjectHandle, PrimOut> {
        let gm = self.singleton(SingletonKey::GameManager)?;
        if self.ri32(gm, FieldKey::GmGameState) != Some(self.set.constants.game_state_playing) {
            return Err(refused(RefusedReason::WrongGameStateOrArea));
        }
        Ok(gm)
    }

    fn require_not_scene_busy(&mut self, gm: ObjectHandle) -> Result<(), PrimOut> {
        if self.rbool(gm, FieldKey::GmSceneBusy) != Some(false) {
            return Err(refused(RefusedReason::SceneBusy));
        }
        Ok(())
    }

    fn cloud_pending(&mut self, response: &mut Response) -> Result<bool, PrimOut> {
        self.call_bool(ManagedKey::CloudRequestsPending, None, &[], response)
    }
}

fn with_stage<T>(res: Result<T, PrimOut>, a: i32, b: i32) -> Result<T, PrimOut> {
    match res {
        Ok(v) => Ok(v),
        Err((o, _, _)) => Err((o, a, b)),
    }
}

pub(crate) fn run_native(
    command: &Command,
    req_adapter_digest: [u8; 32],
    expected_signature: u64,
    rt: &mut dyn Il2cppRuntime,
    set: &ManagedArmedSet,
    threads_ok: bool,
    response: &mut Response,
) -> Outcome {
    response.before_signature = rt.inventory_digest().unwrap_or(0);
    let (outcome, a, b) = run_native_inner(
        command,
        req_adapter_digest,
        expected_signature,
        rt,
        set,
        threads_ok,
        response,
    );
    response.returned_a = a;
    response.returned_b = b;
    response.after_signature = rt.inventory_digest().unwrap_or(0);
    outcome
}

fn run_native_inner(
    command: &Command,
    req_adapter_digest: [u8; 32],
    expected_signature: u64,
    rt: &mut dyn Il2cppRuntime,
    set: &ManagedArmedSet,
    threads_ok: bool,
    response: &mut Response,
) -> PrimOut {
    if !threads_ok {
        return refused(RefusedReason::ThreadMismatch);
    }
    if set.adapter_digest != req_adapter_digest {
        return refused(RefusedReason::ArmCheckFailed);
    }
    if expected_signature != 0 && rt.inventory_digest() != Some(expected_signature) {
        return refused(RefusedReason::SignatureMismatch);
    }
    if rt.save_system_busy(&set.save_busy) != Some(false) {
        return refused(RefusedReason::SaveBusy);
    }

    let mut r = Runner { rt, set };
    match command {
        Command::PickupGround { max_pickups } => pickup_ground(&mut r, *max_pickups, response),
        Command::CarriageCollect { max_collect } => {
            carriage_collect(&mut r, *max_collect, response)
        }
        Command::OpenNextChest { min_slot_plus_one } => {
            open_next_chest(&mut r, *min_slot_plus_one, response)
        }
        Command::ReturnTown { mode } => return_town(&mut r, *mode, response),
        Command::EnterMap {
            map_id,
            mythic_tier,
            require_town,
        } => enter_map(&mut r, map_id, *mythic_tier, *require_town, response),
        Command::SetDifficulty { difficulty } => set_difficulty(&mut r, *difficulty, response),
        Command::EquipItem {
            equip_slot_id,
            src_index,
        } => equip_item(&mut r, *equip_slot_id, *src_index, response),
        Command::MythicAdvance { next_tier } => mythic_advance(&mut r, *next_tier, response),
        Command::RecoverDeath { retreat } => recover_death(&mut r, *retreat, response),
        Command::ReconnectSlot { mode, slot_index } => {
            reconnect_slot(&mut r, *mode, *slot_index, response)
        }
        Command::SetAutoRun { mode } => set_auto_run(&mut r, *mode, response),
        _ => refused(RefusedReason::UnknownCommand),
    }
}

fn pickup_ground(r: &mut Runner<'_>, max_pickups: u32, response: &mut Response) -> PrimOut {
    let run: Result<PrimOut, PrimOut> = (|| {
        if !(1..=64).contains(&max_pickups) {
            return Err(refused(RefusedReason::UnknownCommand));
        }
        let gm = r.gm_playing()?;
        r.require_not_scene_busy(gm)?;
        let Some(list) = r.rref(gm, FieldKey::GmGroundDrops) else {
            return Err(refused(RefusedReason::ReceiverMissing));
        };
        if list.0 == 0 {
            return Ok((Outcome::NoOp, 0, 0));
        }
        let (arr, size) =
            r.rt.list_snapshot(list)
                .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
        if size == 0 {
            return Ok((Outcome::NoOp, 0, 0));
        }
        if size > 256 {
            return Err(refused(RefusedReason::ReceiverMissing));
        }
        let mut processed = 0u32;
        for i in 0..size {
            let Some(drop) = r.rt.array_ref_at(arr, i) else {
                continue;
            };
            if drop.0 == 0 || !r.rt.object_alive(drop) {
                continue;
            }
            if r.rbool(drop, FieldKey::LootDropPicked) != Some(false) {
                continue;
            }
            r.call_void(ManagedKey::PickupDrop, Some(drop), &[], response)?;
            processed += 1;
            if processed >= max_pickups {
                break;
            }
        }
        if processed > 0 {
            Ok((Outcome::Ok, processed as i32, 0))
        } else {
            Ok((Outcome::NoOp, 0, 0))
        }
    })();
    run.unwrap_or_else(|e| e)
}

fn carriage_collect(r: &mut Runner<'_>, max_collect: u32, response: &mut Response) -> PrimOut {
    let run: Result<PrimOut, PrimOut> = (|| {
        if !(1..=64).contains(&max_collect) {
            return Err(refused(RefusedReason::UnknownCommand));
        }
        let gm = r.gm_playing()?;
        r.require_not_scene_busy(gm)?;
        let carriage = r
            .rref(gm, FieldKey::GmHorseCarriage)
            .filter(|h| h.0 != 0 && r.rt.object_alive(*h))
            .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
        if r.ri32(carriage, FieldKey::CarriageCapacity).is_none() {
            return Err(refused(RefusedReason::ReceiverMissing));
        }
        let Some(list) = r.rref(carriage, FieldKey::CarriageCargoList) else {
            return Err(refused(RefusedReason::ReceiverMissing));
        };
        if list.0 == 0 {
            return Ok((Outcome::NoOp, 0, 0));
        }
        let (arr, size) =
            r.rt.list_snapshot(list)
                .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
        if size > 512 {
            return Err(refused(RefusedReason::ReceiverMissing));
        }
        if size == 0 {
            return Ok((Outcome::NoOp, 0, 0));
        }
        // 栈上快照最多 128 个有效候选，防止拾取过程中原生列表变动导致引用失效。
        let mut cands = [ObjectHandle(0); 128];
        let mut cand_count = 0usize;
        for i in 0..size {
            if cand_count >= cands.len() {
                break;
            }
            let Some(drop) = r.rt.array_ref_at(arr, i) else {
                continue;
            };
            if drop.0 == 0 || !r.rt.object_alive(drop) {
                continue;
            }
            if r.rbool(drop, FieldKey::LootDropPicked) == Some(false) {
                cands[cand_count] = drop;
                cand_count += 1;
            }
        }
        if cand_count == 0 {
            return Ok((Outcome::NoOp, 0, 0));
        }
        let take = cand_count.min(max_collect as usize);
        let mut started = 0u32;
        for drop in &cands[..take] {
            r.call_void(ManagedKey::PickupDrop, Some(*drop), &[], response)?;
            started += 1;
        }
        if started > 0 {
            r.call_void(ManagedKey::CarriagePrune, Some(carriage), &[], response)?;
            Ok((Outcome::Ok, started as i32, 0))
        } else {
            Ok((Outcome::NoOp, 0, 0))
        }
    })();
    run.unwrap_or_else(|e| e)
}

fn open_next_chest(r: &mut Runner<'_>, min_slot_plus_one: u32, response: &mut Response) -> PrimOut {
    let run: Result<PrimOut, PrimOut> = (|| {
        if min_slot_plus_one > 4096 {
            return Err(refused(RefusedReason::UnknownCommand));
        }
        let gm = r.gm_playing()?;
        r.require_not_scene_busy(gm)?;
        let inv = r.singleton(SingletonKey::Inventory)?;
        let slots_arr = r
            .rref(inv, FieldKey::InventorySlots)
            .filter(|h| h.0 != 0)
            .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
        let len =
            r.rt.array_len(slots_arr)
                .filter(|l| *l > 0 && *l <= 4096)
                .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
        let start = min_slot_plus_one.min(len);
        let mut found: Option<u32> = None;
        for i in start..len {
            let Some(slot) = r.rt.array_ref_at(slots_arr, i) else {
                continue;
            };
            if slot.0 == 0 {
                continue;
            }
            if r.rbool(slot, FieldKey::InvSlotLocked) != Some(false) {
                continue;
            }
            let Some(item) = r.rref(slot, FieldKey::InvSlotItem) else {
                continue;
            };
            if item.0 == 0 {
                continue;
            }
            if r.ri32(item, FieldKey::ItemType) != Some(r.set.constants.item_type_consumable) {
                continue;
            }
            if r.ri32(item, FieldKey::ItemEffect) != Some(r.set.constants.item_effect_open_chest) {
                continue;
            }
            let Some(uid) = r.rref(slot, FieldKey::InvSlotUid) else {
                continue;
            };
            if uid.0 == 0 {
                continue;
            }
            let gen_obj = r.call_obj(ManagedKey::ItemByUid, None, &[Arg::Ref(uid)], response)?;
            if gen_obj.0 == 0 || r.rbool(gen_obj, FieldKey::GenLocked) != Some(false) {
                continue;
            }
            found = Some(i);
            break;
        }
        let Some(i) = found else {
            return Ok((Outcome::NoOp, 0, 0));
        };
        let opened = r.call_bool(
            ManagedKey::OpenChest,
            None,
            &[
                Arg::Int32(i as i32),
                Arg::Bool(false),
                Arg::Ref(ObjectHandle(0)),
            ],
            response,
        )?;
        if opened {
            Ok((Outcome::Ok, i as i32, 1))
        } else {
            Ok((
                Outcome::Refused(RefusedReason::CooldownOrNotReady),
                i as i32,
                0,
            ))
        }
    })();
    run.unwrap_or_else(|e| e)
}

/// 读取当前原生自动推进模式并写到目标值（组件回调内写后立即回读核对）。
fn set_auto_run(r: &mut Runner<'_>, mode: u32, response: &mut Response) -> PrimOut {
    let run: Result<PrimOut, PrimOut> = (|| {
        if mode > 2 {
            return Err(refused(RefusedReason::UnknownCommand));
        }
        let _gm = r.gm_playing()?;
        let target = mode as i32;
        let cur = r.call_i32(ManagedKey::GetAutoRun, None, &[], response)?;
        if cur == target {
            return Ok((Outcome::NoOp, cur, 0));
        }
        r.call_void(
            ManagedKey::SetAutoRun,
            None,
            &[Arg::Int32(target)],
            response,
        )?;
        let after = r.call_i32(ManagedKey::GetAutoRun, None, &[], response)?;
        if after == target {
            Ok((Outcome::Ok, after, 1))
        } else {
            Ok((Outcome::Failed(FailureReason::NativeRejected), after, 0))
        }
    })();
    run.unwrap_or_else(|e| e)
}

/// 回城保护：把原生自动推进压到 `Off(0)` 并回读确认（写 `Off` 会经游戏自身事件回调立刻清掉进行中的结算倒计时）。
fn ensure_auto_run_off(r: &mut Runner<'_>, response: &mut Response) -> Result<(), PrimOut> {
    let cur = r.call_i32(ManagedKey::GetAutoRun, None, &[], response)?;
    if cur == 0 {
        return Ok(());
    }
    r.call_void(ManagedKey::SetAutoRun, None, &[Arg::Int32(0)], response)?;
    let after = r.call_i32(ManagedKey::GetAutoRun, None, &[], response)?;
    if after == 0 {
        Ok(())
    } else {
        Err(failed(FailureReason::NativeRejected))
    }
}

fn return_town(r: &mut Runner<'_>, mode: u32, response: &mut Response) -> PrimOut {
    let run: Result<PrimOut, PrimOut> = (|| {
        if mode > 1 {
            return Err(refused(RefusedReason::UnknownCommand));
        }
        let gm = r.gm_playing()?;
        let tps = r.singleton(SingletonKey::TownPortal)?;
        let casting = r.rbool(tps, FieldKey::PortalCasting);
        if mode == 1 {
            // 异常恢复取消读条：刻意不检查切图忙字节，切场卡住时正需要它清理读条残留。
            return match casting {
                Some(true) => {
                    r.call_void(ManagedKey::CancelPortal, None, &[], response)?;
                    Ok((Outcome::Ok, 1, 0))
                }
                Some(false) => Ok((Outcome::NoOp, 0, 0)),
                None => Err(refused(RefusedReason::SceneBusy)),
            };
        }
        if r.cloud_pending(response)? {
            return Err(refused(RefusedReason::SceneBusy));
        }
        let area_mgr = r.singleton(SingletonKey::AreaManager)?;
        let area = r
            .ri32(area_mgr, FieldKey::AreaGameArea)
            .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
        if area == r.set.constants.game_area_town && casting == Some(false) {
            return Ok((Outcome::NoOp, 0, 0));
        }
        if casting == Some(true) {
            // 已在读条中也要先关掉原生自动推进，避免结算倒计时在读条途中直接切到下一图打断读条。
            ensure_auto_run_off(r, response)?;
            return Ok((Outcome::NoOp, 0, 2));
        }
        if r.rbool(gm, FieldKey::GmSceneBusy) != Some(false) {
            return Err(refused(RefusedReason::SceneBusy));
        }
        // 回城读条发起前确保游戏自带 AutoRunMode 为 Off：结算面板自动推进倒计时到期只查场景内部开关，
        // 不检查传送门读条状态，NextStage 会直接调用底层换图入口顶掉正在进行的回城读条。
        ensure_auto_run_off(r, response)?;
        let started = r.call_bool(ManagedKey::ReturnTown, None, &[], response)?;
        if started {
            Ok((Outcome::Ok, 1, 1))
        } else {
            Ok((Outcome::Refused(RefusedReason::CooldownOrNotReady), 0, 0))
        }
    })();
    run.unwrap_or_else(|e| e)
}

fn enter_map(
    r: &mut Runner<'_>,
    map_id: &str,
    mythic_tier: u32,
    require_town: bool,
    response: &mut Response,
) -> PrimOut {
    let run: Result<PrimOut, PrimOut> = (|| {
        let gm = r.gm_playing()?;
        r.require_not_scene_busy(gm)?;
        let tps = r.singleton(SingletonKey::TownPortal)?;
        if r.rbool(tps, FieldKey::PortalCasting) != Some(false) {
            return Err(refused(RefusedReason::SceneBusy));
        }
        if r.cloud_pending(response)? {
            return Err(refused(RefusedReason::SceneBusy));
        }
        let drops = r
            .rref(gm, FieldKey::GmGroundDrops)
            .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
        if drops.0 != 0 {
            let (_, size) =
                r.rt.list_snapshot(drops)
                    .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
            if size > 0 {
                return Err(refused(RefusedReason::UnclaimedLoot));
            }
        }
        let area_mgr = r.singleton(SingletonKey::AreaManager)?;
        let area = r
            .ri32(area_mgr, FieldKey::AreaGameArea)
            .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
        let in_town = area == r.set.constants.game_area_town;
        let in_combat = area == r.set.constants.game_area_combat;
        if (require_town && !in_town) || (!require_town && !in_town && !in_combat) {
            return Err(refused(RefusedReason::WrongGameStateOrArea));
        }

        let s =
            r.rt.string_new_ascii(map_id)
                .ok_or_else(|| refused(RefusedReason::ItemNotFound))?;
        let map = r.call_obj(ManagedKey::LoadMapData, None, &[Arg::Ref(s)], response)?;
        if map.0 == 0 || !r.rt.object_alive(map) {
            return Err(refused(RefusedReason::ItemNotFound));
        }
        let map_type = r
            .ri32(map, FieldKey::MapType)
            .ok_or_else(|| refused(RefusedReason::EntryRequirementsFailed))?;
        if map_type != r.set.constants.combat_map_type_mythic {
            if mythic_tier != 0 {
                return Err(refused(RefusedReason::EntryRequirementsFailed));
            }
            if !r.call_bool(ManagedKey::MapEntryOk, None, &[Arg::Ref(map)], response)? {
                return Err(refused(RefusedReason::EntryRequirementsFailed));
            }
            let ok = r.call_bool(ManagedKey::TravelToMap, None, &[Arg::Ref(map)], response)?;
            return if ok {
                Ok((Outcome::Ok, 1, 1))
            } else {
                Ok((
                    Outcome::Refused(RefusedReason::EntryRequirementsFailed),
                    0,
                    0,
                ))
            };
        }

        if !(1..=100).contains(&mythic_tier) {
            return Err(refused(RefusedReason::EntryRequirementsFailed));
        }
        if !r.call_bool(ManagedKey::MapEntryOk, None, &[Arg::Ref(map)], response)? {
            return Err(refused(RefusedReason::EntryRequirementsFailed));
        }
        let tier = mythic_tier as i32;
        if !r.call_bool(
            ManagedKey::MythicTierUnlocked,
            None,
            &[Arg::Ref(map), Arg::Int32(tier)],
            response,
        )? {
            return Err(refused(RefusedReason::EntryRequirementsFailed));
        }
        r.call_void(
            ManagedKey::EnterMythicMap,
            None,
            &[Arg::Ref(map), Arg::Int32(tier)],
            response,
        )?;
        let wm = r
            .rref(gm, FieldKey::GmWaveManager)
            .filter(|h| h.0 != 0)
            .ok_or_else(|| failed(FailureReason::NativeRejected))?;
        if r.ri32(wm, FieldKey::WmMythicTargetTier) == Some(tier) {
            Ok((Outcome::Ok, tier, 1))
        } else {
            Ok((Outcome::Failed(FailureReason::NativeRejected), tier, 0))
        }
    })();
    run.unwrap_or_else(|e| e)
}

fn set_difficulty(r: &mut Runner<'_>, difficulty: u32, response: &mut Response) -> PrimOut {
    let run: Result<PrimOut, PrimOut> = (|| {
        let max_d = r
            .static_i32(FieldKey::MaxDifficulty)
            .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
        let cur_d = r
            .static_i32(FieldKey::SelectedDifficulty)
            .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
        if difficulty > i32::MAX as u32 {
            return Err(refused(RefusedReason::DifficultyLocked));
        }
        let d = difficulty as i32;
        if d < 0 || d > max_d {
            return Err(refused(RefusedReason::DifficultyLocked));
        }
        if d == cur_d {
            return Ok((Outcome::NoOp, cur_d, 0));
        }
        let gm = r.singleton(SingletonKey::GameManager)?;
        r.require_not_scene_busy(gm)?;
        if r.cloud_pending(response)? {
            return Err(refused(RefusedReason::SceneBusy));
        }
        r.call_void(ManagedKey::SetDifficulty, None, &[Arg::Int32(d)], response)?;
        if r.static_i32(FieldKey::SelectedDifficulty) == Some(d) {
            Ok((Outcome::Ok, d, 1))
        } else {
            Ok((Outcome::Failed(FailureReason::NativeRejected), d, 0))
        }
    })();
    run.unwrap_or_else(|e| e)
}

fn equip_item(
    r: &mut Runner<'_>,
    equip_slot_id: u32,
    src_index: u32,
    response: &mut Response,
) -> PrimOut {
    let id_i32 = equip_slot_id.min(i32::MAX as u32) as i32;
    let run: Result<PrimOut, PrimOut> = (|| {
        if equip_slot_id > 64 {
            return Err(refused(RefusedReason::UnknownCommand));
        }
        let gm = r.gm_playing()?;
        r.require_not_scene_busy(gm)?;
        let tps = r.singleton(SingletonKey::TownPortal)?;
        if r.rbool(tps, FieldKey::PortalCasting) != Some(false) {
            return Err(refused(RefusedReason::SceneBusy));
        }
        if r.cloud_pending(response)? {
            return Err(refused(RefusedReason::SceneBusy));
        }
        let area_mgr = r.singleton(SingletonKey::AreaManager)?;
        if r.ri32(area_mgr, FieldKey::AreaGameArea) != Some(r.set.constants.game_area_town) {
            return Err(refused(RefusedReason::WrongGameStateOrArea));
        }

        // 第 1 步：全量只读校验（全部通过前绝不发起任何写操作）。
        let inv = r.singleton(SingletonKey::Inventory)?;
        let slots_arr = r
            .rref(inv, FieldKey::InventorySlots)
            .filter(|h| h.0 != 0)
            .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
        let len =
            r.rt.array_len(slots_arr)
                .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
        if src_index >= len || src_index > 4096 {
            return Err(refused(RefusedReason::ItemNotFound));
        }
        let slot =
            r.rt.array_ref_at(slots_arr, src_index)
                .filter(|h| h.0 != 0)
                .ok_or_else(|| refused(RefusedReason::ItemNotFound))?;
        if r.rbool(slot, FieldKey::InvSlotLocked) != Some(false) {
            return Err(refused(RefusedReason::LockedOrProtected));
        }
        if r.ri32(slot, FieldKey::InvSlotCount) != Some(1) {
            return Err(refused(RefusedReason::LockedOrProtected));
        }
        let item = r
            .rref(slot, FieldKey::InvSlotItem)
            .filter(|h| h.0 != 0 && r.rt.object_alive(*h))
            .ok_or_else(|| refused(RefusedReason::ItemNotFound))?;
        let uid = r
            .rref(slot, FieldKey::InvSlotUid)
            .filter(|h| h.0 != 0)
            .ok_or_else(|| refused(RefusedReason::ItemNotFound))?;
        if r.ri32(item, FieldKey::ItemType) != Some(r.set.constants.item_type_equipment) {
            return Err(refused(RefusedReason::LockedOrProtected));
        }
        match r.ri32(item, FieldKey::ItemRarity) {
            Some(rar) if rar != r.set.constants.item_rarity_divine => {}
            _ => return Err(refused(RefusedReason::LockedOrProtected)),
        }
        let slot_id = equip_slot_id as i32;
        let slot_type = r.call_i32(
            ManagedKey::EquipSlotToType,
            None,
            &[Arg::Int32(slot_id)],
            response,
        )?;
        if slot_type == r.set.constants.equip_slot_type_none {
            return Err(refused(RefusedReason::LockedOrProtected));
        }
        let fit = r.call_bool(
            ManagedKey::EquipFit,
            None,
            &[Arg::Ref(item), Arg::Int32(slot_id)],
            response,
        )?;
        let unlocked = r.call_bool(
            ManagedKey::EquipSlotUnlocked,
            None,
            &[Arg::Int32(slot_id)],
            response,
        )?;
        let level_ok = r.call_bool(
            ManagedKey::EquipLevelOk,
            None,
            &[Arg::Ref(item), Arg::Ref(uid)],
            response,
        )?;
        let class_ok = r.call_bool(ManagedKey::EquipClassOk, None, &[Arg::Ref(item)], response)?;
        let hidden = r.call_bool(
            ManagedKey::EquipBlackMistHidden,
            None,
            &[Arg::Ref(uid)],
            response,
        )?;
        let ring_conflict = r.call_bool(
            ManagedKey::EquipRingConflict,
            None,
            &[Arg::Ref(item), Arg::Ref(uid), Arg::Int32(slot_id)],
            response,
        )?;
        if !(fit && unlocked && level_ok && class_ok && !hidden && !ring_conflict) {
            return Err(refused(RefusedReason::LockedOrProtected));
        }
        let gen_obj = r.call_obj(ManagedKey::ItemByUid, None, &[Arg::Ref(uid)], response)?;
        if gen_obj.0 == 0 || r.rbool(gen_obj, FieldKey::GenLocked) != Some(false) {
            return Err(refused(RefusedReason::LockedOrProtected));
        }

        // 第 2 步：记录换装前旧装备。
        let old_before = r.call_obj(
            ManagedKey::EquipSlotItem,
            None,
            &[Arg::Int32(slot_id)],
            response,
        )?;
        let old_uid = r.call_obj(
            ManagedKey::EquipSlotUid,
            None,
            &[Arg::Int32(slot_id)],
            response,
        )?;

        // 第 3 步：写装备字典并同回调只读回读核对；此后任何失败立即停止且不补偿重试。
        let write_res = r.call_obj(
            ManagedKey::EquipWrite,
            None,
            &[Arg::Ref(item), Arg::Int32(slot_id), Arg::Ref(uid)],
            response,
        );
        let old_returned = with_stage(write_res, id_i32, 3)?;
        let readback: Result<bool, PrimOut> = (|| {
            let cur_item = r.call_obj(
                ManagedKey::EquipSlotItem,
                None,
                &[Arg::Int32(slot_id)],
                response,
            )?;
            let new_uid = r.call_obj(
                ManagedKey::EquipSlotUid,
                None,
                &[Arg::Int32(slot_id)],
                response,
            )?;
            Ok(cur_item == item && cur_item.0 != 0 && new_uid.0 != 0)
        })();
        let verified = with_stage(readback, id_i32, 3)?;
        if !verified {
            return Ok((Outcome::Failed(FailureReason::NativeRejected), id_i32, 1));
        }

        // 第 4 步：清源背包格。
        if r.rref(slot, FieldKey::InvSlotItem) != Some(item) {
            return Ok((Outcome::Failed(FailureReason::NativeRejected), id_i32, 3));
        }
        let clear_res = r.call_void(
            ManagedKey::InventoryClear,
            None,
            &[Arg::Int32(src_index as i32)],
            response,
        );
        with_stage(clear_res, id_i32, 3)?;

        // 第 5 步：旧装放回背包。
        if old_returned.0 != 0 {
            let add_res = r.call_bool(
                ManagedKey::InventoryAdd,
                None,
                &[Arg::Ref(old_returned), Arg::Int32(1), Arg::Ref(old_uid)],
                response,
            );
            match with_stage(add_res, id_i32, 4)? {
                true => Ok((Outcome::Ok, id_i32, 1)),
                false => Ok((Outcome::Failed(FailureReason::PartialEquip), id_i32, 4)),
            }
        } else if old_before.0 != 0 {
            Ok((Outcome::Failed(FailureReason::PartialEquip), id_i32, 5))
        } else {
            Ok((Outcome::Ok, id_i32, 2))
        }
    })();
    run.unwrap_or_else(|e| e)
}

fn mythic_advance(r: &mut Runner<'_>, next_tier: bool, response: &mut Response) -> PrimOut {
    let run: Result<PrimOut, PrimOut> = (|| {
        let gm = r.gm_playing()?;
        r.require_not_scene_busy(gm)?;
        if r.cloud_pending(response)? {
            return Err(refused(RefusedReason::SceneBusy));
        }
        let ui = r.singleton(SingletonKey::MythicCompletionUi)?;
        if r.rbool(ui, FieldKey::MythicPanelGuard) != Some(false) {
            return Err(refused(RefusedReason::CooldownOrNotReady));
        }
        r.call_void(
            ManagedKey::MythicResultAction,
            None,
            &[Arg::Bool(next_tier)],
            response,
        )?;
        if r.rbool(ui, FieldKey::MythicPanelGuard) == Some(true) {
            Ok((Outcome::Ok, i32::from(next_tier), 1))
        } else {
            Ok((
                Outcome::Refused(RefusedReason::CooldownOrNotReady),
                i32::from(next_tier),
                0,
            ))
        }
    })();
    run.unwrap_or_else(|e| e)
}

fn recover_death(r: &mut Runner<'_>, retreat: bool, response: &mut Response) -> PrimOut {
    let run: Result<PrimOut, PrimOut> = (|| {
        let gm = r.gm_playing()?;
        r.require_not_scene_busy(gm)?;
        let pc = r
            .rref(gm, FieldKey::GmPlayerController)
            .filter(|h| h.0 != 0 && r.rt.object_alive(*h))
            .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
        if r.ri32(pc, FieldKey::PcState) != Some(r.set.constants.player_state_dead) {
            return Err(refused(RefusedReason::CooldownOrNotReady));
        }
        if retreat {
            r.call_void(ManagedKey::DeathReturnTown, None, &[], response)?;
            Ok((Outcome::Ok, 1, 1))
        } else {
            r.call_void(ManagedKey::ReviveRestart, None, &[], response)?;
            Ok((Outcome::Ok, 0, 1))
        }
    })();
    run.unwrap_or_else(|e| e)
}

fn reconnect_slot(
    r: &mut Runner<'_>,
    mode: u32,
    slot_index: u32,
    response: &mut Response,
) -> PrimOut {
    let run: Result<PrimOut, PrimOut> = (|| {
        let mode_i = i32::try_from(mode).map_err(|_| refused(RefusedReason::UnknownCommand))?;
        if slot_index >= 16
            || (mode_i != r.set.constants.character_mode_local
                && mode_i != r.set.constants.character_mode_online)
        {
            return Err(refused(RefusedReason::UnknownCommand));
        }
        let gm = r.singleton(SingletonKey::GameManager)?;
        if r.ri32(gm, FieldKey::GmGameState) != Some(r.set.constants.game_state_main_menu) {
            return Err(refused(RefusedReason::WrongGameStateOrArea));
        }
        if r.rbool(gm, FieldKey::GmEnterGameBusy) != Some(false) {
            return Err(refused(RefusedReason::SceneBusy));
        }
        if r.cloud_pending(response)? {
            return Err(refused(RefusedReason::SceneBusy));
        }
        if mode_i == r.set.constants.character_mode_online {
            let ready = r.call_bool(ManagedKey::CloudSessionReady, None, &[], response)?;
            if !ready {
                return Err(refused(RefusedReason::CooldownOrNotReady));
            }
        }
        let rec = r.call_obj(
            ManagedKey::SaveSlotRecord,
            None,
            &[Arg::Int32(mode_i), Arg::Int32(slot_index as i32)],
            response,
        )?;
        if rec.0 == 0 {
            return Err(refused(RefusedReason::ItemNotFound));
        }
        // 首参硬编码 Bool(false)：任何协议参数都不能触发创建新角色。
        r.call_void(
            ManagedKey::ReconnectLoadSlot,
            None,
            &[
                Arg::Bool(false),
                Arg::Int32(mode_i),
                Arg::Int32(slot_index as i32),
            ],
            response,
        )?;
        Ok((Outcome::Ok, mode_i, slot_index as i32))
    })();
    run.unwrap_or_else(|e| e)
}
