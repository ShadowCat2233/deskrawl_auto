//! M9b Steam 预研探针（`docs/steam-spike.md`）：在本机游戏上统计 Steam 物品定义编号的覆盖情况。
//!
//! ```text
//! cargo run -p deskrawl-game --example steam_probe -- [--game <游戏目录>] [--pid <PID>] [--no-live]
//!     [--samples <N>]
//! ```
//!
//! - 安装：由 `appmanifest_*.acf` 读出 AppID 与构建号；
//! - metadata：物品定义类型上名称含 `Steam` 的字段、类型与序列化形状；
//! - 文件路线：有编号的物品定义数、不同编号数、重复编号数；
//! - 内存路线（游戏运行且未给出 `--no-live` 时）：快照中有物品的格子有多少能经资源名得到编号。
//!
//! 默认只打印数量；`--samples` 打印前 N 个不同编号及其资源名。输出只在控制台，不写文件。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::ExitCode;

use deskrawl_core::{EnumKind, ItemCatalog, SteamItemDefs};
use deskrawl_game::item_catalog::{CatalogInputs, build_item_catalog};
use deskrawl_game::process::{find_game_process, read_bytes};
use deskrawl_game::{
    GameConnection, GameInstall, GameModel, GameProcess, LogicalKey, enum_catalog, identify,
    steam_app_id, steam_build_id,
};

type Error = Box<dyn std::error::Error>;

const USAGE: &str =
    "用法：steam_probe [--game <游戏目录>] [--pid <PID>] [--no-live] [--samples <N>]";

struct Args {
    game: Option<PathBuf>,
    pid: Option<u32>,
    live: bool,
    samples: usize,
}

fn parse_args() -> Result<Args, String> {
    let mut parsed = Args {
        game: None,
        pid: None,
        live: true,
        samples: 0,
    };
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--game") => {
                parsed.game = Some(PathBuf::from(args.next().ok_or("--game 缺少参数")?));
            }
            Some("--pid") => {
                let v = args.next().ok_or("--pid 缺少参数")?;
                parsed.pid = Some(
                    v.to_str()
                        .and_then(|v| v.parse().ok())
                        .ok_or("--pid 需要整数")?,
                );
            }
            Some("--samples") => {
                let v = args.next().ok_or("--samples 缺少参数")?;
                parsed.samples = v
                    .to_str()
                    .and_then(|v| v.parse().ok())
                    .ok_or("--samples 需要整数")?;
            }
            Some("--no-live") => parsed.live = false,
            _ => return Err(format!("无法识别的参数：{}", arg.to_string_lossy())),
        }
    }
    Ok(parsed)
}

fn run(args: &Args) -> Result<(), Error> {
    let install = GameInstall::locate(args.game.as_deref())?;
    println!("== 安装 ==");
    println!(
        "AppID {:?}，构建号 {:?}",
        steam_app_id(&install.root),
        steam_build_id(&install.root)
    );

    let model = GameModel::load(&install)?;
    let logical = identify(&model)?;
    let enums = enum_catalog(&model, &logical)?;
    let definition = logical
        .get(LogicalKey::ItemDefinition)
        .ok_or("缺少物品定义")?;
    println!("\n== metadata：物品定义上名称含 Steam 的字段 ==");
    for field in model.fields(definition)? {
        if field.name.to_ascii_lowercase().contains("steam") {
            let ty = model.il2cpp_type(field.type_index)?;
            println!(
                "{}：类型 {}，元素种类 0x{:02X}，属性 0x{:04X}，静态 {}，常量 {}",
                field.name, field.type_name, ty.kind, ty.attrs, field.is_static, field.is_const
            );
        }
    }
    let inputs = CatalogInputs::from_model(&model, &logical, &enums)?;
    println!("物品定义 Steam 字段：{:?}", inputs.steam);
    for ((class, _, _), layout) in &inputs.scripts {
        let shapes: Vec<String> = layout
            .fields
            .iter()
            .filter(|(n, _)| n.contains("Steam"))
            .map(|(n, s)| format!("{n}={s:?}"))
            .collect();
        println!("  脚本 {class}：{}", shapes.join("，"));
    }

    let build = build_item_catalog(&install, &model, &logical, &enums)?;
    let defs = &build.catalog.steam_item_defs;
    let mut owners: BTreeMap<u32, usize> = BTreeMap::new();
    let (mut normal, mut black_mist, mut retired) = (0, 0, 0);
    for ids in defs.values() {
        for id in [ids.normal, ids.black_mist].into_iter().flatten() {
            *owners.entry(id).or_default() += 1;
        }
        normal += usize::from(ids.normal.is_some());
        black_mist += usize::from(ids.black_mist.is_some());
        retired += usize::from(ids.retired);
    }
    let shared = owners.values().filter(|&&n| n > 1).count();
    println!("\n== 文件路线 ==");
    println!(
        "物品定义 {}，有编号 {}（普通 {normal}，黑雾 {black_mist}，其中停用 {retired}），\
         不同编号 {}，被多处共用的编号 {shared}，编号无法定位 {}",
        build.catalog.definitions.len(),
        build.stats.steam_ids,
        owners.len(),
        build.stats.unresolved_steam_ids
    );
    println!(
        "编号范围 {:?} – {:?}",
        owners.keys().next(),
        owners.keys().next_back()
    );

    if !args.live {
        println!("\n已跳过内存路线（--no-live）");
        return Ok(());
    }
    println!("\n== 内存路线（只读） ==");
    let pid = find_game_process(args.pid)?;
    let mut connection = GameConnection::connect(Some(&install.root), Some(pid))?;
    let memory = compare_memory(&connection, &model, definition, &build.catalog)?;
    let snapshot = connection.snapshot()?;
    let (mut total, mut with_asset, mut with_id, mut black_mist_items) = (0, 0, 0, 0);
    let (mut memory_ids, mut memory_mist, mut memory_mist_missing) = (0, 0, 0);
    let mut kinds: BTreeMap<i64, (usize, usize)> = BTreeMap::new();
    let mut distinct = BTreeSet::new();
    let mut listed = BTreeSet::new();
    for container in [&snapshot.containers.inventory, &snapshot.containers.storage] {
        for slot in &container.slots {
            let Some(item) = &slot.item else { continue };
            total += 1;
            let Some(asset) = &item.asset else { continue };
            with_asset += 1;
            let black_mist = slot
                .instance
                .as_ref()
                .and_then(|i| i.is_black_mist)
                .unwrap_or(false);
            let kind = kinds.entry(item.item_type).or_default();
            kind.0 += 1;
            if let Some(defs) = memory.get(asset) {
                let id = if black_mist {
                    defs.black_mist
                } else {
                    defs.normal
                };
                if id.is_some() {
                    memory_ids += 1;
                    kind.1 += 1;
                    memory_mist += usize::from(black_mist);
                } else if black_mist {
                    memory_mist_missing += 1;
                }
            }
            if let Some(id) = build.catalog.steam_item_def(asset, black_mist) {
                with_id += 1;
                distinct.insert(id);
                if black_mist {
                    black_mist_items += 1;
                }
                if args.samples > 0 && distinct.len() <= args.samples && !listed.contains(&id) {
                    listed.insert(id);
                    println!(
                        "  #{} 资源名 {asset} → 编号 {id}（黑雾 {black_mist}）",
                        slot.index
                    );
                }
            }
        }
    }
    println!(
        "有物品的格子 {total}：有资源名 {with_asset}，有 Steam 编号 {with_id}（其中黑雾 {black_mist_items}，\
         不同编号 {}）",
        distinct.len()
    );
    println!(
        "按内存中的编号：有编号 {memory_ids}（其中黑雾 {memory_mist}；黑雾物品缺黑雾编号 {memory_mist_missing}）；\
         按物品类型（格子数，有编号数）：{kinds:?}"
    );
    Ok(())
}

