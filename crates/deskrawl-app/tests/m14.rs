//! M14 宿主路由与安全状态机离线集成测试（`docs/m14a-spec.md` 第 7 节）。
//!
//! 全部使用假 `Executor`/`ExecSession` 与 `FakeBackend`、临时目录，不连接真实游戏进程。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use deskrawl_app::{CloseReport, ExecError, ExecSession, Executor, SendOutcome};
use deskrawl_core::{EnumCatalog, EnumKind, InstanceState, ItemDef, Slot};
use deskrawl_exec_proto::{
    ActionsFile, ClassRef, Command, ExecutorEntry, M14Actions, M14Constants, M14MethodKey,
    M14QueryKind, M14SingletonKey, ManagedFieldRead, ManagedMethodMode, ManagedSingleton,
    MethodSig, Outcome as ProtoOutcome, Reads, ReceiverRef, RefusedReason, Request, Response,
    SaveBusyRead, m14_field_specs,
};
use serde_json::{Value, json};
use support::{Harness, TempDir, unreachable_steam};

#[derive(Default)]
struct SimState {
    commands: Vec<Command>,
    cube_calls: usize,
    talent_calls: usize,
    life_calls: usize,
    cube_results: VecDeque<Result<SendOutcome, ExecError>>,
    poll_results: VecDeque<(i32, Value)>,
    consume_on_cube: bool,
    talent_nodes: Vec<Value>,
    talent_remaining: i32,
    life_nodes: Vec<Value>,
}

struct FakeExecutor {
    sim: Mutex<SimState>,
    backend_slot: OnceLock<Arc<support::FakeBackend>>,
    open_calls: AtomicUsize,
    mouse_down: AtomicBool,
    now_ms: AtomicU64,
}

impl Default for FakeExecutor {
    fn default() -> Self {
        Self {
            sim: Mutex::new(SimState::default()),
            backend_slot: OnceLock::new(),
            open_calls: AtomicUsize::new(0),
            mouse_down: AtomicBool::new(false),
            now_ms: AtomicU64::new(100_000),
        }
    }
}

impl FakeExecutor {
    fn backend(&self) -> &Arc<support::FakeBackend> {
        self.backend_slot.get().expect("backend initialized")
    }

    fn business_count(&self, pred: impl Fn(&Command) -> bool) -> usize {
        self.sim
            .lock()
            .unwrap()
            .commands
            .iter()
            .filter(|c| pred(c))
            .count()
    }

    fn cube_count(&self) -> usize {
        self.sim.lock().unwrap().cube_calls
    }

    fn talent_count(&self) -> usize {
        self.sim.lock().unwrap().talent_calls
    }

    fn life_count(&self) -> usize {
        self.sim.lock().unwrap().life_calls
    }
}

fn resp_ok(returned_a: i32) -> SendOutcome {
    let mut r = Response::with_outcome(ProtoOutcome::Ok);
    r.m14_armed = true;
    r.managed_armed = true;
    r.returned_a = returned_a;
    r.returned_b = 0;
    SendOutcome::Responded(r)
}

fn json_ok(text: String) -> Response {
    let mut r = Response::with_outcome(ProtoOutcome::Ok);
    r.m14_armed = true;
    r.result = Some(text);
    r
}

fn cls(name: &str) -> ClassRef {
    ClassRef {
        image: "Fixture.Game.dll".to_owned(),
        namespace: String::new(),
        name: name.to_owned(),
    }
}

