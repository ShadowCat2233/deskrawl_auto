#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::Mutex;

use deskrawl_adapt::RuntimeType;
use deskrawl_core::{EnumCatalog, ItemCatalog, Snapshot};
use deskrawl_game::{ByteWrite, LockSlot};
use deskrawl_store::DataDir;

use super::*;
use crate::backend::ConnectInfo;

const INV: ContainerKind = ContainerKind::Inventory;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).unwrap();
        let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let path = std::env::temp_dir().join(format!("deskrawl-writes-{name}-{suffix}"));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone)]
struct Cell {
    locked: bool,
    uid: Option<String>,
    /// 写入时的模拟结果（默认正常写入）。
    outcome: Option<ByteOutcome>,
}

/// 模拟游戏：只有锁定字节与存档系统状态（全部为虚构数据）。
struct Mock {
    state: Mutex<SaveState>,
    cells: Mutex<BTreeMap<u64, Cell>>,
    dirs: Vec<PathBuf>,
    writes: Mutex<Vec<(u64, bool, bool)>>,
    dirty_marks: Mutex<u32>,
}

impl Mock {
    fn new(dirs: Vec<PathBuf>) -> Self {
        let mut cells = BTreeMap::new();
        cells.insert(
            0,
            Cell {
                locked: false,
                uid: Some("uid-a".to_owned()),
                outcome: None,
            },
        );
        cells.insert(
            1,
            Cell {
                locked: false,
                uid: None,
                outcome: None,
            },
        );
        cells.insert(
            2,
            Cell {
                locked: true,
                uid: Some("uid-c".to_owned()),
                outcome: None,
            },
        );
        cells.insert(
            3,
            Cell {
                locked: false,
                uid: Some("uid-d".to_owned()),
                outcome: None,
            },
        );
        Self {
            state: Mutex::new(SaveState {
                character_mode: 0,
                online: false,
                playing: true,
                saving: false,
                dirty: Some(false),
            }),
            cells: Mutex::new(cells),
            dirs,
            writes: Mutex::new(Vec::new()),
            dirty_marks: Mutex::new(0),
        }
    }

    fn locked(&self, index: u64) -> bool {
        self.cells.lock().unwrap()[&index].locked
    }
}

impl GameBackend for Mock {
    fn connect(&self, _pid: Option<u32>) -> Result<ConnectInfo, AppError> {
        Err(AppError::NotConnected)
    }
    fn snapshot(&self) -> Result<Snapshot, AppError> {
        Err(AppError::NotConnected)
    }
    fn enum_catalog(&self) -> Result<EnumCatalog, AppError> {
        Err(AppError::NotConnected)
    }
    fn item_catalog(&self) -> Result<ItemCatalog, AppError> {
        Err(AppError::NotConnected)
    }
    fn runtime_types(&self) -> Result<Vec<RuntimeType>, AppError> {
        Ok(Vec::new())
    }
    fn game_dir(&self) -> Option<PathBuf> {
        None
    }
    fn disconnect(&self) {}
    fn game_state(&self) -> Result<deskrawl_game::GameStatus, AppError> {
        Err(AppError::NotConnected)
    }
    fn write_blocker(&self) -> Option<String> {
        None
    }
    fn save_state(&self) -> Result<SaveState, AppError> {
        Ok(self.state.lock().unwrap().clone())
    }
    fn lock_slot(&self, container: ContainerKind, index: u64) -> Result<LockSlot, AppError> {
        assert_eq!(container, INV);
        let cells = self.cells.lock().unwrap();
        let cell = cells
            .get(&index)
            .ok_or_else(|| AppError::Game("格子为空".to_owned()))?;
        Ok(LockSlot {
            field: if cell.uid.is_some() {
                LockField::Instance
            } else {
                LockField::Slot
            },
            locked: cell.locked,
            uid_digest: cell.uid.as_deref().map(uid_digest),
            asset: Some(format!("asset_{index}")),
            identity: format!("id-{index}"),
        })
    }
    fn write_lock(
        &self,
        _container: ContainerKind,
        index: u64,
        intent: &LockSlot,
        value: bool,
        restore: bool,
    ) -> Result<ByteWrite, AppError> {
        self.writes.lock().unwrap().push((index, value, restore));
        let mut cells = self.cells.lock().unwrap();
        let cell = cells.get_mut(&index).unwrap();
        let observed = cell.locked;
        let mut write = ByteWrite {
            observed,
            written: Some(value),
            readback: Some(value),
            restored: None,
            outcome: ByteOutcome::Written,
            note: None,
        };
        match cell.outcome {
            Some(ByteOutcome::RolledBack) => {
                write.readback = Some(!value);
                write.restored = Some(intent.locked);
                write.outcome = ByteOutcome::RolledBack;
                write.note = Some("读回值与写入值不一致，已写回原值".to_owned());
            }
            Some(ByteOutcome::RollbackFailed) => {
                write.readback = Some(!value);
                write.outcome = ByteOutcome::RollbackFailed;
                write.note = Some("写回原值也失败".to_owned());
            }
            Some(ByteOutcome::Aborted) => {
                write.written = None;
                write.readback = None;
                write.outcome = ByteOutcome::Aborted;
                write.note = Some("写入前的值已被游戏改变，放弃这一项".to_owned());
            }
            _ if restore => {
                write.restored = Some(observed);
                write.outcome = ByteOutcome::Restored;
            }
            _ => cell.locked = value,
        }
        Ok(write)
    }
    fn mark_save_dirty(&self) -> Result<bool, AppError> {
        *self.dirty_marks.lock().unwrap() += 1;
        let mut state = self.state.lock().unwrap();
        let was = state.dirty == Some(true);
        state.dirty = Some(true);
        Ok(!was)
    }
    fn save_directories(&self) -> Result<Vec<PathBuf>, AppError> {
        Ok(self.dirs.clone())
    }
}

