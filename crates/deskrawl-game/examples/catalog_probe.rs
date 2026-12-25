//! M5b 物品目录探针（`docs/catalog-spike.md`、`docs/catalog-spec.md`）：在本机游戏上统计物品目录的覆盖情况。
//!
//! ```text
//! cargo run -p deskrawl-game --example catalog_probe -- [--game <游戏目录>] [--pid <PID>]
//!     [--no-live] [--samples <N>]
//! ```
//!
//! - 文件路线：解析资源文件，输出物品定义数、有显示名的数量、语言、属性名覆盖，并抽样打印。
//! - 内存路线（游戏运行且未给出 `--no-live` 时）：经 [`GameConnection`] 只读连接游戏，
//!   报告辅助类型（存档系统、本地化管理器）的识别结果，把内存中的本地化表与文件路线交叉核对，
//!   并统计快照中的物品有多少得到资源名与显示名。
//!
//! 输出中的游戏文本只打印到控制台，不写入任何文件。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

use deskrawl_core::ItemCatalog;
use deskrawl_game::assets::{CLASS_MONO_BEHAVIOUR, SerializedFile};
use deskrawl_game::item_catalog::{
    CatalogBuild, CatalogInputs, DATA_DIR, LocalizationTable, build_item_catalog,
    serialized_file_paths,
};
use deskrawl_game::process::find_game_process;
use deskrawl_game::script_layout::FieldShape;
use deskrawl_game::{GameConnection, GameInstall, GameModel, LogicalKey, enum_catalog, identify};

type Error = Box<dyn std::error::Error>;

const USAGE: &str =
    "用法：catalog_probe [--game <游戏目录>] [--pid <PID>] [--no-live] [--samples <N>]";
const CHINESE: &str = "Chinese (Simplified)";
const ENGLISH: &str = "English";
const FIELD_PUBLIC: u16 = 0x0006;
const FIELD_ACCESS_MASK: u16 = 0x0007;
const FIELD_INIT_ONLY: u16 = 0x0020;
const FIELD_NOT_SERIALIZED: u16 = 0x0080;
const TYPE_SERIALIZABLE: u32 = 0x2000;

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
        samples: 10,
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

fn name_in(catalog: &ItemCatalog, asset: &str, language: &str) -> String {
    catalog
        .definitions
        .get(asset)
        .and_then(|d| d.get(language))
        .cloned()
        .unwrap_or_else(|| "（无）".to_owned())
}

fn report_files(install: &GameInstall) -> Result<(), Error> {
    println!("== 资源文件 ==");
    for path in serialized_file_paths(&install.root.join(DATA_DIR))? {
        let file = SerializedFile::open(&path)?;
        let behaviours = file
            .objects
            .iter()
            .filter(|o| o.class_id == CLASS_MONO_BEHAVIOUR)
            .count();
        println!(
            "{}：格式版本 {}，Unity {}，平台 {}，类型树 {}，对象 {}（MonoBehaviour {}），外部文件 {}",
            path.file_name().and_then(|n| n.to_str()).unwrap_or("?"),
            file.version,
            file.unity_version,
            file.target_platform,
            if file.has_type_tree {
                "有"
            } else {
                "无（已裁剪）"
            },
            file.objects.len(),
            behaviours,
            file.externals.len()
        );
    }
    Ok(())
}

