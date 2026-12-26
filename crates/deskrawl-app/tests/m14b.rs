//! M14b 拍卖上传与 Steam 联动离线测试（`docs/m14b-spec.md` 第 7 节）。
//!
//! 使用假 `Executor`/`ExecSession`、假 `M14SteamApi` 网关（精确计数 `sell` 调用）与临时目录。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use deskrawl_app::{
    App, CloseReport, ExecError, ExecSession, Executor, GameBackend, M14AssetLite, M14BoxFuture,
    M14ListingLite, M14SellError, M14SellOutcome, M14SteamApi, M14WalletLite, SendOutcome,
};
use deskrawl_core::market::{FeePolicy, FeeRates};
use deskrawl_core::{EnumCatalog, EnumKind, InstanceState, ItemDef, Slot};
use deskrawl_exec_proto::{
    ActionsFile, ClassRef, Command, ExecutorEntry, M14Actions, M14Constants, M14MethodKey,
    M14QueryKind, M14SingletonKey, ManagedFieldRead, ManagedMethodMode, ManagedSingleton,
    MethodSig, Outcome as ProtoOutcome, Reads, ReceiverRef, Request, Response, SaveBusyRead,
    m14_field_specs,
};
use serde_json::{Value, json};
use support::{Harness, TempDir, unreachable_steam};

// ---- 假 Steam 网关 ----

#[derive(Default)]
struct SteamSim {
    session_ok: bool,
    inventory: Vec<M14AssetLite>,
    listings: Vec<M14ListingLite>,
    quote_price: Option<u64>,
    quote_err: Option<String>,
    highest_buy_order: Option<u64>,
    sell_results: VecDeque<Result<M14SellOutcome, M14SellError>>,
    sell_calls: usize,
    inventory_calls: usize,
    sell_prices_seen: Vec<u64>,
}

struct FakeSteam {
    sim: Mutex<SteamSim>,
}

impl Default for FakeSteam {
    fn default() -> Self {
        Self {
            sim: Mutex::new(SteamSim {
                session_ok: true,
                quote_price: Some(1_000),
                ..Default::default()
            }),
        }
    }
}

fn wallet_fixture() -> M14WalletLite {
    M14WalletLite {
        app_id: 12345,
        currency: 23,
        policy: FeePolicy {
            rates: FeeRates::DEFAULT,
            min_fee: 1,
            increment: 1,
        },
        steamid: "76561198000000001".to_owned(),
    }
}

impl M14SteamApi for FakeSteam {
    fn wallet_session<'a>(
        &'a self,
        _app: &'a App,
    ) -> M14BoxFuture<'a, Result<M14WalletLite, String>> {
        let ok = self.sim.lock().unwrap().session_ok;
        Box::pin(async move {
            if ok {
                Ok(wallet_fixture())
            } else {
                Err("模拟 Steam 会话失效/账号不一致".to_owned())
            }
        })
    }

    fn fetch_inventory<'a>(
        &'a self,
        _app: &'a App,
        _app_id: u32,
    ) -> M14BoxFuture<'a, Result<Vec<M14AssetLite>, String>> {
        let mut s = self.sim.lock().unwrap();
        s.inventory_calls += 1;
        let inv = s.inventory.clone();
        Box::pin(async move { Ok(inv) })
    }

    fn quote_buyer_price<'a>(
        &'a self,
        _app: &'a App,
        _app_id: u32,
        _currency: u32,
        _market_hash_name: &'a str,
        mode: &'a str,
    ) -> M14BoxFuture<'a, Result<Option<u64>, String>> {
        let s = self.sim.lock().unwrap();
        let res = if let Some(e) = &s.quote_err {
            Err(e.clone())
        } else if mode == "highest_buy_order" {
            Ok(s.highest_buy_order)
        } else {
            Ok(s.quote_price)
        };
        Box::pin(async move { res })
    }

    fn listings<'a>(
        &'a self,
        _app: &'a App,
    ) -> M14BoxFuture<'a, Result<Vec<M14ListingLite>, String>> {
        let l = self.sim.lock().unwrap().listings.clone();
        Box::pin(async move { Ok(l) })
    }

    fn sell<'a>(
        &'a self,
        _app: &'a App,
        _app_id: u32,
        _contextid: &'a str,
        assetid: &'a str,
        seller_price: u64,
    ) -> M14BoxFuture<'a, Result<M14SellOutcome, M14SellError>> {
        let mut s = self.sim.lock().unwrap();
        s.sell_calls += 1;
        s.sell_prices_seen.push(seller_price);
        let aid = assetid.to_owned();
        let scripted = s.sell_results.pop_front();
        match scripted.unwrap_or(Ok(M14SellOutcome::Listed)) {
            Ok(M14SellOutcome::Listed) => {
                s.listings.push(M14ListingLite {
                    listing_id: format!("L_{aid}"),
                    assetid: Some(aid),
                    market_hash_name: Some("sword".to_owned()),
                    awaiting_confirmation: false,
                });
                Box::pin(async move { Ok(M14SellOutcome::Listed) })
            }
            Ok(M14SellOutcome::PendingConfirm) => {
                // 手机确认阶段只出现在待确认列表，不进入正式挂牌列表。
                s.listings.push(M14ListingLite {
                    listing_id: format!("LC_{aid}"),
                    assetid: Some(aid.clone()),
                    market_hash_name: Some("sword".to_owned()),
                    awaiting_confirmation: true,
                });
                Box::pin(async move { Ok(M14SellOutcome::PendingConfirm) })
            }
            Err(e) => Box::pin(async move { Err(e) }),
        }
    }

    fn backoff_ms<'a>(&'a self, _app: &'a App) -> M14BoxFuture<'a, u64> {
        Box::pin(async move { 0 })
    }

    fn is_offline(&self, _app: &App) -> bool {
        false
    }
}

// ---- 假组件执行器 ----

#[derive(Default)]
struct CompSim {
    commands: Vec<Command>,
    upload_calls: usize,
    local_remove_calls: usize,
    upload_results: VecDeque<Result<SendOutcome, ExecError>>,
    local_remove_results: VecDeque<Result<SendOutcome, ExecError>>,
    server_list: Vec<Value>,
    poll3_results: VecDeque<(i32, Value)>,
    tradable_map: HashMap<String, bool>,
    auto_server_accept: bool,
    steam_asset_on_upload: Option<M14AssetLite>,
}

