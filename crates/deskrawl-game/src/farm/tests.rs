use super::*;
use crate::il2cpp::tests::{ClassSpec, build_class, offsets};
use crate::process::tests::FakeMemory;

fn decode_insns(bytes: &[u8]) -> Vec<Instruction> {
    let mut dec = Decoder::with_ip(64, bytes, 0x1000, DecoderOptions::NONE);
    let mut out = Vec::new();
    while dec.can_decode() {
        let mut insn = Instruction::default();
        dec.decode_out(&mut insn);
        if insn.mnemonic() == Mnemonic::Int3 {
            break;
        }
        out.push(insn);
    }
    out
}

#[test]
fn hashset_reads_tracks_static_block_and_clears_overwritten_regs() {
    let csf: u64 = 0xB8;
    let cands: BTreeSet<u64> = [8u64, 16, 24].into_iter().collect();
    let mut code = Vec::new();
    code.extend_from_slice(&[0x48, 0x8B, 0x3D, 0x00, 0x10, 0x00, 0x00]); // mov rdi, [rip+0x1000]
    code.extend_from_slice(&[0x48, 0x8B, 0xBF, 0xB8, 0x00, 0x00, 0x00]); // mov rdi, [rdi+0xB8]
    code.extend_from_slice(&[0x48, 0x8B, 0x5F, 0x08]); // mov rbx, [rdi+8] -> 命中 8
    code.extend_from_slice(&[0x48, 0x89, 0xF8]); // mov rax, rdi
    code.extend_from_slice(&[0x48, 0x8B, 0x70, 0x10]); // mov rsi, [rax+16] -> 命中 16
    code.extend_from_slice(&[0x48, 0x89, 0xCF]); // mov rdi, rcx（清除 rdi 静态块标记）
    code.extend_from_slice(&[0x48, 0x8B, 0x97, 0x18, 0x00, 0x00, 0x00]); // mov rdx, [rdi+24] 不命中
    code.extend_from_slice(&[0x90, 0x90, 0xCC, 0xCC, 0xCC, 0xCC]); // int3 填充

    let insns = decode_insns(&code);
    let hits = hashset_reads(&insns, csf, &cands);
    assert_eq!(hits, BTreeSet::from([8i64, 16i64]));
}

#[test]
fn string_literal_usage_decoding() {
    assert_eq!(string_literal_usage((5u64 << 29) | 0x40 | 1), Some(0x20));
    assert_eq!(string_literal_usage((4u64 << 29) | 1), None);
    assert_eq!(string_literal_usage(0x1_0000_0001), None);
}

// ---- 模拟内存常量 ----

const GM_CLASS: u64 = 0x2000_0000;
const AREA_CLASS: u64 = 0x2000_4000;
const SAVE_CLASS: u64 = 0x2000_8000;
const INV_CLASS: u64 = 0x2000_C000;
const STORAGE_CLASS: u64 = 0x2001_0000;
const EQUIP_CLASS: u64 = 0x2001_4000;
const PLAYER_CLASS: u64 = 0x2001_8000;
const DIFF_CLASS: u64 = 0x2001_C000;
const UOBJ_CLASS: u64 = 0x2002_0000;
const CFG_CLASS: u64 = 0x2002_4000;
const TIER_CLASS: u64 = 0x2002_8000;
const MAP_CLASS: u64 = 0x2002_C000;
const ITEM_CLASS: u64 = 0x2003_0000;
const SUB_ITEM_CLASS: u64 = 0x2003_4000;
const SLOT_CLASS: u64 = 0x2003_8000;
const MATREQ_CLASS: u64 = 0x2003_C000;
const REQ_CLASS: u64 = 0x2004_0000;
const ENC_CLASS: u64 = 0x2004_4000;
const SPAWN_CLASS: u64 = 0x2004_8000;
const RP_CLASS: u64 = 0x2004_C000;
const RW_CLASS: u64 = 0x2005_0000;
const WL_CLASS: u64 = 0x2005_4000;
const PE_CLASS: u64 = 0x2005_8000;

const LOG_ENTRY_CLASS: u64 = 0x2005_C000;
const LOG_HOLDER_CLASS: u64 = 0x2006_0000;
const LIST_CLASS: u64 = 0x2006_4000;

const HS_CLASS: u64 = 0x2010_0000;
const HS_SLOT_ENTRY: u64 = 0x2010_4000;
const HS_SLOT_ARR: u64 = 0x2010_8000;
const HS_ENTRY_CLASS: u64 = 0x2010_C000;
const HS_ENTRY_ARR: u64 = 0x2011_0000;

const DICT_CLASS: u64 = 0x2020_0000;
const DICT_ENTRY: u64 = 0x2020_4000;
const DICT_ARR: u64 = 0x2020_8000;
const WEAR_DICT_CLASS: u64 = 0x2021_0000;
const WEAR_DICT_ARR: u64 = 0x2021_8000;

const SGM: u64 = 0x2100_0000;
const SAREA: u64 = 0x2100_1000;
const SSAVE: u64 = 0x2100_2000;
const SINV: u64 = 0x2100_3000;
const SSTORAGE: u64 = 0x2100_4000;
const SEQUIP: u64 = 0x2100_5000;
const SPLAYER: u64 = 0x2100_6000;
const SDIFF: u64 = 0x2100_7000;
const SLOG: u64 = 0x2100_8000;
const SGM_STATICS: u64 = 0x2110_0000;
const SAREA_STATICS: u64 = 0x2110_1000;
const SSAVE_STATICS: u64 = 0x2110_2000;
const SINV_STATICS: u64 = 0x2110_3000;
const SSTORAGE_STATICS: u64 = 0x2110_4000;
const SEQUIP_STATICS: u64 = 0x2110_5000;
const SPLAYER_STATICS: u64 = 0x2110_6000;
const SDIFF_STATICS: u64 = 0x2110_7000;
const SLOG_STATICS: u64 = 0x2110_8000;

fn put_u64(mem: &FakeMemory, addr: u64, v: u64) {
    mem.write(addr, &v.to_le_bytes());
}
fn put_u32(mem: &FakeMemory, addr: u64, v: u32) {
    mem.write(addr, &v.to_le_bytes());
}
fn put_i32(mem: &FakeMemory, addr: u64, v: i32) {
    mem.write(addr, &v.to_le_bytes());
}
fn put_f32(mem: &FakeMemory, addr: u64, v: f32) {
    mem.write(addr, &v.to_bits().to_le_bytes());
}

fn expect(name: &str, token: u32) -> ClassExpect {
    ClassExpect {
        name: name.to_owned(),
        namespace: String::new(),
        token,
    }
}

struct Fixture {
    mem: FakeMemory,
    layout: FarmLayout,
    caches: FarmCaches,
    gm_obj: u64,
    area_obj: u64,
    save_obj: u64,
    inv_obj: u64,
    player_obj: u64,
    equip_obj: u64,
    cfg_obj: u64,
    map1: u64,
    map2: u64,
    map3: u64,
}

type ClassDef = (u64, &'static str, u32, u32, u64, Vec<(&'static str, i32)>);

