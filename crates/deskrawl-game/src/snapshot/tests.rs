//! 用模拟内存覆盖快照逻辑：正常读取、类型核对失败、读取期间变化重试、单格失败隔离、
//! 完整性校验失败与容器不可用。

use std::cell::Cell;
use std::collections::BTreeMap;

use super::*;
use crate::auxiliary::{AuxiliaryType, NamedField};
use crate::il2cpp::tests::{ClassSpec, build_class, offsets};
use crate::il2cpp::{ExpectedClass, ExpectedField};
use crate::obscured::{ObscuredFloatLayout, encrypt_bits, integrity_hash};
use crate::plan::{
    AffixPlan, ContainerPlan, DefinitionPlan, InstancePlan, ReadPlan, RegistryPlan, Scalar,
    SlotPlan,
};
use crate::process::read_u32;
use crate::process::tests::FakeMemory;
use crate::runtime::LocateSource;

#[test]
fn formats_utc_timestamps() {
    let t = UNIX_EPOCH + std::time::Duration::from_millis(1_798_097_356_882);
    assert_eq!(format_utc(t), "2026-12-24T07:29:16.882Z");
    assert_eq!(format_utc(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
    let leap = UNIX_EPOCH + std::time::Duration::from_secs(951_782_400);
    assert_eq!(format_utc(leap), "2000-02-29T00:00:00.000Z");
}

fn s(offset: u64, size: u8) -> Scalar {
    Scalar {
        offset,
        size,
        signed: true,
    }
}

fn plan() -> ReadPlan {
    ReadPlan {
        inventory: ContainerPlan {
            singleton: 0,
            slots: 16,
        },
        storage: ContainerPlan {
            singleton: 0,
            slots: 24,
        },
        slot: SlotPlan {
            size: 48,
            item: 16,
            count: s(24, 4),
            uid: 32,
            locked: s(40, 1),
        },
        definition: DefinitionPlan {
            size: 40,
            item_type: s(16, 4),
            base_rarity: s(20, 4),
            equip_slot: s(24, 4),
            class_mask: s(28, 4),
            max_stack: s(32, 4),
        },
        instance: InstancePlan {
            size: 40,
            item_level: s(16, 4),
            rarity: s(20, 4),
            locked: s(32, 1),
            modifiers: 24,
            upgrade_level: None,
            is_ancient: None,
            is_black_mist: None,
        },
        affix: AffixPlan {
            stride: 24,
            stat: s(0, 4),
            kind: s(4, 4),
            value: 8,
            obscured: ObscuredFloatLayout {
                hash: 0,
                hidden: 4,
                key: 8,
                fake: 12,
            },
        },
        registry: RegistryPlan { dictionary: 0 },
    }
}

/// `(字段名, M3a 偏移, 是否静态)`。
type Fields = &'static [(&'static str, i32, bool)];

struct TypeSpec {
    key: LogicalKey,
    name: &'static str,
    namespace: &'static str,
    size: u32,
    value_type: bool,
    fields: Fields,
}

fn type_specs() -> Vec<TypeSpec> {
    let t = |key, name, size, value_type, fields| TypeSpec {
        key,
        name,
        namespace: "",
        size,
        value_type,
        fields,
    };
    vec![
        t(
            LogicalKey::Inventory,
            "Inventory",
            24,
            false,
            &[("Instance", 0, true), ("Slots", 16, false)],
        ),
        t(
            LogicalKey::Storage,
            "Storage",
            32,
            false,
            &[
                ("Instance", 0, true),
                ("Pages", 16, false),
                ("Slots", 24, false),
            ],
        ),
        t(
            LogicalKey::Slot,
            "InventorySlot",
            48,
            false,
            &[
                ("Item", 16, false),
                ("Count", 24, false),
                ("ItemUid", 32, false),
                ("Locked", 40, false),
            ],
        ),
        t(
            LogicalKey::ItemDefinition,
            "ItemData",
            40,
            false,
            &[
                ("Type", 16, false),
                ("Rarity", 20, false),
                ("EquipSlot", 24, false),
                ("UsableClasses", 28, false),
                ("MaxStackSize", 32, false),
            ],
        ),
        t(
            LogicalKey::ItemInstance,
            "GeneratedItemData",
            40,
            false,
            &[
                ("ItemLevel", 16, false),
                ("Rarity", 20, false),
                ("Modifiers", 24, false),
                ("Locked", 32, false),
            ],
        ),
        t(
            LogicalKey::Affix,
            "StatModifier",
            40,
            true,
            &[("Stat", 0, false), ("Type", 4, false), ("Value", 8, false)],
        ),
        t(
            LogicalKey::ItemRegistry,
            "gw",
            16,
            false,
            &[("olr", 0, true)],
        ),
    ]
}

fn token(key: LogicalKey) -> u32 {
    0x0200_0100 + key as u32
}