fn fixture_m14_actions() -> M14Actions {
    let singletons: Vec<ManagedSingleton> = M14SingletonKey::ALL
        .into_iter()
        .map(|sk| ManagedSingleton {
            key: sk.as_str().to_owned(),
            class: cls(sk.class_name()),
            static_field: format!("inst_{}", sk.as_str()),
        })
        .collect();
    let receiver_for = |cname: &str| {
        singletons
            .iter()
            .find(|s| s.class.name == cname)
            .map(|s| ReceiverRef {
                class: s.class.clone(),
                static_field: s.static_field.clone(),
            })
    };

    let mut methods = Vec::new();
    for (idx, key) in M14MethodKey::ALL.into_iter().enumerate() {
        let class_name = key.expected_class_name().unwrap_or("ItemRegistry");
        let mode = key.mode();
        let params: Vec<String> = match key {
            M14MethodKey::CubeTransmute => vec![
                "System.String[]".to_owned(),
                "System.Action<System.Boolean,CubeResult,System.String>".to_owned(),
            ],
            M14MethodKey::RemoveByUidPred => {
                vec!["System.Func<System.String,System.Boolean>".to_owned()]
            }
            M14MethodKey::AuctionListFetch => {
                vec!["System.Action<System.Boolean,AuctionListResponse,System.String>".to_owned()]
            }
            M14MethodKey::AuctionUpload => vec![
                "System.String".to_owned(),
                "System.String".to_owned(),
                "System.Action<System.Boolean,AuctionActionResponse,AuctionErrorResponse>"
                    .to_owned(),
            ],
            _ => key
                .expected_params()
                .iter()
                .map(|p| (*p).to_owned())
                .collect(),
        };
        let receiver = match mode {
            ManagedMethodMode::Singleton => key
                .singleton_key()
                .and_then(|sk| receiver_for(sk.class_name())),
            _ => None,
        };
        methods.push(ExecutorEntry {
            key: key.as_str().to_owned(),
            class: cls(class_name),
            method: MethodSig {
                token: 0x0600_1000 + idx as u32,
                is_static: mode == ManagedMethodMode::Static,
                params,
                returns: key.expected_returns().to_owned(),
            },
            rva: 0x1000 + (idx as u32) * 0x100,
            code_sha256_16: "0123456789abcdef0123456789abcdef".to_owned(),
            receiver,
            args: vec![],
        });
    }

    let fields: Vec<ManagedFieldRead> = m14_field_specs()
        .iter()
        .enumerate()
        .map(|(i, s)| ManagedFieldRead {
            key: s.key.to_owned(),
            class: cls(s.class_name),
            field_offset: 16 + (i as u32) * 8,
            value_type: s
                .value_type
                .map(str::to_owned)
                .unwrap_or_else(|| "Fixture.EnumType".to_owned()),
            is_static: false,
        })
        .collect();

    M14Actions {
        methods,
        singletons,
        fields,
        constants: M14Constants {
            game_state_playing: 1,
            game_area_town: 10,
            character_mode_online: 1,
        },
        reads: Reads {
            save_busy: SaveBusyRead {
                class: cls("SaveSystem"),
                static_field: "Instance".to_owned(),
                field_offset: 16,
            },
        },
    }
}

fn fixture_actions_file() -> ActionsFile {
    let json = r#"{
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
  }
}"#;
    let mut file = ActionsFile::parse(json.as_bytes()).unwrap();
    file.m14 = Some(fixture_m14_actions());
    file.validate().unwrap();
    file
}

fn gem_slots() -> Vec<Slot> {
    (0..10)
        .map(|i| Slot {
            index: i,
            count: 1,
            uid: Some(format!("gem_uid_{i}")),
            slot_locked: false,
            item: Some(ItemDef {
                asset: Some("gem_base".to_owned()),
                item_type: 3,
                equip_slot: 0,
                base_rarity: 2,
                class_mask: 0,
                max_stack: 99,
            }),
            instance: InstanceState::None,
            issues: Vec::new(),
        })
        .collect()
}

struct World {
    h: Harness,
    exec: Arc<FakeExecutor>,
}

fn pending_path(h: &Harness) -> PathBuf {
    h.app
        .store()
        .data_dir()
        .runtime_dir()
        .join("m14-cube-pending.json")
}

fn backup_count(h: &Harness) -> usize {
    let dir = h.app.store().data_dir().game_saves_backup_dir();
    fs::read_dir(dir).map(|it| it.count()).unwrap_or(0)
}

