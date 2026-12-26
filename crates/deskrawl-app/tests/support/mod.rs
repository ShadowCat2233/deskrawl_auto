//! 接口集成测试的支撑：虚构数据的 `GameBackend` 测试替身、桌面替身、启动服务与原始 HTTP 客户端。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, dead_code)]

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use deskrawl_adapt::generate::build_package;
use deskrawl_adapt::manifest::GAME_FILE_KEYS;
use deskrawl_adapt::{
    AdaptationData, GenerateOptions, RuntimeField, RuntimeType, SecretKey, sign_package,
};
use deskrawl_app::hotkey::HotkeyCapture;
use deskrawl_app::{App, AppError, AppParts, ConnectInfo, Desktop, GameBackend, Settings, routes};
use deskrawl_core::{
    Affix, Container, ContainerKind, EnumCatalog, EnumKind, Instance, InstanceState, ItemCatalog,
    ItemDef, Slot, Snapshot,
};
use deskrawl_game::item_catalog::LocalizationTable;
use deskrawl_game::{
    ByteOutcome, ByteWrite, CharacterEquipment, FarmSample, GameStatus, LockField, LockSlot,
    SaveState, StoragePage, StorageState, WavePlanPreview, uid_digest,
};
use deskrawl_http::{Server, ServerConfig, ShutdownHandle};
use deskrawl_steam::{SteamConfig, TlsRoots as SteamRoots};
use deskrawl_store::{DataDir, Store};
use deskrawl_updater::semver::Version;
use deskrawl_updater::{Network, ReleaseKey, TlsRoots, Updater, UpdaterConfig, Url};
use serde_json::Value;

pub const CHINESE: &str = "Chinese (Simplified)";

// ---- 临时目录 ----

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(name: &str) -> Self {
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).unwrap();
        let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let path = std::env::temp_dir().join(format!("deskrawl-app-test-{name}-{suffix}"));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// ---- 适配夹具 ----

pub fn adapt_fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("deskrawl-adapt")
        .join("tests")
        .join("fixtures")
}

pub fn fixture_game_dir() -> PathBuf {
    adapt_fixtures().join("game")
}

pub fn fixture_data() -> AdaptationData {
    let mut files = BTreeMap::new();
    for name in ["layouts.json", "statics.json", "enums.json"] {
        let bytes = std::fs::read(adapt_fixtures().join("data").join(name)).unwrap();
        files.insert(format!("data/{name}"), bytes);
    }
    AdaptationData::parse(&files).unwrap()
}

/// 在 `dir` 下写出由夹具生成、以新密钥签名的包目录；返回来源文本、签名者 id 与公钥。
pub fn signed_package(dir: &Path, key_id: &str) -> (String, String) {
    let game = fixture_game_dir();
    let game_files = GAME_FILE_KEYS
        .iter()
        .map(|key| {
            let path = game.join(key.replace('/', "\\"));
            (
                (*key).to_owned(),
                deskrawl_game::sha256_file(&path).unwrap(),
            )
        })
        .collect();
    let options = GenerateOptions {
        id: None,
        revision: 1,
        created_at: Some("2026-12-24T00:00:00Z".to_owned()),
    };
    let files = build_package(fixture_data(), game_files, "12345".to_owned(), &options)
        .unwrap()
        .files;
    let key = SecretKey::generate().unwrap();
    let signed = sign_package(files, &key, key_id, true).unwrap();
    let out = dir.join(format!("package-{key_id}"));
    signed.write_dir(&out).unwrap();
    (
        format!("dir:{}", out.display()),
        key.public_key().to_base64(),
    )
}

// ---- 游戏替身（全部为虚构数据） ----

pub fn enum_catalog() -> EnumCatalog {
    let mut catalog = EnumCatalog::new();
    let list = |items: &[(&str, i64)]| -> Vec<(String, i64)> {
        items.iter().map(|(n, v)| ((*n).to_owned(), *v)).collect()
    };
    catalog.insert(
        EnumKind::ItemType,
        list(&[("KindBlade", 1), ("KindPebble", 2)]),
    );
    catalog.insert(
        EnumKind::EquipSlot,
        list(&[("SlotNone", 0), ("SlotHand", 1)]),
    );
    catalog.insert(
        EnumKind::Rarity,
        list(&[("TierPlain", 0), ("TierGrand", 3)]),
    );
    catalog.insert(
        EnumKind::HeroClass,
        list(&[("ClassNone", 0), ("ClassFighter", 1)]),
    );
    catalog.insert(EnumKind::Stat, list(&[("StatMight", 1), ("StatGuard", 2)]));
    catalog.insert(EnumKind::ModifierKind, list(&[("ModFlat", 0)]));
    catalog
}

