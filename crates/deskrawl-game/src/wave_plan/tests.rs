use std::cell::Cell;

use super::*;
use crate::il2cpp::tests::{ClassSpec, build_class, offsets};
use crate::process::tests::FakeMemory;

const GM_CLASS: u64 = 0x2000_0000;
const AREA_CLASS: u64 = 0x2000_4000;
const SAVE_CLASS: u64 = 0x2000_8000;
const WM_CLASS: u64 = 0x2000_C000;
const MAP_CLASS: u64 = 0x2001_0000;
const PLAN_CLASS: u64 = 0x2001_4000;
const WAVE_CLASS: u64 = 0x2001_8000;
const LOOT_CLASS: u64 = 0x2001_C000;
const ITEM_CLASS: u64 = 0x2002_0000;
const MOD_CLASS: u64 = 0x2002_4000;
const ENEMY_CLASS: u64 = 0x2002_8000;
const DEF_CLASS: u64 = 0x2002_C000;
const SUBDEF_CLASS: u64 = 0x2003_0000;
const DICT_CLASS: u64 = 0x2003_4000;
const ENTRY_CLASS: u64 = 0x2003_8000;
const ENTRIES_CLASS: u64 = 0x2003_C000;

const SLOT_GM: u64 = 0x2100_0000;
const SLOT_AREA: u64 = 0x2100_1000;
const SLOT_SAVE: u64 = 0x2100_2000;

const STATIC_GM: u64 = 0x2200_0000;
const STATIC_AREA: u64 = 0x2200_1000;
const STATIC_SAVE: u64 = 0x2200_2000;

const ARENA_BASE: u64 = 0x3000_0000;

fn put_u64(mem: &FakeMemory, addr: u64, v: u64) {
    mem.write(addr, &v.to_le_bytes());
}

fn put_u32(mem: &FakeMemory, addr: u64, v: u32) {
    mem.write(addr, &v.to_le_bytes());
}

fn put_i32(mem: &FakeMemory, addr: u64, v: i32) {
    mem.write(addr, &v.to_le_bytes());
}

struct Arena {
    mem: FakeMemory,
    next: Cell<u64>,
}

impl Arena {
    fn new() -> Self {
        let mem = FakeMemory::default();
        mem.map(ARENA_BASE, vec![0u8; 8 * 1024 * 1024]);
        mem.map(SLOT_GM, vec![0u8; 0x3000]);
        mem.map(STATIC_GM, vec![0u8; 0x3000]);
        for (class_addr, name, ns, token, parent, elem, elem_size, size, statics, fields) in
            class_specs()
        {
            build_class(
                &mem,
                class_addr,
                &ClassSpec {
                    name,
                    namespace: ns,
                    token,
                    instance_size: size,
                    parent,
                    element_class: elem,
                    element_size: elem_size,
                    static_fields: statics,
                    fields: &fields,
                },
            );
        }
        put_u64(&mem, SLOT_GM, GM_CLASS);
        put_u64(&mem, SLOT_AREA, AREA_CLASS);
        put_u64(&mem, SLOT_SAVE, SAVE_CLASS);
        Self {
            mem,
            next: Cell::new(ARENA_BASE),
        }
    }

    fn alloc(&self, size: u64) -> u64 {
        let at = (self.next.get() + 15) & !15;
        self.next.set(at + size.max(16) + 16);
        at
    }

    fn object(&self, class: u64, size: u64) -> u64 {
        let at = self.alloc(size);
        put_u64(&self.mem, at, class);
        at
    }

    fn string(&self, text: &str) -> u64 {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let at = self.alloc(0x20 + wide.len() as u64 * 2 + 16);
        put_u32(&self.mem, at + 0x10, wide.len() as u32);
        let mut bytes = Vec::with_capacity(wide.len() * 2);
        for w in wide {
            bytes.extend_from_slice(&w.to_le_bytes());
        }
        self.mem.write(at + 0x14, &bytes);
        at
    }