struct Fixture {
    dir: TempDir,
    store: Store,
    mock: Mock,
}

fn fixture(name: &str) -> Fixture {
    let dir = TempDir::new(name);
    let saves = dir.0.join("game").join("Saves");
    std::fs::create_dir_all(&saves).unwrap();
    std::fs::write(saves.join("slot.sav"), b"synthetic save").unwrap();
    let data = DataDir::resolve_from(Some(&dir.0.join("data")), None).unwrap();
    let store = Store::open(data).unwrap();
    let mock = Mock::new(vec![saves]);
    Fixture { dir, store, mock }
}

fn target(index: u64, uid: Option<&str>) -> WriteTarget {
    WriteTarget {
        container: INV,
        index,
        uid_digest: uid.map(uid_digest),
    }
}

fn run(f: &Fixture, mode: WriteMode, lock: bool, items: Vec<WriteTarget>) -> BatchReceipt {
    run_with(f, mode, lock, items, false)
}

fn run_with(
    f: &Fixture,
    mode: WriteMode,
    lock: bool,
    items: Vec<WriteTarget>,
    allow_online: bool,
) -> BatchReceipt {
    let request = WriteRequest {
        mode,
        source: WriteSource::Manual,
        target: lock,
        items,
        truncated: 0,
    };
    let game = GameInfo {
        pid: Some(1),
        game_build: None,
        adapter_id: "local".to_owned(),
        character_mode: None,
        online: None,
    };
    let mut receipt = BatchReceipt::new("r1".to_owned(), &request, game, allow_online);
    execute(&f.mock, &f.store, &request, &mut receipt);
    receipt.finish();
    receipt
}

fn outcomes(receipt: &BatchReceipt) -> Vec<ItemOutcome> {
    receipt.items.iter().map(|i| i.outcome).collect()
}

fn backups(f: &Fixture) -> usize {
    std::fs::read_dir(f.dir.0.join("data").join("backups").join("game-saves"))
        .map(Iterator::count)
        .unwrap_or(0)
}

#[test]
fn dry_run_checks_without_writing() {
    let f = fixture("dry");
    let receipt = run(
        &f,
        WriteMode::DryRun,
        true,
        vec![
            target(0, Some("uid-a")),
            target(1, None),
            target(2, Some("uid-c")),
            target(9, None),
        ],
    );
    use ItemOutcome::*;
    assert_eq!(outcomes(&receipt), [Planned, Planned, NoOp, Refused]);
    assert_eq!(receipt.outcome, BatchOutcome::Refused);
    assert!(f.mock.writes.lock().unwrap().is_empty());
    assert_eq!(backups(&f), 0);
    assert_eq!(receipt.items[0].subject.field, Some(LockField::Instance));
    assert_eq!(receipt.items[1].subject.field, Some(LockField::Slot));
    assert_eq!(receipt.persistence, Persistence::NotApplicable);
    let text = receipt.to_value().to_string();
    assert!(!text.contains("uid-a"), "回执只含 uid 摘要");
}