pub fn item_catalog() -> ItemCatalog {
    let text = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(l, t)| ((*l).to_owned(), (*t).to_owned()))
            .collect()
    };
    let mut catalog = ItemCatalog {
        languages: vec!["English".to_owned(), CHINESE.to_owned()],
        ..ItemCatalog::default()
    };
    catalog.definitions.insert(
        "blade_alpha".to_owned(),
        text(&[("English", "Alpha Blade"), (CHINESE, "阿尔法之刃")]),
    );
    catalog.definitions.insert(
        "pebble_beta".to_owned(),
        text(&[("English", "Beta Pebble"), (CHINESE, "贝塔石子")]),
    );
    catalog.stat_names.insert(
        "StatMight".to_owned(),
        text(&[("English", "Might"), (CHINESE, "力量")]),
    );
    catalog
        .enum_labels
        .entry(EnumKind::Rarity)
        .or_default()
        .insert(
            "TierGrand".to_owned(),
            text(&[("English", "Grand"), (CHINESE, "宏伟")]),
        );
    catalog
}

pub fn snapshot(counter: u32) -> Snapshot {
    let blade = Slot {
        index: 0,
        count: 1,
        uid: Some("uid-1".to_owned()),
        slot_locked: false,
        item: Some(ItemDef {
            asset: Some("blade_alpha".to_owned()),
            item_type: 1,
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
    };
    let pebble = Slot {
        index: 3,
        count: 5,
        uid: None,
        slot_locked: false,
        item: Some(ItemDef {
            asset: Some("pebble_beta".to_owned()),
            item_type: 2,
            equip_slot: 0,
            base_rarity: 0,
            class_mask: 0,
            max_stack: 99,
        }),
        instance: InstanceState::None,
        issues: Vec::new(),
    };
    Snapshot {
        captured_at: format!(
            "2026-12-24T00:{:02}:{:02}.000Z",
            counter / 60 % 60,
            counter % 60
        ),
        complete: true,
        issues: Vec::new(),
        containers: vec![
            Container {
                kind: ContainerKind::Inventory,
                available: true,
                slot_count: 8,
                slots: vec![blade, pebble],
            },
            Container {
                kind: ContainerKind::Storage,
                available: true,
                slot_count: 4,
                slots: Vec::new(),
            },
        ],
    }
}

#[derive(Default)]
pub struct Gate {
    closed: Mutex<bool>,
    changed: Condvar,
}

impl Gate {
    pub fn hold(&self) {
        *self.closed.lock().unwrap() = true;
    }

    pub fn release(&self) {
        *self.closed.lock().unwrap() = false;
        self.changed.notify_all();
    }

    fn pass(&self) {
        let guard = self.closed.lock().unwrap();
        let _ = self
            .changed
            .wait_timeout_while(guard, Duration::from_secs(20), |closed| *closed)
            .unwrap();
    }
}

#[derive(Default)]
pub struct FakeBackend {
    pub connected: AtomicBool,
    pub fail_connect: Mutex<Option<String>>,
    pub lose_game: AtomicBool,
    pub mismatched_runtime: AtomicBool,
    pub snapshots: AtomicU32,
    pub connects: AtomicU32,
    pub gate: Gate,
    /// 模拟的在线角色。
    pub online: AtomicBool,
    /// 写入支持不可用的原因。
    pub write_blocked: Mutex<Option<String>>,
    /// 模拟的锁定字节：(容器, 下标) → 值；缺省为 `false`。
    pub locks: Mutex<BTreeMap<(ContainerKind, u64), bool>>,
    /// 模拟的待保存标志。
    pub dirty: AtomicBool,
    /// 模拟的存档系统正在保存标志。
    pub saving: AtomicBool,
    /// 写入时读回不一致的格子下标。
    pub bad_readback: Mutex<Option<u64>>,
    /// 存档目录（备份来源）。
    pub save_dirs: Mutex<Vec<PathBuf>>,
    /// 实际写入的次数（不含恢复）。
    pub writes: AtomicU32,
    /// 在背包下标 5 加一件词条数值未知的装备（规则结果为 `Unknown`）。
    pub unknown_slot: AtomicBool,
    /// 当前区域；`None` 为城镇。
    pub area: Mutex<Option<String>>,
    /// 覆盖 `game_state().portal_casting`（M13 原生入图忙检查测试用）。
    pub portal_casting: Mutex<Option<bool>>,
    /// 覆盖 `game_state().scene_switch_busy`（M13 原生入图忙检查测试用）。
    pub scene_switch_busy: Mutex<Option<bool>>,
    /// 读取游戏状态失败的原因。
    pub state_error: Mutex<Option<String>>,
    /// 模拟用户在游戏中处理掉的背包格子（批量操作后不再出现在快照中）。
    pub removed: Mutex<Vec<u64>>,
    /// 覆盖 `game_dir()` 返回的游戏目录（用于执行器测试）。
    pub game_dir_override: Mutex<Option<PathBuf>>,
    /// 本机模式发现的 `actions.json`。
    pub local_actions: Mutex<Option<Result<deskrawl_exec_proto::ActionsFile, String>>>,
    /// 覆盖 `enum_catalog()` 返回的枚举目录（M11a 测试用）。
    pub catalog_override: Mutex<Option<EnumCatalog>>,
    /// 模拟的角色已穿戴装备（M11a）。
    pub character: Mutex<Option<CharacterEquipment>>,
    /// 模拟的掉落计划预览（M12a）；`None` 时返回 `unavailable`。
    pub wave_plan: Mutex<Option<WavePlanPreview>>,
    /// 覆盖 `item_catalog()` 返回的物品目录（M12a 测试用）。
    pub item_catalog_override: Mutex<Option<ItemCatalog>>,
    /// 覆盖快照中的背包非空格子（`Some` 时替换默认夹具；M11b 测试用）。
    pub inventory_slots: Mutex<Option<Vec<Slot>>>,
    /// 覆盖快照中的仓库非空格子（`Some` 时替换默认空仓库；M11b 测试用）。
    pub storage_slots: Mutex<Option<Vec<Slot>>>,
    /// 覆盖快照中的背包格位数（M11b 搬运测试用）。
    pub inventory_capacity: Mutex<Option<u32>>,
    /// 覆盖快照中的仓库格位数（M11b 搬运测试用）。
    pub storage_capacity: Mutex<Option<u32>>,
    /// 覆盖 `storage_state()` 返回的仓库页布局（M11b 测试用）。
    pub storage_state: Mutex<Option<StorageState>>,
    /// 模拟的刷图统计只读样本（M12b，默认 `layout_ok = true` 空样本）。
    pub farm: Mutex<FarmSample>,
    /// `farm_sample()` 被调用次数（含后台 2 秒循环）。
    pub farm_calls: AtomicUsize,
    /// 覆盖 `localization_table()` 返回的本地化表（M12b 测试用）。
    pub farm_localization: Mutex<Option<LocalizationTable>>,
}

impl FakeBackend {
    fn require(&self) -> Result<(), AppError> {
        if self.connected.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(AppError::NotConnected)
        }
    }

    /// 在测试替身中模拟一次 `MoveSlot`（源格扣减，目标格新建或合并同定义堆叠）。
    pub fn apply_move(
        &self,
        direction: deskrawl_exec_proto::MoveDirection,
        from: u32,
        to: u32,
        count: u32,
    ) -> bool {
        let mut inventory = self.inventory_slots.lock().unwrap();
        let mut storage = self.storage_slots.lock().unwrap();
        let (Some(inv), Some(sto)) = (inventory.as_mut(), storage.as_mut()) else {
            return false;
        };
        match direction {
            deskrawl_exec_proto::MoveDirection::InventoryToStorage => {
                move_between(inv, sto, from, to, count)
            }
            deskrawl_exec_proto::MoveDirection::StorageToInventory => {
                move_between(sto, inv, from, to, count)
            }
            deskrawl_exec_proto::MoveDirection::StorageToStorage => {
                move_within(sto, from, to, count)
            }
        }
    }

    pub fn locked(&self, container: ContainerKind, index: u64) -> bool {
        self.locks
            .lock()
            .unwrap()
            .get(&(container, index))
            .copied()
            .unwrap_or(false)
    }

    /// 快照中有物品的格子：(容器, 下标, uid)。
    fn occupied(container: ContainerKind, index: u64) -> Option<Option<&'static str>> {
        match (container, index) {
            (ContainerKind::Inventory, 0) => Some(Some("uid-1")),
            (ContainerKind::Inventory, 3) => Some(None),
            (ContainerKind::Inventory, 5) => Some(Some("uid-5")),
            _ => None,
        }
    }
}

