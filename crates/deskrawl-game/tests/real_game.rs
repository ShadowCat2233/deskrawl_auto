//! 针对用户本机真实游戏文件的集成测试。
//!
//! 只有环境变量 `DESKRAWL_GAME_DIR` 指向游戏目录时才运行，否则打印原因并跳过。

use std::path::PathBuf;

use deskrawl_core::EnumKind;
use deskrawl_game::auxiliary::{identify_localization_manager, identify_save_system};
use deskrawl_game::il2cpp::type_info_slots_for;
use deskrawl_game::install::{GAME_ASSEMBLY, GLOBAL_METADATA};
use deskrawl_game::item_catalog::build_item_catalog;
use deskrawl_game::pe::function_containing;
use deskrawl_game::{
    GameInstall, GameModel, LogicalKey, Metadata, PeImage, build_layouts, enum_catalog,
    generate_layouts, identify, sha256_file,
};

const GAME_DIR_ENV: &str = "DESKRAWL_GAME_DIR";

fn game_dir(test: &str) -> Option<PathBuf> {
    match std::env::var_os(GAME_DIR_ENV) {
        Some(dir) if !dir.is_empty() => Some(PathBuf::from(dir)),
        _ => {
            println!("跳过 {test}：未设置环境变量 {GAME_DIR_ENV}（应指向 Deskrawl 游戏目录）");
            None
        }
    }
}

#[test]
fn discovers_game_through_steam_libraries() {
    let Some(dir) = game_dir("discovers_game_through_steam_libraries") else {
        return;
    };
    let explicit = GameInstall::locate(Some(&dir)).unwrap();
    let discovered = GameInstall::locate(None).unwrap();
    let norm = |p: &std::path::Path| {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    };
    assert_eq!(norm(&discovered.root), norm(&explicit.root));
}

#[test]
fn parses_real_global_metadata() {
    let Some(dir) = game_dir("parses_real_global_metadata") else {
        return;
    };
    let path = dir.join("Deskrawl_Data/il2cpp_data/Metadata/global-metadata.dat");
    let md = Metadata::open(&path).unwrap();
    assert_eq!(
        md.version(),
        deskrawl_game::metadata::SUPPORTED_METADATA_VERSION
    );
    assert!(md.type_definitions().len() > 1000);
    assert!(
        md.images()
            .iter()
            .any(|i| md.string(i.name_index).unwrap() == "Assembly-CSharp.dll")
    );
    let object = md.find_types("System", "Object").unwrap();
    assert_eq!(object.len(), 1);
    let int32 = md.find_types("System", "Int32").unwrap();
    assert_eq!(int32.len(), 1);
    assert!(md.type_definition(int32[0]).unwrap().is_value_type());
}

#[test]
fn locates_registration_and_checks_all_offsets() {
    let Some(dir) = game_dir("locates_registration_and_checks_all_offsets") else {
        return;
    };
    let model = GameModel::load(&GameInstall::from_dir(&dir).unwrap()).unwrap();
    assert!(model.registration().type_count() > model.type_count() as usize);
    let (checked, failures) = model.check_all_offsets();
    println!(
        "偏移自检：检查 {checked} 个类型，失败 {} 个",
        failures.len()
    );
    for failure in failures.iter().take(40) {
        println!("  {failure}");
    }
    assert!(checked > 1000);
    assert!(failures.is_empty());
}

#[test]
fn identifies_every_logical_key_uniquely() {
    let Some(dir) = game_dir("identifies_every_logical_key_uniquely") else {
        return;
    };
    let model = GameModel::load(&GameInstall::from_dir(&dir).unwrap()).unwrap();
    let logical = identify(&model).unwrap();
    let mut seen = std::collections::BTreeSet::new();
    for key in LogicalKey::ALL {
        let index = logical.get(key).unwrap();
        println!(
            "{} = {}",
            key.as_str(),
            model.metadata().type_full_name(index).unwrap()
        );
        assert!(
            seen.insert(index),
            "{} 与其他逻辑键指向同一类型",
            key.as_str()
        );
        if key != LogicalKey::StatType {
            model.check_offsets(index).unwrap();
        }
    }
    let stat_type = logical.get(LogicalKey::StatType).unwrap();
    assert!(!model.enum_constants(stat_type).unwrap().is_empty());
}

