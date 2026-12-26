//! M13 托管测试专用的虚拟对象表与原生方法模拟（基于 `FakeRuntime` 扩展，全部为虚构句柄）。

#![allow(dead_code)]

use std::collections::{HashMap, HashSet, VecDeque};

use deskrawl_exec_proto::{
    ClassRef, Command, ExecutorEntry, FieldKey, ManagedActions, ManagedArmPayload,
    ManagedConstants, ManagedKey, ManagedMethodMode, ManagedSingleton, ReceiverRef, SingletonKey,
    code_digest_hex,
};

use deskrawl_executor::{
    Arg, ClassHandle, FieldHandle, InvokeResult, ManagedObject, MethodHandle, MethodInfo,
    ObjectHandle, ReturnKind, StaticFieldRead, Value,
};

use super::{
    ADAPTER_ID, ASSEMBLY_MTIME, ASSEMBLY_SIZE, FakeRuntime, IMAGE, World, actions, fake_code,
};

/// 单条调用记录（含解析出的 `ManagedKey`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvokeRecord {
    pub key: Option<ManagedKey>,
    pub receiver: Option<ObjectHandle>,
    pub args: Vec<Arg>,
    pub ret: ReturnKind,
}

/// 脚本化注入：直接返回指定值（跳过内置副作用）或抛出托管异常。
#[derive(Debug, Clone)]
pub enum ScriptItem {
    Ret(Value),
    Throw(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimVal {
    B(Option<bool>),
    I(Option<i32>),
    R(Option<ObjectHandle>),
}

#[derive(Debug, Clone)]
pub struct SimFieldMeta {
    pub class: ClassHandle,
    pub offset: u32,
    pub type_name: String,
    pub is_static: bool,
}

#[derive(Debug, Clone)]
pub struct ManagedSim {
    pub actions: ManagedActions,
    pub constants: ManagedConstants,
    pub key_by_method_handle: HashMap<usize, ManagedKey>,
    pub fields_meta: HashMap<usize, SimFieldMeta>,
    pub field_handles: HashMap<FieldKey, FieldHandle>,
    pub singleton_handles: HashMap<deskrawl_exec_proto::SingletonKey, ObjectHandle>,

    pub vals: HashMap<(usize, usize), SimVal>,
    pub static_vals: HashMap<usize, SimVal>,
    pub dead: HashSet<usize>,
    pub arrays: HashMap<usize, Vec<ObjectHandle>>,
    pub lists: HashMap<usize, ObjectHandle>,
    pub list_size_override: HashMap<usize, u32>,
    pub strings: HashMap<usize, String>,
    pub string_handles: HashMap<String, ObjectHandle>,
    pub next_obj: usize,
    pub next_field: usize,
    pub next_arr: usize,

    pub digest: Option<u64>,
    pub bag_full: bool,
    pub cloud_pending: bool,
    pub cloud_session_ready: bool,
    pub auto_run_mode: i32,
    pub equip_checks: HashMap<ManagedKey, bool>,
    pub black_mist_hidden: bool,
    pub ring_conflict: bool,
    pub slot_to_type: HashMap<i32, i32>,
    pub maps_by_key: HashMap<String, ObjectHandle>,
    pub items_by_uid: HashMap<usize, ObjectHandle>,
    pub equip_slots: HashMap<i32, (ObjectHandle, ObjectHandle)>,
    pub slot_records: HashMap<(i32, i32), ObjectHandle>,

    pub scripts: HashMap<ManagedKey, VecDeque<ScriptItem>>,
    pub invoke_log: Vec<InvokeRecord>,
    pub array_read_fail: bool,
    pub param2_ref_flag: Option<bool>,
    pub m14: Box<super::m14_sim::M14SimState>,
}

impl ManagedSim {
    /// 为 `FakeRuntime` 安装完整的 31 方法 / 8 单例 / 29 字段夹具与虚拟对象表。
    pub fn install(rt: &mut FakeRuntime) -> Self {
        let save_reads = actions()
            .reads
            .unwrap_or_else(|| panic!("测试夹具必须包含 reads"));
        let c = ManagedConstants {
            game_state_main_menu: 0,
            game_state_playing: 1,
            game_area_town: 10,
            game_area_combat: 20,
            item_type_consumable: 3,
            item_type_equipment: 1,
            item_effect_open_chest: 2,
            item_rarity_divine: 7,
            equip_slot_type_none: 0,
            character_mode_local: 0,
            character_mode_online: 1,
            player_state_dead: 4,
            combat_map_type_mythic: 5,
        };
        let mut sim = Self {
            actions: ManagedActions {
                methods: Vec::new(),
                singletons: Vec::new(),
                fields: Vec::new(),
                constants: c.clone(),
                reads: save_reads,
            },
            constants: c.clone(),
            key_by_method_handle: HashMap::new(),
            fields_meta: HashMap::new(),
            field_handles: HashMap::new(),
            singleton_handles: HashMap::new(),
            vals: HashMap::new(),
            static_vals: HashMap::new(),
            dead: HashSet::new(),
            arrays: HashMap::new(),
            lists: HashMap::new(),
            list_size_override: HashMap::new(),
            strings: HashMap::new(),
            string_handles: HashMap::new(),
            next_obj: 0x10_0000,
            next_field: 0x9000,
            next_arr: 0x80_0000,
            digest: Some(super::BEFORE_SIG),
            bag_full: false,
            cloud_pending: false,
            cloud_session_ready: true,
            auto_run_mode: 0,
            equip_checks: HashMap::new(),
            black_mist_hidden: false,
            ring_conflict: false,
            slot_to_type: HashMap::new(),
            maps_by_key: HashMap::new(),
            items_by_uid: HashMap::new(),
            equip_slots: HashMap::new(),
            slot_records: HashMap::new(),
            scripts: HashMap::new(),
            invoke_log: Vec::new(),
            array_read_fail: false,
            param2_ref_flag: None,
            m14: Box::new(super::m14_sim::M14SimState::default()),
        };

        // 1. 8 个单例（声明类命名空间均为空字符串）。
        for (i, sk) in deskrawl_exec_proto::SingletonKey::ALL
            .into_iter()
            .enumerate()
        {
            let cref = c_ref("", sk.class_name());
            let cls = register_class(rt, &cref);
            let obj_h = ObjectHandle(0x50_0000 + i * 0x100);
            rt.statics.insert(
                (cls, "Instance".to_owned()),
                StaticFieldRead {
                    self_typed: true,
                    object: Some(ManagedObject {
                        handle: obj_h,
                        alive: true,
                    }),
                },
            );
            sim.singleton_handles.insert(sk, obj_h);
            sim.actions.singletons.push(ManagedSingleton {
                key: sk.as_str().to_owned(),
                class: cref,
                static_field: "Instance".to_owned(),
            });
        }

        // 2. 31 个方法条目。
        for (i, key) in ManagedKey::ALL.into_iter().enumerate() {
            let cls_name = match key {
                ManagedKey::SetDifficulty => "DifficultyStatic",
                ManagedKey::ItemByUid => "ItemRegistry",
                _ => key.expected_class_name().unwrap_or("DynamicClass"),
            };
            let cref = c_ref("", cls_name);
            let cls = register_class(rt, &cref);
            let params: Vec<String> = key
                .expected_params()
                .iter()
                .map(|p| {
                    if *p == "*" {
                        "ChestContext".to_owned()
                    } else {
                        (*p).to_owned()
                    }
                })
                .collect();
            let returns = key.expected_returns().to_owned();
            let is_static = key.mode() == ManagedMethodMode::Static;
            let token = 0x0601_0000 + i as u32;
            let rva = 0x20_0000 + (i as u32) * 0x100;
            let handle = MethodHandle(0x30_0000 + i * 0x10);
            let m_info = MethodInfo {
                handle,
                token,
                is_static,
                param_count: params.len() as u32,
                param_types: params.clone(),
                return_type: returns.clone(),
                code_address: super::BASE + rva as usize,
            };
            rt.methods.insert((cls, token), m_info);
            rt.code.insert(super::BASE + rva as usize, fake_code(rva));
            sim.key_by_method_handle.insert(handle.0, key);

            let receiver = if key.mode() == ManagedMethodMode::Singleton {
                let sref = sim
                    .actions
                    .singletons
                    .iter()
                    .find(|s| s.class.name == cls_name)
                    .map(|s| s.class.clone());
                sref.map(|sc| ReceiverRef {
                    class: sc,
                    static_field: "Instance".to_owned(),
                })
            } else {
                None
            };
            sim.actions.methods.push(ExecutorEntry {
                key: key.as_str().to_owned(),
                class: cref,
                method: deskrawl_exec_proto::MethodSig {
                    token,
                    is_static,
                    params,
                    returns,
                },
                rva,
                code_sha256_16: code_digest_hex(&fake_code(rva)).unwrap_or_default(),
                receiver,
                args: Vec::new(),
            });
        }

        // 3. 29 个字段（实例偏移按类内递增分配且 >= 0x40，静态字段分配不冲突偏移）。
        let mut class_next_off: HashMap<ClassHandle, u32> = HashMap::new();
        for fk in FieldKey::ALL {
            let cls_name = fk.expected_class_name().unwrap_or("DifficultyStatic");
            let cref = c_ref("", cls_name);
            let cls = register_class(rt, &cref);
            let is_static = fk.is_static_key();
            let off = if is_static {
                0x100
                    + (if fk == FieldKey::SelectedDifficulty {
                        0
                    } else {
                        8
                    })
            } else {
                let entry = class_next_off.entry(cls).or_insert(0x40);
                let v = *entry;
                *entry += 4;
                v
            };
            let fhandle = sim.next_field;
            sim.next_field += 8;
            let ftype = field_type_name_for(fk).to_owned();
            sim.fields_meta.insert(
                fhandle,
                SimFieldMeta {
                    class: cls,
                    offset: off,
                    type_name: ftype.clone(),
                    is_static,
                },
            );
            sim.field_handles.insert(fk, FieldHandle(fhandle));
            sim.actions
                .fields
                .push(deskrawl_exec_proto::ManagedFieldRead {
                    key: fk.as_str().to_owned(),
                    class: cref,
                    field_offset: off,
                    value_type: ftype,
                    is_static,
                });
        }

        // 4. 初始化默认虚拟世界：GameManager 处于 Playing + 城镇，子对象引用齐全。
        let gm = sim.s_handle_of(SingletonKey::GameManager);
        sim.set_i(gm, FieldKey::GmGameState, c.game_state_playing);
        sim.set_b(gm, FieldKey::GmSceneBusy, false);
        sim.set_b(gm, FieldKey::GmEnterGameBusy, false);

        let area_mgr = sim.s_handle_of(SingletonKey::AreaManager);
        sim.set_i(area_mgr, FieldKey::AreaGameArea, c.game_area_town);

        let tps = sim.s_handle_of(SingletonKey::TownPortal);
        sim.set_b(tps, FieldKey::PortalCasting, false);

        let mythic_ui = sim.s_handle_of(SingletonKey::MythicCompletionUi);
        sim.set_b(mythic_ui, FieldKey::MythicPanelGuard, false);

        // 马车：真实载货列表 + 容量，另建一个候选列表验证绝不读错。
        let carriage = sim.spawn();
        sim.set_r(gm, FieldKey::GmHorseCarriage, carriage);
        sim.set_i(carriage, FieldKey::CarriageCapacity, 40);
        let cargo_arr = sim.spawn_array(Vec::new());
        let cargo_list = sim.spawn_list(cargo_arr);
        sim.set_r(carriage, FieldKey::CarriageCargoList, cargo_list);

        // 地面掉落列表（默认空）。
        let ground_arr = sim.spawn_array(Vec::new());
        let ground_list = sim.spawn_list(ground_arr);
        sim.set_r(gm, FieldKey::GmGroundDrops, ground_list);

        // WaveManager 与 PlayerCombatController。
        let wm = sim.spawn();
        sim.set_i(wm, FieldKey::WmMythicTargetTier, 0);
        sim.set_r(gm, FieldKey::GmWaveManager, wm);
        let pc = sim.spawn();
        sim.set_i(pc, FieldKey::PcState, 0);
        sim.set_r(gm, FieldKey::GmPlayerController, pc);

        // 背包：64 个格子对象。
        let inv = sim.s_handle_of(SingletonKey::Inventory);
        let mut slot_handles = Vec::new();
        for _ in 0..64 {
            let s = sim.spawn();
            sim.set_b(s, FieldKey::InvSlotLocked, false);
            sim.set_i(s, FieldKey::InvSlotCount, 0);
            sim.set_r(s, FieldKey::InvSlotItem, ObjectHandle(0));
            sim.set_r(s, FieldKey::InvSlotUid, ObjectHandle(0));
            slot_handles.push(s);
        }
        let slots_arr = sim.spawn_array(slot_handles);
        sim.set_r(inv, FieldKey::InventorySlots, slots_arr);

        // 两个静态难度字段。
        sim.static_vals
            .insert(sim.fh(FieldKey::SelectedDifficulty).0, SimVal::I(Some(0)));
        sim.static_vals
            .insert(sim.fh(FieldKey::MaxDifficulty).0, SimVal::I(Some(4)));
        for sid in 1..=10 {
            sim.slot_to_type.insert(sid, sid);
        }

        sim
    }

    pub fn fh(&self, key: FieldKey) -> FieldHandle {
        self.field_handles[&key]
    }

    pub fn s_handle_of(&self, k: SingletonKey) -> ObjectHandle {
        self.singleton_handles[&k]
    }

    pub fn sing(&self, key: deskrawl_exec_proto::SingletonKey) -> ObjectHandle {
        self.singleton_handles[&key]
    }

    pub fn spawn(&mut self) -> ObjectHandle {
        let h = ObjectHandle(self.next_obj);
        self.next_obj += 0x10;
        h
    }

    pub fn spawn_array(&mut self, elems: Vec<ObjectHandle>) -> ObjectHandle {
        let h = ObjectHandle(self.next_arr);
        self.next_arr += 0x100;
        self.arrays.insert(h.0, elems);
        h
    }

    pub fn spawn_list(&mut self, arr: ObjectHandle) -> ObjectHandle {
        let l = self.spawn();
        self.lists.insert(l.0, arr);
        l
    }

    pub fn text_handle(&mut self, text: &str) -> ObjectHandle {
        if let Some(h) = self.string_handles.get(text) {
            return *h;
        }
        let h = self.spawn();
        self.strings.insert(h.0, text.to_owned());
        self.string_handles.insert(text.to_owned(), h);
        h
    }

    pub fn set_b(&mut self, obj: ObjectHandle, f: FieldKey, v: bool) {
        self.vals.insert((obj.0, self.fh(f).0), SimVal::B(Some(v)));
    }
    pub fn set_b_opt(&mut self, obj: ObjectHandle, f: FieldKey, v: Option<bool>) {
        self.vals.insert((obj.0, self.fh(f).0), SimVal::B(v));
    }
    pub fn set_i(&mut self, obj: ObjectHandle, f: FieldKey, v: i32) {
        self.vals.insert((obj.0, self.fh(f).0), SimVal::I(Some(v)));
    }
    pub fn set_r(&mut self, obj: ObjectHandle, f: FieldKey, v: ObjectHandle) {
        self.vals.insert((obj.0, self.fh(f).0), SimVal::R(Some(v)));
    }
    pub fn get_b(&self, obj: ObjectHandle, f: FieldKey) -> Option<bool> {
        match self.vals.get(&(obj.0, self.fh(f).0)) {
            Some(SimVal::B(v)) => *v,
            _ => None,
        }
    }
    pub fn get_i(&self, obj: ObjectHandle, f: FieldKey) -> Option<i32> {
        match self.vals.get(&(obj.0, self.fh(f).0)) {
            Some(SimVal::I(v)) => *v,
            _ => None,
        }
    }
    pub fn get_r(&self, obj: ObjectHandle, f: FieldKey) -> Option<ObjectHandle> {
        match self.vals.get(&(obj.0, self.fh(f).0)) {
            Some(SimVal::R(v)) => *v,
            _ => None,
        }
    }
    pub fn set_static_i(&mut self, f: FieldKey, v: i32) {
        self.static_vals.insert(self.fh(f).0, SimVal::I(Some(v)));
    }

    /// 添加一个背包格物品（ItemData + uid + GeneratedItemData 实例），返回 `(slot, item, uid, gen_obj)`。
    #[allow(clippy::too_many_arguments)]
    pub fn add_inv_item(
        &mut self,
        slot_index: usize,
        item_type: i32,
        rarity: i32,
        effect: i32,
        count: i32,
        slot_locked: bool,
        uid_text: &str,
    ) -> (ObjectHandle, ObjectHandle, ObjectHandle, ObjectHandle) {
        let inv = self.sing(deskrawl_exec_proto::SingletonKey::Inventory);
        let slots_arr = self
            .get_r(inv, FieldKey::InventorySlots)
            .unwrap_or(ObjectHandle(0));
        let slot = self
            .arrays
            .get(&slots_arr.0)
            .map(|v| v.get(slot_index).copied())
            .unwrap_or(None)
            .unwrap_or_else(|| self.spawn());
        let item = self.spawn();
        let uid = self.text_handle(uid_text);
        let gen_obj = self.spawn();
        self.set_b(slot, FieldKey::InvSlotLocked, slot_locked);
        self.set_i(slot, FieldKey::InvSlotCount, count);
        self.set_r(slot, FieldKey::InvSlotItem, item);
        self.set_r(slot, FieldKey::InvSlotUid, uid);
        self.set_i(item, FieldKey::ItemType, item_type);
        self.set_i(item, FieldKey::ItemRarity, rarity);
        self.set_i(item, FieldKey::ItemEffect, effect);
        self.set_b(gen_obj, FieldKey::GenLocked, false);
        self.items_by_uid.insert(uid.0, gen_obj);
        (slot, item, uid, gen_obj)
    }

    /// 添加一个地图对象并绑定 `map_id` 文本。
    pub fn add_map(&mut self, key: &str, map_type: i32) -> ObjectHandle {
        let h = self.spawn();
        self.set_i(h, FieldKey::MapType, map_type);
        self.maps_by_key.insert(key.to_owned(), h);
        let _ = self.text_handle(key);
        h
    }

    /// 添加地面掉落（未拾取）。
    pub fn add_ground_drop(&mut self) -> ObjectHandle {
        let gm = self.sing(deskrawl_exec_proto::SingletonKey::GameManager);
        let list = self
            .get_r(gm, FieldKey::GmGroundDrops)
            .unwrap_or(ObjectHandle(0));
        self.push_drop_to_list(list, false)
    }

    /// 添加马车真实载货掉落。
    pub fn add_cargo_drop(&mut self) -> ObjectHandle {
        let gm = self.sing(deskrawl_exec_proto::SingletonKey::GameManager);
        let carriage = self
            .get_r(gm, FieldKey::GmHorseCarriage)
            .unwrap_or(ObjectHandle(0));
        let list = self
            .get_r(carriage, FieldKey::CarriageCargoList)
            .unwrap_or(ObjectHandle(0));
        self.push_drop_to_list(list, false)
    }

    fn push_drop_to_list(&mut self, list: ObjectHandle, picked: bool) -> ObjectHandle {
        let d = self.spawn();
        self.set_b(d, FieldKey::LootDropPicked, picked);
        if let Some(arr) = self.lists.get(&list.0).copied() {
            self.arrays.entry(arr.0).or_default().push(d);
        }
        d
    }

    pub fn queue_ret(&mut self, key: ManagedKey, v: Value) {
        self.scripts
            .entry(key)
            .or_default()
            .push_back(ScriptItem::Ret(v));
    }
    pub fn queue_throw(&mut self, key: ManagedKey, msg: &str) {
        self.scripts
            .entry(key)
            .or_default()
            .push_back(ScriptItem::Throw(msg.to_owned()));
    }

    pub fn calls(&self, key: ManagedKey) -> Vec<&InvokeRecord> {
        self.invoke_log
            .iter()
            .filter(|r| r.key == Some(key))
            .collect()
    }

    // ===== 运行时方法实现 =====

    pub fn find_field_at_offset(
        &mut self,
        class: ClassHandle,
        offset: u32,
        is_static: bool,
    ) -> Option<FieldHandle> {
        let mut it = self
            .fields_meta
            .iter()
            .filter(|(_, m)| m.class == class && m.offset == offset && m.is_static == is_static);
        let first = it.next().map(|(fh, _)| FieldHandle(*fh));
        // 与真实运行时一致：同类同静态属性同偏移多于一个候选时不唯一，返回 None。
        if it.next().is_some() { None } else { first }
    }

    pub fn field_type_name(&mut self, field: FieldHandle) -> Option<String> {
        self.fields_meta.get(&field.0).map(|m| m.type_name.clone())
    }

    pub fn field_is_static(&mut self, field: FieldHandle) -> bool {
        self.fields_meta.get(&field.0).is_some_and(|m| m.is_static)
    }

    pub fn param_is_reference(&mut self, method: MethodHandle, index: u32) -> bool {
        if let Some(r) = self.m14_param_is_ref(method, index) {
            return r;
        }
        if let Some(key) = self.key_by_method_handle.get(&method.0) {
            let params = key.expected_params();
            if let Some(p) = params.get(index as usize) {
                if *p == "*" {
                    // 测试可通过 sim.chest_param_ref 覆盖第三参引用属性；默认引用。
                    return self.chest_param_ref();
                }
                return !matches!(
                    *p,
                    "System.Int32"
                        | "System.Boolean"
                        | "EquipSlotId"
                        | "WorldDifficulty"
                        | "CharacterMode"
                        | "AutoRunMode"
                );
            }
        }
        false
    }

    pub fn chest_param_ref(&self) -> bool {
        self.param2_ref_flag.unwrap_or(true)
    }

    pub fn object_alive(&self, o: ObjectHandle) -> bool {
        o.0 != 0 && !self.dead.contains(&o.0)
    }

    pub fn read_bool(&mut self, o: ObjectHandle, f: FieldHandle) -> Option<bool> {
        match self.vals.get(&(o.0, f.0)) {
            Some(SimVal::B(v)) => *v,
            _ => None,
        }
    }

    pub fn read_i32(&mut self, o: ObjectHandle, f: FieldHandle) -> Option<i32> {
        match self.vals.get(&(o.0, f.0)) {
            Some(SimVal::I(v)) => *v,
            _ => None,
        }
    }

    pub fn read_ref(&mut self, o: ObjectHandle, f: FieldHandle) -> Option<ObjectHandle> {
        match self.vals.get(&(o.0, f.0)) {
            Some(SimVal::R(v)) => Some(v.unwrap_or(ObjectHandle(0))),
            _ => None,
        }
    }

    pub fn read_static_bool(&mut self, f: FieldHandle) -> Option<bool> {
        match self.static_vals.get(&f.0) {
            Some(SimVal::B(v)) => *v,
            _ => None,
        }
    }

    pub fn read_static_i32(&mut self, f: FieldHandle) -> Option<i32> {
        match self.static_vals.get(&f.0) {
            Some(SimVal::I(v)) => *v,
            _ => None,
        }
    }

    pub fn array_len(&mut self, arr: ObjectHandle) -> Option<u32> {
        if arr.0 == 0 {
            return None;
        }
        self.arrays.get(&arr.0).map(|v| v.len() as u32)
    }

    pub fn array_ref_at(&mut self, arr: ObjectHandle, index: u32) -> Option<ObjectHandle> {
        if self.array_read_fail {
            return None;
        }
        self.arrays
            .get(&arr.0)
            .and_then(|v| v.get(index as usize))
            .copied()
    }

    pub fn list_snapshot(&mut self, list: ObjectHandle) -> Option<(ObjectHandle, u32)> {
        let arr = *self.lists.get(&list.0)?;
        let arr_len = self.arrays.get(&arr.0).map(|v| v.len()).unwrap_or(0);
        let size = self
            .list_size_override
            .get(&list.0)
            .copied()
            .unwrap_or(arr_len as u32);
        if size as usize > arr_len || arr_len > 65_536 {
            return None;
        }
        Some((arr, size))
    }

    pub fn string_new_ascii(&mut self, text: &str) -> Option<ObjectHandle> {
        let b = text.as_bytes();
        if !(1..=64).contains(&b.len())
            || !b
                .iter()
                .all(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'-')
        {
            return None;
        }
        Some(self.text_handle(text))
    }

    pub fn invoke(
        &mut self,
        m: &MethodInfo,
        receiver: Option<ObjectHandle>,
        args: &[Arg],
        ret: ReturnKind,
    ) -> InvokeResult {
        let key = self.key_by_method_handle.get(&m.handle.0).copied();
        self.invoke_log.push(InvokeRecord {
            key,
            receiver,
            args: args.to_vec(),
            ret,
        });
        let Some(key) = key else {
            if let Some(m14_key) = self.m14.key_by_method.get(&m.handle.0).copied() {
                return self.invoke_m14(m14_key, receiver, args, ret);
            }
            return InvokeResult::ManagedException("非托管白名单方法被调用".to_owned());
        };
        if let Some(q) = self.scripts.get_mut(&key)
            && let Some(item) = q.pop_front()
        {
            return match item {
                ScriptItem::Ret(v) => InvokeResult::Ok(v),
                ScriptItem::Throw(msg) => InvokeResult::ManagedException(msg),
            };
        }
        InvokeResult::Ok(self.builtin(key, receiver, args))
    }

    fn builtin(&mut self, key: ManagedKey, receiver: Option<ObjectHandle>, args: &[Arg]) -> Value {
        match key {
            ManagedKey::PickupDrop => {
                if let Some(drop) = receiver
                    && !self.bag_full
                {
                    let fh = self.fh(FieldKey::LootDropPicked);
                    self.vals.insert((drop.0, fh.0), SimVal::B(Some(true)));
                    self.dead.insert(drop.0);
                }
                Value::Void
            }
            ManagedKey::CarriagePrune => {
                if let Some(car) = receiver
                    && let Some(list) = self.get_r(car, FieldKey::CarriageCargoList)
                    && let Some(arr) = self.lists.get(&list.0).copied()
                    && let Some(elems) = self.arrays.get_mut(&arr.0)
                {
                    elems.retain(|d| !self.dead.contains(&d.0));
                }
                Value::Void
            }
            ManagedKey::OpenChest => Value::Bool(true),
            ManagedKey::ReturnTown => {
                if let Some(tps) = receiver {
                    self.set_b(tps, FieldKey::PortalCasting, true);
                }
                Value::Bool(true)
            }
            ManagedKey::CancelPortal => {
                if let Some(tps) = receiver {
                    self.set_b(tps, FieldKey::PortalCasting, false);
                }
                Value::Void
            }
            ManagedKey::TravelToMap => Value::Bool(true),
            ManagedKey::MapEntryOk | ManagedKey::MythicTierUnlocked => Value::Bool(true),
            ManagedKey::EnterMythicMap => {
                if let (Some(gm), Some(Arg::Int32(t))) = (receiver, args.get(1))
                    && let Some(wm) = self.get_r(gm, FieldKey::GmWaveManager)
                {
                    self.set_i(wm, FieldKey::WmMythicTargetTier, *t);
                }
                Value::Void
            }
            ManagedKey::SetDifficulty => {
                if let Some(Arg::Int32(d)) = args.first() {
                    self.set_static_i(FieldKey::SelectedDifficulty, *d);
                }
                Value::Void
            }
            ManagedKey::LoadMapData => {
                if let Some(Arg::Ref(sh)) = args.first()
                    && let Some(text) = self.strings.get(&sh.0)
                {
                    return Value::Object(
                        self.maps_by_key
                            .get(text)
                            .copied()
                            .unwrap_or(ObjectHandle(0)),
                    );
                }
                Value::Object(ObjectHandle(0))
            }
            ManagedKey::ItemByUid => {
                if let Some(Arg::Ref(uh)) = args.first() {
                    return Value::Object(
                        self.items_by_uid
                            .get(&uh.0)
                            .copied()
                            .unwrap_or(ObjectHandle(0)),
                    );
                }
                Value::Object(ObjectHandle(0))
            }
            ManagedKey::EquipWrite => {
                if let (Some(Arg::Ref(item)), Some(Arg::Int32(sid)), Some(Arg::Ref(uid))) =
                    (args.first(), args.get(1), args.get(2))
                {
                    let old = self.equip_slots.insert(*sid, (*item, *uid));
                    return Value::Object(old.map(|p| p.0).unwrap_or(ObjectHandle(0)));
                }
                Value::Object(ObjectHandle(0))
            }
            ManagedKey::EquipSlotItem => {
                if let Some(Arg::Int32(sid)) = args.first() {
                    return Value::Object(
                        self.equip_slots
                            .get(sid)
                            .map(|p| p.0)
                            .unwrap_or(ObjectHandle(0)),
                    );
                }
                Value::Object(ObjectHandle(0))
            }
            ManagedKey::EquipSlotUid => {
                if let Some(Arg::Int32(sid)) = args.first() {
                    return Value::Object(
                        self.equip_slots
                            .get(sid)
                            .map(|p| p.1)
                            .unwrap_or(ObjectHandle(0)),
                    );
                }
                Value::Object(ObjectHandle(0))
            }
            ManagedKey::EquipSlotToType => {
                if let Some(Arg::Int32(sid)) = args.first() {
                    let v = self
                        .slot_to_type
                        .get(sid)
                        .copied()
                        .unwrap_or(self.constants.equip_slot_type_none);
                    return Value::Int32(v);
                }
                Value::Int32(self.constants.equip_slot_type_none)
            }
            ManagedKey::EquipFit
            | ManagedKey::EquipSlotUnlocked
            | ManagedKey::EquipLevelOk
            | ManagedKey::EquipClassOk => {
                Value::Bool(self.equip_checks.get(&key).copied().unwrap_or(true))
            }
            ManagedKey::EquipBlackMistHidden => Value::Bool(self.black_mist_hidden),
            ManagedKey::EquipRingConflict => Value::Bool(self.ring_conflict),
            ManagedKey::InventoryClear => {
                if let (Some(inv), Some(Arg::Int32(idx))) = (receiver, args.first())
                    && *idx >= 0
                    && let Some(arr) = self.get_r(inv, FieldKey::InventorySlots)
                    && let Some(slot) = self
                        .arrays
                        .get(&arr.0)
                        .and_then(|v| v.get(*idx as usize))
                        .copied()
                {
                    self.set_r(slot, FieldKey::InvSlotItem, ObjectHandle(0));
                    self.set_i(slot, FieldKey::InvSlotCount, 0);
                }
                Value::Void
            }
            ManagedKey::InventoryAdd => Value::Bool(true),
            ManagedKey::ReviveRestart | ManagedKey::DeathReturnTown => Value::Void,
            ManagedKey::MythicResultAction => {
                if let Some(ui) = receiver {
                    self.set_b(ui, FieldKey::MythicPanelGuard, true);
                }
                Value::Void
            }
            ManagedKey::SaveSlotRecord => {
                if let (Some(Arg::Int32(m)), Some(Arg::Int32(idx))) = (args.first(), args.get(1)) {
                    return Value::Object(
                        self.slot_records
                            .get(&(*m, *idx))
                            .copied()
                            .unwrap_or(ObjectHandle(0)),
                    );
                }
                Value::Object(ObjectHandle(0))
            }
            ManagedKey::ReconnectLoadSlot => Value::Void,
            ManagedKey::CloudRequestsPending => Value::Bool(self.cloud_pending),
            ManagedKey::CloudSessionReady => Value::Bool(self.cloud_session_ready),
            ManagedKey::GetAutoRun => Value::Int32(self.auto_run_mode),
            ManagedKey::SetAutoRun => {
                if let Some(Arg::Int32(m)) = args.first() {
                    self.auto_run_mode = *m;
                }
                Value::Void
            }
        }
    }
}

/// 获取 `World` 中的托管模拟器引用。
pub fn sim_of(w: &World) -> &ManagedSim {
    w.rt.managed.as_ref().expect("已安装 ManagedSim")
}

/// 获取 `World` 中的托管模拟器可变引用。
pub fn sim_mut(w: &mut World) -> &mut ManagedSim {
    w.rt.managed.as_mut().expect("已安装 ManagedSim")
}

/// 构造 `ArmManaged` 载荷。
pub fn managed_payload(sim: &ManagedSim) -> ManagedArmPayload {
    ManagedArmPayload {
        adapter_id: ADAPTER_ID.to_owned(),
        assembly_size: ASSEMBLY_SIZE,
        assembly_mtime_unix: ASSEMBLY_MTIME,
        managed: sim.actions.clone(),
    }
}

/// 创建装好虚拟对象表但尚未 `ArmManaged` 的 `World`。
pub fn world() -> World {
    let mut w = World::new();
    let sim = ManagedSim::install(&mut w.rt);
    w.rt.managed = Some(Box::new(sim));
    w
}

/// 创建已 `ArmManaged` 成功启用的 `World`。
pub fn armed_world() -> World {
    let mut w = world();
    let p = managed_payload(sim_of(&w));
    let (_, r) = w.run(Command::ArmManaged(p));
    assert_eq!(
        r.outcome,
        deskrawl_exec_proto::Outcome::Ok,
        "ArmManaged 失败：{:?}",
        r.exception
    );
    w
}

pub fn c_ref(ns: &str, name: &str) -> ClassRef {
    ClassRef {
        image: IMAGE.to_owned(),
        namespace: ns.to_owned(),
        name: name.to_owned(),
    }
}

pub fn register_class(rt: &mut FakeRuntime, cref: &ClassRef) -> ClassHandle {
    if let Some(h) = rt
        .classes
        .get(&(
            cref.image.clone(),
            cref.namespace.clone(),
            cref.name.clone(),
        ))
        .copied()
    {
        return h;
    }
    // 分配与现有夹具类（0x10..0x40）不冲突的假类句柄。
    let mut next = ClassHandle(0x1_0000);
    loop {
        if !rt.classes.values().any(|c| *c == next) {
            break;
        }
        next.0 += 0x10;
    }
    rt.classes.insert(
        (
            cref.image.clone(),
            cref.namespace.clone(),
            cref.name.clone(),
        ),
        next,
    );
    next
}

fn field_type_name_for(fk: FieldKey) -> &'static str {
    match fk {
        FieldKey::GmGameState => "GameState",
        FieldKey::GmActiveMap => "MapData",
        FieldKey::GmGroundDrops | FieldKey::CarriageCargoList => {
            "System.Collections.Generic.List<LootDrop>"
        }
        FieldKey::GmHorseCarriage => "HorseCarriage",
        FieldKey::GmWaveManager => "WaveManager",
        FieldKey::GmPlayerController => "PlayerCombatController",
        FieldKey::GmSceneBusy
        | FieldKey::GmEnterGameBusy
        | FieldKey::LootDropPicked
        | FieldKey::InvSlotLocked
        | FieldKey::GenLocked
        | FieldKey::PortalCasting
        | FieldKey::MythicPanelGuard => TYPE_BOOLEAN_STR,
        FieldKey::AreaGameArea => "GameArea",
        FieldKey::PcState => "PlayerCombatState",
        FieldKey::CarriageCapacity | FieldKey::InvSlotCount | FieldKey::WmMythicTargetTier => {
            "System.Int32"
        }
        FieldKey::InventorySlots => "InventorySlot[]",
        FieldKey::InvSlotItem => "ItemData",
        FieldKey::InvSlotUid => "System.String",
        FieldKey::ItemType => "ItemType",
        FieldKey::ItemRarity => "ItemRarity",
        FieldKey::ItemEffect => "ItemEffect",
        FieldKey::MapType => "MapType",
        FieldKey::SaveCharacterMode => "CharacterMode",
        FieldKey::SelectedDifficulty | FieldKey::MaxDifficulty => "WorldDifficulty",
    }
}

const TYPE_BOOLEAN_STR: &str = "System.Boolean";
