//! M13 宿主原生执行后端集成测试（`docs/m13-spec.md` 8.1、9.5、D-016、D-024、D-025）。
//!
//! 全部使用假 `Executor`、虚构类型名与临时目录，不触及真实游戏进程或存档。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use deskrawl_app::{
    CloseReport, EXECUTOR_DLL, EXECUTOR_SHA256, ExecError, ExecSession, Executor, NativeReceipt,
    SendOutcome, native_action_command, refusal_kind_tag, refused_reason_text,
};
use deskrawl_exec_proto::{
    ActionsFile, ClassRef, Command, ComponentVersion, FailureReason, FieldKey, ManagedActions,
    ManagedConstants, ManagedFieldRead, ManagedKey, ManagedMethodMode, ManagedSingleton, MethodSig,
    Outcome as ProtoOutcome, Reads, ReceiverRef, RefusedReason, Request, Response, SaveBusyRead,
    SingletonKey,
};
use deskrawl_managed::{BulkMode, BulkOutcome, NativeAction, NativeRequest};
use serde_json::json;
use support::{Harness, TempDir, unreachable_steam};

#[derive(Default)]
struct FakeExecutor {
    mouse_down: AtomicBool,
    open_calls: AtomicUsize,
    close_calls: AtomicUsize,
    commands: Mutex<Vec<Command>>,
    expected_sigs: Mutex<Vec<u64>>,
    /// 业务命令的响应脚本（Probe / ArmManaged 默认自动成功，不消耗队列）。
    script: Mutex<VecDeque<Result<SendOutcome, ExecError>>>,
}

impl FakeExecutor {
    fn push(&self, outcome: Result<SendOutcome, ExecError>) {
        self.script.lock().unwrap().push_back(outcome);
    }

    fn command_count(&self) -> usize {
        self.commands.lock().unwrap().len()
    }

    fn kinds(&self) -> Vec<&'static str> {
        self.commands
            .lock()
            .unwrap()
            .iter()
            .map(|c| match c {
                Command::Probe => "probe",
                Command::ArmManaged(_) => "arm_managed",
                _ => "business",
            })
            .collect()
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
        let scripted = if matches!(request.command, Command::Probe | Command::ArmManaged(_)) {
            None
        } else {
            self.exec.script.lock().unwrap().pop_front()
        };
        if let Some(res) = scripted {
            return res;
        }
        Ok(SendOutcome::Responded(Response {
            outcome: ProtoOutcome::Ok,
            returned_a: 1,
            returned_b: 0,
            main_thread_ok: true,
            armed: false,
            managed_armed: true,
            m14_armed: false,
            m16_armed: false,
            result: None,
            callback_thread_id: 100,
            window_thread_id: 100,
            elapsed_us: 42,
            component_version: ComponentVersion {
                major: 0,
                minor: 3,
                patch: 0,
            },
            before_signature: 0,
            after_signature: 0,
            exception: None,
        }))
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
        self.0.open_calls.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(FakeSession {
            exec: Arc::clone(&self.0),
        }))
    }
}

fn fixture_class(name: &str) -> ClassRef {
    ClassRef {
        image: "Fixture.Game.dll".to_owned(),
        namespace: "Fixture".to_owned(),
        name: name.to_owned(),
    }
}