#[test]
fn apply_backs_up_writes_and_marks_dirty() {
    let f = fixture("apply");
    let receipt = run(&f, WriteMode::Apply, true, vec![target(0, Some("uid-a"))]);
    assert_eq!(outcomes(&receipt), [ItemOutcome::Ok]);
    assert_eq!(receipt.outcome, BatchOutcome::Ok);
    assert!(f.mock.locked(0));
    assert_eq!(*f.mock.dirty_marks.lock().unwrap(), 1);
    assert_eq!(receipt.items[0].dirty_marked, Some(true));
    assert_eq!(receipt.persistence, Persistence::Pending);
    assert_eq!(backups(&f), 1);
    let backup = receipt.backup.as_ref().unwrap();
    assert_eq!(backup.files, 1);
    assert!(receipt.applied());
    assert_eq!(receipt.summary.get("ok"), Some(&1));
}

#[test]
fn test_mode_restores_without_backup_or_dirty() {
    let f = fixture("test");
    let receipt = run(&f, WriteMode::Test, true, vec![target(1, None)]);
    assert_eq!(outcomes(&receipt), [ItemOutcome::Ok]);
    assert!(!f.mock.locked(1));
    assert_eq!(receipt.items[0].restored, Some(false));
    assert_eq!(*f.mock.writes.lock().unwrap(), vec![(1, true, true)]);
    assert_eq!(*f.mock.dirty_marks.lock().unwrap(), 0);
    assert_eq!(backups(&f), 0);
    assert_eq!(receipt.persistence, Persistence::NotApplicable);
    assert!(!receipt.applied());
}

#[test]
fn failure_skips_the_rest_of_the_batch() {
    let f = fixture("rollback");
    f.mock.cells.lock().unwrap().get_mut(&1).unwrap().outcome = Some(ByteOutcome::RolledBack);
    let receipt = run(
        &f,
        WriteMode::Apply,
        true,
        vec![
            target(0, Some("uid-a")),
            target(1, None),
            target(3, Some("uid-d")),
        ],
    );
    use ItemOutcome::*;
    assert_eq!(outcomes(&receipt), [Ok, RolledBack, Skipped]);
    assert_eq!(receipt.outcome, BatchOutcome::Failed);
    assert!(!f.mock.locked(3));
    assert_eq!(f.mock.writes.lock().unwrap().len(), 2);
    assert_eq!(backups(&f), 1, "整批只备份一次");
}

#[test]
fn rollback_failure_is_failed_with_chinese_text() {
    let f = fixture("rollback-failed");
    f.mock.cells.lock().unwrap().get_mut(&0).unwrap().outcome = Some(ByteOutcome::RollbackFailed);
    let receipt = run(&f, WriteMode::Apply, true, vec![target(0, Some("uid-a"))]);
    assert_eq!(outcomes(&receipt), [ItemOutcome::Failed]);
    assert!(receipt.items[0].error.as_deref().unwrap().contains("失败"));
    assert_eq!(*f.mock.dirty_marks.lock().unwrap(), 0);
}

#[test]
fn changed_value_before_write_is_refused() {
    let f = fixture("aborted");
    f.mock.cells.lock().unwrap().get_mut(&0).unwrap().outcome = Some(ByteOutcome::Aborted);
    let receipt = run(
        &f,
        WriteMode::Apply,
        true,
        vec![target(0, Some("uid-a")), target(1, None)],
    );
    assert_eq!(
        outcomes(&receipt),
        [ItemOutcome::Refused, ItemOutcome::Skipped]
    );
    assert_eq!(receipt.outcome, BatchOutcome::Refused);
}

#[test]
fn online_character_is_refused_unless_allowed() {
    let f = fixture("online");
    f.mock.state.lock().unwrap().online = true;
    let receipt = run(&f, WriteMode::Apply, true, vec![target(0, Some("uid-a"))]);
    assert_eq!(outcomes(&receipt), [ItemOutcome::Refused]);
    assert_eq!(receipt.items[0].preconditions[0].check, "character_mode");
    assert!(!receipt.items[0].preconditions[0].ok);
    assert!(f.mock.writes.lock().unwrap().is_empty());
    assert_eq!(backups(&f), 0, "前置条件不满足时不备份");

    let receipt = run_with(
        &f,
        WriteMode::Apply,
        true,
        vec![target(0, Some("uid-a"))],
        true,
    );
    assert_eq!(outcomes(&receipt), [ItemOutcome::Ok]);
    assert_eq!(receipt.game.online, Some(true));
}

