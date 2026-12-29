//! M11b-3 第 5.2 节：分区配置、搬运预演、备份执行与回执集成测试。
//!
//! 全部使用假 `Executor` 与虚构夹具，不触及任何真实游戏进程或文件。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use deskrawl_app::{
    CloseReport, EXECUTOR_DLL, EXECUTOR_SHA256, ExecError, ExecSession, Executor, SendOutcome,
};
use deskrawl_core::{Affix, ContainerKind, Instance, InstanceState, ItemDef, Slot};
use deskrawl_exec_proto::{
    ActionsFile, Command, ComponentVersion, Outcome as ProtoOutcome, Request, Response,
};
use deskrawl_game::{StoragePage, StorageState};
use serde_json::{Value, json};
use support::{FakeBackend, Harness, TempDir, unreachable_steam};

fn response(outcome: ProtoOutcome) -> Response {
    Response {
        outcome,
        returned_a: 0,
        returned_b: 0,
        main_thread_ok: true,
        armed: true,
        managed_armed: false,
        m14_armed: false,
        m16_armed: false,
        result: None,
        callback_thread_id: 10,
        window_thread_id: 10,
        elapsed_us: 50,
        component_version: ComponentVersion {
            major: 0,
            minor: 2,
            patch: 0,
        },
        before_signature: 0,
        after_signature: 0,
        exception: None,
    }
}

#[derive(Default)]
struct FakeExec {
    backend: Mutex<Option<Arc<FakeBackend>>>,
    commands: Mutex<Vec<Command>>,
    script: Mutex<VecDeque<Result<SendOutcome, ExecError>>>,
    opens: AtomicUsize,
    closes: AtomicUsize,
    mouse_down: AtomicBool,
    mutate: AtomicBool,
    wrong_count: AtomicBool,
}

impl FakeExec {
    fn move_count(&self) -> usize {
        self.commands
            .lock()
            .unwrap()
            .iter()
            .filter(|command| matches!(command, Command::MoveSlot { .. }))
            .count()
    }

    fn take_next(&self) -> Result<SendOutcome, ExecError> {
        self.script
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Ok(SendOutcome::Responded(response(ProtoOutcome::Ok))))
    }
}

struct FakeSession {
    exec: Arc<FakeExec>,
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
        if let Command::MoveSlot {
            direction,
            from,
            to,
            count,
        } = request.command
            && self.exec.mutate.load(Ordering::SeqCst)
        {
            let applied = if self.exec.wrong_count.load(Ordering::SeqCst) {
                1.min(count)
            } else {
                count
            };
            let backend = self.exec.backend.lock().unwrap().clone();
            if let Some(backend) = backend {
                let _ = backend.apply_move(direction, from, to, applied);
            }
        }
        self.exec.take_next()
    }

    fn close(self: Box<Self>) -> CloseReport {
        self.exec.closes.fetch_add(1, Ordering::SeqCst);
        CloseReport {
            unload_ok: true,
            module_gone: Some(true),
            detail: None,
        }
    }
}

struct SharedExec(Arc<FakeExec>);

impl Executor for SharedExec {
    fn mouse_left_down(&self) -> bool {
        self.0.mouse_down.load(Ordering::SeqCst)
    }

    fn monotonic_ms(&self) -> u64 {
        10_000
    }

    fn window_available(&self, _pid: u32) -> Result<(), ExecError> {
        Ok(())
    }

    fn verify_dll(&self, executable: &Path) -> Result<(PathBuf, String), ExecError> {
        Ok((
            executable.parent().unwrap().join(EXECUTOR_DLL),
            "0".repeat(64),
        ))
    }

    fn open_session(&self, _pid: u32, _dll_path: &Path) -> Result<Box<dyn ExecSession>, ExecError> {
        self.0.opens.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(FakeSession {
            exec: Arc::clone(&self.0),
        }))
    }
}