fn expected_of(spec: &TypeSpec) -> ExpectedClass {
    ExpectedClass {
        key: spec.key,
        namespace: spec.namespace.to_owned(),
        name: spec.name.to_owned(),
        token: token(spec.key),
        is_value_type: spec.value_type,
        instance_size: Some(spec.size),
        fields: spec
            .fields
            .iter()
            .map(|(name, offset, is_static)| ExpectedField {
                name: (*name).to_owned(),
                offset: Some(*offset),
                is_static: *is_static,
                is_const: false,
            })
            .collect(),
    }
}

/// 一件装备的内容。
struct Equipment {
    uid: &'static str,
    level: i32,
    rarity: i32,
    locked: bool,
    affixes: Vec<(i32, i32, f32)>,
}

/// 模拟的游戏进程内存与其中各对象的地址。
pub(crate) struct World {
    pub(crate) mem: FakeMemory,
    next: Cell<u64>,
    classes: BTreeMap<LogicalKey, u64>,
    usage_slots: BTreeMap<LogicalKey, Vec<u64>>,
    storage_slots: Vec<u64>,
    affix_arrays: Vec<u64>,
    inventory_static: u64,
    dict_class: u64,
    entry_array_class: u64,
    /// 存档系统：类地址、单例对象、物品字典与类型信息引用槽。
    save_class: u64,
    save_object: u64,
    save_dictionary: u64,
    save_slots: Vec<u64>,
    /// 游戏管理器：单例对象与类型信息引用槽。
    pub(crate) manager_object: u64,
    manager_slots: Vec<u64>,
}

const DICT_NS: &str = "System.Collections.Generic";
const SAVE_TOKEN: u32 = 0x0200_0200;
const MANAGER_TOKEN: u32 = 0x0200_0201;
const SAVE_ITEMS: u64 = 16;
/// 存档系统的角色模式（i32）、待保存标志与“忙”标志。
pub(crate) const SAVE_MODE: u64 = 24;
pub(crate) const SAVE_DIRTY: u64 = 28;
pub(crate) const SAVE_BUSY: u64 = 29;
pub(crate) const MANAGER_STATE: u64 = 16;

impl World {
    pub(crate) fn alloc(&self, bytes: Vec<u8>) -> u64 {
        let at = self.next.get();
        let size = (bytes.len() as u64 + 0xFFF) & !0xFFF;
        self.next.set(at + size.max(0x1000) + 0x1000);
        self.mem.map(at, bytes);
        at
    }

    pub(crate) fn class(&self, spec: &ClassSpec<'_>) -> u64 {
        let at = self.next.get();
        self.next.set(at + 0x4000);
        build_class(&self.mem, at, spec);
        at
    }

    /// 键、值均为引用的字典（含一个已删除的条目）。
    pub(crate) fn dictionary(&self, entries: &[(u64, u64)]) -> u64 {
        let mut bytes = Vec::new();
        for (key, value) in entries {
            bytes.extend_from_slice(&1i32.to_le_bytes());
            bytes.extend_from_slice(&(-1i32).to_le_bytes());
            bytes.extend_from_slice(&key.to_le_bytes());
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&[0u8; 24]);
        let array = self.array(self.entry_array_class, entries.len() + 1, &bytes);
        self.object(
            self.dict_class,
            40,
            &[
                (24, &array.to_le_bytes()),
                (32, &(entries.len() as u32 + 1).to_le_bytes()),
            ],
        )
    }

    pub(crate) fn object(&self, class: u64, size: usize, fields: &[(usize, &[u8])]) -> u64 {
        let mut bytes = vec![0u8; size];
        bytes[..8].copy_from_slice(&class.to_le_bytes());
        for (at, value) in fields {
            bytes[*at..*at + value.len()].copy_from_slice(value);
        }
        self.alloc(bytes)
    }

    pub(crate) fn string(&self, text: &str) -> u64 {
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut bytes = vec![0u8; 0x14 + units.len() * 2 + 2];
        bytes[0x10..0x14].copy_from_slice(&(units.len() as u32).to_le_bytes());
        for (i, u) in units.iter().enumerate() {
            bytes[0x14 + 2 * i..0x16 + 2 * i].copy_from_slice(&u.to_le_bytes());
        }
        self.alloc(bytes)
    }

    fn array(&self, class: u64, len: usize, data: &[u8]) -> u64 {
        let mut bytes = vec![0u8; 0x20 + data.len()];
        bytes[..8].copy_from_slice(&class.to_le_bytes());
        bytes[0x18..0x20].copy_from_slice(&(len as u64).to_le_bytes());
        bytes[0x20..].copy_from_slice(data);
        self.alloc(bytes)
    }