impl Fixture {
    fn new() -> Self {
        let mem = FakeMemory::default();
        mem.map(0x3000_0000, vec![0u8; 0x200_0000]);
        mem.map(0x2110_0000, vec![0u8; 0x10000]);
        mem.map(SGM, vec![0u8; 0x9000]);
        for (addr, name, token, size, parent, fields) in Self::class_defs() {
            build_class(
                &mem,
                addr,
                &ClassSpec {
                    name,
                    namespace: "",
                    token,
                    instance_size: size,
                    parent,
                    element_class: 0,
                    element_size: 0,
                    static_fields: 0,
                    fields: &fields,
                },
            );
        }
        build_class(
            &mem,
            UOBJ_CLASS,
            &ClassSpec {
                name: "Object",
                namespace: "UnityEngine",
                token: 0x200,
                instance_size: 32,
                parent: 0,
                element_class: 0,
                element_size: 0,
                static_fields: 0,
                fields: &[("m_CachedPtr", 16)],
            },
        );

        // 单例绑定（静态区首槽存实例指针）
        let singletons = [
            (SGM, SGM_STATICS, GM_CLASS),
            (SAREA, SAREA_STATICS, AREA_CLASS),
            (SSAVE, SSAVE_STATICS, SAVE_CLASS),
            (SINV, SINV_STATICS, INV_CLASS),
            (SSTORAGE, SSTORAGE_STATICS, STORAGE_CLASS),
            (SEQUIP, SEQUIP_STATICS, EQUIP_CLASS),
            (SPLAYER, SPLAYER_STATICS, PLAYER_CLASS),
        ];
        let mut objs = Vec::new();
        let o = offsets();
        for (slot, statics, cls) in singletons {
            put_u64(&mem, slot, cls);
            mem.write(cls + o.class_static_fields, &statics.to_le_bytes());
            let inst_size = 0x200;
            let inst = Self::raw_obj(
                &mem,
                0x3100_0000 + (objs.len() as u64 * 0x1000),
                cls,
                inst_size,
            );
            put_u64(&mem, statics, inst);
            objs.push(inst);
        }
        // 当前难度静态类与日志持有类
        put_u64(&mem, SDIFF, DIFF_CLASS);
        mem.write(
            DIFF_CLASS + o.class_static_fields,
            &SDIFF_STATICS.to_le_bytes(),
        );
        put_i32(&mem, SDIFF_STATICS, 0); // Normal

        let mut f = Self {
            mem,
            layout: Self::test_layout(),
            caches: FarmCaches::default(),
            gm_obj: objs[0],
            area_obj: objs[1],
            save_obj: objs[2],
            inv_obj: objs[3],
            player_obj: objs[6],
            equip_obj: objs[5],
            cfg_obj: 0,
            map1: 0,
            map2: 0,
            map3: 0,
        };
        // storage_obj 单独取（objs[4]）
        // 字典运行时类（Dictionary 对象、Entry 结构体与 Entry[] 数组类）
        for dcls in [DICT_CLASS, WEAR_DICT_CLASS] {
            build_class(
                &f.mem,
                dcls,
                &ClassSpec {
                    name: "Dictionary",
                    namespace: "System.Collections.Generic",
                    token: 0x300,
                    instance_size: 64,
                    parent: 0,
                    element_class: 0,
                    element_size: 0,
                    static_fields: 0,
                    fields: &[("_entries", 16), ("_count", 24)],
                },
            );
        }
        build_class(
            &f.mem,
            DICT_ENTRY,
            &ClassSpec {
                name: "Entry",
                namespace: "",
                token: 0x301,
                instance_size: 40,
                parent: 0,
                element_class: 0,
                element_size: 0,
                static_fields: 0,
                fields: &[("next", 20), ("key", 24), ("value", 32)],
            },
        );
        for acls in [DICT_ARR, WEAR_DICT_ARR] {
            build_class(
                &f.mem,
                acls,
                &ClassSpec {
                    name: "Entry[]",
                    namespace: "",
                    token: 0x302,
                    instance_size: 32,
                    parent: 0,
                    element_class: DICT_ENTRY,
                    element_size: 24,
                    static_fields: 0,
                    fields: &[],
                },
            );
        }
        f.mem.map(0x4000_0000, vec![0u8; 0x400_0000]);
        f.populate_world();
        f
    }

    fn raw_obj(mem: &FakeMemory, addr: u64, cls: u64, size: u64) -> u64 {
        mem.write(addr, &cls.to_le_bytes());
        let _ = size;
        addr
    }

    fn str_at(&self, addr: u64, text: &str) -> u64 {
        let wide: Vec<u16> = text.encode_utf16().collect();
        put_u32(&self.mem, addr + 0x10, wide.len() as u32);
        let mut bytes = Vec::with_capacity(wide.len() * 2);
        for w in wide {
            bytes.extend_from_slice(&w.to_le_bytes());
        }
        self.mem.write(addr + 0x14, &bytes);
        addr
    }

    fn ref_arr_at(&self, addr: u64, items: &[u64]) -> u64 {
        put_u64(&self.mem, addr + 0x18, items.len() as u64);
        let mut bytes = Vec::with_capacity(items.len() * 8);
        for p in items {
            bytes.extend_from_slice(&p.to_le_bytes());
        }
        self.mem.write(addr + 0x20, &bytes);
        addr
    }

    fn value_arr_at(&self, addr: u64, acls: u64, stride: u64, chunks: &[Vec<u8>]) -> u64 {
        put_u64(&self.mem, addr, acls);
        put_u64(&self.mem, addr + 0x18, chunks.len() as u64);
        let mut raw = vec![0u8; stride as usize * chunks.len()];
        for (i, c) in chunks.iter().enumerate() {
            raw[i * stride as usize..(i + 1) * stride as usize].copy_from_slice(c);
        }
        self.mem.write(addr + 0x20, &raw);
        addr
    }

    fn native_sso_at(&self, addr: u64, name: &str, off: u64) -> u64 {
        let mut buf = [0u8; 32];
        buf[..name.len()].copy_from_slice(name.as_bytes());
        buf[name.len()] = 0;
        buf[31] = (31 - name.len()) as u8;
        self.mem.write(addr + off, &buf);
        addr
    }

    fn build_dict_at(
        &self,
        addr: u64,
        dcls: u64,
        acls: u64,
        stride: u64,
        rows: &[Vec<u8>],
        backing_arr_at: u64,
    ) -> u64 {
        let arr = self.value_arr_at(backing_arr_at, acls, stride, rows);
        put_u64(&self.mem, addr, dcls);
        put_u64(&self.mem, addr + 16, arr);
        put_i32(&self.mem, addr + 24, rows.len() as i32);
        addr
    }

