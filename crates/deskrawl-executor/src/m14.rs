//! M14 白名单命令原语（`docs/m14a-spec.md` 第 2 节、`docs/m14b-spec.md` 第 3 节）。
//!
//! 全部逻辑只通过 `ArmM14` 核对过的方法、单例与字段句柄工作，只经 [`Il2cppRuntime`] trait
//! 接触运行时；异步网络/合成命令「发起一次立即返回 + 非阻塞轮询静态桥槽」，绝不阻塞等待，
//! 也绝不在这里重试任何写调用。

use std::collections::{HashMap, HashSet};

use deskrawl_exec_proto::{
    Command, FailureReason, M14MethodKey, M14QueryKind, M14SingletonKey, Outcome, RefusedReason,
    Response, layout::RESULT_MAX_JSON,
};

use crate::bridge::{self, Action3Layout, KIND_AUCTION_LIST, KIND_AUCTION_UPLOAD, KIND_CUBE};
use crate::runtime::{
    Arg, FieldHandle, Il2cppRuntime, InvokeResult, ObjectHandle, ReturnKind, Value,
};
use crate::state::{M14ArmedSet, ResolvedM14Method};

/// 字典字段运行时类型名（与 `il2cpp_type_get_name` 格式一致：泛型参数无空格）。
const TALENT_DICT_TYPE: &str = "System.Collections.Generic.Dictionary<System.String,TalentData>";
const LIFE_SKILL_DICT_TYPE: &str =
    "System.Collections.Generic.Dictionary<System.String,LifeSkillNodeData>";
/// 拍卖上传接口端点常量（仅内部编译期固定字符串允许 `/`）。
const AUCTION_UPLOAD_ENDPOINT: &str = "/auction/upload";
/// 只读查询单次返回的数组/字典遍历安全上限。
const MAX_RECIPES: u32 = 128;
const MAX_MERCHANT_SLOTS: u32 = 64;
const MAX_MERCHANT_ITEMS_PER_SLOT: u32 = 64;
const MAX_MERCHANT_TOTAL_ITEMS: usize = 96;
const MAX_DICT_ITEMS: usize = 256;

type PrimOut = (Outcome, i32, i32);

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
    set: &'a M14ArmedSet,
}

impl<'a> Runner<'a> {
    fn field(&self, key: &str) -> Result<FieldHandle, PrimOut> {
        self.set
            .get_field(key)
            .ok_or_else(|| failed(FailureReason::Internal))
    }

    fn rbool(&mut self, obj: ObjectHandle, key: &str) -> Option<bool> {
        let fh = self.field(key).ok()?;
        self.rt.read_bool(obj, fh)
    }

    fn ri32(&mut self, obj: ObjectHandle, key: &str) -> Option<i32> {
        let fh = self.field(key).ok()?;
        self.rt.read_i32(obj, fh)
    }

    fn rf32(&mut self, obj: ObjectHandle, key: &str) -> Option<f32> {
        let fh = self.field(key).ok()?;
        self.rt.read_f32(obj, fh)
    }

    fn rref(&mut self, obj: ObjectHandle, key: &str) -> Option<ObjectHandle> {
        let fh = self.field(key).ok()?;
        self.rt.read_ref(obj, fh)
    }

    fn rstr(&mut self, obj: ObjectHandle, key: &str) -> Option<String> {
        let h = self.rref(obj, key)?;
        if h.0 == 0 {
            return Some(String::new());
        }
        self.rt.read_string(h)
    }

    fn singleton_opt(&mut self, key: M14SingletonKey) -> Option<ObjectHandle> {
        let s = self.set.get_singleton(key)?;
        let read = self.rt.static_field_object(s.class, &s.static_field)?;
        if !read.self_typed {
            return None;
        }
        let obj = read.object.filter(|o| o.alive)?;
        if !self.rt.object_alive(obj.handle) {
            return None;
        }
        Some(obj.handle)
    }

    fn singleton(&mut self, key: M14SingletonKey) -> Result<ObjectHandle, PrimOut> {
        self.singleton_opt(key)
            .ok_or_else(|| refused(RefusedReason::ReceiverMissing))
    }

    fn rm(&self, key: M14MethodKey) -> Result<ResolvedM14Method, PrimOut> {
        self.set
            .get_method(key)
            .cloned()
            .ok_or_else(|| refused(RefusedReason::NotArmed))
    }

