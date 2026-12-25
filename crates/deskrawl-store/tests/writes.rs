//! 游戏存档备份与写入回执（`docs/store-spec.md` 第 9–10 节）。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::fs::{self, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::Arc;

use deskrawl_store::{
    DataDir, DataDirLocation, DataDirSource, MANIFEST_FILE, Store, StoreError, StoreOptions,
    is_managed_receipt_id, is_receipt_id,
};
use serde_json::json;
use support::{ManualClock, TempDir, entry_names};

fn open(temp: &TempDir, clock: Arc<ManualClock>) -> Store {
    let dir = DataDir::create(DataDirLocation {
        path: temp.path().join("data"),
        source: DataDirSource::CommandLine,
    })
    .unwrap();
    Store::open_with(
        dir,
        StoreOptions {
            clock,
            ..StoreOptions::default()
        },
    )
    .unwrap()
}

/// 合成的存档目录：两个顶层文件与一个子目录。
fn saves(temp: &TempDir, name: &str) -> PathBuf {
    let dir = temp.path().join(name);
    fs::create_dir_all(dir.join("slot")).unwrap();
    fs::write(dir.join("a.dat"), b"abc").unwrap();
    fs::write(dir.join("b.dat"), b"").unwrap();
    fs::write(dir.join("slot").join("c.dat"), vec![7u8; 100_000]).unwrap();
    dir
}

#[test]
fn game_save_backup_copies_files_with_manifest() {
    let temp = TempDir::new();
    let clock = Arc::new(ManualClock::at("2026-12-25T08:00:00.000Z"));
    let store = open(&temp, clock);
    let first = saves(&temp, "saves-one");
    let second = saves(&temp, "saves-two");
    fs::write(second.join("extra.dat"), b"x").unwrap();

    let backup = store
        .backup_game_saves(&[first.clone(), second], &json!({"batch": "b1"}))
        .unwrap();
    assert!(backup.id.starts_with("20261225T080000Z-"));
    assert_eq!(backup.files, 7);
    assert_eq!(backup.bytes, 2 * (3 + 100_000) + 1);
    let root = store.data_dir().game_saves_backup_dir();
    assert_eq!(backup.path, root.join(&backup.id));
    assert_eq!(entry_names(&root), [backup.id.as_str()], "临时目录已改名");
    assert_eq!(
        fs::read(backup.path.join("s0").join("slot").join("c.dat")).unwrap(),
        vec![7u8; 100_000]
    );

    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(backup.path.join(MANIFEST_FILE)).unwrap()).unwrap();
    assert_eq!(manifest["schema"], 1);
    assert_eq!(manifest["id"], backup.id.as_str());
    assert_eq!(manifest["created_at"], "2026-12-25T08:00:00.000Z");
    assert_eq!(manifest["context"], json!({"batch": "b1"}));
    assert_eq!(manifest["sources"][0]["dir"], "s0");
    assert_eq!(
        manifest["sources"][0]["path"],
        first.display().to_string().as_str()
    );
    let files = manifest["files"].as_array().unwrap();
    assert_eq!(files.len(), 7);
    assert_eq!(files[0]["path"], "s0/a.dat");
    assert_eq!(files[0]["size"], 3);
    assert_eq!(
        files[0]["sha256"],
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        files[1]["sha256"],
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(files[2]["path"], "s0/slot/c.dat");
    assert!(files[0]["modified"].is_string());

    // 第二次备份得到新目录，旧备份保留。
    let again = store
        .backup_game_saves(std::slice::from_ref(&first), &json!({}))
        .unwrap();
    assert_ne!(again.id, backup.id);
    assert_eq!(entry_names(&root).len(), 2);
}

#[test]
fn game_save_backup_failure_leaves_nothing_behind() {
    let temp = TempDir::new();
    let store = open(&temp, Arc::new(ManualClock::at("2026-12-25T08:00:00.000Z")));
    let root = store.data_dir().game_saves_backup_dir();
    let dir = saves(&temp, "saves");

    // 存档文件被独占打开：复制中途失败，临时目录被删除。
    let locked = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(dir.join("slot").join("c.dat"))
        .unwrap();
    let err = store
        .backup_game_saves(std::slice::from_ref(&dir), &json!({}))
        .unwrap_err();
    assert!(matches!(err, StoreError::Io { .. }), "{err:?}");
    drop(locked);
    assert!(entry_names(&root).is_empty(), "{:?}", entry_names(&root));

    for (sources, text) in [
        (vec![], "没有可备份的存档目录"),
        (vec![temp.path().join("missing")], "存档目录不存在"),
        (vec![PathBuf::from("relative")], "绝对路径"),
    ] {
        let err = store.backup_game_saves(&sources, &json!({})).unwrap_err();
        assert!(err.to_string().contains(text), "{err}");
    }
    let empty = temp.path().join("empty");
    fs::create_dir_all(&empty).unwrap();
    let err = store.backup_game_saves(&[empty], &json!({})).unwrap_err();
    assert!(err.to_string().contains("没有任何文件"), "{err}");
    assert!(entry_names(&root).is_empty());
}

