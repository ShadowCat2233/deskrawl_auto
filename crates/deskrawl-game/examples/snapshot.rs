//! 只读连接运行中的游戏并输出快照 JSON（`docs/game-spec.md` 第 3.3 节），或按规则文档计算预览
//! （`docs/core-spec.md` 第 5 节）并打印摘要。
//!
//! ```text
//! cargo run -p deskrawl-game --example snapshot -- [--game <游戏目录>] [--pid <PID>] [--out <文件>]
//!     [--diagnostics] [--rules <rules.json> [--preview-out <文件>] [--catalog-cache <文件>]]
//! ```
//!
//! 不指定 `--game` 时经 Steam 库查找游戏目录；不指定 `--pid` 时要求恰好一个游戏进程。
//! `--diagnostics` 在标准错误输出运行时类型的定位来源。
//! 给出 `--rules` 时在标准输出打印预览摘要（不再打印快照 JSON，`--out` 仍会写出快照），
//! 摘要中的物品名与词条名取自物品目录的默认语言；`--preview-out` 把完整预览 JSON 写入文件。
//! `--catalog-cache` 指定物品目录缓存文件（应位于本地数据目录，内容来自游戏文件，
//! 不要放进仓库）；不指定时每次从游戏资源文件重建。

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use deskrawl_core::{
    EnumCatalog, ItemCatalog, Outcome, Preview, RuleSet, SlotPreview, label_preview,
    observed_capacity, preview,
};
use deskrawl_game::GameConnection;
use deskrawl_game::runtime::LocateSource;

const USAGE: &str = "用法：snapshot [--game <游戏目录>] [--pid <PID>] [--out <文件>] [--diagnostics] [--rules <rules.json> [--preview-out <文件>] [--catalog-cache <文件>]]";
const MAX_LISTED_SLOTS: usize = 40;

struct Args {
    game: Option<PathBuf>,
    pid: Option<u32>,
    out: Option<PathBuf>,
    diagnostics: bool,
    rules: Option<PathBuf>,
    preview_out: Option<PathBuf>,
    catalog_cache: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut parsed = Args {
        game: None,
        pid: None,
        out: None,
        diagnostics: false,
        rules: None,
        preview_out: None,
        catalog_cache: None,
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
            Some("--rules") => {
                parsed.rules = Some(PathBuf::from(args.next().ok_or("--rules 缺少参数")?));
            }
            Some("--preview-out") => {
                parsed.preview_out =
                    Some(PathBuf::from(args.next().ok_or("--preview-out 缺少参数")?));
            }
            Some("--catalog-cache") => {
                parsed.catalog_cache = Some(PathBuf::from(
                    args.next().ok_or("--catalog-cache 缺少参数")?,
                ));
            }
            _ => return Err(format!("无法识别的参数：{}", arg.to_string_lossy())),
        }
    }
    if parsed.preview_out.is_some() && parsed.rules.is_none() {
        return Err("--preview-out 需要同时给出 --rules".to_owned());
    }
    if parsed.catalog_cache.is_some() && parsed.rules.is_none() {
        return Err("--catalog-cache 需要同时给出 --rules".to_owned());
    }
    Ok(parsed)
}

fn yes_no(b: bool) -> &'static str {
    if b { "是" } else { "否" }
}

fn container_label(slot: &SlotPreview) -> &'static str {
    match slot.container {
        deskrawl_core::ContainerKind::Inventory => "背包",
        deskrawl_core::ContainerKind::Storage => "仓库",
    }
}

fn describe_item(slot: &SlotPreview) -> String {
    let name = |n: &deskrawl_core::Named| n.name.clone().unwrap_or_else(|| n.value.to_string());
    let Some(definition) = &slot.item.definition else {
        return "物品定义缺失".to_owned();
    };
    let title = slot
        .name
        .clone()
        .unwrap_or_else(|| name(&definition.item_type));
    match &slot.item.instance {
        Some(instance) => {
            let labels: Vec<String> = instance
                .affixes
                .iter()
                .map(|a| a.stat_label.clone().unwrap_or_else(|| name(&a.stat)))
                .collect();
            format!(
                "{title} {} {} 级，{} 条词条（{}）",
                name(&instance.rarity),
                instance.item_level,
                instance.affixes.len(),
                labels.join("、")
            )
        }
        None => format!(
            "{title} {} ×{}",
            name(&definition.base_rarity),
            slot.item.count
        ),
    }
}

