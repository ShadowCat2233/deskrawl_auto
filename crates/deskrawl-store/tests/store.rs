//! `docs/store-spec.md` 第 3–5 节：读取、原子写、备份、恢复与迁移。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::fs::{self, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use deskrawl_store::{
    DataDir, DocumentKind, DocumentValue, Loaded, MigrationError, MigrationTable, SaveOutcome,
    Store, StoreError, StoreOptions,
};
use serde_json::{Value, json};
use support::{ManualClock, TempDir, file_names};

const FILE_SHARE_READ: u32 = 0x1;

struct Fixture {
    _tmp: TempDir,
    root: PathBuf,
    clock: Arc<ManualClock>,
    store: Store,
}

fn fixture() -> Fixture {
    fixture_with(MigrationTable::builtin())
}

fn fixture_with(migrations: MigrationTable) -> Fixture {
    let tmp = TempDir::new();
    let root = tmp.path().join("data");
    let clock = Arc::new(ManualClock::at("2026-12-24T06:30:00.000Z"));
    let store = open_store(&root, &clock, migrations);
    Fixture {
        _tmp: tmp,
        root,
        clock,
        store,
    }
}

fn open_store(root: &Path, clock: &Arc<ManualClock>, migrations: MigrationTable) -> Store {
    let dir = DataDir::resolve_from(Some(root), None).unwrap();
    Store::open_with(
        dir,
        StoreOptions {
            clock: clock.clone(),
            migrations,
        },
    )
    .unwrap()
}

impl Fixture {
    fn path(&self, kind: DocumentKind) -> PathBuf {
        self.root.join(kind.relative_path())
    }

    fn backup_dir(&self, kind: DocumentKind) -> PathBuf {
        self.root.join("backups").join(kind.name())
    }

    fn save_json(&self, kind: DocumentKind, value: Value) -> SaveOutcome {
        self.clock.advance_millis(1_000);
        self.store.save(kind, &DocumentValue::Json(value)).unwrap()
    }

    fn backup_ids(&self, kind: DocumentKind) -> Vec<String> {
        self.store
            .list_backups(kind)
            .unwrap()
            .into_iter()
            .map(|b| b.id)
            .collect()
    }

    fn assert_no_temp_files(&self) {
        for dir in [
            self.root.join("config"),
            self.backup_dir(DocumentKind::Rules),
        ] {
            for name in file_names(&dir) {
                assert!(!name.contains(".tmp-"), "残留临时文件 {name}");
            }
        }
    }
}

fn loaded(store: &Store, kind: DocumentKind) -> deskrawl_store::LoadedDocument {
    match store.load(kind).unwrap() {
        Loaded::Present(doc) => doc,
        Loaded::Missing => panic!("文档不存在"),
    }
}

#[test]
fn missing_document_loads_as_missing_without_creating_file() {
    let f = fixture();
    for kind in DocumentKind::ALL {
        assert_eq!(f.store.load(kind).unwrap(), Loaded::Missing);
        assert!(!f.path(kind).exists());
    }
}

#[test]
fn first_save_writes_pretty_json_without_backup() {
    let f = fixture();
    let outcome = f.save_json(DocumentKind::Rules, json!({"schema": 1, "rules": []}));
    assert_eq!(outcome, SaveOutcome::Saved { backup: None });
    assert_eq!(
        fs::read_to_string(f.path(DocumentKind::Rules)).unwrap(),
        "{\n  \"rules\": [],\n  \"schema\": 1\n}\n"
    );
    let doc = loaded(&f.store, DocumentKind::Rules);
    assert_eq!(
        doc.value,
        DocumentValue::Json(json!({"schema": 1, "rules": []}))
    );
    assert_eq!(doc.found_schema, 1);
    assert!(!doc.migrated);
    assert!(f.backup_ids(DocumentKind::Rules).is_empty());
}