    fn populate_world(&mut self) {
        // 物品定义（材料、装备、派生盲盒、仆从部位装备）
        let mat_item = 0x4000_0000;
        let eq_item = 0x4000_1000;
        let sub_item = 0x4000_2000;
        let wear_minion_item = 0x4000_3000;
        let mk_item = |at: u64, cls: u64, t: i32, r: i32, es: i32| {
            put_u64(&self.mem, at, cls);
            put_u64(&self.mem, at + 16, at + 0x800); // m_CachedPtr 非空
            put_i32(&self.mem, at + 32, t);
            put_i32(&self.mem, at + 36, r);
            put_i32(&self.mem, at + 40, es);
        };
        mk_item(mat_item, ITEM_CLASS, 1, 0, 0);
        mk_item(eq_item, ITEM_CLASS, 3, 3, 1);
        mk_item(sub_item, SUB_ITEM_CLASS, 4, 2, 7);
        mk_item(wear_minion_item, ITEM_CLASS, 3, 2, 12);

        // SaveSystem 物品字典：asset -> ItemData*（stride 24: next@4, key@8, value@16）
        let s1 = self.str_at(0x4100_0000, "MatA");
        let s2 = self.str_at(0x4100_1000, "SwordA");
        let s3 = self.str_at(0x4100_2000, "BoxA");
        let s4 = self.str_at(0x4100_3000, "MinionArmor");
        let mk_ref_dict_row = |key: u64, val: u64, next: i32| -> Vec<u8> {
            let mut c = vec![0u8; 24];
            c[4..8].copy_from_slice(&next.to_le_bytes());
            c[8..16].copy_from_slice(&key.to_le_bytes());
            c[16..24].copy_from_slice(&val.to_le_bytes());
            c
        };
        let save_dict = self.build_dict_at(
            0x4110_0000,
            DICT_CLASS,
            DICT_ARR,
            24,
            &[
                mk_ref_dict_row(s1, mat_item, 0),
                mk_ref_dict_row(s2, eq_item, 1),
                mk_ref_dict_row(s3, sub_item, 2),
                mk_ref_dict_row(s4, wear_minion_item, 3),
            ],
            0x4120_0000,
        );
        put_u64(&self.mem, self.save_obj + 24, save_dict);
        put_i32(&self.mem, self.save_obj + 16, 0); // CharacterMode Local? 用 Online=1 测试
        put_i32(&self.mem, self.save_obj + 16, 1);

        // 背包材料字典：stride 24: next@4, key(ItemData*)@8, value(i32)@16
        let mk_mat_row = |key: u64, val: i32, next: i32| -> Vec<u8> {
            let mut c = vec![0u8; 24];
            c[4..8].copy_from_slice(&next.to_le_bytes());
            c[8..16].copy_from_slice(&key.to_le_bytes());
            c[16..20].copy_from_slice(&val.to_le_bytes());
            c
        };
        let inv_mat_dict = self.build_dict_at(
            0x4130_0000,
            DICT_CLASS,
            DICT_ARR,
            24,
            &[
                mk_mat_row(mat_item, 15, 0),
                mk_mat_row(mat_item, 999, -3), // 已删除 free-list 节点必须过滤
            ],
            0x4140_0000,
        );
        put_u64(&self.mem, self.inv_obj + 24, inv_mat_dict);

        // InventorySlot: Item@16, Count@24
        let mk_slot = |at: u64, item: u64, cnt: i32| -> u64 {
            put_u64(&self.mem, at, SLOT_CLASS);
            put_u64(&self.mem, at + 16, item);
            put_i32(&self.mem, at + 24, cnt);
            at
        };
        let sl1 = mk_slot(0x4150_0000, eq_item, 3);
        let sl2 = mk_slot(0x4150_1000, mat_item, 7); // 材料同时在格子 -> 提示且不计入 observed 材料
        let sl3 = mk_slot(0x4150_2000, eq_item, 2);
        let st1 = mk_slot(0x4150_3000, sub_item, 4); // 派生类 ItemData（RandomEquipment）沿父链通过
        let inv_slots = self.ref_arr_at(0x4160_0000, &[sl1, sl2, sl3, 0]);
        let st_slots = self.ref_arr_at(0x4160_1000, &[st1]);
        put_u64(&self.mem, self.inv_obj + 16, inv_slots);
        put_u64(&self.mem, 0x3100_0000 + 4 * 0x1000 + 16, st_slots); // storage singleton + 16

        // 穿戴字典（Int32 键在 rel 8, 指针值在 rel 16）
        let mk_wear_row = |slot: i32, val: u64, next: i32| -> Vec<u8> {
            let mut c = vec![0u8; 24];
            c[4..8].copy_from_slice(&next.to_le_bytes());
            c[8..12].copy_from_slice(&slot.to_le_bytes());
            c[16..24].copy_from_slice(&val.to_le_bytes());
            c
        };
        let wear_items_dict = self.build_dict_at(
            0x4170_0000,
            WEAR_DICT_CLASS,
            WEAR_DICT_ARR,
            24,
            &[
                mk_wear_row(12, wear_minion_item, 0), // EquipSlotId.Minion = 12
                mk_wear_row(1, eq_item, 1),           // 无配对 uid
            ],
            0x4171_0000,
        );
        let uid_s = self.str_at(0x4172_0000, "uid-minion-1");
        let wear_uids_dict = self.build_dict_at(
            0x4173_0000,
            WEAR_DICT_CLASS,
            WEAR_DICT_ARR,
            24,
            &[mk_wear_row(12, uid_s, 0)],
            0x4174_0000,
        );
        put_u64(&self.mem, self.equip_obj + 16, wear_items_dict);
        put_u64(&self.mem, self.equip_obj + 24, wear_uids_dict);

        // GameConfig 与难度档位
        let cfg = 0x4200_0000;
        put_u64(&self.mem, cfg, CFG_CLASS);
        put_u64(&self.mem, cfg + 16, cfg + 0x800);
        let mobs = [2i32, 35, 900, 20000, 50000];
        for (i, m) in mobs.iter().enumerate() {
            put_i32(&self.mem, cfg + 32 + (i as u64) * 4, *m);
        }
        put_i32(&self.mem, cfg + 52, 50); // max_level
        put_f32(&self.mem, cfg + 56, 1.0);
        put_f32(&self.mem, cfg + 60, 0.1);
        put_i32(&self.mem, cfg + 64, 10);
        self.mem.write(cfg + 68, &[0]); // IsDemo
        put_i32(&self.mem, cfg + 80, 1); // MinMythicDifficulty = Nightmare(1)
        let tier0 = 0x4200_1000;
        let tier1 = 0x4200_2000;
        for (t, diff, exp) in [(tier0, 0i32, 1.0f32), (tier1, 1i32, 2.5f32)] {
            put_u64(&self.mem, t, TIER_CLASS);
            put_i32(&self.mem, t + 16, diff);
            put_f32(&self.mem, t + 20, exp);
            put_f32(&self.mem, t + 24, 0.05);
            put_f32(&self.mem, t + 28, 0.1);
        }
        let tiers_arr = self.ref_arr_at(0x4200_3000, &[tier0, tier1]);
        put_u64(&self.mem, cfg + 72, tiers_arr);
        put_u64(&self.mem, self.gm_obj + 32, cfg);
        self.cfg_obj = cfg;

        // 地图（原生名称在 SSO 偏移 0x38）
        let mk_map = |at: u64,
                      native_at: u64,
                      name: &str,
                      prereq: u64,
                      mtype: i32,
                      min_l: i32,
                      max_l: i32,
                      max_enc: i32,
                      mexp: f32| {
            put_u64(&self.mem, at, MAP_CLASS);
            self.native_sso_at(native_at, name, 0x38);
            put_u64(&self.mem, at + 16, native_at); // m_CachedPtr
            put_u64(&self.mem, at + 24, prereq);
            put_i32(&self.mem, at + 32, mtype);
            put_i32(&self.mem, at + 36, min_l);
            put_i32(&self.mem, at + 40, max_l);
            self.mem.write(at + 44, &[0]); // IsLockedInDemo
            self.mem.write(at + 45, &[0]); // IsUnavailable
            put_i32(&self.mem, at + 56, max_enc);
            put_f32(&self.mem, at + 60, mexp);
            put_f32(&self.mem, at + 64, 0.0);
        };

        // EncounterData / EnemySpawnEntry（Cave1 非计划模板经验）
        let enc = 0x4210_0000;
        put_u64(&self.mem, enc, ENC_CLASS);
        put_f32(&self.mem, enc + 24, 1.0);
        let sp1 = 0x4210_1000;
        let sp2 = 0x4210_2000;
        for (sp, cnt, xp) in [(sp1, 3i32, 50i64), (sp2, 2i32, 25i64)] {
            put_u64(&self.mem, sp, SPAWN_CLASS);
            put_i32(&self.mem, sp + 24, cnt);
            self.mem.write(sp + 32, &xp.to_le_bytes());
        }
        let sp_arr = self.ref_arr_at(0x4210_3000, &[sp1, sp2]);
        put_u64(&self.mem, enc + 16, sp_arr);
        let pool_arr = self.ref_arr_at(0x4210_4000, &[enc]);

        let boss_enc = 0x4210_5000;
        put_u64(&self.mem, boss_enc, ENC_CLASS);
        put_f32(&self.mem, boss_enc + 24, 1.0);
        let bsp = 0x4210_6000;
        put_u64(&self.mem, bsp, SPAWN_CLASS);
        put_i32(&self.mem, bsp + 24, 2);
        self.mem.write(bsp + 32, &200i64.to_le_bytes());
        let bsp_arr = self.ref_arr_at(0x4210_7000, &[bsp]);
        put_u64(&self.mem, boss_enc + 16, bsp_arr);

        let map1 = 0x4220_0000;
        let map2 = 0x4221_0000;
        let map3 = 0x4222_0000;
        mk_map(map1, 0x4228_0000, "Cave1", 0, 0, 5, 9, 10, 0.0);
        mk_map(map2, 0x4228_1000, "Cave2", map1, 0, 10, 14, 5, 0.0);
        mk_map(map3, 0x4228_2000, "MythA", 0, 1, 20, 30, 8, 0.1);
        put_u64(&self.mem, map1 + 72, pool_arr);
        put_u64(&self.mem, map1 + 80, boss_enc);

        // 入场材料需求：req1 Normal 掩码要求 mat_item 20 个；req2 Nightmare 掩码要求 999；req3 null Item 跳过
        let mk_req = |at: u64, item: u64, amt: i32, mask: i32| {
            put_u64(&self.mem, at, REQ_CLASS);
            put_u64(&self.mem, at + 16, item);
            put_i32(&self.mem, at + 24, amt);
            put_i32(&self.mem, at + 32, mask);
        };
        let req1 = 0x4230_0000;
        let req2 = 0x4230_1000;
        let req3 = 0x4230_2000;
        mk_req(req1, mat_item, 20, 1); // Normal mask bit = 1
        mk_req(req2, mat_item, 999, 2); // Nightmare bit = 2
        mk_req(req3, 0, 1, 1);
        let req_arr2 = self.ref_arr_at(0x4231_0000, &[req1, req2, req3]);
        put_u64(&self.mem, map2 + 48, req_arr2);

        let maps_arr = self.ref_arr_at(0x4232_0000, &[map1, map2, map3]);
        put_u64(&self.mem, self.area_obj + 24, maps_arr);
        self.map1 = map1;
        self.map2 = map2;
        self.map3 = map3;

        // GM ActiveMap -> Cave1；RunPlan mapId=Cave1, 1 波 (5 怪 * 200 xp), 金币 300, 药水 2
        put_u64(&self.mem, self.gm_obj + 40, map1);
        let rp = 0x4240_0000;
        put_u64(&self.mem, rp, RP_CLASS);
        let rp_map_str = self.str_at(0x4240_1000, "Cave1");
        put_u64(&self.mem, rp + 16, rp_map_str);
        let rw = 0x4240_2000;
        put_u64(&self.mem, rw, RW_CLASS);
        let pe = 0x4240_3000;
        put_u64(&self.mem, pe, PE_CLASS);
        put_i32(&self.mem, pe + 24, 5);
        self.mem.write(pe + 32, &200i64.to_le_bytes());
        let pe_arr = self.ref_arr_at(0x4240_4000, &[pe]);
        put_u64(&self.mem, rw + 16, pe_arr);
        let wl = 0x4240_5000;
        put_u64(&self.mem, wl, WL_CLASS);
        put_i32(&self.mem, wl + 16, 300);
        put_i32(&self.mem, wl + 20, 2);
        put_u64(&self.mem, rw + 24, wl);
        let waves_arr = self.ref_arr_at(0x4240_6000, &[rw]);
        put_u64(&self.mem, rp + 24, waves_arr);
        put_u64(&self.mem, self.gm_obj + 48, rp);

        // 完成集合（HashSet<string> 用 _slots 旧布局测试）
        let completed_hs = self.build_hashset_slots(&[
            (1, "Cave1"),
            (2, "Cave1::ds::Nightmare"),
            (3, "MythA::ms::0"),
            (0, ""), // hashCode < 0 空槽位
        ]);
        put_u64(&self.mem, SSAVE_STATICS + 16, completed_hs);
        // completed_set 在静态区偏移 16

        // PlayerData 加密等级与经验
        let (h, hid) = obscured::encrypt_int(12, 0x1122_3344);
        let lv_raw = self.player_obj + 32;
        put_u32(&self.mem, lv_raw, h);
        put_u32(&self.mem, lv_raw + 4, hid);
        put_u32(&self.mem, lv_raw + 8, 0x1122_3344);
        let (lh, lhid) = obscured::encrypt_long(1234, 0x1122_3344_5566_7788);
        let xp_raw = self.player_obj + 48;
        put_u32(&self.mem, xp_raw, lh);
        self.mem.write(xp_raw + 8, &lhid.to_le_bytes());
        self.mem
            .write(xp_raw + 16, &0x1122_3344_5566_7788u64.to_le_bytes());

        // 日志缓冲区：4 条（获得、处置、丢失、其它进度各 1）
        put_u64(&self.mem, SLOG, LOG_HOLDER_CLASS);
        self.mem.write(
            LOG_HOLDER_CLASS + offsets().class_static_fields,
            &SLOG_STATICS.to_le_bytes(),
        );
        let list_obj = 0x4250_0000;
        put_u64(&self.mem, list_obj, LIST_CLASS);
        put_i32(&self.mem, list_obj + 16, 4);
        let log_ptrs = [
            self.mk_log_entry(0x4250_1000, 1),
            self.mk_log_entry(0x4250_2000, 2),
            self.mk_log_entry(0x4250_3000, 5),
            self.mk_log_entry(0x4250_4000, 3),
        ];
        let log_arr = self.ref_arr_at(0x4250_5000, &log_ptrs);
        put_u64(&self.mem, list_obj + 24, log_arr);
        put_u64(&self.mem, SLOG_STATICS, list_obj);

        self.layout.area_maps = 24; // 与 populate 对齐
        self.layout.save_items_dict = 24;
    }