    fn receiver_for(&mut self, rm: &ResolvedM14Method) -> Result<Option<ObjectHandle>, PrimOut> {
        match rm.mode {
            deskrawl_exec_proto::ManagedMethodMode::Static => Ok(None),
            _ => {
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
        key: M14MethodKey,
        args: &[Arg],
        ret: ReturnKind,
        response: &mut Response,
    ) -> Result<Value, PrimOut> {
        let rm = self.rm(key)?;
        let recv = self.receiver_for(&rm)?;
        self.invoke_with_recv(key, recv, args, ret, response)
    }

    fn invoke_with_recv(
        &mut self,
        key: M14MethodKey,
        recv: Option<ObjectHandle>,
        args: &[Arg],
        ret: ReturnKind,
        response: &mut Response,
    ) -> Result<Value, PrimOut> {
        let rm = self.rm(key)?;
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
        key: M14MethodKey,
        recv: Option<ObjectHandle>,
        args: &[Arg],
        response: &mut Response,
    ) -> Result<bool, PrimOut> {
        match self.invoke_with_recv(key, recv, args, ReturnKind::Bool, response)? {
            Value::Bool(b) => Ok(b),
            _ => Err(failed(FailureReason::Internal)),
        }
    }

    fn call_i32(
        &mut self,
        key: M14MethodKey,
        recv: Option<ObjectHandle>,
        args: &[Arg],
        response: &mut Response,
    ) -> Result<i32, PrimOut> {
        match self.invoke_with_recv(key, recv, args, ReturnKind::Int32, response)? {
            Value::Int32(n) => Ok(n),
            _ => Err(failed(FailureReason::Internal)),
        }
    }

    fn call_obj(
        &mut self,
        key: M14MethodKey,
        args: &[Arg],
        response: &mut Response,
    ) -> Result<ObjectHandle, PrimOut> {
        match self.invoke_raw(key, args, ReturnKind::Object, response)? {
            Value::Object(h) => Ok(h),
            Value::Void => Ok(ObjectHandle(0)),
            _ => Err(refused(RefusedReason::ItemNotFound)),
        }
    }

    /// 通用写命令安全前置（线程、适配包摘要、存档不忙、Playing + Town、无切图忙与云请求未决）。
    fn check_write_gates(
        &mut self,
        req_digest: [u8; 32],
        response: &mut Response,
    ) -> Result<(), PrimOut> {
        if self.set.adapter_digest != req_digest {
            return Err(refused(RefusedReason::NotArmed));
        }
        if self.rt.save_system_busy(&self.set.save_busy) != Some(false) {
            return Err(refused(RefusedReason::SaveBusy));
        }
        let gm = self
            .singleton_opt(M14SingletonKey::GameManager)
            .ok_or_else(|| refused(RefusedReason::WrongGameStateOrArea))?;
        if self.ri32(gm, "gm_game_state") != Some(self.set.constants.game_state_playing) {
            return Err(refused(RefusedReason::WrongGameStateOrArea));
        }
        let area = self
            .singleton_opt(M14SingletonKey::AreaManager)
            .ok_or_else(|| refused(RefusedReason::WrongGameStateOrArea))?;
        if self.ri32(area, "area_game_area") != Some(self.set.constants.game_area_town) {
            return Err(refused(RefusedReason::WrongGameStateOrArea));
        }
        if self.rbool(gm, "gm_scene_busy") != Some(false) {
            return Err(refused(RefusedReason::SceneBusy));
        }
        let ss = self
            .singleton_opt(M14SingletonKey::SaveSystem)
            .ok_or_else(|| refused(RefusedReason::WrongGameStateOrArea))?;
        if self.ri32(ss, "save_character_mode").is_none() {
            return Err(refused(RefusedReason::WrongGameStateOrArea));
        }
        if self.call_bool(M14MethodKey::CloudRequestsPending, None, &[], response)? {
            return Err(refused(RefusedReason::SceneBusy));
        }
        Ok(())
    }

    /// 读背包格下标对应的 uid 字符串（槽不存在或 uid 为空返回 `None`）。
    fn slot_uid(&mut self, slot_obj: ObjectHandle) -> Option<String> {
        if slot_obj.0 == 0 || !self.rt.object_alive(slot_obj) {
            return None;
        }
        self.rstr(slot_obj, "inv_slot_uid")
            .filter(|s| !s.is_empty())
    }

    /// 组装异步回调所需字段偏移布局；缺失任一必需字段偏移时返回 `None`。
    fn build_layout(&mut self, keys: &[&str]) -> Option<Action3Layout> {
        let off = |this: &mut Self, k: &str| -> Option<u32> {
            let fh = this.field(k).ok()?;
            let o = this.rt.field_offset_of(fh)?;
            (o != 0).then_some(o)
        };
        let mut layout = Action3Layout::default();
        for k in keys {
            let o = off(self, k)?;
            match *k {
                "cres_upgraded" => layout.cres_upgraded = o,
                "cres_gold_cost" => layout.cres_gold_cost = o,
                "cres_output_uid" => layout.cres_output_uid = o,
                "cres_output_item" => layout.cres_output_item = o,
                "acr_mail_unclaimed" => layout.mail_unclaimed = o,
                "aer_error" => layout.err_error = o,
                "aer_cancel_in" => layout.err_cancel_in = o,
                "aui_enabled" => layout.list_enabled = o,
                "aui_listings" => layout.list_listings = o,
                "al_instance_id" => layout.al_instance_id = o,
                "al_base_item" => layout.al_base_item = o,
                "al_rarity" => layout.al_rarity = o,
                "al_cancel_in" => layout.al_cancel_in = o,
                "al_pending" => layout.al_pending = o,
                "al_received" => layout.al_received = o,
                _ => return None,
            }
        }
        if let Some((len_off, data_off)) = self.rt.array_header_offsets() {
            layout.array_len_off = len_off;
            layout.array_data_off = data_off;
        } else {
            return None;
        }
        Some(layout)
    }

    /// 背包是否仍存在指定 `ItemUid`。
    fn inventory_has_uid_str(&mut self, uid: &str) -> Result<bool, PrimOut> {
        let inv = self.singleton(M14SingletonKey::Inventory)?;
        let arr = self
            .rref(inv, "inventory_slots")
            .filter(|h| h.0 != 0)
            .ok_or_else(|| refused(RefusedReason::ItemNotFound))?;
        let len = self.rt.array_len(arr).unwrap_or(0).min(4096);
        for i in 0..len {
            let Some(slot) = self.rt.array_ref_at(arr, i) else {
                continue;
            };
            if self.slot_uid(slot).as_deref() == Some(uid) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// 读取指定背包格的槽对象、`ItemData` 引用，并核对 uid 与锁定状态。
    fn checked_slot(
        &mut self,
        slot_index: u32,
        expected_uid: &str,
        check_locked: bool,
    ) -> Result<(ObjectHandle, ObjectHandle), PrimOut> {
        let inv = self.singleton(M14SingletonKey::Inventory)?;
        let arr = self
            .rref(inv, "inventory_slots")
            .filter(|h| h.0 != 0)
            .ok_or_else(|| refused(RefusedReason::ItemNotFound))?;
        let len = self.rt.array_len(arr).unwrap_or(0);
        if slot_index >= len || len > 4096 {
            return Err(refused(RefusedReason::ItemNotFound));
        }
        let slot = self
            .rt
            .array_ref_at(arr, slot_index)
            .filter(|h| h.0 != 0)
            .ok_or_else(|| refused(RefusedReason::ItemNotFound))?;
        if self.slot_uid(slot).as_deref() != Some(expected_uid) {
            return Err(refused(RefusedReason::ItemNotFound));
        }
        if check_locked && self.rbool(slot, "inv_slot_locked") != Some(false) {
            return Err(refused(RefusedReason::LockedOrProtected));
        }
        let item = self
            .rref(slot, "inv_slot_item")
            .filter(|h| h.0 != 0)
            .ok_or_else(|| refused(RefusedReason::ItemNotFound))?;
        Ok((slot, item))
    }
}

fn shorten(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    text.chars().take(max_chars).collect()
}

/// 把只读 JSON 写入 `response.result`，超出结果区容量时按尾部逐条裁剪列表并标记 `truncated`。
fn set_result_json(response: &mut Response, mut v: serde_json::Value, list_key: &str) {
    loop {
        let s = serde_json::to_string(&v).unwrap_or_else(|_| "{\"error\":\"encode\"}".to_owned());
        if s.len() <= RESULT_MAX_JSON {
            response.result = Some(s);
            return;
        }
        let popped = v
            .get_mut(list_key)
            .and_then(|arr| arr.as_array_mut())
            .and_then(|arr| {
                if arr.is_empty() {
                    None
                } else {
                    arr.pop();
                    Some(true)
                }
            });
        if popped.is_none() {
            response.result = Some("{\"error\":\"result_too_large\"}".to_owned());
            return;
        }
        if let Some(obj) = v.as_object_mut() {
            obj.insert("truncated".to_owned(), serde_json::Value::Bool(true));
        }
    }
}

/// M14 命令统一入口（`ArmM14` 之外的 21..=26）。
pub(crate) fn run_m14(
    command: &Command,
    req_adapter_digest: [u8; 32],
    rt: &mut dyn Il2cppRuntime,
    platform: &dyn crate::runtime::Platform,
    set: &M14ArmedSet,
    threads_ok: bool,
    response: &mut Response,
) -> Outcome {
    response.before_signature = rt.inventory_digest().unwrap_or(0);
    let (outcome, a, b) = match run_m14_inner(
        command,
        req_adapter_digest,
        rt,
        platform,
        set,
        threads_ok,
        response,
    ) {
        Ok(v) | Err(v) => v,
    };
    response.returned_a = a;
    response.returned_b = b;
    response.after_signature = rt.inventory_digest().unwrap_or(0);
    outcome
}

fn run_m14_inner(
    command: &Command,
    req_adapter_digest: [u8; 32],
    rt: &mut dyn Il2cppRuntime,
    platform: &dyn crate::runtime::Platform,
    set: &M14ArmedSet,
    threads_ok: bool,
    response: &mut Response,
) -> Result<PrimOut, PrimOut> {
    if !threads_ok {
        return Err(refused(RefusedReason::ThreadMismatch));
    }
    if set.adapter_digest != req_adapter_digest {
        return Err(refused(RefusedReason::NotArmed));
    }
    let now_ms = platform.monotonic_ms();

    // AsyncPoll / AsyncClear 只操作内存桥槽，不依赖游戏对象与存档忙状态，任何游戏状态下都可收尾。
    if let Command::M14Query { kind, channel } = command {
        match kind {
            M14QueryKind::AsyncPoll => {
                let (code, snap) = bridge::poll_slot(*channel, now_ms);
                let state_name = match code {
                    0 => "running",
                    4 => "timeout",
                    3 => "idle",
                    _ => "done",
                };
                set_result_json(
                    response,
                    serde_json::from_str(&snap.to_poll_json(state_name))
                        .unwrap_or_else(|_| serde_json::json!({"state": state_name})),
                    "listings",
                );
                return Ok((Outcome::Ok, code, 0));
            }
            M14QueryKind::AsyncClear => {
                bridge::release_channel(rt, *channel);
                return Ok((Outcome::Ok, 0, 0));
            }
            _ => {}
        }
    }

    let mut r = Runner { rt, set };

    match command {
        Command::M14Query { kind, channel } => match kind {
            M14QueryKind::CubeRecipes => {
                if r.rt.save_system_busy(&r.set.save_busy).is_none() {
                    return Err(refused(RefusedReason::SaveBusy));
                }
                let recipes_arr = r.call_obj(M14MethodKey::CubeRecipes, &[], response)?;
                let mut items = Vec::new();
                if recipes_arr.0 != 0 {
                    let len = r.rt.array_len(recipes_arr).unwrap_or(0).min(MAX_RECIPES);
                    for i in 0..len {
                        let Some(rec) = r.rt.array_ref_at(recipes_arr, i) else {
                            continue;
                        };
                        if rec.0 == 0 {
                            continue;
                        }
                        let from = r.rstr(rec, "cube_from").unwrap_or_default();
                        let to = r.rstr(rec, "cube_to").unwrap_or_default();
                        let chance = r.rf32(rec, "cube_chance").unwrap_or(0.0) as f64;
                        items.push(serde_json::json!({
                            "from": shorten(&from, 64),
                            "to": shorten(&to, 64),
                            "chance": (chance * 10000.0).round() / 10000.0,
                            "count": r.ri32(rec, "cube_count").unwrap_or(0),
                            "gold_cost": r.ri32(rec, "cube_gold_cost").unwrap_or(0),
                            "min_item_level": r.ri32(rec, "cube_min_item_level").unwrap_or(0),
                        }));
                    }
                }
                set_result_json(
                    response,
                    serde_json::json!({"recipes": items, "truncated": false}),
                    "recipes",
                );
                Ok(out(Outcome::Ok))
            }
            M14QueryKind::TalentState => {
                if r.rt.save_system_busy(&r.set.save_busy).is_none() {
                    return Err(refused(RefusedReason::SaveBusy));
                }
                let ss = r
                    .singleton_opt(M14SingletonKey::SaveSystem)
                    .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
                let Some(tb) = r.singleton_opt(M14SingletonKey::TalentBook) else {
                    set_result_json(
                        response,
                        serde_json::json!({"book_ready": false, "remaining": 0, "nodes": [], "truncated": false}),
                        "nodes",
                    );
                    return Ok(out(Outcome::Ok));
                };
                let remaining = r.ri32(tb, "tal_remaining").unwrap_or(0);
                let ss_class = r
                    .set
                    .get_singleton(M14SingletonKey::SaveSystem)
                    .map(|s| s.class)
                    .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
                let mut nodes_json = Vec::new();
                if let Some(dict_fh) = r.rt.find_instance_field_by_type(ss_class, TALENT_DICT_TYPE)
                    && let Some(dict_obj) = r.rt.read_ref(ss, dict_fh)
                    && dict_obj.0 != 0
                    && let Some(entries) = r.rt.dict_ref_entries(dict_obj)
                {
                    let mut addr_key: HashMap<usize, String> = HashMap::new();
                    for (k_obj, v_obj) in &entries {
                        if let Some(s) = r.rt.read_string(*k_obj).filter(|s| !s.is_empty()) {
                            addr_key.insert(v_obj.0, s);
                        }
                    }
                    for (k_obj, node) in entries.into_iter().take(MAX_DICT_ITEMS) {
                        if node.0 == 0 {
                            continue;
                        }
                        let Some(key) = r.rt.read_string(k_obj).filter(|s| !s.is_empty()) else {
                            continue;
                        };
                        let invested = r.call_i32(
                            M14MethodKey::TalentInvested,
                            Some(tb),
                            &[Arg::Ref(node)],
                            response,
                        )?;
                        let can_add = r.call_bool(
                            M14MethodKey::TalentCanAdd,
                            Some(tb),
                            &[Arg::Ref(node)],
                            response,
                        )?;
                        let prereq = r
                            .rref(node, "tal_prereq")
                            .filter(|h| h.0 != 0)
                            .and_then(|h| addr_key.get(&h.0).cloned())
                            .map(|s| shorten(&s, 96));
                        nodes_json.push(serde_json::json!({
                            "key": shorten(&key, 96),
                            "invested": invested,
                            "max_points": r.ri32(node, "tal_max_points").unwrap_or(0),
                            "level_req": r.ri32(node, "tal_level_req").unwrap_or(0),
                            "can_add": can_add,
                            "demo": r.rbool(node, "tal_demo").unwrap_or(false),
                            "prereq": prereq,
                        }));
                    }
                }
                set_result_json(
                    response,
                    serde_json::json!({
                        "book_ready": true,
                        "remaining": remaining,
                        "nodes": nodes_json,
                        "truncated": false,
                    }),
                    "nodes",
                );
                Ok(out(Outcome::Ok))
            }
            M14QueryKind::LifeSkillState => {
                if r.rt.save_system_busy(&r.set.save_busy).is_none() {
                    return Err(refused(RefusedReason::SaveBusy));
                }
                let ss = r
                    .singleton_opt(M14SingletonKey::SaveSystem)
                    .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
                let Some(lb) = r.singleton_opt(M14SingletonKey::LifeSkillBook) else {
                    set_result_json(
                        response,
                        serde_json::json!({"book_ready": false, "nodes": [], "truncated": false}),
                        "nodes",
                    );
                    return Ok(out(Outcome::Ok));
                };
                let ss_class = r
                    .set
                    .get_singleton(M14SingletonKey::SaveSystem)
                    .map(|s| s.class)
                    .ok_or_else(|| refused(RefusedReason::ReceiverMissing))?;
                let mut nodes_json = Vec::new();
                if let Some(dict_fh) =
                    r.rt.find_instance_field_by_type(ss_class, LIFE_SKILL_DICT_TYPE)
                    && let Some(dict_obj) = r.rt.read_ref(ss, dict_fh)
                    && dict_obj.0 != 0
                    && let Some(entries) = r.rt.dict_ref_entries(dict_obj)
                {
                    let mut addr_key: HashMap<usize, String> = HashMap::new();
                    for (k_obj, v_obj) in &entries {
                        if let Some(s) = r.rt.read_string(*k_obj).filter(|s| !s.is_empty()) {
                            addr_key.insert(v_obj.0, s);
                        }
                    }
                    for (k_obj, node) in entries.into_iter().take(MAX_DICT_ITEMS) {
                        if node.0 == 0 {
                            continue;
                        }
                        let Some(key) = r.rt.read_string(k_obj).filter(|s| !s.is_empty()) else {
                            continue;
                        };
                        let level = r.call_i32(
                            M14MethodKey::LifeSkillLevel,
                            Some(lb),
                            &[Arg::Ref(node)],
                            response,
                        )?;
                        let next_cost = r.call_i32(
                            M14MethodKey::LifeSkillNextCost,
                            Some(lb),
                            &[Arg::Ref(node)],
                            response,
                        )?;
                        let can_learn = r.call_bool(
                            M14MethodKey::LifeSkillCanLearn,
                            Some(lb),
                            &[Arg::Ref(node)],
                            response,
                        )?;
                        let prereq = r
                            .rref(node, "ls_prereq")
                            .filter(|h| h.0 != 0)
                            .and_then(|h| addr_key.get(&h.0).cloned())
                            .map(|s| shorten(&s, 96));
                        let max_level = r.ri32(node, "ls_max_level").unwrap_or(0);
                        let effective_can_learn = can_learn && level < max_level && next_cost > 0;
                        nodes_json.push(serde_json::json!({
                            "key": shorten(&key, 96),
                            "level": level,
                            "max_level": max_level,
                            "next_cost": next_cost,
                            "can_learn": effective_can_learn,
                            "prereq": prereq,
                        }));
                    }
                }
                set_result_json(
                    response,
                    serde_json::json!({"book_ready": true, "nodes": nodes_json, "truncated": false}),
                    "nodes",
                );
                Ok(out(Outcome::Ok))
            }
            M14QueryKind::MerchantState => {
                if r.rt.save_system_busy(&r.set.save_busy).is_none() {
                    return Err(refused(RefusedReason::SaveBusy));
                }
                let ss = r.singleton(M14SingletonKey::SaveSystem)?;
                let stock_arr = r.rref(ss, "gs_gamble_stock").unwrap_or(ObjectHandle(0));
                let mut slots_json = Vec::new();
                let mut total_items = 0usize;
                if stock_arr.0 != 0 {
                    let slen =
                        r.rt.array_len(stock_arr)
                            .unwrap_or(0)
                            .min(MAX_MERCHANT_SLOTS);
                    for i in 0..slen {
                        if total_items >= MAX_MERCHANT_TOTAL_ITEMS {
                            break;
                        }
                        let Some(slot_obj) = r.rt.array_ref_at(stock_arr, i) else {
                            continue;
                        };
                        if slot_obj.0 == 0 {
                            continue;
                        }
                        let items_arr = r.rref(slot_obj, "gst_items").unwrap_or(ObjectHandle(0));
                        let mut items_json = Vec::new();
                        if items_arr.0 != 0 {
                            let ilen =
                                r.rt.array_len(items_arr)
                                    .unwrap_or(0)
                                    .min(MAX_MERCHANT_ITEMS_PER_SLOT);
                            for j in 0..ilen {
                                if total_items >= MAX_MERCHANT_TOTAL_ITEMS {
                                    break;
                                }
                                let Some(it) = r.rt.array_ref_at(items_arr, j) else {
                                    continue;
                                };
                                if it.0 == 0 {
                                    continue;
                                }
                                total_items += 1;
                                items_json.push(serde_json::json!({
                                    "base_item_id": shorten(&r.rstr(it, "gsi_base_item").unwrap_or_default(), 64),
                                    "slot": shorten(&r.rstr(it, "gsi_slot").unwrap_or_default(), 32),
                                    "rarity": shorten(&r.rstr(it, "gsi_rarity").unwrap_or_default(), 24),
                                    "price": r.ri32(it, "gsi_price").unwrap_or(0),
                                    "item_level": r.ri32(it, "gsi_item_level").unwrap_or(0),
                                }));
                            }
                        }
                        slots_json.push(serde_json::json!({
                            "slot": shorten(&r.rstr(slot_obj, "gst_slot").unwrap_or_default(), 32),
                            "level": r.ri32(slot_obj, "gst_level").unwrap_or(0),
                            "items": items_json,
                        }));
                    }
                }
                set_result_json(
                    response,
                    serde_json::json!({"slots": slots_json, "truncated": false}),
                    "slots",
                );
                Ok(out(Outcome::Ok))
            }
            M14QueryKind::AuctionListStart => {
                if *channel != 2 {
                    return Err(refused(RefusedReason::UnknownCommand));
                }
                if r.rt.save_system_busy(&r.set.save_busy) == Some(true) {
                    return Err(refused(RefusedReason::SaveBusy));
                }
                if !bridge::slot_idle(2) {
                    return Err(refused(RefusedReason::Reentrant));
                }
                let rm = r.rm(M14MethodKey::AuctionListFetch)?;
                let recv = r.receiver_for(&rm)?;
                let layout = r
                    .build_layout(&[
                        "aui_enabled",
                        "aui_listings",
                        "al_instance_id",
                        "al_base_item",
                        "al_rarity",
                        "al_cancel_in",
                        "al_pending",
                        "al_received",
                    ])
                    .ok_or_else(|| failed(FailureReason::Internal))?;
                if !bridge::prepare_async(2, KIND_AUCTION_LIST, now_ms, layout) {
                    return Err(refused(RefusedReason::Reentrant));
                }
                bridge::set_bridge_enabled(true);
                let Some(del) =
                    r.rt.create_action3_delegate(&rm.method, 0, 2, KIND_AUCTION_LIST, layout)
                else {
                    bridge::release_channel(r.rt, 2);
                    return Err(failed(FailureReason::Internal));
                };
                bridge::store_gc_handle(2, del.gc_handle);
                match r
                    .rt
                    .invoke(&rm.method, recv, &[Arg::Ref(del.object)], ReturnKind::Void)
                {
                    InvokeResult::ManagedException(text) => {
                        response.exception = Some(text);
                        bridge::release_channel(r.rt, 2);
                        Err(failed(FailureReason::ManagedException))
                    }
                    InvokeResult::Ok(_) => {
                        let (code, _) = bridge::poll_slot(2, now_ms);
                        Ok((Outcome::Ok, if code == 1 || code == 2 { 1 } else { 0 }, 0))
                    }
                }
            }
            M14QueryKind::InventoryInstances => {
                // 只读枚举背包格：返回 uid、gen.InstanceId、gpc 预检与物品类型/品质，绝不发起上传。
                // 调用白名单已核对的只读查询 dyk / 纯谓词 gpc，不写内存、不改锁定、不走网络。
                if r.rt.save_system_busy(&r.set.save_busy).is_none() {
                    return Err(refused(RefusedReason::SaveBusy));
                }
                const MAX_INV_ITEMS: usize = 512;
                let inv = r.singleton(M14SingletonKey::Inventory)?;
                let mut items = Vec::new();
                if let Some(arr) = r.rref(inv, "inventory_slots").filter(|h| h.0 != 0) {
                    let len = r.rt.array_len(arr).unwrap_or(0).min(4096);
                    for i in 0..len {
                        if items.len() >= MAX_INV_ITEMS {
                            break;
                        }
                        let Some(slot) = r.rt.array_ref_at(arr, i).filter(|h| h.0 != 0) else {
                            continue;
                        };
                        let Some(uid) = r.slot_uid(slot).filter(|s| !s.is_empty()) else {
                            continue;
                        };
                        let Some(item_obj) = r.rref(slot, "inv_slot_item").filter(|h| h.0 != 0)
                        else {
                            continue;
                        };
                        let Some(uid_str) = r.rt.string_new_utf8(&uid) else {
                            continue;
                        };
                        let gen_obj = match r.call_obj(
                            M14MethodKey::ItemByUid,
                            &[Arg::Ref(uid_str)],
                            response,
                        ) {
                            Ok(h) => h,
                            Err(_) => {
                                response.exception = None;
                                ObjectHandle(0)
                            }
                        };
                        let instance_id = if gen_obj.0 != 0 {
                            r.rstr(gen_obj, "gen_instance_id").unwrap_or_default()
                        } else {
                            String::new()
                        };
                        let tradable = match r.call_bool(
                            M14MethodKey::AuctionTradable,
                            None,
                            &[Arg::Ref(item_obj), Arg::Ref(uid_str)],
                            response,
                        ) {
                            Ok(v) => v,
                            Err(_) => {
                                response.exception = None;
                                false
                            }
                        };
                        items.push(serde_json::json!({
                            "slot_index": i,
                            "uid": uid,
                            "instance_id": shorten(&instance_id, 64),
                            "tradable": tradable,
                            "locked": r.rbool(slot, "inv_slot_locked").unwrap_or(true),
                            "item_type": r.ri32(item_obj, "item_type").unwrap_or(-1),
                            "item_rarity": r.ri32(item_obj, "item_rarity").unwrap_or(-1),
                            "upgrade_level": if gen_obj.0 != 0 { r.ri32(gen_obj, "gen_upgrade_level").unwrap_or(0) } else { 0 },
                            "upgrade_attempts": if gen_obj.0 != 0 { r.ri32(gen_obj, "gen_upgrade_attempts").unwrap_or(0) } else { 0 },
                            "socket_count": if gen_obj.0 != 0 { r.ri32(gen_obj, "gen_socket_count").unwrap_or(0) } else { 0 },
                        }));
                    }
                }
                set_result_json(response, serde_json::json!({ "items": items }), "items");
                Ok((Outcome::Ok, 0, 0))
            }
            M14QueryKind::AsyncPoll | M14QueryKind::AsyncClear => {
                Err(refused(RefusedReason::UnknownCommand))
            }
        },
        Command::CubeTransmute { slots, uids } => {
            r.check_write_gates(req_adapter_digest, response)?;
            if !(1..=10).contains(&slots.len()) || uids.len() != slots.len() {
                return Err(refused(RefusedReason::UnknownCommand));
            }
            if !bridge::slot_idle(1) {
                return Err(refused(RefusedReason::Reentrant));
            }
            let mut distinct = HashSet::new();
            for s in slots {
                if !distinct.insert(*s) {
                    return Err(refused(RefusedReason::UnknownCommand));
                }
            }
            for (idx, uid) in slots.iter().zip(uids.iter()) {
                r.checked_slot(*idx, uid, true)?;
            }
            let rm = r.rm(M14MethodKey::CubeTransmute)?;
            let recv = r.receiver_for(&rm)?;
            let mut str_handles = Vec::with_capacity(uids.len());
            for u in uids {
                let h =
                    r.rt.string_new_utf8(u)
                        .ok_or_else(|| failed(FailureReason::Internal))?;
                str_handles.push(h);
            }
            let str_arr =
                r.rt.string_array_new(&rm.method, 0, &str_handles)
                    .ok_or_else(|| failed(FailureReason::Internal))?;
            let layout = r
                .build_layout(&[
                    "cres_upgraded",
                    "cres_gold_cost",
                    "cres_output_uid",
                    "cres_output_item",
                ])
                .ok_or_else(|| failed(FailureReason::Internal))?;
            if !bridge::prepare_async(1, KIND_CUBE, now_ms, layout) {
                return Err(refused(RefusedReason::Reentrant));
            }
            bridge::set_bridge_enabled(true);
            let Some(del) =
                r.rt.create_action3_delegate(&rm.method, 1, 1, KIND_CUBE, layout)
            else {
                bridge::release_channel(r.rt, 1);
                return Err(failed(FailureReason::Internal));
            };
            bridge::store_gc_handle(1, del.gc_handle);
            match r.rt.invoke(
                &rm.method,
                recv,
                &[Arg::Ref(str_arr), Arg::Ref(del.object)],
                ReturnKind::Void,
            ) {
                InvokeResult::ManagedException(text) => {
                    response.exception = Some(text);
                    bridge::release_channel(r.rt, 1);
                    Err(failed(FailureReason::ManagedException))
                }
                InvokeResult::Ok(_) => {
                    let (code, _) = bridge::poll_slot(1, now_ms);
                    Ok((Outcome::Ok, if code == 1 || code == 2 { 1 } else { 0 }, 0))
                }
            }
        }
        Command::AuctionUploadStart {
            slot_index,
            uid,
            instance_id,
        } => {
            r.check_write_gates(req_adapter_digest, response)?;
            if !bridge::slot_idle(3) {
                return Err(refused(RefusedReason::Reentrant));
            }
            let (_, item_obj) = r.checked_slot(*slot_index, uid, false)?;
            let uid_str =
                r.rt.string_new_utf8(uid)
                    .ok_or_else(|| failed(FailureReason::Internal))?;
            let gen_obj = r.call_obj(M14MethodKey::ItemByUid, &[Arg::Ref(uid_str)], response)?;
            if gen_obj.0 == 0
                || r.rstr(gen_obj, "gen_instance_id").as_deref() != Some(instance_id.as_str())
            {
                return Err(refused(RefusedReason::ItemNotFound));
            }
            let tradable = r.call_bool(
                M14MethodKey::AuctionTradable,
                None,
                &[Arg::Ref(item_obj), Arg::Ref(uid_str)],
                response,
            )?;
            if !tradable {
                return Err((Outcome::Refused(RefusedReason::LockedOrProtected), 0, 1));
            }
            let ep_str =
                r.rt.string_new_utf8(AUCTION_UPLOAD_ENDPOINT)
                    .ok_or_else(|| failed(FailureReason::Internal))?;
            let iid_str =
                r.rt.string_new_utf8(instance_id)
                    .ok_or_else(|| failed(FailureReason::Internal))?;
            let rm = r.rm(M14MethodKey::AuctionUpload)?;
            let recv = r.receiver_for(&rm)?;
            let layout = r
                .build_layout(&["acr_mail_unclaimed", "aer_error", "aer_cancel_in"])
                .ok_or_else(|| failed(FailureReason::Internal))?;
            if !bridge::prepare_async(3, KIND_AUCTION_UPLOAD, now_ms, layout) {
                return Err(refused(RefusedReason::Reentrant));
            }
            bridge::set_bridge_enabled(true);
            let Some(del) =
                r.rt.create_action3_delegate(&rm.method, 2, 3, KIND_AUCTION_UPLOAD, layout)
            else {
                bridge::release_channel(r.rt, 3);
                return Err(failed(FailureReason::Internal));
            };
            bridge::store_gc_handle(3, del.gc_handle);
            match r.rt.invoke(
                &rm.method,
                recv,
                &[Arg::Ref(ep_str), Arg::Ref(iid_str), Arg::Ref(del.object)],
                ReturnKind::Void,
            ) {
                InvokeResult::ManagedException(text) => {
                    response.exception = Some(text);
                    bridge::release_channel(r.rt, 3);
                    Err(failed(FailureReason::ManagedException))
                }
                InvokeResult::Ok(_) => {
                    let (code, _) = bridge::poll_slot(3, now_ms);
                    Ok((Outcome::Ok, if code == 1 || code == 2 { 1 } else { 0 }, 0))
                }
            }
        }
        Command::AuctionLocalRemove { slot_index, uid } => {
            r.check_write_gates(req_adapter_digest, response)?;
            let present = r.inventory_has_uid_str(uid)?;
            if !present {
                return Ok((Outcome::NoOp, 0, 0));
            }
            // slot_index 参数仅作定位线索：已核对目标 uid 仍在背包，精确移除按 uid 谓词进行。
            let _ = slot_index;
            bridge::release_channel(r.rt, 4);
            if !bridge::bind_predicate(4, uid) {
                return Err(refused(RefusedReason::UnknownCommand));
            }
            let rm = r.rm(M14MethodKey::RemoveByUidPred)?;
            let recv = r.receiver_for(&rm)?;
            let Some(del) = r.rt.create_predicate_delegate(&rm.method, 0, 4, uid) else {
                bridge::release_channel(r.rt, 4);
                return Err(failed(FailureReason::Internal));
            };
            bridge::store_gc_handle(4, del.gc_handle);
            let invoke_res =
                r.rt.invoke(&rm.method, recv, &[Arg::Ref(del.object)], ReturnKind::Int32);
            // 谓词委托只在同步 euu 内使用：无论结果如何立即释放通道 4 与 GC 句柄。
            bridge::release_channel(r.rt, 4);
            let removed = match invoke_res {
                InvokeResult::ManagedException(text) => {
                    response.exception = Some(text);
                    return Err(failed(FailureReason::ManagedException));
                }
                InvokeResult::Ok(Value::Int32(n)) => n,
                InvokeResult::Ok(_) => return Ok((Outcome::Unknown, 0, 0)),
            };
            if removed == 0 {
                let still = r.inventory_has_uid_str(uid)?;
                return Ok((
                    if still {
                        Outcome::Unknown
                    } else {
                        Outcome::NoOp
                    },
                    0,
                    0,
                ));
            }
            r.invoke_raw(
                M14MethodKey::CubeSave,
                &[Arg::Bool(false)],
                ReturnKind::Void,
                response,
            )?;
            let u_str =
                r.rt.string_new_utf8(uid)
                    .ok_or_else(|| failed(FailureReason::Internal))?;
            let has = r.call_bool(
                M14MethodKey::InventoryHasUid,
                None,
                &[Arg::Ref(u_str)],
                response,
            )?;
            if has {
                Ok((Outcome::Unknown, removed, 0))
            } else {
                Ok((Outcome::Ok, removed, 0))
            }
        }
        Command::TalentAddPoint { key, .. } => {
            r.check_write_gates(req_adapter_digest, response)?;
            let tb = r.singleton(M14SingletonKey::TalentBook)?;
            let key_str =
                r.rt.string_new_utf8(key)
                    .ok_or_else(|| failed(FailureReason::Internal))?;
            let node = r.call_obj(M14MethodKey::TalentByKey, &[Arg::Ref(key_str)], response)?;
            if node.0 == 0 {
                return Err(refused(RefusedReason::ItemNotFound));
            }
            if r.rbool(node, "tal_demo") == Some(true) {
                return Err(refused(RefusedReason::LockedOrProtected));
            }
            let before = r.call_i32(
                M14MethodKey::TalentInvested,
                Some(tb),
                &[Arg::Ref(node)],
                response,
            )?;
            let can_add = r.call_bool(
                M14MethodKey::TalentCanAdd,
                Some(tb),
                &[Arg::Ref(node)],
                response,
            )?;
            let remaining = r.ri32(tb, "tal_remaining").unwrap_or(0);
            if !can_add || remaining <= 0 {
                return Err(refused(RefusedReason::CooldownOrNotReady));
            }
            r.invoke_with_recv(
                M14MethodKey::TalentAdd,
                Some(tb),
                &[Arg::Ref(node)],
                ReturnKind::Void,
                response,
            )?;
            let after = r.call_i32(
                M14MethodKey::TalentInvested,
                Some(tb),
                &[Arg::Ref(node)],
                response,
            )?;
            let remaining_after = r.ri32(tb, "tal_remaining").unwrap_or(0);
            if after == before.saturating_add(1) {
                Ok((Outcome::Ok, after, remaining_after))
            } else {
                Ok((Outcome::Unknown, after, remaining_after))
            }
        }
        Command::LifeSkillLearn { key, max_cost } => {
            r.check_write_gates(req_adapter_digest, response)?;
            let lb = r.singleton(M14SingletonKey::LifeSkillBook)?;
            let key_str =
                r.rt.string_new_utf8(key)
                    .ok_or_else(|| failed(FailureReason::Internal))?;
            let node = r.call_obj(M14MethodKey::LifeSkillByKey, &[Arg::Ref(key_str)], response)?;
            if node.0 == 0 {
                return Err(refused(RefusedReason::ItemNotFound));
            }
            let level_before = r.call_i32(
                M14MethodKey::LifeSkillLevel,
                Some(lb),
                &[Arg::Ref(node)],
                response,
            )?;
            let max_level = r.ri32(node, "ls_max_level").unwrap_or(0);
            if level_before >= max_level {
                return Err(refused(RefusedReason::CooldownOrNotReady));
            }
            let cost = r.call_i32(
                M14MethodKey::LifeSkillNextCost,
                Some(lb),
                &[Arg::Ref(node)],
                response,
            )?;
            if cost <= 0 || i64::from(cost) > i64::from(*max_cost) {
                return Err(refused(RefusedReason::CooldownOrNotReady));
            }
            let can_learn = r.call_bool(
                M14MethodKey::LifeSkillCanLearn,
                Some(lb),
                &[Arg::Ref(node)],
                response,
            )?;
            if !can_learn {
                return Err(refused(RefusedReason::CooldownOrNotReady));
            }
            let ok = r.call_bool(
                M14MethodKey::LifeSkillLearn,
                Some(lb),
                &[Arg::Ref(node)],
                response,
            )?;
            let level_after = r.call_i32(
                M14MethodKey::LifeSkillLevel,
                Some(lb),
                &[Arg::Ref(node)],
                response,
            )?;
            if ok && level_after == level_before.saturating_add(1) {
                Ok((Outcome::Ok, level_after, cost))
            } else {
                Ok((Outcome::Unknown, level_after, cost))
            }
        }
        _ => Err(refused(RefusedReason::UnknownCommand)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_result_json_trims_long_lists() {
        let mut resp = Response::with_outcome(Outcome::Ok);
        let big: Vec<serde_json::Value> = (0..400)
            .map(|i| serde_json::json!({"k": format!("key_{i}"), "v": "x".repeat(120)}))
            .collect();
        set_result_json(
            &mut resp,
            serde_json::json!({"nodes": big, "truncated": false}),
            "nodes",
        );
        let s = resp.result.expect("result written");
        assert!(s.len() <= RESULT_MAX_JSON);
        let v: serde_json::Value = serde_json::from_str(&s).unwrap_or(serde_json::Value::Null);
        assert_eq!(v.get("truncated").and_then(|t| t.as_bool()), Some(true));
    }
}