    fn pointers(values: &[u64]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn build(equipment: &[Equipment], stackable_count: i32) -> World {
        let mut world = World {
            mem: FakeMemory::default(),
            next: Cell::new(0x100_0000),
            classes: BTreeMap::new(),
            usage_slots: BTreeMap::new(),
            storage_slots: Vec::new(),
            affix_arrays: Vec::new(),
            inventory_static: 0,
            dict_class: 0,
            entry_array_class: 0,
            save_class: 0,
            save_object: 0,
            save_dictionary: 0,
            save_slots: Vec::new(),
            manager_object: 0,
            manager_slots: Vec::new(),
        };
        let statics: BTreeMap<LogicalKey, u64> = [
            LogicalKey::Inventory,
            LogicalKey::Storage,
            LogicalKey::ItemRegistry,
        ]
        .into_iter()
        .map(|k| (k, world.alloc(vec![0u8; 16])))
        .collect();
        for spec in type_specs() {
            let runtime: Vec<(&str, i32)> = spec
                .fields
                .iter()
                .map(|(n, o, st)| (*n, if spec.value_type && !st { o + 16 } else { *o }))
                .collect();
            let address = world.class(&ClassSpec {
                name: spec.name,
                namespace: spec.namespace,
                token: token(spec.key),
                instance_size: spec.size,
                static_fields: statics.get(&spec.key).copied().unwrap_or(0),
                fields: &runtime,
                ..ClassSpec::default()
            });
            world.classes.insert(spec.key, address);
        }
        world.inventory_static = statics[&LogicalKey::Inventory];
        let class = |k: LogicalKey| world.classes[&k];
        let slot_array_class = world.class(&ClassSpec {
            name: "InventorySlot[]",
            element_class: class(LogicalKey::Slot),
            element_size: 8,
            ..ClassSpec::default()
        });
        let affix_array_class = world.class(&ClassSpec {
            name: "StatModifier[]",
            element_class: class(LogicalKey::Affix),
            element_size: 24,
            ..ClassSpec::default()
        });
        let dict_class = world.class(&ClassSpec {
            name: "Dictionary`2",
            namespace: DICT_NS,
            fields: &[("_buckets", 16), ("_entries", 24), ("_count", 32)],
            ..ClassSpec::default()
        });
        let entry_class = world.class(&ClassSpec {
            name: "Entry",
            instance_size: 40,
            fields: &[("hashCode", 16), ("next", 20), ("key", 24), ("value", 32)],
            ..ClassSpec::default()
        });
        let entry_array_class = world.class(&ClassSpec {
            name: "Entry[]",
            element_class: entry_class,
            element_size: 24,
            ..ClassSpec::default()
        });
        world.dict_class = dict_class;
        world.entry_array_class = entry_array_class;

        let definition = world.object(
            class(LogicalKey::ItemDefinition),
            40,
            &[
                (16, &3i32.to_le_bytes()),
                (20, &2i32.to_le_bytes()),
                (24, &1i32.to_le_bytes()),
                (28, &11i32.to_le_bytes()),
                (32, &1i32.to_le_bytes()),
            ],
        );
        let gem = world.object(
            class(LogicalKey::ItemDefinition),
            40,
            &[
                (16, &6i32.to_le_bytes()),
                (28, &15i32.to_le_bytes()),
                (32, &999i32.to_le_bytes()),
            ],
        );

        let mut entries = Vec::new();
        let mut storage_slots = Vec::new();
        for item in equipment {
            let mut data = Vec::new();
            for (i, (stat, kind, value)) in item.affixes.iter().enumerate() {
                let key = 0x1357_9BDF_u32.wrapping_mul(i as u32 + 1);
                data.extend_from_slice(&stat.to_le_bytes());
                data.extend_from_slice(&kind.to_le_bytes());
                data.extend_from_slice(&integrity_hash(value.to_bits()).to_le_bytes());
                data.extend_from_slice(&encrypt_bits(value.to_bits(), key).to_le_bytes());
                data.extend_from_slice(&key.to_le_bytes());
                data.extend_from_slice(&0f32.to_le_bytes());
            }
            let modifiers = world.array(affix_array_class, item.affixes.len(), &data);
            world.affix_arrays.push(modifiers);
            let instance = world.object(
                class(LogicalKey::ItemInstance),
                40,
                &[
                    (16, &item.level.to_le_bytes()),
                    (20, &item.rarity.to_le_bytes()),
                    (24, &modifiers.to_le_bytes()),
                    (32, &[u8::from(item.locked)]),
                ],
            );
            let uid = world.string(item.uid);
            entries.push((uid, instance));
            storage_slots.push(world.object(
                class(LogicalKey::Slot),
                48,
                &[
                    (16, &definition.to_le_bytes()),
                    (24, &1i32.to_le_bytes()),
                    (32, &uid.to_le_bytes()),
                ],
            ));
        }
        storage_slots.push(world.object(
            class(LogicalKey::Slot),
            48,
            &[
                (16, &gem.to_le_bytes()),
                (24, &stackable_count.to_le_bytes()),
            ],
        ));
        let empty_slot = world.object(class(LogicalKey::Slot), 48, &[]);

        let dictionary = world.dictionary(&entries);

        // 存档系统：资源名 → 物品定义（另有一个不在格子中的定义）。
        let save_statics = world.alloc(vec![0u8; 16]);
        let save_class = world.class(&ClassSpec {
            name: "SaveManager",
            token: SAVE_TOKEN,
            instance_size: 32,
            static_fields: save_statics,
            fields: &[
                ("Instance", 0),
                ("Items", SAVE_ITEMS as i32),
                ("Mode", SAVE_MODE as i32),
                ("Dirty", SAVE_DIRTY as i32),
                ("Busy", SAVE_BUSY as i32),
            ],
            ..ClassSpec::default()
        });
        let unused = world.object(class(LogicalKey::ItemDefinition), 40, &[]);
        let save_dictionary = world.dictionary(&[
            (world.string("FixtureBlade"), definition),
            (world.string("FixtureGem"), gem),
            (world.string("FixtureUnused"), unused),
        ]);
        let save_object = world.object(
            save_class,
            32,
            &[(SAVE_ITEMS as usize, &save_dictionary.to_le_bytes())],
        );
        world.mem.write(save_statics, &save_object.to_le_bytes());
        let save_slots = vec![
            world.alloc(save_class.to_le_bytes().to_vec()),
            world.alloc(save_class.to_le_bytes().to_vec()),
        ];

        // 游戏管理器：单例与游戏状态（1 = 游戏中）。
        let manager_statics = world.alloc(vec![0u8; 16]);
        let manager_class = world.class(&ClassSpec {
            name: "GameManager",
            token: MANAGER_TOKEN,
            instance_size: 24,
            static_fields: manager_statics,
            fields: &[("Instance", 0), ("State", MANAGER_STATE as i32)],
            ..ClassSpec::default()
        });
        let manager_object = world.object(
            manager_class,
            24,
            &[(MANAGER_STATE as usize, &1i32.to_le_bytes())],
        );
        world
            .mem
            .write(manager_statics, &manager_object.to_le_bytes());
        world.manager_object = manager_object;
        world.manager_slots = vec![world.alloc(manager_class.to_le_bytes().to_vec())];

        let mut storage_pointers = vec![0u64, empty_slot];
        storage_pointers.extend(&storage_slots);
        let storage_array = world.array(
            slot_array_class,
            storage_pointers.len(),
            &Self::pointers(&storage_pointers),
        );
        let inventory_array = world.array(slot_array_class, 3, &Self::pointers(&[0, 0, 0]));
        let inventory = world.object(
            class(LogicalKey::Inventory),
            24,
            &[(16, &inventory_array.to_le_bytes())],
        );
        let storage = world.object(
            class(LogicalKey::Storage),
            32,
            &[(24, &storage_array.to_le_bytes())],
        );
        world
            .mem
            .write(statics[&LogicalKey::Inventory], &inventory.to_le_bytes());
        world
            .mem
            .write(statics[&LogicalKey::Storage], &storage.to_le_bytes());
        world.mem.write(
            statics[&LogicalKey::ItemRegistry],
            &dictionary.to_le_bytes(),
        );

        // 引用槽：容器、注册表与装备实例已初始化；格子、物品定义与词条的槽仍为编码值。
        for key in LogicalKey::ALL {
            let value = match key {
                LogicalKey::Inventory
                | LogicalKey::Storage
                | LogicalKey::ItemRegistry
                | LogicalKey::ItemInstance => world.classes[&key],
                _ => crate::il2cpp::type_info_usage(key as u32),
            };
            let slot = world.alloc(value.to_le_bytes().to_vec());
            world.usage_slots.insert(key, vec![slot]);
        }
        world.storage_slots = storage_slots;
        world.save_class = save_class;
        world.save_object = save_object;
        world.save_dictionary = save_dictionary;
        world.save_slots = save_slots;
        world
    }

    fn runtime(&self) -> RuntimeTypes {
        let expected = type_specs()
            .iter()
            .map(|spec| (spec.key, expected_of(spec)))
            .collect();
        RuntimeTypes::new(offsets(), plan(), expected)
    }

    pub(crate) fn connected(&self) -> RuntimeTypes {
        let rt = self.runtime();
        rt.locate(&self.mem, &self.usage_slots).unwrap();
        rt
    }

    pub(crate) fn sample() -> World {
        World::build(&sample_equipment(), 8)
    }

    fn save_type(&self) -> AuxiliaryType {
        AuxiliaryType {
            what: crate::auxiliary::SAVE_SYSTEM,
            index: 0,
            namespace: String::new(),
            name: "SaveManager".to_owned(),
            token: SAVE_TOKEN,
            static_field: NamedField {
                name: "Instance".to_owned(),
                offset: 0,
            },
            instance_field: Some(NamedField {
                name: "Items".to_owned(),
                offset: SAVE_ITEMS,
            }),
            language_field: None,
        }
    }

    pub(crate) fn save_system(&self) -> AuxiliaryRuntime {
        AuxiliaryRuntime::new(self.save_type(), self.save_slots.clone())
    }

    /// 写入支持：存档系统的模式（在线 = 1）、待保存与“忙”标志，以及游戏管理器。
    pub(crate) fn write_runtime(&self, dirty_verified: bool) -> crate::write::WriteRuntime {
        use crate::write::{IntField, ManagerFields, SaveFields};
        let field = |name: &str, offset: u64| NamedField {
            name: name.to_owned(),
            offset,
        };
        let manager = AuxiliaryType {
            what: crate::write::GAME_MANAGER,
            index: 1,
            namespace: String::new(),
            name: "GameManager".to_owned(),
            token: MANAGER_TOKEN,
            static_field: field("Instance", 0),
            instance_field: Some(field("State", MANAGER_STATE)),
            language_field: None,
        };
        crate::write::WriteRuntime::new(
            SaveFields {
                mode: IntField {
                    field: field("Mode", SAVE_MODE),
                    size: 4,
                },
                online: 1,
                dirty: field("Dirty", SAVE_DIRTY),
                busy: field("Busy", SAVE_BUSY),
                dirty_verified,
            },
            AuxiliaryRuntime::new(manager, self.manager_slots.clone()),
            ManagerFields {
                state: IntField {
                    field: field("State", MANAGER_STATE),
                    size: 4,
                },
                playing: 1,
            },
        )
    }

    /// 存档系统单例对象地址。
    pub(crate) fn save_object(&self) -> u64 {
        self.save_object
    }

    /// 仓库格子对象地址（不含空格子）。
    pub(crate) fn storage_slot(&self, n: usize) -> u64 {
        self.storage_slots[n]
    }
}

fn sample_equipment() -> Vec<Equipment> {
    vec![
        Equipment {
            uid: "cbf62c92-0000-4000-8000-000000000001",
            level: 841,
            rarity: 3,
            locked: true,
            affixes: vec![(21, 0, 1.05), (20, 0, 268.0), (7, 2, -0.125)],
        },
        Equipment {
            uid: "cbf62c92-0000-4000-8000-000000000002",
            level: 12,
            rarity: 1,
            locked: false,
            affixes: vec![(3, 1, 0.5)],
        },
    ]
}

#[test]
fn captures_consistent_snapshot() {
    let world = World::build(&sample_equipment(), 8);
    let rt = world.connected();
    let located: Vec<(LogicalKey, LocateSource)> =
        rt.located().iter().map(|l| (l.key, l.source)).collect();
    assert!(located.contains(&(LogicalKey::Inventory, LocateSource::UsageSlot)));
    assert!(!located.iter().any(|(k, _)| *k == LogicalKey::Slot));

    let snapshot = capture(&world.mem, &rt, 4242).unwrap();
    assert!(snapshot.complete, "{:?}", snapshot.issues);
    assert_eq!(snapshot.schema, 1);
    assert_eq!(snapshot.pid, 4242);
    let inventory = &snapshot.containers.inventory;
    assert!(inventory.available);
    assert_eq!(inventory.slot_count, 3);
    assert!(inventory.slots.is_empty());

    let storage = &snapshot.containers.storage;
    assert_eq!(storage.slot_count, 5);
    let indices: Vec<u64> = storage.slots.iter().map(|s| s.index).collect();
    assert_eq!(indices, [2, 3, 4], "空格子与空引用都不列出");
    let first = &storage.slots[0];
    assert_eq!(
        first.uid.as_deref(),
        Some("cbf62c92-0000-4000-8000-000000000001")
    );
    assert_eq!(first.count, 1);
    let item = first.item.as_ref().unwrap();
    assert_eq!(
        (
            item.item_type,
            item.base_rarity,
            item.equip_slot,
            item.class_mask,
            item.max_stack
        ),
        (3, 2, 1, 11, 1)
    );
    let instance = first.instance.as_ref().unwrap();
    assert_eq!(
        (instance.item_level, instance.rarity, instance.locked),
        (841, 3, true)
    );
    let values: Vec<(i64, i64, Option<f64>)> = instance
        .affixes
        .iter()
        .map(|a| (a.stat, a.kind, a.value))
        .collect();
    assert_eq!(
        values,
        [
            (21, 0, Some(f64::from(1.05f32))),
            (20, 0, Some(268.0)),
            (7, 2, Some(-0.125))
        ]
    );
    let gem = &storage.slots[2];
    assert_eq!(gem.uid, None);
    assert_eq!(gem.count, 8);
    assert!(gem.instance.is_none());
    assert_eq!(gem.item.as_ref().unwrap().max_stack, 999);

    // 读取过程中经对象取得的类型已核对并缓存。
    let sources: BTreeMap<LogicalKey, LocateSource> =
        rt.located().iter().map(|l| (l.key, l.source)).collect();
    assert_eq!(sources[&LogicalKey::Slot], LocateSource::Object);
    assert_eq!(sources[&LogicalKey::ItemDefinition], LocateSource::Object);
    assert_eq!(sources[&LogicalKey::Affix], LocateSource::Object);

    let json = serde_json::to_value(&snapshot).unwrap();
    assert_eq!(
        json["containers"]["storage"]["slots"][0]["instance"]["affixes"][0],
        serde_json::json!({"stat": 21, "kind": 0, "value": 1.0499999523162842})
    );
    assert!(
        json["containers"]["storage"]["slots"][0]
            .get("issues")
            .is_none()
    );
    assert!(json["containers"]["storage"]["slots"][2]["instance"].is_null());
}

#[test]
fn connect_time_type_mismatch_aborts() {
    let world = World::build(&sample_equipment(), 8);
    let mut specs = type_specs();
    let mut expected: BTreeMap<LogicalKey, ExpectedClass> =
        specs.iter().map(|s| (s.key, expected_of(s))).collect();
    expected.get_mut(&LogicalKey::Storage).unwrap().fields[2].offset = Some(32);
    let rt = RuntimeTypes::new(offsets(), plan(), expected);
    let err = rt.locate(&world.mem, &world.usage_slots).unwrap_err();
    assert!(
        matches!(&err, GameError::RuntimeTypeMismatch { key: "storage", .. }),
        "{err}"
    );
    assert!(err.to_string().contains("Slots"));

    specs[0].name = "Backpack";
    let expected = specs.iter().map(|s| (s.key, expected_of(s))).collect();
    let rt = RuntimeTypes::new(offsets(), plan(), expected);
    assert!(matches!(
        rt.locate(&world.mem, &world.usage_slots),
        Err(GameError::RuntimeTypeMismatch {
            key: "inventory",
            ..
        })
    ));
}

#[test]
fn lazy_type_mismatch_aborts_snapshot() {
    let world = World::build(&sample_equipment(), 8);
    let mut expected: BTreeMap<LogicalKey, ExpectedClass> = type_specs()
        .iter()
        .map(|s| (s.key, expected_of(s)))
        .collect();
    expected.get_mut(&LogicalKey::Slot).unwrap().fields[1].offset = Some(28);
    let rt = RuntimeTypes::new(offsets(), plan(), expected);
    rt.locate(&world.mem, &world.usage_slots).unwrap();
    let err = capture(&world.mem, &rt, 1).unwrap_err();
    assert!(
        matches!(&err, GameError::RuntimeTypeMismatch { key: "slot", .. }),
        "{err}"
    );
}

#[test]
fn missing_required_type_fails_connect() {
    let mut world = World::build(&sample_equipment(), 8);
    let slot = world.alloc(crate::il2cpp::type_info_usage(9).to_le_bytes().to_vec());
    world
        .usage_slots
        .insert(LogicalKey::ItemRegistry, vec![slot]);
    let rt = world.runtime();
    assert!(matches!(
        rt.locate(&world.mem, &world.usage_slots),
        Err(GameError::RuntimeTypeNotFound {
            key: "item_registry",
            ..
        })
    ));
}

fn reads_of_one_pass(world: &World) -> usize {
    let rt = world.connected();
    let before = *world.mem.reads.borrow();
    capture(&world.mem, &rt, 1).unwrap();
    // 一次成功读取 = 读取一遍 + 比对一遍。
    (*world.mem.reads.borrow() - before) / 2
}

#[test]
fn retries_when_data_changes_during_read() {
    let probe = World::build(&sample_equipment(), 8);
    let pass = reads_of_one_pass(&probe);

    let world = World::build(&sample_equipment(), 8);
    let rt = world.connected();
    let start = *world.mem.reads.borrow();
    let gem_slot = *world.storage_slots.last().unwrap();
    // 在第一次读取完成后的比对过程中修改：第一遍读到的是 8，只有重试才能得到 9。
    world.mem.after_read(start + pass + 1, move |mem| {
        mem.write(gem_slot + 24, &9i32.to_le_bytes());
    });
    let snapshot = capture(&world.mem, &rt, 1).unwrap();
    assert!(snapshot.complete);
    let gem = snapshot.containers.storage.slots.last().unwrap();
    assert_eq!(gem.count, 9, "重试后得到修改后的状态");
}

#[test]
fn gives_up_after_three_retries() {
    let world = World::build(&sample_equipment(), 8);
    let rt = world.connected();
    let start = *world.mem.reads.borrow();
    let gem_slot = *world.storage_slots.last().unwrap();
    let counter = std::rc::Rc::new(Cell::new(10i32));
    for n in (start + 3..start + 20_000).step_by(7) {
        let counter = counter.clone();
        world.mem.after_read(n, move |mem| {
            counter.set(counter.get() + 1);
            mem.write(gem_slot + 24, &counter.get().to_le_bytes());
        });
    }
    assert!(matches!(
        capture(&world.mem, &rt, 1),
        Err(GameError::SnapshotChanged { attempts: 4 })
    ));
}

#[test]
fn empty_uid_reads_as_no_uid() {
    let world = World::build(&sample_equipment(), 8);
    let rt = world.connected();
    let gem = *world.storage_slots.last().unwrap();
    let empty = world.string("");
    world.mem.write(gem + 32, &empty.to_le_bytes());
    let snapshot = capture(&world.mem, &rt, 1).unwrap();
    assert!(snapshot.complete, "{:?}", snapshot.issues);
    let slot = &snapshot.containers.storage.slots[2];
    assert_eq!(slot.uid, None);
    assert!(slot.instance.is_none());
    assert_eq!(
        snapshot.to_core().containers[1].slots[2].instance,
        deskrawl_core::InstanceState::None
    );
}

#[test]
fn single_slot_failure_does_not_affect_others() {
    let world = World::build(&sample_equipment(), 8);
    let rt = world.connected();
    // 第二件装备的物品定义指向未映射内存。
    world.mem.write(
        world.storage_slots[1] + 16,
        &0x7FF0_0000_0000u64.to_le_bytes(),
    );
    let snapshot = capture(&world.mem, &rt, 1).unwrap();
    assert!(!snapshot.complete);
    assert!(snapshot.issues.is_empty());
    let slots = &snapshot.containers.storage.slots;
    assert_eq!(slots.len(), 3);
    assert!(slots[0].issues.is_empty());
    assert!(slots[0].instance.is_some());
    assert_eq!(slots[1].index, 3);
    assert!(slots[1].item.is_none());
    assert!(
        slots[1].issues[0].starts_with("物品定义："),
        "{:?}",
        slots[1].issues
    );
    assert!(slots[1].instance.is_some(), "装备实例仍按 uid 读取");
    assert!(slots[2].issues.is_empty());

    // 格子对象本身不可读：只记该格子的问题。
    let world = World::build(&sample_equipment(), 8);
    let rt = world.connected();
    let statics = read_u64(
        &world.mem,
        world.classes[&LogicalKey::Storage] + offsets().class_static_fields,
    )
    .unwrap();
    let storage = read_u64(&world.mem, statics).unwrap();
    let array = read_u64(&world.mem, storage + 24).unwrap();
    world
        .mem
        .write(array + 0x20 + 8 * 2, &0x7FF0_0000_0000u64.to_le_bytes());
    let snapshot = capture(&world.mem, &rt, 1).unwrap();
    assert!(!snapshot.complete);
    let slots = &snapshot.containers.storage.slots;
    assert_eq!(slots[0].index, 2);
    assert!(slots[0].item.is_none() && !slots[0].issues.is_empty());
    assert!(slots[1].issues.is_empty() && slots[1].instance.is_some());
}

#[test]
fn integrity_failure_is_reported_on_slot() {
    let world = World::build(&sample_equipment(), 8);
    let rt = world.connected();
    // 第一件装备第二条词条的校验值被篡改。
    let affix = world.affix_arrays[0] + 0x20 + 24 + 8;
    let hash = read_u32(&world.mem, affix).unwrap();
    world.mem.write(affix, &(hash ^ 0x100).to_le_bytes());
    let snapshot = capture(&world.mem, &rt, 1).unwrap();
    assert!(!snapshot.complete);
    let slot = &snapshot.containers.storage.slots[0];
    let affixes = &slot.instance.as_ref().unwrap().affixes;
    assert_eq!(affixes[0].value, Some(f64::from(1.05f32)));
    assert_eq!(affixes[1].value, None);
    assert_eq!(affixes[1].stat, 20);
    assert_eq!(slot.issues.len(), 1);
    assert!(
        slot.issues[0].contains("完整性校验失败"),
        "{:?}",
        slot.issues
    );
    assert!(snapshot.containers.storage.slots[1].issues.is_empty());
}

#[test]
fn empty_singleton_marks_container_unavailable() {
    let world = World::build(&sample_equipment(), 8);
    let rt = world.connected();
    world.mem.write(world.inventory_static, &0u64.to_le_bytes());
    let snapshot = capture(&world.mem, &rt, 1).unwrap();
    assert!(!snapshot.complete);
    assert!(!snapshot.containers.inventory.available);
    assert_eq!(snapshot.containers.inventory.slot_count, 0);
    assert!(snapshot.containers.storage.available);
    assert_eq!(snapshot.issues.len(), 1);
    assert!(snapshot.issues[0].starts_with("inventory："));
}

fn assets_of(snapshot: &Snapshot) -> Vec<Option<&str>> {
    snapshot
        .containers
        .storage
        .slots
        .iter()
        .map(|s| s.item.as_ref().and_then(|i| i.asset.as_deref()))
        .collect()
}

#[test]
fn reads_asset_names_from_save_system() {
    let world = World::sample();
    let rt = world.connected();
    let save = world.save_system();
    let snapshot = capture_with_assets(&world.mem, &rt, AssetSource::SaveSystem(&save), 1).unwrap();
    assert!(snapshot.complete, "{:?}", snapshot.issues);
    assert!(snapshot.issues.is_empty());
    assert_eq!(
        assets_of(&snapshot),
        [
            Some("FixtureBlade"),
            Some("FixtureBlade"),
            Some("FixtureGem")
        ]
    );
    let json = serde_json::to_value(&snapshot).unwrap();
    assert_eq!(
        json["containers"]["storage"]["slots"][2]["item"]["asset"],
        "FixtureGem"
    );

    // 不读资源名时输出与 M3b 相同：没有 asset 字段，也没有问题。
    let plain = capture(&world.mem, &rt, 1).unwrap();
    assert!(plain.complete && plain.issues.is_empty());
    assert_eq!(assets_of(&plain), [None, None, None]);
    let json = serde_json::to_value(&plain).unwrap();
    assert!(
        json["containers"]["storage"]["slots"][2]["item"]
            .get("asset")
            .is_none()
    );
}

/// 资源名不可用：记一条快照级问题、省略全部 asset，`complete` 不受影响。
fn assert_assets_omitted(snapshot: &Snapshot, reason: &str) {
    assert!(snapshot.complete);
    assert_eq!(snapshot.issues.len(), 1, "{:?}", snapshot.issues);
    assert!(
        snapshot.issues[0].starts_with("资源名：") && snapshot.issues[0].contains(reason),
        "{:?}",
        snapshot.issues
    );
    assert_eq!(assets_of(snapshot), [None, None, None]);
}

#[test]
fn empty_save_dictionary_omits_assets() {
    let world = World::sample();
    let rt = world.connected();
    let save = world.save_system();
    world
        .mem
        .write(world.save_dictionary + 32, &0u32.to_le_bytes());
    let snapshot = capture_with_assets(&world.mem, &rt, AssetSource::SaveSystem(&save), 1).unwrap();
    assert_assets_omitted(&snapshot, "物品字典为空");

    // 字典引用为空同样视为空字典。
    world
        .mem
        .write(world.save_object + SAVE_ITEMS, &0u64.to_le_bytes());
    let snapshot = capture_with_assets(&world.mem, &rt, AssetSource::SaveSystem(&save), 1).unwrap();
    assert_assets_omitted(&snapshot, "物品字典为空");
}

#[test]
fn unavailable_save_system_omits_assets() {
    let world = World::sample();
    let rt = world.connected();
    let snapshot = capture_with_assets(
        &world.mem,
        &rt,
        AssetSource::Unavailable("metadata 中没有符合结构的类型"),
        1,
    )
    .unwrap();
    assert_assets_omitted(&snapshot, "没有符合结构的类型");

    // 单例为空。
    let save = world.save_system();
    let statics = read_u64(&world.mem, world.save_class + offsets().class_static_fields).unwrap();
    world.mem.write(statics, &0u64.to_le_bytes());
    let snapshot = capture_with_assets(&world.mem, &rt, AssetSource::SaveSystem(&save), 1).unwrap();
    assert_assets_omitted(&snapshot, "单例为空");
}

#[test]
fn save_system_class_is_verified() {
    let world = World::sample();
    let rt = world.connected();
    let check = |ty: AuxiliaryType, slots: Vec<u64>, reason: &str| {
        let save = AuxiliaryRuntime::new(ty, slots);
        let snapshot =
            capture_with_assets(&world.mem, &rt, AssetSource::SaveSystem(&save), 1).unwrap();
        assert_assets_omitted(&snapshot, reason);
    };
    let mut ty = world.save_type();
    ty.token += 1;
    check(ty, world.save_slots.clone(), "不一致");
    let mut ty = world.save_type();
    ty.instance_field = Some(NamedField {
        name: "Items".to_owned(),
        offset: 24,
    });
    check(ty, world.save_slots.clone(), "Items");
    let encoded = world.alloc(crate::il2cpp::type_info_usage(3).to_le_bytes().to_vec());
    check(world.save_type(), vec![encoded], "尚未被游戏初始化");
    let other = world.alloc(world.dict_class.to_le_bytes().to_vec());
    let mut slots = world.save_slots.clone();
    slots.push(other);
    check(world.save_type(), slots, "2 个不同的类指针");
}

#[test]
fn save_dictionary_is_part_of_consistency_check() {
    let probe = World::sample();
    let rt = probe.connected();
    let save = probe.save_system();
    capture_with_assets(&probe.mem, &rt, AssetSource::SaveSystem(&save), 1).unwrap();
    let before = *probe.mem.reads.borrow();
    capture_with_assets(&probe.mem, &rt, AssetSource::SaveSystem(&save), 1).unwrap();
    let pass = (*probe.mem.reads.borrow() - before) / 2;

    let world = World::sample();
    let rt = world.connected();
    let save = world.save_system();
    // 先读一遍（缓存类与字典布局），使下一次读取的次数与探测时相同。
    capture_with_assets(&world.mem, &rt, AssetSource::SaveSystem(&save), 1).unwrap();
    let start = *world.mem.reads.borrow();
    let dictionary = world.save_dictionary;
    // 第一遍读完后的比对期间清空存档字典：只有重试才能看到变化。
    world.mem.after_read(start + pass + 1, move |mem| {
        mem.write(dictionary + 32, &0u32.to_le_bytes());
    });
    let snapshot = capture_with_assets(&world.mem, &rt, AssetSource::SaveSystem(&save), 1).unwrap();
    assert_assets_omitted(&snapshot, "物品字典为空");
}
