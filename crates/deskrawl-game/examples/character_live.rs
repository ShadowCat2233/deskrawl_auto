//! 读取角色已穿戴装备与基础信息（M11a，`docs/m11a-spec.md` 第 2 节），以 JSON 输出。只读。
//!
//! ```text
//! cargo run -p deskrawl-game --example character_live
//! ```

use std::process::ExitCode;

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut conn = deskrawl_game::GameConnection::connect(None, None)?;
    let equipment = conn.character_equipment()?;
    println!("{}", serde_json::to_string_pretty(&equipment)?);
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("错误：{err}");
            ExitCode::FAILURE
        }
    }
}