fn setup(name: &str) -> World {
    let dir = TempDir::new(name);
    let game_dir = dir.path().join("fake-game");
    fs::create_dir_all(&game_dir).unwrap();
    fs::write(
        game_dir.join("GameAssembly.dll"),
        b"fake-game-assembly-for-m14",
    )
    .unwrap();

    let exec = Arc::new(FakeExecutor::default());
    // 使用自引用 Arc 弱句柄构造会话：FakeSession 直接持有 Weak<FakeExecutor>。
    let h = Harness::start_with_executor(
        dir,
        false,
        unreachable_steam(),
        Some(Arc::new(ArcExec(Arc::clone(&exec)))),
    );
    let backend = Arc::clone(&h.backend);
    exec.backend_slot.set(backend.clone()).ok();

    *backend.game_dir_override.lock().unwrap() = Some(game_dir);
    *backend.local_actions.lock().unwrap() = Some(Ok(fixture_actions_file()));
    let mut ec = EnumCatalog::new();
    ec.insert(
        EnumKind::ItemType,
        vec![
            ("Equipment".to_owned(), 1),
            ("Gem".to_owned(), 3),
            ("Rune".to_owned(), 5),
        ],
    );
    ec.insert(
        EnumKind::Rarity,
        vec![
            ("Rare".to_owned(), 2),
            ("Legendary".to_owned(), 3),
            ("Divine".to_owned(), 4),
            ("RuneSet".to_owned(), 5),
        ],
    );
    *backend.catalog_override.lock().unwrap() = Some(ec);
    *backend.inventory_slots.lock().unwrap() = Some(gem_slots());
    h.connect();
    World { h, exec }
}

struct ArcExec(Arc<FakeExecutor>);

impl Executor for ArcExec {
    fn mouse_left_down(&self) -> bool {
        self.0.mouse_down.load(Ordering::SeqCst)
    }
    fn monotonic_ms(&self) -> u64 {
        self.0.now_ms.fetch_add(10, Ordering::SeqCst)
    }
    fn window_available(&self, _pid: u32) -> Result<(), ExecError> {
        Ok(())
    }
    fn verify_dll(&self, _executable: &Path) -> Result<(PathBuf, String), ExecError> {
        Ok((PathBuf::from("fake_deskrawl_executor.dll"), "0".repeat(64)))
    }
    fn open_session(&self, _pid: u32, _dll_path: &Path) -> Result<Box<dyn ExecSession>, ExecError> {
        self.0.open_calls.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(WeakSession {
            exec: Arc::downgrade(&self.0),
        }))
    }
}

struct WeakSession {
    exec: std::sync::Weak<FakeExecutor>,
}

impl ExecSession for WeakSession {
    fn send(
        &mut self,
        request: &Request,
        _claim_timeout: Duration,
        _done_timeout: Duration,
    ) -> Result<SendOutcome, ExecError> {
        let strong = self
            .exec
            .upgrade()
            .ok_or_else(|| ExecError::Protocol("fake executor dropped".to_owned()))?;
        let backend = Arc::clone(strong.backend());
        send_simulated(&strong, &backend, request.command.clone())
    }

    fn close(self: Box<Self>) -> CloseReport {
        CloseReport {
            unload_ok: true,
            module_gone: Some(true),
            detail: None,
        }
    }
}

