//! 读取仓库页与格位布局（M11b，`docs/m11b-spec.md` 第 2 节），以 JSON 输出。只读。
//!
//! ```text
//! cargo run -p deskrawl-game --example storage_live
//! ```

use std::process::ExitCode;

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut conn = deskrawl_game::GameConnection::connect(None, None)?;
    let state = conn.storage_state()?;
    println!("{}", serde_json::to_string_pretty(&state)?);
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