    fn array(&self, items: &[u64]) -> u64 {
        let at = self.alloc(0x20 + items.len() as u64 * 8 + 16);
        put_u64(&self.mem, at + 0x18, items.len() as u64);
        let mut bytes = Vec::with_capacity(items.len() * 8);
        for p in items {
            bytes.extend_from_slice(&p.to_le_bytes());
        }
        self.mem.write(at + 0x20, &bytes);
        at
    }

    fn native_named(&self, name: &str, name_offset: u64) -> u64 {
        let native = self.alloc(0x100);
        let mut buf = [0u8; 32];
        let bytes = name.as_bytes();
        buf[..bytes.len()].copy_from_slice(bytes);
        buf[bytes.len()] = 0;
        buf[31] = (31 - bytes.len()) as u8;
        self.mem.write(native + name_offset, &buf);
        native
    }

    fn map_object(&self, native_name: &str, prerequisite: u64, map_type: i32) -> u64 {
        let native = self.native_named(native_name, 0x38);
        let map = self.object(MAP_CLASS, 64);
        self.mem.write(map + 16, &map_type.to_le_bytes());
        put_u64(&self.mem, map + 24, prerequisite);
        put_u64(&self.mem, map + 32, native); // m_CachedPtr @32
        map
    }
}

#[allow(clippy::type_complexity)]
fn class_specs() -> Vec<(
    u64,
    &'static str,
    &'static str,
    u32,
    u64,
    u64,
    u32,
    u32,
    u64,
    Vec<(&'static str, i32)>,
)> {
    vec![
        (
            GM_CLASS,
            "GameManager",
            "",
            0x0200_0001,
            0,
            0,
            0,
            96,
            STATIC_GM,
            vec![
                ("GameState", 16),
                ("ActiveMap", 24),
                ("RunPlan", 32),
                ("WaveManager", 40),
            ],
        ),
        (
            AREA_CLASS,
            "GameAreaManager",
            "",
            0x0200_0002,
            0,
            0,
            0,
            96,
            STATIC_AREA,
            vec![("GameArea", 16), ("Maps", 24)],
        ),
        (
            SAVE_CLASS,
            "SaveSystem",
            "",
            0x0200_0003,
            0,
            0,
            0,
            96,
            STATIC_SAVE,
            vec![("CharacterMode", 16), ("Items", 24)],
        ),
        (
            WM_CLASS,
            "WaveManager",
            "",
            0x0200_0004,
            0,
            0,
            0,
            96,
            0,
            vec![("Plan", 32), ("Valid", 40), ("Map0", 48), ("Map1", 56)],
        ),
        (
            MAP_CLASS,
            "MapData",
            "",
            0x0200_0005,
            0,
            0,
            0,
            64,
            0,
            vec![("MapType", 16), ("Prerequisite", 24)],
        ),
        (
            PLAN_CLASS,
            "RunPlan",
            "",
            0x0200_0006,
            0,
            0,
            0,
            64,
            0,
            vec![
                ("mapId", 16),
                ("difficulty", 24),
                ("mythicTier", 32),
                ("waves", 40),
            ],
        ),
        (
            WAVE_CLASS,
            "RunWave",
            "",
            0x0200_0007,
            0,
            0,
            0,
            64,
            0,
            vec![
                ("wave", 16),
                ("type", 24),
                ("level", 32),
                ("enemies", 40),
                ("loot", 48),
            ],
        ),
        (
            LOOT_CLASS,
            "WaveLoot",
            "",
            0x0200_0008,
            0,
            0,
            0,
            48,
            0,
            vec![("gold", 16), ("potionCharges", 20), ("items", 24)],
        ),
        (
            ITEM_CLASS,
            "PlanItem",
            "",
            0x0200_0009,
            0,
            0,
            0,
            96,
            0,
            vec![
                ("dropId", 16),
                ("baseItemId", 24),
                ("slot", 32),
                ("rarity", 40),
                ("itemLevel", 48),
                ("ancient", 52),
                ("blackMist", 53),
                ("modifiers", 56),
                ("sockets", 64),
                ("qty", 68),
            ],
        ),
        (
            MOD_CLASS,
            "PlanModifier",
            "",
            0x0200_000A,
            0,
            0,
            0,
            48,
            0,
            vec![("stat", 16), ("type", 24), ("value", 32)],
        ),
        (
            ENEMY_CLASS,
            "PlanEnemy",
            "",
            0x0200_000B,
            0,
            0,
            0,
            48,
            0,
            vec![("count", 16), ("xp", 24), ("isBoss", 32)],
        ),
        (
            DEF_CLASS,
            "ItemData",
            "",
            0x0200_000C,
            0,
            0,
            0,
            64,
            0,
            vec![
                ("Type", 16),
                ("Rarity", 20),
                ("EquipSlot", 24),
                ("UsableClasses", 28),
                ("MaxStackSize", 32),
                ("AncientOf", 40),
            ],
        ),
        (
            SUBDEF_CLASS,
            "RandomEquipment",
            "",
            0x0200_000D,
            DEF_CLASS,
            0,
            0,
            64,
            0,
            vec![],
        ),
        (
            DICT_CLASS,
            "Dictionary",
            "System.Collections.Generic",
            0x0200_000E,
            0,
            0,
            0,
            48,
            0,
            vec![("_entries", 16), ("_count", 24)],
        ),
        (
            ENTRY_CLASS,
            "Entry",
            "",
            0x0200_000F,
            0,
            0,
            0,
            40,
            0,
            vec![("next", 16), ("key", 24), ("value", 32)],
        ),
        (
            ENTRIES_CLASS,
            "Entry[]",
            "",
            0x0200_0010,
            0,
            ENTRY_CLASS,
            24,
            0x30,
            0,
            vec![],
        ),
    ]
}

fn check(
    expect_name: &str,
    token: u32,
    allow_subclass: bool,
    fields: &[(&str, u64)],
) -> ClassCheck {
    ClassCheck {
        expect: ClassExpect {
            name: expect_name.to_owned(),
            namespace: String::new(),
            token,
        },
        allow_subclass,
        fields: fields.iter().map(|(n, o)| ((*n).to_owned(), *o)).collect(),
    }
}

struct Fixture {
    arena: Arena,
    layout: WavePlanLayout,
    caches: ReadCaches,
    area_field: u64,
    state_field: u64,
    wm_valid_addr: u64,
    plan_addr: u64,
    gold_addr: u64,
    item1_addr: u64,
}

impl Fixture {
    fn new(online: bool) -> Self {
        let arena = Arena::new();
        let layout = WavePlanLayout {
            gm_index: 1,
            area_index: 2,
            save_index: 3,
            gm: SingletonSpec {
                slots: vec![SLOT_GM],
                class: ClassExpect {
                    name: "GameManager".into(),
                    namespace: "".into(),
                    token: 0x0200_0001,
                },
                static_field_offset: 0x10,
            },
            area: SingletonSpec {
                slots: vec![SLOT_AREA],
                class: ClassExpect {
                    name: "GameAreaManager".into(),
                    namespace: "".into(),
                    token: 0x0200_0002,
                },
                static_field_offset: 0x10,
            },
            save: SingletonSpec {
                slots: vec![SLOT_SAVE],
                class: ClassExpect {
                    name: "SaveSystem".into(),
                    namespace: "".into(),
                    token: 0x0200_0003,
                },
                static_field_offset: 0x10,
            },
            gm_fields: GmLayout {
                state: FieldLoc {
                    offset: 16,
                    size: 4,
                },
                state_constants: vec![("MainMenu".into(), 0), ("Playing".into(), 1)],
                active_map: 24,
                plan: 32,
                wave_manager: 40,
            },
            area_fields: AreaLayout {
                area: FieldLoc {
                    offset: 16,
                    size: 4,
                },
                constants: vec![
                    ("Town".into(), 0),
                    ("Combat".into(), 1),
                    ("Fishing".into(), 2),
                ],
                maps_array: 24,
            },
            save_fields: SaveLayout {
                mode: FieldLoc {
                    offset: 16,
                    size: 4,
                },
                mode_constants: vec![("Local".into(), 0), ("Online".into(), 1)],
                items_dict: 24,
            },
            wm_fields: WmLayout {
                plan: 32,
                valid: 40,
                maps: vec![48, 56],
            },
            run_plan: RunPlanLayout {
                map_id: 16,
                difficulty: 24,
                mythic_tier: 32,
                waves: 40,
            },
            wave: WaveLayout {
                wave: 16,
                wave_type: 24,
                level: 32,
                enemies: 40,
                loot: 48,
            },
            loot: LootLayout {
                gold: 16,
                potion_charges: 20,
                items: 24,
            },
            item: ItemLayout {
                drop_id: 16,
                base_item_id: 24,
                slot: 32,
                rarity: 40,
                item_level: 48,
                ancient: 52,
                black_mist: 53,
                modifiers: 56,
                sockets: 64,
                qty: 68,
            },
            modifier: ModLayout {
                stat: 16,
                kind: 24,
                value: 32,
            },
            enemy: EnemyLayout {
                count: 16,
                xp: 24,
                is_boss: 32,
            },
            def: DefLayout {
                item_type: FieldLoc {
                    offset: 16,
                    size: 4,
                },
                base_rarity: FieldLoc {
                    offset: 20,
                    size: 4,
                },
                equip_slot: FieldLoc {
                    offset: 24,
                    size: 4,
                },
                class_mask: FieldLoc {
                    offset: 28,
                    size: 4,
                },
                max_stack: FieldLoc {
                    offset: 32,
                    size: 4,
                },
                ancient_of: 40,
            },
            map: MapLayout {
                map_type: FieldLoc {
                    offset: 16,
                    size: 4,
                },
                prerequisite: 24,
                mythic_value: 1,
            },
            cached_ptr_offset: 32,
            check_gm: check(
                "GameManager",
                0x0200_0001,
                false,
                &[
                    ("GameState", 16),
                    ("ActiveMap", 24),
                    ("RunPlan", 32),
                    ("WaveManager", 40),
                ],
            ),
            check_area: check(
                "GameAreaManager",
                0x0200_0002,
                false,
                &[("GameArea", 16), ("Maps", 24)],
            ),
            check_save: check(
                "SaveSystem",
                0x0200_0003,
                false,
                &[("CharacterMode", 16), ("Items", 24)],
            ),
            check_wm: check(
                "WaveManager",
                0x0200_0004,
                false,
                &[("Plan", 32), ("Valid", 40), ("Map0", 48), ("Map1", 56)],
            ),
            check_plan: check(
                "RunPlan",
                0x0200_0006,
                false,
                &[
                    ("mapId", 16),
                    ("difficulty", 24),
                    ("mythicTier", 32),
                    ("waves", 40),
                ],
            ),
            check_wave: check(
                "RunWave",
                0x0200_0007,
                false,
                &[
                    ("wave", 16),
                    ("type", 24),
                    ("level", 32),
                    ("enemies", 40),
                    ("loot", 48),
                ],
            ),
            check_loot: check(
                "WaveLoot",
                0x0200_0008,
                false,
                &[("gold", 16), ("potionCharges", 20), ("items", 24)],
            ),
            check_item: check(
                "PlanItem",
                0x0200_0009,
                false,
                &[
                    ("dropId", 16),
                    ("baseItemId", 24),
                    ("slot", 32),
                    ("rarity", 40),
                    ("itemLevel", 48),
                    ("ancient", 52),
                    ("blackMist", 53),
                    ("modifiers", 56),
                    ("sockets", 64),
                    ("qty", 68),
                ],
            ),
            check_modifier: check(
                "PlanModifier",
                0x0200_000A,
                false,
                &[("stat", 16), ("type", 24), ("value", 32)],
            ),
            check_enemy: check(
                "PlanEnemy",
                0x0200_000B,
                false,
                &[("count", 16), ("xp", 24), ("isBoss", 32)],
            ),
            check_def: check(
                "ItemData",
                0x0200_000C,
                true,
                &[
                    ("Type", 16),
                    ("Rarity", 20),
                    ("EquipSlot", 24),
                    ("UsableClasses", 28),
                    ("MaxStackSize", 32),
                    ("AncientOf", 40),
                ],
            ),
            check_map: check(
                "MapData",
                0x0200_0005,
                false,
                &[("MapType", 16), ("Prerequisite", 24)],
            ),
        };

        let gm_obj = arena.object(GM_CLASS, 64);
        let area_obj = arena.object(AREA_CLASS, 64);
        let save_obj = arena.object(SAVE_CLASS, 64);
        put_u64(&arena.mem, STATIC_GM + 0x10, gm_obj);
        put_u64(&arena.mem, STATIC_AREA + 0x10, area_obj);
        put_u64(&arena.mem, STATIC_SAVE + 0x10, save_obj);
        put_i32(&arena.mem, gm_obj + 16, 1); // Playing
        put_i32(&arena.mem, area_obj + 16, 1); // Combat
        put_i32(&arena.mem, save_obj + 16, if online { 1 } else { 0 });

        let m1 = arena.map_object("Beach1", 0, 0);
        let m2 = arena.map_object("Beach2", m1, 1); // Mythic = 1
        let m3 = arena.map_object("Desert1", m2, 0);
        let m4 = arena.map_object("Forest1", 0, 0);
        let maps_arr = arena.array(&[m1, m2, m3, m4]);
        put_u64(&arena.mem, area_obj + 24, maps_arr);
        put_u64(&arena.mem, gm_obj + 24, m2); // ActiveMap = m2 ("Beach2")

        let wm_obj = arena.object(WM_CLASS, 80);
        put_u64(&arena.mem, gm_obj + 40, wm_obj);
        put_u64(&arena.mem, wm_obj + 48, m4);
        put_u64(&arena.mem, wm_obj + 56, m2);

        // 普通 ItemData 与子类 RandomEquipment 实例。
        let def1 = arena.object(DEF_CLASS, 64);
        let native1 = arena.native_named("blade_a", 0x38);
        put_u64(&arena.mem, def1 + 32, native1);
        put_i32(&arena.mem, def1 + 16, 3);
        put_i32(&arena.mem, def1 + 20, 2);
        put_i32(&arena.mem, def1 + 24, 1);
        put_i32(&arena.mem, def1 + 28, 1);
        put_i32(&arena.mem, def1 + 32, 1);
        put_u64(&arena.mem, def1 + 40, def1); // AncientOf 非空

        let def2 = arena.object(SUBDEF_CLASS, 64);
        let native2 = arena.native_named("gem_b", 0x38);
        put_u64(&arena.mem, def2 + 32, native2);
        put_i32(&arena.mem, def2 + 16, 4);
        put_i32(&arena.mem, def2 + 20, 2);
        put_i32(&arena.mem, def2 + 24, 0);
        put_i32(&arena.mem, def2 + 28, 0);
        put_i32(&arena.mem, def2 + 32, 10);

        // 物品字典：2 个有效条目，stride 24，相对偏移 next=0/key=8/value=16。
        let dict = arena.object(DICT_CLASS, 64);
        let entries_arr = arena.alloc(0x20 + 4 * 24 + 16);
        put_u64(&arena.mem, entries_arr, ENTRIES_CLASS);
        put_u64(&arena.mem, entries_arr + 0x18, 4);
        for (i, (key, val)) in [("blade_a", def1), ("gem_b", def2)].into_iter().enumerate() {
            let base = entries_arr + 0x20 + (i as u64) * 24;
            put_i32(&arena.mem, base, 0);
            put_u64(&arena.mem, base + 8, arena.string(key));
            put_u64(&arena.mem, base + 16, val);
        }
        put_u64(&arena.mem, dict + 16, entries_arr);
        put_u32(&arena.mem, dict + 24, 2);
        put_u64(&arena.mem, save_obj + 24, dict);

        let plan = arena.object(PLAN_CLASS, 64);
        put_u64(&arena.mem, plan + 16, arena.string("Beach2"));
        put_u64(&arena.mem, plan + 24, arena.string("Normal"));
        put_i32(&arena.mem, plan + 32, 5);
        put_u64(&arena.mem, gm_obj + 32, plan);
        put_u64(&arena.mem, wm_obj + 32, plan);
        arena.mem.write(wm_obj + 40, &[1]);

        let mod1 = arena.object(MOD_CLASS, 48);
        put_u64(&arena.mem, mod1 + 16, arena.string("WeaponDamage"));
        put_u64(&arena.mem, mod1 + 24, arena.string("Flat"));
        arena.mem.write(mod1 + 32, &5.5f32.to_le_bytes());
        let mods_arr = arena.array(&[mod1]);

        let make_item = |drop: &str, base: &str, slot: &str, rarity: &str, qty: i32, mods: u64| {
            let it = arena.object(ITEM_CLASS, 96);
            put_u64(&arena.mem, it + 16, arena.string(drop));
            put_u64(&arena.mem, it + 24, arena.string(base));
            put_u64(&arena.mem, it + 32, arena.string(slot));
            put_u64(&arena.mem, it + 40, arena.string(rarity));
            put_i32(&arena.mem, it + 48, 10);
            arena.mem.write(it + 52, &[0]);
            arena.mem.write(it + 53, &[0]);
            put_u64(&arena.mem, it + 56, mods);
            put_i32(&arena.mem, it + 64, 0);
            put_i32(&arena.mem, it + 68, qty);
            it
        };
        let item1 = make_item("drop-1", "blade_a", "Weapon", "Legendary", 1, mods_arr);
        arena.mem.write(item1 + 52, &[1]);
        let item2 = make_item("drop-2", "gem_b", "Ring", "Rare", 3, 0);
        let item3 = make_item("drop-3", "missing_item", "Helm", "Rare", 1, 0);

        let e1 = arena.object(ENEMY_CLASS, 48);
        put_i32(&arena.mem, e1 + 16, 3);
        arena.mem.write(e1 + 24, &100i64.to_le_bytes());
        arena.mem.write(e1 + 32, &[0]);
        let e2 = arena.object(ENEMY_CLASS, 48);
        put_i32(&arena.mem, e2 + 16, 1);
        arena.mem.write(e2 + 24, &500i64.to_le_bytes());
        arena.mem.write(e2 + 32, &[1]);

        let loot1 = arena.object(LOOT_CLASS, 48);
        put_i32(&arena.mem, loot1 + 16, 50);
        put_i32(&arena.mem, loot1 + 20, 1);
        put_u64(&arena.mem, loot1 + 24, arena.array(&[item1, item2, item3]));

        let w1 = arena.object(WAVE_CLASS, 64);
        put_i32(&arena.mem, w1 + 16, 1);
        put_u64(&arena.mem, w1 + 24, arena.string("Normal"));
        put_i32(&arena.mem, w1 + 32, 5);
        put_u64(&arena.mem, w1 + 40, arena.array(&[e1, e2]));
        put_u64(&arena.mem, w1 + 48, loot1);

        let w2 = arena.object(WAVE_CLASS, 64);
        put_i32(&arena.mem, w2 + 16, 2);
        put_u64(&arena.mem, w2 + 24, arena.string(""));
        put_i32(&arena.mem, w2 + 32, 6);
        put_u64(&arena.mem, w2 + 40, arena.array(&[]));

        put_u64(&arena.mem, plan + 40, arena.array(&[w1, w2]));

        Self {
            arena,
            layout,
            caches: ReadCaches::default(),
            area_field: area_obj + 16,
            state_field: gm_obj + 16,
            wm_valid_addr: wm_obj + 40,
            plan_addr: plan,
            gold_addr: loot1 + 16,
            item1_addr: item1,
        }
    }

    fn run(&self) -> WavePlanPreview {
        let o = offsets();
        read_plan(&self.arena.mem, &o, &self.layout, &self.caches)
    }

    fn run_with_reader(&self, reader: &(impl MemoryReader + ?Sized)) -> WavePlanPreview {
        let o = offsets();
        read_plan(reader, &o, &self.layout, &self.caches)
    }
}

#[test]
fn online_ready_parses_waves_items_subclass_def_and_xp() {
    let f = Fixture::new(true);
    let out = f.run();
    assert_eq!(
        out.status,
        WavePlanStatus::Ready,
        "reason: {:?}",
        out.reason
    );
    assert_eq!(out.area.as_deref(), Some("Combat"));
    assert_eq!(out.game_state.as_deref(), Some("Playing"));
    assert_eq!(out.character_mode.as_deref(), Some("Online"));
    assert_eq!(out.map_id.as_deref(), Some("Beach2"));
    assert_eq!(out.difficulty.as_deref(), Some("Normal"));
    assert!(out.is_mythic_map);
    assert_eq!(out.mythic_tier, Some(5));
    assert_eq!(out.waves.len(), 2);
    assert_eq!(out.total_planned_xp, 3 * 100 + 500);

    let w1 = &out.waves[0];
    assert_eq!(w1.wave, 1);
    assert_eq!(w1.enemy_count, 4);
    assert_eq!(w1.boss_groups, 1);
    assert_eq!(w1.planned_xp, 800);
    assert_eq!(w1.gold, 50);
    assert_eq!(w1.potion_charges, 1);
    assert!(w1.loot_present);
    assert_eq!(w1.items.len(), 3);

    let i1 = &w1.items[0];
    let d1 = i1.def.as_ref().expect("普通 ItemData 定义可解析");
    assert_eq!(d1.item_type, 3);
    assert!(d1.has_ancient_of);
    assert!(i1.ancient);
    assert_eq!(i1.modifiers.len(), 1);
    assert_eq!(i1.modifiers[0].value, 5.5);

    let d2 = w1.items[1]
        .def
        .as_ref()
        .expect("子类 ItemData 定义应可解析");
    assert_eq!(d2.item_type, 4);
    assert_eq!(w1.items[1].qty, 3);
    assert!(w1.items[1].modifiers.is_empty());

    assert!(w1.items[2].def.is_none());

    let w2 = &out.waves[1];
    assert!(!w2.loot_present);
    assert!(w2.items.is_empty());
    assert_eq!(w2.planned_xp, 0);
}

#[test]
fn gates_block_town_local_not_playing_plan_mismatch_and_bad_map_id() {
    let local = Fixture::new(false);
    let out = local.run();
    assert_eq!(out.status, WavePlanStatus::Unavailable);
    assert_eq!(out.reason_code.as_deref(), Some("not_online"));
    assert!(out.waves.is_empty());

    let town = Fixture::new(true);
    put_i32(&town.arena.mem, town.area_field, 0);
    let out = town.run();
    assert_eq!(out.status, WavePlanStatus::Unavailable);
    assert_eq!(out.reason_code.as_deref(), Some("not_in_combat"));
    assert_eq!(out.area.as_deref(), Some("Town"));
    assert!(out.waves.is_empty());

    let menu = Fixture::new(true);
    put_i32(&menu.arena.mem, menu.state_field, 0);
    assert_eq!(menu.run().reason_code.as_deref(), Some("not_playing"));

    let invalid_plan = Fixture::new(true);
    invalid_plan
        .arena
        .mem
        .write(invalid_plan.wm_valid_addr, &[0]);
    assert_eq!(
        invalid_plan.run().reason_code.as_deref(),
        Some("plan_not_ready")
    );

    let dirty_bool = Fixture::new(true);
    dirty_bool.arena.mem.write(dirty_bool.wm_valid_addr, &[7]);
    assert_eq!(dirty_bool.run().status, WavePlanStatus::Changing);

    let mismatch = Fixture::new(true);
    let other = mismatch.arena.string("WrongMap");
    put_u64(&mismatch.arena.mem, mismatch.plan_addr + 16, other);
    let out = mismatch.run();
    assert_eq!(out.status, WavePlanStatus::Unavailable);
    assert_eq!(out.reason_code.as_deref(), Some("map_id_mismatch"));
    assert!(out.waves.is_empty());
}

/// 包装底层只读内存：在第一次读到目标地址后修改底层字节，模拟第一遍解析与重读之间的并发写入。
struct FlipOnceReader<'a> {
    inner: &'a FakeMemory,
    watch: u64,
    target_value: i32,
    count: Cell<usize>,
}