fn send_simulated(
    exec: &Arc<FakeExecutor>,
    backend: &Arc<support::FakeBackend>,
    cmd: Command,
) -> Result<SendOutcome, ExecError> {
    match &cmd {
        Command::Probe => return Ok(resp_ok(1)),
        Command::ArmM14(_) => return Ok(resp_ok(0)),
        Command::ArmManaged(_) => {
            let mut r = Response::with_outcome(ProtoOutcome::Ok);
            r.managed_armed = true;
            return Ok(SendOutcome::Responded(r));
        }
        Command::Unload => return Ok(resp_ok(0)),
        _ => {}
    }

    exec.sim.lock().unwrap().commands.push(cmd.clone());

    match &cmd {
        Command::CubeTransmute { slots, .. } => {
            let mut sim = exec.sim.lock().unwrap();
            sim.cube_calls += 1;
            if sim.consume_on_cube {
                let mut rem = backend.removed.lock().unwrap();
                rem.extend(slots.iter().map(|s| u64::from(*s)));
            }
            let scripted = sim.cube_results.pop_front();
            drop(sim);
            scripted.unwrap_or_else(|| Ok(resp_ok(0)))
        }
        Command::TalentAddPoint { key, .. } => {
            let mut sim = exec.sim.lock().unwrap();
            sim.talent_calls += 1;
            let mut new_inv = 0;
            let mut rem_after = 0;
            let mut remaining = sim.talent_remaining;
            for n in &mut sim.talent_nodes {
                if n["key"].as_str() == Some(key.as_str()) {
                    let inv = n["invested"].as_i64().unwrap_or(0) + 1;
                    n["invested"] = json!(inv);
                    remaining -= 1;
                    n["can_add"] = json!(remaining > 0);
                    new_inv = inv as i32;
                    rem_after = remaining;
                }
            }
            sim.talent_remaining = remaining;
            for n in &mut sim.talent_nodes {
                if n["invested"].as_i64().unwrap_or(0) >= n["max_points"].as_i64().unwrap_or(1) {
                    n["can_add"] = json!(false);
                }
            }
            let mut r = Response::with_outcome(ProtoOutcome::Ok);
            r.m14_armed = true;
            r.returned_a = new_inv;
            r.returned_b = rem_after;
            Ok(SendOutcome::Responded(r))
        }
        Command::LifeSkillLearn { key, max_cost } => {
            let mut sim = exec.sim.lock().unwrap();
            sim.life_calls += 1;
            let mut level_after = 0;
            let mut price = 0i64;
            let mut ok = false;
            for n in &mut sim.life_nodes {
                if n["key"].as_str() == Some(key.as_str()) {
                    let p = n["next_cost"].as_i64().unwrap_or(0);
                    if p <= i64::from(*max_cost) && p > 0 {
                        let lv = n["level"].as_i64().unwrap_or(0) + 1;
                        n["level"] = json!(lv);
                        level_after = lv as i32;
                        price = p;
                        ok = true;
                        let mut ch = backend.character.lock().unwrap();
                        if let Some(c) = ch.as_mut()
                            && let Some(g) = c.gold.as_mut()
                        {
                            *g -= p;
                        }
                    }
                }
            }
            if ok {
                let mut r = Response::with_outcome(ProtoOutcome::Ok);
                r.m14_armed = true;
                r.returned_a = level_after;
                r.returned_b = i32::try_from(price).unwrap_or(0);
                Ok(SendOutcome::Responded(r))
            } else {
                let mut r = Response::with_outcome(ProtoOutcome::Refused(
                    RefusedReason::CooldownOrNotReady,
                ));
                r.m14_armed = true;
                Ok(SendOutcome::Responded(r))
            }
        }
        Command::M14Query { kind, .. } => match kind {
            M14QueryKind::CubeRecipes => Ok(SendOutcome::Responded(json_ok(
                json!({
                    "recipes": [{
                        "from": "Rare",
                        "to": "Legendary",
                        "chance": 0.95,
                        "count": 9,
                        "gold_cost": 120,
                        "min_item_level": 0
                    }],
                    "truncated": false
                })
                .to_string(),
            ))),
            M14QueryKind::InventoryInstances => {
                let items: Vec<Value> = (0..10)
                    .map(|i| {
                        json!({
                            "slot_index": i,
                            "uid": format!("gem_uid_{i}"),
                            "instance_id": format!("inst_{i}"),
                            "tradable": true,
                            "locked": false,
                            "item_type": 3,
                            "item_rarity": 2,
                            "upgrade_level": 0,
                            "upgrade_attempts": 0,
                            "socket_count": 0
                        })
                    })
                    .collect();
                Ok(SendOutcome::Responded(json_ok(
                    json!({ "items": items }).to_string(),
                )))
            }
            M14QueryKind::AsyncPoll => {
                let mut sim = exec.sim.lock().unwrap();
                let (code, val) = sim
                    .poll_results
                    .pop_front()
                    .unwrap_or((3, json!({ "state": "idle", "ok": false })));
                let mut r = Response::with_outcome(ProtoOutcome::Ok);
                r.m14_armed = true;
                r.returned_a = code;
                r.result = Some(val.to_string());
                Ok(SendOutcome::Responded(r))
            }
            M14QueryKind::TalentState => {
                let sim = exec.sim.lock().unwrap();
                let v = json!({
                    "book_ready": true,
                    "remaining": sim.talent_remaining,
                    "nodes": sim.talent_nodes,
                    "truncated": false
                });
                Ok(SendOutcome::Responded(json_ok(v.to_string())))
            }
            M14QueryKind::LifeSkillState => {
                let sim = exec.sim.lock().unwrap();
                let v = json!({
                    "book_ready": true,
                    "nodes": sim.life_nodes,
                    "truncated": false
                });
                Ok(SendOutcome::Responded(json_ok(v.to_string())))
            }
            _ => Ok(resp_ok(0)),
        },
        _ => Ok(resp_ok(0)),
    }
}

fn enable_switch(w: &World, field: &str) {
    let r = w.h.post(
        "/api/v1/m14/settings",
        &json!({ field: true, "confirm_risk": true }),
    );
    assert_eq!(r.status, 200, "开启 {field} 失败：{}", r.text());
}