fn take_for_move(slots: &mut Vec<Slot>, from: u32, count: u32) -> Option<Slot> {
    let pos = slots.iter().position(|slot| slot.index == from)?;
    let count = i32::try_from(count).ok().filter(|n| *n > 0)?;
    if slots[pos].count < count {
        return None;
    }
    let source = slots[pos].clone();
    let remaining = source.count - count;
    if remaining == 0 {
        slots.remove(pos);
    } else {
        slots[pos].count = remaining;
    }
    let mut moved = source;
    moved.count = count;
    Some(moved)
}

fn place_for_move(slots: &mut Vec<Slot>, to: u32, moved: Slot) -> bool {
    if let Some(target) = slots.iter_mut().find(|slot| slot.index == to) {
        if target.item != moved.item || target.uid.is_some() || moved.uid.is_some() {
            return false;
        }
        target.count += moved.count;
        true
    } else {
        let mut placed = moved;
        placed.index = to;
        placed.slot_locked = false;
        slots.push(placed);
        true
    }
}

fn move_between(
    source: &mut Vec<Slot>,
    target: &mut Vec<Slot>,
    from: u32,
    to: u32,
    count: u32,
) -> bool {
    let Some(moved) = take_for_move(source, from, count) else {
        return false;
    };
    place_for_move(target, to, moved)
}

