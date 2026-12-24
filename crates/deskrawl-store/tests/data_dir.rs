//! `docs/store-spec.md` 第 1–2 节：数据目录来源优先级、路径校验、目录结构与单写者锁。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::ffi::OsStr;
use std::fs;
use std::path::Path;

use deskrawl_store::{APP_DIR_NAME, DataDir, DataDirSource, StoreError};
use support::TempDir;

#[test]
fn command_line_takes_priority_over_environment() {
    let tmp = TempDir::new();
    let cli = tmp.path().join("cli");
    let env = tmp.path().join("env");
    let location = DataDir::locate(Some(&cli), Some(env.as_os_str())).unwrap();
    assert_eq!(location.path, cli);
    assert_eq!(location.source, DataDirSource::CommandLine);
}

#[test]
fn environment_takes_priority_over_known_folder() {
    let tmp = TempDir::new();
    let env = tmp.path().join("env");
    let location = DataDir::locate(None, Some(env.as_os_str())).unwrap();
    assert_eq!(location.path, env);
    assert_eq!(location.source, DataDirSource::Environment);
}

#[test]
fn known_folder_is_used_last() {
    let location = DataDir::locate(None, None).unwrap();
    assert_eq!(location.source, DataDirSource::KnownFolder);
    assert!(location.path.is_absolute());
    assert_eq!(location.path.file_name(), Some(OsStr::new(APP_DIR_NAME)));
}

#[test]
fn empty_environment_is_treated_as_unset() {
    let location = DataDir::locate(None, Some(OsStr::new(""))).unwrap();
    assert_eq!(location.source, DataDirSource::KnownFolder);
}

#[test]
fn relative_command_line_is_rejected_without_fallback() {
    let tmp = TempDir::new();
    let env = tmp.path().join("env");
    for relative in ["data", "", ".\\data", "\\data", "C:data"] {
        let err =
            DataDir::resolve_from(Some(Path::new(relative)), Some(env.as_os_str())).unwrap_err();
        assert!(
            matches!(
                err,
                StoreError::InvalidDataDir {
                    origin: DataDirSource::CommandLine,
                    ..
                }
            ),
            "{relative}: {err}"
        );
    }
    assert!(!env.exists());
}

#[test]
fn relative_environment_is_rejected_without_fallback() {
    let err = DataDir::locate(None, Some(OsStr::new("relative\\dir"))).unwrap_err();
    assert!(matches!(
        err,
        StoreError::InvalidDataDir {
            origin: DataDirSource::Environment,
            ..
        }
    ));
    assert!(err.to_string().contains("必须是绝对路径"));
}

#[test]
fn resolve_creates_layout() {
    let tmp = TempDir::new();
    let root = tmp.path().join("nested").join("data");
    let dir = DataDir::resolve_from(Some(&root), None).unwrap();
    assert_eq!(dir.root(), root);
    for sub in [
        "config",
        "backups",
        "backups\\settings",
        "backups\\rules",
        "backups\\managed",
        "backups\\trust",
        "backups\\game-saves",
        "logs",
        "logs\\receipts",
        "runtime",
    ] {
        assert!(root.join(sub).is_dir(), "{sub}");
    }
    assert_eq!(dir.runtime_dir(), root.join("runtime"));
    // 只创建目录，不创建任何文件。
    assert!(!root.join(".lock").exists());
    assert!(fs::read_dir(root.join("config")).unwrap().next().is_none());

    // 已存在时再次解析不报错。
    DataDir::resolve_from(Some(&root), None).unwrap();
}

#[test]
fn second_lock_is_refused_until_released() {
    let tmp = TempDir::new();
    let dir = DataDir::resolve_from(Some(tmp.path()), None).unwrap();
    let lock = dir.lock().unwrap();
    assert_eq!(lock.path(), tmp.path().join(".lock"));
    assert!(
        fs::read_to_string(dir.lock_path()).is_err(),
        "持锁期间其他句柄无法读取锁文件"
    );

    let err = dir.lock().unwrap_err();
    assert!(matches!(err, StoreError::AlreadyLocked { .. }), "{err}");

    drop(lock);
    let again = dir.lock().unwrap();
    drop(again);
    assert_eq!(
        fs::read_to_string(dir.lock_path()).unwrap(),
        std::process::id().to_string()
    );
}