/// 内存路线：存档系统字典中的每个物品定义对象，按 M3a 偏移读出三个 Steam 字段，
/// 与文件路线逐项比较。
fn compare_memory(
    connection: &GameConnection,
    model: &GameModel,
    definition: u32,
    catalog: &ItemCatalog,
) -> Result<BTreeMap<String, SteamItemDefs>, Error> {
    let mut by_asset = BTreeMap::new();
    let fields = model.fields(definition)?;
    let offset = |name: &str| {
        fields
            .iter()
            .find(|f| f.name == name)
            .and_then(|f| f.offset)
            .and_then(|o| u64::try_from(o).ok())
            .ok_or(format!("缺少字段 {name} 的偏移"))
    };
    let (id_at, retired_at, mist_at, type_at) = (
        offset("SteamItemDefId")?,
        offset("SteamRetired")?,
        offset("BlackMistSteamItemDefId")?,
        offset("Type")?,
    );
    let mut by_type: BTreeMap<i32, (usize, usize)> = BTreeMap::new();
    let process = GameProcess::open(connection.pid())?;
    let save = connection.save_system()?;
    let assets = save.read_item_assets(&process, connection.runtime())?;
    let i32_at = |address: u64| -> Result<i32, Error> {
        let b = read_bytes(&process, address, 4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let (mut with_id, mut same, mut differ, mut file_missing) = (0, 0, 0, 0);
    let (mut normal, mut black_mist, mut retired) = (0, 0, 0);
    for (object, asset) in &assets {
        let id = i32_at(object + id_at)?;
        let mist = i32_at(object + mist_at)?;
        let flag = read_bytes(&process, object + retired_at, 1)?[0] != 0;
        let memory = SteamItemDefs {
            normal: u32::try_from(id).ok().filter(|&v| v > 0),
            black_mist: u32::try_from(mist).ok().filter(|&v| v > 0),
            retired: flag,
        };
        let kind = by_type.entry(i32_at(object + type_at)?).or_default();
        kind.0 += 1;
        if memory.normal.is_none() && memory.black_mist.is_none() {
            continue;
        }
        kind.1 += 1;
        by_asset.insert(asset.clone(), memory);
        with_id += 1;
        normal += usize::from(memory.normal.is_some());
        black_mist += usize::from(memory.black_mist.is_some());
        retired += usize::from(memory.retired);
        match catalog.steam_item_defs.get(asset) {
            Some(file) if *file == memory => same += 1,
            Some(_) => differ += 1,
            None => file_missing += 1,
        }
    }
    let file_only = catalog
        .steam_item_defs
        .keys()
        .filter(|a| !assets.values().any(|v| v == *a))
        .count();
    println!(
        "存档系统字典 {} 个定义：内存中有编号 {with_id}（普通 {normal}，黑雾 {black_mist}，停用 {retired}）；\
         与文件路线一致 {same}，不一致 {differ}，文件路线缺失 {file_missing}，只在文件路线 {file_only}",
        assets.len()
    );
    let names: BTreeMap<i64, &str> = connection
        .catalog()
        .constants(EnumKind::ItemType)
        .iter()
        .map(|(n, v)| (*v, n.as_str()))
        .collect();
    for (kind, (total, with_id)) in &by_type {
        let name = names.get(&i64::from(*kind)).copied().unwrap_or("?");
        println!("  物品类型 {kind}（{name}）：定义 {total}，有编号 {with_id}");
    }
    Ok(by_asset)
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