fn move_within(slots: &mut Vec<Slot>, from: u32, to: u32, count: u32) -> bool {
    let Some(moved) = take_for_move(slots, from, count) else {
        return false;
    };
    place_for_move(slots, to, moved)
}

impl GameBackend for FakeBackend {
    fn connect(&self, _pid: Option<u32>) -> Result<ConnectInfo, AppError> {
        self.gate.pass();
        self.connects.fetch_add(1, Ordering::SeqCst);
        if let Some(message) = self.fail_connect.lock().unwrap().clone() {
            return Err(AppError::Game(message));
        }
        self.connected.store(true, Ordering::SeqCst);
        Ok(ConnectInfo {
            pid: 4242,
            game_build: Some("777".to_owned()),
        })
    }

    fn snapshot(&self) -> Result<Snapshot, AppError> {
        self.require()?;
        if self.lose_game.load(Ordering::SeqCst) {
            self.connected.store(false, Ordering::SeqCst);
            return Err(AppError::GameLost { pid: 4242 });
        }
        let n = self.snapshots.fetch_add(1, Ordering::SeqCst);
        let mut snapshot = snapshot(n);
        if let Some(slots) = self.inventory_slots.lock().unwrap().clone() {
            snapshot.containers[0].slots = slots;
        }
        if let Some(slots) = self.storage_slots.lock().unwrap().clone() {
            snapshot.containers[1].slots = slots;
        }
        if let Some(capacity) = *self.inventory_capacity.lock().unwrap() {
            snapshot.containers[0].slot_count = capacity;
        }
        if let Some(capacity) = *self.storage_capacity.lock().unwrap() {
            snapshot.containers[1].slot_count = capacity;
        }
        if self.unknown_slot.load(Ordering::SeqCst) {
            let mut unknown = snapshot.containers[0].slots[0].clone();
            unknown.index = 5;
            unknown.uid = Some("uid-5".to_owned());
            if let InstanceState::Present(instance) = &mut unknown.instance {
                instance.affixes[0].value = None;
            }
            snapshot.containers[0].slots.push(unknown);
        }
        let removed = self.removed.lock().unwrap().clone();
        snapshot.containers[0]
            .slots
            .retain(|s| !removed.contains(&u64::from(s.index)));
        for container in &mut snapshot.containers {
            for slot in &mut container.slots {
                let locked = self.locked(container.kind, u64::from(slot.index));
                match &mut slot.instance {
                    InstanceState::Present(instance) => instance.locked = locked,
                    _ => slot.slot_locked = locked,
                }
            }
        }
        Ok(snapshot)
    }