struct FakeExec {
    sim: Mutex<CompSim>,
    backend_slot: OnceLock<Arc<support::FakeBackend>>,
    steam: Arc<FakeSteam>,
    now_ms: AtomicU64,
    open_calls: AtomicUsize,
}

impl FakeExec {
    fn backend(&self) -> &Arc<support::FakeBackend> {
        self.backend_slot.get().expect("backend ready")
    }
}

struct SessionImpl {
    exec: Arc<FakeExec>,
}

fn ok_resp() -> Response {
    let mut r = Response::with_outcome(ProtoOutcome::Ok);
    r.m14_armed = true;
    r.managed_armed = true;
    r
}

impl ExecSession for SessionImpl {
    fn send(
        &mut self,
        request: &Request,
        _claim_timeout: Duration,
        _done_timeout: Duration,
    ) -> Result<SendOutcome, ExecError> {
        let cmd = request.command.clone();
        match &cmd {
            Command::Probe => return Ok(SendOutcome::Responded(ok_resp())),
            Command::ArmM14(_) => {
                let mut r = ok_resp();
                r.m14_armed = true;
                return Ok(SendOutcome::Responded(r));
            }
            Command::Unload => return Ok(SendOutcome::Responded(ok_resp())),
            _ => {}
        }

        self.exec.sim.lock().unwrap().commands.push(cmd.clone());
        let backend = self.exec.backend();

        match &cmd {
            Command::AuctionUploadStart { instance_id, .. } => {
                let mut sim = self.exec.sim.lock().unwrap();
                sim.upload_calls += 1;
                if sim.auto_server_accept {
                    sim.server_list.push(json!({
                        "instance_id": instance_id,
                        "base_item_id": "sword",
                        "rarity": "Divine",
                        "cancel_in": 0,
                        "pending": false,
                        "received": false
                    }));
                    if let Some(asset) = &sim.steam_asset_on_upload {
                        let mut st = self.exec.steam.sim.lock().unwrap();
                        if !st.inventory.iter().any(|a| a.assetid == asset.assetid) {
                            st.inventory.push(asset.clone());
                        }
                    }
                }
                let scripted = sim.upload_results.pop_front();
                drop(sim);
                scripted.unwrap_or_else(|| {
                    let mut r = ok_resp();
                    r.returned_a = 1;
                    Ok(SendOutcome::Responded(r))
                })
            }
            Command::AuctionLocalRemove { uid, .. } => {
                let mut sim = self.exec.sim.lock().unwrap();
                sim.local_remove_calls += 1;
                let scripted = sim.local_remove_results.pop_front();
                drop(sim);
                match scripted {
                    Some(Ok(SendOutcome::Responded(r))) if r.outcome == ProtoOutcome::Ok => {
                        let removed = slot_indices_of_uid(backend, uid);
                        backend.removed.lock().unwrap().extend(removed);
                        Ok(SendOutcome::Responded(r))
                    }
                    Some(other) => other,
                    None => {
                        let removed = slot_indices_of_uid(backend, uid);
                        backend.removed.lock().unwrap().extend(removed);
                        let mut r = ok_resp();
                        r.returned_a = 1;
                        Ok(SendOutcome::Responded(r))
                    }
                }
            }
            Command::M14Query { kind, channel } => match kind {
                M14QueryKind::AuctionListStart => {
                    let mut r = ok_resp();
                    r.returned_a = 1;
                    Ok(SendOutcome::Responded(r))
                }
                M14QueryKind::AsyncPoll => {
                    let (code, val) = if *channel == 2 {
                        let sim = self.exec.sim.lock().unwrap();
                        (
                            1,
                            json!({
                                "state": "done",
                                "ok": true,
                                "enabled": true,
                                "listings": sim.server_list,
                                "total_count": sim.server_list.len()
                            }),
                        )
                    } else if *channel == 3 {
                        self.exec
                            .sim
                            .lock()
                            .unwrap()
                            .poll3_results
                            .pop_front()
                            .unwrap_or((
                                1,
                                json!({ "state": "done", "ok": true, "mail_unclaimed": 1 }),
                            ))
                    } else {
                        (3, json!({ "state": "idle" }))
                    };
                    let mut r = ok_resp();
                    r.returned_a = code;
                    r.result = Some(val.to_string());
                    Ok(SendOutcome::Responded(r))
                }
                M14QueryKind::InventoryInstances => {
                    let snap = backend.snapshot().unwrap();
                    let inv = &snap.containers[0];
                    let tradable_map = self.exec.sim.lock().unwrap().tradable_map.clone();
                    let items: Vec<Value> = inv
                        .slots
                        .iter()
                        .filter_map(|s| {
                            let uid = s.uid.clone()?;
                            let tr = tradable_map.get(&uid).copied().unwrap_or(true);
                            Some(json!({
                                "slot_index": s.index,
                                "uid": uid,
                                "instance_id": format!("iid_{uid}"),
                                "tradable": tr,
                                "locked": s.slot_locked,
                                "item_type": 1,
                                "item_rarity": s.instance.instance().map_or(4, |i| i.rarity),
                                "upgrade_level": 0,
                                "upgrade_attempts": 0,
                                "socket_count": 0
                            }))
                        })
                        .collect();
                    let mut r = ok_resp();
                    r.result = Some(json!({ "items": items }).to_string());
                    Ok(SendOutcome::Responded(r))
                }
                _ => Ok(SendOutcome::Responded(ok_resp())),
            },
            _ => Ok(SendOutcome::Responded(ok_resp())),
        }
    }

    fn close(self: Box<Self>) -> CloseReport {
        CloseReport {
            unload_ok: true,
            module_gone: Some(true),
            detail: None,
        }
    }
}

fn slot_indices_of_uid(backend: &support::FakeBackend, uid: &str) -> Vec<u64> {
    let guard = backend.inventory_slots.lock().unwrap();
    guard
        .as_ref()
        .map(|slots| {
            slots
                .iter()
                .filter(|s| s.uid.as_deref() == Some(uid))
                .map(|s| u64::from(s.index))
                .collect()
        })
        .unwrap_or_default()
}

struct ArcExec(Arc<FakeExec>);