fn talent_node(key: &str, prereq: Option<&str>, max: i64) -> Value {
    json!({
        "key": key,
        "prereq": prereq,
        "invested": 0,
        "max_points": max,
        "level_req": 1,
        "can_add": true,
        "demo": false
    })
}

fn life_node(key: &str, prereq: Option<&str>, max_level: i64, cost: i64) -> Value {
    json!({
        "key": key,
        "prereq": prereq,
        "level": 0,
        "max_level": max_level,
        "next_cost": cost,
        "can_learn": true
    })
}

#[test]
fn settings_defaults_confirm_risk_and_linkage() {
    let w = setup("m14-settings");
    let ov = w.h.get("/api/v1/m14/overview");
    assert_eq!(ov.status, 200);
    let body: Value = ov.json();
    assert_eq!(body["settings"]["gem_cube_enabled"], false);
    assert_eq!(body["settings"]["rune_cube_enabled"], false);
    assert_eq!(body["settings"]["equip_cube_enabled"], false);
    assert_eq!(body["settings"]["talent_preset_enabled"], false);
    assert_eq!(body["settings"]["life_skill_enabled"], false);
    assert_eq!(body["settings"]["auction_upload_enabled"], false);
    assert_eq!(body["settings"]["steam_auto_sell_enabled"], false);
    assert_eq!(body["settings"]["auction_allowed_categories"], json!([]));
    assert!(body["merchant_state"].is_null() || body["merchant_state"].is_object());

    // 无 confirm_risk 拒绝开启。
    let no_confirm =
        w.h.post("/api/v1/m14/settings", &json!({ "gem_cube_enabled": true }));
    assert_eq!(no_confirm.status, 400);
    // 未知字段拒绝（deny_unknown_fields）。
    let unknown = w.h.post(
        "/api/v1/m14/settings",
        &json!({ "unknown_key": 1, "confirm_risk": true }),
    );
    assert_eq!(unknown.status, 400);
    // 开启 Steam 出售但上传关闭：拒绝。
    let steam_only = w.h.post(
        "/api/v1/m14/settings",
        &json!({ "steam_auto_sell_enabled": true, "confirm_risk": true }),
    );
    assert_eq!(steam_only.status, 400);

    // confirm_risk: true 开启宝石合成。
    enable_switch(&w, "gem_cube_enabled");
    // 仅开游戏拍卖上传不要求 Steam 登录。
    let upload_on = w.h.post(
        "/api/v1/m14/settings",
        &json!({ "auction_upload_enabled": true, "confirm_risk": true }),
    );
    assert_eq!(upload_on.status, 200, "{}", upload_on.text());

    // 关闭上传后 steam_auto_sell_enabled 同步为 false。
    let upload_off = w.h.post(
        "/api/v1/m14/settings",
        &json!({ "auction_upload_enabled": false, "confirm_risk": true }),
    );
    assert_eq!(upload_off.status, 200);
    let ujson: Value = upload_off.json();
    assert_eq!(ujson["m14"]["steam_auto_sell_enabled"], false);
}

#[test]
fn backup_failure_blocks_session_and_zero_commands() {
    let w = setup("m14-backup-fail");
    enable_switch(&w, "gem_cube_enabled");
    *w.h.backend.save_dirs.lock().unwrap() = vec![w.h.dir.path().join("nonexistent-save-dir")];

    let r = w.h.post(
        "/api/v1/m14/cube/run",
        &json!({ "kind": "gem", "confirm_risk": true }),
    );
    assert_eq!(r.status, 409, "{}", r.text());
    assert!(
        r.text().contains("游戏存档备份失败"),
        "错误体应包含备份失败原因：{}",
        r.text()
    );
    assert_eq!(w.exec.cube_count(), 0);
    assert_eq!(
        w.exec.open_calls.load(Ordering::SeqCst),
        0,
        "备份失败绝不得装钩子开会话"
    );
    assert!(!pending_path(&w.h).exists());

    // 未开启开关时直接 400。
    let off = w.h.post(
        "/api/v1/m14/cube/run",
        &json!({ "kind": "rune", "confirm_risk": true }),
    );
    assert_eq!(off.status, 400);
    // 无 confirm_risk 直接 400。
    let no_conf = w.h.post("/api/v1/m14/cube/run", &json!({ "kind": "gem" }));
    assert_eq!(no_conf.status, 400);
}