#[test]
fn identical_content_is_unchanged_and_not_backed_up() {
    let f = fixture();
    f.save_json(DocumentKind::Rules, json!({"schema": 1, "a": 1}));
    let outcome = f.save_json(DocumentKind::Rules, json!({"schema": 1, "a": 1}));
    assert_eq!(outcome, SaveOutcome::Unchanged);
    assert!(f.backup_ids(DocumentKind::Rules).is_empty());
}

#[test]
fn new_content_creates_exactly_one_backup_of_previous_bytes() {
    let f = fixture();
    f.save_json(DocumentKind::Rules, json!({"schema": 1, "a": 1}));
    let before = fs::read(f.path(DocumentKind::Rules)).unwrap();
    let outcome = f.save_json(DocumentKind::Rules, json!({"schema": 1, "a": 2}));

    let backups = f.store.list_backups(DocumentKind::Rules).unwrap();
    assert_eq!(backups.len(), 1);
    assert_eq!(
        outcome,
        SaveOutcome::Saved {
            backup: Some(backups[0].id.clone())
        }
    );
    assert!(backups[0].id.starts_with("20261224T063002Z-"));
    assert!(backups[0].id.ends_with(".json"));
    assert_eq!(backups[0].size, before.len() as u64);
    assert_eq!(
        fs::read(f.backup_dir(DocumentKind::Rules).join(&backups[0].id)).unwrap(),
        before
    );
    let usage = f.store.backup_usage(DocumentKind::Rules).unwrap();
    assert_eq!(usage.count, 1);
    assert_eq!(usage.total_bytes, before.len() as u64);
    f.assert_no_temp_files();
}

#[test]
fn failed_replace_keeps_original_and_leaves_no_temp_file() {
    let f = fixture();
    f.save_json(DocumentKind::Rules, json!({"schema": 1, "a": 1}));
    let before = fs::read(f.path(DocumentKind::Rules)).unwrap();

    // 只允许共享读取：存储层仍能读取比较和备份，但无法删除/替换目标。
    let holder = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(f.path(DocumentKind::Rules))
        .unwrap();
    f.clock.advance_millis(1_000);
    let err = f
        .store
        .save(
            DocumentKind::Rules,
            &DocumentValue::Json(json!({"schema": 1, "a": 2})),
        )
        .unwrap_err();
    drop(holder);

    assert!(matches!(err, StoreError::Io { .. }), "{err}");
    assert_eq!(fs::read(f.path(DocumentKind::Rules)).unwrap(), before);
    f.assert_no_temp_files();
    assert_eq!(file_names(&f.root.join("config")), ["rules.json"]);
}

#[test]
fn failed_backup_aborts_save_and_keeps_original() {
    let f = fixture();
    f.save_json(DocumentKind::Rules, json!({"schema": 1, "a": 1}));
    let before = fs::read(f.path(DocumentKind::Rules)).unwrap();
    let backup_dir = f.backup_dir(DocumentKind::Rules);
    fs::remove_dir(&backup_dir).unwrap();
    fs::write(&backup_dir, b"not a directory").unwrap();

    f.clock.advance_millis(1_000);
    let err = f
        .store
        .save(
            DocumentKind::Rules,
            &DocumentValue::Json(json!({"schema": 1, "a": 2})),
        )
        .unwrap_err();
    assert!(matches!(err, StoreError::Io { .. }), "{err}");
    assert_eq!(fs::read(f.path(DocumentKind::Rules)).unwrap(), before);
    assert_eq!(file_names(&f.root.join("config")), ["rules.json"]);
}

