//! M11b-2b 实机单件搬运验收（`docs/m11b-spec.md` 第 4.3 节）：只对本地单人角色使用。
//!
//! 流程：读取游戏文件识别条目并生成带 `moves` 的 `actions.json` → 读一次只读快照（执行前）
//! → 通过 `deskrawl-executor.dll` 安装钩子并 `Arm` → 发送一条 `MoveSlot` 命令 → 卸载会话
//! → 再读一次快照（执行后）→ 输出前后差异 JSON。
//!
//! 只发送一条命令、不重试；不写存档、不模拟输入。写操作前请另行备份游戏存档目录（D-016）。
//!
//! ```text
//! cargo run -p deskrawl-app --example move_acceptance -- \
//!   --dll target/debug/deskrawl_executor.dll \
//!   --direction storage-to-inventory --from 0 --to 0 --count 5
//! ```
//!
//! `--direction`：`inventory-to-storage`（`gku`）、`storage-to-inventory`（`gkv`）、
//! `storage-to-storage`（`gkm`）。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, UNIX_EPOCH};

use deskrawl_app::{Executor, SendOutcome, Win32Executor};
use deskrawl_exec_proto::{ArmPayload, Command, MoveDirection, Outcome, Request, adapter_digest};
use deskrawl_game::snapshot::ContainerSnapshot;
use deskrawl_game::{GameConnection, GameInstall, GameModel, discover_executor_entries};
use serde_json::{Value, json};

type BoxError = Box<dyn std::error::Error>;

const DEFAULT_ADAPTER: &str = "acceptance-m11b-2b";
const CLAIM_TIMEOUT: Duration = Duration::from_secs(2);
const DONE_TIMEOUT: Duration = Duration::from_secs(15);

struct Args {
    game: Option<PathBuf>,
    dll: PathBuf,
    adapter: String,
    direction: MoveDirection,
    from: u32,
    to: u32,
    count: u32,
}

fn parse_args() -> Result<Args, BoxError> {
    let mut game = None;
    let mut dll = None;
    let mut adapter = DEFAULT_ADAPTER.to_owned();
    let mut direction = None;
    let mut from = None;
    let mut to = None;
    let mut count = None;
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = |name: &str| -> Result<String, BoxError> {
            it.next().ok_or_else(|| format!("{name} 需要一个值").into())
        };
        match arg.as_str() {
            "--game" => game = Some(PathBuf::from(value("--game")?)),
            "--dll" => dll = Some(PathBuf::from(value("--dll")?)),
            "--adapter" => adapter = value("--adapter")?,
            "--direction" => {
                direction = Some(match value("--direction")?.as_str() {
                    "inventory-to-storage" => MoveDirection::InventoryToStorage,
                    "storage-to-inventory" => MoveDirection::StorageToInventory,
                    "storage-to-storage" => MoveDirection::StorageToStorage,
                    other => return Err(format!("未知方向 {other}").into()),
                })
            }
            "--from" => from = Some(value("--from")?.parse::<u32>()?),
            "--to" => to = Some(value("--to")?.parse::<u32>()?),
            "--count" => count = Some(value("--count")?.parse::<u32>()?),
            other => return Err(format!("未知参数 {other}").into()),
        }
    }
    Ok(Args {
        game,
        dll: dll.ok_or("缺少 --dll")?,
        adapter,
        direction: direction.ok_or("缺少 --direction")?,
        from: from.ok_or("缺少 --from")?,
        to: to.ok_or("缺少 --to")?,
        count: count.ok_or("缺少 --count")?,
    })
}

fn slot_map(container: &ContainerSnapshot) -> BTreeMap<u32, Value> {
    container
        .slots
        .iter()
        .map(|slot| {
            let value = json!({
                "count": slot.count,
                "asset": slot.item.as_ref().and_then(|i| i.asset.clone()),
                "item_type": slot.item.as_ref().map(|i| i.item_type),
                "slot_locked": slot.slot_locked,
                "has_uid": slot.uid.is_some(),
            });
            (u32::try_from(slot.index).unwrap_or(u32::MAX), value)
        })
        .collect()
}

fn diff(before: &BTreeMap<u32, Value>, after: &BTreeMap<u32, Value>) -> Vec<Value> {
    let mut out = Vec::new();
    for &index in before.keys().chain(after.keys()) {
        let (a, b) = (before.get(&index), after.get(&index));
        if a == b {
            continue;
        }
        out.push(json!({
            "index": index,
            "before": a.cloned().unwrap_or(Value::Null),
            "after": b.cloned().unwrap_or(Value::Null),
        }));
    }
    out.sort_by_key(|v| v["index"].as_u64().unwrap_or(0));
    out.dedup_by_key(|v| v["index"].as_u64().unwrap_or(0));
    out
}

