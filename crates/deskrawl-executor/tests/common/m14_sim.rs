//! M14 测试专用的白名单对象表、字典与回调脚本扩展（全部为虚构句柄，与真实游戏无关）。

#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_arguments
)]

use std::collections::{HashMap, HashSet, VecDeque};

use deskrawl_exec_proto::{
    ExecutorEntry, FieldKey, M14Actions, M14ArmPayload, M14Constants, M14MethodKey,
    M14SingletonKey, ManagedFieldRead, ManagedSingleton, MethodSig, ReceiverRef, code_digest_hex,
    m14_field_specs,
};

use deskrawl_executor::bridge::{self, Action3CallbackData, BridgeListingData};
use deskrawl_executor::{
    Arg, ClassHandle, DelegateRef, FieldHandle, InvokeResult, ManagedObject, MethodHandle,
    MethodInfo, ObjectHandle, ReturnKind, StaticFieldRead, Value,
};

use super::managed_sim::{ManagedSim, SimFieldMeta, SimVal, c_ref, register_class};
use super::{ADAPTER_ID, ASSEMBLY_MTIME, ASSEMBLY_SIZE, BASE, FakeRuntime, actions, fake_code};

pub const TALENT_DICT_TYPE: &str =
    "System.Collections.Generic.Dictionary<System.String,TalentData>";
pub const LIFE_SKILL_DICT_TYPE: &str =
    "System.Collections.Generic.Dictionary<System.String,LifeSkillNodeData>";

/// M14 单次调用记录。
#[derive(Debug, Clone)]
pub struct M14InvokeRecord {
    pub key: M14MethodKey,
    pub receiver: Option<ObjectHandle>,
    pub args: Vec<Arg>,
}

/// 合成异步行为模式。
#[derive(Debug, Clone)]
pub enum CubeBehavior {
    SyncOk { upgraded: bool },
    SyncFail(String),
    Deferred,
    Throw(String),
}

/// 拍卖上传行为模式。
#[derive(Debug, Clone)]
pub enum UploadBehavior {
    SyncOk { mail_unclaimed: i32 },
    SyncFail(String),
    Deferred,
}

/// 拍卖列表拉取行为模式。
#[derive(Debug, Clone)]
pub enum ListBehavior {
    SyncOk,
    Deferred,
}

/// 脚本化托管异常或返回值覆盖。
#[derive(Debug, Clone)]
pub enum M14ScriptItem {
    Ret(Value),
    Throw(String),
}

/// M14 模拟器扩展状态（挂在 `ManagedSim.m14` 上）。
#[derive(Debug, Clone)]
pub struct M14SimState {
    pub actions: M14Actions,
    pub constants: M14Constants,
    pub key_by_method: HashMap<usize, M14MethodKey>,
    pub field_handles: HashMap<String, FieldHandle>,
    pub singleton_handles: HashMap<M14SingletonKey, ObjectHandle>,
    pub singleton_classes: HashMap<M14SingletonKey, ClassHandle>,
    pub floats: HashMap<(usize, usize), f32>,
    pub dicts: HashMap<usize, Vec<(ObjectHandle, ObjectHandle)>>,
    pub dict_fields: HashMap<String, FieldHandle>,

    pub invoke_log: Vec<M14InvokeRecord>,
    pub scripts: HashMap<M14MethodKey, VecDeque<M14ScriptItem>>,

    pub recipes_arr: ObjectHandle,
    pub talent_nodes: Vec<(String, ObjectHandle)>,
    pub talent_by_key: HashMap<String, ObjectHandle>,
    pub talent_key_of: HashMap<usize, String>,
    pub talent_points: HashMap<String, i32>,
    pub talent_remaining: i32,
    pub can_add_override: HashMap<String, bool>,

    pub life_nodes: Vec<(String, ObjectHandle)>,
    pub life_by_key: HashMap<String, ObjectHandle>,
    pub life_key_of: HashMap<usize, String>,
    pub life_level: HashMap<String, i32>,
    pub life_cost: HashMap<String, i32>,
    pub life_max_level: HashMap<String, i32>,
    pub life_prereq: HashMap<String, String>,
    pub force_learn_false: bool,

    pub cube_behavior: CubeBehavior,
    pub pending_cube_uids: Vec<String>,
    pub cube_save_calls: usize,
    pub gen_iid: HashMap<String, String>,
    pub tradable: HashMap<String, bool>,

    pub upload_behavior: UploadBehavior,
    pub list_behavior: ListBehavior,
    pub list_items: Vec<BridgeListingData>,
    pub list_enabled: bool,
    pub list_total_count: i32,

    pub next_gc: usize,
    pub gc_live: HashSet<usize>,
    pub freed_gc: Vec<usize>,
    pub force_remove_zero: bool,
}