#[test]
fn cube_success_consumes_once_and_clears_pending() {
    let w = setup("m14-cube-ok");
    enable_switch(&w, "gem_cube_enabled");
    {
        let mut sim = w.exec.sim.lock().unwrap();
        sim.consume_on_cube = true;
        sim.cube_results.push_back(Ok(resp_ok(0))); // 异步发起，returned_a=0
        sim.poll_results.push_back((
            1,
            json!({ "state": "done", "ok": true, "output_uid": "new_gem_out", "upgraded": true }),
        ));
    }
    let r = w.h.post(
        "/api/v1/m14/cube/run",
        &json!({ "kind": "gem", "confirm_risk": true }),
    );
    assert_eq!(r.status, 200, "{}", r.text());
    let body: Value = r.json();
    assert_eq!(body["status"], "confirmed", "{body}");
    assert_eq!(w.exec.cube_count(), 1, "绝不重发同一批材料");
    assert!(!pending_path(&w.h).exists(), "闭环后 pending 文件必须删除");
    assert_eq!(
        w.exec.business_count(|c| matches!(
            c,
            Command::M14Query {
                kind: M14QueryKind::AsyncClear,
                channel: 1
            }
        )),
        1
    );
    assert!(backup_count(&w.h) >= 1);
}

#[test]
fn cube_timeout_only_verifies_and_never_resends_across_calls() {
    let w = setup("m14-cube-timeout");
    enable_switch(&w, "gem_cube_enabled");
    {
        let mut sim = w.exec.sim.lock().unwrap();
        sim.cube_results.push_back(Ok(SendOutcome::TimedOut));
        sim.poll_results
            .push_back((0, json!({ "state": "running" })));
    }
    let r1 = w.h.post(
        "/api/v1/m14/cube/run",
        &json!({ "kind": "gem", "confirm_risk": true, "verify_window_ms": 0 }),
    );
    assert_eq!(r1.status, 200, "{}", r1.text());
    let b1: Value = r1.json();
    assert_eq!(b1["status"], "unknown");
    assert_eq!(w.exec.cube_count(), 1);
    assert!(
        pending_path(&w.h).exists(),
        "未确认结果必须保留 pending 标记"
    );

    // 第二次触发：发现旧 pending，只核验不叠加新批次，CubeTransmute 仍为 1 次。
    {
        let mut sim = w.exec.sim.lock().unwrap();
        sim.poll_results
            .push_back((0, json!({ "state": "running" })));
    }
    let r2 = w.h.post(
        "/api/v1/m14/cube/run",
        &json!({ "kind": "gem", "confirm_risk": true, "verify_window_ms": 0 }),
    );
    assert_eq!(r2.status, 200);
    let b2: Value = r2.json();
    assert_eq!(b2["status"], "pending_unresolved");
    assert_eq!(w.exec.cube_count(), 1, "旧 pending 未闭环时绝不叠加新写");
    assert_eq!(
        w.exec
            .business_count(|c| matches!(c, Command::CubeTransmute { .. })),
        1
    );

    // 迟到完成且材料消失：下次核验闭环。
    w.h.backend.removed.lock().unwrap().extend(0..9u64);
    {
        let mut sim = w.exec.sim.lock().unwrap();
        sim.poll_results.push_back((
            1,
            json!({ "state": "done", "ok": true, "output_uid": "late_out" }),
        ));
    }
    let r3 = w.h.post(
        "/api/v1/m14/cube/run",
        &json!({ "kind": "gem", "confirm_risk": true, "verify_window_ms": 0 }),
    );
    assert_eq!(r3.status, 200);
    let b3: Value = r3.json();
    assert_eq!(b3["status"], "recovered_previous", "{b3}");
    assert_eq!(b3["verification"]["closed"], true);
    assert!(!pending_path(&w.h).exists());
    assert_eq!(w.exec.cube_count(), 1);
}

