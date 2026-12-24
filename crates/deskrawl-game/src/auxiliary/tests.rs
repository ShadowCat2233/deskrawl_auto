//! 辅助类型：metadata 识别的失败路径与本地化管理器的内存读取（模拟内存）。

use super::*;
use crate::identify::LogicalTypes;
use crate::il2cpp::tests::ClassSpec;
use crate::registration::tests::sample;
use crate::snapshot::tests::World;

const TOKEN: u32 = 0x0200_0300;

fn localization_type(language: bool) -> AuxiliaryType {
    AuxiliaryType {
        what: LOCALIZATION_MANAGER,
        index: 0,
        namespace: "Fixture".to_owned(),
        name: "Texts".to_owned(),
        token: TOKEN,
        static_field: NamedField {
            name: "Tables".to_owned(),
            offset: 0,
        },
        instance_field: None,
        language_field: language.then(|| NamedField {
            name: "Current".to_owned(),
            offset: 8,
        }),
    }
}

/// 两种虚构语言的本地化管理器；返回其类型信息引用槽与静态区地址。
fn localization_world(world: &World) -> (Vec<u64>, u64) {
    let statics = world.alloc(vec![0u8; 16]);
    let class = world.class(&ClassSpec {
        name: "Texts",
        namespace: "Fixture",
        token: TOKEN,
        static_fields: statics,
        fields: &[("Tables", 0), ("Current", 8)],
        ..ClassSpec::default()
    });
    let table = |entries: &[(&str, &str)]| {
        let pairs: Vec<(u64, u64)> = entries
            .iter()
            .map(|(k, v)| (world.string(k), world.string(v)))
            .collect();
        world.dictionary(&pairs)
    };
    let elvish = table(&[("FixtureBlade", "Lirion"), ("Rein", "Rein of {slave}")]);
    let english = table(&[("FixtureBlade", "Fixture Blade"), ("FixtureGem", "")]);
    let languages = world.dictionary(&[
        (world.string("Elvish"), elvish),
        (world.string("English"), english),
    ]);
    world.mem.write(statics, &languages.to_le_bytes());
    world
        .mem
        .write(statics + 8, &world.string("Elvish").to_le_bytes());
    (vec![world.alloc(class.to_le_bytes().to_vec())], statics)
}

#[test]
fn reads_localization_tables_from_memory() {
    let world = World::sample();
    let rt = world.connected();
    let (slots, _) = localization_world(&world);
    let manager = AuxiliaryRuntime::new(localization_type(true), slots.clone());
    let (table, current) = manager.read_localization(&world.mem, &rt).unwrap();
    assert_eq!(current.as_deref(), Some("Elvish"));
    assert_eq!(table.languages(), ["Elvish", "English"]);
    assert_eq!(table.get("FixtureBlade", "Elvish"), Some("Lirion"));
    assert_eq!(table.get("FixtureBlade", "English"), Some("Fixture Blade"));
    assert_eq!(table.localize("FixtureGem", "Elvish"), "");
    assert_eq!(table.localize("FixtureAxe", "Elvish"), "FixtureAxe");
    assert_eq!(table.localize("Rein", "Elvish"), "Rein of {slave}");

    let manager = AuxiliaryRuntime::new(localization_type(false), slots);
    let (_, current) = manager.read_localization(&world.mem, &rt).unwrap();
    assert_eq!(current, None);
}

#[test]
fn localization_failures_are_auxiliary_errors() {
    let world = World::sample();
    let rt = world.connected();
    let (slots, statics) = localization_world(&world);

    let mut ty = localization_type(true);
    ty.name = "Other".to_owned();
    let err = AuxiliaryRuntime::new(ty, slots.clone())
        .read_localization(&world.mem, &rt)
        .unwrap_err();
    assert!(
        matches!(
            &err,
            GameError::AuxiliaryType {
                what: LOCALIZATION_MANAGER,
                ..
            }
        ),
        "{err}"
    );
    assert!(err.to_string().starts_with("本地化管理器不可用："), "{err}");

    let manager = AuxiliaryRuntime::new(localization_type(true), slots);
    world.mem.write(statics, &0u64.to_le_bytes());
    let err = manager.read_localization(&world.mem, &rt).unwrap_err();
    assert!(err.to_string().contains("语言字典尚未创建"), "{err}");

    // 只读取物品字典的方法不能用于本地化管理器。
    let err = manager.read_item_assets(&world.mem, &rt).unwrap_err();
    assert!(err.to_string().contains("没有物品字典"), "{err}");
}

#[test]
fn class_address_is_cached_after_verification() {
    let world = World::sample();
    let rt = world.connected();
    let (slots, _) = localization_world(&world);
    let manager = AuxiliaryRuntime::new(localization_type(true), slots.clone());
    let class = manager.class(&world.mem, &rt).unwrap();
    // 引用槽之后被改写也不影响已核对的类。
    world.mem.write(slots[0], &0u64.to_le_bytes());
    assert_eq!(manager.class(&world.mem, &rt).unwrap(), class);
    let fresh = AuxiliaryRuntime::new(localization_type(true), slots);
    assert!(fresh.class(&world.mem, &rt).is_err());
}

#[test]
fn identification_requires_a_unique_match() {
    let (pe, md) = sample();
    let model = GameModel::from_parts(pe, md).unwrap();
    let err = identify_localization_manager(&model).unwrap_err();
    assert!(
        err.to_string()
            .contains("符合结构的类型有 0 个（应恰好 1 个）"),
        "{err}"
    );
    let err = identify_save_system(&model, &LogicalTypes::default()).unwrap_err();
    assert!(err.to_string().contains("物品定义类型未识别"), "{err}");
}

#[test]
fn dictionary_type_names_follow_metadata_format() {
    assert_eq!(
        dictionary_of(STRING, &dictionary_of(STRING, STRING)),
        "System.Collections.Generic.Dictionary<System.String, \
         System.Collections.Generic.Dictionary<System.String, System.String>>"
    );
}