impl Default for M14SimState {
    fn default() -> Self {
        Self {
            actions: M14Actions {
                methods: Vec::new(),
                singletons: Vec::new(),
                fields: Vec::new(),
                constants: M14Constants {
                    game_state_playing: 1,
                    game_area_town: 10,
                    character_mode_online: 1,
                },
                reads: actions().reads.unwrap(),
            },
            constants: M14Constants {
                game_state_playing: 1,
                game_area_town: 10,
                character_mode_online: 1,
            },
            key_by_method: HashMap::new(),
            field_handles: HashMap::new(),
            singleton_handles: HashMap::new(),
            singleton_classes: HashMap::new(),
            floats: HashMap::new(),
            dicts: HashMap::new(),
            dict_fields: HashMap::new(),
            invoke_log: Vec::new(),
            scripts: HashMap::new(),
            recipes_arr: ObjectHandle(0),
            talent_nodes: Vec::new(),
            talent_by_key: HashMap::new(),
            talent_key_of: HashMap::new(),
            talent_points: HashMap::new(),
            talent_remaining: 5,
            can_add_override: HashMap::new(),
            life_nodes: Vec::new(),
            life_by_key: HashMap::new(),
            life_key_of: HashMap::new(),
            life_level: HashMap::new(),
            life_cost: HashMap::new(),
            life_max_level: HashMap::new(),
            life_prereq: HashMap::new(),
            force_learn_false: false,
            cube_behavior: CubeBehavior::SyncOk { upgraded: true },
            pending_cube_uids: Vec::new(),
            cube_save_calls: 0,
            gen_iid: HashMap::new(),
            tradable: HashMap::new(),
            upload_behavior: UploadBehavior::SyncOk { mail_unclaimed: 1 },
            list_behavior: ListBehavior::SyncOk,
            list_items: Vec::new(),
            list_enabled: true,
            list_total_count: 0,
            next_gc: 0x70_0000,
            gc_live: HashSet::new(),
            freed_gc: Vec::new(),
            force_remove_zero: false,
        }
    }
}

fn concrete_params(key: M14MethodKey) -> Vec<String> {
    key.expected_params()
        .iter()
        .map(|p| match *p {
            "*" => match key {
                M14MethodKey::CubeTransmute => {
                    "System.Action<System.Boolean,CubeResult,System.String>".to_owned()
                }
                M14MethodKey::RemoveByUidPred => {
                    "System.Func<System.String,System.Boolean>".to_owned()
                }
                M14MethodKey::AuctionListFetch => {
                    "System.Action<System.Boolean,AuctionListResponse,System.String>".to_owned()
                }
                _ => "System.Action<System.Boolean,AuctionActionResponse,AuctionErrorResponse>"
                    .to_owned(),
            },
            s => s.to_owned(),
        })
        .collect()
}