#[test]
fn generates_layouts_with_file_hashes() {
    let Some(dir) = game_dir("generates_layouts_with_file_hashes") else {
        return;
    };
    let layouts = generate_layouts(&dir).unwrap();
    assert_eq!(
        layouts.metadata_version,
        deskrawl_game::metadata::SUPPORTED_METADATA_VERSION
    );
    let install = GameInstall::from_dir(&dir).unwrap();
    for (name, path) in [
        (GAME_ASSEMBLY, &install.game_assembly),
        (GLOBAL_METADATA, &install.global_metadata),
    ] {
        let hash = &layouts.game_files[name];
        assert_eq!(hash.len(), 64);
        assert!(
            hash.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        assert_eq!(hash, &sha256_file(path).unwrap());
    }
    assert_eq!(layouts.game_files.len(), 2);

    let model = GameModel::load(&install).unwrap();
    let keys: Vec<&str> = layouts
        .layouts
        .types
        .iter()
        .map(|t| t.key.as_str())
        .collect();
    assert_eq!(
        keys,
        [
            "inventory",
            "storage",
            "slot",
            "item_definition",
            "item_instance",
            "affix",
            "item_registry"
        ]
    );
    for ty in &layouts.layouts.types {
        assert!(!ty.fields.is_empty(), "{} 没有字段", ty.key);
        let found = model
            .metadata()
            .find_types(&ty.namespace, &ty.name)
            .unwrap();
        assert_eq!(found.len(), 1, "{} 的类型名不唯一", ty.name);
        model.check_offsets(found[0]).unwrap();
        let fields = model.fields(found[0]).unwrap();
        for field in &ty.fields {
            let actual = fields.iter().find(|f| f.name == field.name).unwrap();
            assert_eq!(actual.offset, Some(field.offset));
            assert_eq!(actual.token, field.token);
        }
    }
    assert_eq!(layouts.enums.enums.len(), 1);
    assert_eq!(layouts.enums.enums[0].key, "stat_type");
    assert!(!layouts.enums.enums[0].values.is_empty());
    println!("stat_type 常量 {} 个", layouts.enums.enums[0].values.len());
}

#[test]
fn builds_enum_catalog_from_metadata() {
    let Some(dir) = game_dir("builds_enum_catalog_from_metadata") else {
        return;
    };
    let model = GameModel::load(&GameInstall::from_dir(&dir).unwrap()).unwrap();
    let logical = identify(&model).unwrap();
    let catalog = enum_catalog(&model, &logical).unwrap();
    for kind in EnumKind::ALL {
        let constants = catalog.constants(kind);
        println!("{kind:?}：{} 个常量", constants.len());
        assert!(!constants.is_empty(), "{kind:?} 没有常量");
    }
    let layouts = build_layouts(&model, &logical).unwrap();
    assert_eq!(
        catalog.constants(EnumKind::Stat),
        layouts.enums.enums[0].values.as_slice()
    );
    let (first_name, first_value) = &catalog.constants(EnumKind::Rarity)[0];
    assert_eq!(
        catalog.value_of(EnumKind::Rarity, first_name),
        Some(*first_value)
    );
}

#[test]
fn builds_item_catalog_from_asset_files() {
    let Some(dir) = game_dir("builds_item_catalog_from_asset_files") else {
        return;
    };
    let install = GameInstall::from_dir(&dir).unwrap();
    let model = GameModel::load(&install).unwrap();
    let logical = identify(&model).unwrap();
    let enums = enum_catalog(&model, &logical).unwrap();
    let build = build_item_catalog(&install, &model, &logical, &enums).unwrap();
    let catalog = &build.catalog;
    let stats = &build.stats;
    println!(
        "物品定义 {}，有显示名 {}（组合：解锁 {}，远古 {}，未解析 {}），语言 {}，属性名 {}/{}",
        catalog.definitions.len(),
        stats.named,
        stats.composed_unlock,
        stats.composed_ancient,
        stats.unresolved_links,
        catalog.languages.len(),
        catalog.stat_names.len(),
        enums.constants(EnumKind::Stat).len()
    );
    assert!(!catalog.definitions.is_empty());
    assert!(stats.named * 2 > catalog.definitions.len());
    assert!(catalog.languages.len() >= 2);
    assert!(catalog.default_language().is_some());
    assert!(catalog.stat_names.len() * 2 > enums.constants(EnumKind::Stat).len());
    assert!(stats.composed_unlock + stats.composed_ancient > 0);
    assert_eq!(stats.unresolved_links, 0);
}

#[test]
fn identifies_auxiliary_types_uniquely() {
    let Some(dir) = game_dir("identifies_auxiliary_types_uniquely") else {
        return;
    };
    let install = GameInstall::from_dir(&dir).unwrap();
    let model = GameModel::load(&install).unwrap();
    let logical = identify(&model).unwrap();
    let save = identify_save_system(&model, &logical).unwrap();
    let localization = identify_localization_manager(&model).unwrap();
    assert_ne!(save.index, localization.index);
    assert!(save.instance_field.is_some() && save.language_field.is_none());
    assert!(localization.instance_field.is_none());
    assert!(
        localization.language_field.is_some(),
        "本地化管理器应有唯一的当前语言字段"
    );
    let slots = type_info_slots_for(model.pe(), &model, &[save.index, localization.index]).unwrap();
    assert!(
        slots.contains_key(&save.index),
        "存档系统没有类型信息引用槽"
    );
    assert!(
        slots.contains_key(&localization.index),
        "本地化管理器没有类型信息引用槽"
    );
}

#[test]
fn parses_real_game_assembly_pe() {
    let Some(dir) = game_dir("parses_real_game_assembly_pe") else {
        return;
    };
    let pe = PeImage::open(&dir.join("GameAssembly.dll")).unwrap();
    assert!(pe.sections().iter().any(|s| s.is_executable()));
    assert!(pe.sections().iter().any(|s| s.is_initialized_data()));

    let exports = pe.exports().unwrap();
    let init = exports
        .iter()
        .find(|e| e.name.as_deref() == Some("il2cpp_init"))
        .expect("GameAssembly.dll 应导出 il2cpp_init");
    let functions = pe.runtime_functions().unwrap();
    assert!(!functions.is_empty());
    assert!(function_containing(&functions, init.rva).is_some());

    let imports = pe.imports().unwrap();
    assert!(
        imports
            .iter()
            .any(|i| i.dll.eq_ignore_ascii_case("KERNEL32.dll"))
    );
}