    fn mk_log_entry(&self, at: u64, cat: i32) -> u64 {
        put_u64(&self.mem, at, LOG_ENTRY_CLASS);
        put_u64(&self.mem, at + 16, 0x10); // 故意放非法文本指针：读取正文会报错，证明从未读文本
        put_i32(&self.mem, at + 40, cat);
        at
    }

    fn build_hashset_slots(&self, items: &[(i32, &str)]) -> u64 {
        build_class(
            &self.mem,
            HS_CLASS,
            &ClassSpec {
                name: "HashSet`1",
                namespace: "System.Collections.Generic",
                token: 0x30,
                instance_size: 64,
                parent: 0,
                element_class: 0,
                element_size: 0,
                static_fields: 0,
                fields: &[("_slots", 16), ("_lastIndex", 24)],
            },
        );
        build_class(
            &self.mem,
            HS_SLOT_ENTRY,
            &ClassSpec {
                name: "Slot",
                namespace: "",
                token: 0x31,
                instance_size: 16 + 16,
                parent: 0,
                element_class: 0,
                element_size: 0,
                static_fields: 0,
                fields: &[("hashCode", 16), ("value", 24)],
            },
        );
        build_class(
            &self.mem,
            HS_SLOT_ARR,
            &ClassSpec {
                name: "Slot[]",
                namespace: "",
                token: 0x32,
                instance_size: 32,
                parent: 0,
                element_class: HS_SLOT_ENTRY,
                element_size: 16,
                static_fields: 0,
                fields: &[],
            },
        );
        let mut base = 0x4300_0000;
        let mut chunks = Vec::new();
        for (hash, text) in items {
            let ptr = if text.is_empty() {
                0
            } else {
                self.str_at(base, text);
                let p = base;
                base += 0x200;
                p
            };
            let mut c = vec![0u8; 16];
            c[0..4].copy_from_slice(&hash.to_le_bytes());
            c[8..16].copy_from_slice(&ptr.to_le_bytes());
            chunks.push(c);
        }
        let arr = self.value_arr_at(0x4310_0000, HS_SLOT_ARR, 16, &chunks);
        let hs = 0x4320_0000;
        put_u64(&self.mem, hs, HS_CLASS);
        put_u64(&self.mem, hs + 16, arr);
        put_i32(&self.mem, hs + 24, chunks.len() as i32);
        hs
    }