impl ManagedSim {
    /// 为 `ManagedSim` 安装完整 19 方法 / 8 单例 / 48 字段 M14 夹具与默认节点/配方。
    pub fn install_m14(&mut self, rt: &mut FakeRuntime) {
        let mut st = M14SimState::default();

        // 1. 8 个单例：前 4 个复用 M13 已建对象，后 4 个新建。
        let reused_s = [
            (
                M14SingletonKey::GameManager,
                deskrawl_exec_proto::SingletonKey::GameManager,
            ),
            (
                M14SingletonKey::SaveSystem,
                deskrawl_exec_proto::SingletonKey::SaveSystem,
            ),
            (
                M14SingletonKey::Inventory,
                deskrawl_exec_proto::SingletonKey::Inventory,
            ),
            (
                M14SingletonKey::AreaManager,
                deskrawl_exec_proto::SingletonKey::AreaManager,
            ),
        ];
        for (mk, sk) in reused_s {
            let obj = self.singleton_handles[&sk];
            let cref = self
                .actions
                .singletons
                .iter()
                .find(|s| s.key == sk.as_str())
                .map(|s| s.class.clone())
                .unwrap_or_else(|| c_ref("", mk.class_name()));
            let cls = register_class(rt, &cref);
            st.singleton_handles.insert(mk, obj);
            st.singleton_classes.insert(mk, cls);
            st.actions.singletons.push(ManagedSingleton {
                key: mk.as_str().to_owned(),
                class: cref,
                static_field: "Instance".to_owned(),
            });
        }
        for mk in [
            M14SingletonKey::CloudClient,
            M14SingletonKey::TalentBook,
            M14SingletonKey::LifeSkillBook,
            M14SingletonKey::MerchantUi,
        ] {
            let cref = c_ref("", mk.class_name());
            let cls = register_class(rt, &cref);
            let obj = self.spawn();
            rt.statics.insert(
                (cls, "Instance".to_owned()),
                StaticFieldRead {
                    self_typed: true,
                    object: Some(ManagedObject {
                        handle: obj,
                        alive: true,
                    }),
                },
            );
            st.singleton_handles.insert(mk, obj);
            st.singleton_classes.insert(mk, cls);
            st.actions.singletons.push(ManagedSingleton {
                key: mk.as_str().to_owned(),
                class: cref,
                static_field: "Instance".to_owned(),
            });
        }

        // 2. 48 个字段（10 个复用 M13 描述与句柄 + 38 个新增，偏移按类递增避开已有偏移）。
        for spec in m14_field_specs() {
            if let Some(existing) = self
                .actions
                .fields
                .iter()
                .find(|f| f.key == spec.key)
                .cloned()
                && let Some(fh) = self.find_fh_by_name(spec.key)
            {
                st.field_handles.insert(spec.key.to_owned(), fh);
                st.actions.fields.push(existing);
                continue;
            }
            let cref = c_ref("", spec.class_name);
            let cls = register_class(rt, &cref);
            let off = next_field_offset(self, cls);
            let fh = FieldHandle(self.next_field);
            self.next_field += 8;
            let ftype = spec.value_type.unwrap_or("System.Int32").to_owned();
            self.fields_meta.insert(
                fh.0,
                SimFieldMeta {
                    class: cls,
                    offset: off,
                    type_name: ftype.clone(),
                    is_static: false,
                },
            );
            st.field_handles.insert(spec.key.to_owned(), fh);
            st.actions.fields.push(ManagedFieldRead {
                key: spec.key.to_owned(),
                class: cref,
                field_offset: off,
                value_type: ftype,
                is_static: false,
            });
        }

        // 3. 19 个方法条目。
        for (i, key) in M14MethodKey::ALL.into_iter().enumerate() {
            let cls_name = key.expected_class_name().unwrap_or(match key {
                M14MethodKey::ItemByUid => "ItemRegistry",
                _ => "GameManager",
            });
            let cref = c_ref("", cls_name);
            let cls = register_class(rt, &cref);
            let params = concrete_params(key);
            let is_static = key.mode() == deskrawl_exec_proto::ManagedMethodMode::Static;
            let token = 0x0608_0000 + i as u32;
            let rva = 0x40_0000 + (i as u32) * 0x100;
            let handle = MethodHandle(0x50_0000 + i * 0x10);
            let m_info = MethodInfo {
                handle,
                token,
                is_static,
                param_count: params.len() as u32,
                param_types: params.clone(),
                return_type: key.expected_returns().to_owned(),
                code_address: BASE + rva as usize,
            };
            rt.methods.insert((cls, token), m_info);
            rt.code.insert(BASE + rva as usize, fake_code(rva));
            st.key_by_method.insert(handle.0, key);

            let receiver = if is_static {
                None
            } else {
                let sk = key.singleton_key().unwrap();
                st.actions.singleton(sk).map(|s| ReceiverRef {
                    class: s.class.clone(),
                    static_field: s.static_field.clone(),
                })
            };
            st.actions.methods.push(ExecutorEntry {
                key: key.as_str().to_owned(),
                class: cref,
                method: MethodSig {
                    token,
                    is_static,
                    params,
                    returns: key.expected_returns().to_owned(),
                },
                rva,
                code_sha256_16: code_digest_hex(&fake_code(rva)).unwrap_or_default(),
                receiver,
                args: Vec::new(),
            });
        }

        // 4. SaveSystem 上两个字典字段（供 find_instance_field_by_type 找到）。
        let ss_obj = st.singleton_handles[&M14SingletonKey::SaveSystem];
        let ss_cls = st.singleton_classes[&M14SingletonKey::SaveSystem];
        for (tag, ty_name) in [("talent", TALENT_DICT_TYPE), ("life", LIFE_SKILL_DICT_TYPE)] {
            let off = next_field_offset(self, ss_cls);
            let fh = FieldHandle(self.next_field);
            self.next_field += 8;
            self.fields_meta.insert(
                fh.0,
                SimFieldMeta {
                    class: ss_cls,
                    offset: off,
                    type_name: ty_name.to_owned(),
                    is_static: false,
                },
            );
            st.dict_fields.insert(tag.to_owned(), fh);
            let dict_obj = self.spawn();
            self.vals
                .insert((ss_obj.0, fh.0), SimVal::R(Some(dict_obj)));
            st.dicts.insert(dict_obj.0, Vec::new());
        }

        *self.m14 = st;
        self.set_i(ss_obj, FieldKey::SaveCharacterMode, 1);

        // 5. 配方数组。
        let mut recipe_handles = Vec::new();
        for i in 0..4 {
            let r = self.spawn();
            let from = format!("from_kind_{i}");
            let to = format!("to_kind_{i}");
            let from_s = self.text_handle(&from);
            let to_s = self.text_handle(&to);
            self.set_m14_r(r, "cube_from", from_s);
            self.set_m14_r(r, "cube_to", to_s);
            self.set_m14_i(r, "cube_count", 9);
            self.set_m14_i(r, "cube_gold_cost", 120);
            self.set_m14_i(r, "cube_min_item_level", 5);
            let fh_chance = self.m14.field_handles["cube_chance"];
            self.m14.floats.insert((r.0, fh_chance.0), 0.95);
            recipe_handles.push(r);
        }
        self.m14.recipes_arr = self.spawn_array(recipe_handles);

        // 6. 天赋节点：root、child（前置 root）、demo 节点。
        for (key, maxp, demo, pre) in [
            ("t_root", 3, false, None),
            ("t_child", 3, false, Some("t_root")),
            ("t_demo", 1, true, None),
        ] {
            let node = self.spawn();
            self.set_m14_i(node, "tal_max_points", maxp);
            self.set_m14_i(node, "tal_level_req", 1);
            self.set_m14_b(node, "tal_demo", demo);
            self.set_m14_r(node, "tal_prereq", ObjectHandle(0));
            if let Some(pk) = pre
                && let Some(pre_node) = self.m14.talent_by_key.get(pk)
            {
                self.set_m14_r(node, "tal_prereq", *pre_node);
            }
            self.m14.talent_nodes.push((key.to_owned(), node));
            self.m14.talent_by_key.insert(key.to_owned(), node);
            self.m14.talent_key_of.insert(node.0, key.to_owned());
            self.m14.talent_points.insert(key.to_owned(), 0);
        }
        let tb = self.m14.singleton_handles[&M14SingletonKey::TalentBook];
        let rem = self.m14.talent_remaining;
        self.set_m14_i(tb, "tal_remaining", rem);

        // 7. 生活技能节点。
        for (key, maxl, cost, pre) in [
            ("ls_a", 5, 100, None),
            ("ls_b", 5, 200, Some("ls_a")),
            ("ls_c", 3, 500, None),
        ] {
            let node = self.spawn();
            self.set_m14_i(node, "ls_max_level", maxl);
            self.set_m14_r(node, "ls_prereq", ObjectHandle(0));
            if let Some(pk) = pre
                && let Some(pre_node) = self.m14.life_by_key.get(pk)
            {
                self.set_m14_r(node, "ls_prereq", *pre_node);
            }
            self.m14.life_nodes.push((key.to_owned(), node));
            self.m14.life_by_key.insert(key.to_owned(), node);
            self.m14.life_key_of.insert(node.0, key.to_owned());
            self.m14.life_level.insert(key.to_owned(), 0);
            self.m14.life_cost.insert(key.to_owned(), cost);
            self.m14.life_max_level.insert(key.to_owned(), maxl);
            if let Some(pk) = pre {
                self.m14.life_prereq.insert(key.to_owned(), pk.to_owned());
            }
        }
        self.rebuild_dicts();
        assert!(
            self.m14.actions.validate().is_ok(),
            "M14 夹具必须通过离线校验"
        );
    }