    fn enum_catalog(&self) -> Result<EnumCatalog, AppError> {
        self.require()?;
        Ok(self
            .catalog_override
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(enum_catalog))
    }

    fn character_equipment(&self) -> Result<CharacterEquipment, AppError> {
        self.require()?;
        Ok(self.character.lock().unwrap().clone().unwrap_or_default())
    }

    fn item_catalog(&self) -> Result<ItemCatalog, AppError> {
        self.require()?;
        Ok(self
            .item_catalog_override
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(item_catalog))
    }

    fn wave_plan_preview(&self) -> Result<WavePlanPreview, AppError> {
        self.require()?;
        self.wave_plan
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| AppError::Game("当前后端不支持掉落计划读取".to_owned()))
    }

    fn farm_sample(&self) -> Result<FarmSample, AppError> {
        self.require()?;
        self.farm_calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.farm.lock().unwrap().clone())
    }

    fn localization_table(&self) -> Result<LocalizationTable, AppError> {
        self.require()?;
        Ok(self
            .farm_localization
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_default())
    }

    fn runtime_types(&self) -> Result<Vec<RuntimeType>, AppError> {
        self.require()?;
        let mut types: Vec<RuntimeType> = fixture_data()
            .layouts
            .types
            .iter()
            .map(|ty| RuntimeType {
                key: ty.key.clone(),
                namespace: ty.namespace.clone(),
                name: ty.name.clone(),
                fields: ty
                    .fields
                    .iter()
                    .map(|f| RuntimeField {
                        name: f.name.clone(),
                        offset: f.offset,
                        token: f.token,
                        is_static: f.is_static,
                    })
                    .collect(),
            })
            .collect();
        if self.mismatched_runtime.load(Ordering::SeqCst)
            && let Some(field) = types.first_mut().and_then(|t| t.fields.first_mut())
        {
            field.offset += 8;
        }
        Ok(types)
    }

    fn game_dir(&self) -> Option<PathBuf> {
        self.game_dir_override
            .lock()
            .unwrap()
            .clone()
            .or_else(|| Some(fixture_game_dir()))
    }

    fn local_actions(&self) -> Result<deskrawl_exec_proto::ActionsFile, String> {
        self.local_actions
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| Err("测试替身未配置 local_actions".to_owned()))
    }

    fn steam_app_id(&self) -> Option<u32> {
        Some(STEAM_APP_ID)
    }

    fn disconnect(&self) {
        self.connected.store(false, Ordering::SeqCst);
    }

    fn game_state(&self) -> Result<GameStatus, AppError> {
        self.require()?;
        if let Some(reason) = self.state_error.lock().unwrap().clone() {
            return Err(AppError::Game(reason));
        }
        Ok(GameStatus {
            game_state: Some("Playing".to_owned()),
            area: Some(
                self.area
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| "Town".to_owned()),
            ),
            portal_casting: *self.portal_casting.lock().unwrap(),
            scene_switch_busy: *self.scene_switch_busy.lock().unwrap(),
            ..GameStatus::default()
        })
    }

    fn write_blocker(&self) -> Option<String> {
        if !self.connected.load(Ordering::SeqCst) {
            return Some("尚未连接游戏".to_owned());
        }
        self.write_blocked.lock().unwrap().clone()
    }

    fn save_state(&self) -> Result<SaveState, AppError> {
        self.require()?;
        if let Some(reason) = self.write_blocked.lock().unwrap().clone() {
            return Err(AppError::Game(reason));
        }
        let online = self.online.load(Ordering::SeqCst);
        Ok(SaveState {
            character_mode: i64::from(online),
            online,
            playing: true,
            saving: self.saving.load(Ordering::SeqCst),
            dirty: Some(self.dirty.load(Ordering::SeqCst)),
        })
    }

    fn lock_slot(&self, container: ContainerKind, index: u64) -> Result<LockSlot, AppError> {
        self.require()?;
        let removed =
            container == ContainerKind::Inventory && self.removed.lock().unwrap().contains(&index);
        let uid = Self::occupied(container, index)
            .filter(|_| !removed)
            .ok_or_else(|| AppError::Game("格子为空".to_owned()))?;
        Ok(LockSlot {
            field: if uid.is_some() {
                LockField::Instance
            } else {
                LockField::Slot
            },
            locked: self.locked(container, index),
            uid_digest: uid.map(uid_digest),
            asset: Some(
                if uid.is_some() {
                    "blade_alpha"
                } else {
                    "pebble_beta"
                }
                .to_owned(),
            ),
            identity: format!("{container:?}-{index}"),
        })
    }

    fn write_lock(
        &self,
        container: ContainerKind,
        index: u64,
        intent: &LockSlot,
        value: bool,
        restore: bool,
    ) -> Result<ByteWrite, AppError> {
        self.require()?;
        let observed = self.locked(container, index);
        let mut write = ByteWrite {
            observed,
            written: Some(value),
            readback: Some(value),
            restored: None,
            outcome: ByteOutcome::Written,
            note: None,
        };
        if observed != intent.locked {
            write.written = None;
            write.readback = None;
            write.outcome = ByteOutcome::Aborted;
            return Ok(write);
        }
        self.writes.fetch_add(1, Ordering::SeqCst);
        if *self.bad_readback.lock().unwrap() == Some(index) {
            write.readback = Some(!value);
            write.restored = Some(observed);
            write.outcome = ByteOutcome::RolledBack;
            write.note = Some("读回值与写入值不一致，已写回原值".to_owned());
        } else if restore {
            write.restored = Some(observed);
            write.outcome = ByteOutcome::Restored;
        } else {
            self.locks.lock().unwrap().insert((container, index), value);
        }
        Ok(write)
    }

    fn mark_save_dirty(&self) -> Result<bool, AppError> {
        self.require()?;
        Ok(!self.dirty.swap(true, Ordering::SeqCst))
    }

    fn save_directories(&self) -> Result<Vec<PathBuf>, AppError> {
        self.require()?;
        Ok(self.save_dirs.lock().unwrap().clone())
    }

    fn storage_state(&self) -> Result<StorageState, AppError> {
        self.require()?;
        if let Some(mut state) = self.storage_state.lock().unwrap().clone() {
            let slots = self
                .storage_slots
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_default();
            for page in &mut state.pages {
                let start = page.index * state.page_size;
                let used = slots
                    .iter()
                    .filter(|slot| slot.index >= start && slot.index < start + state.page_size)
                    .count() as u32;
                page.used = used;
                page.free = if page.unlocked {
                    state.page_size.saturating_sub(used)
                } else {
                    0
                };
            }
            return Ok(state);
        }
        let slots = self
            .storage_slots
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_default();
        let capacity = self
            .storage_capacity
            .lock()
            .unwrap()
            .unwrap_or(deskrawl_game::storage::PAGE_SIZE * 8);
        let page_size = deskrawl_game::storage::PAGE_SIZE;
        let page_count = capacity / page_size;
        let pages = (0..page_count)
            .map(|index| {
                let start = index * page_size;
                let used = slots
                    .iter()
                    .filter(|slot| slot.index >= start && slot.index < start + page_size)
                    .count() as u32;
                StoragePage {
                    index,
                    unlocked: index == 0,
                    used,
                    free: if index == 0 { page_size - used } else { 0 },
                }
            })
            .collect();
        Ok(StorageState {
            capacity,
            page_size,
            page_count,
            selected_page: 0,
            pages,
            issues: Vec::new(),
        })
    }
}

