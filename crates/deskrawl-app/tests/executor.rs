//! 进程内执行器宿主集成测试（`docs/executor-spec.md` 第 8 节）。
//!
//! 全部使用假 `Executor` 与虚构夹具，不触及任何真实游戏进程或文件。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use deskrawl_app::{
    CloseReport, EXECUTOR_DLL, EXECUTOR_SHA256, ExecError, ExecSession, Executor, SendOutcome,
};
use deskrawl_core::ContainerKind;
use deskrawl_exec_proto::{
    ActionsFile, Command, ComponentVersion, FailureReason, Outcome as ProtoOutcome, RefusedReason,
    Request, Response,
};
use serde_json::{Value, json};
use support::{Harness, TempDir, signed_package, unreachable_steam};

#[derive(Default)]
struct FakeExecutor {
    mouse_down: AtomicBool,
    window_err: Mutex<Option<String>>,
    verify_err: Mutex<Option<String>>,
    open_err: Mutex<Option<String>>,
    commands: Mutex<Vec<Command>>,
    expected_sigs: Mutex<Vec<u64>>,
    close_calls: AtomicUsize,
    script: Mutex<Vec<Result<SendOutcome, ExecError>>>,
}

impl FakeExecutor {
    fn ok_response(outcome: ProtoOutcome, a: i32, b: i32) -> Response {
        Response {
            outcome,
            returned_a: a,
            returned_b: b,
            main_thread_ok: true,
            armed: true,
            managed_armed: false,
            m14_armed: false,
            m16_armed: false,
            result: None,
            callback_thread_id: 100,
            window_thread_id: 100,
            elapsed_us: 42,
            component_version: ComponentVersion {
                major: 0,
                minor: 1,
                patch: 0,
            },
            before_signature: 0,
            after_signature: 0,
            exception: None,
        }
    }

    fn push(&self, outcome: Result<SendOutcome, ExecError>) {
        self.script.lock().unwrap().push(outcome);
    }

    fn take_next(&self) -> Result<SendOutcome, ExecError> {
        let mut s = self.script.lock().unwrap();
        if s.is_empty() {
            Ok(SendOutcome::Responded(Self::ok_response(
                ProtoOutcome::Ok,
                1,
                0,
            )))
        } else {
            s.remove(0)
        }
    }
}

struct FakeSession {
    exec: Arc<FakeExecutor>,
}

impl ExecSession for FakeSession {
    fn send(
        &mut self,
        request: &Request,
        _claim_timeout: Duration,
        _done_timeout: Duration,
    ) -> Result<SendOutcome, ExecError> {
        self.exec
            .commands
            .lock()
            .unwrap()
            .push(request.command.clone());
        self.exec
            .expected_sigs
            .lock()
            .unwrap()
            .push(request.expected_signature);
        self.exec.take_next()
    }

    fn close(self: Box<Self>) -> CloseReport {
        self.exec.close_calls.fetch_add(1, Ordering::SeqCst);
        CloseReport {
            unload_ok: true,
            module_gone: Some(true),
            detail: None,
        }
    }
}

struct SharedFakeExecutor(Arc<FakeExecutor>);

impl Executor for SharedFakeExecutor {
    fn mouse_left_down(&self) -> bool {
        self.0.mouse_down.load(Ordering::SeqCst)
    }

    fn monotonic_ms(&self) -> u64 {
        1_000
    }

    fn window_available(&self, _pid: u32) -> Result<(), ExecError> {
        if let Some(err) = self.0.window_err.lock().unwrap().clone() {
            return Err(ExecError::Hook(err));
        }
        Ok(())
    }

    fn verify_dll(&self, executable: &Path) -> Result<(PathBuf, String), ExecError> {
        if let Some(err) = self.0.verify_err.lock().unwrap().clone() {
            return Err(ExecError::Dll(err));
        }
        Ok((
            executable.parent().unwrap().join(EXECUTOR_DLL),
            "0".repeat(64),
        ))
    }

    fn open_session(&self, _pid: u32, _dll_path: &Path) -> Result<Box<dyn ExecSession>, ExecError> {
        if let Some(err) = self.0.open_err.lock().unwrap().clone() {
            return Err(ExecError::Hook(err));
        }
        Ok(Box::new(FakeSession {
            exec: Arc::clone(&self.0),
        }))
    }
}

