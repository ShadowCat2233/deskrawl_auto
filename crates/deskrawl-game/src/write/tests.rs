//! 用模拟内存覆盖写入逻辑：比较并写入、回滚、测试模式恢复、结构识别规则、前置状态读取与
//! 锁定目标定位。不使用任何游戏数据。

use super::*;
use crate::model::FieldInfo;
use crate::process::tests::FakeMemory;
use crate::snapshot::tests::{MANAGER_STATE, SAVE_BUSY, SAVE_DIRTY, SAVE_MODE, World};
use crate::snapshot::{capture, lock_target};

const BYTE: u64 = 0x10_0000;

fn memory(value: u8) -> FakeMemory {
    let mem = FakeMemory::default();
    mem.map(BYTE, vec![value; 16]);
    mem
}

fn byte(mem: &FakeMemory) -> u8 {
    read_bytes(mem, BYTE, 1).unwrap()[0]
}

#[test]
fn uid_digest_is_sha256_prefix() {
    assert_eq!(uid_digest("abc"), "ba7816bf8f01cfea");
    assert_eq!(uid_digest(""), "e3b0c44298fc1c14");
    assert_ne!(slot_identity(1, Some("a")), slot_identity(2, Some("a")));
    assert_ne!(slot_identity(1, Some("a")), slot_identity(1, None));
    assert_eq!(slot_identity(1, None).len(), 16);
}

#[test]
fn writes_and_reads_back() {
    let mem = memory(0);
    let r = compare_and_write(&mem, BYTE, false, true, false).unwrap();
    assert_eq!(r.outcome, ByteOutcome::Written);
    assert_eq!(
        (r.observed, r.written, r.readback),
        (false, Some(true), Some(true))
    );
    assert_eq!(r.restored, None);
    assert_eq!(byte(&mem), 1);
}

#[test]
fn before_value_mismatch_aborts_without_writing() {
    let mem = memory(1);
    let r = compare_and_write(&mem, BYTE, false, true, false).unwrap();
    assert_eq!(r.outcome, ByteOutcome::Aborted);
    assert_eq!(r.written, None);
    assert!(r.note.unwrap().contains("放弃"));
    assert_eq!(*mem.writes.borrow(), 0);

    let mem = memory(7);
    assert!(matches!(
        compare_and_write(&mem, BYTE, false, true, false),
        Err(GameError::WriteTarget { .. })
    ));
    assert_eq!(*mem.writes.borrow(), 0);
}

#[test]
fn readback_mismatch_rolls_back() {
    let mem = memory(0);
    mem.frozen.borrow_mut().push(BYTE);
    let r = compare_and_write(&mem, BYTE, false, true, false).unwrap();
    assert_eq!(r.outcome, ByteOutcome::RolledBack);
    assert_eq!((r.readback, r.restored), (Some(false), Some(false)));
    assert!(r.note.unwrap().contains("已写回原值"));
    assert_eq!(*mem.writes.borrow(), 2);
    assert_eq!(byte(&mem), 0);
}

#[test]
fn failed_rollback_is_reported_in_chinese() {
    let mem = memory(0);
    // 第一次写入没有生效（读回不一致），回滚写入失败。
    mem.frozen.borrow_mut().push(BYTE);
    *mem.fail_writes_after.borrow_mut() = Some(1);
    let r = compare_and_write(&mem, BYTE, false, true, false).unwrap();
    assert_eq!(r.outcome, ByteOutcome::RollbackFailed);
    assert!(r.note.unwrap().contains("请在游戏中检查并手动恢复"));
}

#[test]
fn first_write_failure_is_an_error() {
    let mem = memory(0);
    *mem.fail_writes_after.borrow_mut() = Some(0);
    assert!(matches!(
        compare_and_write(&mem, BYTE, false, true, false),
        Err(GameError::MemoryWrite { .. })
    ));
    assert_eq!(byte(&mem), 0);
}

