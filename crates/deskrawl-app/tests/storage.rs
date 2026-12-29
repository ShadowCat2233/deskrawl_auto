//! 仓库单步搬运的宿主接入集成测试（`docs/m11b-spec.md` 第 5 节 M11b-3 第一步）。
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
use deskrawl_core::{Affix, Instance, InstanceState, ItemDef, Slot};
use deskrawl_exec_proto::{
    ActionsFile, Command, ComponentVersion, MoveDirection, Outcome as ProtoOutcome, RefusedReason,
    Request, Response,
};
use serde_json::{Value, json};
use support::{FakeBackend, Harness, TempDir, unreachable_steam};

const STACK_ASSET: &str = "gem_amber";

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
    expected_sigs: Mutex<Vec<u64>>,
    script: Mutex<VecDeque<Result<SendOutcome, ExecError>>>,
    opens: AtomicUsize,
    closes: AtomicUsize,
    mouse_down: AtomicBool,
    mutate: AtomicBool,
    wrong_count: AtomicBool,
}

impl FakeExec {
    fn attach(&self, backend: Arc<FakeBackend>) {
        *self.backend.lock().unwrap() = Some(backend);
    }

    fn push(&self, item: Result<SendOutcome, ExecError>) {
        self.script.lock().unwrap().push_back(item);
    }

    fn push_response(&self, outcome: ProtoOutcome) {
        self.push(Ok(SendOutcome::Responded(response(outcome))));
    }

    fn commands(&self) -> Vec<Command> {
        self.commands.lock().unwrap().clone()
    }

    fn expected_sigs(&self) -> Vec<u64> {
        self.expected_sigs.lock().unwrap().clone()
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
        self.exec
            .expected_sigs
            .lock()
            .unwrap()
            .push(request.expected_signature);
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

fn actions_json(with_moves: bool) -> String {
    let moves = if with_moves {
        r#",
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
  ]"#
    } else {
        ""
    };
    format!(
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
  ],
  "reads": {{
    "save_busy": {{
      "class": {{ "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "Archivist" }},
      "static_field": "Instance",
      "field_offset": 49
    }}
  }}{moves}
}}"#
    )
}

fn setup(name: &str, with_moves: bool, connect: bool) -> (Harness, Arc<FakeExec>) {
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
    let executor: Arc<dyn Executor> = Arc::new(SharedExec(Arc::clone(&fake)));
    let h = Harness::start_with_executor(dir, false, unreachable_steam(), Some(executor));
    *h.backend.game_dir_override.lock().unwrap() = Some(game_dir);
    let actions = ActionsFile::parse(actions_json(with_moves).as_bytes()).unwrap();
    actions.validate().unwrap();
    *h.backend.local_actions.lock().unwrap() = Some(Ok(actions));
    fake.attach(h.backend.clone());
    if connect {
        h.connect();
    }
    (h, fake)
}

fn stack(index: u32, count: i32) -> Slot {
    stack_with(index, count, STACK_ASSET, 99)
}

fn stack_with(index: u32, count: i32, asset: &str, max_stack: i32) -> Slot {
    Slot {
        index,
        count,
        uid: None,
        slot_locked: false,
        item: Some(ItemDef {
            asset: Some(asset.to_owned()),
            item_type: 6,
            equip_slot: 0,
            base_rarity: 1,
            class_mask: 0,
            max_stack,
        }),
        instance: InstanceState::None,
        issues: Vec::new(),
    }
}

fn unique(index: u32) -> Slot {
    Slot {
        index,
        count: 1,
        uid: Some(format!("uid-{index}")),
        slot_locked: false,
        item: Some(ItemDef {
            asset: Some("blade_alpha".to_owned()),
            item_type: 3,
            equip_slot: 1,
            base_rarity: 3,
            class_mask: 1,
            max_stack: 1,
        }),
        instance: InstanceState::Present(Instance {
            item_level: 10,
            rarity: 3,
            locked: false,
            affixes: vec![Affix {
                stat: 1,
                kind: 0,
                value: Some(12.0),
            }],
            upgrade_level: None,
            is_ancient: None,
            is_black_mist: None,
        }),
        issues: Vec::new(),
    }
}

fn seed(h: &Harness, inventory: Vec<Slot>, storage: Vec<Slot>) {
    *h.backend.inventory_slots.lock().unwrap() = Some(inventory);
    *h.backend.storage_slots.lock().unwrap() = Some(storage);
}