    fn find_fh_by_name(&self, key: &str) -> Option<FieldHandle> {
        let k = match key {
            "gm_game_state" => deskrawl_exec_proto::FieldKey::GmGameState,
            "gm_scene_busy" => deskrawl_exec_proto::FieldKey::GmSceneBusy,
            "area_game_area" => deskrawl_exec_proto::FieldKey::AreaGameArea,
            "inventory_slots" => deskrawl_exec_proto::FieldKey::InventorySlots,
            "inv_slot_item" => deskrawl_exec_proto::FieldKey::InvSlotItem,
            "inv_slot_uid" => deskrawl_exec_proto::FieldKey::InvSlotUid,
            "inv_slot_locked" => deskrawl_exec_proto::FieldKey::InvSlotLocked,
            "item_type" => deskrawl_exec_proto::FieldKey::ItemType,
            "item_rarity" => deskrawl_exec_proto::FieldKey::ItemRarity,
            "save_character_mode" => deskrawl_exec_proto::FieldKey::SaveCharacterMode,
            _ => return None,
        };
        Some(self.fh(k))
    }

    pub fn m14_fh(&self, key: &str) -> FieldHandle {
        self.m14.field_handles[key]
    }
    pub fn m14_obj_of(&self, k: M14SingletonKey) -> ObjectHandle {
        self.m14.singleton_handles[&k]
    }
    pub fn set_m14_b(&mut self, obj: ObjectHandle, key: &str, v: bool) {
        let fh = self.m14.field_handles[key].0;
        self.vals.insert((obj.0, fh), SimVal::B(Some(v)));
    }
    pub fn set_m14_i(&mut self, obj: ObjectHandle, key: &str, v: i32) {
        let fh = self.m14.field_handles[key].0;
        self.vals.insert((obj.0, fh), SimVal::I(Some(v)));
    }
    pub fn set_m14_r(&mut self, obj: ObjectHandle, key: &str, v: ObjectHandle) {
        let fh = self.m14.field_handles[key].0;
        self.vals.insert((obj.0, fh), SimVal::R(Some(v)));
    }