#[test]
fn test_mode_restores_original_value() {
    let mem = memory(1);
    let r = compare_and_write(&mem, BYTE, true, false, true).unwrap();
    assert_eq!(r.outcome, ByteOutcome::Restored);
    assert_eq!(
        (r.written, r.readback, r.restored),
        (Some(false), Some(false), Some(true))
    );
    assert_eq!(*mem.writes.borrow(), 2);
    assert_eq!(byte(&mem), 1);

    let mem = memory(1);
    *mem.fail_writes_after.borrow_mut() = Some(1);
    let r = compare_and_write(&mem, BYTE, true, false, true).unwrap();
    assert_eq!(r.outcome, ByteOutcome::RestoreFailed);
    assert!(r.note.unwrap().contains("恢复原值失败"));
}

fn field(name: &str, offset: i32) -> FieldInfo {
    FieldInfo {
        name: name.to_owned(),
        type_name: String::new(),
        type_index: 0,
        token: 0,
        is_static: false,
        is_const: false,
        offset: Some(offset),
    }
}

#[test]
fn dirty_flag_follows_autosave_interval() {
    let ordered = vec![
        (field("a", 0x20), element::I4),
        (field(AUTOSAVE_INTERVAL, 0x58), element::R4),
        (field("x", 0x5C), element::BOOLEAN),
        (field("y", 0x60), element::R4),
    ];
    assert_eq!(pick_dirty(&ordered).unwrap().name, "x");
    let mut broken = ordered.clone();
    broken[3].1 = element::I4;
    assert!(pick_dirty(&broken).is_err());
    assert!(pick_dirty(&ordered[2..]).is_err());
}

fn features(test: Option<i64>, stores: &[(i64, u8)]) -> Features {
    let mut f = Features {
        first_byte_test: test,
        ..Features::default()
    };
    for (d, v) in stores {
        f.byte_stores.entry(*d).or_default().insert(Some(*v));
    }
    f
}

#[test]
fn busy_flag_is_the_test_before_marking_dirty() {
    let booleans = BTreeSet::from([0x5C, 0xCA, 0xCB]);
    let save = vec![
        features(Some(0xCA), &[(0x5C, 1)]),
        features(Some(0xCB), &[(0x10, 1)]),
        features(None, &[(0x5C, 0)]),
    ];
    assert_eq!(pick_busy(&save, &booleans, 0x5C), Ok(0xCA));
    let mut ambiguous = save.clone();
    ambiguous.push(features(Some(0xCB), &[(0x5C, 1)]));
    assert!(pick_busy(&ambiguous, &booleans, 0x5C).is_err());
    assert!(pick_busy(&save[1..], &booleans, 0x5C).is_err());
    // 多个候选时，取存档系统自己会置 1 的那个。
    let mut narrowed = ambiguous.clone();
    narrowed.push(features(None, &[(0xCA, 1), (0xCA, 0)]));
    assert_eq!(pick_busy(&narrowed, &booleans, 0x5C), Ok(0xCA));
    narrowed.push(features(None, &[(0xCB, 1)]));
    assert!(pick_busy(&narrowed, &booleans, 0x5C).is_err());

    let storage = vec![features(None, &[(0x5C, 1)])];
    assert!(dirty_verified(&save, &storage, 0x5C));
    assert!(!dirty_verified(&save, &[], 0x5C));
    assert!(!dirty_verified(&save[..2], &storage, 0x5C));
}