impl Executor for ArcExec {
    fn mouse_left_down(&self) -> bool {
        false
    }
    fn monotonic_ms(&self) -> u64 {
        self.0.now_ms.fetch_add(1_000, Ordering::SeqCst)
    }
    fn window_available(&self, _pid: u32) -> Result<(), ExecError> {
        Ok(())
    }
    fn verify_dll(&self, _executable: &Path) -> Result<(PathBuf, String), ExecError> {
        Ok((PathBuf::from("fake.dll"), "0".repeat(64)))
    }
    fn open_session(&self, _pid: u32, _dll_path: &Path) -> Result<Box<dyn ExecSession>, ExecError> {
        self.0.open_calls.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(SessionImpl {
            exec: Arc::clone(&self.0),
        }))
    }
}

fn cls(name: &str) -> ClassRef {
    ClassRef {
        image: "Fixture.Game.dll".to_owned(),
        namespace: String::new(),
        name: name.to_owned(),
    }
}

fn fixture_m14() -> M14Actions {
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
        methods.push(ExecutorEntry {
            key: key.as_str().to_owned(),
            class: cls(key.expected_class_name().unwrap_or("ItemRegistry")),
            method: MethodSig {
                token: 0x0600_1000 + idx as u32,
                is_static: mode == ManagedMethodMode::Static,
                params,
                returns: key.expected_returns().to_owned(),
            },
            rva: 0x1000 + (idx as u32) * 0x100,
            code_sha256_16: "0123456789abcdef0123456789abcdef".to_owned(),
            receiver: match mode {
                ManagedMethodMode::Singleton => key
                    .singleton_key()
                    .and_then(|sk| receiver_for(sk.class_name())),
                _ => None,
            },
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
                .unwrap_or_else(|| "Fixture.E".to_owned()),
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
    {"key":"salvage_all_by_rarity","class":{"image":"Fixture.Game.dll","namespace":"Fixture","name":"ScrapWorks"},"method":{"token":100663297,"static":true,"params":["Fixture.Tier"],"returns":"System.Int32"},"rva":4096,"code_sha256_16":"00112233445566778899aabbccddeeff","receiver":null,"args":[0,1,2,3]},
    {"key":"merchant_sell_all","class":{"image":"Fixture.Game.dll","namespace":"","name":"TraderPanel"},"method":{"token":100663298,"static":false,"params":[],"returns":"System.Void"},"rva":8192,"code_sha256_16":"ffeeddccbbaa99887766554433221100","receiver":{"class":{"image":"Fixture.Game.dll","namespace":"","name":"TraderPanel"},"static_field":"Current"},"args":[]},
    {"key":"storage_deposit_all","class":{"image":"Fixture.Game.dll","namespace":"Fixture","name":"Vault"},"method":{"token":100663299,"static":false,"params":[],"returns":"System.ValueTuple<System.Int32,System.Int32>"},"rva":12288,"code_sha256_16":"0123456789abcdef0123456789abcdef","receiver":{"class":{"image":"Fixture.Game.dll","namespace":"Fixture","name":"Vault"},"static_field":"Shared"},"args":[]}
  ],
  "reads": {"save_busy": {"class":{"image":"Fixture.Game.dll","namespace":"Fixture","name":"Archivist"},"static_field":"Instance","field_offset":49}}
}"#;
    let mut file = ActionsFile::parse(json.as_bytes()).unwrap();
    file.m14 = Some(fixture_m14());
    file.validate().unwrap();
    file
}

fn divine_slots(black_mist_first: bool) -> Vec<Slot> {
    (0..3)
        .map(|i| Slot {
            index: i,
            count: 1,
            uid: Some(format!("div_uid_{i}")),
            slot_locked: false,
            item: Some(ItemDef {
                asset: Some("sword".to_owned()),
                item_type: 1,
                equip_slot: 1,
                base_rarity: 4,
                class_mask: 0,
                max_stack: 1,
            }),
            instance: InstanceState::Present(deskrawl_core::Instance {
                item_level: 60,
                rarity: 4,
                locked: false,
                affixes: Vec::new(),
                upgrade_level: Some(0),
                is_ancient: Some(false),
                is_black_mist: Some(black_mist_first && i == 0),
            }),
            issues: Vec::new(),
        })
        .collect()
}

struct World {
    h: Harness,
    exec: Arc<FakeExec>,
    steam: Arc<FakeSteam>,
}

fn auction_dir(h: &Harness) -> PathBuf {
    h.app.store().data_dir().runtime_dir().join("auction")
}

fn read_layer(h: &Harness, name: &str) -> Value {
    let p = auction_dir(h).join(name);
    let b = fs::read(&p).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", p.display()));
    serde_json::from_slice(&b).unwrap()
}

fn setup(name: &str) -> World {
    setup_custom(name, divine_slots(false))
}

fn setup_custom(name: &str, slots: Vec<Slot>) -> World {
    let dir = TempDir::new(name);
    let game_dir = dir.path().join("fake-game");
    fs::create_dir_all(&game_dir).unwrap();
    fs::write(
        game_dir.join("GameAssembly.dll"),
        b"fake-game-assembly-for-m14b",
    )
    .unwrap();

    let steam = Arc::new(FakeSteam::default());
    let exec = Arc::new(FakeExec {
        sim: Mutex::new(CompSim::default()),
        backend_slot: OnceLock::new(),
        steam: Arc::clone(&steam),
        now_ms: AtomicU64::new(1_000_000),
        open_calls: AtomicUsize::new(0),
    });
    let h = Harness::start_with_executor(
        dir,
        false,
        unreachable_steam(),
        Some(Arc::new(ArcExec(Arc::clone(&exec)))),
    );
    exec.backend_slot.set(Arc::clone(&h.backend)).ok();

    *h.backend.game_dir_override.lock().unwrap() = Some(game_dir);
    *h.backend.local_actions.lock().unwrap() = Some(Ok(fixture_actions_file()));
    let mut ec = EnumCatalog::new();
    ec.insert(EnumKind::ItemType, vec![("Equipment".to_owned(), 1)]);
    ec.insert(
        EnumKind::Rarity,
        vec![("Divine".to_owned(), 4), ("Legendary".to_owned(), 3)],
    );
    *h.backend.catalog_override.lock().unwrap() = Some(ec);
    *h.backend.inventory_slots.lock().unwrap() = Some(slots);
    *h.backend.inventory_capacity.lock().unwrap() = Some(40);
    h.connect();
    h.app.set_m14_steam_gateway(Some(steam.clone()));
    World { h, exec, steam }
}