#[derive(Default)]
pub struct FakeDesktop {
    pub window: AtomicBool,
    pub activations: AtomicU32,
    pub opened: Mutex<Vec<PathBuf>>,
    /// 下一次组合键捕获的结果（有窗口时）；`None` 视为超时。
    pub capture: Mutex<Option<HotkeyCapture>>,
    /// 每次 settings 变化时记录老板键。
    pub hotkeys: Mutex<Vec<Option<String>>>,
    pub steam_login_opened: AtomicU32,
    pub steam_login_closed: AtomicU32,
}

impl Desktop for FakeDesktop {
    fn open_folder(&self, path: &Path) -> Result<(), String> {
        self.opened.lock().unwrap().push(path.to_path_buf());
        Ok(())
    }

    fn activate_window(&self) -> bool {
        self.activations.fetch_add(1, Ordering::SeqCst);
        self.window.load(Ordering::SeqCst)
    }

    fn settings_changed(&self, settings: &Settings) {
        self.hotkeys
            .lock()
            .unwrap()
            .push(settings.hotkeys.toggle_window.clone());
    }

    fn capture_hotkey(&self, _timeout: Duration) -> HotkeyCapture {
        if !self.window.load(Ordering::SeqCst) {
            return HotkeyCapture::NoWindow;
        }
        self.capture
            .lock()
            .unwrap()
            .take()
            .unwrap_or(HotkeyCapture::TimedOut)
    }

