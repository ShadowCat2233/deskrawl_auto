//! 安装与重启的端到端测试：临时目录中的“旧版本”和发布包里的“新版本”都是本测试程序的副本，
//! 末尾附加不同的标记（PE 加载器忽略文件末尾的附加数据）。重启后由新副本运行被忽略的
//! `fake_app` 测试，把自己的标记、路径与收到的参数写到可执行文件旁的标记文件。
#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use deskrawl_updater::{CheckOutcome, remove_leftovers, restart};
use support::*;

const TAIL: &[u8] = b"\nDESKRAWL-FAKE-TAIL:";
/// 可执行文件旁存在这个文件时，`fake_app` 才写出标记。
const REQUEST: &str = "restart-marker.request";
const MARKER: &str = "restart-marker.txt";

fn fake_exe(tag: &str) -> Vec<u8> {
    let mut bytes = fs::read(std::env::current_exe().unwrap()).unwrap();
    bytes.extend_from_slice(TAIL);
    bytes.extend_from_slice(tag.as_bytes());
    bytes
}

fn tail_of(path: &Path) -> String {
    let bytes = fs::read(path).unwrap();
    let start = bytes
        .windows(TAIL.len())
        .rposition(|w| w == TAIL)
        .map_or(bytes.len(), |i| i + TAIL.len());
    String::from_utf8_lossy(&bytes[start..]).into_owned()
}

/// 被重启的“新版本”运行的入口。正常测试中被忽略。
#[test]
#[ignore = "只在重启的假可执行文件中运行"]
fn fake_app() {
    let exe = std::env::current_exe().unwrap();
    if !exe.with_file_name(REQUEST).is_file() {
        return;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    fs::write(
        exe.with_file_name(MARKER),
        format!("{}|{}|{}", tail_of(&exe), exe.display(), args.join(" ")),
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn install_then_restart_runs_the_new_executable() {
    let server = TestServer::start().await;
    let key = throwaway_key();
    let published = Published::signed(zip_entries(&bundle_entries(&fake_exe("NEW-0.2.0"))), &key);
    published.publish(&server);
    let temp = TempDir::new("restart");
    let updater = server.updater(&release_key(&key), &temp.join("update"));

    let install = temp.join("app");
    fs::create_dir_all(&install).unwrap();
    let exe = install.join("deskrawl_auto.exe");
    fs::write(&exe, fake_exe("OLD-0.1.0")).unwrap();
    fs::write(install.join("README.md"), b"old readme").unwrap();

    let CheckOutcome::Available(candidate) = updater.check("owner/name", false).await.unwrap()
    else {
        panic!("应有新版本");
    };
    let prepared = updater.prepare(&candidate, false).await.unwrap();
    updater.install(&prepared, &install).unwrap();
    assert_eq!(tail_of(&exe), "NEW-0.2.0");
    assert_eq!(
        tail_of(&install.join("deskrawl_auto.exe.old-0.1.0")),
        "OLD-0.1.0"
    );

    fs::write(install.join(REQUEST), b"").unwrap();
    let marker = install.join(MARKER);
    let args: Vec<OsString> = ["--exact", "fake_app", "--ignored", "--test-threads=1"]
        .iter()
        .map(OsString::from)
        .collect();
    restart(&exe, &args).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let text = loop {
        if let Ok(text) = fs::read_to_string(&marker)
            && !text.is_empty()
        {
            break text;
        }
        assert!(Instant::now() < deadline, "重启的进程没有写出标记文件");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let mut parts = text.splitn(3, '|');
    assert_eq!(parts.next(), Some("NEW-0.2.0"), "运行的是新版本");
    assert_eq!(
        fs::canonicalize(parts.next().unwrap()).unwrap(),
        fs::canonicalize(&exe).unwrap()
    );
    assert_eq!(
        parts.next(),
        Some("--exact fake_app --ignored --test-threads=1"),
        "参数相同"
    );

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let (removed, failed) = remove_leftovers(&install);
        if failed.is_empty() {
            assert!(removed.len() <= 2);
            break;
        }
        assert!(Instant::now() < deadline, "{failed:?}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(!install.join("deskrawl_auto.exe.old-0.1.0").exists());
    assert!(!install.join("README.md.old-0.1.0").exists());
    assert_eq!(fs::read(install.join("README.md")).unwrap(), b"new readme");
    assert!(install.join(REQUEST).is_file(), "只清理更新器生成的文件");
}