#[test]
fn corrupt_document_is_reported_and_left_untouched() {
    let f = fixture();
    f.save_json(DocumentKind::Settings, json!({"schema": 1, "v": 1}));
    f.save_json(DocumentKind::Settings, json!({"schema": 1, "v": 2}));
    f.save_json(DocumentKind::Settings, json!({"schema": 1, "v": 3}));
    let garbage = b"{\"schema\": 1, \"password\": \"hunter2\"".to_vec();
    fs::write(f.path(DocumentKind::Settings), &garbage).unwrap();

    let err = f.store.load(DocumentKind::Settings).unwrap_err();
    let StoreError::Corrupt {
        kind, ref backups, ..
    } = err
    else {
        panic!("应为 Corrupt：{err}");
    };
    assert_eq!(kind, DocumentKind::Settings);
    assert_eq!(*backups, f.backup_ids(DocumentKind::Settings));
    assert_eq!(backups.len(), 2);
    assert!(err.to_string().contains("settings.json"));
    assert!(!err.to_string().contains("hunter2"));

    assert_eq!(fs::read(f.path(DocumentKind::Settings)).unwrap(), garbage);
    assert_eq!(file_names(&f.root.join("config")), ["settings.json"]);
}

#[test]
fn corrupt_document_can_be_restored_from_backup() {
    let f = fixture();
    f.save_json(DocumentKind::Settings, json!({"schema": 1, "v": 1}));
    f.save_json(DocumentKind::Settings, json!({"schema": 1, "v": 2}));
    let good_id = f.backup_ids(DocumentKind::Settings)[0].clone();
    let garbage = b"not json".to_vec();
    fs::write(f.path(DocumentKind::Settings), &garbage).unwrap();

    f.clock.advance_millis(1_000);
    let outcome = f.store.restore(DocumentKind::Settings, &good_id).unwrap();
    let SaveOutcome::Saved {
        backup: Some(corrupt_backup),
    } = outcome
    else {
        panic!("恢复前应备份损坏文件：{outcome:?}");
    };
    assert_eq!(
        fs::read(f.backup_dir(DocumentKind::Settings).join(&corrupt_backup)).unwrap(),
        garbage
    );
    let doc = loaded(&f.store, DocumentKind::Settings);
    assert_eq!(doc.value, DocumentValue::Json(json!({"schema": 1, "v": 1})));
    assert_eq!(f.backup_ids(DocumentKind::Settings)[0], corrupt_backup);
}

#[test]
fn corrupt_backup_is_refused() {
    let f = fixture();
    f.save_json(DocumentKind::Rules, json!({"schema": 1, "v": 1}));
    let before = fs::read(f.path(DocumentKind::Rules)).unwrap();
    let id = "20261224T000000Z-deadbeef.json";
    fs::write(
        f.backup_dir(DocumentKind::Rules).join(id),
        b"{\"no_schema\": true}",
    )
    .unwrap();

    let err = f.store.restore(DocumentKind::Rules, id).unwrap_err();
    assert!(matches!(err, StoreError::CorruptBackup { .. }), "{err}");
    assert_eq!(fs::read(f.path(DocumentKind::Rules)).unwrap(), before);
    assert_eq!(f.backup_ids(DocumentKind::Rules), [id]);
}

#[test]
fn too_new_document_refuses_writes_after_load() {
    let f = fixture();
    let newer = b"{\"schema\": 2, \"future\": true}\n".to_vec();
    fs::write(f.path(DocumentKind::Managed), &newer).unwrap();

    let err = f.store.load(DocumentKind::Managed).unwrap_err();
    assert!(
        matches!(
            err,
            StoreError::TooNew {
                kind: DocumentKind::Managed,
                found: 2,
                supported: 1
            }
        ),
        "{err}"
    );

    let err = f
        .store
        .save(
            DocumentKind::Managed,
            &DocumentValue::Json(json!({"schema": 1})),
        )
        .unwrap_err();
    assert!(matches!(err, StoreError::WriteRefused { .. }), "{err}");

    // 即便文件被换回旧版本，同一实例仍拒绝写入。
    fs::write(f.path(DocumentKind::Managed), b"{\"schema\": 1}").unwrap();
    let err = f
        .store
        .save(
            DocumentKind::Managed,
            &DocumentValue::Json(json!({"schema": 1, "x": 1})),
        )
        .unwrap_err();
    assert!(matches!(err, StoreError::WriteRefused { .. }), "{err}");
    assert_eq!(
        fs::read(f.path(DocumentKind::Managed)).unwrap(),
        b"{\"schema\": 1}"
    );
    assert!(f.backup_ids(DocumentKind::Managed).is_empty());

    // 其他文档不受影响。
    f.save_json(DocumentKind::Rules, json!({"schema": 1}));
}

