//! 针对用户本机真实游戏文件的集成测试。
//!
//! 只有环境变量 `DESKRAWL_GAME_DIR` 指向游戏目录时才运行，否则打印原因并跳过。

use std::path::PathBuf;

use deskrawl_game::PeImage;
use deskrawl_game::pe::function_containing;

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