    fn class_defs() -> Vec<ClassDef> {
        vec![
            (
                GM_CLASS,
                "GameManager",
                0x100,
                0x200,
                0,
                vec![("Config", 32), ("ActiveMap", 40), ("RunPlan", 48)],
            ),
            (
                AREA_CLASS,
                "GameAreaManager",
                0x101,
                0x200,
                0,
                vec![("Area", 16), ("Maps", 24)],
            ),
            (
                SAVE_CLASS,
                "SaveSystem",
                0x102,
                0x200,
                0,
                vec![("Mode", 16), ("ItemsDict", 24)],
            ),
            (
                INV_CLASS,
                "Inventory",
                0x103,
                0x200,
                0,
                vec![("Slots", 16), ("MatDict", 24)],
            ),
            (
                STORAGE_CLASS,
                "Storage",
                0x104,
                0x200,
                0,
                vec![("Slots", 16)],
            ),
            (
                EQUIP_CLASS,
                "EquipmentManager",
                0x105,
                0x200,
                0,
                vec![("WearItems", 16), ("WearUids", 24)],
            ),
            (
                PLAYER_CLASS,
                "PlayerData",
                0x106,
                0x200,
                0,
                vec![("Level", 32), ("CurrentXP", 48)],
            ),
            (DIFF_CLASS, "DiffHolder", 0x107, 0x40, 0, vec![]),
            (
                CFG_CLASS,
                "GameConfig",
                0x201,
                0x180,
                UOBJ_CLASS,
                vec![
                    ("MobsToLevelAtLevel1", 32),
                    ("MobsToLevelAtLevel5", 36),
                    ("MobsToLevelAtLevel15", 40),
                    ("MobsToLevelAtLevel50", 44),
                    ("MobsToLevelAtMaxLevel", 48),
                    ("MaxPlayerLevel", 52),
                    ("XpPerBaseHealth", 56),
                    ("XpPerLevelScale", 60),
                    ("XpZeroUnderLevel", 64),
                    ("IsDemo", 68),
                    ("DifficultyTiers", 72),
                    ("MinMythicDifficulty", 80),
                    ("m_CachedPtr", 16),
                ],
            ),
            (
                TIER_CLASS,
                "DifficultyTierConfig",
                0x202,
                64,
                0,
                vec![
                    ("Difficulty", 16),
                    ("ExpMultiplier", 20),
                    ("GoldBonusPerMapLevel", 24),
                    ("LootBonusPerMapLevel", 28),
                ],
            ),
            (
                MAP_CLASS,
                "MapData",
                0x203,
                0x200,
                UOBJ_CLASS,
                vec![
                    ("m_CachedPtr", 16),
                    ("Prerequisite", 24),
                    ("MapType", 32),
                    ("EnemyMinLevel", 36),
                    ("EnemyMaxLevel", 40),
                    ("IsLockedInDemo", 44),
                    ("IsUnavailable", 45),
                    ("EntryRequirements", 48),
                    ("MaxEncounters", 56),
                    ("MythicExpBonusPerTier", 60),
                    ("MythicGoldBonusPerTier", 64),
                    ("NormalEncounterPool", 72),
                    ("BossEncounter", 80),
                ],
            ),
            (
                ITEM_CLASS,
                "ItemData",
                0x204,
                0x180,
                UOBJ_CLASS,
                vec![
                    ("m_CachedPtr", 16),
                    ("Type", 32),
                    ("Rarity", 36),
                    ("EquipSlot", 40),
                ],
            ),
            (
                SUB_ITEM_CLASS,
                "RandomEquipment",
                0x20F,
                0x200,
                ITEM_CLASS,
                vec![],
            ),
            (
                SLOT_CLASS,
                "InventorySlot",
                0x205,
                48,
                0,
                vec![("Item", 16), ("Count", 24)],
            ),
            (
                MATREQ_CLASS,
                "MaterialRequirement",
                0x206,
                32,
                0,
                vec![("Item", 16), ("Amount", 24)],
            ),
            (
                REQ_CLASS,
                "MapEntryRequirement",
                0x20E,
                48,
                MATREQ_CLASS,
                vec![("Difficulties", 32)],
            ),
            (
                ENC_CLASS,
                "EncounterData",
                0x207,
                40,
                0,
                vec![("Enemies", 16), ("Weight", 24)],
            ),
            (
                SPAWN_CLASS,
                "EnemySpawnEntry",
                0x208,
                64,
                0,
                vec![("Count", 24), ("PlannedXP", 32)],
            ),
            (
                RP_CLASS,
                "RunPlan",
                0x209,
                64,
                0,
                vec![("mapId", 16), ("waves", 24)],
            ),
            (
                RW_CLASS,
                "RunWave",
                0x20A,
                64,
                0,
                vec![("enemies", 16), ("loot", 24)],
            ),
            (
                WL_CLASS,
                "WaveLoot",
                0x20B,
                48,
                0,
                vec![("gold", 16), ("potionCharges", 20)],
            ),
            (
                PE_CLASS,
                "PlanEnemy",
                0x20C,
                64,
                0,
                vec![("count", 24), ("xp", 32)],
            ),
            (
                LOG_ENTRY_CLASS,
                "LogEntry",
                0x210,
                64,
                0,
                vec![("Category", 40)],
            ),
            (LOG_HOLDER_CLASS, "LogHolder", 0x211, 0x40, 0, vec![]),
            (
                LIST_CLASS,
                "List`1",
                0x212,
                32,
                0,
                vec![("_size", 16), ("_items", 24)],
            ),
        ]
    }