#[test]
fn pending_clear_rules_and_corruption_freeze() {
    let w = setup("m14-pending-clear");
    enable_switch(&w, "gem_cube_enabled");

    // 材料全部在背包：允许人工清除。
    let rec = deskrawl_app::CubePendingRecord {
        schema: 1,
        intent_id: "manual-test".to_owned(),
        kind: "cube".to_owned(),
        cube_kind: "gem".to_owned(),
        uids: (0..9).map(|i| format!("gem_uid_{i}")).collect(),
        slot_indices: (0..9).collect(),
        recipe_from: "Rare".to_owned(),
        recipe_to: "Legendary".to_owned(),
        gold_before: Some(1000),
        inventory_sig_before: 0,
        started_at_ms: 1,
    };
    let ppath = pending_path(&w.h);
    fs::create_dir_all(ppath.parent().unwrap()).unwrap();
    deskrawl_store::write_json_atomic(&ppath, &rec).unwrap();

    // 材料部分消失时拒绝人工清除。
    w.h.backend.removed.lock().unwrap().push(3);
    let deny = w.h.post(
        "/api/v1/m14/pending/clear",
        &json!({ "kind": "cube", "confirm_risk": true }),
    );
    assert_eq!(deny.status, 409);
    assert!(ppath.exists());

    // 恢复全部材料后允许清除。
    w.h.backend.removed.lock().unwrap().clear();
    let ok = w.h.post(
        "/api/v1/m14/pending/clear",
        &json!({ "kind": "cube", "confirm_risk": true }),
    );
    assert_eq!(ok.status, 200, "{}", ok.text());
    assert!(!ppath.exists());

    // 损坏文件冻结写入且不被覆盖/删除。
    fs::write(&ppath, b"{not-valid-json").unwrap();
    let frozen = w.h.post(
        "/api/v1/m14/cube/run",
        &json!({ "kind": "gem", "confirm_risk": true }),
    );
    assert_eq!(frozen.status, 409);
    assert_eq!(w.exec.cube_count(), 0);
    assert_eq!(fs::read(&ppath).unwrap(), b"{not-valid-json");
}

#[test]
fn not_claimed_and_precheck_refused_clear_pending_safely() {
    let w = setup("m14-not-claimed");
    enable_switch(&w, "gem_cube_enabled");
    {
        let mut sim = w.exec.sim.lock().unwrap();
        sim.cube_results.push_back(Ok(SendOutcome::NotClaimed));
    }
    let r1 = w.h.post(
        "/api/v1/m14/cube/run",
        &json!({ "kind": "gem", "confirm_risk": true }),
    );
    assert_eq!(r1.status, 200, "{}", r1.text());
    assert_eq!(r1.json()["status"], "not_claimed");
    assert!(!pending_path(&w.h).exists());

    // 重新放入未消耗的背包材料后测前置 Refused。
    let mut r2 = Response::with_outcome(ProtoOutcome::Refused(RefusedReason::Reentrant));
    r2.m14_armed = true;
    {
        let mut sim = w.exec.sim.lock().unwrap();
        sim.cube_results.push_back(Ok(SendOutcome::Responded(r2)));
    }
    let r2_out = w.h.post(
        "/api/v1/m14/cube/run",
        &json!({ "kind": "gem", "confirm_risk": true }),
    );
    assert_eq!(r2_out.status, 200, "{}", r2_out.text());
    assert_eq!(r2_out.json()["status"], "refused_precheck");
    assert!(!pending_path(&w.h).exists());
    assert_eq!(w.exec.cube_count(), 2);
}

#[test]
fn talent_growth_steps_backup_and_budget() {
    let w = setup("m14-talent");
    w.h.backend
        .character
        .lock()
        .unwrap()
        .replace(deskrawl_game::CharacterEquipment {
            hero_class: Some(1),
            gold: Some(10_000),
            ..Default::default()
        });
    {
        let r = w.h.post(
            "/api/v1/m14/settings",
            &json!({
                "talent_preset_enabled": true,
                "talent_max_points": 70,
                "talent_plan": { "hero_1": ["t_a", "t_a", "t_b"] },
                "confirm_risk": true
            }),
        );
        assert_eq!(r.status, 200, "{}", r.text());
    }
    {
        let mut sim = w.exec.sim.lock().unwrap();
        sim.talent_remaining = 5;
        sim.talent_nodes = vec![
            talent_node("t_a", None, 3),
            talent_node("t_b", Some("t_a"), 2),
        ];
    }
    let before_backups = backup_count(&w.h);
    let r = w.h.post(
        "/api/v1/m14/growth/run",
        &json!({ "scope": "talent", "confirm_risk": true }),
    );
    assert_eq!(r.status, 200, "{}", r.text());
    let body: Value = r.json();
    assert_eq!(body["status"], "completed", "{body}");
    assert_eq!(body["class_key"], "hero_1");
    assert_eq!(w.exec.talent_count(), 3);
    let steps = body["steps"].as_array().unwrap();
    assert_eq!(steps[0]["key"], "t_a");
    assert_eq!(steps[1]["key"], "t_a");
    assert_eq!(steps[2]["key"], "t_b");
    assert!(steps.iter().all(|s| s["backup"]["id"].is_string()));
    assert_eq!(
        backup_count(&w.h),
        before_backups + 3,
        "每次加点前必须独立备份"
    );

    // 开关关闭拒绝执行。
    let r_off = w.h.post(
        "/api/v1/m14/growth/run",
        &json!({ "scope": "life_skill", "confirm_risk": true }),
    );
    assert_eq!(r_off.status, 400);
}

