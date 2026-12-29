//! M16 宿主路由与执行安全状态机离线集成测试（`docs/m16-spec.md` 第 5 节）。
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
    ActionsFile, ClassRef, Command, ExecutorEntry, M16Actions, M16Constants, M16MethodKey,
    M16QueryKind, M16SingletonKey, ManagedFieldRead, ManagedMethodMode, ManagedSingleton,
    MethodSig, Outcome as ProtoOutcome, Reads, ReceiverRef, RefusedReason, Request, Response,
    SaveBusyRead, m16_field_specs,
};
use serde_json::{Value, json};
use support::{Harness, TempDir, unreachable_steam};

#[derive(Clone)]
enum EquipScript {
    OkUpdate,
    FailNoChange,
    OkNoChange,
}

struct SimState {
    commands: Vec<Command>,
    craft_calls: usize,
    craft_script: VecDeque<Result<SendOutcome, ExecError>>,
    apply_craft_on_send: bool,
    apply_even_on_nonok: bool,
    equip_calls: usize,
    equip_script: VecDeque<EquipScript>,
    buy_calls: usize,
    buy_script: VecDeque<Result<SendOutcome, ExecError>>,
    buy_random_output: Option<String>,
    apply_buy_on_send: bool,
    buy_unit_price: i64,
    ability_states: Vec<Value>,
    slots: [String; 4],
}

impl Default for SimState {
    fn default() -> Self {
        Self {
            commands: Vec::new(),
            craft_calls: 0,
            craft_script: VecDeque::new(),
            apply_craft_on_send: true,
            apply_even_on_nonok: false,
            equip_calls: 0,
            equip_script: VecDeque::new(),
            buy_calls: 0,
            buy_script: VecDeque::new(),
            buy_random_output: None,
            apply_buy_on_send: true,
            buy_unit_price: 300,
            ability_states: vec![
                json!({"key": "Valiant Strike", "name": "VS", "level_req": 1, "learned": true, "learned_level": 1, "equipped_slot": 0}),
                json!({"key": "Flame Strike", "name": "FS", "level_req": 5, "learned": true, "learned_level": 1, "equipped_slot": -1}),
            ],
            slots: [
                "Valiant Strike".to_owned(),
                String::new(),
                String::new(),
                String::new(),
            ],
        }
    }
}

struct FakeExecutor {
    sim: Mutex<SimState>,
    backend_slot: OnceLock<Arc<support::FakeBackend>>,
    open_calls: AtomicUsize,
    mouse_down: AtomicBool,
    now_ms: AtomicU64,
    arm_m16_flag: AtomicBool,
    merchant_shops_fail: AtomicBool,
    lose_game_on_buy: AtomicBool,
    recipe_gate: Mutex<Option<(Arc<std::sync::Barrier>, Arc<std::sync::Barrier>)>>,
}

impl Default for FakeExecutor {
    fn default() -> Self {
        Self {
            sim: Mutex::new(SimState::default()),
            backend_slot: OnceLock::new(),
            open_calls: AtomicUsize::new(0),
            mouse_down: AtomicBool::new(false),
            now_ms: AtomicU64::new(100_000),
            arm_m16_flag: AtomicBool::new(true),
            merchant_shops_fail: AtomicBool::new(false),
            lose_game_on_buy: AtomicBool::new(false),
            recipe_gate: Mutex::new(None),
        }
    }
}

impl FakeExecutor {
    fn backend(&self) -> &Arc<support::FakeBackend> {
        self.backend_slot.get().expect("backend initialized")
    }
    fn craft_count(&self) -> usize {
        self.sim.lock().unwrap().craft_calls
    }
    fn equip_count(&self) -> usize {
        self.sim.lock().unwrap().equip_calls
    }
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
        send_simulated(&strong, strong.backend(), request.command.clone())
    }

    fn close(self: Box<Self>) -> CloseReport {
        CloseReport {
            unload_ok: true,
            module_gone: Some(true),
            detail: None,
        }
    }
}

fn resp_ok(a: i32) -> SendOutcome {
    let mut r = Response::with_outcome(ProtoOutcome::Ok);
    r.returned_a = a;
    r.returned_b = 1;
    SendOutcome::Responded(r)
}

fn resp_json(v: Value) -> SendOutcome {
    let mut r = Response::with_outcome(ProtoOutcome::Ok);
    r.result = Some(serde_json::to_string(&v).unwrap());
    SendOutcome::Responded(r)
}

fn apply_craft_effect(
    backend: &support::FakeBackend,
    output_asset: &str,
    output_qty: i32,
    ingredients: &[deskrawl_exec_proto::M16IngredientSpec],
) {
    let mut guard = backend.inventory_slots.lock().unwrap();
    let slots = guard.get_or_insert_with(Vec::new);
    for ing in ingredients {
        for s in slots.iter_mut() {
            if s.item.as_ref().and_then(|i| i.asset.as_deref()) == Some(ing.asset.as_str()) {
                s.count = (s.count - ing.amount).max(0);
            }
        }
    }
    if let Some(existing) = slots
        .iter_mut()
        .find(|s| s.item.as_ref().and_then(|i| i.asset.as_deref()) == Some(output_asset))
    {
        existing.count += output_qty;
    } else {
        let next_index = slots.iter().map(|s| s.index).max().unwrap_or(0) + 1;
        slots.push(Slot {
            index: next_index,
            count: output_qty,
            uid: Some(format!("made-{next_index}")),
            slot_locked: false,
            item: Some(ItemDef {
                asset: Some(output_asset.to_owned()),
                item_type: 6,
                equip_slot: 0,
                base_rarity: 0,
                class_mask: 0,
                max_stack: 99,
            }),
            instance: InstanceState::None,
            issues: Vec::new(),
        });
    }
}