    fn test_layout() -> FarmLayout {
        let singleton = |slot: u64, name: &str, token: u32| SingletonSpec {
            slots: vec![slot],
            class: expect(name, token),
            static_field_offset: 0,
        };
        let check = |expect_name: &str, token: u32, fields: &[(&str, u64)], sub: bool| ClassCheck {
            expect: expect(expect_name, token),
            allow_subclass: sub,
            fields: fields.iter().map(|(n, o)| ((*n).to_owned(), *o)).collect(),
        };
        let map_fields: Vec<(&str, u64)> = vec![
            ("Prerequisite", 24),
            ("MapType", 32),
            ("EnemyMinLevel", 36),
            ("EnemyMaxLevel", 40),
            ("IsLockedInDemo", 44),
            ("IsUnavailable", 45),
            ("EntryRequirements", 48),
            ("MaxEncounters", 56),
            ("MythicExpBonusPerTier", 60),
            ("MythicGoldBonusPerTier", 64),
            ("NormalEncounterPool", 72),
            ("BossEncounter", 80),
            ("m_CachedPtr", 16),
        ];
        let world_diff = vec![
            ("Normal".to_owned(), 0),
            ("Nightmare".to_owned(), 1),
            ("Inferno1".to_owned(), 2),
        ];
        FarmLayout {
            gm_index: 1,
            area_index: 2,
            save_index: 3,
            inv_index: 4,
            storage_index: 5,
            equip_index: 6,
            player_index: 7,
            diff_static_index: 8,
            log_holder_index: Some(9),
            gm: singleton(SGM, "GameManager", 0x100),
            area: singleton(SAREA, "GameAreaManager", 0x101),
            save: singleton(SSAVE, "SaveSystem", 0x102),
            inv: singleton(SINV, "Inventory", 0x103),
            storage: singleton(SSTORAGE, "Storage", 0x104),
            equip: singleton(SEQUIP, "EquipmentManager", 0x105),
            player: singleton(SPLAYER, "PlayerData", 0x106),
            checks: SingletonChecks {
                gm: check(
                    "GameManager",
                    0x100,
                    &[("Config", 32), ("ActiveMap", 40), ("RunPlan", 48)],
                    false,
                ),
                area: check(
                    "GameAreaManager",
                    0x101,
                    &[("Area", 16), ("Maps", 24)],
                    false,
                ),
                save: check(
                    "SaveSystem",
                    0x102,
                    &[("Mode", 16), ("ItemsDict", 24)],
                    false,
                ),
                inv: check("Inventory", 0x103, &[("Slots", 16), ("MatDict", 24)], false),
                storage: check("Storage", 0x104, &[("Slots", 16)], false),
                equip: check(
                    "EquipmentManager",
                    0x105,
                    &[("WearItems", 16), ("WearUids", 24)],
                    false,
                ),
                player: check(
                    "PlayerData",
                    0x106,
                    &[("Level", 32), ("CurrentXP", 48)],
                    false,
                ),
            },
            gm_config: 32,
            gm_active_map: 40,
            gm_plan: Some(48),
            area_area: FieldLoc {
                offset: 16,
                size: 4,
            },
            area_constants: vec![("Combat".to_owned(), 0), ("Town".to_owned(), 1)],
            area_maps: 24,
            save_mode: FieldLoc {
                offset: 16,
                size: 4,
            },
            save_mode_constants: vec![("Local".to_owned(), 0), ("Online".to_owned(), 1)],
            save_items_dict: 24,
            completed_set: 16,
            diff_sep: "::ds::".to_owned(),
            mythic_sep: Some("::ms::".to_owned()),
            normal_diff_name: "Normal".to_owned(),
            world_diff_constants: world_diff,
            mask_constants: vec![("Normal".to_owned(), 1), ("Nightmare".to_owned(), 2)],
            diff_static: StaticClassSpec {
                slots: vec![SDIFF],
                class: expect("DiffHolder", 0x107),
                field_offset: 0,
            },
            inv_slots: 16,
            inv_mat_dict: 24,
            storage_slots: 16,
            wear_items_dict: 16,
            wear_uids_dict: 24,
            minion_slot_id: Some(12),
            minion_equip_slot_type: Some(12),
            level_obs: ObscuredSpec {
                field_offset: 32,
                rel_hash: 0,
                rel_hidden: 4,
                rel_key: 8,
                size: 16,
            },
            xp_obs: ObscuredSpec {
                field_offset: 48,
                rel_hash: 0,
                rel_hidden: 8,
                rel_key: 16,
                size: 32,
            },
            config: ConfigLayout {
                mobs_l1: 32,
                mobs_l5: 36,
                mobs_l15: 40,
                mobs_l50: 44,
                mobs_max: 48,
                max_player_level: 52,
                xp_per_base_health: 56,
                xp_per_level_scale: 60,
                xp_zero_under_level: 64,
                is_demo: 68,
                difficulty_tiers: 72,
                min_mythic_difficulty: 80,
                check: check(
                    "GameConfig",
                    0x201,
                    &[
                        ("MobsToLevelAtLevel1", 32),
                        ("MobsToLevelAtLevel5", 36),
                        ("MobsToLevelAtLevel15", 40),
                        ("MobsToLevelAtLevel50", 44),
                        ("MobsToLevelAtMaxLevel", 48),
                        ("MaxPlayerLevel", 52),
                        ("XpPerBaseHealth", 56),
                        ("XpPerLevelScale", 60),
                        ("XpZeroUnderLevel", 64),
                        ("IsDemo", 68),
                        ("DifficultyTiers", 72),
                        ("MinMythicDifficulty", 80),
                    ],
                    false,
                ),
            },
            tier: TierLayout {
                difficulty: 16,
                exp_mult: 20,
                gold_bonus: 24,
                loot_bonus: 28,
                check: check(
                    "DifficultyTierConfig",
                    0x202,
                    &[
                        ("Difficulty", 16),
                        ("ExpMultiplier", 20),
                        ("GoldBonusPerMapLevel", 24),
                        ("LootBonusPerMapLevel", 28),
                    ],
                    false,
                ),
            },
            map: MapSpecLayout {
                prerequisite: 24,
                map_type: FieldLoc {
                    offset: 32,
                    size: 4,
                },
                map_type_constants: vec![
                    ("Normal".to_owned(), 0),
                    ("Mythic".to_owned(), 1),
                    ("Training".to_owned(), 2),
                    ("Treasure".to_owned(), 3),
                    ("WorldBoss".to_owned(), 4),
                    ("Heroic".to_owned(), 5),
                ],
                enemy_min_level: 36,
                enemy_max_level: 40,
                is_locked_in_demo: 44,
                is_unavailable: 45,
                entry_requirements: 48,
                max_encounters: 56,
                mythic_exp_bonus: 60,
                normal_pool: Some(72),
                boss_encounter: Some(80),
                check: check("MapData", 0x203, &map_fields, false),
            },
            item: ItemSpecLayout {
                item_type: FieldLoc {
                    offset: 32,
                    size: 4,
                },
                rarity: FieldLoc {
                    offset: 36,
                    size: 4,
                },
                equip_slot: Some(FieldLoc {
                    offset: 40,
                    size: 4,
                }),
                material_value: 1,
                check: check(
                    "ItemData",
                    0x204,
                    &[
                        ("Type", 32),
                        ("Rarity", 36),
                        ("EquipSlot", 40),
                        ("m_CachedPtr", 16),
                    ],
                    true,
                ),
            },
            slot: SlotSpecLayout {
                item: 16,
                count: 24,
                check: check("InventorySlot", 0x205, &[("Item", 16), ("Count", 24)], true),
            },
            req: ReqLayout {
                item: 16,
                amount: 24,
                difficulties: 32,
                check: check(
                    "MapEntryRequirement",
                    0x20E,
                    &[("Item", 16), ("Amount", 24), ("Difficulties", 32)],
                    true,
                ),
            },
            run: Some(RunLayouts {
                map_id: 16,
                waves: 24,
                check_plan: check("RunPlan", 0x209, &[("mapId", 16), ("waves", 24)], false),
                enemies: 16,
                loot: 24,
                check_wave: check("RunWave", 0x20A, &[("enemies", 16), ("loot", 24)], false),
                gold: 16,
                potion: 20,
                check_loot: check(
                    "WaveLoot",
                    0x20B,
                    &[("gold", 16), ("potionCharges", 20)],
                    false,
                ),
                enemy_count: 24,
                enemy_xp: 32,
                check_enemy: check("PlanEnemy", 0x20C, &[("count", 24), ("xp", 32)], false),
            }),
            encounters: Some(EncounterLayouts {
                enemies: 16,
                weight: 24,
                check_enc: check(
                    "EncounterData",
                    0x207,
                    &[("Enemies", 16), ("Weight", 24)],
                    false,
                ),
                count: 24,
                planned_xp: 32,
                check_spawn: check(
                    "EnemySpawnEntry",
                    0x208,
                    &[("Count", 24), ("PlannedXP", 32)],
                    false,
                ),
            }),
            log: Some(LogLayout {
                holder_index: 9,
                static_class: StaticClassSpec {
                    slots: vec![SLOG],
                    class: expect("LogHolder", 0x211),
                    field_offset: 0,
                },
                category_offset: 40,
                acquired_value: 1,
                disposed_value: 2,
                lost_value: 5,
                check_entry: check("LogEntry", 0x210, &[("Category", 40)], false),
            }),
            cached_ptr_offset: 16,
            mythic_value: 1,
        }
    }

