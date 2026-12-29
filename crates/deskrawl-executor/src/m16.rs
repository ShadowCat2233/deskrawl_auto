//! M16 / M16b 白名单命令原语（`docs/m16-spec.md` 第 3、8、9 节）：宝石 10 合 1 制作、单技能槽装配与神秘商人单件购买。
//!
//! 全部逻辑只通过 `ArmM16` 核对过的方法、单例与字段句柄工作，只经 [`Il2cppRuntime`] trait
//! 接触运行时。协议载荷只含资源名/技能 key/整数，从不接收裸对象指针；
//! `RecipeData` 与 `PlayerAbilityController` 对象每次回调内现场定位，绝不跨回调缓存。

use std::collections::{BTreeMap, HashMap};

use deskrawl_exec_proto::{
    Command, FailureReason, M16MethodKey, M16QueryKind, M16SingletonKey, Outcome, RefusedReason,
    Response, layout::RESULT_MAX_JSON,
};

use crate::runtime::{
    Arg, FieldHandle, Il2cppRuntime, InvokeResult, ObjectHandle, Platform, ReturnKind, Value,
};
use crate::state::{M16ArmedSet, ResolvedM16Method};

type PrimOut = (Outcome, i32, i32);

const MAX_CRAFT_CANDIDATES: usize = 1024;
const MAX_DICT_ITEMS: usize = 256;
const MAX_ITEM_DICT_ENTRIES: usize = 16_384;
const MAX_ARRAY_ITEMS: u32 = 64;

fn out(outcome: Outcome) -> PrimOut {
    (outcome, 0, 0)
}

fn refused(reason: RefusedReason) -> PrimOut {
    out(Outcome::Refused(reason))
}

fn failed(reason: FailureReason) -> PrimOut {
    out(Outcome::Failed(reason))
}

fn set_json(response: &mut Response, v: serde_json::Value) {
    if let Ok(s) = serde_json::to_string(&v)
        && s.len() <= RESULT_MAX_JSON
    {
        response.result = Some(s);
    } else {
        response.result = Some("{\"error\":\"result_too_large\"}".to_owned());
    }
}

/// 一个候选配方的规范化内容签名。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct RecipeSig {
    output_asset: String,
    gold_cost: i64,
    ingredients: Vec<(String, i32)>,
}

#[derive(Debug, Clone)]
struct RecipeEntry {
    obj: ObjectHandle,
    sig: RecipeSig,
    output_qty: i32,
}

struct Runner<'a> {
    rt: &'a mut dyn Il2cppRuntime,
    set: &'a M16ArmedSet,
}

impl<'a> Runner<'a> {
    fn field(&self, key: &str) -> Result<FieldHandle, PrimOut> {
        self.set
            .get_field(key)
            .ok_or_else(|| failed(FailureReason::Internal))
    }

