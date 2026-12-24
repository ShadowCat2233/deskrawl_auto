//! 把快照与仓库外的参考观察数据按 `uid` 比对（`docs/game-spec.md` 第 3.6、3.7 节）。
//!
//! ```text
//! cargo run -p deskrawl-game --example compare_reference -- --reference <参考文件> [--snapshot <快照文件>] [--game <游戏目录>] [--pid <PID>]
//! ```
//!
//! 不指定 `--snapshot` 时只读连接游戏现场读取。两边都存在的物品逐项比较 `index`、`count`、
//! `item_level`、`rarity`、`locked` 与全部词条的 `stat`/`kind`/`value`（按位相等或差值不超过
//! 1e-6），并列出只在一边出现的物品。有任何不一致时以非零状态退出。参考数据只用于核对。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

use deskrawl_game::GameConnection;
use serde_json::Value;

const USAGE: &str = "用法：compare_reference --reference <参考文件> [--snapshot <快照文件>] [--game <游戏目录>] [--pid <PID>]";
const TOLERANCE: f64 = 1e-6;

type BoxError = Box<dyn std::error::Error>;

struct Args {
    reference: PathBuf,
    snapshot: Option<PathBuf>,
    game: Option<PathBuf>,
    pid: Option<u32>,
}

fn parse_args() -> Result<Args, String> {
    let (mut reference, mut snapshot, mut game, mut pid) = (None, None, None, None);
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .ok_or(format!("{} 缺少参数", arg.to_string_lossy()))
        };
        match arg.to_str() {
            Some("--reference") => reference = Some(PathBuf::from(value()?)),
            Some("--snapshot") => snapshot = Some(PathBuf::from(value()?)),
            Some("--game") => game = Some(PathBuf::from(value()?)),
            Some("--pid") => {
                pid = Some(
                    value()?
                        .to_str()
                        .and_then(|v| v.parse().ok())
                        .ok_or("--pid 需要一个整数")?,
                );
            }
            _ => return Err(format!("无法识别的参数：{}", arg.to_string_lossy())),
        }
    }
    Ok(Args {
        reference: reference.ok_or("必须指定 --reference")?,
        snapshot,
        game,
        pid,
    })
}

/// 一条词条：`(属性, 数值类型, 数值)`。
type Affix = (Option<i64>, Option<i64>, Option<f64>);

/// 归一化后的物品，便于两边比较。
#[derive(Debug, Clone)]
struct Item {
    container: String,
    index: Option<i64>,
    count: Option<i64>,
    item_level: Option<i64>,
    rarity: Option<i64>,
    locked: Option<bool>,
    affixes: Option<Vec<Affix>>,
}

/// 没有 `uid`（或为空串）的格子：按 `(容器, index)` 记录数量。
type Unkeyed = BTreeMap<(String, i64), Option<i64>>;

fn uid_of(slot: &Value) -> Option<&str> {
    slot["uid"].as_str().filter(|u| !u.is_empty())
}

fn unkeyed(document: &Value) -> Unkeyed {
    let mut out = Unkeyed::new();
    for (name, container) in document["containers"].as_object().into_iter().flatten() {
        for slot in container["slots"].as_array().into_iter().flatten() {
            if uid_of(slot).is_none()
                && let Some(index) = slot["index"].as_i64()
            {
                out.insert((name.clone(), index), slot["count"].as_i64());
            }
        }
    }
    out
}

fn from_snapshot(snapshot: &Value) -> Result<BTreeMap<String, Item>, BoxError> {
    let mut out = BTreeMap::new();
    let containers = snapshot["containers"]
        .as_object()
        .ok_or("快照缺少 containers")?;
    for (name, container) in containers {
        for slot in container["slots"].as_array().into_iter().flatten() {
            let Some(uid) = uid_of(slot) else {
                continue;
            };
            let instance = &slot["instance"];
            let affixes = instance["affixes"].as_array().map(|list| {
                list.iter()
                    .map(|a| (a["stat"].as_i64(), a["kind"].as_i64(), a["value"].as_f64()))
                    .collect()
            });
            out.insert(
                uid.to_owned(),
                Item {
                    container: name.clone(),
                    index: slot["index"].as_i64(),
                    count: slot["count"].as_i64(),
                    item_level: instance["item_level"].as_i64(),
                    rarity: instance["rarity"].as_i64(),
                    locked: instance["locked"].as_bool(),
                    affixes,
                },
            );
        }
    }
    Ok(out)
}

fn from_reference(reference: &Value) -> Result<BTreeMap<String, Item>, BoxError> {
    let mut out = BTreeMap::new();
    let containers = reference["containers"]
        .as_object()
        .ok_or("参考文件缺少 containers")?;
    for (name, container) in containers {
        for slot in container["slots"].as_array().into_iter().flatten() {
            let Some(uid) = uid_of(slot) else {
                continue;
            };
            let affixes = slot["affixes"].as_array().map(|list| {
                list.iter()
                    .map(|a| (a[0].as_i64(), a[1].as_i64(), a[2].as_f64()))
                    .collect()
            });
            out.insert(
                uid.to_owned(),
                Item {
                    container: name.clone(),
                    index: slot["index"].as_i64(),
                    count: slot["count"].as_i64(),
                    item_level: slot["item_level"].as_i64(),
                    rarity: slot["rarity"].as_i64(),
                    locked: slot["locked"].as_bool(),
                    affixes,
                },
            );
        }
    }
    Ok(out)
}