fn fixture_actions(with_reads: bool) -> ActionsFile {
    let reads = if with_reads {
        r#",
  "reads": {
    "save_busy": {
      "class": { "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "Archivist" },
      "static_field": "Instance",
      "field_offset": 49
    }
  }"#
    } else {
        ""
    };
    let json = format!(
        r#"{{
  "schema": 1,
  "executor": [
    {{
      "key": "salvage_all_by_rarity",
      "class": {{ "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "ScrapWorks" }},
      "method": {{ "token": 100663297, "static": true, "params": ["Fixture.Tier"], "returns": "System.Int32" }},
      "rva": 4096,
      "code_sha256_16": "00112233445566778899aabbccddeeff",
      "receiver": null,
      "args": [0, 1, 2, 3]
    }},
    {{
      "key": "merchant_sell_all",
      "class": {{ "image": "Fixture.Game.dll", "namespace": "", "name": "TraderPanel" }},
      "method": {{ "token": 100663298, "static": false, "params": [], "returns": "System.Void" }},
      "rva": 8192,
      "code_sha256_16": "ffeeddccbbaa99887766554433221100",
      "receiver": {{
        "class": {{ "image": "Fixture.Game.dll", "namespace": "", "name": "TraderPanel" }},
        "static_field": "Current"
      }},
      "args": []
    }},
    {{
      "key": "storage_deposit_all",
      "class": {{ "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "Vault" }},
      "method": {{ "token": 100663299, "static": false, "params": [], "returns": "System.ValueTuple<System.Int32,System.Int32>" }},
      "rva": 12288,
      "code_sha256_16": "0123456789abcdef0123456789abcdef",
      "receiver": {{
        "class": {{ "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "Vault" }},
        "static_field": "Shared"
      }},
      "args": []
    }}
  ]{reads}
}}"#
    );
    ActionsFile::parse(json.as_bytes()).unwrap()
}

fn setup(name: &str) -> (Harness, Arc<FakeExecutor>) {
    let dir = TempDir::new(name);
    let game_dir = dir.path().join("fake-game");
    fs::create_dir_all(&game_dir).unwrap();
    fs::write(game_dir.join("GameAssembly.dll"), b"fake-game-assembly").unwrap();
    let install_dir = dir.path().join("install");
    fs::create_dir_all(&install_dir).unwrap();
    fs::write(install_dir.join(EXECUTOR_DLL), b"fake-dll").unwrap();
    fs::write(
        install_dir.join(EXECUTOR_SHA256),
        format!("{}  {EXECUTOR_DLL}\n", "0".repeat(64)),
    )
    .unwrap();

    let fake = Arc::new(FakeExecutor::default());
    let h = Harness::start_with_executor(
        dir,
        false,
        unreachable_steam(),
        Some(Arc::new(SharedFakeExecutor(Arc::clone(&fake)))),
    );
    *h.backend.game_dir_override.lock().unwrap() = Some(game_dir);
    *h.backend.local_actions.lock().unwrap() = Some(Ok(fixture_actions(true)));
    h.connect();
    (h, fake)
}

#[test]
fn auto_execute_enable_requires_confirm_risk_and_logs() {
    let (h, _fake) = setup("exec-confirm-risk");
    let resp = h.post(
        "/api/v1/managed",
        &json!({ "settings": { "auto_execute": true } }),
    );
    resp.assert_error(400, "invalid_request");

    let resp = h.post(
        "/api/v1/managed",
        &json!({ "settings": { "auto_execute": true }, "confirm_risk": true }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
    assert_eq!(resp.json()["settings"]["auto_execute"], true);

    // 已经开启时，更新其他字段且保持开启不重复要求 confirm_risk。
    let resp = h.post(
        "/api/v1/managed",
        &json!({ "settings": { "auto_execute": true, "await_timeout_minutes": 15 } }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());

    let logs = h.get("/api/v1/logs?category=managed").json();
    let found = logs["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["event"] == "auto_execute_enabled");
    assert!(found, "应写入 auto_execute_enabled 操作日志：{logs}");
}

#[test]
fn drag_confirm_endpoint_updates_state() {
    let (h, _fake) = setup("exec-drag-confirm");
    assert_eq!(h.get("/api/v1/managed").json()["drag_confirmed"], false);
    let resp = h.post(
        "/api/v1/managed/drag-confirm",
        &json!({ "confirmed": true }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
    assert_eq!(resp.json()["drag_confirmed"], true);

    // 显式撤销拖拽确认。
    let resp = h.post(
        "/api/v1/managed/drag-confirm",
        &json!({ "confirmed": false }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
    assert_eq!(resp.json()["drag_confirmed"], false);

    // 再次确认后启动再停止，应清除拖拽确认。
    h.post(
        "/api/v1/managed/drag-confirm",
        &json!({ "confirmed": true }),
    );
    let resp = h.post("/api/v1/managed/run", &json!({}));
    assert_eq!(resp.status, 200, "{}", resp.text());
    let resp = h.post("/api/v1/managed/stop", &json!({ "rollback": false }));
    assert_eq!(resp.status, 200, "{}", resp.text());
    assert_eq!(resp.json()["drag_confirmed"], false);
}

#[test]
fn external_package_without_actions_refuses_executor_without_fallback() {
    let (h, _fake) = setup("exec-pkg-no-actions");
    // 本机模式有 local_actions，应为 available。
    let status = h.get("/api/v1/managed").json()["executor_status"].clone();
    assert_eq!(status["status"], "available", "{status}");

    // 加载外部适配包（没有 actions.json），严格拒绝启用，不回退 local_actions。
    let (source, pubkey) = signed_package(h.dir.path(), "no-actions-key");
    let resp = h.post(
        "/api/v1/adapt/trust",
        &json!({ "action": "add", "id": "no-actions-key", "label": "test", "public_key": pubkey, "confirm": true }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
    *h.backend.game_dir_override.lock().unwrap() = None;
    let resp = h.post(
        "/api/v1/adapt",
        &json!({ "action": "load", "source": source }),
    );
    assert_eq!(resp.status, 202, "{}", resp.text());
    let op_done = support::wait_until(Duration::from_secs(10), || {
        h.get("/api/v1/state").json()["operation"]["status"] != "running"
    });
    assert!(op_done, "adapt load 应在超时内完成");
    let adapt = h.get("/api/v1/adapt").json();
    assert_eq!(adapt["source"], "package", "{adapt}");

    let status = h.get("/api/v1/managed").json()["executor_status"].clone();
    assert_eq!(status["status"], "unavailable", "{status}");
    assert!(
        status["reason"]["detail"]
            .as_str()
            .unwrap()
            .contains("actions.json"),
        "{status}"
    );
}

#[test]
fn dry_run_probes_without_backup_and_writes_exec_receipt() {
    let (h, fake) = setup("exec-dry-run");
    fake.push(Ok(SendOutcome::Responded(FakeExecutor::ok_response(
        ProtoOutcome::Ok,
        0,
        0,
    ))));
    let resp = h.post(
        "/api/v1/managed/executor",
        &json!({ "action": "deposit", "mode": "dry_run" }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
    let body = resp.json();
    assert_eq!(body["result"]["outcome"], "no_op");
    let receipt = &body["receipt"];
    assert_eq!(receipt["kind"], "executor");
    assert_eq!(receipt["source"], "executor");
    assert_eq!(receipt["signature_checked_by"], "host");
    assert_eq!(receipt["backup"], Value::Null);
    assert_eq!(receipt["unload_ok"], true);
    assert_eq!(receipt["module_gone"], true);
    let cmds = fake.commands.lock().unwrap();
    assert_eq!(cmds.len(), 1);
    assert!(matches!(cmds[0], Command::Probe));
    assert_eq!(fake.close_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn test_mode_checks_constraints_backs_up_writes_expected_sig_zero_and_isolates_m7() {
    let (h, fake) = setup("exec-test-mode");
    // 未确认拖拽：拒绝。
    let resp = h.post(
        "/api/v1/managed/executor",
        &json!({ "action": "deposit", "mode": "test" }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
    assert_eq!(resp.json()["result"]["outcome"], "refused");
    assert!(fake.commands.lock().unwrap().is_empty());

    h.post(
        "/api/v1/managed/drag-confirm",
        &json!({ "confirmed": true }),
    );

    // 非存入被拒绝。
    let resp = h.post(
        "/api/v1/managed/executor",
        &json!({ "action": "sell", "mode": "test" }),
    );
    assert_eq!(resp.json()["result"]["outcome"], "refused");

    // 默认背包有 2 件未锁定物品（0 和 3）：test 拒绝。
    let resp = h.post(
        "/api/v1/managed/executor",
        &json!({ "action": "deposit", "mode": "test" }),
    );
    assert_eq!(resp.json()["result"]["outcome"], "refused");
    assert!(
        resp.json()["result"]["detail"]
            .as_str()
            .unwrap()
            .contains("1 件未锁定物品")
    );

    // 锁定 0 号格后恰有 1 件未锁定物品（3 号格）：成功执行。
    h.backend
        .locks
        .lock()
        .unwrap()
        .insert((ContainerKind::Inventory, 0), true);
    fake.push(Ok(SendOutcome::Responded(FakeExecutor::ok_response(
        ProtoOutcome::Ok,
        0,
        0,
    )))); // Arm
    fake.push(Ok(SendOutcome::Responded(FakeExecutor::ok_response(
        ProtoOutcome::Ok,
        1,
        0,
    )))); // DepositAll
    let resp = h.post(
        "/api/v1/managed/executor",
        &json!({ "action": "deposit", "mode": "test" }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
    let body = resp.json();
    assert_eq!(body["result"]["outcome"], "ok");
    assert_eq!(body["result"]["returned"], json!([1, 0]));
    assert!(body["receipt"]["backup"].is_object(), "test 模式应备份存档");
    assert_eq!(body["receipt"]["unload_ok"], true);
    assert_eq!(
        *fake.expected_sigs.lock().unwrap(),
        vec![0, 0],
        "D-024：向共享内存写 expected_signature = 0"
    );
    assert_eq!(fake.close_calls.load(Ordering::SeqCst), 1);

    // apply 模式在 API 上被拒绝。
    let resp = h.post(
        "/api/v1/managed/executor",
        &json!({ "action": "deposit", "mode": "apply" }),
    );
    resp.assert_error(400, "invalid_request");

    // 鼠标左键按下时拒绝执行。
    fake.mouse_down.store(true, Ordering::SeqCst);
    let resp = h.post(
        "/api/v1/managed/executor",
        &json!({ "action": "deposit", "mode": "test" }),
    );
    assert_eq!(resp.json()["result"]["outcome"], "refused");
    assert!(
        resp.json()["result"]["detail"]
            .as_str()
            .unwrap()
            .contains("鼠标左键")
    );
    fake.mouse_down.store(false, Ordering::SeqCst);

    // TimedOut -> Unknown + check_game: true，且仍执行 Unload。
    fake.push(Ok(SendOutcome::Responded(FakeExecutor::ok_response(
        ProtoOutcome::Ok,
        0,
        0,
    )))); // Arm
    fake.push(Ok(SendOutcome::TimedOut)); // DepositAll timeout
    let resp = h.post(
        "/api/v1/managed/executor",
        &json!({ "action": "deposit", "mode": "test" }),
    );
    let body = resp.json();
    assert_eq!(body["result"]["outcome"], "unknown");
    assert_eq!(body["receipt"]["check_game"], true);
    assert_eq!(fake.close_calls.load(Ordering::SeqCst), 2);

    // NotClaimed -> NotStarted。
    fake.push(Ok(SendOutcome::Responded(FakeExecutor::ok_response(
        ProtoOutcome::Ok,
        0,
        0,
    )))); // Arm
    fake.push(Ok(SendOutcome::NotClaimed));
    let resp = h.post(
        "/api/v1/managed/executor",
        &json!({ "action": "deposit", "mode": "test" }),
    );
    assert_eq!(resp.json()["result"]["outcome"], "not_started");
    assert_eq!(fake.close_calls.load(Ordering::SeqCst), 3);

    // Failed。
    fake.push(Ok(SendOutcome::Responded(FakeExecutor::ok_response(
        ProtoOutcome::Ok,
        0,
        0,
    )))); // Arm
    fake.push(Ok(SendOutcome::Responded(FakeExecutor::ok_response(
        ProtoOutcome::Failed(FailureReason::ManagedException),
        0,
        0,
    ))));
    let resp = h.post(
        "/api/v1/managed/executor",
        &json!({ "action": "deposit", "mode": "test" }),
    );
    assert_eq!(resp.json()["result"]["outcome"], "failed");

    // Refused。
    fake.push(Ok(SendOutcome::Responded(FakeExecutor::ok_response(
        ProtoOutcome::Ok,
        0,
        0,
    )))); // Arm
    fake.push(Ok(SendOutcome::Responded(FakeExecutor::ok_response(
        ProtoOutcome::Refused(RefusedReason::SaveBusy),
        0,
        0,
    ))));
    let resp = h.post(
        "/api/v1/managed/executor",
        &json!({ "action": "deposit", "mode": "test" }),
    );
    assert_eq!(resp.json()["result"]["outcome"], "refused");
}

#[test]
fn manual_executor_rejects_while_managed_active_and_checks_salvage_args() {
    let (h, _fake) = setup("exec-busy-and-args");

    // 未知/不在 actions.json args 列表中的分解品质被拒绝。
    let resp = h.post(
        "/api/v1/managed/executor",
        &json!({ "action": "salvage", "rarity": "RarityLegend", "mode": "dry_run" }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
    assert_eq!(resp.json()["result"]["outcome"], "refused");
    assert!(
        resp.json()["result"]["detail"]
            .as_str()
            .unwrap()
            .contains("参数列表"),
        "{}",
        resp.text()
    );

    // 添加一条启用规则并设为不在城镇，使托管稳定停留在 active 的 Observing 状态，此时手动执行器必须返回 409 busy。
    let revision = h.get("/api/v1/rules").json()["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    let rule = json!({
        "id": "keep-none",
        "name": "高阶保留",
        "enabled": true,
        "action": "lock",
        "filter": {
            "containers": [], "item_types": [], "equip_slots": [],
            "rarities": ["TierGrand"], "classes": [],
            "level": {"min": 999, "max": null}, "locked": null, "ancient": null
        },
        "stats": [],
        "min_hits": 0
    });
    assert_eq!(
        h.post(
            "/api/v1/rules/save",
            &json!({ "rule": rule, "expected_revision": revision }),
        )
        .status,
        200
    );
    *h.backend.area.lock().unwrap() = Some("Combat".to_owned());
    let resp = h.post("/api/v1/managed/run", &json!({}));
    assert_eq!(resp.status, 200, "{}", resp.text());
    let resp = h.post(
        "/api/v1/managed/executor",
        &json!({ "action": "deposit", "mode": "dry_run" }),
    );
    resp.assert_error(409, "busy");
    let _ = h.post("/api/v1/managed/stop", &json!({ "rollback": false }));
    *h.backend.area.lock().unwrap() = None;
}

#[test]
fn managed_apply_sets_bulk_applied_before_without_affecting_m7_applied() {
    let (h, fake) = setup("exec-managed-apply-isolation");
    // 添加一条启用但不命中当前背包物品的规则（计划 0 锁直接进入提交点）。
    let revision = h.get("/api/v1/rules").json()["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    let no_match_rule = json!({
        "id": "keep-none",
        "name": "高阶保留",
        "enabled": true,
        "action": "lock",
        "filter": {
            "containers": [], "item_types": [], "equip_slots": [],
            "rarities": ["TierGrand"], "classes": [],
            "level": {"min": 999, "max": null}, "locked": null, "ancient": null
        },
        "stats": [],
        "min_hits": 0
    });
    let resp = h.post(
        "/api/v1/rules/save",
        &json!({ "rule": no_match_rule, "expected_revision": revision }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());

    // 开启自动执行（存入）并确认未拖拽；计划 0 锁直接进入提交点。
    let resp = h.post(
        "/api/v1/managed",
        &json!({
            "settings": { "action": "deposit", "auto_execute": true },
            "confirm_risk": true
        }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
    h.post(
        "/api/v1/managed/drag-confirm",
        &json!({ "confirmed": true }),
    );
    assert_eq!(
        h.get("/api/v1/managed").json()["bulk_applied_before"],
        false
    );

    // 脚本：Arm 成功 + DepositAll 成功（返回存入 2 格）。
    fake.push(Ok(SendOutcome::Responded(FakeExecutor::ok_response(
        ProtoOutcome::Ok,
        0,
        0,
    ))));
    fake.push(Ok(SendOutcome::Responded(FakeExecutor::ok_response(
        ProtoOutcome::Ok,
        2,
        0,
    ))));

    let resp = h.post("/api/v1/managed/run", &json!({}));
    assert_eq!(resp.status, 200, "{}", resp.text());

    // 等待托管执行一次 DepositAll 并置位 bulk_applied_before。
    let done = support::wait_until(Duration::from_secs(10), || {
        h.get("/api/v1/managed").json()["bulk_applied_before"] == true
    });
    assert!(done, "托管自动执行存入成功后应置位 bulk_applied_before");

    let _ = h.post("/api/v1/managed/stop", &json!({ "rollback": false }));

    // M7 锁定仍必须被视为首次（单件限制隔离）：对 2 个格子发 apply 应被 first_apply_single 拒绝。
    let snap = h.get("/api/v1/game/snapshot").json();
    let inv = snap["snapshot"]["containers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["kind"] == "inventory")
        .unwrap();
    let items: Vec<Value> = inv["slots"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["item"].is_object())
        .take(2)
        .map(|s| {
            json!({
                "container": "inventory",
                "index": s["index"],
                "uid_digest": s["uid_digest"],
            })
        })
        .collect();
    assert_eq!(items.len(), 2);
    let resp = h.post(
        "/api/v1/inventory/lock",
        &json!({
            "mode": "apply",
            "items": items,
        }),
    );
    resp.assert_error(400, "first_apply_single");
}