    fn ri32(&mut self, obj: ObjectHandle, key: &str) -> Option<i32> {
        let fh = self.field(key).ok()?;
        self.rt.read_i32(obj, fh)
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

    fn singleton_opt(&mut self, key: M16SingletonKey) -> Option<ObjectHandle> {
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

    fn rm(&self, key: M16MethodKey) -> Result<&ResolvedM16Method, PrimOut> {
        self.set
            .get_method(key)
            .ok_or_else(|| refused(RefusedReason::NotArmed))
    }

    /// 调用方法；`explicit_recv` 用于 `Dynamic` 模式（同回调内现场取得的控制器对象）。
    fn invoke(
        &mut self,
        key: M16MethodKey,
        explicit_recv: Option<ObjectHandle>,
        args: &[Arg],
        ret: ReturnKind,
        response: &mut Response,
    ) -> Result<Value, PrimOut> {
        let rm = self.rm(key)?.clone();
        let recv = match rm.mode {
            deskrawl_exec_proto::ManagedMethodMode::Static => None,
            deskrawl_exec_proto::ManagedMethodMode::Dynamic => {
                Some(explicit_recv.ok_or_else(|| refused(RefusedReason::ReceiverMissing))?)
            }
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
                Some(obj.handle)
            }
        };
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
        key: M16MethodKey,
        recv: Option<ObjectHandle>,
        args: &[Arg],
        response: &mut Response,
    ) -> Result<bool, PrimOut> {
        match self.invoke(key, recv, args, ReturnKind::Bool, response)? {
            Value::Bool(b) => Ok(b),
            _ => Err(failed(FailureReason::Internal)),
        }
    }

    fn call_i32(
        &mut self,
        key: M16MethodKey,
        args: &[Arg],
        response: &mut Response,
    ) -> Result<i32, PrimOut> {
        match self.invoke(key, None, args, ReturnKind::Int32, response)? {
            Value::Int32(n) => Ok(n),
            _ => Err(failed(FailureReason::Internal)),
        }
    }

    fn call_obj(
        &mut self,
        key: M16MethodKey,
        recv: Option<ObjectHandle>,
        args: &[Arg],
        response: &mut Response,
    ) -> Result<ObjectHandle, PrimOut> {
        match self.invoke(key, recv, args, ReturnKind::Object, response)? {
            Value::Object(h) => Ok(h),
            Value::Void => Ok(ObjectHandle(0)),
            _ => Err(refused(RefusedReason::ItemNotFound)),
        }
    }

    /// 物品定义指针 → `asset` 资源名映射（每次回调内由 `SaveSystem` 物品字典现场构建）。
    fn item_asset_map(&mut self) -> HashMap<usize, String> {
        let mut out = HashMap::new();
        let Some(ss) = self.singleton_opt(M16SingletonKey::SaveSystem) else {
            return out;
        };
        let Some(dict) = self.rref(ss, "save_item_dict") else {
            return out;
        };
        if dict.0 == 0 {
            return out;
        }
        if let Some(entries) = self.rt.dict_ref_entries(dict) {
            if entries.len() >= MAX_ITEM_DICT_ENTRIES {
                return out;
            }
            for (k, v) in entries {
                if v.0 == 0 || !self.rt.safe_ref_handle(k) {
                    continue;
                }
                if let Some(name) = self.rt.read_string(k).filter(|s| !s.is_empty()) {
                    out.insert(v.0, name);
                }
            }
        }
        out
    }

    /// 读取一个候选 `RecipeData` 的内容签名（所有引用必须在物品字典与数组中可完整解析）。
    fn recipe_entry(
        &mut self,
        obj: ObjectHandle,
        assets: &HashMap<usize, String>,
    ) -> Option<RecipeEntry> {
        if obj.0 == 0 || !self.rt.object_alive(obj) {
            return None;
        }
        let out_item = self.rref(obj, "recipe_output_item")?;
        if out_item.0 == 0 {
            return None;
        }
        let output_asset = assets.get(&out_item.0)?.clone();
        let output_qty = self.ri32(obj, "recipe_output_qty")?;
        let gold = self.ri32(obj, "recipe_gold_cost")?;
        if output_qty <= 0 || gold < 0 {
            return None;
        }
        let arr = self.rref(obj, "recipe_ingredients")?;
        if arr.0 == 0 {
            return None;
        }
        let len = self.rt.array_len(arr)?;
        if len == 0 || len > MAX_ARRAY_ITEMS {
            return None;
        }
        let mut agg: BTreeMap<String, i32> = BTreeMap::new();
        for i in 0..len {
            let ing = self.rt.array_ref_at(arr, i)?;
            if ing.0 == 0 {
                return None;
            }
            let item_ref = self.rref(ing, "ing_item")?;
            if item_ref.0 == 0 {
                return None;
            }
            let asset = assets.get(&item_ref.0)?.clone();
            let amount = self.ri32(ing, "ing_amount")?;
            if amount <= 0 || amount > 10_000 {
                return None;
            }
            *agg.entry(asset).or_insert(0) += amount;
        }
        Some(RecipeEntry {
            obj,
            sig: RecipeSig {
                output_asset,
                gold_cost: i64::from(gold),
                ingredients: agg.into_iter().collect(),
            },
            output_qty,
        })
    }

    /// 收集当前进程内所有可解析的 `RecipeData`（按内容签名去重后排序）。
    fn all_recipes(&mut self) -> Vec<RecipeEntry> {
        let assets = self.item_asset_map();
        let candidates = self
            .rt
            .instances_of_class(self.set.recipe_class, MAX_CRAFT_CANDIDATES);
        let mut map: BTreeMap<RecipeSig, RecipeEntry> = BTreeMap::new();
        for c in candidates {
            if let Some(e) = self.recipe_entry(c, &assets) {
                map.entry(e.sig.clone()).or_insert(e);
            }
        }
        map.into_values().collect()
    }

    fn find_unique_recipe(&mut self, sig: &RecipeSig) -> Result<RecipeEntry, PrimOut> {
        let assets = self.item_asset_map();
        if assets.is_empty() {
            return Err(refused(RefusedReason::ReceiverMissing));
        }
        let candidates = self
            .rt
            .instances_of_class(self.set.recipe_class, MAX_CRAFT_CANDIDATES);
        let mut matched: Vec<RecipeEntry> = Vec::new();
        for c in candidates {
            if let Some(e) = self.recipe_entry(c, &assets)
                && e.sig == *sig
            {
                matched.push(e);
                if matched.len() > 1 {
                    return Err(refused(RefusedReason::ItemNotFound));
                }
            }
        }
        if matched.is_empty() {
            return Err(refused(RefusedReason::ItemNotFound));
        }
        Ok(matched.remove(0))
    }

    /// 现场取得 `PlayerAbilityController`（`ability_book → book_player → player_ability_controller`）。
    fn ability_controller(&mut self, book: ObjectHandle) -> Option<ObjectHandle> {
        let player = self.rref(book, "book_player")?;
        if player.0 == 0 {
            return None;
        }
        let ctrl = self.rref(player, "player_ability_controller")?;
        (ctrl.0 != 0 && self.rt.object_alive(ctrl)).then_some(ctrl)
    }

    /// 写命令公共门禁：存档不忙、城镇区域、角色模式可读且非在线角色。
    fn check_write_gates(&mut self) -> Result<(), PrimOut> {
        if self.rt.save_system_busy(&self.set.save_busy) != Some(false) {
            return Err(refused(RefusedReason::SaveBusy));
        }
        let area = self
            .singleton_opt(M16SingletonKey::AreaManager)
            .ok_or_else(|| refused(RefusedReason::WrongGameStateOrArea))?;
        if self.ri32(area, "area_game_area") != Some(self.set.constants.game_area_town) {
            return Err(refused(RefusedReason::WrongGameStateOrArea));
        }
        let ss = self
            .singleton_opt(M16SingletonKey::SaveSystem)
            .ok_or_else(|| refused(RefusedReason::WrongGameStateOrArea))?;
        match self.ri32(ss, "save_character_mode") {
            Some(m) if m != self.set.constants.character_mode_online => Ok(()),
            _ => Err(refused(RefusedReason::WrongGameStateOrArea)),
        }
    }
}

fn normalize_ingredients(list: &[(String, i32)]) -> Vec<(String, i32)> {
    let mut agg: BTreeMap<String, i32> = BTreeMap::new();
    for (asset, amount) in list {
        *agg.entry(asset.clone()).or_insert(0) += amount;
    }
    agg.into_iter().collect()
}

/// M16 命令统一入口（`ArmM16` 之外的 28..=31）。
pub(crate) fn run_m16(
    command: &Command,
    req_adapter_digest: [u8; 32],
    rt: &mut dyn Il2cppRuntime,
    _platform: &dyn Platform,
    set: &M16ArmedSet,
    threads_ok: bool,
    response: &mut Response,
) -> Outcome {
    response.before_signature = rt.inventory_digest().unwrap_or(0);
    let (outcome, a, b) = if !threads_ok {
        refused(RefusedReason::ThreadMismatch)
    } else if set.adapter_digest != req_adapter_digest {
        refused(RefusedReason::NotArmed)
    } else {
        run_m16_inner(command, rt, set, response)
    };
    response.returned_a = a;
    response.returned_b = b;
    response.after_signature = rt.inventory_digest().unwrap_or(0);
    outcome
}

fn run_m16_inner(
    command: &Command,
    rt: &mut dyn Il2cppRuntime,
    set: &M16ArmedSet,
    response: &mut Response,
) -> PrimOut {
    let mut r = Runner { rt, set };
    match command {
        Command::M16Query {
            kind: M16QueryKind::CraftRecipes,
            offset,
            limit,
        } => {
            if r.rt.save_system_busy(&r.set.save_busy).is_none() {
                return refused(RefusedReason::SaveBusy);
            }
            let recipes = r.all_recipes();
            let total = recipes.len();
            let start = (*offset as usize).min(total);
            let end = start.saturating_add(*limit as usize).min(total);
            let mut items = Vec::new();
            for e in &recipes[start..end] {
                let can_craft = match r.call_bool(
                    M16MethodKey::CraftCanCraft,
                    None,
                    &[Arg::Ref(e.obj)],
                    response,
                ) {
                    Ok(b) => b,
                    Err(p) => return p,
                };
                let ings: Vec<serde_json::Value> = e
                    .sig
                    .ingredients
                    .iter()
                    .map(|(asset, amount)| serde_json::json!({"asset": asset, "amount": amount}))
                    .collect();
                items.push(serde_json::json!({
                    "output_asset": e.sig.output_asset,
                    "output_qty": e.output_qty,
                    "gold_cost": e.sig.gold_cost,
                    "can_craft": can_craft,
                    "ingredients": ings,
                }));
            }
            set_json(
                response,
                serde_json::json!({
                    "total": total,
                    "offset": start,
                    "limit": limit,
                    "recipes": items,
                    "truncated": false,
                }),
            );
            out(Outcome::Ok)
        }
        Command::M16Query {
            kind: M16QueryKind::AbilityBook,
            ..
        } => {
            if r.rt.save_system_busy(&r.set.save_busy).is_none() {
                return refused(RefusedReason::SaveBusy);
            }
            let Some(book) = r.singleton_opt(M16SingletonKey::AbilityBook) else {
                set_json(
                    response,
                    serde_json::json!({"book_ready": false, "abilities": [], "current_slots": ["", "", "", ""], "slots_ready": false}),
                );
                return out(Outcome::Ok);
            };
            let dict = r.rref(book, "book_ability_dict").unwrap_or(ObjectHandle(0));
            let entries = if dict.0 != 0 {
                r.rt.dict_ref_entries(dict).unwrap_or_default()
            } else {
                Vec::new()
            };
            if dict.0 == 0 {
                set_json(
                    response,
                    serde_json::json!({"book_ready": false, "abilities": [], "current_slots": ["", "", "", ""], "slots_ready": false}),
                );
                return out(Outcome::Ok);
            }

            let ctrl = r.ability_controller(book);
            let mut slot_objs = [ObjectHandle(0); 4];
            let slots_ready = ctrl.is_some();
            if let Some(c) = ctrl {
                for (i, slot_h) in slot_objs.iter_mut().enumerate() {
                    match r.call_obj(
                        M16MethodKey::AbilitySlotGet,
                        Some(c),
                        &[Arg::Int32(i as i32)],
                        response,
                    ) {
                        Ok(h) => *slot_h = h,
                        Err(p) => return p,
                    }
                }
            }

            let mut abilities = Vec::new();
            let mut key_by_obj: HashMap<usize, String> = HashMap::new();
            for (k_obj, ability_obj) in entries.into_iter().take(MAX_DICT_ITEMS) {
                if ability_obj.0 == 0 {
                    continue;
                }
                let Some(key) = r.rt.read_string(k_obj).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let name = r.rstr(ability_obj, "ability_name").unwrap_or_default();
                let level_req = r.ri32(ability_obj, "ability_level_req").unwrap_or(0);
                let learned = match r.call_bool(
                    M16MethodKey::AbilityIsLearned,
                    None,
                    &[Arg::Ref(ability_obj)],
                    response,
                ) {
                    Ok(b) => b,
                    Err(p) => return p,
                };
                let learned_level = match r.call_i32(
                    M16MethodKey::AbilityLevel,
                    &[Arg::Ref(ability_obj)],
                    response,
                ) {
                    Ok(n) => n,
                    Err(p) => return p,
                };
                let equipped_slot = slot_objs
                    .iter()
                    .position(|h| h.0 != 0 && *h == ability_obj)
                    .map_or(-1, |i| i as i64);
                key_by_obj.insert(ability_obj.0, key.clone());
                abilities.push(serde_json::json!({
                    "key": key,
                    "name": name,
                    "level_req": level_req,
                    "learned": learned,
                    "learned_level": learned_level,
                    "equipped_slot": equipped_slot,
                }));
            }
            abilities.sort_by(|a, b| {
                let la = a.get("level_req").and_then(|v| v.as_i64()).unwrap_or(0);
                let lb = b.get("level_req").and_then(|v| v.as_i64()).unwrap_or(0);
                la.cmp(&lb).then_with(|| {
                    let ka = a.get("key").and_then(|v| v.as_str()).unwrap_or("");
                    let kb = b.get("key").and_then(|v| v.as_str()).unwrap_or("");
                    ka.cmp(kb)
                })
            });
            let current_slots: Vec<String> = slot_objs
                .iter()
                .map(|h| key_by_obj.get(&h.0).cloned().unwrap_or_default())
                .collect();
            set_json(
                response,
                serde_json::json!({
                    "book_ready": true,
                    "slots_ready": slots_ready,
                    "abilities": abilities,
                    "current_slots": current_slots,
                }),
            );
            out(Outcome::Ok)
        }
        Command::M16Query {
            kind: M16QueryKind::MerchantShops,
            offset,
            limit,
        } => {
            if r.rt.save_system_busy(&r.set.save_busy).is_none() {
                return refused(RefusedReason::SaveBusy);
            }
            let ptr_to_asset = r.item_asset_map();
            let mut seen_di = std::collections::BTreeSet::new();
            let mut seen_rows: std::collections::BTreeSet<(Option<String>, String, i32)> =
                std::collections::BTreeSet::new();
            let mut rows: Vec<serde_json::Value> = Vec::new();
            for di in r.rt.instances_of_class(r.set.dialogue_class, 512) {
                if di.0 == 0
                    || !seen_di.insert(di.0)
                    || rows.len() >= 2048
                    || !r.rt.safe_ref_handle(di)
                {
                    continue;
                }
                let stock = r.rref(di, "di_merchant_stock").unwrap_or(ObjectHandle(0));
                if stock.0 == 0 || !r.rt.safe_ref_handle(stock) {
                    continue;
                }
                let slen = r.rt.array_len(stock).unwrap_or(0).min(64);
                if slen == 0 {
                    continue;
                }
                let cur_obj = r
                    .rref(di, "di_merchant_currency")
                    .unwrap_or(ObjectHandle(0));
                if cur_obj.0 != 0 && !r.rt.safe_ref_handle(cur_obj) {
                    continue;
                }
                let cur_asset = if cur_obj.0 != 0 {
                    match ptr_to_asset.get(&cur_obj.0).cloned() {
                        Some(a) => Some(a),
                        None => continue,
                    }
                } else {
                    None
                };
                for j in 0..slen {
                    if rows.len() >= 2048 {
                        break;
                    }
                    let Some(it) = r.rt.array_ref_at(stock, j) else {
                        continue;
                    };
                    if it.0 == 0 || !r.rt.safe_ref_handle(it) {
                        continue;
                    }
                    let Some(asset) = ptr_to_asset.get(&it.0).cloned() else {
                        continue;
                    };
                    let price = match r.call_i32(
                        M16MethodKey::MerchantUnitPrice,
                        &[Arg::Ref(it)],
                        response,
                    ) {
                        Ok(p) => p,
                        Err(p_err) => return p_err,
                    };
                    // 组件内即按 (货币, 商品, 单价) 去重，避免多 NPC 重复条目撑爆首屏分页。
                    if !seen_rows.insert((cur_asset.clone(), asset.clone(), price)) {
                        continue;
                    }
                    let slot_label = asset
                        .strip_prefix("Random")
                        .map(str::to_owned)
                        .unwrap_or_else(|| asset.clone());
                    rows.push(serde_json::json!({
                        "currency_asset": cur_asset,
                        "base_item_id": asset,
                        "slot": slot_label,
                        "price": price,
                    }));
                }
            }
            let mut mui_currency_asset: Option<String> = None;
            if let Some(mui) = r.singleton_opt(M16SingletonKey::MerchantUi) {
                let qtx = r.rref(mui, "mui_currency_item").unwrap_or(ObjectHandle(0));
                if qtx.0 != 0 && r.rt.safe_ref_handle(qtx) {
                    mui_currency_asset = ptr_to_asset.get(&qtx.0).cloned();
                }
            }
            let balance = match r.call_i32(M16MethodKey::MerchantBalance, &[], response) {
                Ok(b) => b,
                Err(p_err) => return p_err,
            };
            let total = rows.len();
            let start = (*offset as usize).min(total);
            let end = start.saturating_add(*limit as usize).min(total);
            let page = rows[start..end].to_vec();
            set_json(
                response,
                serde_json::json!({
                    "total": total,
                    "offset": start,
                    "limit": limit,
                    "items": page,
                    "mui_currency_asset": mui_currency_asset,
                    "mui_currency_balance": balance,
                    "truncated": false,
                }),
            );
            out(Outcome::Ok)
        }
        Command::M16CraftRecipe {
            output_asset,
            ingredients,
            gold_cost,
            count,
        } => {
            if let Err(p) = r.check_write_gates() {
                return p;
            }
            let req_ings = normalize_ingredients(
                &ingredients
                    .iter()
                    .map(|i| (i.asset.clone(), i.amount))
                    .collect::<Vec<_>>(),
            );
            let target_sig = RecipeSig {
                output_asset: output_asset.clone(),
                gold_cost: *gold_cost,
                ingredients: req_ings,
            };
            let recipe = match r.find_unique_recipe(&target_sig) {
                Ok(e) => e,
                Err(p) => {
                    if p.0 == Outcome::Refused(RefusedReason::ItemNotFound) {
                        set_json(
                            response,
                            serde_json::json!({"error": "recipe_not_unique_or_not_found"}),
                        );
                    }
                    return p;
                }
            };
            let can_craft = match r.call_bool(
                M16MethodKey::CraftCanCraft,
                None,
                &[Arg::Ref(recipe.obj)],
                response,
            ) {
                Ok(b) => b,
                Err(p) => return p,
            };
            if !can_craft {
                set_json(response, serde_json::json!({"error": "can_craft_false"}));
                return refused(RefusedReason::EntryRequirementsFailed);
            }
            // 单次调用 craft_execute，绝不重试；返回值 false 归为 Unknown 交宿主外部核验。
            match r.invoke(
                M16MethodKey::CraftExecute,
                None,
                &[Arg::Ref(recipe.obj), Arg::Int32(*count as i32)],
                ReturnKind::Bool,
                response,
            ) {
                Ok(Value::Bool(true)) => (Outcome::Ok, 1, recipe.output_qty),
                Ok(Value::Bool(false)) => (Outcome::Unknown, 0, 0),
                Ok(_) => (Outcome::Unknown, 0, 0),
                Err(p) => p,
            }
        }
        Command::M16EquipSkill {
            slot,
            ability_key,
            player_level,
        } => {
            if let Err(p) = r.check_write_gates() {
                return p;
            }
            let Some(key_str) = r.rt.string_new_utf8(ability_key) else {
                return refused(RefusedReason::UnknownCommand);
            };
            let ability = match r.call_obj(
                M16MethodKey::AbilityByKey,
                None,
                &[Arg::Ref(key_str)],
                response,
            ) {
                Ok(h) => h,
                Err(p) => return p,
            };
            if ability.0 == 0 || !r.rt.object_alive(ability) {
                return refused(RefusedReason::ItemNotFound);
            }
            let level_req = match r.ri32(ability, "ability_level_req") {
                Some(n) if n >= 0 => n,
                _ => return refused(RefusedReason::ItemNotFound),
            };
            // bgx 原生只校验槽位标签，不查等级与已学状态：组件层强制双门禁。
            if level_req > *player_level {
                set_json(
                    response,
                    serde_json::json!({"error": "level_requirement_not_met", "level_req": level_req}),
                );
                return (
                    Outcome::Refused(RefusedReason::EntryRequirementsFailed),
                    level_req,
                    *player_level,
                );
            }
            let learned = match r.call_bool(
                M16MethodKey::AbilityIsLearned,
                None,
                &[Arg::Ref(ability)],
                response,
            ) {
                Ok(b) => b,
                Err(p) => return p,
            };
            if !learned {
                set_json(
                    response,
                    serde_json::json!({"error": "ability_not_learned"}),
                );
                return (
                    Outcome::Refused(RefusedReason::EntryRequirementsFailed),
                    level_req,
                    *player_level,
                );
            }
            let Some(ctrl) = r
                .singleton_opt(M16SingletonKey::AbilityBook)
                .and_then(|book| r.ability_controller(book))
            else {
                return refused(RefusedReason::ReceiverMissing);
            };
            let equip_ok = match r.call_bool(
                M16MethodKey::AbilitySlotEquip,
                Some(ctrl),
                &[Arg::Int32(*slot as i32), Arg::Ref(ability)],
                response,
            ) {
                Ok(b) => b,
                Err(p) => return p,
            };
            // 同回调回读核验：bgs(slot) 必须返回同一 AbilityData 指针。
            let after = match r.call_obj(
                M16MethodKey::AbilitySlotGet,
                Some(ctrl),
                &[Arg::Int32(*slot as i32)],
                response,
            ) {
                Ok(h) => h,
                Err(_) => return out(Outcome::Unknown),
            };
            if after == ability {
                (Outcome::Ok, 1, level_req)
            } else if !equip_ok {
                out(Outcome::Refused(RefusedReason::CooldownOrNotReady))
            } else {
                out(Outcome::Unknown)
            }
        }
        Command::M16MerchantBuy {
            base_item_id,
            currency_asset,
            max_unit_price,
        } => {
            if let Err(p) = r.check_write_gates() {
                return p;
            }
            let Some(mui) = r.singleton_opt(M16SingletonKey::MerchantUi) else {
                return refused(RefusedReason::ReceiverMissing);
            };
            let Some(ss) = r.singleton_opt(M16SingletonKey::SaveSystem) else {
                return refused(RefusedReason::ReceiverMissing);
            };
            let Some(dict) = r.rref(ss, "save_item_dict") else {
                return refused(RefusedReason::ReceiverMissing);
            };
            if dict.0 == 0 {
                return refused(RefusedReason::ReceiverMissing);
            }
            // 1. 按字典键精确解析目标 ItemData*，并建立物品指针→asset 反查表用于货币核对。
            let mut target_item = ObjectHandle(0);
            let mut ptr_to_asset: HashMap<usize, String> = HashMap::new();
            let Some(entries) = r.rt.dict_ref_entries(dict) else {
                set_json(
                    response,
                    serde_json::json!({"error": "item_dict_unavailable_or_truncated"}),
                );
                return refused(RefusedReason::ReceiverMissing);
            };
            if entries.len() >= MAX_ITEM_DICT_ENTRIES {
                set_json(
                    response,
                    serde_json::json!({"error": "item_dict_truncated"}),
                );
                return refused(RefusedReason::ReceiverMissing);
            }
            for (k, v) in entries {
                if v.0 == 0 || !r.rt.safe_ref_handle(k) {
                    continue;
                }
                let Some(name) = r.rt.read_string(k).filter(|s| !s.is_empty()) else {
                    continue;
                };
                if name.as_str() == base_item_id.as_str() {
                    target_item = v;
                }
                ptr_to_asset.entry(v.0).or_insert(name);
            }
            if target_item.0 == 0 || !r.rt.object_alive(target_item) {
                set_json(
                    response,
                    serde_json::json!({"error": "base_item_not_in_catalog"}),
                );
                return refused(RefusedReason::ItemNotFound);
            }
            // 2. 严格货币上下文核对：若当前 qtx 与目标货币不符，先做无副作用单价预检（不改写 UI），
            //    再从 NPC 商品列表找到同时匹配货币且实际包含 target_item 的商店，调原生 `MerchantUI::Show`
            //    同步货币上下文后复核 qtx；仍不一致则直接拒绝，绝不在货币模式不符时退而错扣金币。
            let mut qtx = r.rref(mui, "mui_currency_item").unwrap_or(ObjectHandle(0));
            let mut currency_ok = match currency_asset {
                None => qtx.0 == 0,
                Some(want) => qtx.0 != 0 && ptr_to_asset.get(&qtx.0).is_some_and(|got| got == want),
            };
            let mut sync_attempted = false;
            if !currency_ok {
                let pre_price = match r.call_i32(
                    M16MethodKey::MerchantUnitPrice,
                    &[Arg::Ref(target_item)],
                    response,
                ) {
                    Ok(p) => p,
                    Err(p_err) => return p_err,
                };
                if pre_price <= 0 || pre_price > *max_unit_price {
                    set_json(
                        response,
                        serde_json::json!({
                            "error": "unit_price_out_of_bounds",
                            "price": pre_price,
                            "max_unit_price": max_unit_price,
                            "sync_attempted": false,
                        }),
                    );
                    return (
                        Outcome::Refused(RefusedReason::EntryRequirementsFailed),
                        pre_price,
                        0,
                    );
                }
                let mut seen_di = std::collections::BTreeSet::new();
                let mut pair: Option<(ObjectHandle, ObjectHandle)> = None;
                for di in r.rt.instances_of_class(r.set.dialogue_class, 512) {
                    if di.0 == 0 || !seen_di.insert(di.0) || !r.rt.safe_ref_handle(di) {
                        continue;
                    }
                    let stock = r.rref(di, "di_merchant_stock").unwrap_or(ObjectHandle(0));
                    if stock.0 == 0 || !r.rt.safe_ref_handle(stock) {
                        continue;
                    }
                    let slen = r.rt.array_len(stock).unwrap_or(0).min(64);
                    if slen == 0 {
                        continue;
                    }
                    let cur_obj = r
                        .rref(di, "di_merchant_currency")
                        .unwrap_or(ObjectHandle(0));
                    let match_cur = match currency_asset {
                        Some(want) => {
                            cur_obj.0 != 0
                                && ptr_to_asset.get(&cur_obj.0).is_some_and(|got| got == want)
                        }
                        None => cur_obj.0 == 0,
                    };
                    if !match_cur {
                        continue;
                    }
                    let has_target =
                        (0..slen).any(|j| r.rt.array_ref_at(stock, j) == Some(target_item));
                    if has_target {
                        pair = Some((stock, cur_obj));
                        break;
                    }
                }
                if let Some((stock, cur_obj)) = pair {
                    sync_attempted = true;
                    let title_text = currency_asset.as_deref().unwrap_or("Gold");
                    let title = r.rt.string_new_utf8(title_text).unwrap_or(ObjectHandle(0));
                    if title.0 != 0 {
                        if let Err(p_err) = r.invoke(
                            M16MethodKey::MerchantShow,
                            None,
                            &[Arg::Ref(title), Arg::Ref(stock), Arg::Ref(cur_obj)],
                            ReturnKind::Void,
                            response,
                        ) {
                            return p_err;
                        }
                        qtx = r.rref(mui, "mui_currency_item").unwrap_or(ObjectHandle(0));
                        currency_ok = match currency_asset {
                            None => qtx.0 == 0,
                            Some(want) => {
                                qtx.0 != 0
                                    && ptr_to_asset.get(&qtx.0).is_some_and(|got| got == want)
                            }
                        };
                    }
                }
            }
            if !currency_ok {
                set_json(
                    response,
                    serde_json::json!({
                        "error": "currency_context_mismatch",
                        "currency_asset": currency_asset,
                        "mui_currency_is_null": qtx.0 == 0,
                        "sync_attempted": sync_attempted,
                    }),
                );
                return refused(RefusedReason::WrongGameStateOrArea);
            }
            // 3. 原生单价计算与预算上限门禁。
            let price = match r.call_i32(
                M16MethodKey::MerchantUnitPrice,
                &[Arg::Ref(target_item)],
                response,
            ) {
                Ok(p) => p,
                Err(p_err) => return p_err,
            };
            if price <= 0 || price > *max_unit_price {
                set_json(
                    response,
                    serde_json::json!({
                        "error": "unit_price_out_of_bounds",
                        "price": price,
                        "max_unit_price": max_unit_price,
                    }),
                );
                return (
                    Outcome::Refused(RefusedReason::EntryRequirementsFailed),
                    price,
                    0,
                );
            }
            // 3.5 原生货币余额门禁（hzz 按 qtx 自动取材料数量或金币）。
            let balance = match r.call_i32(M16MethodKey::MerchantBalance, &[], response) {
                Ok(b) => b,
                Err(p_err) => return p_err,
            };
            if balance < price {
                set_json(
                    response,
                    serde_json::json!({
                        "error": "insufficient_currency_balance",
                        "price": price,
                        "balance": balance,
                    }),
                );
                return (
                    Outcome::Refused(RefusedReason::EntryRequirementsFailed),
                    price,
                    0,
                );
            }
            // 4. 单次调用原生购买入口 iae（固定 count=1，绝不重试；对盲盒 iae 内部原生分派离线 LootManager 摇装）。
            match r.invoke(
                M16MethodKey::MerchantBuyExecute,
                None,
                &[Arg::Ref(target_item), Arg::Int32(1)],
                ReturnKind::Void,
                response,
            ) {
                Ok(_) => (Outcome::Ok, price, 1),
                Err(p) => p,
            }
        }
        _ => refused(RefusedReason::UnknownCommand),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{
        ClassHandle, FieldHandle, ManagedObject, MethodHandle, MethodInfo, SaveBusyRule,
        StaticFieldRead,
    };
    use deskrawl_exec_proto::{
        ClassRef, M16Actions, M16ArmPayload, M16Constants, ManagedMethodMode, Reads, SaveBusyRead,
    };
    use std::collections::HashMap;

    const FH_ING_ARR: usize = 10;
    const FH_OUT_ITEM: usize = 11;
    const FH_OUT_QTY: usize = 12;
    const FH_GOLD: usize = 13;
    const FH_ING_ITEM: usize = 14;
    const FH_ING_AMT: usize = 15;
    const FH_ABIL_DICT: usize = 16;
    const FH_BOOK_PLAYER: usize = 17;
    const FH_PLAYER_CTRL: usize = 18;
    const FH_LVL_REQ: usize = 19;
    const FH_ABIL_NAME: usize = 20;
    const FH_SAVE_DICT: usize = 21;
    const FH_AREA: usize = 22;
    const FH_MODE: usize = 23;
    const FH_BUSY: usize = 24;

    const BOOK: usize = 100;
    const PLAYER: usize = 101;
    const CTRL: usize = 102;
    const AREA: usize = 103;
    const SS: usize = 104;

    const MH_CAN_CRAFT: usize = 1;
    const MH_EXECUTE: usize = 2;
    const MH_BY_KEY: usize = 3;
    const MH_IS_LEARNED: usize = 4;
    const MH_LEVEL: usize = 5;
    const MH_SLOT_GET: usize = 6;
    const MH_SLOT_EQUIP: usize = 7;
    const MH_MUPRICE: usize = 8;
    const MH_MBUY: usize = 9;
    const FH_MUI_CUR: usize = 25;
    const MUI: usize = 105;
    const FH_INV_DICT: usize = 26;
    const FH_DI_STOCK: usize = 27;
    const FH_DI_CUR: usize = 28;
    const MH_MSHOW: usize = 10;
    const MH_MBAL: usize = 11;
    const INV_SINGLETON: usize = 106;
    const DLG_CLASS: usize = 98;

    struct FakeRt {
        refs: HashMap<(usize, usize), usize>,
        i32s: HashMap<(usize, usize), i32>,
        strings: HashMap<usize, String>,
        arrays: HashMap<usize, Vec<usize>>,
        dicts: HashMap<usize, Vec<(usize, usize)>>,
        str_pool: HashMap<String, usize>,
        next_str: usize,
        recipes: Vec<usize>,
        // ability
        ability_objs: HashMap<String, usize>,
        ability_by_obj: HashMap<usize, String>,
        level_req: HashMap<usize, i32>,
        learned: HashMap<usize, bool>,
        slots: [usize; 4],
        // recipe behavior
        can_craft_ret: bool,
        execute_ret: bool,
        execute_calls: usize,
        equip_tag_ok: bool,
        equip_calls: usize,
        busy: bool,
        unit_price_ret: i32,
        buy_calls: usize,
        npc_objs: Vec<usize>,
        balance_ret: i32,
        show_calls: usize,
    }

    impl FakeRt {
        fn new() -> Self {
            let mut strings = HashMap::new();
            strings.insert(1, "save_busy".to_owned());
            let mut refs = HashMap::new();
            refs.insert((SS, 900), 0); // busy bool via read_bool
            let mut i32s = HashMap::new();
            i32s.insert((AREA, FH_AREA), 1);
            i32s.insert((SS, FH_MODE), 0); // Local = 0, Online = 1

            let mut r = Self {
                refs,
                i32s,
                strings,
                arrays: HashMap::new(),
                dicts: HashMap::new(),
                str_pool: HashMap::new(),
                next_str: 500,
                recipes: Vec::new(),
                ability_objs: HashMap::new(),
                ability_by_obj: HashMap::new(),
                level_req: HashMap::new(),
                learned: HashMap::new(),
                slots: [0; 4],
                can_craft_ret: true,
                execute_ret: true,
                execute_calls: 0,
                equip_tag_ok: true,
                equip_calls: 0,
                busy: false,
                unit_price_ret: 500,
                buy_calls: 0,
                npc_objs: Vec::new(),
                balance_ret: 999_999,
                show_calls: 0,
            };
            r.refs.insert((SS, 950), 0);
            let _ = FH_BUSY;
            // 物品字典：ruby1 / ruby2
            let mut dict_items = Vec::new();
            for (idx, name) in [(0usize, "GemRuby1"), (1usize, "GemRuby2")] {
                let item_obj = 200 + idx;
                let key_h = r.alloc_str(name);
                dict_items.push((key_h, item_obj));
            }
            r.dicts.insert(600, dict_items);
            r.refs.insert((SS, FH_SAVE_DICT), 600);

            // 一个宝石 10 合 1 配方对象 300：10x ruby1(200) -> ruby2(201)，金币 300
            r.make_recipe(300, 200, 201, 10, 1, 300);
            // 天赋/技能测试：Valiant Strike(701, lv1, learned), Flame Strike(702, lv5, learned)
            r.make_ability("Valiant Strike", 701, 1, true);
            r.make_ability("Flame Strike", 702, 5, true);
            r.slots = [701, 0, 0, 0];
            r.refs.insert((BOOK, FH_BOOK_PLAYER), PLAYER);
            r.refs.insert((PLAYER, FH_PLAYER_CTRL), CTRL);
            r
        }

        fn alloc_str(&mut self, s: &str) -> usize {
            if let Some(&h) = self.str_pool.get(s) {
                return h;
            }
            self.next_str += 1;
            let h = self.next_str;
            self.str_pool.insert(s.to_owned(), h);
            self.strings.insert(h, s.to_owned());
            h
        }

        fn make_recipe(
            &mut self,
            obj: usize,
            in_item: usize,
            out_item: usize,
            in_amt: i32,
            out_qty: i32,
            gold: i32,
        ) {
            let ing = obj + 1000;
            let arr = obj + 2000;
            self.arrays.insert(arr, vec![ing]);
            self.refs.insert((obj, FH_ING_ARR), arr);
            self.refs.insert((obj, FH_OUT_ITEM), out_item);
            self.i32s.insert((obj, FH_OUT_QTY), out_qty);
            self.i32s.insert((obj, FH_GOLD), gold);
            self.refs.insert((ing, FH_ING_ITEM), in_item);
            self.i32s.insert((ing, FH_ING_AMT), in_amt);
            self.recipes.push(obj);
        }

        fn make_ability(&mut self, key: &str, obj: usize, req: i32, learned: bool) {
            let name_h = self.alloc_str(&format!("{key} Label"));
            self.refs.insert((obj, FH_ABIL_NAME), name_h);
            self.i32s.insert((obj, FH_LVL_REQ), req);
            self.ability_objs.insert(key.to_owned(), obj);
            self.ability_by_obj.insert(obj, key.to_owned());
            self.level_req.insert(obj, req);
            self.learned.insert(obj, learned);
        }

        fn finalize_dicts(&mut self) {
            // book_ability_dict
            let dict_h = 601;
            let mut pairs = Vec::new();
            let keys: Vec<String> = self.ability_objs.keys().cloned().collect();
            for k in keys {
                let obj = self.ability_objs[&k];
                let kh = self.alloc_str(&k);
                pairs.push((kh, obj));
            }
            self.dicts.insert(dict_h, pairs);
            self.refs.insert((BOOK, FH_ABIL_DICT), dict_h);
        }
    }

    impl Il2cppRuntime for FakeRt {
        fn resolve_class(&mut self, _: &str, _: &str, _: &str) -> Option<ClassHandle> {
            Some(ClassHandle(1))
        }
        fn find_method_by_token(&mut self, _: ClassHandle, _: u32) -> Option<MethodInfo> {
            None
        }
        fn read_code_bytes(&mut self, _: usize, _: usize) -> Option<Vec<u8>> {
            None
        }
        fn static_field_object(&mut self, _: ClassHandle, field: &str) -> Option<StaticFieldRead> {
            let obj = match field {
                "book_static" => BOOK,
                "area_static" => AREA,
                "ss_static" => SS,
                "mui_static" => MUI,
                "inv_static" => INV_SINGLETON,
                _ => return None,
            };
            Some(StaticFieldRead {
                self_typed: true,
                object: Some(ManagedObject {
                    handle: ObjectHandle(obj),
                    alive: true,
                }),
            })
        }
        fn instance_bool_field(&mut self, _: ClassHandle, _: u32) -> Option<FieldHandle> {
            Some(FieldHandle(FH_BUSY))
        }
        fn find_field_at_offset(&mut self, _: ClassHandle, _: u32, _: bool) -> Option<FieldHandle> {
            None
        }
        fn field_type_name(&mut self, _: FieldHandle) -> Option<String> {
            None
        }
        fn field_is_static(&mut self, _: FieldHandle) -> bool {
            false
        }
        fn read_bool_field(
            &mut self,
            obj: ObjectHandle,
            _: ClassHandle,
            _: FieldHandle,
        ) -> Option<bool> {
            if obj.0 == SS { Some(self.busy) } else { None }
        }
        fn object_alive(&mut self, o: ObjectHandle) -> bool {
            o.0 != 0
        }
        fn read_bool(&mut self, _: ObjectHandle, _: FieldHandle) -> Option<bool> {
            Some(false)
        }
        fn read_i32(&mut self, o: ObjectHandle, f: FieldHandle) -> Option<i32> {
            self.i32s.get(&(o.0, f.0)).copied()
        }
        fn read_ref(&mut self, o: ObjectHandle, f: FieldHandle) -> Option<ObjectHandle> {
            self.refs.get(&(o.0, f.0)).map(|v| ObjectHandle(*v))
        }
        fn read_static_bool(&mut self, _: FieldHandle) -> Option<bool> {
            None
        }
        fn read_static_i32(&mut self, _: FieldHandle) -> Option<i32> {
            None
        }
        fn array_len(&mut self, a: ObjectHandle) -> Option<u32> {
            self.arrays.get(&a.0).map(|v| v.len() as u32)
        }
        fn array_ref_at(&mut self, a: ObjectHandle, i: u32) -> Option<ObjectHandle> {
            self.arrays
                .get(&a.0)
                .and_then(|v| v.get(i as usize))
                .map(|v| ObjectHandle(*v))
        }
        fn list_snapshot(&mut self, _: ObjectHandle) -> Option<(ObjectHandle, u32)> {
            None
        }
        fn string_new_ascii(&mut self, text: &str) -> Option<ObjectHandle> {
            self.string_new_utf8(text)
        }
        fn invoke(
            &mut self,
            m: &MethodInfo,
            _recv: Option<ObjectHandle>,
            args: &[Arg],
            _ret: ReturnKind,
        ) -> InvokeResult {
            match m.handle.0 {
                MH_CAN_CRAFT => InvokeResult::Ok(Value::Bool(self.can_craft_ret)),
                MH_EXECUTE => {
                    self.execute_calls += 1;
                    InvokeResult::Ok(Value::Bool(self.execute_ret))
                }
                MH_BY_KEY => {
                    let Arg::Ref(k) = args[0] else {
                        return InvokeResult::Ok(Value::Object(ObjectHandle(0)));
                    };
                    let key = self.strings.get(&k.0).cloned().unwrap_or_default();
                    let h = self.ability_objs.get(&key).copied().unwrap_or(0);
                    InvokeResult::Ok(Value::Object(ObjectHandle(h)))
                }
                MH_IS_LEARNED => {
                    let Arg::Ref(a) = args[0] else {
                        return InvokeResult::Ok(Value::Bool(false));
                    };
                    InvokeResult::Ok(Value::Bool(
                        self.learned.get(&a.0).copied().unwrap_or(false),
                    ))
                }
                MH_LEVEL => {
                    let Arg::Ref(a) = args[0] else {
                        return InvokeResult::Ok(Value::Int32(0));
                    };
                    InvokeResult::Ok(Value::Int32(
                        if self.learned.get(&a.0).copied().unwrap_or(false) {
                            1
                        } else {
                            0
                        },
                    ))
                }
                MH_SLOT_GET => {
                    let Arg::Int32(slot) = args[0] else {
                        return InvokeResult::Ok(Value::Object(ObjectHandle(0)));
                    };
                    InvokeResult::Ok(Value::Object(ObjectHandle(self.slots[slot as usize])))
                }
                MH_SLOT_EQUIP => {
                    self.equip_calls += 1;
                    let (Arg::Int32(slot), Arg::Ref(ab)) = (&args[0], &args[1]) else {
                        return InvokeResult::Ok(Value::Bool(false));
                    };
                    if !self.equip_tag_ok {
                        return InvokeResult::Ok(Value::Bool(false));
                    }
                    self.slots[*slot as usize] = ab.0;
                    InvokeResult::Ok(Value::Bool(true))
                }
                MH_MUPRICE => InvokeResult::Ok(Value::Int32(self.unit_price_ret)),
                MH_MBUY => {
                    self.buy_calls += 1;
                    InvokeResult::Ok(Value::Void)
                }
                MH_MSHOW => {
                    self.show_calls += 1;
                    if let (Some(_), Some(Arg::Ref(cur))) = (args.first(), args.get(2)) {
                        self.refs.insert((MUI, FH_MUI_CUR), cur.0);
                    }
                    InvokeResult::Ok(Value::Void)
                }
                MH_MBAL => InvokeResult::Ok(Value::Int32(self.balance_ret)),
                _ => InvokeResult::Ok(Value::Void),
            }
        }
        fn is_vm_thread(&mut self) -> bool {
            true
        }
        fn thread_attached(&mut self) -> bool {
            true
        }
        fn game_state_allows(&mut self) -> Option<bool> {
            Some(true)
        }
        fn inventory_digest(&mut self) -> Option<u64> {
            Some(42)
        }
        fn string_new_utf8(&mut self, text: &str) -> Option<ObjectHandle> {
            Some(ObjectHandle(self.alloc_str(text)))
        }
        fn read_string(&mut self, s: ObjectHandle) -> Option<String> {
            self.strings.get(&s.0).cloned()
        }
        fn dict_ref_entries(
            &mut self,
            d: ObjectHandle,
        ) -> Option<Vec<(ObjectHandle, ObjectHandle)>> {
            self.dicts.get(&d.0).map(|v| {
                v.iter()
                    .map(|(k, val)| (ObjectHandle(*k), ObjectHandle(*val)))
                    .collect()
            })
        }
        fn instances_of_class(&mut self, class: ClassHandle, _: usize) -> Vec<ObjectHandle> {
            if class.0 == DLG_CLASS {
                return self.npc_objs.iter().map(|&o| ObjectHandle(o)).collect();
            }
            self.recipes.iter().map(|&o| ObjectHandle(o)).collect()
        }
    }

    struct FakePlat;
    impl Platform for FakePlat {
        fn current_thread_id(&self) -> u32 {
            1
        }
        fn window_thread_id(&self) -> Option<u32> {
            Some(1)
        }
        fn monotonic_ms(&self) -> u64 {
            10_000
        }
        fn monotonic_us(&self) -> u64 {
            10_000_000
        }
        fn game_assembly(&self) -> Option<crate::runtime::ModuleInfo> {
            None
        }
    }

    fn m16_set() -> M16ArmedSet {
        let mk_cls = |name: &str| ClassRef {
            image: "Assembly-CSharp.dll".to_owned(),
            namespace: String::new(),
            name: name.to_owned(),
        };
        let specs = [
            (
                M16MethodKey::CraftCanCraft,
                MH_CAN_CRAFT,
                false,
                vec!["RecipeData"],
                "System.Boolean",
            ),
            (
                M16MethodKey::CraftExecute,
                MH_EXECUTE,
                false,
                vec!["RecipeData", "System.Int32"],
                "System.Boolean",
            ),
            (
                M16MethodKey::AbilityByKey,
                MH_BY_KEY,
                true,
                vec!["System.String"],
                "AbilityData",
            ),
            (
                M16MethodKey::AbilityIsLearned,
                MH_IS_LEARNED,
                true,
                vec!["AbilityData"],
                "System.Boolean",
            ),
            (
                M16MethodKey::AbilityLevel,
                MH_LEVEL,
                true,
                vec!["AbilityData"],
                "System.Int32",
            ),
            (
                M16MethodKey::AbilitySlotGet,
                MH_SLOT_GET,
                false,
                vec!["System.Int32"],
                "AbilityData",
            ),
            (
                M16MethodKey::AbilitySlotEquip,
                MH_SLOT_EQUIP,
                false,
                vec!["System.Int32", "AbilityData"],
                "System.Boolean",
            ),
            (
                M16MethodKey::MerchantUnitPrice,
                MH_MUPRICE,
                false,
                vec!["ItemData"],
                "System.Int32",
            ),
            (
                M16MethodKey::MerchantBuyExecute,
                MH_MBUY,
                false,
                vec!["ItemData", "System.Int32"],
                "System.Void",
            ),
            (
                M16MethodKey::MerchantShow,
                MH_MSHOW,
                false,
                vec!["System.String", "ItemData[]", "ItemData"],
                "System.Void",
            ),
            (
                M16MethodKey::MerchantBalance,
                MH_MBAL,
                false,
                vec![],
                "System.Int32",
            ),
        ];
        let resolved_methods = specs
            .into_iter()
            .map(|(key, mh, _is_dyn, params, ret)| {
                let mode = key.mode();
                ResolvedM16Method {
                    key,
                    mode,
                    method: MethodInfo {
                        handle: MethodHandle(mh),
                        token: mh as u32,
                        is_static: mode == ManagedMethodMode::Static,
                        param_count: params.len() as u32,
                        param_types: params.iter().map(|s| (*s).to_owned()).collect(),
                        return_type: ret.to_owned(),
                        code_address: 0x1000,
                    },
                    receiver: if mode == ManagedMethodMode::Singleton {
                        let field = match key.singleton_key() {
                            Some(M16SingletonKey::MerchantUi) => "mui_static",
                            _ => "book_static",
                        };
                        Some(crate::state::ResolvedReceiver {
                            class: ClassHandle(10),
                            field: field.to_owned(),
                        })
                    } else {
                        None
                    },
                }
            })
            .collect();
        let fields_map = [
            ("recipe_ingredients", FH_ING_ARR),
            ("recipe_output_item", FH_OUT_ITEM),
            ("recipe_output_qty", FH_OUT_QTY),
            ("recipe_gold_cost", FH_GOLD),
            ("ing_item", FH_ING_ITEM),
            ("ing_amount", FH_ING_AMT),
            ("book_ability_dict", FH_ABIL_DICT),
            ("book_player", FH_BOOK_PLAYER),
            ("player_ability_controller", FH_PLAYER_CTRL),
            ("ability_level_req", FH_LVL_REQ),
            ("ability_name", FH_ABIL_NAME),
            ("save_item_dict", FH_SAVE_DICT),
            ("area_game_area", FH_AREA),
            ("save_character_mode", FH_MODE),
            ("mui_currency_item", FH_MUI_CUR),
            ("inv_material_dict", FH_INV_DICT),
            ("di_merchant_stock", FH_DI_STOCK),
            ("di_merchant_currency", FH_DI_CUR),
        ];
        M16ArmedSet {
            adapter_digest: [7u8; 32],
            payload: M16ArmPayload {
                adapter_id: "fake-adapter".to_owned(),
                assembly_size: 1,
                assembly_mtime_unix: 1,
                m16: M16Actions {
                    methods: Vec::new(),
                    singletons: Vec::new(),
                    fields: Vec::new(),
                    constants: M16Constants {
                        game_state_playing: 1,
                        game_area_town: 1,
                        character_mode_online: 1,
                    },
                    reads: Reads {
                        save_busy: SaveBusyRead {
                            class: mk_cls("SaveSystem"),
                            static_field: "ss_static".to_owned(),
                            field_offset: 16,
                        },
                    },
                },
            },
            resolved_methods,
            singletons: vec![
                crate::state::ResolvedM16Singleton {
                    key: M16SingletonKey::AbilityBook,
                    class: ClassHandle(10),
                    static_field: "book_static".to_owned(),
                },
                crate::state::ResolvedM16Singleton {
                    key: M16SingletonKey::SaveSystem,
                    class: ClassHandle(11),
                    static_field: "ss_static".to_owned(),
                },
                crate::state::ResolvedM16Singleton {
                    key: M16SingletonKey::AreaManager,
                    class: ClassHandle(12),
                    static_field: "area_static".to_owned(),
                },
                crate::state::ResolvedM16Singleton {
                    key: M16SingletonKey::MerchantUi,
                    class: ClassHandle(13),
                    static_field: "mui_static".to_owned(),
                },
                crate::state::ResolvedM16Singleton {
                    key: M16SingletonKey::Inventory,
                    class: ClassHandle(14),
                    static_field: "inv_static".to_owned(),
                },
            ],
            fields: fields_map
                .into_iter()
                .map(|(k, h)| crate::state::ResolvedM16Field {
                    key: k.to_owned(),
                    field: FieldHandle(h),
                })
                .collect(),
            constants: M16Constants {
                game_state_playing: 1,
                game_area_town: 1,
                character_mode_online: 1,
            },
            save_busy: SaveBusyRule {
                class: ClassHandle(11),
                static_field: "ss_static".to_owned(),
                field: FieldHandle(FH_BUSY),
            },
            recipe_class: ClassHandle(99),
            dialogue_class: ClassHandle(DLG_CLASS),
        }
    }

    fn run(cmd: &Command, rt: &mut FakeRt, set: &M16ArmedSet) -> Response {
        let mut resp = Response::with_outcome(Outcome::Ok);
        let o = run_m16(cmd, [7u8; 32], rt, &FakePlat, set, true, &mut resp);
        resp.outcome = o;
        resp
    }

    fn craft_cmd() -> Command {
        Command::M16CraftRecipe {
            output_asset: "GemRuby2".to_owned(),
            ingredients: vec![deskrawl_exec_proto::M16IngredientSpec {
                asset: "GemRuby1".to_owned(),
                amount: 10,
            }],
            gold_cost: 300,
            count: 1,
        }
    }

    #[test]
    fn craft_happy_path_and_never_retry_on_false() {
        let set = m16_set();
        let mut rt = FakeRt::new();
        rt.finalize_dicts();
        let r = run(&craft_cmd(), &mut rt, &set);
        assert_eq!(r.outcome, Outcome::Ok);
        assert_eq!(r.returned_a, 1);
        assert_eq!(rt.execute_calls, 1);

        // dij 返回 false → Unknown 且仍只调用 1 次
        rt.execute_ret = false;
        let r2 = run(&craft_cmd(), &mut rt, &set);
        assert_eq!(r2.outcome, Outcome::Unknown);
        assert_eq!(rt.execute_calls, 2);
    }

    #[test]
    fn craft_gates_block_online_area_unlearned_can_craft_and_ambiguous() {
        let set = m16_set();
        // 在线角色拒绝
        let mut rt = FakeRt::new();
        rt.finalize_dicts();
        rt.i32s.insert((SS, FH_MODE), 1);
        assert_eq!(
            run(&craft_cmd(), &mut rt, &set).outcome,
            Outcome::Refused(RefusedReason::WrongGameStateOrArea)
        );
        assert_eq!(rt.execute_calls, 0);

        // 非城镇拒绝
        let mut rt = FakeRt::new();
        rt.finalize_dicts();
        rt.i32s.insert((AREA, FH_AREA), 2);
        assert_eq!(
            run(&craft_cmd(), &mut rt, &set).outcome,
            Outcome::Refused(RefusedReason::WrongGameStateOrArea)
        );
        assert_eq!(rt.execute_calls, 0);

        // can_craft=false 拒绝
        let mut rt = FakeRt::new();
        rt.finalize_dicts();
        rt.can_craft_ret = false;
        assert_eq!(
            run(&craft_cmd(), &mut rt, &set).outcome,
            Outcome::Refused(RefusedReason::EntryRequirementsFailed)
        );
        assert_eq!(rt.execute_calls, 0);

        // 同签名重复配方对象 → 拒绝唯一性门禁
        let mut rt = FakeRt::new();
        rt.finalize_dicts();
        rt.make_recipe(301, 200, 201, 10, 1, 300);
        assert_eq!(
            run(&craft_cmd(), &mut rt, &set).outcome,
            Outcome::Refused(RefusedReason::ItemNotFound)
        );
        assert_eq!(rt.execute_calls, 0);
    }

    #[test]
    fn equip_skill_double_gate_and_readback() {
        let set = m16_set();
        // 等级不足拒绝，不调用 bgx
        let mut rt = FakeRt::new();
        rt.finalize_dicts();
        let r = run(
            &Command::M16EquipSkill {
                slot: 1,
                ability_key: "Flame Strike".to_owned(),
                player_level: 3,
            },
            &mut rt,
            &set,
        );
        assert_eq!(
            r.outcome,
            Outcome::Refused(RefusedReason::EntryRequirementsFailed)
        );
        assert_eq!(rt.equip_calls, 0);

        // 未学习拒绝（即便 level_req <= player_level）
        rt.learned.insert(702, false);
        let r2 = run(
            &Command::M16EquipSkill {
                slot: 1,
                ability_key: "Flame Strike".to_owned(),
                player_level: 10,
            },
            &mut rt,
            &set,
        );
        assert_eq!(
            r2.outcome,
            Outcome::Refused(RefusedReason::EntryRequirementsFailed)
        );
        assert_eq!(rt.equip_calls, 0);

        // 正常装配 → Ok 且回读一致
        let mut rt = FakeRt::new();
        rt.finalize_dicts();
        let r3 = run(
            &Command::M16EquipSkill {
                slot: 1,
                ability_key: "Flame Strike".to_owned(),
                player_level: 10,
            },
            &mut rt,
            &set,
        );
        assert_eq!(r3.outcome, Outcome::Ok);
        assert_eq!(rt.slots[1], 702);
        assert_eq!(rt.equip_calls, 1);

        // bgx 标签拒绝（返回 false 且槽位未变）→ Refused(CooldownOrNotReady)
        let mut rt = FakeRt::new();
        rt.finalize_dicts();
        rt.equip_tag_ok = false;
        let r4 = run(
            &Command::M16EquipSkill {
                slot: 1,
                ability_key: "Flame Strike".to_owned(),
                player_level: 10,
            },
            &mut rt,
            &set,
        );
        assert_eq!(
            r4.outcome,
            Outcome::Refused(RefusedReason::CooldownOrNotReady)
        );

        // 只读查询技能书：equipped_slot 与 current_slots 正确
        let mut rt = FakeRt::new();
        rt.finalize_dicts();
        let q = run(
            &Command::M16Query {
                kind: M16QueryKind::AbilityBook,
                offset: 0,
                limit: 32,
            },
            &mut rt,
            &set,
        );
        assert_eq!(q.outcome, Outcome::Ok);
        let v: serde_json::Value = serde_json::from_str(q.result.as_deref().unwrap()).unwrap();
        assert_eq!(v["book_ready"], serde_json::json!(true));
        assert_eq!(
            v["current_slots"],
            serde_json::json!(["Valiant Strike", "", "", ""])
        );
        let arr = v["abilities"].as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["key"], serde_json::json!("Valiant Strike"));
        assert_eq!(arr[0]["equipped_slot"], serde_json::json!(0));
    }

    #[test]
    fn merchant_buy_currency_context_and_price_gates() {
        let set = m16_set();
        // 1. 纯金币上下文（qtx=null，currency_asset=None）：正常购买一次，返回报价 price=500
        let mut rt = FakeRt::new();
        rt.finalize_dicts();
        rt.refs.insert((MUI, FH_MUI_CUR), 0);
        let r1 = run(
            &Command::M16MerchantBuy {
                base_item_id: "GemRuby2".to_owned(),
                currency_asset: None,
                max_unit_price: 1000,
            },
            &mut rt,
            &set,
        );
        assert_eq!(r1.outcome, Outcome::Ok);
        assert_eq!(r1.returned_a, 500);
        assert_eq!(rt.buy_calls, 1);

        // 2. 请求金币但 qtx 非空 → 拒绝错扣且 buy_calls 不增
        rt.refs.insert((MUI, FH_MUI_CUR), 200); // 指向物品字典里的 GemRuby1
        let r2 = run(
            &Command::M16MerchantBuy {
                base_item_id: "GemRuby2".to_owned(),
                currency_asset: None,
                max_unit_price: 1000,
            },
            &mut rt,
            &set,
        );
        assert_eq!(
            r2.outcome,
            Outcome::Refused(RefusedReason::WrongGameStateOrArea)
        );
        assert_eq!(rt.buy_calls, 1);

        // 3. 请求材料货币 GemRuby1 且 qtx 匹配 GemRuby1 → 允许购买
        let r3 = run(
            &Command::M16MerchantBuy {
                base_item_id: "GemRuby2".to_owned(),
                currency_asset: Some("GemRuby1".to_owned()),
                max_unit_price: 1000,
            },
            &mut rt,
            &set,
        );
        assert_eq!(r3.outcome, Outcome::Ok);
        assert_eq!(rt.buy_calls, 2);

        // 4. 请求材料货币但 qtx 指向别的物品 → 拒绝
        rt.refs.insert((MUI, FH_MUI_CUR), 201); // 字典中不存在 ptr=201，反查 asset 失败
        let r4 = run(
            &Command::M16MerchantBuy {
                base_item_id: "GemRuby2".to_owned(),
                currency_asset: Some("GemRuby1".to_owned()),
                max_unit_price: 1000,
            },
            &mut rt,
            &set,
        );
        assert_eq!(
            r4.outcome,
            Outcome::Refused(RefusedReason::WrongGameStateOrArea)
        );
        assert_eq!(rt.buy_calls, 2);

        // 5. 单价超过上限 → 拒绝，不调用购买
        rt.refs.insert((MUI, FH_MUI_CUR), 0);
        rt.unit_price_ret = 2000;
        let r5 = run(
            &Command::M16MerchantBuy {
                base_item_id: "GemRuby2".to_owned(),
                currency_asset: None,
                max_unit_price: 1000,
            },
            &mut rt,
            &set,
        );
        assert_eq!(
            r5.outcome,
            Outcome::Refused(RefusedReason::EntryRequirementsFailed)
        );
        assert_eq!(rt.buy_calls, 2);

        // 6. base_item_id 不在物品字典 → 拒绝
        let r6 = run(
            &Command::M16MerchantBuy {
                base_item_id: "NonExistentItem".to_owned(),
                currency_asset: None,
                max_unit_price: 1000,
            },
            &mut rt,
            &set,
        );
        assert_eq!(r6.outcome, Outcome::Refused(RefusedReason::ItemNotFound));
        assert_eq!(rt.buy_calls, 2);
    }

    #[test]
    fn merchant_shops_query_and_currency_auto_sync() {
        let set = m16_set();
        let mut rt = FakeRt::new();
        // 扩展物品字典：RandomHelm(210) 与 SoulShard(220)
        let rh_key = rt.alloc_str("RandomHelm");
        let ss_key = rt.alloc_str("SoulShard");
        if let Some(entries) = rt.dicts.get_mut(&600) {
            entries.push((rh_key, 210));
            entries.push((ss_key, 220));
        }
        rt.unit_price_ret = 3;
        rt.balance_ret = 2000;

        // 无商店报价时应为空列表
        let q0 = run(
            &Command::M16Query {
                kind: M16QueryKind::MerchantShops,
                offset: 0,
                limit: 32,
            },
            &mut rt,
            &set,
        );
        assert_eq!(q0.outcome, Outcome::Ok);
        let v0: serde_json::Value = serde_json::from_str(q0.result.as_deref().unwrap()).unwrap();
        assert_eq!(v0["total"], serde_json::json!(0));

        // 构造一个以 SoulShard 为货币的 NPC 商店（商品 RandomHelm）
        let arr_h = 700;
        rt.arrays.insert(arr_h, vec![210]);
        rt.refs.insert((800, FH_DI_STOCK), arr_h);
        rt.refs.insert((800, FH_DI_CUR), 220);
        rt.npc_objs.push(800);

        let q1 = run(
            &Command::M16Query {
                kind: M16QueryKind::MerchantShops,
                offset: 0,
                limit: 32,
            },
            &mut rt,
            &set,
        );
        assert_eq!(q1.outcome, Outcome::Ok);
        let v1: serde_json::Value = serde_json::from_str(q1.result.as_deref().unwrap()).unwrap();
        assert_eq!(v1["total"], serde_json::json!(1));
        assert_eq!(
            v1["items"][0]["currency_asset"],
            serde_json::json!("SoulShard")
        );
        assert_eq!(
            v1["items"][0]["base_item_id"],
            serde_json::json!("RandomHelm")
        );
        assert_eq!(v1["items"][0]["price"], serde_json::json!(3));

        // qtx 初始为空（金币上下文），请求 SoulShard 货币购买 RandomHelm：组件自动调 Show 同步后购买成功。
        assert_eq!(rt.rref_obj_mui_qtx(), 0);
        let b1 = run(
            &Command::M16MerchantBuy {
                base_item_id: "RandomHelm".to_owned(),
                currency_asset: Some("SoulShard".to_owned()),
                max_unit_price: 10,
            },
            &mut rt,
            &set,
        );
        assert_eq!(b1.outcome, Outcome::Ok, "{:?}", b1.result);
        assert_eq!(rt.show_calls, 1);
        assert_eq!(rt.buy_calls, 1);
        assert_eq!(rt.refs.get(&(MUI, FH_MUI_CUR)).copied(), Some(220));

        // 余额不足门禁：balance_ret 小于 price 时拒绝购买
        rt.balance_ret = 1;
        let b2 = run(
            &Command::M16MerchantBuy {
                base_item_id: "RandomHelm".to_owned(),
                currency_asset: Some("SoulShard".to_owned()),
                max_unit_price: 10,
            },
            &mut rt,
            &set,
        );
        assert_eq!(
            b2.outcome,
            Outcome::Refused(RefusedReason::EntryRequirementsFailed)
        );
        assert_eq!(rt.buy_calls, 1);
    }

    trait FakeRtExt {
        fn rref_obj_mui_qtx(&self) -> usize;
    }
    impl FakeRtExt for FakeRt {
        fn rref_obj_mui_qtx(&self) -> usize {
            self.refs.get(&(MUI, FH_MUI_CUR)).copied().unwrap_or(0)
        }
    }

    #[test]
    fn merchant_sync_checks_stock_membership_and_price_before_show() {
        let set = m16_set();
        let mut rt = FakeRt::new();
        let rh_key = rt.alloc_str("RandomHelm");
        let rc_key = rt.alloc_str("RandomChest");
        let ss_key = rt.alloc_str("SoulShard");
        if let Some(entries) = rt.dicts.get_mut(&600) {
            entries.push((rh_key, 210));
            entries.push((rc_key, 211));
            entries.push((ss_key, 220));
        }
        // NPC 仅售卖 RandomChest（不含 RandomHelm），货币为 SoulShard
        rt.arrays.insert(700, vec![211]);
        rt.refs.insert((800, FH_DI_STOCK), 700);
        rt.refs.insert((800, FH_DI_CUR), 220);
        // 另一个同商品重复 NPC（验证 MerchantShops 组件内去重）
        rt.refs.insert((801, FH_DI_STOCK), 700);
        rt.refs.insert((801, FH_DI_CUR), 220);
        rt.npc_objs = vec![800, 801];
        rt.unit_price_ret = 5;
        rt.balance_ret = 100;

        let q = run(
            &Command::M16Query {
                kind: M16QueryKind::MerchantShops,
                offset: 0,
                limit: 32,
            },
            &mut rt,
            &set,
        );
        assert_eq!(q.outcome, Outcome::Ok);
        let v: serde_json::Value = serde_json::from_str(q.result.as_deref().unwrap()).unwrap();
        assert_eq!(v["total"], serde_json::json!(1), "重复 NPC 商品应去重");

        // 1. 请求不在该货币商店 stock 中的 RandomHelm → 不调用 MerchantShow
        let b1 = run(
            &Command::M16MerchantBuy {
                base_item_id: "RandomHelm".to_owned(),
                currency_asset: Some("SoulShard".to_owned()),
                max_unit_price: 10,
            },
            &mut rt,
            &set,
        );
        assert_eq!(
            b1.outcome,
            Outcome::Refused(RefusedReason::WrongGameStateOrArea)
        );
        assert_eq!(rt.show_calls, 0);
        assert_eq!(rt.buy_calls, 0);

        // 2. 请求在商店内的 RandomChest 但单价超上限 → 预检拦截，不调用 MerchantShow
        rt.unit_price_ret = 50;
        let b2 = run(
            &Command::M16MerchantBuy {
                base_item_id: "RandomChest".to_owned(),
                currency_asset: Some("SoulShard".to_owned()),
                max_unit_price: 10,
            },
            &mut rt,
            &set,
        );
        assert_eq!(
            b2.outcome,
            Outcome::Refused(RefusedReason::EntryRequirementsFailed)
        );
        assert_eq!(rt.show_calls, 0);
        assert_eq!(rt.buy_calls, 0);
    }

    #[test]
    fn merchant_buy_rejects_truncated_item_dict() {
        let set = m16_set();
        let mut rt = FakeRt::new();
        let entries = rt.dicts.get_mut(&600).unwrap();
        let k = rt.next_str;
        entries.clear();
        for i in 0..MAX_ITEM_DICT_ENTRIES {
            entries.push((k, 1000 + i));
        }
        let r = run(
            &Command::M16MerchantBuy {
                base_item_id: "GemRuby2".to_owned(),
                currency_asset: None,
                max_unit_price: 1000,
            },
            &mut rt,
            &set,
        );
        assert_eq!(r.outcome, Outcome::Refused(RefusedReason::ReceiverMissing));
        let v: serde_json::Value = serde_json::from_str(r.result.as_deref().unwrap()).unwrap();
        assert_eq!(v["error"], serde_json::json!("item_dict_truncated"));
        assert_eq!(rt.buy_calls, 0);
    }
}