fn outcome_label(outcome: Outcome) -> String {
    match outcome {
        Outcome::Ok => "ok".to_owned(),
        Outcome::NoOp => "no_op".to_owned(),
        Outcome::NotStarted => "not_started".to_owned(),
        Outcome::Failed(reason) => format!("failed({reason:?})"),
        Outcome::Unknown => "unknown".to_owned(),
        Outcome::Refused(reason) => format!("refused({reason:?})"),
    }
}

fn request(command: Command, adapter: &str, deadline_ms: u64) -> Request {
    Request {
        command,
        adapter_digest: adapter_digest(adapter),
        // 0 表示背包一致性由宿主只读核对（D-024）；组件在生产实现中读不到摘要，不能填非零值。
        expected_signature: 0,
        deadline_ms,
    }
}

fn run(args: &Args) -> Result<Value, BoxError> {
    let install = GameInstall::locate(args.game.as_deref())?;
    let model = GameModel::load(&install)?;
    let entries = discover_executor_entries(&model)?;
    let actions = entries.to_actions_file()?;
    let meta = std::fs::metadata(&install.game_assembly)?;
    let mtime = meta
        .modified()?
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "GameAssembly.dll 修改时间早于 Unix 纪元")?
        .as_secs();
    let mtime = i64::try_from(mtime)?;
    let payload = ArmPayload::from_actions(&args.adapter, meta.len(), mtime, &actions)?;

    let mut conn = GameConnection::connect(args.game.as_deref(), None)?;
    let pid = conn.pid();
    let before_snapshot = conn.snapshot()?;
    let inv_before = slot_map(&before_snapshot.containers.inventory);
    let sto_before = slot_map(&before_snapshot.containers.storage);

    let executor = Win32Executor::new();
    let mut session = executor.open_session(pid, &args.dll)?;

    let arm = session.send(
        &request(
            Command::Arm(payload),
            &args.adapter,
            executor.monotonic_ms().saturating_add(5_000),
        ),
        CLAIM_TIMEOUT,
        DONE_TIMEOUT,
    )?;
    let (arm_note, arm_ok) = match arm {
        SendOutcome::Responded(r) => {
            let ok = r.outcome == Outcome::Ok;
            (
                json!({
                    "outcome": outcome_label(r.outcome),
                    "exception": r.exception,
                    "component_version": format!("{}.{}.{}", r.component_version.major, r.component_version.minor, r.component_version.patch),
                    "main_thread_ok": r.main_thread_ok,
                    "callback_thread_id": r.callback_thread_id,
                    "window_thread_id": r.window_thread_id,
                }),
                ok,
            )
        }
        other => (json!({"send": format!("{other:?}")}), false),
    };

    let mut move_note = Value::Null;
    if arm_ok {
        let move_command = Command::MoveSlot {
            direction: args.direction,
            from: args.from,
            to: args.to,
            count: args.count,
        };
        let outcome = session.send(
            &request(
                move_command,
                &args.adapter,
                executor.monotonic_ms().saturating_add(10_000),
            ),
            CLAIM_TIMEOUT,
            DONE_TIMEOUT,
        )?;
        move_note = match outcome {
            SendOutcome::Responded(r) => json!({
                "outcome": outcome_label(r.outcome),
                "exception": r.exception,
                "armed_after": r.armed,
                "elapsed_us": r.elapsed_us,
                "before_signature": r.before_signature,
                "after_signature": r.after_signature,
            }),
            other => json!({"send": format!("{other:?}")}),
        };
    }

    let close = session.close();
    let close_note = json!({
        "unload_ok": close.unload_ok,
        "module_gone": close.module_gone,
        "detail": close.detail,
    });

    let after_snapshot = conn.snapshot()?;
    let inv_after = slot_map(&after_snapshot.containers.inventory);
    let sto_after = slot_map(&after_snapshot.containers.storage);

    Ok(json!({
        "pid": pid,
        "adapter": args.adapter,
        "direction": format!("{:?}", args.direction),
        "from": args.from,
        "to": args.to,
        "count": args.count,
        "before_complete": before_snapshot.complete,
        "before_issues": before_snapshot.issues,
        "after_complete": after_snapshot.complete,
        "after_issues": after_snapshot.issues,
        "arm": arm_note,
        "move": move_note,
        "close": close_note,
        "inventory_changed": diff(&inv_before, &inv_after),
        "storage_changed": diff(&sto_before, &sto_after),
    }))
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("参数错误：{err}");
            return ExitCode::from(2);
        }
    };
    match run(&args) {
        Ok(value) => {
            match serde_json::to_string_pretty(&value) {
                Ok(text) => println!("{text}"),
                Err(err) => {
                    eprintln!("输出序列化失败：{err}");
                    return ExitCode::FAILURE;
                }
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("错误：{err}");
            ExitCode::FAILURE
        }
    }
}