#[test]
fn reads_save_state_from_memory() {
    let world = World::sample();
    let rt = world.connected();
    let save = world.save_system();
    let write = world.write_runtime(true);
    let state = write.state(&world.mem, &rt, &save).unwrap();
    assert_eq!(
        state,
        SaveState {
            character_mode: 0,
            online: false,
            playing: true,
            saving: false,
            dirty: Some(false),
        }
    );
    let object = world.save_object();
    world.mem.write(object + SAVE_MODE, &1i32.to_le_bytes());
    world.mem.write(object + SAVE_BUSY, &[1]);
    world.mem.write(object + SAVE_DIRTY, &[1]);
    world
        .mem
        .write(world.manager_object + MANAGER_STATE, &0i32.to_le_bytes());
    let state = write.state(&world.mem, &rt, &save).unwrap();
    assert!(state.online && state.saving && !state.playing);
    assert_eq!(state.dirty, Some(true));
    assert_eq!(
        write.dirty_address(&world.mem, &rt, &save).unwrap(),
        Some(object + SAVE_DIRTY)
    );

    let unverified = world.write_runtime(false);
    assert_eq!(
        unverified.state(&world.mem, &rt, &save).unwrap().dirty,
        None
    );
    assert_eq!(
        unverified.dirty_address(&world.mem, &rt, &save).unwrap(),
        None
    );
}

#[test]
fn locates_instance_and_slot_lock_bytes() {
    let world = World::sample();
    let rt = world.connected();
    let blade = lock_target(&world.mem, &rt, LogicalKey::Storage, 2).unwrap();
    assert!(blade.instance && blade.locked);
    assert_eq!(
        blade.uid.as_deref(),
        Some("cbf62c92-0000-4000-8000-000000000001")
    );
    let gem = lock_target(&world.mem, &rt, LogicalKey::Storage, 4).unwrap();
    assert!(!gem.instance && !gem.locked && gem.uid.is_none());
    assert_eq!(gem.address, world.storage_slot(2) + 40);

    for (index, text) in [(0, "格子为空"), (1, "格子为空"), (5, "超出容器大小")] {
        let err = lock_target(&world.mem, &rt, LogicalKey::Storage, index).unwrap_err();
        assert!(err.to_string().contains(text), "{index}: {err}");
    }
    let err = lock_target(&world.mem, &rt, LogicalKey::Inventory, 0).unwrap_err();
    assert!(err.to_string().contains("格子为空"), "{err}");

    // 写入格子锁定后快照一致。
    let r = compare_and_write(&world.mem, gem.address, false, true, false).unwrap();
    assert_eq!(r.outcome, ByteOutcome::Written);
    let snapshot = capture(&world.mem, &rt, 1).unwrap();
    assert!(snapshot.containers.storage.slots[2].slot_locked);
    let blade_write = compare_and_write(&world.mem, blade.address, true, false, false).unwrap();
    assert_eq!(blade_write.outcome, ByteOutcome::Written);
    let snapshot = capture(&world.mem, &rt, 1).unwrap();
    assert!(
        !snapshot.containers.storage.slots[0]
            .instance
            .as_ref()
            .unwrap()
            .locked
    );
}

#[test]
fn unknown_uid_is_not_a_write_target() {
    let world = World::sample();
    let rt = world.connected();
    let other = world.string("not-in-registry");
    world
        .mem
        .write(world.storage_slot(0) + 32, &other.to_le_bytes());
    let err = lock_target(&world.mem, &rt, LogicalKey::Storage, 2).unwrap_err();
    assert!(err.to_string().contains("找不到"), "{err}");
}

#[test]
fn plain_directory_names_only() {
    for ok in ["Saves", "Backup 1"] {
        assert!(is_plain_dir_name(ok), "{ok}");
    }
    for bad in ["", ".", "..", "a\\b", "a/b", "*.sav", "C:"] {
        assert!(!is_plain_dir_name(bad), "{bad}");
    }
}

#[test]
fn signed_ints_are_sign_extended() {
    let mem = FakeMemory::default();
    mem.map(BYTE, (-2i32).to_le_bytes().to_vec());
    assert_eq!(read_int(&mem, BYTE, 4).unwrap(), -2);
    assert_eq!(read_int(&mem, BYTE, 1).unwrap(), -2);
}