    fn open_steam_login(&self) -> Result<(), String> {
        self.steam_login_opened.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn close_steam_login(&self) {
        self.steam_login_closed.fetch_add(1, Ordering::SeqCst);
    }
}

// ---- 服务 ----

/// 指向本机不可连接端口的更新器：测试中即使发出请求也不会离开本机。
pub fn unreachable_updater(update_dir: &Path) -> Updater {
    Updater::new(UpdaterConfig {
        current: Version::new(0, 1, 0),
        update_dir: update_dir.to_path_buf(),
        network: Network {
            api_base: Url::parse("https://127.0.0.1:1/").unwrap(),
            release_key: ReleaseKey::builtin().unwrap(),
            roots: TlsRoots::Only(Vec::new()),
            resolve: Vec::new(),
        },
    })
}

/// 测试替身报告的 Steam AppID。
pub const STEAM_APP_ID: u32 = 480;

/// 把 Steam 主机解析到本机不可连接端口的客户端参数：测试中即使发出请求也不会离开本机。
pub fn unreachable_steam() -> SteamConfig {
    SteamConfig {
        base: Url::parse("https://steamcommunity.com:1/").unwrap(),
        user_agent: "deskrawl_auto/0.0.0-test".to_owned(),
        roots: SteamRoots::Only(Vec::new()),
        resolve: vec![(
            "steamcommunity.com".to_owned(),
            std::net::SocketAddr::from(([127, 0, 0, 1], 1)),
        )],
        min_interval: Duration::from_millis(1),
        backoff: Duration::from_secs(60),
        language: "schinese".to_owned(),
    }
}

pub struct Harness {
    pub port: u16,
    pub token: String,
    pub app: Arc<App>,
    pub backend: Arc<FakeBackend>,
    pub desktop: Arc<FakeDesktop>,
    handle: ShutdownHandle,
    thread: Option<JoinHandle<()>>,
    pub dir: TempDir,
}

impl Harness {
    pub fn start(name: &str) -> Self {
        Self::start_with(TempDir::new(name), false)
    }

    pub fn start_with(dir: TempDir, offline: bool) -> Self {
        Self::start_full(dir, offline, unreachable_steam())
    }

    pub fn start_full(dir: TempDir, offline: bool, steam: SteamConfig) -> Self {
        Self::start_with_executor(dir, offline, steam, None)
    }

