//! 会话文件：真实 DPAPI 往返（测试数据）与磁盘上不出现明文。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::path::PathBuf;

use deskrawl_steam::{SteamError, SteamSession};
use deskrawl_store::{DataDir, DataDirLocation, DataDirSource, SecretDocument, Store, UtcTime};

const LOGIN: &str = "76561190000001234%7C%7CeyJmYWtlIjoidGVzdCJ9.fake.signature";
const SESSION: &str = "0123456789abcdef01234567";

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u32(std::process::id());
        let path = std::env::temp_dir().join(format!("deskrawl-steam-{:x}", hasher.finish()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn store(temp: &TempDir) -> Store {
    let dir = DataDir::create(DataDirLocation {
        path: temp.0.join("data"),
        source: DataDirSource::CommandLine,
    })
    .unwrap();
    Store::open(dir).unwrap()
}

#[test]
fn session_round_trips_through_dpapi() {
    let temp = TempDir::new();
    let store = store(&temp);
    assert!(SteamSession::load(&store).unwrap().is_none());
    let session = SteamSession::new(
        LOGIN,
        SESSION,
        UtcTime::parse_rfc3339("2026-12-25T08:00:00.000Z").unwrap(),
    )
    .unwrap();
    session.save(&store).unwrap();

    let path = store
        .data_dir()
        .root()
        .join(SecretDocument::SteamSession.relative_path());
    let raw = std::fs::read(&path).unwrap();
    for plain in [
        SESSION.as_bytes(),
        b"fake.signature",
        b"76561190000001234",
        b"steamLoginSecure",
    ] {
        assert!(!raw.windows(plain.len()).any(|w| w == plain));
    }

    let loaded = SteamSession::load(&store).unwrap().unwrap();
    assert_eq!(loaded.steam_id(), session.steam_id());
    assert_eq!(loaded.created_at(), "2026-12-25T08:00:00.000Z");

    assert!(SteamSession::delete(&store).unwrap());
    assert!(!path.exists());
    assert!(!SteamSession::delete(&store).unwrap());
}

#[test]
fn corrupt_session_file_is_an_error_without_content() {
    let temp = TempDir::new();
    let store = store(&temp);
    store
        .save_secret(
            SecretDocument::SteamSession,
            br#"{"schema":1,"steam_id":"secret-id"}"#,
        )
        .unwrap();
    let err = SteamSession::load(&store).unwrap_err();
    assert!(matches!(err, SteamError::Session(_)));
    assert!(!err.to_string().contains("secret-id"));
}