#[test]
fn too_new_document_is_not_overwritten_even_without_load() {
    let f = fixture();
    let newer = b"{\"schema\": 7}".to_vec();
    fs::write(f.path(DocumentKind::Managed), &newer).unwrap();
    let err = f
        .store
        .save(
            DocumentKind::Managed,
            &DocumentValue::Json(json!({"schema": 1})),
        )
        .unwrap_err();
    assert!(matches!(err, StoreError::WriteRefused { .. }), "{err}");
    assert_eq!(fs::read(f.path(DocumentKind::Managed)).unwrap(), newer);
}

#[test]
fn managed_state_saves_without_backups() {
    let f = fixture();
    for n in 0..3 {
        f.clock.advance_millis(1_000);
        let outcome = f
            .store
            .save_managed_as(&json!({"schema": 1, "round": n}))
            .unwrap();
        assert_eq!(outcome, SaveOutcome::Saved { backup: None });
    }
    assert!(f.backup_ids(DocumentKind::Managed).is_empty());
    assert_eq!(
        loaded(&f.store, DocumentKind::Managed).value,
        DocumentValue::Json(json!({"schema": 1, "round": 2}))
    );
    assert_eq!(
        f.store
            .save_managed_as(&json!({"schema": 1, "round": 2}))
            .unwrap(),
        SaveOutcome::Unchanged
    );
    assert!(matches!(
        f.store.save_managed_as(&json!({"schema": 2})),
        Err(StoreError::InvalidDocument { .. })
    ));
    let newer = b"{\"schema\": 7}".to_vec();
    fs::write(f.path(DocumentKind::Managed), &newer).unwrap();
    assert!(matches!(
        f.store.save_managed_as(&json!({"schema": 1})),
        Err(StoreError::WriteRefused { .. })
    ));
    assert_eq!(fs::read(f.path(DocumentKind::Managed)).unwrap(), newer);
}

#[test]
fn too_new_document_refuses_restore() {
    let f = fixture();
    f.save_json(DocumentKind::Rules, json!({"schema": 1, "v": 1}));
    f.save_json(DocumentKind::Rules, json!({"schema": 1, "v": 2}));
    let id = f.backup_ids(DocumentKind::Rules)[0].clone();
    fs::write(f.path(DocumentKind::Rules), b"{\"schema\": 9}").unwrap();
    assert!(matches!(
        f.store.load(DocumentKind::Rules).unwrap_err(),
        StoreError::TooNew { .. }
    ));
    let err = f.store.restore(DocumentKind::Rules, &id).unwrap_err();
    assert!(matches!(err, StoreError::WriteRefused { .. }), "{err}");
}

fn push_step(mut value: DocumentValue, tag: &str, next: u32) -> DocumentValue {
    if let DocumentValue::Json(Value::Object(map)) = &mut value {
        let steps = map
            .entry("steps")
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(list) = steps {
            list.push(Value::from(tag));
        }
    }
    value.set_schema(next);
    value
}

fn v1_to_v2(value: DocumentValue) -> Result<DocumentValue, MigrationError> {
    Ok(push_step(value, "1->2", 2))
}

fn v2_to_v3(value: DocumentValue) -> Result<DocumentValue, MigrationError> {
    Ok(push_step(value, "2->3", 3))
}

fn failing_step(_: DocumentValue) -> Result<DocumentValue, MigrationError> {
    Err(MigrationError::new("测试迁移失败"))
}

fn forgets_schema(value: DocumentValue) -> Result<DocumentValue, MigrationError> {
    Ok(value)
}