fn report_catalog(build: &CatalogBuild, stat_constants: &[(String, i64)], samples: usize) {
    let catalog = &build.catalog;
    let enums_stat = stat_constants.len();
    println!("\n== 文件路线：物品目录 ==");
    let s = &build.stats;
    println!(
        "资源文件 {}，本地化表 {}，键 {}（跨表重复 {}）",
        s.files, s.sheets, s.keys, s.duplicate_keys
    );
    println!(
        "语言 {} 种：{}",
        catalog.languages.len(),
        catalog.languages.join("、")
    );
    println!(
        "默认语言 {:?}；组合显示名：解锁 {}，远古 {}；组合字段未解析 {}；备用表 {}",
        catalog.default_language(),
        s.composed_unlock,
        s.composed_ancient,
        s.unresolved_links,
        s.fallback_table
    );
    let total = catalog.definitions.len();
    let named = |language: &str| {
        catalog
            .definitions
            .values()
            .filter(|d| d.contains_key(language))
            .count()
    };
    let mut per_file: BTreeMap<&str, usize> = BTreeMap::new();
    for (file, _) in build.locations.values() {
        *per_file.entry(file.as_str()).or_default() += 1;
    }
    println!(
        "物品定义 {total}（资源名重复 {}），分布 {:?}",
        s.duplicate_definitions, per_file
    );
    println!(
        "有显示名：任一语言 {}，简体中文 {}，英文 {}",
        catalog
            .definitions
            .values()
            .filter(|d| !d.is_empty())
            .count(),
        named(CHINESE),
        named(ENGLISH)
    );
    println!(
        "属性枚举常量 {enums_stat}，有显示名 {}（简体中文 {}）",
        catalog.stat_names.len(),
        catalog
            .stat_names
            .values()
            .filter(|t| t.contains_key(CHINESE))
            .count()
    );
    let unnamed_stats: Vec<&str> = stat_constants
        .iter()
        .map(|(n, _)| n.as_str())
        .filter(|n| !catalog.stat_names.contains_key(*n))
        .collect();
    println!("无显示名的属性常量：{}", unnamed_stats.join("、"));
    let missing: Vec<&str> = catalog
        .definitions
        .iter()
        .filter(|(_, d)| d.is_empty())
        .map(|(k, _)| k.as_str())
        .take(samples)
        .collect();
    println!(
        "无显示名的物品（前 {}）：{}",
        missing.len(),
        missing.join("、")
    );
    for (asset, d) in catalog.definitions.iter().take(samples) {
        let (file, path_id) = build.locations.get(asset).cloned().unwrap_or_default();
        println!(
            "  {asset}（{file}:{path_id}）→ {} / {}",
            d.get(CHINESE).map_or("（无）", String::as_str),
            d.get(ENGLISH).map_or("（无）", String::as_str)
        );
    }
    for (stat, t) in catalog.stat_names.iter().take(samples) {
        println!(
            "  属性 {stat} → {} / {}",
            t.get(CHINESE).map_or("（无）", String::as_str),
            t.get(ENGLISH).map_or("（无）", String::as_str)
        );
    }
    for kind in deskrawl_game::item_catalog::LABELLED_KINDS {
        let labels = catalog.enum_labels.get(&kind);
        println!(
            "{}显示名 {} 个",
            kind.label(),
            labels.map_or(0, BTreeMap::len)
        );
        for (constant, t) in labels.into_iter().flatten().take(samples) {
            println!(
                "  {constant} → {} / {}",
                t.get(CHINESE).map_or("（无）", String::as_str),
                t.get(ENGLISH).map_or("（无）", String::as_str)
            );
        }
    }
}

/// 物品定义各实例字段是否满足 Unity 序列化条件（公开、非只读、非 NonSerialized），
/// 以及字段类型是否为 `[Serializable]`，作为“能否由 metadata 推导序列化布局”的证据。
fn report_layout(model: &GameModel, definition: u32) -> Result<(), Error> {
    println!("\n== 物品定义字段的序列化条件（metadata） ==");
    let mut public = 0;
    let mut other = Vec::new();
    let mut custom_types = Vec::new();
    for field in model.fields(definition)? {
        if field.is_static || field.is_const {
            continue;
        }
        let ty = model.il2cpp_type(field.type_index)?;
        let access = ty.attrs & FIELD_ACCESS_MASK;
        if access == FIELD_PUBLIC && ty.attrs & (FIELD_INIT_ONLY | FIELD_NOT_SERIALIZED) == 0 {
            public += 1;
        } else {
            other.push(format!("{}(attrs=0x{:X})", field.name, ty.attrs));
        }
        let element = model.element_type(&ty)?.unwrap_or(ty);
        if let Some(def) = model.type_definition_of(&element)? {
            let td = model.metadata().type_definition(def)?;
            let info = model.type_info(def)?;
            if !td.is_enum() && info.image.as_deref() == Some("Assembly-CSharp.dll") {
                custom_types.push(format!(
                    "{}{}",
                    info.full_name,
                    if td.flags & TYPE_SERIALIZABLE != 0 {
                        "[Serializable]"
                    } else {
                        ""
                    }
                ));
            }
        }
    }
    println!(
        "公开且可序列化的实例字段 {public}，其他 {}：{}",
        other.len(),
        other.join("、")
    );
    custom_types.sort();
    custom_types.dedup();
    println!("引用的游戏自定义类型：{}", custom_types.join("、"));
    Ok(())
}

/// 由 metadata 推导的各物品定义脚本的序列化布局（`?` 表示形状无法推导）。
fn report_script_layouts(inputs: &CatalogInputs) {
    println!("\n== 物品定义脚本的序列化布局（metadata 推导） ==");
    println!("显示名组合字段：{:?}", inputs.display);
    for ((class, _, _), layout) in &inputs.scripts {
        let fields: Vec<String> = layout
            .fields
            .iter()
            .map(|(name, shape)| match shape {
                Some(FieldShape::Fixed(n)) => format!("{name}:{n}"),
                Some(FieldShape::Array(n)) => format!("{name}:[{n}]"),
                Some(FieldShape::OpaqueArray) => format!("{name}:[?]"),
                None => format!("{name}:?"),
            })
            .collect();
        println!("{class}：{}", fields.join(" "));
    }
}