fn values_agree(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.to_bits() == b.to_bits() || (a - b).abs() <= TOLERANCE,
        (None, None) => true,
        _ => false,
    }
}

fn differences(ours: &Item, theirs: &Item) -> Vec<String> {
    let mut diffs = Vec::new();
    let mut field = |name: &str, a: String, b: String| {
        if a != b {
            diffs.push(format!("{name}：快照 {a}，参考 {b}"));
        }
    };
    field(
        "container",
        ours.container.clone(),
        theirs.container.clone(),
    );
    field(
        "index",
        format!("{:?}", ours.index),
        format!("{:?}", theirs.index),
    );
    field(
        "count",
        format!("{:?}", ours.count),
        format!("{:?}", theirs.count),
    );
    field(
        "item_level",
        format!("{:?}", ours.item_level),
        format!("{:?}", theirs.item_level),
    );
    field(
        "rarity",
        format!("{:?}", ours.rarity),
        format!("{:?}", theirs.rarity),
    );
    field(
        "locked",
        format!("{:?}", ours.locked),
        format!("{:?}", theirs.locked),
    );
    let empty = Vec::new();
    let a = ours.affixes.as_ref().unwrap_or(&empty);
    let b = theirs.affixes.as_ref().unwrap_or(&empty);
    if a.len() != b.len() {
        diffs.push(format!("词条数：快照 {}，参考 {}", a.len(), b.len()));
    }
    for (i, (x, y)) in a.iter().zip(b).enumerate() {
        if x.0 != y.0 || x.1 != y.1 || !values_agree(x.2, y.2) {
            diffs.push(format!("第 {i} 条词条：快照 {x:?}，参考 {y:?}"));
        }
    }
    diffs
}

fn run(args: &Args) -> Result<bool, BoxError> {
    let reference: Value = serde_json::from_str(&std::fs::read_to_string(&args.reference)?)?;
    let snapshot: Value = match &args.snapshot {
        Some(path) => serde_json::from_str(&std::fs::read_to_string(path)?)?,
        None => {
            let mut connection = GameConnection::connect(args.game.as_deref(), args.pid)?;
            serde_json::to_value(connection.snapshot()?)?
        }
    };
    println!(
        "快照时间 {}（complete = {}），参考时间 {}",
        snapshot["captured_at"], snapshot["complete"], reference["captured_at"]
    );
    let ours = from_snapshot(&snapshot)?;
    let theirs = from_reference(&reference)?;
    let mut agree = 0;
    let mut disagree = Vec::new();
    for (uid, theirs_item) in &theirs {
        if let Some(our_item) = ours.get(uid) {
            let diffs = differences(our_item, theirs_item);
            if diffs.is_empty() {
                agree += 1;
            } else {
                disagree.push((uid.clone(), diffs));
            }
        }
    }
    let only_ours: Vec<&String> = ours.keys().filter(|u| !theirs.contains_key(*u)).collect();
    let only_theirs: Vec<&String> = theirs.keys().filter(|u| !ours.contains_key(*u)).collect();
    let both = agree + disagree.len();
    let affixes: usize = theirs
        .iter()
        .filter(|(u, _)| ours.contains_key(*u))
        .map(|(_, i)| i.affixes.as_ref().map_or(0, Vec::len))
        .sum();
    println!(
        "快照物品 {}，参考物品 {}，两边都有 {both}",
        ours.len(),
        theirs.len()
    );
    println!(
        "一致 {agree} / {both}（{:.1}%），比较了 {affixes} 条词条",
        if both == 0 {
            0.0
        } else {
            agree as f64 * 100.0 / both as f64
        }
    );
    for (uid, diffs) in &disagree {
        println!("不一致 {uid}：");
        for d in diffs {
            println!("    {d}");
        }
    }
    for uid in &only_ours {
        let i = &ours[*uid];
        println!("只在快照中：{uid}（{} 第 {:?} 格）", i.container, i.index);
    }
    for uid in &only_theirs {
        let i = &theirs[*uid];
        println!("只在参考中：{uid}（{} 第 {:?} 格）", i.container, i.index);
    }

    // 无 uid 的可堆叠物品无法按 uid 关联，只按格子位置比较数量（仅供参考，不计入上面的比例）。
    let (a, b) = (unkeyed(&snapshot), unkeyed(&reference));
    let same = a.iter().filter(|(k, v)| b.get(*k) == Some(*v)).count();
    println!(
        "无 uid 的格子：快照 {}，参考 {}，同位置同数量 {same}",
        a.len(),
        b.len()
    );
    for (key, count) in &a {
        match b.get(key) {
            Some(other) if other == count => {}
            Some(other) => println!("  {}#{}：数量 快照 {count:?}，参考 {other:?}", key.0, key.1),
            None => println!("  {}#{}：只在快照中", key.0, key.1),
        }
    }
    for key in b.keys().filter(|k| !a.contains_key(*k)) {
        println!("  {}#{}：只在参考中", key.0, key.1);
    }
    Ok(disagree.is_empty())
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