#[test]
fn life_skill_growth_budget_and_gold_gate() {
    let w = setup("m14-life");
    w.h.backend
        .character
        .lock()
        .unwrap()
        .replace(deskrawl_game::CharacterEquipment {
            hero_class: Some(1),
            gold: Some(1_000),
            ..Default::default()
        });
    {
        let r = w.h.post(
            "/api/v1/m14/settings",
            &json!({
                "life_skill_enabled": true,
                "life_skill_reserve_gold": 300,
                "life_skill_plan": ["ls_b"],
                "confirm_risk": true
            }),
        );
        assert_eq!(r.status, 200, "{}", r.text());
    }
    {
        let mut sim = w.exec.sim.lock().unwrap();
        sim.life_nodes = vec![
            life_node("ls_a", None, 2, 100),
            life_node("ls_b", Some("ls_a"), 1, 200),
        ];
    }
    let r = w.h.post(
        "/api/v1/m14/growth/run",
        &json!({ "scope": "life_skill", "confirm_risk": true }),
    );
    assert_eq!(r.status, 200, "{}", r.text());
    let body: Value = r.json();
    assert_eq!(body["status"], "completed", "{body}");
    assert_eq!(w.exec.life_count(), 3);
    assert_eq!(body["steps"].as_array().map(|a| a.len()), Some(3));
    assert_eq!(
        w.h.backend.character.lock().unwrap().as_ref().unwrap().gold,
        Some(600),
        "1000 - 100 - 100 - 200 = 600（高于保留线 300）"
    );

    // 金币不可读时拒绝预算门写入。
    w.h.backend.character.lock().unwrap().as_mut().unwrap().gold = None;
    let r2 = w.h.post(
        "/api/v1/m14/growth/run",
        &json!({ "scope": "life_skill", "confirm_risk": true }),
    );
    assert_ne!(r2.status, 200);
}

#[test]
fn merchant_plan_only_and_rules() {
    let w = setup("m14-merchant");
    *w.h.backend.inventory_capacity.lock().unwrap() = Some(40);
    // 配置 10 部位中一个部位买 12 件，reserve 0。
    let cfg = w.h.post(
        "/api/v1/m14/settings",
        &json!({
            "merchant_strategy": {
                "return_town_ratio_pct": 85,
                "reserve_ratio_pct": 0,
                "slot_counts": { "weapon": 12 }
            }
        }),
    );
    assert_eq!(cfg.status, 200, "{}", cfg.text());

    // 未解锁拒绝规划。
    let locked = w.h.post(
        "/api/v1/m14/merchant/plan",
        &json!({ "unlocked": false, "shards": 2500 }),
    );
    assert_eq!(locked.status, 200);
    assert_eq!(locked.json()["status"], "rejected");
    assert_eq!(locked.json()["execution_mode"], "plan_only");

    let ok = w.h.post(
        "/api/v1/m14/merchant/plan",
        &json!({
            "unlocked": true,
            "shards": 2500,
            "quotes": [ { "slot": "weapon", "price": 100, "available_count": 99, "base_item_id": "sword" } ]
        }),
    );
    assert_eq!(ok.status, 200, "{}", ok.text());
    let body: Value = ok.json();
    assert_eq!(body["status"], "ok");
    assert_eq!(body["execution_mode"], "plan_only");
    let batches = body["batches"].as_array().unwrap();
    assert_eq!(batches.len(), 2, "12 件拆为 10 + 2 两批");
    assert_eq!(batches[0]["buy_count"], 10);
    assert_eq!(batches[1]["buy_count"], 2);
    assert_eq!(body["total_spent"], 1200);
}