impl MemoryReader for FlipOnceReader<'_> {
    fn read_raw(&self, address: u64, buf: &mut [u8]) -> Result<(), GameError> {
        self.inner.read_raw(address, buf)?;
        if address == self.watch {
            let n = self.count.get() + 1;
            self.count.set(n);
            if n == 1 && buf.len() == 4 {
                self.inner.write(address, &self.target_value.to_le_bytes());
            }
        }
        Ok(())
    }
}

#[test]
fn byte_recorder_detects_mid_read_change_and_retries() {
    let f = Fixture::new(true);
    let r = FlipOnceReader {
        inner: &f.arena.mem,
        watch: f.gold_addr,
        target_value: 99,
        count: Cell::new(0),
    };
    let out = f.run_with_reader(&r);
    assert_eq!(
        out.status,
        WavePlanStatus::Ready,
        "reason: {:?}",
        out.reason
    );
    assert_eq!(out.waves[0].gold, 99);
}

#[test]
fn persistent_tearing_returns_changing_without_partial_plan() {
    struct AlwaysChange<'a> {
        inner: &'a FakeMemory,
        watch: u64,
        val: Cell<i32>,
    }
    impl MemoryReader for AlwaysChange<'_> {
        fn read_raw(&self, address: u64, buf: &mut [u8]) -> Result<(), GameError> {
            self.inner.read_raw(address, buf)?;
            if address == self.watch {
                let next = self.val.get() + 1;
                self.val.set(next);
                self.inner.write(address, &next.to_le_bytes());
            }
            Ok(())
        }
    }
    let f = Fixture::new(true);
    let r = AlwaysChange {
        inner: &f.arena.mem,
        watch: f.gold_addr,
        val: Cell::new(1000),
    };
    let out = f.run_with_reader(&r);
    assert_eq!(out.status, WavePlanStatus::Changing);
    assert!(out.waves.is_empty());
    assert!(out.map_id.is_none());
}

#[test]
fn dirty_item_bool_and_name_offset_cache_recovery() {
    let f = Fixture::new(true);
    f.arena.mem.write(f.item1_addr + 52, &[2]);
    assert_eq!(f.run().status, WavePlanStatus::Changing);

    let f2 = Fixture::new(true);
    assert_eq!(f2.run().status, WavePlanStatus::Ready);
    // 把缓存的原生名称偏移改成无效值，下一轮应自动重新自洽定位到 0x38 并正常读取。
    *ReadCaches::lock(&f2.caches.name_offset) = Some(0x40);
    let out = f2.run();
    assert_eq!(
        out.status,
        WavePlanStatus::Ready,
        "缓存偏移失效后应重新定位成功"
    );
    assert_eq!(out.map_id.as_deref(), Some("Beach2"));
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
    let types = crate::wave_plan::WavePlanTypes::identify(&model);
    assert_eq!(
        types.indices().len(),
        3,
        "真实 metadata 的掉落计划类型与字段识别应成功"
    );
}