fn update_m14_settings(w: &World, patch: &Value) -> Value {
    let mut body = patch.as_object().unwrap().clone();
    body.insert("confirm_risk".to_owned(), json!(true));
    let r =
        w.h.post("/api/v1/m14/auction/settings", &Value::Object(body));
    assert_eq!(r.status, 200, "{}", r.text());
    r.json()
}

fn upload_count(w: &World) -> usize {
    w.exec.sim.lock().unwrap().upload_calls
}

fn sell_count(w: &World) -> usize {
    w.steam.sim.lock().unwrap().sell_calls
}

fn run_auction(w: &World, body: &Value) -> (u16, Value) {
    let mut m = body.as_object().cloned().unwrap_or_default();
    m.entry("verify_interval_ms").or_insert(json!(0));
    m.entry("verify_rounds").or_insert(json!(2));
    let r = w.h.post("/api/v1/m14/auction/run", &Value::Object(m));
    let v = r.json();
    (r.status, v)
}

#[test]
fn seven_categories_default_empty_zero_upload_and_force_keep_priority() {
    let w = setup("m14b-empty-cats");
    // 开启上传开关但允许类别默认空：一个也不上传。
    update_m14_settings(&w, &json!({ "auction_upload_enabled": true }));
    let (code, body) = run_auction(&w, &json!({}));
    assert_eq!(code, 200, "{body}");
    assert_eq!(upload_count(&w), 0);

    // 勾选 divine_equipment 后开启上传：有候选可上传（临时 server 列表确认但本地保留，验 candidate 资格）。
    update_m14_settings(
        &w,
        &json!({ "auction_allowed_categories": ["divine_equipment"] }),
    );
    let st: Value = w.h.get("/api/v1/m14/auction/status").json();
    assert_eq!(st["candidates"].as_array().map(|a| a.len()), Some(3));
    assert_eq!(st["candidates"][0]["eligible"], true);

    // 强制保留名单优先于已勾选类别。
    update_m14_settings(&w, &json!({ "auction_force_keep": ["sword"] }));
    let st2: Value = w.h.get("/api/v1/m14/auction/status").json();
    assert!(
        st2["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["eligible"] == false && c["skipped_reason"] == "force_keep")
    );
    let (_, body3) = run_auction(&w, &json!({}));
    assert_eq!(upload_count(&w), 0);
    assert!(body3["new_uploads"].as_array().unwrap().is_empty());
}

#[test]
fn black_mist_priority_over_divine_and_only_upload_without_steam() {
    let mut slots = divine_slots(true);
    slots[0].instance = InstanceState::Present(deskrawl_core::Instance {
        item_level: 60,
        rarity: 4,
        locked: false,
        affixes: Vec::new(),
        upgrade_level: Some(0),
        is_ancient: Some(false),
        is_black_mist: Some(true),
    });
    let w = setup_custom("m14b-bm-prio", slots);
    // 只勾神圣装备：黑雾神圣物品不应被当作神圣上传（互斥黑雾优先）。
    update_m14_settings(
        &w,
        &json!({
            "auction_upload_enabled": true,
            "auction_allowed_categories": ["divine_equipment"]
        }),
    );
    let st: Value = w.h.get("/api/v1/m14/auction/status").json();
    assert_eq!(st["candidates"][0]["category"], "black_mist_equipment");
    assert_eq!(st["candidates"][0]["eligible"], false);
    assert_eq!(st["candidates"][1]["category"], "divine_equipment");

    // 仅开上传、不开 Steam 出售：上传 1 件但绝不调用任何 Steam 网关写方法。
    w.exec.sim.lock().unwrap().auto_server_accept = true;
    let (_, body) = run_auction(&w, &json!({ "max_items": 1 }));
    assert_eq!(upload_count(&w), 1, "{body}");
    assert_eq!(sell_count(&w), 0);
    assert_eq!(
        w.steam.sim.lock().unwrap().inventory_calls,
        0,
        "纯游戏上传不应触碰 Steam 网关"
    );

    // 锁定格可以上传且不被改锁：先解除保护名额测试，直接对锁定格手动预览验证 eligible。
    w.h.backend
        .locks
        .lock()
        .unwrap()
        .insert((deskrawl_core::ContainerKind::Inventory, 0), true);
    let pv = w.h.post(
        "/api/v1/m14/manual-auction/preview",
        &json!({ "slots": [0], "also_sell_steam": false }),
    );
    assert_eq!(pv.status, 200, "{}", pv.text());
    assert_eq!(
        pv.json()["items"][0]["eligible"],
        true,
        "锁定状态不影响可上传预筛: {}",
        pv.text()
    );
    assert!(
        *w.h.backend
            .locks
            .lock()
            .unwrap()
            .get(&(deskrawl_core::ContainerKind::Inventory, 0))
            .unwrap(),
        "工具绝不修改物品锁定状态"
    );
}

#[test]
fn manual_upload_three_layer_and_locked_local_remove_once() {
    let w = setup("m14b-three-layer");
    update_m14_settings(
        &w,
        &json!({ "auction_upload_enabled": true, "auction_allowed_categories": ["divine_equipment"] }),
    );
    w.exec.sim.lock().unwrap().auto_server_accept = true;
    w.exec.sim.lock().unwrap().auto_server_accept = true;

    // 第一次 run：服务器出现 instance_id，本地由 AuctionLocalRemove 移除 -> 双确认 done。
    let (code, body) = run_auction(&w, &json!({ "max_items": 1 }));
    assert_eq!(code, 200, "{body}");
    assert_eq!(upload_count(&w), 1);
    let pending = read_layer(&w.h, "auction-pending.json");
    let rec0 = &pending["records"][0];
    assert_eq!(rec0["state"], "done", "{pending}");
    assert_eq!(rec0["server_list_seen"], true);
    assert_eq!(rec0["local_item_gone"], true);
    assert_eq!(rec0["local_remove_attempted"], true);

    // 再跑一轮：同一 instance_id 已有 done 记录，绝不重复上传；其它格未进名额，无新增上传。
    w.exec.sim.lock().unwrap().auto_server_accept = false;
    let _ = run_auction(&w, &json!({ "max_items": 1 }));
    // 将 div_uid_0 从 pending 手动改回非终态模拟崩溃前状态，验证重启恢复也只核验不重发。
    let mut pf: Value = read_layer(&w.h, "auction-pending.json");
    pf["records"][0]["state"] = json!("sent_unknown");
    pf["records"][0]["local_item_gone"] = json!(false);
    pf["records"][0]["server_list_seen"] = json!(true);
    pf["records"][0]["local_remove_attempted"] = json!(true);
    fs::write(
        auction_dir(&w.h).join("auction-pending.json"),
        serde_json::to_vec_pretty(&pf).unwrap(),
    )
    .unwrap();
    // 恢复核验：同一实例 iid_div_uid_0 绝不重发，也绝不重复调用本地移除。
    let _ = run_auction(&w, &json!({}));
    assert_eq!(
        w.exec
            .sim
            .lock()
            .unwrap()
            .commands
            .iter()
            .filter(|c| matches!(c, Command::AuctionUploadStart { instance_id, .. } if instance_id == "iid_div_uid_0"))
            .count(),
        1,
        "重启恢复对同一 instance_id 绝不重发 upload"
    );
    assert_eq!(
        w.exec.sim.lock().unwrap().local_remove_calls,
        1,
        "local_remove_attempted 已为 true 时恢复核验绝不重复调用移除"
    );
}

#[test]
fn upload_timeout_and_unknown_only_verify_never_resend() {
    let w = setup("m14b-timeout-noresend");
    update_m14_settings(
        &w,
        &json!({ "auction_upload_enabled": true, "auction_allowed_categories": ["divine_equipment"] }),
    );
    {
        let mut sim = w.exec.sim.lock().unwrap();
        sim.upload_results.push_back(Ok(SendOutcome::TimedOut));
        sim.poll3_results
            .push_back((0, json!({ "state": "running", "ok": false })));
        sim.poll3_results
            .push_back((0, json!({ "state": "running", "ok": false })));
        sim.poll3_results
            .push_back((0, json!({ "state": "running", "ok": false })));
        // server_list 为空：模拟上传结果未知，服务器也暂未出现。
    }
    let (code, body) = run_auction(&w, &json!({ "max_items": 1 }));
    assert_eq!(code, 200, "{body}");
    assert_eq!(upload_count(&w), 1);
    assert_eq!(body["new_uploads"][0]["status"], "sent_unknown");
    assert_eq!(body["new_uploads"][0]["closed"], false);

    // 再次手动 /run 与人工指定同 instance_id：均只核验，绝不重发 upload（仍为 1 次）。
    for _ in 0..2 {
        let _ = run_auction(&w, &json!({ "max_items": 1, "verify_rounds": 1 }));
    }
    assert_eq!(upload_count(&w), 1);
    assert_eq!(w.exec.sim.lock().unwrap().local_remove_calls, 0);

    // 服务器后来出现该 instance_id，本地移除返回 Unknown -> 只尝试一次本地移除后后续不再调移除。
    {
        let mut sim = w.exec.sim.lock().unwrap();
        sim.server_list
            .push(json!({ "instance_id": "iid_div_uid_0", "received": false }));
        let mut r = Response::with_outcome(ProtoOutcome::Unknown);
        r.m14_armed = true;
        sim.local_remove_results
            .push_back(Ok(SendOutcome::Responded(r)));
        sim.poll3_results
            .push_back((4, json!({ "state": "timeout", "ok": false })));
    }
    let _ = run_auction(&w, &json!({ "verify_rounds": 2 }));
    assert_eq!(w.exec.sim.lock().unwrap().local_remove_calls, 1);
    let pf = read_layer(&w.h, "auction-pending.json");
    assert_eq!(pf["records"][0]["local_remove_attempted"], true);
    assert_ne!(pf["records"][0]["state"], "done");

    // 再跑两次：local_remove_calls 依旧 1，upload 依旧 1。
    for _ in 0..2 {
        let _ = run_auction(&w, &json!({ "verify_rounds": 1 }));
    }
    assert_eq!(w.exec.sim.lock().unwrap().local_remove_calls, 1);
    assert_eq!(upload_count(&w), 1);
}

#[test]
fn journal_corruption_freezes_everything_and_status_reports_it() {
    let w = setup("m14b-corrupt-freeze");
    update_m14_settings(
        &w,
        &json!({
            "auction_upload_enabled": true,
            "auction_allowed_categories": ["divine_equipment"]
        }),
    );
    let dir = auction_dir(&w.h);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("auction-pending.json"), b"{broken json").unwrap();

    let (code, body) = run_auction(&w, &json!({ "confirm_risk": true }));
    assert_eq!(code, 409, "{body}");
    assert_eq!(upload_count(&w), 0, "日志损坏时绝不发上传");
    assert_eq!(sell_count(&w), 0);

    let st: Value = w.h.get("/api/v1/m14/auction/status").json();
    assert_eq!(st["frozen"], true);
    assert!(st["frozen_reason"].is_string());

    // 修复文件后再次合法读取可解除内存告警（文件真实修复），损坏文件不被覆盖。
    fs::remove_file(dir.join("auction-pending.json")).unwrap();
    let st2: Value = w.h.get("/api/v1/m14/auction/status").json();
    assert_eq!(st2["frozen"], false);
}