/// 内存中的本地化表与文件路线的物品名逐语言比对（只比较以资源名为键的普通物品）。
fn compare_localization(table: &LocalizationTable, catalog: &ItemCatalog) {
    for language in table.languages() {
        let (mut same, mut differ, mut absent) = (0, 0, 0);
        for (asset, names) in &catalog.definitions {
            match (table.contains(asset), names.get(language)) {
                (true, Some(name)) if table.localize(asset, language) == *name => same += 1,
                (true, Some(_)) => differ += 1,
                _ => absent += 1,
            }
        }
        println!(
            "内存本地化表 {language}：物品名与文件路线一致 {same}，不一致 {differ}，任一侧缺失或为组合名 {absent}"
        );
    }
}

fn report_live(args: &Args, install: &GameInstall, catalog: &ItemCatalog) -> Result<(), Error> {
    println!("\n== 内存路线（只读，经 GameConnection） ==");
    let pid = find_game_process(args.pid)?;
    let mut connection = GameConnection::connect(Some(&install.root), Some(pid))?;
    for aux in [connection.save_system(), connection.localization_manager()] {
        match aux {
            Ok(aux) => {
                let t = aux.ty();
                println!(
                    "{}：{}.{}（token 0x{:08X}），静态字段 {}，物品字典字段 {:?}，当前语言字段 {:?}",
                    t.what,
                    t.namespace,
                    t.name,
                    t.token,
                    t.static_field.name,
                    t.instance_field.as_ref().map(|f| &f.name),
                    t.language_field.as_ref().map(|f| &f.name)
                );
            }
            Err(reason) => println!("辅助类型不可用：{reason}"),
        }
    }
    match connection.read_localization() {
        Ok((table, current)) => {
            println!(
                "本地化管理器：{} 种语言，{} 个键，当前语言 {current:?}",
                table.languages().len(),
                table.keys().count()
            );
            compare_localization(&table, catalog);
        }
        Err(err) => println!("本地化管理器读取失败：{err}"),
    }

    let snapshot = connection.snapshot()?;
    for issue in &snapshot.issues {
        println!("快照问题：{issue}");
    }
    let language = catalog.default_language().unwrap_or(ENGLISH).to_owned();
    let (mut total, mut with_asset, mut in_catalog, mut named, mut listed) = (0, 0, 0, 0, 0);
    for (container, label) in [
        (&snapshot.containers.inventory, "背包"),
        (&snapshot.containers.storage, "仓库"),
    ] {
        for slot in &container.slots {
            let Some(item) = &slot.item else { continue };
            total += 1;
            let Some(asset) = &item.asset else { continue };
            with_asset += 1;
            if catalog.definitions.contains_key(asset) {
                in_catalog += 1;
            }
            if catalog.item_name(asset, &language).is_some() {
                named += 1;
            }
            if listed < args.samples {
                listed += 1;
                println!(
                    "  {label} #{}：{asset} → {} / {}",
                    slot.index,
                    name_in(catalog, asset, &language),
                    name_in(catalog, asset, ENGLISH)
                );
            }
        }
    }
    println!(
        "快照中有物品的格子 {total}：有资源名 {with_asset}，在物品目录中 {in_catalog}，有 {language} 显示名 {named}"
    );
    Ok(())
}

fn run(args: &Args) -> Result<(), Error> {
    let install = GameInstall::locate(args.game.as_deref())?;
    report_files(&install)?;
    let model = GameModel::load(&install)?;
    let logical = identify(&model)?;
    let enums = enum_catalog(&model, &logical)?;
    let build = build_item_catalog(&install, &model, &logical, &enums)?;
    report_catalog(
        &build,
        enums.constants(deskrawl_core::EnumKind::Stat),
        args.samples,
    );
    let definition = logical
        .get(LogicalKey::ItemDefinition)
        .ok_or("缺少物品定义")?;
    report_layout(&model, definition)?;
    report_script_layouts(&CatalogInputs::from_model(&model, &logical, &enums)?);
    if args.live {
        if let Err(err) = report_live(args, &install, &build.catalog) {
            println!("内存路线未完成：{err}");
        }
    } else {
        println!("\n已跳过内存路线（--no-live）");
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