fn send_simulated(
    exec: &Arc<FakeExecutor>,
    backend: &Arc<support::FakeBackend>,
    cmd: Command,
) -> Result<SendOutcome, ExecError> {
    match &cmd {
        Command::Probe => return Ok(resp_ok(0)),
        Command::ArmM16(_) => {
            let mut r = Response::with_outcome(ProtoOutcome::Ok);
            r.m16_armed = exec.arm_m16_flag.load(Ordering::SeqCst);
            return Ok(SendOutcome::Responded(r));
        }
        Command::ArmM14(_) => {
            return Ok(SendOutcome::Responded(Response::with_outcome(
                ProtoOutcome::Ok,
            )));
        }
        Command::ArmManaged(_) => {
            let mut r = Response::with_outcome(ProtoOutcome::Ok);
            r.managed_armed = true;
            return Ok(SendOutcome::Responded(r));
        }
        Command::Unload => return Ok(resp_ok(0)),
        _ => {}
    }

    exec.sim.lock().unwrap().commands.push(cmd.clone());
    match cmd {
        Command::M16Query {
            kind: M16QueryKind::CraftRecipes,
            offset,
            limit,
        } => {
            if let Some((entered, release)) = exec.recipe_gate.lock().unwrap().take() {
                entered.wait();
                release.wait();
            }
            let recipes = default_recipes();
            let total = recipes.len();
            let start = (offset as usize).min(total);
            let end = start.saturating_add(limit as usize).min(total);
            let slice: Vec<Value> = recipes[start..end].to_vec();
            Ok(resp_json(
                json!({"total": total, "offset": start, "limit": limit, "recipes": slice}),
            ))
        }
        Command::M16Query {
            kind: M16QueryKind::AbilityBook,
            ..
        } => {
            let sim = exec.sim.lock().unwrap();
            let current_slots: Vec<Value> = sim.slots.iter().map(|s| json!(s)).collect();
            let mut abilities = sim.ability_states.clone();
            for a in abilities.iter_mut() {
                let key = a["key"].as_str().unwrap_or("");
                let pos = sim.slots.iter().position(|s| s == key);
                a["equipped_slot"] = json!(pos.map_or(-1, |i| i as i64));
            }
            Ok(resp_json(json!({
                "book_ready": true,
                "slots_ready": true,
                "abilities": abilities,
                "current_slots": current_slots,
            })))
        }
        Command::M16Query {
            kind: M16QueryKind::MerchantShops,
            ..
        } => {
            if exec.merchant_shops_fail.load(Ordering::SeqCst) {
                return Ok(SendOutcome::Responded(Response::with_outcome(
                    ProtoOutcome::Refused(RefusedReason::SaveBusy),
                )));
            }
            Ok(resp_json(
                json!({"total": 0, "offset": 0, "limit": 32, "items": []}),
            ))
        }
        Command::M16CraftRecipe {
            output_asset,
            ingredients,
            count,
            ..
        } => {
            let (script, apply_default) = {
                let mut sim = exec.sim.lock().unwrap();
                sim.craft_calls += 1;
                let s = sim
                    .craft_script
                    .pop_front()
                    .unwrap_or_else(|| Ok(resp_ok(1)));
                (s, sim.apply_craft_on_send)
            };
            let apply_flag = match &script {
                Ok(SendOutcome::Responded(r)) if r.outcome == ProtoOutcome::Ok => apply_default,
                Ok(SendOutcome::Responded(_)) => {
                    apply_default && exec.sim.lock().unwrap().apply_even_on_nonok
                }
                _ => apply_default,
            };
            if apply_flag {
                apply_craft_effect(backend, &output_asset, count as i32, &ingredients);
            }
            script
        }
        Command::M16EquipSkill {
            slot, ability_key, ..
        } => {
            let script = {
                let mut sim = exec.sim.lock().unwrap();
                sim.equip_calls += 1;
                sim.equip_script
                    .pop_front()
                    .unwrap_or(EquipScript::OkUpdate)
            };
            match script {
                EquipScript::OkUpdate => {
                    exec.sim.lock().unwrap().slots[slot as usize] = ability_key;
                    Ok(resp_ok(1))
                }
                EquipScript::FailNoChange => {
                    let mut r = Response::with_outcome(ProtoOutcome::Refused(
                        RefusedReason::CooldownOrNotReady,
                    ));
                    r.returned_a = 0;
                    Ok(SendOutcome::Responded(r))
                }
                EquipScript::OkNoChange => Ok(resp_ok(1)),
            }
        }
        Command::M16MerchantBuy {
            base_item_id,
            currency_asset,
            max_unit_price,
        } => {
            let (script, apply_flag, unit_price) = {
                let mut sim = exec.sim.lock().unwrap();
                sim.buy_calls += 1;
                let s = sim.buy_script.pop_front().unwrap_or_else(|| {
                    let mut r = Response::with_outcome(ProtoOutcome::Ok);
                    r.returned_a = sim.buy_unit_price.min(i64::from(max_unit_price)) as i32;
                    r.returned_b = 1;
                    Ok(SendOutcome::Responded(r))
                });
                (
                    s,
                    sim.apply_buy_on_send,
                    sim.buy_unit_price.min(i64::from(max_unit_price)),
                )
            };
            let should_apply = match &script {
                Ok(SendOutcome::Responded(r)) => r.outcome == ProtoOutcome::Ok && apply_flag,
                Ok(SendOutcome::TimedOut) => apply_flag,
                _ => false,
            };
            if exec.lose_game_on_buy.load(Ordering::SeqCst) {
                backend.lose_game.store(true, Ordering::SeqCst);
            }
            if should_apply {
                if let Some(cur) = &currency_asset {
                    let mut guard = backend.inventory_slots.lock().unwrap();
                    if let Some(slots) = guard.as_mut() {
                        for s in slots.iter_mut() {
                            if s.item.as_ref().and_then(|i| i.asset.as_deref())
                                == Some(cur.as_str())
                            {
                                s.count = (s.count - unit_price as i32).max(0);
                            }
                        }
                    }
                } else if let Some(c) = backend.character.lock().unwrap().as_mut()
                    && let Some(g) = c.gold.as_mut()
                {
                    *g = (*g - unit_price).max(0);
                }
                let out_asset = exec
                    .sim
                    .lock()
                    .unwrap()
                    .buy_random_output
                    .clone()
                    .unwrap_or_else(|| base_item_id.clone());
                apply_craft_effect(backend, &out_asset, 1, &[]);
                if out_asset == "CommonHelm1" {
                    let mut slots = backend.inventory_slots.lock().unwrap();
                    let item = slots
                        .as_mut()
                        .unwrap()
                        .last_mut()
                        .unwrap()
                        .item
                        .as_mut()
                        .unwrap();
                    item.item_type = 3;
                    item.equip_slot = 2;
                }
            }
            script
        }
        _ => Ok(resp_ok(0)),
    }
}

fn cls(name: &str) -> ClassRef {
    ClassRef {
        image: "Assembly-CSharp.dll".to_owned(),
        namespace: String::new(),
        name: name.to_owned(),
    }
}

