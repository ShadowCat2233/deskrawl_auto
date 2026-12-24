//! 用模拟内存覆盖快照逻辑：正常读取、类型核对失败、读取期间变化重试、单格失败隔离、
//! 完整性校验失败与容器不可用。

use std::cell::Cell;
use std::collections::BTreeMap;

use super::*;
use crate::il2cpp::tests::{ClassSpec, build_class, offsets};
use crate::il2cpp::{ExpectedClass, ExpectedField};
use crate::obscured::{ObscuredFloatLayout, encrypt_bits, integrity_hash};
use crate::plan::{
    AffixPlan, ContainerPlan, DefinitionPlan, InstancePlan, ReadPlan, RegistryPlan, Scalar,
    SlotPlan,
};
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
struct World {
    mem: FakeMemory,
    next: Cell<u64>,
    classes: BTreeMap<LogicalKey, u64>,
    usage_slots: BTreeMap<LogicalKey, Vec<u64>>,
    storage_slots: Vec<u64>,
    affix_arrays: Vec<u64>,
    inventory_static: u64,
}

const DICT_NS: &str = "System.Collections.Generic";

impl World {
    fn alloc(&self, bytes: Vec<u8>) -> u64 {
        let at = self.next.get();
        let size = (bytes.len() as u64 + 0xFFF) & !0xFFF;
        self.next.set(at + size.max(0x1000) + 0x1000);
        self.mem.map(at, bytes);
        at
    }

    fn class(&self, spec: &ClassSpec<'_>) -> u64 {
        let at = self.next.get();
        self.next.set(at + 0x4000);
        build_class(&self.mem, at, spec);
        at
    }

    fn object(&self, class: u64, size: usize, fields: &[(usize, &[u8])]) -> u64 {
        let mut bytes = vec![0u8; size];
        bytes[..8].copy_from_slice(&class.to_le_bytes());
        for (at, value) in fields {
            bytes[*at..*at + value.len()].copy_from_slice(value);
        }
        self.alloc(bytes)
    }

    fn string(&self, text: &str) -> u64 {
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

        let mut entry_bytes = Vec::new();
        for (uid, instance) in &entries {
            entry_bytes.extend_from_slice(&1i32.to_le_bytes());
            entry_bytes.extend_from_slice(&(-1i32).to_le_bytes());
            entry_bytes.extend_from_slice(&uid.to_le_bytes());
            entry_bytes.extend_from_slice(&instance.to_le_bytes());
        }
        // 一个已删除的条目（键与值已清空）。
        entry_bytes.extend_from_slice(&[0u8; 24]);
        let entries_array = world.array(entry_array_class, entries.len() + 1, &entry_bytes);
        let dictionary = world.object(
            dict_class,
            40,
            &[
                (24, &entries_array.to_le_bytes()),
                (32, &(entries.len() as u32 + 1).to_le_bytes()),
            ],
        );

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
        world
    }

    fn runtime(&self) -> RuntimeTypes {
        let expected = type_specs()
            .iter()
            .map(|spec| (spec.key, expected_of(spec)))
            .collect();
        RuntimeTypes::new(offsets(), plan(), expected)
    }

    fn connected(&self) -> RuntimeTypes {
        let rt = self.runtime();
        rt.locate(&self.mem, &self.usage_slots).unwrap();
        rt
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