fn actions_json() -> String {
    r#"{
  "schema": 1,
  "executor": [
    {
      "key": "salvage_all_by_rarity",
      "class": { "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "ScrapWorks" },
      "method": { "token": 100663297, "static": true, "params": ["Fixture.Tier"], "returns": "System.Int32" },
      "rva": 4096,
      "code_sha256_16": "00112233445566778899aabbccddeeff",
      "receiver": null,
      "args": [0, 1, 2, 3]
    },
    {
      "key": "merchant_sell_all",
      "class": { "image": "Fixture.Game.dll", "namespace": "", "name": "TraderPanel" },
      "method": { "token": 100663298, "static": false, "params": [], "returns": "System.Void" },
      "rva": 8192,
      "code_sha256_16": "ffeeddccbbaa99887766554433221100",
      "receiver": {
        "class": { "image": "Fixture.Game.dll", "namespace": "", "name": "TraderPanel" },
        "static_field": "Current"
      },
      "args": []
    },
    {
      "key": "storage_deposit_all",
      "class": { "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "Vault" },
      "method": { "token": 100663299, "static": false, "params": [], "returns": "System.ValueTuple<System.Int32,System.Int32>" },
      "rva": 12288,
      "code_sha256_16": "0123456789abcdef0123456789abcdef",
      "receiver": {
        "class": { "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "Vault" },
        "static_field": "Shared"
      },
      "args": []
    }
  ],
  "reads": {
    "save_busy": {
      "class": { "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "Archivist" },
      "static_field": "Instance",
      "field_offset": 49
    }
  },
  "moves": [
    {
      "key": "move_inventory_to_storage",
      "class": { "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "Vault" },
      "method": { "token": 100663300, "static": false, "params": ["System.Int32", "System.Int32", "System.Int32"], "returns": "System.Boolean" },
      "rva": 16384,
      "code_sha256_16": "0123456789abcdef0123456789abcdef",
      "receiver": { "class": { "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "Vault" }, "static_field": "Shared" },
      "args": []
    },
    {
      "key": "move_storage_to_inventory",
      "class": { "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "Vault" },
      "method": { "token": 100663301, "static": false, "params": ["System.Int32", "System.Int32", "System.Int32"], "returns": "System.Boolean" },
      "rva": 16385,
      "code_sha256_16": "0123456789abcdef0123456789abcdef",
      "receiver": { "class": { "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "Vault" }, "static_field": "Shared" },
      "args": []
    },
    {
      "key": "move_storage_to_storage",
      "class": { "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "Vault" },
      "method": { "token": 100663302, "static": false, "params": ["System.Int32", "System.Int32", "System.Int32"], "returns": "System.Void" },
      "rva": 16386,
      "code_sha256_16": "0123456789abcdef0123456789abcdef",
      "receiver": { "class": { "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "Vault" }, "static_field": "Shared" },
      "args": []
    }
  ]
}"#
    .to_owned()
}

fn setup(name: &str) -> (Harness, Arc<FakeExec>) {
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

    let fake = Arc::new(FakeExec::default());
    fake.mutate.store(true, Ordering::SeqCst);
    let executor: Arc<dyn Executor> = Arc::new(SharedExec(Arc::clone(&fake)));
    let h = Harness::start_with_executor(dir, false, unreachable_steam(), Some(executor));
    *h.backend.game_dir_override.lock().unwrap() = Some(game_dir);
    let actions = ActionsFile::parse(actions_json().as_bytes()).unwrap();
    actions.validate().unwrap();
    *h.backend.local_actions.lock().unwrap() = Some(Ok(actions));
    *h.backend.storage_capacity.lock().unwrap() = Some(400);
    *h.backend.inventory_capacity.lock().unwrap() = Some(60);
    *fake.backend.lock().unwrap() = Some(h.backend.clone());
    h.connect();
    (h, fake)
}

fn item_slot(
    index: u32,
    count: i32,
    asset: &str,
    item_type: i32,
    max_stack: i32,
    locked: bool,
    with_uid: bool,
) -> Slot {
    Slot {
        index,
        count,
        uid: if with_uid {
            Some(format!("uid-{index}"))
        } else {
            None
        },
        slot_locked: locked,
        item: Some(ItemDef {
            asset: Some(asset.to_owned()),
            item_type,
            equip_slot: if item_type == 3 { 1 } else { 0 },
            base_rarity: 1,
            class_mask: 0,
            max_stack,
        }),
        instance: if with_uid {
            InstanceState::Present(Instance {
                item_level: 10,
                rarity: 1,
                locked: false,
                affixes: vec![Affix {
                    stat: 1,
                    kind: 0,
                    value: Some(12.0),
                }],
                upgrade_level: None,
                is_ancient: None,
                is_black_mist: None,
            })
        } else {
            InstanceState::None
        },
        issues: Vec::new(),
    }
}

fn gem(index: u32, count: i32) -> Slot {
    item_slot(index, count, "gem_amber", 6, 99, false, false)
}

fn blade(index: u32) -> Slot {
    item_slot(index, 1, "blade_alpha", 3, 1, false, true)
}

/// 4 页、每页 50 格的布局；`unlocked` 中的页解锁。
fn set_layout(h: &Harness, page_count: u32, page_size: u32, unlocked: &[u32]) {
    let capacity = page_count * page_size;
    *h.backend.storage_capacity.lock().unwrap() = Some(capacity);
    let pages = (0..page_count)
        .map(|index| StoragePage {
            index,
            unlocked: unlocked.contains(&index),
            used: 0,
            free: 0,
        })
        .collect();
    *h.backend.storage_state.lock().unwrap() = Some(StorageState {
        capacity,
        page_size,
        page_count,
        selected_page: 0,
        pages,
        issues: Vec::new(),
    });
}

fn confirm_drag(h: &Harness) {
    let resp = h.post(
        "/api/v1/managed/drag-confirm",
        &json!({ "confirmed": true }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
}

fn put(h: &Harness, path: &str, body: &Value) -> support::Response {
    let text = body.to_string();
    h.send("PUT", path, Some(text.as_bytes()))
}

fn put_zones(h: &Harness, zones: &Value) -> Value {
    let resp = put(h, "/api/v1/storage/zones", &json!({ "zones": zones }));
    assert_eq!(resp.status, 200, "{}", resp.text());
    resp.json()
}

#[test]
fn preview_rejects_non_stackable_multi_count_slot() {
    let (h, fake) = setup("transfer-nonstack-count2");
    // 实机符文 HunterSetRune1_1 静态 max_stack=1，但格内 count=2 且无 uid。
    *h.backend.storage_slots.lock().unwrap() = Some(vec![item_slot(
        250,
        2,
        "HunterSetRune1_1",
        5,
        1,
        false,
        false,
    )]);
    let resp = preview(&h, "withdraw", json!([250]));
    assert_eq!(resp.status, 400, "{}", resp.text());
    assert_eq!(resp.json()["error"]["code"], "invalid_request");

    confirm_drag(&h);
    let exec = execute(&h, "withdraw", json!([250]), &"0".repeat(64));
    assert_eq!(exec.status, 400, "{}", exec.text());
    assert_eq!(exec.json()["error"]["code"], "invalid_request");
    assert_eq!(fake.opens.load(Ordering::SeqCst), 0);

    // 该格仅作为目标容器中的已有格（不被选中搬运）时，不应阻塞其它格子的计划。
    *h.backend.inventory_slots.lock().unwrap() = Some(vec![gem(3, 5)]);
    let ok_resp = preview(&h, "deposit", json!([3]));
    assert_eq!(ok_resp.status, 200, "{}", ok_resp.text());
}

fn preview(h: &Harness, direction: &str, indices: Value) -> support::Response {
    h.post(
        "/api/v1/storage/transfer/preview",
        &json!({ "direction": direction, "indices": indices }),
    )
}

fn execute(h: &Harness, direction: &str, indices: Value, hash: &str) -> support::Response {
    h.post(
        "/api/v1/storage/transfer/execute",
        &json!({
            "direction": direction,
            "indices": indices,
            "confirm": true,
            "plan_hash": hash,
        }),
    )
}

fn unlock_and_seed_transfer(h: &Harness) {
    *h.backend.inventory_slots.lock().unwrap() = Some(vec![gem(3, 5)]);
    *h.backend.storage_slots.lock().unwrap() = Some(Vec::new());
    set_layout(h, 4, 50, &[0, 1]);
    confirm_drag(h);
}

#[test]
fn storage_get_returns_layout_zones_and_flags() {
    let (h, _fake) = setup("transfer-get");
    let value = h.get("/api/v1/storage").json();
    assert_eq!(value["layout"]["page_count"], 8);
    assert_eq!(value["layout"]["capacity"], 400);
    assert_eq!(value["zones"]["gem"], 0);
    assert_eq!(value["zones"]["equipment"], 0);
    assert_eq!(value["drag_confirmed"], false);
    assert_eq!(value["allow_online"], false);

    let (disconnected, _) = {
        let dir = TempDir::new("transfer-get-disconnected");
        let h = Harness::start_with_executor(dir, false, unreachable_steam(), None);
        (h, ())
    };
    disconnected
        .get("/api/v1/storage")
        .assert_error(409, "not_connected");
}

#[test]
fn zones_put_validates_and_persists() {
    let (h, _fake) = setup("zones-put");
    let current_rev = h.get("/api/v1/storage").json()["revision"]
        .as_str()
        .unwrap()
        .to_owned();

    for body in [
        json!({ "zones": {} }),
        json!({ "zones": { "bogus": 0 } }),
        json!({ "zones": { "gem": "0" } }),
        json!({ "zones": { "gem": -1 } }),
    ] {
        put(&h, "/api/v1/storage/zones", &body).assert_error(400, "invalid_request");
    }
    // 超出当前页数的页号在保存时拒绝。
    put(
        &h,
        "/api/v1/storage/zones",
        &json!({ "zones": { "gem": 8 } }),
    )
    .assert_error(400, "invalid_request");
    // 过期 revision 冲突。
    put(
        &h,
        "/api/v1/storage/zones",
        &json!({ "zones": { "gem": 1 }, "expected_revision": "stale" }),
    )
    .assert_error(409, "conflict");

    let value = put_zones(&h, &json!({ "gem": 2, "equipment": 3 }));
    assert_eq!(value["zones"]["gem"], 2);
    assert_eq!(value["zones"]["material"], 0, "未提交的分区保持原值");
    assert_ne!(value["revision"], json!(current_rev));

    let settings = h.get("/api/v1/settings").json();
    assert_eq!(settings["settings"]["storage"]["zones"]["gem"], 2);
    assert_eq!(settings["settings"]["storage"]["zones"]["equipment"], 3);
    let storage = h.get("/api/v1/storage").json();
    assert_eq!(storage["zones"]["gem"], 2);
    assert_eq!(storage["revision"], value["revision"]);

    // 持久化到磁盘：重启应用状态后仍保留（直接重新加载 settings 校验）。
    let logs = h.get("/api/v1/logs?category=storage").json();
    assert!(
        logs["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["event"] == "zones_updated")
    );
}

#[test]
fn preview_deposit_groups_by_zone_and_merges() {
    let (h, fake) = setup("preview-deposit");
    set_layout(&h, 4, 50, &[0, 1, 3]);
    *h.backend.inventory_slots.lock().unwrap() = Some(vec![gem(3, 5), blade(4)]);
    *h.backend.storage_slots.lock().unwrap() = Some(vec![
        gem(50, 4),
        item_slot(150, 1, "blade_beta", 3, 1, false, true),
    ]);
    put_zones(&h, &json!({ "gem": 1, "equipment": 3 }));

    let resp = preview(&h, "deposit", json!([3, 4]));
    assert_eq!(resp.status, 200, "{}", resp.text());
    let value = resp.json();
    assert_eq!(value["direction"], "deposit");
    assert_eq!(value["move_direction"], "inventory-to-storage");
    assert_eq!(value["plan"]["moved_count"], 6);
    assert_eq!(value["plan"]["move_steps"], 2);
    assert_eq!(value["plan"]["leftovers"], json!([]));
    let moves = value["plan"]["moves"].as_array().unwrap();
    assert_eq!(moves[0]["from"], 3);
    assert_eq!(moves[0]["to"], 50);
    assert_eq!(moves[0]["count"], 5);
    assert_eq!(moves[0]["merge"], true);
    assert_eq!(moves[0]["page"], 1);
    assert_eq!(moves[1]["from"], 4);
    assert_eq!(moves[1]["to"], 151, "页 3 的 150 格已被占用");
    assert_eq!(moves[1]["merge"], false);
    assert_eq!(moves[1]["page"], 3);
    assert_eq!(value["plan_hash"].as_str().unwrap().len(), 64);

    // 预演不写游戏、不打开执行器会话。
    assert_eq!(fake.opens.load(Ordering::SeqCst), 0);
    assert_eq!(fake.move_count(), 0);
    assert_eq!(
        h.backend
            .inventory_slots
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn preview_withdraw_ignores_zones_and_uses_whole_inventory() {
    let (h, _fake) = setup("preview-withdraw");
    // 分区页全部锁定也不影响 withdraw（planner 对 Withdraw 忽略 zones）。
    *h.backend.inventory_slots.lock().unwrap() = Some(vec![gem(2, 3)]);
    *h.backend.storage_slots.lock().unwrap() = Some(vec![gem(60, 5)]);
    set_layout(&h, 4, 50, &[0]);

    let resp = preview(&h, "withdraw", json!([60]));
    assert_eq!(resp.status, 200, "{}", resp.text());
    let value = resp.json();
    assert_eq!(value["move_direction"], "storage-to-inventory");
    assert_eq!(value["plan"]["moves"][0]["to"], 2);
    assert_eq!(value["plan"]["moves"][0]["merge"], true);
    assert_eq!(value["plan"]["moves"][0]["page"], 0);
    assert_eq!(value["plan"]["moved_count"], 5);
}

#[test]
fn preview_and_zones_handle_locked_and_missing_targets() {
    let (h, _fake) = setup("preview-locked-zone");
    set_layout(&h, 4, 50, &[0, 1]);
    *h.backend.inventory_slots.lock().unwrap() = Some(vec![
        gem(3, 5),
        item_slot(4, 1, "gem_other", 6, 99, true, false),
    ]);
    h.backend
        .locks
        .lock()
        .unwrap()
        .insert((ContainerKind::Inventory, 4), true);

    // 保存时只校验页号存在，未解锁页可保存但预演按运行期 StorageState 拒绝。
    put_zones(&h, &json!({ "gem": 2 }));
    preview(&h, "deposit", json!([3])).assert_error(400, "invalid_request");

    put_zones(&h, &json!({ "gem": 1 }));
    // include_locked = false 时跳过锁定格并如实报告。
    let mut body = json!({ "direction": "deposit", "indices": [3, 4], "include_locked": false });
    let resp = h.post("/api/v1/storage/transfer/preview", &body);
    assert_eq!(resp.status, 200, "{}", resp.text());
    let value = resp.json();
    assert_eq!(value["skipped_locked"], json!([4]));
    assert_eq!(value["plan"]["move_steps"], 1);

    body["indices"] = json!([4]);
    h.post("/api/v1/storage/transfer/preview", &body)
        .assert_error(400, "invalid_request");

    // 未配置某类别的目标页时预演拒绝（ZoneMissing）。
    let settings_doc = h.get("/api/v1/settings").json();
    let mut settings = settings_doc["settings"].clone();
    settings["storage"]["zones"] = json!({ "rune": 0 });
    let resp = h.post(
        "/api/v1/settings",
        &json!({
            "settings": settings,
            "expected_revision": settings_doc["revision"],
        }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
    let resp = preview(&h, "deposit", json!([3]));
    resp.assert_error(400, "invalid_request");
    assert!(resp.text().contains("没有配置目标页"), "{}", resp.text());

    // 请求字段校验：空数组、重复下标、未知方向。
    for body in [
        json!({ "direction": "deposit", "indices": [] }),
        json!({ "direction": "deposit", "indices": [3, 3] }),
        json!({ "direction": "north", "indices": [3] }),
    ] {
        h.post("/api/v1/storage/transfer/preview", &body)
            .assert_error(400, "invalid_request");
    }
}

#[test]
fn execute_requires_confirm_plan_hash_and_first_single_step() {
    let (h, fake) = setup("execute-gates");
    *h.backend.inventory_slots.lock().unwrap() = Some(vec![
        gem(3, 5),
        item_slot(4, 2, "gem_ruby", 6, 99, false, false),
    ]);
    *h.backend.storage_slots.lock().unwrap() = Some(Vec::new());
    set_layout(&h, 4, 50, &[0]);
    confirm_drag(&h);

    // 两个不同源格需要两步：首次使用拒绝。
    put_zones(&h, &json!({ "gem": 0 }));
    // 将 ruby 放到另一页需要该页解锁，改为同一源格拆两路不会发生在单源上；用 2 个源格模拟两步计划。
    put_zones(&h, &json!({ "gem": 0 }));
    let p1 = preview(&h, "deposit", json!([3, 4])).json();
    assert_eq!(p1["plan"]["move_steps"], 2);
    let hash1 = p1["plan_hash"].as_str().unwrap();
    execute(&h, "deposit", json!([3, 4]), hash1).assert_error(400, "first_transfer_single");
    assert_eq!(fake.move_count(), 0);

    // 单步计划：confirm 与 plan_hash 门禁。
    let p = preview(&h, "deposit", json!([3])).json();
    let hash = p["plan_hash"].as_str().unwrap();
    h.post(
        "/api/v1/storage/transfer/execute",
        &json!({ "direction": "deposit", "indices": [3], "confirm": false, "plan_hash": hash }),
    )
    .assert_error(400, "invalid_request");
    execute(&h, "deposit", json!([3]), &"0".repeat(64)).assert_error(409, "stale_preview");
    assert_eq!(fake.move_count(), 0);

    // 正确确认后执行成功：生成备份与回执，可在回执接口读到。
    let resp = execute(&h, "deposit", json!([3]), hash);
    assert_eq!(resp.status, 200, "{}", resp.text());
    let receipt = resp.json();
    assert_eq!(receipt["kind"], "storage_transfer");
    assert_eq!(receipt["outcome"], "ok", "{receipt}");
    assert_eq!(receipt["completed_steps"], 1);
    assert_eq!(receipt["moved_count"], 5);
    assert!(receipt["backup"]["files"].as_u64().unwrap() >= 1);
    assert_eq!(fake.move_count(), 1);
    assert_eq!(fake.opens.load(Ordering::SeqCst), 1);
    assert_eq!(fake.closes.load(Ordering::SeqCst), 1);

    let backup_id = receipt["backup"]["id"].as_str().unwrap();
    let manifest = h
        .data_dir()
        .join("backups")
        .join("game-saves")
        .join(backup_id)
        .join("manifest.json");
    assert!(manifest.is_file(), "备份清单应存在：{}", manifest.display());

    let id = receipt["id"].as_str().unwrap();
    assert_eq!(h.get(&format!("/api/v1/receipts/{id}")).status, 200);
    let list = h.get("/api/v1/storage/receipts").json();
    assert_eq!(list["receipts"].as_array().unwrap().len(), 1);
    assert_eq!(list["receipts"][0]["id"], json!(id));
    h.get("/api/v1/storage/receipts?limit=0")
        .assert_error(400, "invalid_request");

    // 已成功一次后放开多步：把剩余物品分两格再搬（此时背包还有 idx4 与仓库 idx0 已合并场景，改用新种子）。
    *h.backend.inventory_slots.lock().unwrap() = Some(vec![
        gem(10, 3),
        item_slot(11, 2, "gem_ruby", 6, 99, false, false),
    ]);
    *h.backend.storage_slots.lock().unwrap() = Some(Vec::new());
    let p2 = preview(&h, "deposit", json!([10, 11])).json();
    assert_eq!(p2["plan"]["move_steps"], 2, "{p2}");
    let resp2 = execute(
        &h,
        "deposit",
        json!([10, 11]),
        p2["plan_hash"].as_str().unwrap(),
    );
    assert_eq!(resp2.status, 200, "{}", resp2.text());
    assert_eq!(resp2.json()["completed_steps"], 2);
    assert_eq!(resp2.json()["outcome"], "ok");
}

#[test]
fn execute_without_drag_confirm_writes_refused_receipt_without_backup_or_moves() {
    let (h, fake) = setup("execute-no-drag");
    *h.backend.inventory_slots.lock().unwrap() = Some(vec![gem(3, 5)]);
    set_layout(&h, 4, 50, &[0]);
    let p = preview(&h, "deposit", json!([3])).json();
    let hash = p["plan_hash"].as_str().unwrap();

    let resp = execute(&h, "deposit", json!([3]), hash);
    assert_eq!(resp.status, 200, "{}", resp.text());
    let value = resp.json();
    assert_eq!(value["outcome"], "refused");
    assert_eq!(
        value["detail"].as_str().unwrap(),
        "本次会话尚未确认“没有在拖拽物品”（D-023）"
    );
    assert_eq!(value["backup"], Value::Null);
    assert_eq!(fake.move_count(), 0);
}

#[test]
fn execute_full_target_page_pauses_with_leftovers() {
    let (h, _fake) = setup("execute-leftovers");
    // 2 页 × 2 格：第 0 页一格放同键 1 件（上限 2，仅容 1 件），另一格被其它物品占满 → 源 3 件只能合入 1 件，剩 2 件。
    *h.backend.inventory_slots.lock().unwrap() =
        Some(vec![item_slot(3, 3, "gem_amber", 6, 2, false, false)]);
    *h.backend.storage_slots.lock().unwrap() = Some(vec![
        item_slot(0, 1, "gem_amber", 6, 2, false, false),
        item_slot(1, 1, "blade_alpha", 3, 1, false, true),
    ]);
    set_layout(&h, 2, 2, &[0, 1]);
    put_zones(&h, &json!({ "gem": 0 }));
    confirm_drag(&h);

    let p = preview(&h, "deposit", json!([3])).json();
    assert_eq!(p["plan"]["move_steps"], 1);
    assert_eq!(p["plan"]["moves"][0]["count"], 1);
    assert_eq!(p["plan"]["moves"][0]["merge"], true);
    assert_eq!(p["plan"]["leftovers"][0]["count"], 2);
    assert_eq!(p["plan"]["leftovers"][0]["reason"], "target_page_full");

    let resp = execute(&h, "deposit", json!([3]), p["plan_hash"].as_str().unwrap());
    assert_eq!(resp.status, 200, "{}", resp.text());
    let receipt = resp.json();
    assert_eq!(receipt["outcome"], "paused", "{receipt}");
    assert_eq!(receipt["pause_reason"], "target_page_full");
    assert_eq!(receipt["completed_steps"], 1);
    assert!(receipt["detail"].as_str().unwrap().contains("暂停等待"));

    // 备份与回执落盘；再次执行同一请求时目标页已满、计划步骤为空，拒绝执行。
    execute(&h, "deposit", json!([3]), p["plan_hash"].as_str().unwrap())
        .assert_error(400, "invalid_request");
}

#[test]
fn execute_stops_immediately_on_mismatch_or_backup_failure() {
    let (h, fake) = setup("execute-stop-on-failure");
    unlock_and_seed_transfer(&h);
    // 第一次单步成功解锁多步。
    let p1 = preview(&h, "deposit", json!([3])).json();
    assert_eq!(
        execute(&h, "deposit", json!([3]), p1["plan_hash"].as_str().unwrap()).status,
        200
    );

    // 准备 2 个源格，注入读回不一致：第一步即停，第二步不再投递。
    *h.backend.inventory_slots.lock().unwrap() = Some(vec![gem(10, 4), gem(20, 6)]);
    *h.backend.storage_slots.lock().unwrap() = Some(Vec::new());
    fake.wrong_count.store(true, Ordering::SeqCst);
    let p2 = preview(&h, "deposit", json!([10, 20])).json();
    assert_eq!(p2["plan"]["move_steps"], 2, "{p2}");
    let moves_before = fake.move_count();
    let resp = execute(
        &h,
        "deposit",
        json!([10, 20]),
        p2["plan_hash"].as_str().unwrap(),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
    let receipt = resp.json();
    assert_eq!(receipt["outcome"], "refused", "{receipt}");
    assert_eq!(receipt["completed_steps"], 0);
    assert_eq!(receipt["skipped_steps"], 1);
    assert_eq!(receipt["pause_reason"], "readback_mismatch");
    assert_eq!(receipt["steps"].as_array().unwrap().len(), 1);
    assert_eq!(
        fake.move_count(),
        moves_before + 1,
        "读回不一致后必须立即停止"
    );

    // 备份失败：整批取消（cancelled），不投递 MoveSlot。
    fake.wrong_count.store(false, Ordering::SeqCst);
    *h.backend.inventory_slots.lock().unwrap() = Some(vec![gem(30, 2)]);
    let p3 = preview(&h, "deposit", json!([30])).json();
    h.backend.save_dirs.lock().unwrap().clear();
    let moves_before_backup_fail = fake.move_count();
    let receipt = execute(
        &h,
        "deposit",
        json!([30]),
        p3["plan_hash"].as_str().unwrap(),
    )
    .json();
    assert_eq!(receipt["outcome"], "cancelled", "{receipt}");
    assert_eq!(receipt["backup"], Value::Null);
    assert!(receipt["detail"].as_str().unwrap().contains("备份失败"));
    assert_eq!(fake.move_count(), moves_before_backup_fail);
}

#[test]
fn execute_reshelve_moves_only_off_target_slots_and_respects_online_gate() {
    let (h, fake) = setup("execute-reshelve-online");
    set_layout(&h, 4, 50, &[0, 1]);
    // gem 分区第 0 页：仓库 idx 0 已在目标页 → 不产生步骤；idx 60 在第 1 页 → 移回第 0 页。
    *h.backend.inventory_slots.lock().unwrap() = Some(Vec::new());
    *h.backend.storage_slots.lock().unwrap() = Some(vec![gem(0, 2), gem(60, 4)]);
    put_zones(&h, &json!({ "gem": 0 }));
    confirm_drag(&h);

    let p = preview(&h, "reshelve", json!([0, 60])).json();
    assert_eq!(p["plan"]["move_steps"], 1);
    assert_eq!(p["plan"]["moves"][0]["from"], 60);
    assert_eq!(p["plan"]["moves"][0]["to"], 0);
    assert_eq!(p["plan"]["moves"][0]["merge"], true);

    h.backend.online.store(true, Ordering::SeqCst);
    execute(
        &h,
        "reshelve",
        json!([60]),
        p["plan_hash"].as_str().unwrap(),
    )
    .assert_error(403, "online_character");
    assert_eq!(fake.move_count(), 0);

    // 在线角色不读取 DLC 页（4–7 页按未解锁处理）：把分区改到第 4 页后在预览中被拒绝。
    put_zones(&h, &json!({ "gem": 3 }));
    *h.backend.storage_slots.lock().unwrap() = Some(vec![gem(10, 2)]);
    set_layout(&h, 8, 50, &[0]);
    preview(&h, "reshelve", json!([10])).assert_error(400, "invalid_request");
    assert_eq!(fake.move_count(), 0);
}
