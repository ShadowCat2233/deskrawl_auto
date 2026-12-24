//! 只读连接运行中的游戏并输出快照 JSON（`docs/game-spec.md` 第 3.3 节）。
//!
//! ```text
//! cargo run -p deskrawl-game --example snapshot -- [--game <游戏目录>] [--pid <PID>] [--out <文件>] [--diagnostics]
//! ```
//!
//! 不指定 `--game` 时经 Steam 库查找游戏目录；不指定 `--pid` 时要求恰好一个游戏进程。
//! `--diagnostics` 在标准错误输出运行时类型的定位来源。

use std::path::PathBuf;
use std::process::ExitCode;

use deskrawl_game::GameConnection;
use deskrawl_game::runtime::LocateSource;

const USAGE: &str =
    "用法：snapshot [--game <游戏目录>] [--pid <PID>] [--out <文件>] [--diagnostics]";

struct Args {
    game: Option<PathBuf>,
    pid: Option<u32>,
    out: Option<PathBuf>,
    diagnostics: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut parsed = Args {
        game: None,
        pid: None,
        out: None,
        diagnostics: false,
    };
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--game") => {
                parsed.game = Some(PathBuf::from(args.next().ok_or("--game 缺少参数")?));
            }
            Some("--pid") => {
                let value = args.next().ok_or("--pid 缺少参数")?;
                parsed.pid = Some(
                    value
                        .to_str()
                        .and_then(|v| v.parse().ok())
                        .ok_or("--pid 需要一个整数")?,
                );
            }
            Some("--out") => parsed.out = Some(PathBuf::from(args.next().ok_or("--out 缺少参数")?)),
            Some("--diagnostics") => parsed.diagnostics = true,
            _ => return Err(format!("无法识别的参数：{}", arg.to_string_lossy())),
        }
    }
    Ok(parsed)
}

fn run(args: &Args) -> Result<(), Box<dyn std::error::Error>> {
    let mut connection = GameConnection::connect(args.game.as_deref(), args.pid)?;
    let snapshot = connection.snapshot()?;
    if args.diagnostics {
        eprintln!(
            "PID {}，GameAssembly.dll 基址 0x{:X}",
            connection.pid(),
            connection.game_assembly_base()
        );
        for located in connection.runtime().located() {
            let source = match located.source {
                LocateSource::UsageSlot => "类型信息引用槽",
                LocateSource::Object => "对象类指针",
            };
            eprintln!(
                "  {:<16} 0x{:X}（{source}）",
                located.key.as_str(),
                located.address
            );
        }
    }
    let json = serde_json::to_string_pretty(&snapshot)?;
    match &args.out {
        Some(path) => std::fs::write(path, json + "\n")?,
        None => println!("{json}"),
    }
    Ok(())
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("{err}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("错误：{err}");
            ExitCode::FAILURE
        }
    }
}