/// 合成合法 `ManagedActions`（虚构 token/偏移/类名，仅满足结构校验，与真实游戏无关）。
fn sample_managed_actions() -> ManagedActions {
    let singletons: Vec<ManagedSingleton> = SingletonKey::ALL
        .iter()
        .map(|&k| ManagedSingleton {
            key: k.as_str().to_owned(),
            class: fixture_class(k.class_name()),
            static_field: format!("Singleton_{}", k.as_str()),
        })
        .collect();
    let singleton_for = |key: SingletonKey| {
        singletons
            .iter()
            .find(|s| s.key == key.as_str())
            .unwrap()
            .clone()
    };
    let methods = ManagedKey::ALL
        .iter()
        .enumerate()
        .map(|(i, &key)| {
            let cls_name = key.expected_class_name().unwrap_or("DifficultySettings");
            let mode = key.mode();
            let receiver = key.singleton_key().map(|sk| {
                let s = singleton_for(sk);
                ReceiverRef {
                    class: s.class,
                    static_field: s.static_field,
                }
            });
            let params = key
                .expected_params()
                .iter()
                .map(|p| {
                    if *p == "*" {
                        "ChestContext".to_owned()
                    } else {
                        (*p).to_owned()
                    }
                })
                .collect();
            deskrawl_exec_proto::ExecutorEntry {
                key: key.as_str().to_owned(),
                class: fixture_class(cls_name),
                method: MethodSig {
                    token: 0x0602_0000 + i as u32,
                    is_static: mode == ManagedMethodMode::Static,
                    params,
                    returns: key.expected_returns().to_owned(),
                },
                rva: 0x1000 + (i as u32) * 0x80,
                code_sha256_16: "0123456789abcdef0123456789abcdef".to_owned(),
                receiver,
                args: vec![],
            }
        })
        .collect();
    let fields = FieldKey::ALL
        .iter()
        .enumerate()
        .map(|(i, &key)| ManagedFieldRead {
            key: key.as_str().to_owned(),
            class: fixture_class(key.expected_class_name().unwrap_or("DifficultySettings")),
            field_offset: 16 + (i as u32) * 4,
            value_type: "System.Boolean".to_owned(),
            is_static: key.is_static_key(),
        })
        .collect();
    ManagedActions {
        methods,
        singletons,
        fields,
        constants: ManagedConstants {
            game_state_main_menu: 1,
            game_state_playing: 3,
            game_area_town: 0,
            game_area_combat: 1,
            item_type_consumable: 2,
            item_type_equipment: 1,
            item_effect_open_chest: 2,
            item_rarity_divine: 5,
            equip_slot_type_none: 0,
            character_mode_local: 0,
            character_mode_online: 1,
            player_state_dead: 4,
            combat_map_type_mythic: 2,
        },
        reads: Reads {
            save_busy: SaveBusyRead {
                class: fixture_class("Archivist"),
                static_field: "Instance".to_owned(),
                field_offset: 49,
            },
        },
    }
}

fn fixture_actions() -> ActionsFile {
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
    file.managed = Some(sample_managed_actions());
    file.validate().unwrap();
    file
}