fn test_migrations() -> MigrationTable {
    MigrationTable::builtin().with_steps(DocumentKind::Rules, vec![v1_to_v2, v2_to_v3])
}

#[test]
fn migrations_run_in_order_without_writing() {
    let f = fixture_with(test_migrations());
    assert_eq!(f.store.current_schema(DocumentKind::Rules), 3);
    assert_eq!(f.store.current_schema(DocumentKind::Settings), 1);
    let original = b"{\"schema\": 1, \"name\": \"r\"}".to_vec();
    fs::write(f.path(DocumentKind::Rules), &original).unwrap();

    let doc = loaded(&f.store, DocumentKind::Rules);
    assert!(doc.migrated);
    assert_eq!(doc.found_schema, 1);
    assert_eq!(
        doc.value,
        DocumentValue::Json(json!({"schema": 3, "name": "r", "steps": ["1->2", "2->3"]}))
    );
    assert_eq!(fs::read(f.path(DocumentKind::Rules)).unwrap(), original);
    assert!(f.backup_ids(DocumentKind::Rules).is_empty());

    let from_v2 = b"{\"schema\": 2}".to_vec();
    fs::write(f.path(DocumentKind::Rules), &from_v2).unwrap();
    let doc = loaded(&f.store, DocumentKind::Rules);
    assert_eq!(doc.found_schema, 2);
    assert_eq!(
        doc.value,
        DocumentValue::Json(json!({"schema": 3, "steps": ["2->3"]}))
    );

    // 调用方决定保存迁移结果。
    f.clock.advance_millis(1_000);
    f.store.save(DocumentKind::Rules, &doc.value).unwrap();
    assert!(!loaded(&f.store, DocumentKind::Rules).migrated);
}

#[test]
fn migration_is_idempotent_for_current_version() {
    let f = fixture_with(test_migrations());
    let current = b"{\"schema\": 3, \"steps\": []}".to_vec();
    fs::write(f.path(DocumentKind::Rules), &current).unwrap();
    let doc = loaded(&f.store, DocumentKind::Rules);
    assert!(!doc.migrated);
    assert_eq!(
        doc.value,
        DocumentValue::Json(json!({"schema": 3, "steps": []}))
    );
    assert_eq!(fs::read(f.path(DocumentKind::Rules)).unwrap(), current);

    // 当前版本为 1 的内置表同样不改动内容。
    let builtin = fixture();
    fs::write(
        builtin.path(DocumentKind::Settings),
        b"{\"schema\": 1, \"k\": 2}",
    )
    .unwrap();
    let doc = loaded(&builtin.store, DocumentKind::Settings);
    assert!(!doc.migrated);
    assert_eq!(doc.value, DocumentValue::Json(json!({"schema": 1, "k": 2})));
}

#[test]
fn failing_migration_returns_error_without_writing() {
    let migrations =
        MigrationTable::builtin().with_steps(DocumentKind::Rules, vec![v1_to_v2, failing_step]);
    let f = fixture_with(migrations);
    let original = b"{\"schema\": 1}".to_vec();
    fs::write(f.path(DocumentKind::Rules), &original).unwrap();

    let err = f.store.load(DocumentKind::Rules).unwrap_err();
    assert!(
        matches!(
            err,
            StoreError::Migration {
                kind: DocumentKind::Rules,
                from: 2,
                ..
            }
        ),
        "{err}"
    );
    assert!(err.to_string().contains("测试迁移失败"));
    assert_eq!(fs::read(f.path(DocumentKind::Rules)).unwrap(), original);
    assert!(f.backup_ids(DocumentKind::Rules).is_empty());
    assert_eq!(file_names(&f.root.join("config")), ["rules.json"]);
}

#[test]
fn migration_must_set_next_schema() {
    let migrations =
        MigrationTable::builtin().with_steps(DocumentKind::Rules, vec![forgets_schema]);
    let f = fixture_with(migrations);
    fs::write(f.path(DocumentKind::Rules), b"{\"schema\": 1}").unwrap();
    let err = f.store.load(DocumentKind::Rules).unwrap_err();
    assert!(
        matches!(err, StoreError::Migration { from: 1, .. }),
        "{err}"
    );
}