fn fixture_m16_actions() -> M16Actions {
    let methods = M16MethodKey::ALL
        .into_iter()
        .enumerate()
        .map(|(i, key)| {
            let mode = key.mode();
            let cls_name = key.expected_class_name().unwrap_or("fb");
            ExecutorEntry {
                key: key.as_str().to_owned(),
                class: cls(cls_name),
                method: MethodSig {
                    token: 0x0600_0001 + i as u32,
                    is_static: mode == ManagedMethodMode::Static,
                    params: key
                        .expected_params()
                        .iter()
                        .map(|s| (*s).to_owned())
                        .collect(),
                    returns: key.expected_returns().to_owned(),
                },
                rva: 0x1000 + (i as u32) * 64,
                code_sha256_16: "0123456789abcdef0123456789abcdef".to_owned(),
                receiver: if mode == ManagedMethodMode::Singleton {
                    Some(ReceiverRef {
                        class: cls(cls_name),
                        static_field: "myv".to_owned(),
                    })
                } else {
                    None
                },
                args: Vec::new(),
            }
        })
        .collect();
    let singletons = M16SingletonKey::ALL
        .into_iter()
        .map(|sk| ManagedSingleton {
            key: sk.as_str().to_owned(),
            class: cls(sk.class_name()),
            static_field: "myv".to_owned(),
        })
        .collect();
    let fields = m16_field_specs()
        .into_iter()
        .enumerate()
        .map(|(i, s)| ManagedFieldRead {
            key: s.key.to_owned(),
            class: cls(s.class_name),
            field_offset: 24 + (i as u32) * 4,
            value_type: s
                .value_type
                .unwrap_or(match s.key {
                    "recipe_ingredients" => "CraftingIngredient[]",
                    "book_ability_dict" => {
                        "System.Collections.Generic.Dictionary<System.String,AbilityData>"
                    }
                    "save_item_dict" => {
                        "System.Collections.Generic.Dictionary<System.String,ItemData>"
                    }
                    "area_game_area" => "GameArea",
                    "save_character_mode" => "CharacterMode",
                    _ => "ItemData",
                })
                .to_owned(),
            is_static: false,
        })
        .collect();
    M16Actions {
        methods,
        singletons,
        fields,
        constants: M16Constants {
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
      "receiver": { "class": { "image": "Fixture.Game.dll", "namespace": "", "name": "TraderPanel" }, "static_field": "Current" },
      "args": []
    },
    {
      "key": "storage_deposit_all",
      "class": { "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "Vault" },
      "method": { "token": 100663299, "static": false, "params": [], "returns": "System.ValueTuple<System.Int32,System.Int32>" },
      "rva": 12288,
      "code_sha256_16": "0123456789abcdef0123456789abcdef",
      "receiver": { "class": { "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "Vault" }, "static_field": "Shared" },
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
    file.m16 = Some(fixture_m16_actions());
    file.validate().unwrap();
    file
}

fn default_recipes() -> Vec<Value> {
    vec![
        json!({
            "output_asset": "GemRuby2",
            "output_qty": 1,
            "gold_cost": 300,
            "can_craft": true,
            "ingredients": [{"asset": "GemRuby1", "amount": 10}],
        }),
        json!({
            "output_asset": "GemRuby3",
            "output_qty": 1,
            "gold_cost": 1300,
            "can_craft": true,
            "ingredients": [{"asset": "GemRuby2", "amount": 10}],
        }),
    ]
}

fn gem_slot(index: u32, asset: &str, count: i32) -> Slot {
    Slot {
        index,
        count,
        uid: Some(format!("u-{index}")),
        slot_locked: false,
        item: Some(ItemDef {
            asset: Some(asset.to_owned()),
            item_type: 6,
            equip_slot: 0,
            base_rarity: 0,
            class_mask: 0,
            max_stack: 99,
        }),
        instance: InstanceState::None,
        issues: Vec::new(),
    }
}

struct World {
    h: Harness,
    exec: Arc<FakeExecutor>,
}

fn backup_count(h: &Harness) -> usize {
    let dir = h.app.store().data_dir().game_saves_backup_dir();
    fs::read_dir(dir).map(|it| it.count()).unwrap_or(0)
}

fn pending_path(h: &Harness) -> PathBuf {
    h.app
        .store()
        .data_dir()
        .runtime_dir()
        .join("m16-craft-pending.json")
}

fn setup(name: &str) -> World {
    let dir = TempDir::new(name);
    let game_dir = dir.path().join("fake-game");
    fs::create_dir_all(&game_dir).unwrap();
    fs::write(
        game_dir.join("GameAssembly.dll"),
        b"fake-game-assembly-for-m16",
    )
    .unwrap();

    let exec = Arc::new(FakeExecutor::default());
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
    ec.insert(EnumKind::ItemType, vec![("Gem".to_owned(), 6)]);
    *backend.catalog_override.lock().unwrap() = Some(ec);
    *backend.inventory_slots.lock().unwrap() = Some(vec![
        gem_slot(0, "GemRuby1", 30),
        gem_slot(1, "GemRuby2", 0),
    ]);
    *backend.character.lock().unwrap() = Some(deskrawl_game::CharacterEquipment {
        level: Some(6),
        gold: Some(10_000),
        ..Default::default()
    });
    h.connect();
    World { h, exec }
}

fn patch_m16(h: &Harness, settings: Value) -> Value {
    let needs_confirm = [
        "gem_recipe_enabled",
        "merchant_buy_enabled",
        "skill_preset_enabled",
        "skill_auto_preset_enabled",
    ]
    .iter()
    .any(|k| settings.get(*k).and_then(Value::as_bool) == Some(true));
    let mut body = json!({ "settings": settings });
    if needs_confirm {
        body["confirm_risk"] = json!(true);
    }
    let r = h.post("/api/v1/m16/skills/presets", &body);
    assert_eq!(r.status, 200, "更新 m16 设置失败：{}", r.text());
    r.json()
}

#[test]
fn presets_crud_revision_and_validation() {
    let w = setup("m16-presets");
    let initial = w.h.get("/api/v1/m16/skills/presets");
    assert_eq!(initial.status, 200);
    assert_eq!(initial.json()["settings"]["skill_preset_enabled"], false);

    let presets = json!([
        {"name": "低级", "min_player_level": 1, "slots": ["Valiant Strike", "", "", ""]},
        {"name": "中级", "min_player_level": 5, "slots": ["Flame Strike", "Valiant Strike", "", ""]}
    ]);
    let saved = patch_m16(
        &w.h,
        json!({"skill_presets": presets, "skill_preset_enabled": true}),
    );
    let rev1 = saved["revision"].as_str().unwrap().to_owned();
    assert_eq!(rev1.len(), 16);

    // 乐观锁冲突返回 409
    let stale = w.h.post(
        "/api/v1/m16/skills/presets",
        &json!({"settings": {"skill_presets": []}, "expected_revision": "0000000000000000"}),
    );
    assert_eq!(stale.status, 409, "{}", stale.text());

    // 正确 revision 保存成功
    let ok_upd = w.h.post(
        "/api/v1/m16/skills/presets",
        &json!({"settings": {"skill_presets": presets}, "expected_revision": rev1}),
    );
    assert_eq!(ok_upd.status, 200);

    // 同一预设两个非空槽重复技能 → 400
    let dup = w.h.post(
        "/api/v1/m16/skills/presets",
        &json!({"settings": {"skill_presets": [
            {"name": "重复", "min_player_level": 1, "slots": ["Flame Strike", "Flame Strike", "", ""]}
        ]}}),
    );
    assert_eq!(dup.status, 400, "{}", dup.text());

    // 开自动切换但未开 confirm_auto → 400
    let auto_no_confirm = w.h.post(
        "/api/v1/m16/skills/presets",
        &json!({"settings": {"skill_auto_preset_enabled": true, "confirm_auto": false}}),
    );
    assert_eq!(auto_no_confirm.status, 400);

    // 开自动切换且 confirm_auto=true 但 skill_preset_enabled 被关掉 → 400
    let auto_no_master = w.h.post(
        "/api/v1/m16/skills/presets",
        &json!({"settings": {"skill_auto_preset_enabled": true, "confirm_auto": true, "skill_preset_enabled": false}}),
    );
    assert_eq!(auto_no_master.status, 400);
}

#[test]
fn craft_happy_path_stepwise_backup_and_budget_truncation() {
    let w = setup("m16-craft-ok");
    // 未开开关 → 400
    let off = w.h.post(
        "/api/v1/m16/craft/run",
        &json!({"output_asset": "GemRuby2", "times": 1, "confirm_risk": true}),
    );
    assert_eq!(off.status, 400);
    // 未 confirm_risk → 400
    patch_m16(&w.h, json!({"gem_recipe_enabled": true}));
    let no_conf = w.h.post(
        "/api/v1/m16/craft/run",
        &json!({"output_asset": "GemRuby2", "times": 1}),
    );
    assert_eq!(no_conf.status, 400);
    assert_eq!(w.exec.craft_count(), 0);

    // 预算规划预览：金币 10000，reserve 9950 → 剩 50 不够 300 → 不可执行
    let plan_v =
        w.h.get("/api/v1/m16/craft/recipes?output_asset=GemRuby2&max_times=5&reserve_gold=9950");
    assert_eq!(plan_v.status, 200, "{}", plan_v.text());
    assert_eq!(plan_v.json()["plan"]["executable"], false);
    assert_eq!(
        plan_v.json()["plan"]["reason"],
        "insufficient_gold_after_reserve"
    );

    let before_backups = backup_count(&w.h);
    let run = w.h.post(
        "/api/v1/m16/craft/run",
        &json!({"output_asset": "GemRuby2", "times": 2, "reserve_gold": 100, "confirm_risk": true}),
    );
    assert_eq!(run.status, 200, "{}", run.text());
    let v = run.json();
    assert_eq!(v["status"], "completed", "{v}");
    assert_eq!(v["steps"].as_array().unwrap().len(), 2);
    assert_eq!(w.exec.craft_count(), 2, "每次只调用 count=1 制作一次");
    assert!(backup_count(&w.h) >= before_backups + 2, "每轮应有独立备份");

    // 背包数量核验：30 - 20 = 10，GemRuby2 产出 2（经只读背包快照接口或直接读 backend）
    let slots = w.h.backend.inventory_slots.lock().unwrap().clone().unwrap();
    let mat_count: i32 = slots
        .iter()
        .filter(|s| s.item.as_ref().and_then(|i| i.asset.as_deref()) == Some("GemRuby1"))
        .map(|s| s.count)
        .sum();
    let out_count: i32 = slots
        .iter()
        .filter(|s| s.item.as_ref().and_then(|i| i.asset.as_deref()) == Some("GemRuby2"))
        .map(|s| s.count)
        .sum();
    assert_eq!(mat_count, 10);
    assert_eq!(out_count, 2);
}

#[test]
fn craft_backup_failure_online_and_pending_gates() {
    let w = setup("m16-craft-gates");
    patch_m16(&w.h, json!({"gem_recipe_enabled": true}));

    // 1. 备份失败：不装钩子开会话、0 制作、无 pending
    *w.h.backend.save_dirs.lock().unwrap() = vec![w.h.dir.path().join("nonexistent-save-dir")];
    let bf = w.h.post(
        "/api/v1/m16/craft/run",
        &json!({"output_asset": "GemRuby2", "times": 1, "confirm_risk": true}),
    );
    assert_eq!(bf.status, 409, "{}", bf.text());
    assert_eq!(w.exec.open_calls.load(Ordering::SeqCst), 0);
    assert_eq!(w.exec.craft_count(), 0);
    assert!(!pending_path(&w.h).exists());

    // 恢复备份目录，改在线角色 → 400 且不发命令
    // 从 Harness 原 save_dirs 恢复：重新建一个真实存在的目录并写入一个假存档文件。
    let save_dir = w.h.dir.path().join("restored-saves");
    fs::create_dir_all(&save_dir).unwrap();
    fs::write(save_dir.join("save.json"), b"{}").unwrap();
    *w.h.backend.save_dirs.lock().unwrap() = vec![save_dir];

    w.h.backend.online.store(true, Ordering::SeqCst);
    let onl = w.h.post(
        "/api/v1/m16/craft/run",
        &json!({"output_asset": "GemRuby2", "times": 1, "confirm_risk": true}),
    );
    assert_eq!(onl.status, 400, "{}", onl.text());
    assert_eq!(w.exec.craft_count(), 0);
    w.h.backend.online.store(false, Ordering::SeqCst);

    // 2. 手动放入合法 pending 标记 → 拒绝叠加 409；清除后可执行
    let pending_rec = json!({
        "schema": 1,
        "intent_id": "manual-intent-1",
        "output_asset": "GemRuby2",
        "output_qty": 1,
        "ingredients": [{"asset": "GemRuby1", "amount": 10}],
        "materials_before": [{"asset": "GemRuby1", "count": 30}],
        "output_before": 0,
        "gold_before": 10000,
        "gold_cost": 300,
        "started_at_ms": 1
    });
    fs::create_dir_all(pending_path(&w.h).parent().unwrap()).unwrap();
    fs::write(
        pending_path(&w.h),
        serde_json::to_vec(&pending_rec).unwrap(),
    )
    .unwrap();

    let conflict = w.h.post(
        "/api/v1/m16/craft/run",
        &json!({"output_asset": "GemRuby2", "times": 1, "confirm_risk": true}),
    );
    assert_eq!(conflict.status, 409, "{}", conflict.text());
    assert_eq!(w.exec.craft_count(), 0);

    let wrong_id = w.h.post(
        "/api/v1/m16/craft/pending/clear",
        &json!({"confirm_risk": true, "intent_id": "wrong"}),
    );
    assert_eq!(wrong_id.status, 409);

    let clear = w.h.post(
        "/api/v1/m16/craft/pending/clear",
        &json!({"confirm_risk": true, "intent_id": "manual-intent-1"}),
    );
    assert_eq!(clear.status, 200, "{}", clear.text());
    assert!(!pending_path(&w.h).exists());

    let run = w.h.post(
        "/api/v1/m16/craft/run",
        &json!({"output_asset": "GemRuby2", "times": 1, "confirm_risk": true}),
    );
    assert_eq!(run.status, 200, "{}", run.text());
    assert_eq!(w.exec.craft_count(), 1);
}

#[test]
fn craft_timeout_never_reissues_and_keeps_pending_on_uncertain() {
    let w = setup("m16-craft-timeout");
    patch_m16(&w.h, json!({"gem_recipe_enabled": true}));

    // 场景 A：超时且暂未消耗，冻结后续操作，craft_calls 保持 1（不重发）
    {
        let mut sim = w.exec.sim.lock().unwrap();
        sim.apply_craft_on_send = false;
        sim.craft_script.push_back(Ok(SendOutcome::TimedOut));
    }
    let r1 = w.h.post(
        "/api/v1/m16/craft/run",
        &json!({"output_asset": "GemRuby2", "times": 5, "confirm_risk": true}),
    );
    assert_eq!(r1.status, 200, "{}", r1.text());
    assert_eq!(r1.json()["status"], "pending_unresolved");
    let blocked = w.h.post(
        "/api/v1/m16/craft/run",
        &json!({"confirm_risk":true,"output_asset":"GemRuby2","times":1}),
    );
    assert_eq!(blocked.status, 409);
    let clear = w.h.post(
        "/api/v1/m16/craft/pending/clear",
        &json!({"confirm_risk":true,"intent_id":r1.json()["pending_after"]["intent_id"]}),
    );
    assert_eq!(clear.status, 200, "{}", clear.text());
    assert_eq!(w.exec.craft_count(), 1, "超时不允许重发");

    // 场景 B：返回 Ok 但外部快照无变化（无法确认）→ 保留 pending 并冻结后续写入
    {
        let mut sim = w.exec.sim.lock().unwrap();
        sim.craft_script.push_back(Ok(resp_ok(1))); // 下一次脚本成功返回但不应用效果
        sim.apply_craft_on_send = false;
    }
    let r2 = w.h.post(
        "/api/v1/m16/craft/run",
        &json!({"output_asset": "GemRuby2", "times": 3, "confirm_risk": true}),
    );
    assert_eq!(r2.status, 200, "{}", r2.text());
    assert_eq!(r2.json()["status"], "pending_unresolved", "{}", r2.text());
    assert_eq!(w.exec.craft_count(), 2);
    assert!(pending_path(&w.h).exists(), "不确定结果必须保留 pending");

    // pending 存在期间新制作请求直接 409
    let again = w.h.post(
        "/api/v1/m16/craft/run",
        &json!({"output_asset": "GemRuby2", "times": 1, "confirm_risk": true}),
    );
    assert_eq!(again.status, 409);
    assert_eq!(w.exec.craft_count(), 2);
}

#[test]
fn skill_apply_stepwise_and_stops_on_first_failure() {
    let w = setup("m16-skill-apply");
    patch_m16(
        &w.h,
        json!({
            "skill_preset_enabled": true,
            "skill_presets": [
                {"name": "双技能", "min_player_level": 5, "slots": ["Flame Strike", "Valiant Strike", "", ""]}
            ]
        }),
    );

    let ov = w.h.get("/api/v1/m16/skills");
    assert_eq!(ov.status, 200, "{}", ov.text());
    assert_eq!(ov.json()["plan"]["status"], "planned");
    assert_eq!(ov.json()["plan"]["steps"].as_array().unwrap().len(), 2);

    // 手动 apply 不带 confirm_risk → 400
    let nc = w.h.post("/api/v1/m16/skills/apply", &json!({}));
    assert_eq!(nc.status, 400);

    // 正常执行：逐步切 2 个槽，最终槽位与预设一致
    let ok =
        w.h.post("/api/v1/m16/skills/apply", &json!({"confirm_risk": true}));
    assert_eq!(ok.status, 200, "{}", ok.text());
    assert_eq!(ok.json()["status"], "completed", "{}", ok.text());
    assert_eq!(w.exec.equip_count(), 2);
    assert_eq!(
        w.exec.sim.lock().unwrap().slots,
        ["Flame Strike", "Valiant Strike", "", ""]
    );

    // 再应用一次 → already_active 不再发写命令
    let noop = w.h.post(
        "/api/v1/m16/skills/apply",
        &json!({"preset_name": "双技能", "confirm_risk": true}),
    );
    assert_eq!(noop.status, 200);
    assert_eq!(noop.json()["status"], "already_active");
    assert_eq!(w.exec.equip_count(), 2);

    // 第一槽失败立即停止，绝不执行第二槽：构造当前槽全空（制造 2 个差异槽），第一步脚本 FailNoChange
    {
        let mut sim = w.exec.sim.lock().unwrap();
        sim.slots = [
            String::new(),
            "Valiant Strike".to_owned(),
            String::new(),
            String::new(),
        ];
        // 让 4 槽中有 2 个差异：slot0=Flame Strike(不同), slot1=Valiant Strike(相同) → 只构造 1 个差异?
        // 改预设为 slot0=Flame Strike, slot1=Flame Strike 不行（重复校验）；用另一个双技能预设槽位。
        sim.slots = [
            "Valiant Strike".to_owned(),
            String::new(),
            String::new(),
            String::new(),
        ];
        sim.equip_script.push_back(EquipScript::FailNoChange);
    }
    // 当前 ["Valiant Strike", "", "", ""] vs 预设 ["Flame Strike", "Valiant Strike", "", ""] → 2 个差异槽
    let fail =
        w.h.post("/api/v1/m16/skills/apply", &json!({"confirm_risk": true}));
    assert_eq!(fail.status, 200, "{}", fail.text());
    assert_eq!(fail.json()["status"], "stopped_unexpected");
    assert_eq!(fail.json()["steps"].as_array().unwrap().len(), 1);
    assert_eq!(w.exec.equip_count(), 3, "第一槽失败后不得执行第二槽");

    // 低等级角色指定不可执行预设 → 400 不发命令
    w.h.backend
        .character
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .level = Some(2);
    let locked = w.h.post(
        "/api/v1/m16/skills/apply",
        &json!({"preset_name": "双技能", "confirm_risk": true}),
    );
    assert_eq!(locked.status, 400, "{}", locked.text());
    assert_eq!(w.exec.equip_count(), 3);

    // 组件返回 Ok 但外部回读槽位未变 → 判定 readback_mismatch 并立即停止后续槽
    w.h.backend
        .character
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .level = Some(6);
    {
        let mut sim = w.exec.sim.lock().unwrap();
        sim.slots = [
            "Valiant Strike".to_owned(),
            String::new(),
            String::new(),
            String::new(),
        ];
        sim.equip_script.push_back(EquipScript::OkNoChange);
    }
    let mismatch =
        w.h.post("/api/v1/m16/skills/apply", &json!({"confirm_risk": true}));
    assert_eq!(mismatch.status, 200, "{}", mismatch.text());
    assert_eq!(mismatch.json()["status"], "unknown_stopped_readback");
    assert_eq!(w.exec.equip_count(), 4, "回读不一致不得继续后续槽位");
}

#[test]
fn merchant_buy_gates_budget_and_pending_freeze() {
    let w = setup("m16-merchant-gates");
    // 未开开关 400
    let off = w.h.post(
        "/api/v1/m16/merchant/run",
        &json!({"confirm_risk": true, "max_count": 1}),
    );
    assert_eq!(off.status, 400);
    patch_m16(&w.h, json!({"merchant_buy_enabled": true}));
    // 未 confirm_risk 400
    let nc =
        w.h.post("/api/v1/m16/merchant/run", &json!({"max_count": 1}));
    assert_eq!(nc.status, 400);

    // 备份失败：不开会话、0 购买、无 pending
    *w.h.backend.save_dirs.lock().unwrap() = vec![w.h.dir.path().join("nonexistent-save-dir")];
    let bf = w.h.post(
        "/api/v1/m16/merchant/run",
        &json!({"confirm_risk": true, "max_count": 1}),
    );
    assert_eq!(bf.status, 409, "{}", bf.text());
    assert_eq!(w.exec.open_calls.load(Ordering::SeqCst), 0);
    assert_eq!(w.exec.sim.lock().unwrap().buy_calls, 0);
    assert!(
        !w.h.app
            .store()
            .data_dir()
            .runtime_dir()
            .join("m16-merchant-pending.json")
            .exists()
    );

    let save_dir = w.h.dir.path().join("merchant-saves");
    fs::create_dir_all(&save_dir).unwrap();
    fs::write(save_dir.join("save.json"), b"{}").unwrap();
    *w.h.backend.save_dirs.lock().unwrap() = vec![save_dir];

    // 在线角色拒绝
    w.h.backend.online.store(true, Ordering::SeqCst);
    let onl = w.h.post(
        "/api/v1/m16/merchant/run",
        &json!({"confirm_risk": true, "max_count": 1}),
    );
    assert_eq!(onl.status, 400);
    w.h.backend.online.store(false, Ordering::SeqCst);

    // 预算保留线截断：金币 10000，reserve 9500，报价 300 和 400 → 只买得起一次 300
    let run = w.h.post(
        "/api/v1/m16/merchant/run",
        &json!({
            "confirm_risk": true,
            "reserve_amount": 9500,
            "max_count": 5,
            "quotes": [
                {"base_item_id": "GemRuby2", "slot": "Gem", "price": 300},
                {"base_item_id": "GemRuby3", "slot": "Gem", "price": 400}
            ]
        }),
    );
    assert_eq!(run.status, 200, "{}", run.text());
    assert_eq!(run.json()["status"], "completed_budget_or_list_exhausted");
    assert_eq!(run.json()["steps"].as_array().unwrap().len(), 1);
    assert_eq!(w.exec.sim.lock().unwrap().buy_calls, 1);
    assert_eq!(
        w.h.backend.character.lock().unwrap().as_ref().unwrap().gold,
        Some(9_700)
    );

    // 手工写入残留 pending → 拒绝叠加 409；人工清除后恢复
    let mpp =
        w.h.app
            .store()
            .data_dir()
            .runtime_dir()
            .join("m16-merchant-pending.json");
    fs::write(
        &mpp,
        serde_json::to_vec(&json!({
            "schema": 1, "intent_id": "m-intent-1", "base_item_id": "GemRuby2",
            "currency_asset": null, "quoted_price": 300, "currency_before": 9700,
            "item_before": 0, "started_at_ms": 1
        }))
        .unwrap(),
    )
    .unwrap();
    let frozen = w.h.post(
        "/api/v1/m16/merchant/run",
        &json!({"confirm_risk": true, "max_count": 1, "quotes": [{"base_item_id": "GemRuby2", "slot": "Gem", "price": 300}]}),
    );
    assert_eq!(frozen.status, 409, "{}", frozen.text());
    assert_eq!(w.exec.sim.lock().unwrap().buy_calls, 1);

    let clr = w.h.post(
        "/api/v1/m16/merchant/pending/clear",
        &json!({"confirm_risk": true, "intent_id": "m-intent-1"}),
    );
    assert_eq!(clr.status, 200, "{}", clr.text());
    assert!(!mpp.exists());
}

#[test]
fn merchant_buy_blind_box_verifies_by_currency_and_occupied_slots() {
    let w = setup("m16-merchant-blindbox");
    patch_m16(&w.h, json!({"merchant_buy_enabled": true}));
    let save_dir = w.h.dir.path().join("blindbox-saves");
    fs::create_dir_all(&save_dir).unwrap();
    fs::write(save_dir.join("save.json"), b"{}").unwrap();
    *w.h.backend.save_dirs.lock().unwrap() = vec![save_dir];

    install_merchant_catalog(&w);
    // 初始背包：2000 个 SoulShard 材料 + 1 件装备；盲盒模板 RandomHelm 不在背包中。
    apply_craft_effect(&w.h.backend, "SoulShard", 2000, &[]);
    apply_craft_effect(&w.h.backend, "UncommonPant1", 1, &[]);
    {
        let mut sim = w.exec.sim.lock().unwrap();
        sim.buy_unit_price = 6;
        sim.buy_random_output = Some("CommonHelm1".to_owned());
    }

    let r = w.h.post(
        "/api/v1/m16/merchant/run",
        &json!({
            "confirm_risk": true,
            "currency_asset": "SoulShard",
            "reserve_amount": 100,
            "max_count": 1,
            "max_unit_price": 50,
            "quotes": [{"base_item_id": "RandomHelm", "slot": "Helm", "price": 6}]
        }),
    );
    assert_eq!(r.status, 200, "{}", r.text());
    let body = r.json();
    assert_eq!(body["status"], "completed", "{body}");
    assert_eq!(body["steps"].as_array().unwrap().len(), 1);
    assert_eq!(body["steps"][0]["status"], "ok");
    assert_eq!(body["steps"][0]["verification"]["currency_spent"], 6);
    assert_eq!(body["steps"][0]["verification"]["occupied_gained"], 1);
    assert!(
        body["pending_after"].is_null() || body.get("pending_after").is_none(),
        "{body}"
    );

    let inv =
        w.h.backend
            .inventory_slots
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_default();
    let count_of = |name: &str| -> i32 {
        inv.iter()
            .filter(|s| s.item.as_ref().and_then(|i| i.asset.as_deref()) == Some(name))
            .map(|s| s.count)
            .sum()
    };
    assert_eq!(count_of("SoulShard"), 1994);
    assert_eq!(count_of("RandomHelm"), 0);
    assert_eq!(count_of("CommonHelm1"), 1);
    assert_eq!(w.exec.sim.lock().unwrap().buy_calls, 1);
}

#[test]
fn merchant_buy_timeout_no_retry_and_uncertain_keeps_pending() {
    let w = setup("m16-merchant-timeout");
    patch_m16(&w.h, json!({"merchant_buy_enabled": true}));

    // 1. 超时且暂未扣款，保留 pending，绝不重发
    {
        let mut sim = w.exec.sim.lock().unwrap();
        sim.apply_buy_on_send = false;
        sim.buy_script.push_back(Ok(SendOutcome::TimedOut));
    }
    let r1 = w.h.post(
        "/api/v1/m16/merchant/run",
        &json!({
            "confirm_risk": true, "max_count": 5,
            "quotes": [{"base_item_id": "GemRuby2", "slot": "Gem", "price": 300}]
        }),
    );
    assert_eq!(r1.status, 200, "{}", r1.text());
    assert_eq!(r1.json()["status"], "pending_unresolved");
    let blocked = w.h.post("/api/v1/m16/merchant/run",&json!({"confirm_risk":true,"max_count":1,"quotes":[{"base_item_id":"GemRuby2","slot":"Gem","price":300}]}));
    assert_eq!(blocked.status, 409);
    let clear = w.h.post(
        "/api/v1/m16/merchant/pending/clear",
        &json!({"confirm_risk":true,"intent_id":r1.json()["pending_after"]["intent_id"]}),
    );
    assert_eq!(clear.status, 200, "{}", clear.text());
    assert_eq!(w.exec.sim.lock().unwrap().buy_calls, 1, "超时不允许重发");

    // 2. 返回 Ok 但未扣款未发货 → 外部核验不一致，保留 pending 并冻结后续
    {
        let mut sim = w.exec.sim.lock().unwrap();
        sim.apply_buy_on_send = false;
    }
    let r2 = w.h.post(
        "/api/v1/m16/merchant/run",
        &json!({
            "confirm_risk": true, "max_count": 3,
            "quotes": [{"base_item_id": "GemRuby2", "slot": "Gem", "price": 300}]
        }),
    );
    assert_eq!(r2.status, 200, "{}", r2.text());
    assert_eq!(r2.json()["status"], "pending_unresolved");
    assert_eq!(w.exec.sim.lock().unwrap().buy_calls, 2);
    let again = w.h.post(
        "/api/v1/m16/merchant/run",
        &json!({"confirm_risk": true, "max_count": 1, "quotes": [{"base_item_id": "GemRuby2", "slot": "Gem", "price": 300}]}),
    );
    assert_eq!(again.status, 409);
    assert_eq!(w.exec.sim.lock().unwrap().buy_calls, 2);
}

#[test]
fn m16_review_regressions_confirm_risk_backup_race_query_snapshot_and_flag() {
    let w = setup("m16-regressions");

    // FX-02：false -> true 开启任意 M16 写开关必须 confirm_risk: true
    for key in [
        "gem_recipe_enabled",
        "merchant_buy_enabled",
        "skill_preset_enabled",
    ] {
        let r = w.h.post(
            "/api/v1/m16/skills/presets",
            &json!({ "settings": { key: true } }),
        );
        assert_eq!(
            r.status,
            400,
            "{key} 未传 confirm_risk 应被拒：{}",
            r.text()
        );
    }
    // 传入 confirm_risk: true 允许开启，关闭无需 confirm_risk
    patch_m16(&w.h, json!({ "gem_recipe_enabled": true }));
    let off = w.h.post(
        "/api/v1/m16/skills/presets",
        &json!({ "settings": { "gem_recipe_enabled": false } }),
    );
    assert_eq!(off.status, 200, "关闭开关不应要求 confirm_risk");

    // FX-11：craft/recipes 非法查询参数必须返回 400（不静默夹取）
    for q in [
        "?max_times=abc",
        "?max_times=0",
        "?max_times=11",
        "?reserve_gold=-1",
        "?reserve_gold=nope",
    ] {
        let r = w.h.get(&format!("/api/v1/m16/craft/recipes{q}"));
        assert_eq!(r.status, 400, "{q} 应返回 400：{}", r.text());
    }

    // FX-11：MerchantShops 失败时错误向上透传，不吞掉错误回退 M14
    w.exec.merchant_shops_fail.store(true, Ordering::SeqCst);
    let ov = w.h.get("/api/v1/m16/merchant/overview");
    assert_ne!(ov.status, 200, "MerchantShops 失败不应被静默吞掉");
    assert!(
        ov.text().contains("M16 查询被拒绝"),
        "应保留原始 M16 错误：{}",
        ov.text()
    );
    w.exec.merchant_shops_fail.store(false, Ordering::SeqCst);

    // FX-03：技能预设不存在或 already_active 时不产生冗余备份
    patch_m16(
        &w.h,
        json!({
            "skill_preset_enabled": true,
            "skill_presets": [
                {"name": "当前已生效", "min_player_level": 1, "slots": ["Valiant Strike", "", "", ""]}
            ]
        }),
    );
    let b0 = backup_count(&w.h);
    let missing = w.h.post(
        "/api/v1/m16/skills/apply",
        &json!({"preset_name": "不存在", "confirm_risk": true}),
    );
    assert_eq!(missing.status, 404);
    assert_eq!(backup_count(&w.h), b0, "预设不存在不应产生备份");

    let active = w.h.post(
        "/api/v1/m16/skills/apply",
        &json!({"preset_name": "当前已生效", "confirm_risk": true}),
    );
    assert_eq!(active.status, 200);
    assert_eq!(active.json()["status"], "already_active");
    assert_eq!(backup_count(&w.h), b0, "already_active 不应产生备份");

    // FX-04：并发两个 m16_craft_run 请求，后到达者立即返回 409 且不创建额外备份
    patch_m16(&w.h, json!({ "gem_recipe_enabled": true }));
    let entered = Arc::new(std::sync::Barrier::new(2));
    let release = Arc::new(std::sync::Barrier::new(2));
    *w.exec.recipe_gate.lock().unwrap() = Some((Arc::clone(&entered), Arc::clone(&release)));
    let b1 = backup_count(&w.h);
    let app_bg = Arc::clone(&w.h.app);
    let t1 = std::thread::spawn(move || app_bg.m16_craft_run("GemRuby2", 1, 0, true, None));
    entered.wait();
    let b_during = backup_count(&w.h);
    let race = w.h.post(
        "/api/v1/m16/craft/run",
        &json!({"output_asset": "GemRuby2", "times": 1, "confirm_risk": true}),
    );
    assert_eq!(
        race.status,
        409,
        "并发执行应被操作槽互斥拒绝：{}",
        race.text()
    );
    assert_eq!(backup_count(&w.h), b_during, "并发被拒前不应创建额外备份");
    release.wait();
    let r_first = t1.join().unwrap();
    assert!(r_first.is_ok(), "首请求应正常完成：{r_first:?}");
    assert!(backup_count(&w.h) > b1);

    // FX-05：merchant_buy 非 Ok/超时时若快照读取失败，必须保留 pending，绝不得误判 not_executed
    let w_snap = setup("m16-snap-fail");
    patch_m16(&w_snap.h, json!({ "merchant_buy_enabled": true }));
    {
        let mut sim = w_snap.exec.sim.lock().unwrap();
        sim.apply_buy_on_send = false;
        sim.buy_script.push_back(Ok(SendOutcome::TimedOut));
    }
    w_snap.exec.lose_game_on_buy.store(true, Ordering::SeqCst);
    let r_uncertain = w_snap.h.post(
        "/api/v1/m16/merchant/run",
        &json!({
            "confirm_risk": true, "max_count": 1,
            "quotes": [{"base_item_id": "GemRuby2", "slot": "Gem", "price": 300}]
        }),
    );
    assert_eq!(r_uncertain.status, 200, "{}", r_uncertain.text());
    assert_eq!(
        r_uncertain.json()["status"],
        "pending_unresolved",
        "快照失败应保持 pending_unresolved 而非 not_executed：{}",
        r_uncertain.text()
    );
    let mpp = w_snap
        .h
        .app
        .store()
        .data_dir()
        .runtime_dir()
        .join("m16-merchant-pending.json");
    assert!(
        mpp.exists(),
        "快照读取失败时必须保留 m16-merchant-pending.json"
    );
    assert!(
        r_uncertain.json()["steps"][0]["verification"]["snapshot_error"].is_string(),
        "应报告 snapshot_error：{}",
        r_uncertain.text()
    );

    // FX-12：ArmM16 返回 Ok 但 m16_armed=false 时必须拒绝使用该会话
    let w2 = setup("m16-flag-check");
    w2.exec.arm_m16_flag.store(false, Ordering::SeqCst);
    let bad_arm = w2.h.get("/api/v1/m16/skills");
    assert_ne!(bad_arm.status, 200, "m16_armed=false 时应拒绝");
    assert!(
        bad_arm.text().contains("ArmM16"),
        "错误文案应说明 ArmM16 未就绪：{}",
        bad_arm.text()
    );
}

fn install_merchant_catalog(w: &World) {
    use deskrawl_core::EnumKind;
    let mut catalog = support::enum_catalog();
    catalog.insert(EnumKind::ItemType, vec![("Equipment".into(), 3)]);
    catalog.insert(
        EnumKind::EquipSlot,
        vec![("Helm".into(), 2), ("Ring".into(), 3)],
    );
    *w.h.backend.catalog_override.lock().unwrap() = Some(catalog);
}

#[test]
fn merchant_rejects_unrelated_loot_wrong_slot_and_price_mismatch() {
    for (target, output, price) in [
        ("GemRuby2", "CommonHelm1", 300),
        ("RandomRing", "CommonHelm1", 300),
        ("GemRuby2", "GemRuby2", 1),
        ("GemRuby2", "GemRuby2", 301),
    ] {
        let w = setup("m16-mismatch");
        install_merchant_catalog(&w);
        patch_m16(&w.h, json!({"merchant_buy_enabled":true}));
        {
            let mut sim = w.exec.sim.lock().unwrap();
            sim.buy_random_output = Some(output.into());
            sim.buy_script.push_back(Ok(resp_ok(price)));
        }
        let r=w.h.post("/api/v1/m16/merchant/run",&json!({"confirm_risk":true,"max_count":2,"quotes":[{"base_item_id":target,"slot":"Ring","price":300}]}));
        assert_eq!(r.json()["status"], "pending_unresolved", "{}", r.text());
        assert!(r.json()["pending_after"].is_object());
        assert_eq!(w.exec.sim.lock().unwrap().buy_calls, 1);
    }
}

#[test]
fn merchant_unclaimed_is_safe_to_clear() {
    let w = setup("m16-unclaimed");
    patch_m16(&w.h, json!({"merchant_buy_enabled":true}));
    w.exec
        .sim
        .lock()
        .unwrap()
        .buy_script
        .push_back(Ok(SendOutcome::NotClaimed));
    let r=w.h.post("/api/v1/m16/merchant/run",&json!({"confirm_risk":true,"max_count":1,"quotes":[{"base_item_id":"GemRuby2","slot":"Gem","price":300}]}));
    assert_eq!(
        r.json()["status"],
        "stopped_refused_or_rejected",
        "{}",
        r.text()
    );
    assert!(r.json()["pending_after"].is_null());
}