    pub fn m14_param_is_ref(&self, m: MethodHandle, idx: u32) -> Option<bool> {
        let key = self.m14.key_by_method.get(&m.0)?;
        let p = key.expected_params().get(idx as usize)?;
        Some(!matches!(*p, "System.Int32" | "System.Boolean"))
    }

    pub fn m14_field_offset(&self, f: FieldHandle) -> Option<u32> {
        self.fields_meta.get(&f.0).map(|m| m.offset)
    }

    pub fn m14_read_f32(&self, obj: ObjectHandle, f: FieldHandle) -> Option<f32> {
        self.m14.floats.get(&(obj.0, f.0)).copied()
    }

    pub fn m14_find_field_by_type(
        &self,
        class: ClassHandle,
        type_name: &str,
    ) -> Option<FieldHandle> {
        let mut it = self
            .fields_meta
            .iter()
            .filter(|(_, m)| m.class == class && !m.is_static && m.type_name == type_name);
        let first = it.next().map(|(fh, _)| FieldHandle(*fh))?;
        if it.next().is_some() {
            None
        } else {
            Some(first)
        }
    }

    pub fn m14_dict_entries(
        &self,
        dict: ObjectHandle,
    ) -> Option<Vec<(ObjectHandle, ObjectHandle)>> {
        self.m14.dicts.get(&dict.0).cloned()
    }

    pub fn m14_string_array_new(&mut self, items: &[ObjectHandle]) -> Option<ObjectHandle> {
        Some(self.spawn_array(items.to_vec()))
    }

    pub fn m14_string_new_utf8(&mut self, text: &str) -> Option<ObjectHandle> {
        if text.is_empty() || text.len() > 1024 {
            return None;
        }
        Some(self.text_handle(text))
    }

    pub fn m14_create_delegate(
        &mut self,
        channel: u32,
        is_pred: bool,
        target_uid: Option<&str>,
    ) -> Option<DelegateRef> {
        if is_pred {
            let uid = target_uid?;
            if !bridge::bind_predicate(channel, uid) {
                return None;
            }
        }
        let obj = self.spawn();
        let gc = self.m14.next_gc;
        self.m14.next_gc += 1;
        self.m14.gc_live.insert(gc);
        Some(DelegateRef {
            object: obj,
            gc_handle: gc,
        })
    }

    pub fn m14_free_gc(&mut self, gc: usize) {
        if gc != 0 {
            self.m14.gc_live.remove(&gc);
            self.m14.freed_gc.push(gc);
        }
    }

    pub fn m14_payload(&self) -> M14ArmPayload {
        M14ArmPayload {
            adapter_id: ADAPTER_ID.to_owned(),
            assembly_size: ASSEMBLY_SIZE,
            assembly_mtime_unix: ASSEMBLY_MTIME,
            m14: self.m14.actions.clone(),
        }
    }

    pub fn m14_calls(&self, key: M14MethodKey) -> usize {
        self.m14.invoke_log.iter().filter(|r| r.key == key).count()
    }

    pub fn queue_m14_throw(&mut self, key: M14MethodKey, msg: &str) {
        self.m14
            .scripts
            .entry(key)
            .or_default()
            .push_back(M14ScriptItem::Throw(msg.to_owned()));
    }

    pub fn set_gen_instance_id(&mut self, uid_text: &str, iid: &str) {
        let uid_h = self.text_handle(uid_text);
        let gen_obj = self.items_by_uid[&uid_h.0];
        let s = self.text_handle(iid);
        self.set_m14_r(gen_obj, "gen_instance_id", s);
        self.m14.gen_iid.insert(uid_text.to_owned(), iid.to_owned());
    }

    /// 同步执行一次天赋写后 `tal_remaining` 字段同步。
    pub fn sync_tal_remaining(&mut self, v: i32) {
        self.m14.talent_remaining = v;
        let tb = self.m14.singleton_handles[&M14SingletonKey::TalentBook];
        let fh = self.m14.field_handles["tal_remaining"].0;
        self.vals.insert((tb.0, fh), SimVal::I(Some(v)));
    }