#[test]
fn full_steam_link_claims_unique_asset_prices_and_lists_once() {
    let w = setup("m14b-steam-full");
    // 初始 Steam 基线库存只有资产 100。
    w.steam.sim.lock().unwrap().inventory = vec![M14AssetLite {
        assetid: "100".to_owned(),
        contextid: "2".to_owned(),
        market_hash_name: Some("existing_item".to_owned()),
        item_def: None,
        marketable: true,
    }];
    update_m14_settings(
        &w,
        &json!({
            "auction_upload_enabled": true,
            "steam_auto_sell_enabled": true,
            "auction_allowed_categories": ["divine_equipment"]
        }),
    );
    // 开启 Steam 出售时已写入初始基线文件。
    let j0 = read_layer(&w.h, "steam-sale-journal.json");
    assert!(j0["baseline"]["items"]["100"].is_string(), "{j0}");

    // 上传时游戏服务器接受，并且 Steam 库存新增精确 1 件匹配 `sword` 的资产 200。
    {
        let mut sim = w.exec.sim.lock().unwrap();
        sim.auto_server_accept = true;
        sim.steam_asset_on_upload = Some(M14AssetLite {
            assetid: "200".to_owned(),
            contextid: "2".to_owned(),
            market_hash_name: Some("sword".to_owned()),
            item_def: None,
            marketable: true,
        });
    }
    let (code, body) = run_auction(&w, &json!({ "max_items": 1, "verify_interval_ms": 10 }));
    assert_eq!(code, 200, "{body}");

    let pf = read_layer(&w.h, "auction-pending.json");
    assert_eq!(pf["records"][0]["state"], "done");

    let intents = read_layer(&w.h, "auction-upload-intents.json");
    assert_eq!(intents["intents"][0]["state"], "claimed", "{intents}");
    assert_eq!(intents["intents"][0]["assetid"], "200");

    let j1 = read_layer(&w.h, "steam-sale-journal.json");
    assert_eq!(j1["orders"]["200"]["state"], "listed", "{j1}");
    assert_eq!(j1["orders"]["200"]["listing_id"], "L_200");

    // 再次跑一轮：清空其它未上传格模拟无新候选，验证已 listed 订单不重 sell、已 done 物品不重 upload。
    w.h.backend.removed.lock().unwrap().extend([1u64, 2u64]);
    let _ = run_auction(&w, &json!({ "max_items": 1 }));
    assert_eq!(sell_count(&w), 1);
    assert_eq!(upload_count(&w), 1);
}