#[test]
fn toml_migration_and_round_trip() {
    fn trust_v1_to_v2(value: DocumentValue) -> Result<DocumentValue, MigrationError> {
        let DocumentValue::Toml(mut table) = value else {
            return Err(MigrationError::new("应为 TOML"));
        };
        table.insert("migrated".to_owned(), toml::Value::Boolean(true));
        let mut value = DocumentValue::Toml(table);
        value.set_schema(2);
        Ok(value)
    }
    let migrations =
        MigrationTable::builtin().with_steps(DocumentKind::Trust, vec![trust_v1_to_v2]);
    let f = fixture_with(migrations);
    fs::write(
        f.path(DocumentKind::Trust),
        "schema = 1\n\n[[keys]]\nname = \"社区\"\n",
    )
    .unwrap();
    let doc = loaded(&f.store, DocumentKind::Trust);
    assert!(doc.migrated);
    let DocumentValue::Toml(table) = &doc.value else {
        panic!("应为 TOML");
    };
    assert_eq!(table["schema"], toml::Value::Integer(2));
    assert_eq!(table["migrated"], toml::Value::Boolean(true));

    f.clock.advance_millis(1_000);
    let outcome = f.store.save(DocumentKind::Trust, &doc.value).unwrap();
    let SaveOutcome::Saved { backup: Some(id) } = outcome else {
        panic!("应备份旧文件：{outcome:?}");
    };
    assert!(id.ends_with(".toml"));
    assert_eq!(loaded(&f.store, DocumentKind::Trust).value, doc.value);
}

#[test]
fn backups_are_deduplicated_against_latest() {
    let f = fixture();
    f.save_json(DocumentKind::Rules, json!({"schema": 1, "v": "a"}));
    let a_bytes = fs::read(f.path(DocumentKind::Rules)).unwrap();
    f.save_json(DocumentKind::Rules, json!({"schema": 1, "v": "b"}));
    assert_eq!(f.backup_ids(DocumentKind::Rules).len(), 1);

    // 文件被外部改回与最新备份相同的内容后再保存，不重复备份。
    fs::write(f.path(DocumentKind::Rules), &a_bytes).unwrap();
    let outcome = f.save_json(DocumentKind::Rules, json!({"schema": 1, "v": "c"}));
    assert_eq!(outcome, SaveOutcome::Saved { backup: None });
    assert_eq!(f.backup_ids(DocumentKind::Rules).len(), 1);
}

#[test]
fn restore_rejects_invalid_backup_ids() {
    let f = fixture();
    f.save_json(DocumentKind::Rules, json!({"schema": 1}));
    let absolute = f.path(DocumentKind::Rules);
    let absolute = absolute.to_str().unwrap();
    for id in [
        "..\\x",
        "..\\..\\config\\rules.json",
        absolute,
        "rules.json",
        "20261224T063000Z-0a1b2c3d.toml",
        "20261224T063000Z-0a1b2c3d.json.tmp-0011223344556677",
    ] {
        let err = f.store.restore(DocumentKind::Rules, id).unwrap_err();
        assert!(
            matches!(err, StoreError::InvalidBackupId { .. }),
            "{id}: {err}"
        );
    }
}

#[test]
fn list_backups_is_newest_first_and_ignores_foreign_files() {
    let f = fixture();
    for v in 0..5 {
        f.save_json(DocumentKind::Rules, json!({"schema": 1, "v": v}));
    }
    let dir = f.backup_dir(DocumentKind::Rules);
    fs::write(dir.join("notes.txt"), b"x").unwrap();
    fs::write(
        dir.join("20261224T063000Z-0a1b2c3d.json.tmp-0011223344556677"),
        b"x",
    )
    .unwrap();

    let backups = f.store.list_backups(DocumentKind::Rules).unwrap();
    assert_eq!(backups.len(), 4);
    for pair in backups.windows(2) {
        assert!(pair[0].created_at > pair[1].created_at);
    }
    assert_eq!(
        backups[0].created_at.to_rfc3339(),
        "2026-12-24T06:30:05.000Z"
    );
}