    /// 把字典 `(key, value)` 列表同步进字典对象的模拟条目表。
    pub fn rebuild_dicts(&mut self) {
        let ss = self.m14.singleton_handles[&M14SingletonKey::SaveSystem];
        let mut entries_by_fh: Vec<(FieldHandle, Vec<(ObjectHandle, ObjectHandle)>)> = Vec::new();
        let mut tal_entries = Vec::new();
        let tal_copy = self.m14.talent_nodes.clone();
        for (k, node) in &tal_copy {
            let kh = self.text_handle(k);
            tal_entries.push((kh, *node));
        }
        let mut life_entries = Vec::new();
        let life_copy = self.m14.life_nodes.clone();
        for (k, node) in &life_copy {
            let kh = self.text_handle(k);
            life_entries.push((kh, *node));
        }
        entries_by_fh.push((self.m14.dict_fields["talent"], tal_entries));
        entries_by_fh.push((self.m14.dict_fields["life"], life_entries));
        for (fh, list) in entries_by_fh {
            if let Some(SimVal::R(Some(dict_obj))) = self.vals.get(&(ss.0, fh.0)).copied() {
                self.m14.dicts.insert(dict_obj.0, list);
            }
        }
    }

    fn inventory_uids(&self) -> Vec<(ObjectHandle, String)> {
        let inv = self.m14.singleton_handles[&M14SingletonKey::Inventory];
        let inv_slots_fh = self.m14.field_handles["inventory_slots"].0;
        let uid_fh = self.m14.field_handles["inv_slot_uid"].0;
        let Some(SimVal::R(Some(arr))) = self.vals.get(&(inv.0, inv_slots_fh)) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let Some(slots) = self.arrays.get(&arr.0) {
            for s in slots {
                if let Some(SimVal::R(Some(uh))) = self.vals.get(&(s.0, uid_fh))
                    && let Some(text) = self.strings.get(&uh.0)
                    && !text.is_empty()
                {
                    out.push((*s, text.clone()));
                }
            }
        }
        out
    }

    fn remove_uid_from_bag(&mut self, uid: &str) -> bool {
        let inv_slots_fh = self.m14.field_handles["inventory_slots"].0;
        let item_fh = self.m14.field_handles["inv_slot_item"].0;
        let uid_fh = self.m14.field_handles["inv_slot_uid"].0;
        let Some((slot_obj, _)) = self.inventory_uids().into_iter().find(|(_, u)| u == uid) else {
            return false;
        };
        self.vals
            .insert((slot_obj.0, item_fh), SimVal::R(Some(ObjectHandle(0))));
        self.vals
            .insert((slot_obj.0, uid_fh), SimVal::R(Some(ObjectHandle(0))));
        let _ = inv_slots_fh;
        true
    }

    fn consume_9_and_add_output(&mut self, uids: &[String], out_uid: &str, _base_item: &str) {
        let first_slot = self
            .inventory_uids()
            .into_iter()
            .find(|(_, u)| uids.contains(u))
            .map(|(s, _)| s);
        for u in uids {
            self.remove_uid_from_bag(u);
        }
        if let Some(slot_obj) = first_slot {
            let uid_fh = self.m14.field_handles["inv_slot_uid"].0;
            let item_fh = self.m14.field_handles["inv_slot_item"].0;
            let uh = self.text_handle(out_uid);
            let prod = self.spawn();
            self.vals.insert((slot_obj.0, uid_fh), SimVal::R(Some(uh)));
            self.vals
                .insert((slot_obj.0, item_fh), SimVal::R(Some(prod)));
        }
    }

    /// 测试手动触发延迟合成回调（模拟网络回包到达）。
    pub fn fire_cube_callback(&mut self, ok: bool, upgraded: bool, consume_inputs: bool) {
        let uids = self.m14.pending_cube_uids.clone();
        let n = uids.len();
        if consume_inputs && ok {
            self.consume_9_and_add_output(&uids, "out_uid_900", "base_out");
        }
        let data = Action3CallbackData {
            upgraded,
            gold_cost: 120,
            output_uid: if ok {
                "out_uid_900".to_owned()
            } else {
                String::new()
            },
            output_item: if ok {
                "base_out".to_owned()
            } else {
                String::new()
            },
            error: if ok {
                String::new()
            } else {
                "cube_prob_fail".to_owned()
            },
            ..Action3CallbackData::default()
        };
        bridge::record_action3(1, ok, &data);
        let _ = n;
    }

    /// 测试手动触发延迟上传回调。
    pub fn fire_upload_callback(&mut self, ok: bool, err: &str) {
        let data = Action3CallbackData {
            mail_unclaimed: 2,
            error: err.to_owned(),
            cancel_in: 0,
            ..Action3CallbackData::default()
        };
        bridge::record_action3(3, ok, &data);
    }

    /// 测试手动触发延迟列表回调。
    pub fn fire_list_callback(&mut self, ok: bool) {
        let items = self.m14.list_items.clone();
        let total = self.m14.list_total_count;
        let enabled = self.m14.list_enabled;
        let total_count = if total > 0 { total } else { items.len() as i32 };
        bridge::record_action3(
            2,
            ok,
            &Action3CallbackData {
                enabled,
                total_count,
                listings: items,
                error: String::new(),
                ..Action3CallbackData::default()
            },
        );
    }