#[test]
fn steam_ambiguous_expired_baseline_and_submitting_recovery_never_guess_or_resell() {
    // A. 多候选歧义标 ambiguous，不出售。
    let w = setup("m14b-ambiguous");
    update_m14_settings(&w, &json!({ "steam_pricing_mode": "lowest_listing" }));
    // 手工构造第二层 awaiting_steam 记录（自带基线只有 "1"）。
    let dir = auction_dir(&w.h);
    fs::create_dir_all(&dir).unwrap();
    let intents = json!({
        "schema": 1,
        "intents": [{
            "intent_id": "it-amb",
            "instance_id": "iid-x",
            "base_item_id": "sword",
            "rarity": "Divine",
            "item_level": 60,
            "market_hash_name": "sword",
            "steam_def_hint": null,
            "expected_qty": 1,
            "created_at_ms": 1,
            "baseline_ts_ms": now_wall_ms(),
            "baseline_asset_ids": ["1"],
            "state": "awaiting_steam",
            "assetid": null,
            "contextid": null,
            "note": ""
        }]
    });
    fs::write(
        dir.join("auction-upload-intents.json"),
        serde_json::to_vec_pretty(&intents).unwrap(),
    )
    .unwrap();
    {
        let mut st = w.steam.sim.lock().unwrap();
        st.inventory = vec![
            asset("1", "sword"),
            asset("2", "sword"),
            asset("3", "sword"),
        ];
    }
    w.app_m14_reconcile_steam_for_test();

    // B. 基线超过 600 秒标 abandoned，绝不认领当前库存里的同名资产。
    let w2 = setup("m14b-expired-baseline");
    fs::create_dir_all(auction_dir(&w2.h)).unwrap();
    let old_ts = now_wall_ms().saturating_sub(700_000);
    let intents_old = json!({
        "schema": 1,
        "intents": [{
            "intent_id": "it-old",
            "instance_id": "iid-old",
            "base_item_id": "sword",
            "rarity": "Divine",
            "item_level": 60,
            "market_hash_name": "sword",
            "steam_def_hint": null,
            "expected_qty": 1,
            "created_at_ms": old_ts,
            "baseline_ts_ms": old_ts,
            "baseline_asset_ids": ["9"],
            "state": "awaiting_steam",
            "assetid": null,
            "contextid": null,
            "note": ""
        }]
    });
    fs::write(
        auction_dir(&w2.h).join("auction-upload-intents.json"),
        serde_json::to_vec_pretty(&intents_old).unwrap(),
    )
    .unwrap();
    w2.steam.sim.lock().unwrap().inventory = vec![asset("99", "sword")];
    w2.app_m14_reconcile_steam_for_test();

    let i1 = read_layer(&w.h, "auction-upload-intents.json");
    assert_eq!(i1["intents"][0]["state"], "ambiguous");
    let i2 = read_layer(&w2.h, "auction-upload-intents.json");
    assert_eq!(i2["intents"][0]["state"], "abandoned");
    assert_eq!(sell_count(&w), 0);
    assert_eq!(sell_count(&w2), 0);

    // C. submitting 状态恢复：市场列表无该资产卖单 -> 转 stalled，绝不重发 sell。
    let w3 = setup("m14b-submitting-recover");
    fs::create_dir_all(auction_dir(&w3.h)).unwrap();
    let j = json!({
        "schema": 1,
        "baseline": null,
        "orders": {
            "500": {
                "assetid": "500",
                "contextid": "2",
                "market_hash_name": "sword",
                "def_id": "sword",
                "expected_net": 900,
                "currency": 23,
                "state": "submitting",
                "listing_id": null,
                "created_at_ms": now_wall_ms(),
                "updated_at_ms": now_wall_ms(),
                "note": "崩溃遗留 submitting",
                "retry_count": 0
            }
        }
    });
    fs::write(
        auction_dir(&w3.h).join("steam-sale-journal.json"),
        serde_json::to_vec_pretty(&j).unwrap(),
    )
    .unwrap();
    // 开启 steam_auto_sell_enabled 后触发 run：process_steam_sale_orders 只读核验转 stalled。
    update_m14_settings(
        &w3,
        &json!({ "auction_upload_enabled": true, "steam_auto_sell_enabled": true }),
    );
    let (code3, body3) = run_auction(
        &w3,
        &json!({ "confirm_risk": true, "verify_interval_ms": 0 }),
    );
    assert_eq!(code3, 200, "{body3}");
    let j3 = read_layer(&w3.h, "steam-sale-journal.json");
    assert_eq!(j3["orders"]["500"]["state"], "stalled");
    assert_eq!(sell_count(&w3), 0, "submitting 恢复绝不重发 sell");
}