    pub fn start_with_executor(
        dir: TempDir,
        offline: bool,
        steam: SteamConfig,
        executor: Option<Arc<dyn deskrawl_app::Executor>>,
    ) -> Self {
        let data = DataDir::resolve_from(Some(&dir.path().join("data")), None).unwrap();
        let store = Store::open(data).unwrap();
        let bound = Server::bind(ServerConfig {
            port: 0,
            version: "0.0.0-test".to_owned(),
        })
        .unwrap();
        let backend = Arc::new(FakeBackend::default());
        let saves = dir.path().join("game-saves");
        std::fs::create_dir_all(&saves).unwrap();
        std::fs::write(saves.join("synthetic.sav"), b"synthetic save").unwrap();
        *backend.save_dirs.lock().unwrap() = vec![saves];
        let desktop = Arc::new(FakeDesktop::default());
        let app = App::new(AppParts {
            store,
            backend: backend.clone(),
            desktop: desktop.clone(),
            shutdown: bound.shutdown_handle(),
            offline,
            updater: unreachable_updater(&dir.path().join("data").join("runtime").join("update")),
            executable: Some(dir.path().join("install").join("deskrawl_auto.exe")),
            steam,
            executor,
        })
        .unwrap();
        let port = bound.local_port();
        let token = bound.token().to_owned();
        let handle = bound.shutdown_handle();
        let bound = bound.with_api(routes::router(app.clone()));
        let monitor_app = app.clone();
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                monitor_app.spawn_monitor();
                bound.serve().await.unwrap();
            });
        });
        Self {
            port,
            token,
            app,
            backend,
            desktop,
            handle,
            thread: Some(thread),
            dir,
        }
    }

    pub fn data_dir(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    pub fn host(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    pub fn get(&self, path: &str) -> Response {
        self.send("GET", path, None)
    }

    pub fn post(&self, path: &str, body: &Value) -> Response {
        self.send("POST", path, Some(body.to_string().as_bytes()))
    }

    pub fn send(&self, method: &str, path: &str, body: Option<&[u8]>) -> Response {
        let host = self.host();
        let token = self.token.clone();
        request(
            self.port,
            method,
            path,
            &[("Host", &host), ("X-Assistant-Token", &token)],
            body,
        )
    }

    pub fn send_without_token(&self, method: &str, path: &str) -> Response {
        let host = self.host();
        request(self.port, method, path, &[("Host", &host)], Some(b"{}"))
    }

    pub fn state(&self) -> Value {
        let response = self.get("/api/v1/state");
        assert_eq!(response.status, 200, "{}", response.text());
        response.json()
    }

    /// 等待某个操作结束，返回其记录。
    pub fn wait_operation(&self, id: &str) -> Value {
        let mut last = Value::Null;
        let ok = wait_until(Duration::from_secs(20), || {
            last = self.state()["operation"].clone();
            last["id"] == id && last["status"] != "running"
        });
        assert!(ok, "操作 {id} 未结束：{last}");
        last
    }

    pub fn connect(&self) -> Value {
        let response = self.post("/api/v1/game/connect", &serde_json::json!({}));
        assert_eq!(response.status, 202, "{}", response.text());
        let id = response.json()["operation_id"].as_str().unwrap().to_owned();
        let op = self.wait_operation(&id);
        assert_eq!(op["status"], "done", "{op}");
        assert!(wait_until(Duration::from_secs(10), || {
            self.state()["catalog"]["status"] == "ready"
        }));
        op
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.backend.gate.release();
        self.handle.trigger();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

// ---- HTTP 客户端 ----

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("响应体不是 JSON：{e}；{:?}", self.text()))
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn assert_error(&self, status: u16, code: &str) -> Value {
        assert_eq!(self.status, status, "body: {}", self.text());
        assert_eq!(
            self.header("content-type"),
            Some("application/json; charset=utf-8")
        );
        let value = self.json();
        assert_eq!(value["error"]["code"], code, "{value}");
        assert!(value["error"]["message"].is_string());
        value
    }
}

pub fn connect_stream(port: u16) -> TcpStream {
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    stream
}

pub fn request(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Response {
    let mut head = format!("{method} {path} HTTP/1.1\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("Connection: close\r\n\r\n");
    let mut raw = head.into_bytes();
    if let Some(body) = body {
        raw.extend_from_slice(body);
    }
    let mut stream = connect_stream(port);
    stream.write_all(&raw).unwrap();
    read_response(&mut stream)
}

fn read_response(stream: &mut TcpStream) -> Response {
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let header_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("响应缺少头部结束标记");
    let head = String::from_utf8(raw[..header_end].to_vec()).unwrap();
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers: Vec<(String, String)> = lines
        .map(|line| {
            let (n, v) = line.split_once(':').unwrap();
            (n.trim().to_owned(), v.trim().to_owned())
        })
        .collect();
    let mut body = raw[header_end + 4..].to_vec();
    let chunked = headers
        .iter()
        .any(|(n, v)| n.eq_ignore_ascii_case("transfer-encoding") && v.contains("chunked"));
    if chunked {
        body = dechunk(&body);
    }
    Response {
        status,
        headers,
        body,
    }
}

fn dechunk(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(pos) = data.windows(2).position(|w| w == b"\r\n") {
        let size_text = std::str::from_utf8(&data[..pos]).unwrap();
        let size = usize::from_str_radix(size_text.split(';').next().unwrap().trim(), 16).unwrap();
        if size == 0 {
            break;
        }
        let start = pos + 2;
        out.extend_from_slice(&data[start..start + size]);
        data = &data[start + size + 2..];
    }
    out
}
