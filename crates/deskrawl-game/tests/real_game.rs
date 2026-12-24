//! 针对用户本机真实游戏文件的集成测试。
//!
//! 只有环境变量 `DESKRAWL_GAME_DIR` 指向游戏目录时才运行，否则打印原因并跳过。

use std::path::PathBuf;

use deskrawl_game::pe::function_containing;
use deskrawl_game::{GameInstall, GameModel, Metadata, PeImage};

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