    fn run(&self, status: &GameStatus) -> FarmSample {
        read_farm(&self.mem, &offsets(), status, &self.layout, &self.caches).unwrap()
    }
}

// ---- 测试 ----

#[test]
fn hashset_entries_new_layout_and_free_slots_filtered() {
    let mem = FakeMemory::default();
    mem.map(0x5000_0000, vec![0u8; 0x20_0000]);
    let put_u = |a: u64, v: u64| mem.write(a, &v.to_le_bytes());
    let put_i = |a: u64, v: i32| mem.write(a, &v.to_le_bytes());
    // 新布局 _entries + _count：Entry { hashCode@0, value@8, next@16 }（stride 24，entry instance_size 40，header 16）
    build_class(
        &mem,
        HS_ENTRY_CLASS,
        &ClassSpec {
            name: "Entry",
            namespace: "",
            token: 1,
            instance_size: 40,
            parent: 0,
            element_class: 0,
            element_size: 0,
            static_fields: 0,
            fields: &[("hashCode", 16), ("value", 24), ("next", 32)],
        },
    );
    build_class(
        &mem,
        HS_ENTRY_ARR,
        &ClassSpec {
            name: "Entry[]",
            namespace: "",
            token: 2,
            instance_size: 32,
            parent: 0,
            element_class: HS_ENTRY_CLASS,
            element_size: 24,
            static_fields: 0,
            fields: &[],
        },
    );
    build_class(
        &mem,
        HS_CLASS,
        &ClassSpec {
            name: "HashSet`1",
            namespace: "",
            token: 3,
            instance_size: 64,
            parent: 0,
            element_class: 0,
            element_size: 0,
            static_fields: 0,
            fields: &[("_entries", 16), ("_count", 24)],
        },
    );
    let mk_s = |at: u64, text: &str| -> u64 {
        let w: Vec<u16> = text.encode_utf16().collect();
        put_i(at + 0x10, w.len() as i32);
        let mut b = Vec::new();
        for c in w {
            b.extend_from_slice(&c.to_le_bytes());
        }
        mem.write(at + 0x14, &b);
        at
    };
    let s1 = mk_s(0x5001_0000, "A");
    let s2 = mk_s(0x5001_0100, "B");
    let row = |hc: i32, val: u64, next: i32| -> Vec<u8> {
        let mut c = vec![0u8; 24];
        c[0..4].copy_from_slice(&hc.to_le_bytes());
        c[8..16].copy_from_slice(&val.to_le_bytes());
        c[16..20].copy_from_slice(&next.to_le_bytes());
        c
    };
    let arr_at = 0x5002_0000;
    put_u(arr_at, HS_ENTRY_ARR);
    put_u(arr_at + 0x18, 3);
    let mut raw = Vec::new();
    for r in [row(1, s1, -1), row(2, s2, 5), row(3, s1, -7)] {
        raw.extend_from_slice(&r);
    }
    mem.write(arr_at + 0x20, &raw);
    let hs = 0x5003_0000;
    put_u(hs, HS_CLASS);
    put_u(hs + 16, arr_at);
    put_i(hs + 24, 3);
    let set = read_hashset_strings(&mem, &offsets(), hs).unwrap();
    assert_eq!(set.len(), 2);
    assert!(set.contains("A") && set.contains("B"));
}