    pub fn invoke_m14(
        &mut self,
        key: M14MethodKey,
        _receiver: Option<ObjectHandle>,
        args: &[Arg],
        _ret: ReturnKind,
    ) -> InvokeResult {
        self.m14.invoke_log.push(M14InvokeRecord {
            key,
            receiver: _receiver,
            args: args.to_vec(),
        });
        if let Some(q) = self.m14.scripts.get_mut(&key)
            && let Some(item) = q.pop_front()
        {
            return match item {
                M14ScriptItem::Ret(v) => InvokeResult::Ok(v),
                M14ScriptItem::Throw(msg) => InvokeResult::ManagedException(msg),
            };
        }
        match key {
            M14MethodKey::CloudRequestsPending => InvokeResult::Ok(Value::Bool(self.cloud_pending)),
            M14MethodKey::CubeRecipes => InvokeResult::Ok(Value::Object(self.m14.recipes_arr)),
            M14MethodKey::ItemByUid => {
                if let Some(Arg::Ref(uh)) = args.first()
                    && let Some(text) = self.strings.get(&uh.0)
                {
                    if let Some(gen_obj) = self.items_by_uid.get(&uh.0) {
                        return InvokeResult::Ok(Value::Object(*gen_obj));
                    }
                    let _ = text;
                }
                InvokeResult::Ok(Value::Object(ObjectHandle(0)))
            }
            M14MethodKey::CubeTransmute => {
                let mut uids = Vec::new();
                if let Some(Arg::Ref(arr)) = args.first()
                    && let Some(elems) = self.arrays.get(&arr.0)
                {
                    for e in elems {
                        if let Some(s) = self.strings.get(&e.0) {
                            uids.push(s.clone());
                        }
                    }
                }
                let mode = self.m14.cube_behavior.clone();
                match mode {
                    CubeBehavior::Throw(msg) => {
                        return InvokeResult::ManagedException(msg);
                    }
                    CubeBehavior::SyncFail(msg) => {
                        bridge::record_action3(
                            1,
                            false,
                            &Action3CallbackData {
                                error: msg,
                                ..Action3CallbackData::default()
                            },
                        );
                    }
                    CubeBehavior::SyncOk { upgraded } => {
                        self.consume_9_and_add_output(&uids, "out_uid_sync", "base_out");
                        bridge::record_action3(
                            1,
                            true,
                            &Action3CallbackData {
                                upgraded,
                                gold_cost: 120,
                                output_uid: "out_uid_sync".to_owned(),
                                output_item: "base_out".to_owned(),
                                ..Action3CallbackData::default()
                            },
                        );
                    }
                    CubeBehavior::Deferred => {
                        self.m14.pending_cube_uids = uids;
                    }
                }
                InvokeResult::Ok(Value::Void)
            }
            M14MethodKey::RemoveByUidPred => {
                if self.m14.force_remove_zero {
                    return InvokeResult::Ok(Value::Int32(0));
                }
                let mut removed = 0i32;
                let pairs = self.inventory_uids();
                for (_slot_obj, u) in pairs {
                    let units: Vec<u16> = u.encode_utf16().collect();
                    if bridge::predicate_match(4, &units) && self.remove_uid_from_bag(&u) {
                        removed += 1;
                    }
                }
                InvokeResult::Ok(Value::Int32(removed))
            }
            M14MethodKey::CubeSave => {
                self.m14.cube_save_calls += 1;
                InvokeResult::Ok(Value::Void)
            }
            M14MethodKey::InventoryHasUid => {
                let mut found = false;
                if let Some(Arg::Ref(uh)) = args.first()
                    && let Some(text) = self.strings.get(&uh.0)
                {
                    found = self.inventory_uids().iter().any(|(_, u)| u == text);
                }
                InvokeResult::Ok(Value::Bool(found))
            }
            M14MethodKey::AuctionTradable => {
                let mut ok = true;
                if let Some(Arg::Ref(uh)) = args.get(1)
                    && let Some(text) = self.strings.get(&uh.0)
                {
                    ok = self.m14.tradable.get(text).copied().unwrap_or(true);
                }
                InvokeResult::Ok(Value::Bool(ok))
            }
            M14MethodKey::AuctionUpload => {
                match self.m14.upload_behavior.clone() {
                    UploadBehavior::SyncOk { mail_unclaimed } => {
                        bridge::record_action3(
                            3,
                            true,
                            &Action3CallbackData {
                                mail_unclaimed,
                                ..Action3CallbackData::default()
                            },
                        );
                    }
                    UploadBehavior::SyncFail(err) => {
                        bridge::record_action3(
                            3,
                            false,
                            &Action3CallbackData {
                                error: err,
                                ..Action3CallbackData::default()
                            },
                        );
                    }
                    UploadBehavior::Deferred => {}
                }
                InvokeResult::Ok(Value::Void)
            }
            M14MethodKey::AuctionListFetch => {
                if let ListBehavior::SyncOk = self.m14.list_behavior {
                    self.fire_list_callback(true);
                }
                InvokeResult::Ok(Value::Void)
            }
            M14MethodKey::TalentByKey => {
                let mut obj = ObjectHandle(0);
                if let Some(Arg::Ref(kh)) = args.first()
                    && let Some(s) = self.strings.get(&kh.0)
                {
                    obj = self
                        .m14
                        .talent_by_key
                        .get(s)
                        .copied()
                        .unwrap_or(ObjectHandle(0));
                }
                InvokeResult::Ok(Value::Object(obj))
            }
            M14MethodKey::LifeSkillByKey => {
                let mut obj = ObjectHandle(0);
                if let Some(Arg::Ref(kh)) = args.first()
                    && let Some(s) = self.strings.get(&kh.0)
                {
                    obj = self
                        .m14
                        .life_by_key
                        .get(s)
                        .copied()
                        .unwrap_or(ObjectHandle(0));
                }
                InvokeResult::Ok(Value::Object(obj))
            }
            M14MethodKey::TalentInvested => {
                let mut v = 0;
                if let Some(Arg::Ref(node)) = args.first()
                    && let Some(k) = self.m14.talent_key_of.get(&node.0)
                {
                    v = self.m14.talent_points.get(k).copied().unwrap_or(0);
                }
                InvokeResult::Ok(Value::Int32(v))
            }
            M14MethodKey::TalentCanAdd => {
                let mut ok = false;
                if let Some(Arg::Ref(node)) = args.first()
                    && let Some(k) = self.m14.talent_key_of.get(&node.0)
                {
                    let inv = self.m14.talent_points.get(k).copied().unwrap_or(0);
                    let demo = self
                        .vals
                        .get(&(node.0, self.m14.field_handles["tal_demo"].0))
                        .and_then(|v| match v {
                            SimVal::B(Some(b)) => Some(*b),
                            _ => None,
                        })
                        .unwrap_or(false);
                    ok = self.m14.talent_remaining > 0 && inv < 3 && !demo;
                    if let Some(ov) = self.m14.can_add_override.get(k) {
                        ok = *ov;
                    }
                }
                InvokeResult::Ok(Value::Bool(ok))
            }
            M14MethodKey::TalentAdd => {
                if let Some(Arg::Ref(node)) = args.first()
                    && let Some(k) = self.m14.talent_key_of.get(&node.0).cloned()
                {
                    let cur = self.m14.talent_points.get(&k).copied().unwrap_or(0);
                    self.m14.talent_points.insert(k, cur + 1);
                    let rem = self.m14.talent_remaining - 1;
                    self.sync_tal_remaining(rem);
                }
                InvokeResult::Ok(Value::Void)
            }
            M14MethodKey::LifeSkillLevel
            | M14MethodKey::LifeSkillNextCost
            | M14MethodKey::LifeSkillCanLearn
            | M14MethodKey::LifeSkillLearn => {
                let mut k = String::new();
                if let Some(Arg::Ref(node)) = args.first()
                    && let Some(key) = self.m14.life_key_of.get(&node.0)
                {
                    k = key.clone();
                }
                let level = self.m14.life_level.get(&k).copied().unwrap_or(0);
                let maxl = self.m14.life_max_level.get(&k).copied().unwrap_or(1);
                let cost = self.m14.life_cost.get(&k).copied().unwrap_or(0);
                match key {
                    M14MethodKey::LifeSkillLevel => InvokeResult::Ok(Value::Int32(level)),
                    M14MethodKey::LifeSkillNextCost => InvokeResult::Ok(Value::Int32(cost)),
                    M14MethodKey::LifeSkillCanLearn => InvokeResult::Ok(Value::Bool(level < maxl)),
                    M14MethodKey::LifeSkillLearn => {
                        if !self.m14.force_learn_false {
                            self.m14.life_level.insert(k, level + 1);
                        }
                        InvokeResult::Ok(Value::Bool(!self.m14.force_learn_false))
                    }
                    _ => unreachable!(),
                }
            }
        }
    }
}

fn next_field_offset(sim: &ManagedSim, cls: ClassHandle) -> u32 {
    let max_off = sim
        .fields_meta
        .values()
        .filter(|m| m.class == cls && !m.is_static)
        .map(|m| m.offset)
        .max()
        .unwrap_or(0x200);
    (max_off + 8).max(0x200)
}