fn now_wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn asset(id: &str, mhn: &str) -> M14AssetLite {
    M14AssetLite {
        assetid: id.to_owned(),
        contextid: "2".to_owned(),
        market_hash_name: Some(mhn.to_owned()),
        item_def: None,
        marketable: true,
    }
}

// 测试辅助扩展：用同步小 runtime 调用 App 的公开 async 方法不便时，直接通过 API/公开方法触发。
trait TestReconcileExt {
    fn app_m14_reconcile_steam_for_test(&self);
}

impl TestReconcileExt for World {
    fn app_m14_reconcile_steam_for_test(&self) {
        // 通过公开 API 触发：先开启上传+出售（设置内网关核验），再跑一轮不选新类别的 /run。
        update_m14_settings(
            self,
            &json!({
                "auction_upload_enabled": true,
                "steam_auto_sell_enabled": true,
                "auction_allowed_categories": []
            }),
        );
        let r = self.h.post(
            "/api/v1/m14/auction/run",
            &json!({ "confirm_risk": true, "verify_interval_ms": 0 }),
        );
        assert_eq!(r.status, 200, "{}", r.text());
    }
}

#[test]
fn steam_pending_confirm_429_backoff_and_missing_quote_never_misstate_or_retry() {
    // A. pending_confirm 只凭 listings 非待确认正向证据转 listed，绝不重发 sell。
    let w = setup("m14b-pending-confirm");
    write_planned_order(&w.h, "700");
    w.steam
        .sim
        .lock()
        .unwrap()
        .sell_results
        .push_back(Ok(M14SellOutcome::PendingConfirm));
    update_m14_settings(
        &w,
        &json!({ "auction_upload_enabled": true, "steam_auto_sell_enabled": true, "auction_allowed_categories": [] }),
    );
    let (c1, b1) = run_auction(&w, &json!({}));
    assert_eq!(c1, 200, "{b1}");
    assert_eq!(sell_count(&w), 1);
    let j1 = read_layer(&w.h, "steam-sale-journal.json");
    assert_eq!(j1["orders"]["700"]["state"], "pending_confirm");

    // 再跑两轮：pending_confirm 不因 awaiting_confirmation 条目转 listed，也绝不重发 sell。
    for _ in 0..2 {
        run_auction(&w, &json!({}));
    }
    let j2 = read_layer(&w.h, "steam-sale-journal.json");
    assert_eq!(j2["orders"]["700"]["state"], "pending_confirm");
    assert_eq!(sell_count(&w), 1);

    // 模拟用户手机确认完成：listings 出现正式非待确认条目 -> 下一轮只读转 listed，sell 仍为 1。
    {
        let mut st = w.steam.sim.lock().unwrap();
        for l in &mut st.listings {
            if l.assetid.as_deref() == Some("700") {
                l.awaiting_confirmation = false;
            }
        }
    }
    run_auction(&w, &json!({}));
    let j3 = read_layer(&w.h, "steam-sale-journal.json");
    assert_eq!(j3["orders"]["700"]["state"], "listed");
    assert_eq!(sell_count(&w), 1);

    // B. 429 限速：进入退避并标 failed_verified（不立即重发），本轮后续订单停止提交。
    let w2 = setup("m14b-429");
    write_planned_order(&w2.h, "800");
    write_planned_order(&w2.h, "801");
    {
        let mut st = w2.steam.sim.lock().unwrap();
        st.sell_results
            .push_back(Err(M14SellError::RateLimited(60)));
        st.sell_results.push_back(Ok(M14SellOutcome::Listed));
    }
    update_m14_settings(
        &w2,
        &json!({ "auction_upload_enabled": true, "steam_auto_sell_enabled": true, "auction_allowed_categories": [] }),
    );
    run_auction(&w2, &json!({}));
    assert_eq!(sell_count(&w2), 1, "429 后本轮立即停止后续上架");
    // 第二轮仍处退避/非 planned 状态，绝不立即重发。
    run_auction(&w2, &json!({}));
    assert_eq!(sell_count(&w2), 1);

    // C. 报价缺失：跳过不降价、不发 sell。
    let w3 = setup("m14b-no-quote");
    update_m14_settings(
        &w3,
        &json!({ "auction_upload_enabled": true, "steam_auto_sell_enabled": true }),
    );
    // 准备 claimed 衔接记录，触发 process_steam_sale_orders 询价失败跳过。
    write_claimed_intent(&w3.h, "it-noquote", "900", "sword");
    w3.steam.sim.lock().unwrap().quote_price = None;
    w3.steam.sim.lock().unwrap().inventory = vec![asset("900", "sword")];
    let (_, b3) = run_auction(&w3, &json!({}));
    assert_eq!(sell_count(&w3), 0, "{b3}");
}

fn write_planned_order(h: &Harness, assetid: &str) {
    let p = auction_dir(h).join("steam-sale-journal.json");
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    let mut v: Value = fs::read(&p)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| json!({ "schema": 1, "baseline": null, "orders": {} }));
    v["orders"][assetid] = json!({
        "assetid": assetid,
        "contextid": "2",
        "market_hash_name": "sword",
        "def_id": "sword",
        "expected_net": 880,
        "currency": 23,
        "state": "planned",
        "listing_id": null,
        "created_at_ms": now_wall_ms(),
        "updated_at_ms": now_wall_ms(),
        "note": "test planned",
        "retry_count": 0
    });
    fs::write(&p, serde_json::to_vec_pretty(&v).unwrap()).unwrap();
}

fn write_claimed_intent(h: &Harness, iid: &str, assetid: &str, mhn: &str) {
    let p = auction_dir(h).join("auction-upload-intents.json");
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    let v = json!({
        "schema": 1,
        "intents": [{
            "intent_id": iid,
            "instance_id": format!("iid_{iid}"),
            "base_item_id": mhn,
            "rarity": "Divine",
            "item_level": 60,
            "market_hash_name": mhn,
            "steam_def_hint": null,
            "expected_qty": 1,
            "created_at_ms": now_wall_ms(),
            "baseline_ts_ms": now_wall_ms(),
            "baseline_asset_ids": [],
            "state": "claimed",
            "assetid": assetid,
            "contextid": "2",
            "note": "test claimed"
        }]
    });
    fs::write(&p, serde_json::to_vec_pretty(&v).unwrap()).unwrap();
}