#[test]
fn same_second_backups_are_ordered_by_write_time() {
    let f = fixture();
    f.save_json(DocumentKind::Rules, json!({"schema": 1, "v": 0}));
    let mut created = Vec::new();
    for v in 1..4 {
        thread::sleep(std::time::Duration::from_millis(20));
        let outcome = f
            .store
            .save(
                DocumentKind::Rules,
                &DocumentValue::Json(json!({"schema": 1, "v": v})),
            )
            .unwrap();
        let SaveOutcome::Saved { backup: Some(id) } = outcome else {
            panic!("应产生备份");
        };
        created.push(id);
    }
    created.reverse();
    assert_eq!(f.backup_ids(DocumentKind::Rules), created);
}

#[test]
fn backups_are_never_deleted_automatically() {
    let f = fixture();
    for v in 0..40 {
        f.save_json(DocumentKind::Rules, json!({"schema": 1, "v": v}));
    }
    let usage = f.store.backup_usage(DocumentKind::Rules).unwrap();
    assert_eq!(usage.count, 39);
    assert_eq!(file_names(&f.backup_dir(DocumentKind::Rules)).len(), 39);
}

#[test]
fn save_validates_format_and_schema() {
    let f = fixture();
    let err = f
        .store
        .save(
            DocumentKind::Trust,
            &DocumentValue::Json(json!({"schema": 1})),
        )
        .unwrap_err();
    assert!(matches!(err, StoreError::InvalidDocument { .. }), "{err}");
    for bad in [json!({"schema": 2}), json!({"x": 1}), json!([1])] {
        let err = f
            .store
            .save(DocumentKind::Rules, &DocumentValue::Json(bad))
            .unwrap_err();
        assert!(matches!(err, StoreError::InvalidDocument { .. }), "{err}");
    }
    assert!(!f.path(DocumentKind::Rules).exists());
}

#[test]
fn typed_save_and_load() {
    #[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
    struct Settings {
        schema: u32,
        port: u16,
    }
    let f = fixture();
    let settings = Settings {
        schema: 1,
        port: 38417,
    };
    f.store.save_as(DocumentKind::Settings, &settings).unwrap();
    let back: Settings = loaded(&f.store, DocumentKind::Settings)
        .deserialize()
        .unwrap();
    assert_eq!(back, settings);
}

#[test]
fn concurrent_saves_are_serialized() {
    let f = fixture();
    let store = Arc::new(f.store);
    let handles: Vec<_> = (0..8)
        .map(|t| {
            let store = Arc::clone(&store);
            thread::spawn(move || {
                for i in 0..10 {
                    let value = json!({"schema": 1, "thread": t, "i": i});
                    store
                        .save(DocumentKind::Rules, &DocumentValue::Json(value))
                        .unwrap();
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    let doc = loaded(&store, DocumentKind::Rules);
    assert_eq!(doc.found_schema, 1);
    for name in file_names(&f.root.join("config")) {
        assert!(!name.contains(".tmp-"), "{name}");
    }
    for name in file_names(&f.root.join("backups").join("rules")) {
        assert!(!name.contains(".tmp-"), "{name}");
    }
}

#[test]
fn reopening_store_reads_saved_documents() {
    let f = fixture();
    f.save_json(
        DocumentKind::Managed,
        json!({"schema": 1, "enabled": false}),
    );
    let second = open_store(&f.root, &f.clock, MigrationTable::builtin());
    assert_eq!(
        loaded(&second, DocumentKind::Managed).value,
        DocumentValue::Json(json!({"schema": 1, "enabled": false}))
    );
}