fn confirm_drag(h: &Harness) {
    let resp = h.post(
        "/api/v1/managed/drag-confirm",
        &json!({ "confirmed": true }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
}

fn move_call(h: &Harness, direction: &str, from: u32, to: u32, count: u32) -> Value {
    let resp = h.post(
        "/api/v1/storage/move",
        &json!({ "direction": direction, "from": from, "to": to, "count": count, "confirm": true }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
    resp.json()
}

fn check_ok(value: &Value, name: &str) -> bool {
    value["preconditions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["check"] == name)
        .unwrap_or_else(|| panic!("缺少前置检查 {name}：{value}"))["ok"]
        .as_bool()
        .unwrap()
}

fn check_detail(value: &Value, name: &str) -> String {
    value["preconditions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["check"] == name)
        .unwrap_or_else(|| panic!("缺少前置检查 {name}：{value}"))["detail"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn stored(h: &Harness, storage: bool, index: u32) -> Option<Slot> {
    let guard = if storage {
        h.backend.storage_slots.lock().unwrap()
    } else {
        h.backend.inventory_slots.lock().unwrap()
    };
    guard
        .as_ref()
        .and_then(|slots| slots.iter().find(|slot| slot.index == index).cloned())
}

#[test]
fn invalid_requests_are_rejected() {
    let (h, fake) = setup("storage-invalid", true, true);
    let cases = [
        json!({ "direction": "inventory-to-storage", "from": 0, "to": 1, "count": 1 }),
        json!({ "direction": "north", "from": 0, "to": 1, "count": 1, "confirm": true }),
        json!({ "from": 0, "to": 1, "count": 1, "confirm": true }),
        json!({ "direction": "inventory-to-storage", "to": 1, "count": 1, "confirm": true }),
        json!({ "direction": "inventory-to-storage", "from": -1, "to": 1, "count": 1, "confirm": true }),
        json!({ "direction": "inventory-to-storage", "from": 0, "to": 1, "count": 1.5, "confirm": true }),
        json!({ "direction": "inventory-to-storage", "from": 0, "to": 1, "count": 0, "confirm": true }),
        json!({ "direction": "storage-to-storage", "from": 2, "to": 2, "count": 1, "confirm": true }),
    ];
    for body in cases {
        h.post("/api/v1/storage/move", &body)
            .assert_error(400, "invalid_request");
    }
    assert_eq!(fake.opens.load(Ordering::SeqCst), 0);
}

#[test]
fn requires_connection() {
    let (h, fake) = setup("storage-disconnected", true, false);
    h.post(
        "/api/v1/storage/move",
        &json!({ "direction": "inventory-to-storage", "from": 0, "to": 0, "count": 1, "confirm": true }),
    )
    .assert_error(409, "not_connected");
    assert_eq!(fake.opens.load(Ordering::SeqCst), 0);
}

#[test]
fn online_character_requires_allow_online() {
    let (h, fake) = setup("storage-online", true, true);
    fake.mutate.store(true, Ordering::SeqCst);
    seed(&h, vec![stack(3, 5)], Vec::new());
    confirm_drag(&h);
    h.backend.online.store(true, Ordering::SeqCst);
    h.post(
        "/api/v1/storage/move",
        &json!({ "direction": "inventory-to-storage", "from": 3, "to": 0, "count": 1, "confirm": true }),
    )
    .assert_error(403, "online_character");
    assert_eq!(fake.opens.load(Ordering::SeqCst), 0);

    let revision = h.get("/api/v1/settings").json()["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut settings = h.get("/api/v1/settings").json()["settings"].clone();
    settings["writes"]["allow_online"] = json!(true);
    let resp = h.post(
        "/api/v1/settings",
        &json!({
            "settings": settings,
            "expected_revision": revision,
            "confirm_allow_online": true,
        }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());

    let value = move_call(&h, "inventory-to-storage", 3, 0, 1);
    assert_eq!(value["outcome"], "ok", "{value}");
    assert_eq!(value["verified"]["state"], "ok", "{value}");
    assert_eq!(fake.opens.load(Ordering::SeqCst), 1);
}

#[test]
fn refuses_without_drag_confirm_or_with_mouse_down() {
    let (h, fake) = setup("storage-drag", true, true);
    fake.mutate.store(true, Ordering::SeqCst);
    seed(&h, vec![stack(3, 5)], Vec::new());

    let value = move_call(&h, "inventory-to-storage", 3, 0, 2);
    assert_eq!(value["outcome"], "refused", "{value}");
    assert_eq!(value["verified"]["state"], "not_checked");
    assert!(!check_ok(&value, "drag_confirmed"));
    assert_eq!(fake.opens.load(Ordering::SeqCst), 0);
    assert!(fake.commands().is_empty());

    confirm_drag(&h);
    fake.mouse_down.store(true, Ordering::SeqCst);
    let value = move_call(&h, "inventory-to-storage", 3, 0, 2);
    assert_eq!(value["outcome"], "refused", "{value}");
    assert!(!check_ok(&value, "mouse_left_up"));
    assert_eq!(fake.opens.load(Ordering::SeqCst), 0);

    fake.mouse_down.store(false, Ordering::SeqCst);
    let value = move_call(&h, "inventory-to-storage", 3, 0, 2);
    assert_eq!(value["outcome"], "ok", "{value}");
    assert_eq!(fake.opens.load(Ordering::SeqCst), 1);
}

#[test]
fn refuses_when_not_in_town() {
    let (h, fake) = setup("storage-not-town", true, true);
    seed(&h, vec![stack(3, 5)], Vec::new());
    confirm_drag(&h);
    *h.backend.area.lock().unwrap() = Some("Combat".to_owned());
    let value = move_call(&h, "inventory-to-storage", 3, 0, 2);
    assert_eq!(value["outcome"], "refused", "{value}");
    assert!(!check_ok(&value, "executor_ready"));
    assert!(check_detail(&value, "executor_ready").contains("不在城镇"));
    assert_eq!(fake.opens.load(Ordering::SeqCst), 0);
}

#[test]
fn refuses_when_actions_missing_moves() {
    let (h, fake) = setup("storage-no-moves", false, true);
    seed(&h, vec![stack(3, 5)], Vec::new());
    confirm_drag(&h);
    let value = move_call(&h, "inventory-to-storage", 3, 0, 2);
    assert_eq!(value["outcome"], "refused", "{value}");
    assert!(!check_ok(&value, "moves"));
    assert!(check_detail(&value, "moves").contains("moves"));
    assert_eq!(fake.opens.load(Ordering::SeqCst), 0);
}

#[test]
fn refuses_invalid_slot_state_without_opening_session() {
    let (h, fake) = setup("storage-slot-state", true, true);
    confirm_drag(&h);

    // 源格为空。
    seed(&h, Vec::new(), Vec::new());
    let value = move_call(&h, "inventory-to-storage", 3, 0, 1);
    assert_eq!(value["outcome"], "refused", "{value}");
    assert!(!check_ok(&value, "slot_state"));
    assert!(check_detail(&value, "slot_state").contains("为空"));

    // 数量不足。
    seed(&h, vec![stack(3, 2)], Vec::new());
    let value = move_call(&h, "inventory-to-storage", 3, 0, 5);
    assert_eq!(value["outcome"], "refused", "{value}");
    assert!(check_detail(&value, "slot_state").contains("数量不足"));

    // 目标格是不同物品。
    seed(
        &h,
        vec![stack(3, 5)],
        vec![stack_with(0, 4, "gem_ruby", 99)],
    );
    let value = move_call(&h, "inventory-to-storage", 3, 0, 1);
    assert_eq!(value["outcome"], "refused", "{value}");
    assert!(check_detail(&value, "slot_state").contains("不同物品"));

    // 目标堆叠会超出上限。
    seed(
        &h,
        vec![stack_with(3, 5, STACK_ASSET, 5)],
        vec![stack_with(0, 3, STACK_ASSET, 5)],
    );
    let value = move_call(&h, "inventory-to-storage", 3, 0, 3);
    assert_eq!(value["outcome"], "refused", "{value}");
    assert!(check_detail(&value, "slot_state").contains("堆叠已满"));

    // 不可堆叠物品一次多件。
    let mut unique_slot = unique(3);
    unique_slot.count = 2;
    seed(&h, vec![unique_slot], Vec::new());
    let value = move_call(&h, "inventory-to-storage", 3, 0, 2);
    assert_eq!(value["outcome"], "refused", "{value}");
    assert!(check_detail(&value, "slot_state").contains("不可堆叠"));

    // 超出容器格位范围。
    seed(&h, vec![stack(3, 5)], Vec::new());
    let value = move_call(&h, "inventory-to-storage", 99, 0, 1);
    assert_eq!(value["outcome"], "refused", "{value}");
    assert!(check_detail(&value, "slot_state").contains("超出"));

    assert_eq!(fake.opens.load(Ordering::SeqCst), 0);
    assert!(fake.commands().is_empty());
}

#[test]
fn inventory_to_storage_moves_and_verifies() {
    let (h, fake) = setup("storage-in-to-store", true, true);
    fake.mutate.store(true, Ordering::SeqCst);
    seed(&h, vec![stack(3, 5)], Vec::new());
    confirm_drag(&h);

    let value = move_call(&h, "inventory-to-storage", 3, 0, 2);
    assert_eq!(value["outcome"], "ok", "{value}");
    assert_eq!(value["verified"]["state"], "ok", "{value}");
    assert_eq!(value["direction"], "inventory-to-storage");
    assert_eq!(value["component"]["version"], "0.2.0");
    assert_eq!(value["component"]["main_thread_ok"], true);
    assert_eq!(value["close"]["unload_ok"], true);
    assert_eq!(value["close"]["module_gone"], true);
    assert_eq!(value["changes_truncated"], false);
    assert_eq!(value["check_game"], false);
    for entry in value["preconditions"].as_array().unwrap() {
        assert_eq!(entry["ok"], true, "前置检查未通过：{entry}");
    }
    let changes = value["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 2, "{changes:?}");
    assert_eq!(changes[0]["container"], "inventory");
    assert_eq!(changes[0]["index"], 3);
    assert_eq!(changes[0]["before"]["count"], 5);
    assert_eq!(changes[0]["after"]["count"], 3);
    assert_eq!(changes[1]["container"], "storage");
    assert_eq!(changes[1]["index"], 0);
    assert_eq!(changes[1]["before"], Value::Null);
    assert_eq!(changes[1]["after"]["count"], 2);
    assert_eq!(changes[1]["after"]["asset"], STACK_ASSET);

    let commands = fake.commands();
    assert_eq!(commands.len(), 2, "{commands:?}");
    assert!(matches!(commands[0], Command::Arm(_)));
    assert_eq!(
        commands[1],
        Command::MoveSlot {
            direction: MoveDirection::InventoryToStorage,
            from: 3,
            to: 0,
            count: 2,
        }
    );
    assert_eq!(fake.expected_sigs(), vec![0, 0]);
    assert_eq!(fake.opens.load(Ordering::SeqCst), 1);
    assert_eq!(fake.closes.load(Ordering::SeqCst), 1);

    assert_eq!(stored(&h, false, 3).unwrap().count, 3);
    assert_eq!(stored(&h, true, 0).unwrap().count, 2);

    let logs = h.get("/api/v1/logs?category=storage").json();
    assert!(
        logs["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["event"] == "move"),
        "应写入搬运操作日志：{logs}"
    );
}

#[test]
fn storage_to_inventory_merges_into_existing_stack() {
    let (h, fake) = setup("storage-out-to-inv", true, true);
    fake.mutate.store(true, Ordering::SeqCst);
    seed(&h, vec![stack(3, 5)], vec![stack(0, 2)]);
    confirm_drag(&h);

    let value = move_call(&h, "storage-to-inventory", 0, 3, 2);
    assert_eq!(value["outcome"], "ok", "{value}");
    assert_eq!(value["verified"]["state"], "ok", "{value}");
    let commands = fake.commands();
    assert_eq!(
        commands[1],
        Command::MoveSlot {
            direction: MoveDirection::StorageToInventory,
            from: 0,
            to: 3,
            count: 2,
        }
    );
    assert_eq!(stored(&h, false, 3).unwrap().count, 7);
    assert!(stored(&h, true, 0).is_none());
}

#[test]
fn storage_to_storage_moves_to_empty_slot() {
    let (h, fake) = setup("storage-store-to-store", true, true);
    fake.mutate.store(true, Ordering::SeqCst);
    seed(&h, Vec::new(), vec![stack(0, 10), stack(2, 3)]);
    confirm_drag(&h);

    let value = move_call(&h, "storage-to-storage", 0, 1, 4);
    assert_eq!(value["outcome"], "ok", "{value}");
    assert_eq!(value["verified"]["state"], "ok", "{value}");
    let commands = fake.commands();
    assert_eq!(
        commands[1],
        Command::MoveSlot {
            direction: MoveDirection::StorageToStorage,
            from: 0,
            to: 1,
            count: 4,
        }
    );
    assert_eq!(stored(&h, true, 0).unwrap().count, 6);
    assert_eq!(stored(&h, true, 1).unwrap().count, 4);
    assert_eq!(stored(&h, true, 2).unwrap().count, 3);
    for change in value["changes"].as_array().unwrap() {
        assert_eq!(change["container"], "storage");
    }
}

#[test]
fn no_op_is_reported_unchanged() {
    let (h, fake) = setup("storage-no-op", true, true);
    seed(&h, vec![stack(3, 5)], Vec::new());
    confirm_drag(&h);
    fake.push_response(ProtoOutcome::Ok); // Arm
    fake.push_response(ProtoOutcome::NoOp); // MoveSlot

    let value = move_call(&h, "inventory-to-storage", 3, 0, 1);
    assert_eq!(value["outcome"], "no_op", "{value}");
    assert_eq!(value["verified"]["state"], "unchanged", "{value}");
    assert!(value["detail"].as_str().unwrap().contains("未执行搬运"));
    assert_eq!(value["changes"].as_array().unwrap().len(), 0);
    assert_eq!(fake.closes.load(Ordering::SeqCst), 1);
    assert_eq!(stored(&h, false, 3).unwrap().count, 5);
}

#[test]
fn mismatch_is_reported_when_readback_differs_from_plan() {
    let (h, fake) = setup("storage-mismatch", true, true);
    fake.mutate.store(true, Ordering::SeqCst);
    fake.wrong_count.store(true, Ordering::SeqCst);
    seed(&h, vec![stack(3, 5)], Vec::new());
    confirm_drag(&h);

    let value = move_call(&h, "inventory-to-storage", 3, 0, 2);
    assert_eq!(value["outcome"], "ok", "{value}");
    assert_eq!(value["verified"]["state"], "mismatch", "{value}");
    assert!(
        value["verified"]["detail"]
            .as_str()
            .unwrap()
            .contains("与计划不一致")
    );
    assert!(
        value["detail"]
            .as_str()
            .unwrap()
            .contains("读回与计划不一致")
    );
    assert_eq!(fake.closes.load(Ordering::SeqCst), 1);
}

#[test]
fn arm_refusal_closes_session_before_move() {
    let (h, fake) = setup("storage-arm-refused", true, true);
    seed(&h, vec![stack(3, 5)], Vec::new());
    confirm_drag(&h);
    fake.push_response(ProtoOutcome::Refused(RefusedReason::ArmCheckFailed));

    let value = move_call(&h, "inventory-to-storage", 3, 0, 2);
    assert_eq!(value["outcome"], "refused", "{value}");
    assert!(!check_ok(&value, "arm"));
    assert!(
        check_detail(&value, "arm").contains("ArmCheckFailed")
            || check_detail(&value, "arm").contains("Arm 被拒绝")
    );
    assert_eq!(value["verified"]["state"], "not_checked");
    let commands = fake.commands();
    assert_eq!(commands.len(), 1, "{commands:?}");
    assert!(matches!(commands[0], Command::Arm(_)));
    assert_eq!(fake.closes.load(Ordering::SeqCst), 1);
    assert_eq!(stored(&h, false, 3).unwrap().count, 5);
}

#[test]
fn not_claimed_maps_to_not_started() {
    let (h, fake) = setup("storage-not-claimed", true, true);
    seed(&h, vec![stack(3, 5)], Vec::new());
    confirm_drag(&h);
    fake.push(Ok(SendOutcome::Responded(response(ProtoOutcome::Ok)))); // Arm
    fake.push(Ok(SendOutcome::NotClaimed)); // MoveSlot

    let value = move_call(&h, "inventory-to-storage", 3, 0, 1);
    assert_eq!(value["outcome"], "not_started", "{value}");
    assert_eq!(value["verified"]["state"], "not_checked");
    assert!(value["detail"].as_str().unwrap().contains("未被领取"));
    assert_eq!(fake.closes.load(Ordering::SeqCst), 1);
    assert_eq!(value["changes"].as_array().unwrap().len(), 0);
}

#[test]
fn timeout_maps_to_unknown_and_requires_check() {
    let (h, fake) = setup("storage-timeout", true, true);
    seed(&h, vec![stack(3, 5)], Vec::new());
    confirm_drag(&h);
    fake.push(Ok(SendOutcome::Responded(response(ProtoOutcome::Ok)))); // Arm
    fake.push(Ok(SendOutcome::TimedOut)); // MoveSlot

    let value = move_call(&h, "inventory-to-storage", 3, 0, 1);
    assert_eq!(value["outcome"], "unknown", "{value}");
    assert_eq!(value["check_game"], true);
    assert_eq!(value["verified"]["state"], "not_checked");
    assert!(value["detail"].as_str().unwrap().contains("结果未知"));
    assert_eq!(fake.closes.load(Ordering::SeqCst), 1);
}
