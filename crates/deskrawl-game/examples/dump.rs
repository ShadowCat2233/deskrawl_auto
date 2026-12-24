//! 转储游戏类型：metadata 版本、类型总数，以及匹配过滤条件的类型的字段、枚举常量。
//!
//! ```text
//! cargo run -p deskrawl-game --example dump -- --game <游戏目录> [--filter <子串>] [--methods] [--json]
//! ```

use std::path::PathBuf;
use std::process::ExitCode;

use deskrawl_game::{EnumConstant, FieldInfo, GameModel, MethodInfo, TypeInfo};
use serde::Serialize;

struct Args {
    game: PathBuf,
    filter: Option<String>,
    methods: bool,
    json: bool,
}

const USAGE: &str = "用法：dump --game <游戏目录> [--filter <子串>] [--methods] [--json]";

fn parse_args() -> Result<Args, String> {
    let mut game = None;
    let mut filter = None;
    let mut methods = false;
    let mut json = false;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--game") => game = Some(PathBuf::from(args.next().ok_or("--game 缺少参数")?)),
            Some("--filter") => {
                let value = args.next().ok_or("--filter 缺少参数")?;
                filter = Some(
                    value
                        .into_string()
                        .map_err(|_| "--filter 参数不是有效的 Unicode")?,
                );
            }
            Some("--methods") => methods = true,
            Some("--json") => json = true,
            _ => return Err(format!("无法识别的参数：{}", arg.to_string_lossy())),
        }
    }
    Ok(Args {
        game: game.ok_or("必须指定 --game")?,
        filter,
        methods,
        json,
    })
}

#[derive(Serialize)]
struct DumpType {
    #[serde(flatten)]
    info: TypeInfo,
    fields: Vec<FieldInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    enum_constants: Vec<EnumConstant>,
    #[serde(skip_serializing_if = "Option::is_none")]
    methods: Option<Vec<MethodInfo>>,
}

#[derive(Serialize)]
struct Dump {
    metadata_version: i32,
    type_count: u32,
    types: Vec<DumpType>,
}

fn run(args: &Args) -> Result<(), Box<dyn std::error::Error>> {
    let model = GameModel::open(
        &args.game.join("GameAssembly.dll"),
        &args
            .game
            .join("Deskrawl_Data/il2cpp_data/Metadata/global-metadata.dat"),
    )?;
    let needle = args.filter.as_deref().map(str::to_lowercase);
    let mut types = Vec::new();
    for index in 0..model.type_count() {
        let info = model.type_info(index)?;
        if let Some(needle) = &needle
            && !info.full_name.to_lowercase().contains(needle)
        {
            continue;
        }
        types.push(DumpType {
            fields: model.fields(index)?,
            enum_constants: model.enum_constants(index)?,
            methods: if args.methods {
                Some(model.methods(index)?)
            } else {
                None
            },
            info,
        });
    }
    let dump = Dump {
        metadata_version: model.metadata().version(),
        type_count: model.type_count(),
        types,
    };
    if args.json {
        println!("{}", serde_json::to_string_pretty(&dump)?);
        return Ok(());
    }
    println!("metadata 版本：{}", dump.metadata_version);
    println!("类型总数：{}", dump.type_count);
    println!("匹配类型：{}", dump.types.len());
    for t in &dump.types {
        let kind = if t.info.is_enum {
            "enum"
        } else if t.info.is_interface {
            "interface"
        } else if t.info.is_value_type {
            "struct"
        } else {
            "class"
        };
        println!();
        println!(
            "{kind} {} : {} [{}] token=0x{:08X} size={}",
            t.info.full_name,
            t.info.parent.as_deref().unwrap_or("-"),
            t.info.image.as_deref().unwrap_or("-"),
            t.info.token,
            t.info
                .instance_size
                .map_or_else(|| "-".to_owned(), |s| s.to_string()),
        );
        for f in &t.fields {
            let offset = f
                .offset
                .map_or_else(|| "-".to_owned(), |o| format!("0x{o:X}"));
            let flags = match (f.is_const, f.is_static) {
                (true, _) => "const ",
                (false, true) => "static ",
                _ => "",
            };
            println!(
                "    {offset:>8}  {flags}{} {}  token=0x{:08X}",
                f.type_name, f.name, f.token
            );
        }
        for c in &t.enum_constants {
            println!("    = {} {}", c.name, c.value);
        }
        if let Some(methods) = &t.methods {
            for m in methods {
                let params: Vec<String> = m
                    .parameters
                    .iter()
                    .map(|p| format!("{} {}", p.type_name, p.name))
                    .collect();
                println!(
                    "    {}{} {}({})  token=0x{:08X}",
                    if m.is_static { "static " } else { "" },
                    m.return_type,
                    m.name,
                    params.join(", "),
                    m.token
                );
            }
        }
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