fn print_summary(result: &Preview, rules: &RuleSet, capacity: &[(String, u32)]) {
    let names: std::collections::BTreeMap<&str, &str> = rules
        .rules
        .iter()
        .map(|r| (r.id.as_str(), r.name.as_str()))
        .collect();
    println!(
        "预览：快照完整 {}，允许写操作 {}，规则 {} 条（参与判定 {} 条）",
        yes_no(result.complete),
        yes_no(result.write_allowed),
        rules.rules.len(),
        result.per_rule.len()
    );
    for invalid in &result.invalid_rules {
        println!(
            "无效规则 {}：{}",
            invalid.rule_id,
            invalid.reasons.join("；")
        );
    }
    for count in &result.per_rule {
        println!(
            "规则 {}（{}）：单独命中 {}，未知 {}",
            count.rule_id,
            names.get(count.rule_id.as_str()).unwrap_or(&""),
            count.matched,
            count.unknown
        );
    }
    let t = result.totals;
    println!(
        "合计：命中 {}，未知 {}，无规则命中 {}，计划写操作 {}",
        t.matched, t.unknown, t.no_match, t.planned_writes
    );
    let listed: Vec<&SlotPreview> = result
        .slots
        .iter()
        .filter(|s| s.outcome != Outcome::NoMatch)
        .collect();
    for slot in listed.iter().take(MAX_LISTED_SLOTS) {
        let rule = slot.rule_id.as_deref().unwrap_or("-");
        let detail = match slot.outcome {
            Outcome::Match => format!(
                "命中 {rule}，动作 {}{}",
                slot.action.map_or("-", |a| a.as_str()),
                if slot.planned { "，计划写入" } else { "" }
            ),
            _ => {
                let reasons = slot
                    .explanations
                    .iter()
                    .find(|e| e.rule_id == rule)
                    .map(|e| e.reasons.join("；"))
                    .unwrap_or_default();
                format!("未知（{rule}）：{reasons}")
            }
        };
        println!(
            "  {} #{}：{}；{}",
            container_label(slot),
            slot.index,
            describe_item(slot),
            detail
        );
    }
    if listed.len() > MAX_LISTED_SLOTS {
        println!("  …… 另有 {} 格未列出", listed.len() - MAX_LISTED_SLOTS);
    }
    let capacity: Vec<String> = capacity.iter().map(|(k, v)| format!("{k}={v}")).collect();
    println!("各品质观察到的最多词条数：{}", capacity.join("，"));
}

/// 加载物品目录用于显示名；失败时只提示，预览按 M5a 输出。
fn load_items(connection: &GameConnection, cache: Option<&Path>) -> Option<ItemCatalog> {
    match connection.item_catalog(cache) {
        Ok(load) => {
            if let Some(err) = &load.cache_error {
                eprintln!("物品目录缓存未写入：{err}");
            }
            Some(load.catalog)
        }
        Err(err) => {
            eprintln!("物品目录不可用，预览不含显示名：{err}");
            None
        }
    }
}

fn run_rules(
    path: &Path,
    preview_out: Option<&Path>,
    core: &deskrawl_core::Snapshot,
    catalog: &EnumCatalog,
    items: Option<&ItemCatalog>,
) -> Result<bool, Box<dyn std::error::Error>> {
    let text = std::fs::read_to_string(path)?;
    let rules = match RuleSet::from_json_str(&text).and_then(|r| r.compile(catalog).map(|c| (r, c)))
    {
        Ok(pair) => pair,
        Err(errors) => {
            eprintln!("规则文档有 {} 处错误：", errors.len());
            for error in errors {
                eprintln!("  {error}");
            }
            return Ok(false);
        }
    };
    let (rules, compiled) = rules;
    let mut result = preview(core, &compiled, catalog);
    if let Some(items) = items {
        result = label_preview(result, items, None);
    }
    let capacity: Vec<(String, u32)> = observed_capacity(core, catalog).into_iter().collect();
    print_summary(&result, &rules, &capacity);
    if let Some(out) = preview_out {
        std::fs::write(out, serde_json::to_string_pretty(&result)? + "\n")?;
    }
    Ok(true)
}

fn run(args: &Args) -> Result<bool, Box<dyn std::error::Error>> {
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
    match (&args.out, &args.rules) {
        (Some(path), _) => std::fs::write(path, json + "\n")?,
        (None, None) => println!("{json}"),
        (None, Some(_)) => {}
    }
    match &args.rules {
        Some(rules) => {
            let items = load_items(&connection, args.catalog_cache.as_deref());
            run_rules(
                rules,
                args.preview_out.as_deref(),
                &snapshot.to_core(),
                connection.catalog(),
                items.as_ref(),
            )
        }
        None => Ok(true),
    }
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
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(err) => {
            eprintln!("错误：{err}");
            ExitCode::FAILURE
        }
    }
}