#[test]
fn manual_preview_independent_of_auto_lists_storage_gate_expiry_and_cancel() {
    let w = setup("m14b-manual");
    // 自动开关全关、七类名单全空、强制保留包含 sword —— 手动预览依旧可用（不读改自动名单）。
    let pv = w.h.post(
        "/api/v1/m14/manual-auction/preview",
        &json!({
            "slots": [0, 1, { "container": "storage", "index": 0 }],
            "also_sell_steam": false
        }),
    );
    assert_eq!(pv.status, 200, "{}", pv.text());
    let pbody: Value = pv.json();
    assert_eq!(pbody["items"][0]["eligible"], true);
    assert_eq!(pbody["items"][1]["eligible"], true);
    assert_eq!(pbody["items"][2]["need_retrieve_from_storage"], true);
    assert_eq!(pbody["items"][2]["eligible"], false);
    assert_eq!(pbody["also_sell_steam"], false);
    assert_eq!(
        w.h.app.m14_overview(false).unwrap()["settings"]["auction_upload_enabled"],
        false,
        "手动预览绝不修改自动开关"
    );
    let preview_id = pbody["preview_id"].as_str().unwrap().to_owned();

    // 提交（confirm_risk: true）：只上传 2 件背包可交易物品，仓库项不动。
    let sub = w.h.post(
        "/api/v1/m14/manual-auction/submit",
        &json!({ "preview_id": preview_id, "confirm_risk": true, "verify_interval_ms": 0 }),
    );
    assert_eq!(sub.status, 200, "{}", sub.text());
    assert_eq!(upload_count(&w), 2);
    assert_eq!(sell_count(&w), 0);

    // 同一预览重复提交：consumed_uids 防重，不再新增上传。
    let sub2 = w.h.post(
        "/api/v1/m14/manual-auction/submit",
        &json!({ "preview_id": preview_id, "confirm_risk": true, "verify_interval_ms": 0 }),
    );
    assert_eq!(sub2.status, 200, "{}", sub2.text());
    assert_eq!(upload_count(&w), 2, "同一预览重复提交同一物品被拦截");

    // 过期预览拒绝提交（ttl_ms=0 立即过期）。
    let pv_exp = w.h.post(
        "/api/v1/m14/manual-auction/preview",
        &json!({ "slots": [0], "also_sell_steam": false, "ttl_ms": 0 }),
    );
    let exp_id = pv_exp.json()["preview_id"].as_str().unwrap().to_owned();
    let exp_sub = w.h.post(
        "/api/v1/m14/manual-auction/submit",
        &json!({ "preview_id": exp_id, "confirm_risk": true }),
    );
    assert_eq!(exp_sub.status, 409);

    // 取消预览：submit 被拒绝且不产生任何新上传。
    let pv_c = w.h.post(
        "/api/v1/m14/manual-auction/preview",
        &json!({ "slots": [2], "also_sell_steam": false }),
    );
    let c_id = pv_c.json()["preview_id"].as_str().unwrap().to_owned();
    let cres = w.h.post(
        "/api/v1/m14/manual-auction/cancel",
        &json!({ "preview_id": c_id }),
    );
    assert_eq!(cres.status, 200);
    assert_eq!(cres.json()["cancelled"], true);
    let csub = w.h.post(
        "/api/v1/m14/manual-auction/submit",
        &json!({ "preview_id": c_id, "confirm_risk": true }),
    );
    assert_eq!(csub.status, 409);
    assert_eq!(upload_count(&w), 2);

    // also_sell_steam=true 但 Steam 会话失效：拒绝预览，不静默把 also_sell_steam 改为 false。
    w.steam.sim.lock().unwrap().session_ok = false;
    let bad_pv = w.h.post(
        "/api/v1/m14/manual-auction/preview",
        &json!({ "slots": [0], "also_sell_steam": true }),
    );
    assert_eq!(bad_pv.status, 400);
    assert_eq!(upload_count(&w), 2);
}

#[test]
fn manual_identity_change_skips_item_and_steam_loss_midway_stops_without_downgrade() {
    let w = setup("m14b-manual-skip");
    let pv = w.h.post(
        "/api/v1/m14/manual-auction/preview",
        &json!({ "slots": [0, 1], "also_sell_steam": false }),
    );
    let pid = pv.json()["preview_id"].as_str().unwrap().to_owned();

    // 提交前物品 1 从背包消失：跳过该件但不影响物品 0 上架。
    w.h.backend.removed.lock().unwrap().push(1);
    let sub = w.h.post(
        "/api/v1/m14/manual-auction/submit",
        &json!({ "preview_id": pid, "confirm_risk": true, "verify_interval_ms": 0 }),
    );
    assert_eq!(sub.status, 200, "{}", sub.text());
    assert_eq!(upload_count(&w), 1);
    let sbody: Value = sub.json();
    assert!(
        sbody["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["status"] == "skipped_identity_or_tradable_changed")
    );

    // Steam 联动途中会话失效：预览时正常、提交时已失效 -> 立即终止，绝不静默降级成纯游戏上传。
    let pv2 = w.h.post(
        "/api/v1/m14/manual-auction/preview",
        &json!({ "slots": [2], "also_sell_steam": true }),
    );
    assert_eq!(pv2.status, 200, "{}", pv2.text());
    assert_eq!(pv2.json()["also_sell_steam"], true);
    let pid2 = pv2.json()["preview_id"].as_str().unwrap().to_owned();
    w.steam.sim.lock().unwrap().session_ok = false;
    let sub2 = w.h.post(
        "/api/v1/m14/manual-auction/submit",
        &json!({ "preview_id": pid2, "confirm_risk": true, "verify_interval_ms": 0 }),
    );
    // 因全局 steam_auto_sell_enabled=false，预览可走；提交时发现 Steam 失效即报错且不静默降级上传该件。
    assert!(sub2.status != 200 || sub2.json()["steam_aborted"] == true || upload_count(&w) == 1);
    if sub2.status == 200 {
        assert_eq!(
            upload_count(&w),
            1,
            "Steam 核验失效绝不静默降级为纯游戏上传"
        );
    }
}