#[test]
fn receipts_round_trip_and_list_newest_first() {
    let temp = TempDir::new();
    let clock = Arc::new(ManualClock::at("2026-12-25T08:00:00.000Z"));
    let store = open(&temp, clock.clone());
    let mut ids = Vec::new();
    for n in 0..3 {
        let id = store.new_receipt_id().unwrap();
        assert!(is_receipt_id(&id), "{id}");
        store.write_receipt(&id, &json!({"n": n})).unwrap();
        ids.push(id);
        clock.advance_millis(5);
    }
    assert!(ids[0].starts_with("20261225T080000000Z-"));
    assert!(ids[1].starts_with("20261225T080000005Z-"));
    assert_eq!(store.read_receipt(&ids[1]).unwrap(), Some(json!({"n": 1})));
    store.write_receipt(&ids[1], &json!({"n": 10})).unwrap();
    assert_eq!(store.read_receipt(&ids[1]).unwrap(), Some(json!({"n": 10})));

    let all = store.list_receipts(10, None).unwrap();
    let listed: Vec<&str> = all.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(listed, [&ids[2], &ids[1], &ids[0]]);
    let page = store.list_receipts(1, Some(&ids[2])).unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].id, ids[1]);

    // 损坏的回执列出时带原因，单独读取时报错；无关文件被忽略。
    let dir = store.data_dir().receipts_dir();
    fs::write(dir.join(format!("{}.json", ids[0])), b"{oops").unwrap();
    fs::write(dir.join("notes.txt"), b"x").unwrap();
    let all = store.list_receipts(10, None).unwrap();
    assert_eq!(all.len(), 3);
    assert!(all[2].content.is_err());
    assert!(matches!(
        store.read_receipt(&ids[0]),
        Err(StoreError::CorruptReceipt { .. })
    ));
}

#[test]
fn managed_receipts_are_listed_separately() {
    let temp = TempDir::new();
    let clock = Arc::new(ManualClock::at("2026-12-25T08:00:00.000Z"));
    let store = open(&temp, clock.clone());
    let write_id = store.new_receipt_id().unwrap();
    store
        .write_receipt(&write_id, &json!({"mode": "apply"}))
        .unwrap();
    let mut managed = Vec::new();
    for n in 0..2 {
        clock.advance_millis(5);
        let id = format!("managed-{}", store.new_receipt_id().unwrap());
        assert!(is_managed_receipt_id(&id) && !is_receipt_id(&id));
        store.write_receipt(&id, &json!({"round": n})).unwrap();
        managed.push(id);
    }
    assert_eq!(
        store.read_receipt(&managed[0]).unwrap(),
        Some(json!({"round": 0}))
    );
    let writes: Vec<String> = store
        .list_receipts(10, None)
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(writes, std::slice::from_ref(&write_id));
    let listed: Vec<String> = store
        .list_managed_receipts(10, None)
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(listed, [managed[1].clone(), managed[0].clone()]);
    let page = store.list_managed_receipts(10, Some(&managed[1])).unwrap();
    assert_eq!(page.len(), 1);
    assert!(matches!(
        store.list_managed_receipts(10, Some(&write_id)),
        Err(StoreError::InvalidReceiptId)
    ));
    for bad in [
        "managed-",
        "managed-x",
        "managed-..\\x",
        "Managed-20261225T080000000Z-00000000",
    ] {
        assert!(!is_managed_receipt_id(bad), "{bad}");
        assert!(matches!(
            store.write_receipt(bad, &json!({})),
            Err(StoreError::InvalidReceiptId)
        ));
    }
}

#[test]
fn receipt_ids_are_validated() {
    let temp = TempDir::new();
    let store = open(&temp, Arc::new(ManualClock::at("2026-12-25T08:00:00.000Z")));
    for bad in [
        "..\\x",
        "C:\\x",
        "20261225T080000000Z-0000000",
        "20261225T080000000Z-0000000G",
        "20261325T080000000Z-00000000",
        "",
    ] {
        assert!(!is_receipt_id(bad), "{bad}");
        assert!(matches!(
            store.read_receipt(bad),
            Err(StoreError::InvalidReceiptId)
        ));
        assert!(matches!(
            store.write_receipt(bad, &json!({})),
            Err(StoreError::InvalidReceiptId)
        ));
    }
    assert_eq!(
        store.read_receipt("20261225T080000000Z-00000000").unwrap(),
        None
    );
    assert!(
        store
            .write_receipt("20261225T080000000Z-00000000", &json!([1]))
            .is_err()
    );
    assert!(matches!(
        store.list_receipts(0, None),
        Err(StoreError::InvalidReceiptQuery { .. })
    ));
    assert!(store.list_receipts(201, None).is_err());
    assert!(matches!(
        store.list_receipts(5, Some("bad")),
        Err(StoreError::InvalidReceiptId)
    ));
}