#[test]
fn farm_sample_balances_wear_pairing_maps_and_log() {
    let f = Fixture::new();
    let status = GameStatus {
        area: Some("Combat".to_owned()),
        game_state: Some("Playing".to_owned()),
        map_loaded: Some(true),
        run_active: Some(true),
        completion_shown: Some(false),
        ..GameStatus::default()
    };
    let out = f.run(&status);
    assert!(out.layout_ok);
    assert_eq!(out.level, Some(12));
    assert_eq!(out.current_xp, Some(1234));
    assert_eq!(
        out.xp_to_next,
        Some(deskrawl_core::farm_stats::xp_to_next(
            &out.xp_config.unwrap(),
            12
        ))
    );
    assert_eq!(out.max_level, 50);
    assert_eq!(out.character_mode.as_deref(), Some("Online"));
    assert_eq!(out.difficulty_name.as_deref(), Some("Normal"));
    assert!((out.base_exp_multiplier - 1.0).abs() < 1e-6);
    assert_eq!(out.map_key.as_deref(), Some("Cave1"));

    // 当前局计划收益：5 * 200 = 1000 经验，金币 300，药水 2
    let ar = out.active_run.as_ref().expect("当前局计划摘要");
    assert_eq!(ar.planned_xp, 1000);
    assert_eq!(ar.planned_gold, 300);
    assert_eq!(ar.potion_charges, 2);

    // 观测物品口径
    let mat_rows: Vec<_> = out
        .observed_items
        .iter()
        .filter(|i| i.item_type == 1)
        .collect();
    assert_eq!(mat_rows.len(), 1, "材料只能来自材料字典一条");
    assert_eq!(mat_rows[0].asset, "MatA");
    assert_eq!(mat_rows[0].qty, 15);
    assert_eq!(mat_rows[0].uid, None);

    // eq_item 非材料格子合并为一条 qty=3+2=5（无 uid）+ 穿戴一件（uid None）
    let sword_rows: Vec<_> = out
        .observed_items
        .iter()
        .filter(|i| i.asset == "SwordA")
        .collect();
    assert_eq!(sword_rows.len(), 2);
    assert!(sword_rows.iter().any(|r| r.qty == 5 && r.uid.is_none()));
    assert!(sword_rows.iter().any(|r| r.qty == 1 && r.uid.is_none()));

    // 派生类装备子物品沿父链读取并通过
    assert!(
        out.observed_items
            .iter()
            .any(|i| i.asset == "BoxA" && i.qty == 4 && i.item_type == 4)
    );

    // 仆从装备：Minion 槽位 uid 配对成功；穿戴物品 eq_item 没有 uid
    assert!(
        out.observed_items
            .iter()
            .any(|i| i.is_minion && i.uid.as_deref() == Some("uid-minion-1"))
    );
    assert!(out.issues.iter().any(|s| s.contains("未完全配对")));
    assert!(
        out.issues
            .iter()
            .any(|s| s.contains("同时存在于背包或仓库格子"))
    );

    // 地图解锁与材料判定
    assert_eq!(out.maps.len(), 3);
    let m1 = &out.maps[0];
    assert_eq!(m1.map_key.as_deref(), Some("Cave1"));
    assert_eq!(m1.name_key, "Cave");
    assert!(m1.eligible);
    assert_eq!(m1.xp_basis, "encounter_template");
    // pool_xp = 3*50 + 2*25 = 200 -> *10 遭遇 = 2000；首领 2*200 = 400 -> 合计 2400
    assert_eq!(m1.xp_estimate_without_bonus, 2400);

    let m2 = &out.maps[1];
    assert!(m2.prereq_exact);
    assert!(!m2.material_ok);
    assert!(!m2.eligible);
    assert_eq!(m2.requirements.len(), 1, "Nightmare 掩码过滤与 null 跳过");
    assert_eq!(m2.requirements[0].owned, 15);
    assert_eq!(m2.requirements[0].required, 20);
    assert!(!m2.requirements[0].sufficient);

    // 神话图 MythA：当前 Normal(0) < MinMythicDifficulty(1) -> 不可刷，解锁上限 0
    let m3 = &out.maps[2];
    assert!(m3.is_mythic_map);
    assert!(!m3.mythic_min_diff_ok);
    assert_eq!(m3.mythic_max_unlocked_tier, Some(0));
    assert!(!m3.eligible);

    // 通知日志类别计数（不读文本字段）
    let lc = out.log_counts.as_ref().expect("日志计数");
    assert_eq!(lc.total_size, 4);
    assert_eq!(lc.item_acquired, 1);
    assert_eq!(lc.item_disposed, 1);
    assert_eq!(lc.item_lost, 1);
}

#[test]
fn farm_sample_difficulty_switch_dirty_bool_and_tamper_and_exit() {
    let f = Fixture::new();
    let status = GameStatus::default();
    // 1. 切到 Nightmare：MythA 难度达标；初始仅完成层 0（MythA<sep>0）→ 解锁上限 T1。
    put_i32(&f.mem, SDIFF_STATICS, 1);
    let out = f.run(&status);
    assert_eq!(out.difficulty_name.as_deref(), Some("Nightmare"));
    assert!((out.base_exp_multiplier - 2.5).abs() < 1e-6);
    let m3 = &out.maps[2];
    assert!(m3.mythic_min_diff_ok);
    assert_eq!(m3.mythic_max_unlocked_tier, Some(1));
    assert_eq!(m3.mythic_tier, 1);
    assert!((m3.exp_multiplier_at_default_tier - 2.6_f32).abs() < 1e-5);

    // 追加完成层 1（MythA<sep>1）后解锁 T2
    let completed_hs2 = f.build_hashset_slots(&[
        (1, "Cave1"),
        (2, "Cave1::ds::Nightmare"),
        (3, "MythA::ms::0"),
        (4, "MythA::ms::1"),
        (0, ""),
    ]);
    put_u64(&f.mem, SSAVE_STATICS + 16, completed_hs2);
    let out = f.run(&status);
    let m3 = &out.maps[2];
    assert_eq!(m3.mythic_max_unlocked_tier, Some(2));
    assert_eq!(m3.mythic_tier, 2);
    // 神话经验倍率 = 2.5 + 2 * 0.1 = 2.7 (f32 容差)
    assert!((m3.exp_multiplier_at_default_tier - 2.7_f32).abs() < 1e-5);
    assert!(m3.eligible);

    // 2. 脏布尔 IsUnavailable = 2 -> 不当 true，但 eligible 必须为 false 且 issues 有提示
    f.mem.write(f.map3 + 45, &[2]);
    let out2 = f.run(&status);
    assert!(!out2.maps[2].is_unavailable);
    assert!(!out2.maps[2].eligible);
    assert!(out2.issues.iter().any(|s| s.contains("布尔标志")));
    f.mem.write(f.map3 + 45, &[0]);

    // 3. 篡改等级哈希：不静默为 0，等级与经验同时 None
    put_u32(&f.mem, f.player_obj + 32, 0xDEAD_BEEF);
    let out3 = f.run(&status);
    assert_eq!(out3.level, None);
    assert_eq!(out3.current_xp, None);
    assert_eq!(out3.xp_to_next, None);
    assert!(out3.issues.iter().any(|s| s.contains("完整性校验失败")));

    // 4. ProcessExited 必须向上返回 Err，不能吞成 issues
    struct DeadMem;
    impl MemoryReader for DeadMem {
        fn read_raw(&self, _address: u64, _buf: &mut [u8]) -> Result<(), GameError> {
            Err(GameError::ProcessExited { pid: 123 })
        }
    }
    let res = read_farm(&DeadMem, &offsets(), &status, &f.layout, &f.caches);
    assert!(matches!(res, Err(GameError::ProcessExited { pid: 123 })));
}

#[test]
fn identify_real_game_metadata_when_env_set() {
    let Some(dir) = std::env::var_os("DESKRAWL_GAME_DIR")
        .filter(|d| !d.is_empty())
        .map(std::path::PathBuf::from)
    else {
        eprintln!("跳过 identify_real_game_metadata_when_env_set：未设置 DESKRAWL_GAME_DIR");
        return;
    };
    let install = crate::install::GameInstall::from_dir(&dir).unwrap();
    let model = crate::model::GameModel::load(&install).unwrap();
    let types = crate::farm::FarmTypes::identify(&model);
    if types.indices().is_empty()
        && let Err(detail) = &types.layout
    {
        panic!("真实 metadata 识别失败：{detail}");
    }
    assert_eq!(
        types.indices().len(),
        9,
        "7 个单例 + 当前难度静态类 + 日志持有类索引"
    );
}