fn enable_auto_and_drag(h: &Harness) {
    let resp = h.post(
        "/api/v1/managed",
        &json!({ "settings": { "auto_execute": true }, "confirm_risk": true }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
    let resp = h.post(
        "/api/v1/managed/drag-confirm",
        &json!({ "confirmed": true }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
}

fn set_allow_online(h: &Harness) {
    let body = h.get("/api/v1/settings").json();
    let revision = body["revision"].as_str().unwrap().to_owned();
    let mut settings = body["settings"].clone();
    settings["writes"]["allow_online"] = json!(true);
    let resp = h.post(
        "/api/v1/settings",
        &json!({ "settings": settings, "expected_revision": revision, "confirm_allow_online": true }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
}

fn setup(name: &str) -> (Harness, Arc<FakeExecutor>) {
    let dir = TempDir::new(name);
    let game_dir = dir.path().join("fake-game");
    fs::create_dir_all(&game_dir).unwrap();
    fs::write(
        game_dir.join("GameAssembly.dll"),
        b"fake-game-assembly-for-m13",
    )
    .unwrap();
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
    *h.backend.local_actions.lock().unwrap() = Some(Ok(fixture_actions()));
    h.connect();
    (h, fake)
}

fn req(action: NativeAction) -> NativeRequest {
    NativeRequest {
        kind_label: action.label().to_owned(),
        action,
        request_id: "req-test-1".to_owned(),
        expected_signature: None,
    }
}

fn backup_dir_count(h: &Harness) -> usize {
    fs::read_dir(h.app.store().data_dir().game_saves_backup_dir())
        .map(|it| it.count())
        .unwrap_or(0)
}

fn response_with(outcome: ProtoOutcome, b: i32) -> Response {
    Response {
        outcome,
        returned_a: 0,
        returned_b: b,
        main_thread_ok: true,
        armed: false,
        managed_armed: true,
        m14_armed: false,
        m16_armed: false,
        result: None,
        callback_thread_id: 100,
        window_thread_id: 100,
        elapsed_us: 42,
        component_version: ComponentVersion {
            major: 0,
            minor: 3,
            patch: 0,
        },
        before_signature: 0,
        after_signature: 0,
        exception: None,
    }
}

#[test]
fn native_action_mapping_covers_all_variants_and_reason_texts() {
    let actions = [
        NativeAction::PickupGround { max_pickups: 4 },
        NativeAction::CarriageCollect { max_collect: 3 },
        NativeAction::OpenNextChest {
            min_slot_plus_one: 5,
        },
        NativeAction::ReturnTown { cancel: true },
        NativeAction::ReturnTown { cancel: false },
        NativeAction::EnterMap {
            map_id: "Map_A_1".to_owned(),
            mythic_tier: 0,
            require_town: true,
        },
        NativeAction::EnterMap {
            map_id: "RiftMap".to_owned(),
            mythic_tier: 7,
            require_town: true,
        },
        NativeAction::SetDifficulty { difficulty: 2 },
        NativeAction::EquipItem {
            equip_slot_id: 6,
            src_index: 12,
        },
        NativeAction::MythicAdvance { next_tier: true },
        NativeAction::RecoverDeath { retreat: false },
        NativeAction::ReconnectSlot {
            mode: 0,
            slot_index: 3,
        },
        NativeAction::ReconnectSlot {
            mode: -1,
            slot_index: 1,
        },
        NativeAction::SetAutoRunMode { mode: 0 },
    ];
    assert!(matches!(
        native_action_command(actions.last().unwrap()),
        Command::SetAutoRun { mode: 0 }
    ));
    assert!(matches!(
        native_action_command(&actions[0]),
        Command::PickupGround { max_pickups: 4 }
    ));
    assert!(matches!(
        native_action_command(&actions[3]),
        Command::ReturnTown { mode: 1 }
    ));
    assert!(matches!(
        native_action_command(&actions[4]),
        Command::ReturnTown { mode: 0 }
    ));
    assert!(
        matches!(native_action_command(&actions[5]), Command::EnterMap { ref map_id, mythic_tier: 0, require_town: true } if map_id == "Map_A_1")
    );
    assert!(matches!(
        native_action_command(&actions[11]),
        Command::ReconnectSlot {
            mode: 0,
            slot_index: 3
        }
    ));
    assert!(matches!(
        native_action_command(&actions[12]),
        Command::ReconnectSlot {
            mode: u32::MAX,
            slot_index: 1
        }
    ));

    for r in [
        RefusedReason::NotArmed,
        RefusedReason::ThreadMismatch,
        RefusedReason::SaveBusy,
        RefusedReason::ReceiverMissing,
        RefusedReason::SignatureMismatch,
        RefusedReason::ArmCheckFailed,
        RefusedReason::Expired,
        RefusedReason::Reentrant,
        RefusedReason::UnknownCommand,
        RefusedReason::DifficultyLocked,
        RefusedReason::WrongGameStateOrArea,
        RefusedReason::SceneBusy,
        RefusedReason::UnclaimedLoot,
        RefusedReason::EntryRequirementsFailed,
        RefusedReason::LockedOrProtected,
        RefusedReason::ItemNotFound,
        RefusedReason::CooldownOrNotReady,
    ] {
        assert!(!refusal_kind_tag(r).is_empty());
        assert!(!refused_reason_text(r).is_ascii(), "{r:?}");
    }
    assert_eq!(
        refusal_kind_tag(RefusedReason::EntryRequirementsFailed),
        "entry_requirements_failed"
    );
    assert_eq!(
        refusal_kind_tag(RefusedReason::UnclaimedLoot),
        "unclaimed_loot"
    );
    assert_eq!(
        refusal_kind_tag(RefusedReason::CooldownOrNotReady),
        "cooldown_or_not_ready"
    );
}

#[test]
fn native_receipt_shape_backup_and_m7_isolation() {
    let (h, _fake) = setup("native-receipt");
    enable_auto_and_drag(&h);
    let res = h
        .app
        .execute_native(&req(NativeAction::PickupGround { max_pickups: 3 }))
        .unwrap();
    assert_eq!(res.outcome, BulkOutcome::Ok, "{res:?}");
    assert_eq!(res.returned, Some((1, 0)));
    assert!(res.before_signature.is_some() && res.after_signature.is_some());
    assert!(!res.partial_equip);
    assert!(!res.receipt.is_empty());

    let value = h
        .app
        .store()
        .read_receipt(&res.receipt)
        .unwrap()
        .expect("回执已落盘");
    assert_eq!(value["schema"], 1);
    assert_eq!(value["kind"], "executor_native");
    assert_eq!(value["source"], "executor");
    assert_eq!(value["action"], "pickup_ground");
    assert_eq!(value["mode"], "apply");
    assert_eq!(value["outcome"], "ok");
    assert_eq!(value["check_game"], false);
    assert!(value["backup"]["files"].as_u64().unwrap() >= 1);
    assert!(value["backup"]["bytes"].as_u64().unwrap() > 0);
    assert_eq!(value["allow_online"], false);
    let text = value.to_string();
    assert!(!text.contains("0x"), "回执不得包含地址偏移：{text}");
    assert!(!text.contains("uid-"), "回执不得含物品 uid 明文：{text}");

    // 出现在普通回执列表，不进 managed 轮次列表，也不触发 D-023 批量门槛。
    let listed = h.app.store().list_receipts(50, None).unwrap();
    assert!(listed.iter().any(|r| r.id == res.receipt));
    let managed_list = h.app.store().list_managed_receipts(50, None).unwrap();
    assert!(!managed_list.iter().any(|r| r.id == res.receipt));
    let view = h.get("/api/v1/managed").json();
    assert_eq!(view["bulk_applied_before"], false, "{view}");
}

#[test]
fn safety_gates_refuse_without_backup_hook_or_receipt() {
    let (h, fake) = setup("native-gates");
    // 1. auto_execute 默认关闭。
    let r1 = h
        .app
        .execute_native(&req(NativeAction::PickupGround { max_pickups: 1 }))
        .unwrap();
    assert_eq!(r1.outcome, BulkOutcome::Refused);
    assert_eq!(r1.refusal_kind.as_deref(), Some("safety_gate"));
    assert!(r1.receipt.is_empty());
    assert_eq!(fake.open_calls.load(Ordering::SeqCst), 0);
    assert_eq!(backup_dir_count(&h), 0);

    // 2. 开启 auto_execute 但未确认拖拽。
    let resp = h.post(
        "/api/v1/managed",
        &json!({ "settings": { "auto_execute": true }, "confirm_risk": true }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
    let r2 = h
        .app
        .execute_native(&req(NativeAction::PickupGround { max_pickups: 1 }))
        .unwrap();
    assert_eq!(r2.outcome, BulkOutcome::Refused);
    assert_eq!(r2.refusal_kind.as_deref(), Some("safety_gate"));
    assert!(r2.receipt.is_empty());
    assert_eq!(fake.open_calls.load(Ordering::SeqCst), 0);

    // 3. 拖拽已确认但鼠标左键按下。
    h.post(
        "/api/v1/managed/drag-confirm",
        &json!({ "confirmed": true }),
    );
    fake.mouse_down.store(true, Ordering::SeqCst);
    let r3 = h
        .app
        .execute_native(&req(NativeAction::PickupGround { max_pickups: 1 }))
        .unwrap();
    assert_eq!(r3.outcome, BulkOutcome::Refused);
    assert_eq!(r3.refusal_kind.as_deref(), Some("safety_gate"));
    assert_eq!(fake.open_calls.load(Ordering::SeqCst), 0);

    // 4. 在线角色未开 writes.allow_online（在门禁之前拦截，不写回执）。
    fake.mouse_down.store(false, Ordering::SeqCst);
    h.backend.online.store(true, Ordering::SeqCst);
    let r4 = h
        .app
        .execute_native(&req(NativeAction::PickupGround { max_pickups: 1 }))
        .unwrap();
    assert_eq!(r4.outcome, BulkOutcome::Refused);
    assert_eq!(r4.refusal_kind.as_deref(), Some("safety_gate"));
    assert!(r4.receipt.is_empty());
    assert_eq!(fake.open_calls.load(Ordering::SeqCst), 0);
    assert_eq!(backup_dir_count(&h), 0);

    // 5. 开启 allow_online 后在线角色可执行，回执 allow_online=true。
    set_allow_online(&h);
    let r5 = h
        .app
        .execute_native(&req(NativeAction::PickupGround { max_pickups: 1 }))
        .unwrap();
    assert_eq!(r5.outcome, BulkOutcome::Ok, "{r5:?}");
    let v = h.app.store().read_receipt(&r5.receipt).unwrap().unwrap();
    assert_eq!(v["allow_online"], true);
}

#[test]
fn backup_failure_blocks_before_hook_and_persists_refused_receipt() {
    let (h, fake) = setup("native-backup-fail");
    enable_auto_and_drag(&h);
    *h.backend.save_dirs.lock().unwrap() = vec![h.dir.path().join("nonexistent-save-dir")];
    let res = h
        .app
        .execute_native(&req(NativeAction::PickupGround { max_pickups: 2 }))
        .unwrap();
    assert_eq!(res.outcome, BulkOutcome::Refused);
    assert_eq!(res.refusal_kind.as_deref(), Some("safety_gate"));
    assert!(res.detail.as_deref().unwrap().contains("备份失败"));
    assert_eq!(
        fake.open_calls.load(Ordering::SeqCst),
        0,
        "备份失败绝不安装钩子"
    );
    assert_eq!(fake.command_count(), 0);
    assert!(!res.receipt.is_empty());
    let v = h.app.store().read_receipt(&res.receipt).unwrap().unwrap();
    assert_eq!(v["outcome"], "refused");
    assert_eq!(v["backup"], serde_json::Value::Null);
}

#[test]
fn save_busy_and_missing_managed_section_refuse_safely() {
    let (h, fake) = setup("native-savebusy");
    enable_auto_and_drag(&h);
    h.backend.saving.store(true, Ordering::SeqCst);
    let r1 = h
        .app
        .execute_native(&req(NativeAction::PickupGround { max_pickups: 1 }))
        .unwrap();
    assert_eq!(r1.outcome, BulkOutcome::Refused);
    assert_eq!(r1.refusal_kind.as_deref(), Some("save_busy"));
    assert_eq!(fake.open_calls.load(Ordering::SeqCst), 0);
    assert_eq!(backup_dir_count(&h), 0);
    h.backend.saving.store(false, Ordering::SeqCst);

    // actions.json 没有 managed 段：给出中文不可用原因，不发业务命令。
    let mut no_managed = fixture_actions();
    no_managed.managed = None;
    *h.backend.local_actions.lock().unwrap() = Some(Ok(no_managed));
    let r2 = h
        .app
        .execute_native(&req(NativeAction::PickupGround { max_pickups: 1 }))
        .unwrap();
    assert_eq!(r2.outcome, BulkOutcome::Refused, "{r2:?}");
    assert!(r2.detail.as_deref().unwrap().contains("managed"), "{r2:?}");
    assert_eq!(
        fake.command_count(),
        1,
        "仅 Probe 后被关闭，不发 ArmManaged 或业务命令"
    );
    assert_eq!(fake.close_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn session_reuse_arms_once_and_reopens_after_timeout() {
    let (h, fake) = setup("native-reuse");
    enable_auto_and_drag(&h);

    let r1 = h
        .app
        .execute_native(&req(NativeAction::PickupGround { max_pickups: 2 }))
        .unwrap();
    assert_eq!(r1.outcome, BulkOutcome::Ok);
    assert_eq!(fake.open_calls.load(Ordering::SeqCst), 1);
    assert_eq!(fake.kinds(), vec!["probe", "arm_managed", "business"]);
    assert!(fake.expected_sigs.lock().unwrap().iter().all(|s| *s == 0));

    // 第二次投递直接复用会话，不重复 Probe / ArmManaged。
    let r2 = h
        .app
        .execute_native(&req(NativeAction::CarriageCollect { max_collect: 1 }))
        .unwrap();
    assert_eq!(r2.outcome, BulkOutcome::Ok);
    assert_eq!(fake.open_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        fake.kinds(),
        vec!["probe", "arm_managed", "business", "business"]
    );
    assert_eq!(fake.close_calls.load(Ordering::SeqCst), 0);

    // 业务命令超时 → outcome=Unknown、check_game=true、会话被关闭丢弃。
    fake.push(Ok(SendOutcome::TimedOut));
    let r3 = h
        .app
        .execute_native(&req(NativeAction::PickupGround { max_pickups: 2 }))
        .unwrap();
    assert_eq!(r3.outcome, BulkOutcome::Unknown);
    let v3 = h.app.store().read_receipt(&r3.receipt).unwrap().unwrap();
    assert_eq!(v3["check_game"], true);
    assert_eq!(fake.close_calls.load(Ordering::SeqCst), 1);

    // 第四次重新开会话并重新 ArmManaged，成功后恢复正常。
    let r4 = h
        .app
        .execute_native(&req(NativeAction::PickupGround { max_pickups: 2 }))
        .unwrap();
    assert_eq!(r4.outcome, BulkOutcome::Ok);
    assert_eq!(fake.open_calls.load(Ordering::SeqCst), 2);
    let kinds = fake.kinds();
    assert_eq!(
        &kinds[kinds.len() - 3..],
        &["probe", "arm_managed", "business"]
    );
    // 核对 ArmManaged 载荷中的程序集大小与 fake GameAssembly.dll 一致。
    let cmds = fake.commands.lock().unwrap();
    let arm_payload = cmds
        .iter()
        .find_map(|c| match c {
            Command::ArmManaged(p) => Some(p),
            _ => None,
        })
        .unwrap();
    assert_eq!(arm_payload.adapter_id, "local");
    assert_eq!(
        arm_payload.assembly_size,
        b"fake-game-assembly-for-m13".len() as u64
    );
}

#[test]
fn partial_equip_unknown_and_refused_reasons_map_correctly() {
    let (h, fake) = setup("native-outcomes");
    enable_auto_and_drag(&h);

    fake.push(Ok(SendOutcome::Responded(response_with(
        ProtoOutcome::Failed(FailureReason::PartialEquip),
        4,
    ))));
    let r1 = h
        .app
        .execute_native(&req(NativeAction::EquipItem {
            equip_slot_id: 3,
            src_index: 8,
        }))
        .unwrap();
    assert_eq!(r1.outcome, BulkOutcome::Failed);
    assert!(r1.partial_equip);
    let v1 = h.app.store().read_receipt(&r1.receipt).unwrap().unwrap();
    assert_eq!(v1["check_game"], true);

    // EquipItem 非 Ok 且 returned_b 在 3..=5 也置 partial_equip。
    fake.push(Ok(SendOutcome::Responded(response_with(
        ProtoOutcome::Failed(FailureReason::NativeRejected),
        5,
    ))));
    let r2 = h
        .app
        .execute_native(&req(NativeAction::EquipItem {
            equip_slot_id: 3,
            src_index: 8,
        }))
        .unwrap();
    assert!(r2.partial_equip);

    // ProtoOutcome::Unknown → Unknown + check_game。
    fake.push(Ok(SendOutcome::Responded(response_with(
        ProtoOutcome::Unknown,
        0,
    ))));
    let r3 = h
        .app
        .execute_native(&req(NativeAction::OpenNextChest {
            min_slot_plus_one: 0,
        }))
        .unwrap();
    assert_eq!(r3.outcome, BulkOutcome::Unknown);
    let v3 = h.app.store().read_receipt(&r3.receipt).unwrap().unwrap();
    assert_eq!(v3["check_game"], true);

    for (r, tag) in [
        (
            RefusedReason::EntryRequirementsFailed,
            "entry_requirements_failed",
        ),
        (RefusedReason::UnclaimedLoot, "unclaimed_loot"),
        (RefusedReason::CooldownOrNotReady, "cooldown_or_not_ready"),
        (RefusedReason::DifficultyLocked, "difficulty_locked"),
        (RefusedReason::ItemNotFound, "item_not_found"),
        (RefusedReason::LockedOrProtected, "locked_or_protected"),
    ] {
        fake.push(Ok(SendOutcome::Responded(response_with(
            ProtoOutcome::Refused(r),
            0,
        ))));
        let res = h
            .app
            .execute_native(&req(NativeAction::EnterMap {
                map_id: "Map_A_1".to_owned(),
                mythic_tier: 0,
                require_town: true,
            }))
            .unwrap();
        assert_eq!(res.outcome, BulkOutcome::Refused, "{r:?}");
        assert_eq!(res.refusal_kind.as_deref(), Some(tag));
        assert_eq!(res.detail.as_deref(), Some(refused_reason_text(r)));
        assert!(!res.partial_equip);
    }

    // NotClaimed → NotStarted（未执行）。
    fake.push(Ok(SendOutcome::NotClaimed));
    let rn = h
        .app
        .execute_native(&req(NativeAction::OpenNextChest {
            min_slot_plus_one: 0,
        }))
        .unwrap();
    assert_eq!(rn.outcome, BulkOutcome::NotStarted);
}

#[test]
fn expected_signature_and_enter_map_busy_rechecked_before_backup() {
    let (h, fake) = setup("native-precheck");
    enable_auto_and_drag(&h);

    let mut r = req(NativeAction::OpenNextChest {
        min_slot_plus_one: 0,
    });
    r.expected_signature = Some(0x1234_5678);
    let res = h.app.execute_native(&r).unwrap();
    assert_eq!(res.outcome, BulkOutcome::Refused);
    assert_eq!(res.refusal_kind.as_deref(), Some("inventory_changed"));
    assert_eq!(fake.open_calls.load(Ordering::SeqCst), 0);
    assert_eq!(backup_dir_count(&h), 0);

    // EnterMap 时传送读条忙 → scene_busy 拒绝，不备份不开会话。
    *h.backend.portal_casting.lock().unwrap() = Some(true);
    let res2 = h
        .app
        .execute_native(&req(NativeAction::EnterMap {
            map_id: "Map_A_1".to_owned(),
            mythic_tier: 0,
            require_town: true,
        }))
        .unwrap();
    assert_eq!(res2.outcome, BulkOutcome::Refused);
    assert_eq!(res2.refusal_kind.as_deref(), Some("scene_busy"));
    assert_eq!(fake.open_calls.load(Ordering::SeqCst), 0);
    assert_eq!(backup_dir_count(&h), 0);
}

#[test]
fn receipt_write_failure_keeps_action_result_and_logs() {
    let (h, fake) = setup("native-receipt-fail");
    enable_auto_and_drag(&h);

    let receipts_dir = h.app.store().data_dir().receipts_dir();
    // 用一个空文件占据 receipts 目录路径（不删除任何已有回执文件），使 write 失败。
    if receipts_dir.is_dir() {
        assert_eq!(fs::read_dir(&receipts_dir).unwrap().count(), 0);
        fs::remove_dir(&receipts_dir).unwrap();
    }
    fs::write(&receipts_dir, b"block-receipts-dir").unwrap();

    let res = h
        .app
        .execute_native(&req(NativeAction::PickupGround { max_pickups: 1 }))
        .unwrap();
    assert_eq!(
        res.outcome,
        BulkOutcome::Ok,
        "写回执失败不应丢动作结果：{res:?}"
    );
    assert!(!res.receipt.is_empty());
    assert_eq!(fake.open_calls.load(Ordering::SeqCst), 1);
    let logs = h.get("/api/v1/logs?category=executor").json();
    assert!(
        logs["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["event"] == "receipt_failed"),
        "{logs}"
    );
}

#[test]
fn cached_native_session_closed_on_deep_disable_and_settings_roundtrip() {
    let (h, fake) = setup("native-close-on-disable");
    enable_auto_and_drag(&h);

    // 保存带 deep 的设置并读取回环一致（deep.enabled 关闭所以无风险项）。
    let deep_cfg = json!({
        "enabled": true,
        "strategy": "dual_map",
        "primary_map_id": "Map_Alpha",
        "secondary_map_id": "Map_Beta",
        "disposition": { "enabled": false, "divine": "deposit" }
    });
    let base = h.get("/api/v1/managed").json()["settings"].clone();
    let mut merged = base.clone();
    merged["deep"] = deep_cfg;
    let saved = h.post(
        "/api/v1/managed",
        &json!({ "settings": merged, "confirm_risk": true }),
    );
    assert_eq!(saved.status, 200, "{}", saved.text());
    let view = h.get("/api/v1/managed").json();
    assert_eq!(view["settings"]["deep"]["enabled"], true);
    assert_eq!(view["settings"]["deep"]["primary_map_id"], "Map_Alpha");
    assert_eq!(view["settings"]["deep"]["secondary_map_id"], "Map_Beta");
    assert_eq!(view["settings"]["deep"]["disposition"]["divine"], "deposit");
    assert_eq!(view["settings"]["deep"]["auto_reconnect"], false);

    // 执行一次原生动作建立长驻会话。
    let res = h
        .app
        .execute_native(&req(NativeAction::PickupGround { max_pickups: 1 }))
        .unwrap();
    assert_eq!(res.outcome, BulkOutcome::Ok);
    assert_eq!(fake.close_calls.load(Ordering::SeqCst), 0);

    // 关闭 deep.enabled → 缓存会话被主动关闭卸载钩子。
    let mut off = view["settings"].clone();
    off["deep"]["enabled"] = json!(false);
    let resp = h.post("/api/v1/managed", &json!({ "settings": off }));
    assert_eq!(resp.status, 200, "{}", resp.text());
    assert_eq!(
        fake.close_calls.load(Ordering::SeqCst),
        1,
        "关闭深度托管应关闭缓存原生会话"
    );

    // 再次开启 deep.enabled 后执行原生动作，会重新开会话并重新 Probe + ArmManaged。
    let mut on = off.clone();
    on["deep"]["enabled"] = json!(true);
    let resp = h.post(
        "/api/v1/managed",
        &json!({ "settings": on, "confirm_risk": true }),
    );
    assert_eq!(resp.status, 200, "{}", resp.text());
    let res2 = h
        .app
        .execute_native(&req(NativeAction::PickupGround { max_pickups: 1 }))
        .unwrap();
    assert_eq!(res2.outcome, BulkOutcome::Ok);
    assert_eq!(fake.open_calls.load(Ordering::SeqCst), 2);

    // NativeReceipt::to_value 纯序列化字段核对。
    let sample = NativeReceipt {
        schema: 1,
        id: "20261226-000000-abcdef".to_owned(),
        kind: "executor_native",
        source: "executor",
        action: "set_difficulty".to_owned(),
        summary: "切换世界难度".to_owned(),
        round_id: None,
        mode: BulkMode::Apply,
        backup: None,
        before_signature: None,
        after_signature: None,
        returned: Some((1, 0)),
        outcome: BulkOutcome::Ok,
        exception: None,
        detail: None,
        check_game: false,
        started_at: "2026-12-26T00:00:00Z".to_owned(),
        finished_at: "2026-12-26T00:00:01Z".to_owned(),
        allow_online: false,
    };
    let sv = sample.to_value();
    assert_eq!(sv["schema"], 1);
    assert_eq!(sv["kind"], "executor_native");
    assert_eq!(sv["source"], "executor");
}

#[test]
fn routes_validate_deep_settings_risk_and_return_stop() {
    let (h, _fake) = setup("native-routes");

    // 危险组合缺 confirm_risk 拒绝：deep.enabled + auto_execute。
    let r1 = h.post(
        "/api/v1/managed",
        &json!({ "settings": { "auto_execute": true, "deep": { "enabled": true, "primary_map_id": "Map_A" } } }),
    );
    r1.assert_error(400, "invalid_request");

    // deep.enabled + disposition.enabled 同样属于危险组合。
    let r2 = h.post(
        "/api/v1/managed",
        &json!({ "settings": { "deep": { "enabled": true, "primary_map_id": "Map_A", "disposition": { "enabled": true } } } }),
    );
    r2.assert_error(400, "invalid_request");

    // 神圣桶 sell 直接拒绝（即使 confirm_risk=true）。
    let r3 = h.post(
        "/api/v1/managed",
        &json!({ "settings": { "deep": { "enabled": true, "primary_map_id": "Map_A", "disposition": { "divine": "sell" } } }, "confirm_risk": true }),
    );
    r3.assert_error(400, "invalid_request");

    // auto_reconnect 缺模式或槽位、小写 online 均拒绝。
    let r4 = h.post(
        "/api/v1/managed",
        &json!({ "settings": { "deep": { "enabled": true, "primary_map_id": "Map_A", "auto_reconnect": true } }, "confirm_risk": true }),
    );
    r4.assert_error(400, "invalid_request");
    let r5 = h.post(
        "/api/v1/managed",
        &json!({ "settings": { "deep": { "enabled": true, "primary_map_id": "Map_A", "auto_reconnect": true, "reconnect_mode": "online", "reconnect_slot_index": 0 } }, "confirm_risk": true }),
    );
    r5.assert_error(400, "invalid_request");

    // Online 自动重连未开 allow_online 也拒绝（含 confirm_risk）。
    let r6 = h.post(
        "/api/v1/managed",
        &json!({ "settings": { "deep": { "enabled": true, "primary_map_id": "Map_A", "auto_reconnect": true, "reconnect_mode": "Online", "reconnect_slot_index": 0 } }, "confirm_risk": true }),
    );
    r6.assert_error(400, "invalid_request");

    // deep.enabled=false 时 POST /managed/return-stop 冲突（409）。
    let rs_off = h.post("/api/v1/managed/return-stop", &json!({}));
    assert_eq!(rs_off.status, 409, "{}", rs_off.text());

    // 开启 deep.enabled（无危险自动项，不需要 confirm_risk）后 return-stop 进入 ReturningTown。
    let ok = h.post(
        "/api/v1/managed",
        &json!({ "settings": { "deep": { "enabled": true, "primary_map_id": "Map_A" } } }),
    );
    assert_eq!(ok.status, 200, "{}", ok.text());
    let rs = h.post("/api/v1/managed/return-stop", &json!({}));
    assert_eq!(rs.status, 200, "{}", rs.text());
    let body = rs.json();
    assert_eq!(body["state"]["status"], "returning_town", "{body}");
    assert_eq!(body["state"]["deep"]["stop_after_town_intent"], true);
}
