//! DPAPI 加密文档（`docs/store-spec.md` 第 11 节）。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::fs;

use deskrawl_store::{DataDir, DataDirLocation, DataDirSource, SecretDocument, Store, StoreError};
use support::{TempDir, entry_names};

const KIND: SecretDocument = SecretDocument::SteamSession;
const PLAIN: &[u8] = br#"{"schema":1,"note":"test-only data"}"#;

fn open(temp: &TempDir) -> Store {
    let dir = DataDir::create(DataDirLocation {
        path: temp.path().join("data"),
        source: DataDirSource::CommandLine,
    })
    .unwrap();
    Store::open(dir).unwrap()
}

#[test]
fn secret_round_trips_encrypted_without_backup() {
    let temp = TempDir::new();
    let store = open(&temp);
    assert!(store.load_secret(KIND).unwrap().is_none());

    store.save_secret(KIND, PLAIN).unwrap();
    let path = store.data_dir().root().join(KIND.relative_path());
    let raw = fs::read(&path).unwrap();
    assert!(!raw.windows(PLAIN.len()).any(|w| w == PLAIN));
    assert!(!raw.windows(9).any(|w| w == b"test-only"));
    assert_eq!(store.load_secret(KIND).unwrap().unwrap().as_slice(), PLAIN);

    store.save_secret(KIND, b"{}").unwrap();
    assert_eq!(store.load_secret(KIND).unwrap().unwrap().as_slice(), b"{}");
    // 不产生备份或残留的临时文件。
    let config = store.data_dir().root().join("config");
    assert_eq!(entry_names(&config), ["steam-session.bin"]);
    let backups = store.data_dir().root().join("backups");
    assert!(!entry_names(&backups).iter().any(|n| n.contains("steam")));

    assert!(store.delete_secret(KIND).unwrap());
    assert!(!path.exists());
    assert!(!store.delete_secret(KIND).unwrap());
    assert!(store.load_secret(KIND).unwrap().is_none());
}

#[test]
fn undecryptable_secret_is_reported_without_content() {
    let temp = TempDir::new();
    let store = open(&temp);
    let path = store.data_dir().root().join(KIND.relative_path());
    fs::write(&path, b"plain secret-value").unwrap();
    let err = store.load_secret(KIND).unwrap_err();
    assert!(matches!(err, StoreError::Secret { kind: KIND, .. }));
    assert!(!err.to_string().contains("secret-value"));
    // 读取失败不改动文件。
    assert_eq!(fs::read(&path).unwrap(), b"plain secret-value");
}

#[test]
fn steam_webview_dir_can_be_cleared() {
    let temp = TempDir::new();
    let store = open(&temp);
    let dir = store.data_dir().steam_webview_dir();
    assert_eq!(
        dir,
        store
            .data_dir()
            .root()
            .join("runtime")
            .join("steam-webview")
    );
    assert!(!store.clear_steam_webview().unwrap());
    fs::create_dir_all(dir.join("EBWebView").join("Default")).unwrap();
    fs::write(dir.join("EBWebView").join("Default").join("Cookies"), b"x").unwrap();
    assert!(store.clear_steam_webview().unwrap());
    assert!(!dir.exists());
    assert!(store.data_dir().runtime_dir().is_dir());
}