#[test]
fn saving_or_not_playing_is_refused() {
    let f = fixture("saving");
    f.mock.state.lock().unwrap().saving = true;
    let receipt = run(&f, WriteMode::Test, true, vec![target(0, Some("uid-a"))]);
    assert_eq!(outcomes(&receipt), [ItemOutcome::Refused]);
    let mut state = f.mock.state.lock().unwrap();
    state.saving = false;
    state.playing = false;
    drop(state);
    let receipt = run(&f, WriteMode::Test, true, vec![target(0, Some("uid-a"))]);
    assert_eq!(receipt.items[0].error.as_deref(), Some("游戏不在游玩状态"));
}

#[test]
fn uid_mismatch_is_refused() {
    let f = fixture("uid");
    let receipt = run(
        &f,
        WriteMode::Apply,
        true,
        vec![target(0, Some("uid-other"))],
    );
    assert_eq!(outcomes(&receipt), [ItemOutcome::Refused]);
    assert!(f.mock.writes.lock().unwrap().is_empty());
    let receipt = run(&f, WriteMode::Apply, true, vec![target(0, None)]);
    assert_eq!(outcomes(&receipt), [ItemOutcome::Refused]);
}

#[test]
fn backup_failure_cancels_the_batch() {
    let mut f = fixture("backup");
    f.mock.dirs = vec![f.dir.0.join("missing")];
    let receipt = run(
        &f,
        WriteMode::Apply,
        true,
        vec![target(0, Some("uid-a")), target(1, None)],
    );
    assert_eq!(receipt.outcome, BatchOutcome::Cancelled);
    assert_eq!(
        outcomes(&receipt),
        [ItemOutcome::Skipped, ItemOutcome::Skipped]
    );
    assert!(receipt.error.as_deref().unwrap().contains("备份失败"));
    assert!(f.mock.writes.lock().unwrap().is_empty());
    assert!(!f.mock.locked(0));
}

#[test]
fn unverified_dirty_flag_leaves_persistence_unknown() {
    let f = fixture("dirty");
    f.mock.state.lock().unwrap().dirty = None;
    let receipt = run(&f, WriteMode::Apply, false, vec![target(2, Some("uid-c"))]);
    assert_eq!(outcomes(&receipt), [ItemOutcome::Ok]);
    assert!(!f.mock.locked(2));
    assert_eq!(*f.mock.dirty_marks.lock().unwrap(), 0);
    assert_eq!(receipt.items[0].dirty_marked, None);
    assert_eq!(receipt.persistence, Persistence::Unknown);
}

#[test]
fn parses_items_strictly() {
    let ok = parse_items(Some(&json!([
        {"container": "inventory", "index": 3, "uid_digest": null},
        {"container": "storage", "index": 3, "uid_digest": "0123456789ABCDEF"}
    ])))
    .unwrap();
    assert_eq!(ok[1].uid_digest.as_deref(), Some("0123456789abcdef"));
    for bad in [
        json!([]),
        json!({}),
        json!([{"container": "bag", "index": 0}]),
        json!([{"container": "inventory", "index": -1}]),
        json!([{"container": "inventory", "index": 0, "uid_digest": "xyz"}]),
        json!([{"container": "inventory", "index": 0}, {"container": "inventory", "index": 0}]),
    ] {
        assert!(parse_items(Some(&bad)).is_err(), "{bad}");
    }
    let many: Vec<Value> = (0..=MAX_BATCH)
        .map(|i| json!({"container": "inventory", "index": i}))
        .collect();
    assert!(parse_items(Some(&Value::Array(many))).is_err());
}

#[test]
fn uid_digests_are_added_to_snapshot_json() {
    let mut value = json!({"containers": [{"slots": [{"uid": "uid-a"}, {"uid": null}]}]});
    add_uid_digests(&mut value);
    assert_eq!(
        value["containers"][0]["slots"][0]["uid_digest"],
        uid_digest("uid-a")
    );
    assert!(
        value["containers"][0]["slots"][1]
            .get("uid_digest")
            .is_none()
    );
}
