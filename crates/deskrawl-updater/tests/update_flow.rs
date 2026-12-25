//! 更新器针对本地 HTTPS 测试服务器的端到端测试（`docs/m9-spec.md` 第 4 节 M9a）。
#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::fs;
use std::os::windows::fs::OpenOptionsExt;

use deskrawl_updater::release::sign_release;
use deskrawl_updater::{Candidate, CheckOutcome, UpdateError};
use support::*;

const REPO: &str = "owner/name";

async fn available(updater: &deskrawl_updater::Updater) -> Candidate {
    match updater.check(REPO, false).await.unwrap() {
        CheckOutcome::Available(candidate) => candidate,
        other => panic!("应有可安装的新版本：{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn normal_update_downloads_verifies_and_installs() {
    let server = TestServer::start().await;
    let key = throwaway_key();
    let published = Published::signed(zip_entries(&bundle_entries(b"new exe")), &key);
    published.publish(&server);
    let temp = TempDir::new("normal");
    let updater = server.updater(&release_key(&key), &temp.join("update"));

    let candidate = available(&updater).await;
    assert_eq!(candidate.version.to_string(), "0.2.0");
    assert_eq!(candidate.notes, "新版本说明");
    assert_eq!(
        candidate.published_at.as_deref(),
        Some("2026-12-25T00:00:00Z")
    );

    let prepared = updater.prepare(&candidate, false).await.unwrap();
    assert_eq!(prepared.dir, temp.join("update").join("0.2.0"));
    assert_eq!(
        prepared.files,
        [
            "CHANGELOG.md",
            "LICENSE-MIT",
            "README.md",
            "deskrawl-adapt.exe",
            "deskrawl_auto.exe"
        ]
    );
    for name in [ZIP_NAME, "SHA256SUMS", "SHA256SUMS.sig"] {
        assert!(prepared.dir.join(name).is_file(), "{name}");
    }

    let install = temp.join("app");
    fs::create_dir_all(&install).unwrap();
    fs::write(install.join("deskrawl_auto.exe"), b"old exe").unwrap();
    fs::write(install.join("README.md"), b"old readme").unwrap();
    fs::write(install.join("notes.txt"), b"user file").unwrap();
    let installed = updater.install(&prepared, &install).unwrap();
    assert_eq!(installed.backups.len(), 2);
    assert_eq!(
        fs::read(install.join("deskrawl_auto.exe")).unwrap(),
        b"new exe"
    );
    assert_eq!(fs::read(install.join("README.md")).unwrap(), b"new readme");
    assert_eq!(
        fs::read(install.join("deskrawl-adapt.exe")).unwrap(),
        b"new adapt"
    );
    assert_eq!(
        fs::read(install.join("deskrawl_auto.exe.old-0.1.0")).unwrap(),
        b"old exe"
    );
    assert_eq!(
        fs::read(install.join("README.md.old-0.1.0")).unwrap(),
        b"old readme"
    );
    assert_eq!(fs::read(install.join("notes.txt")).unwrap(), b"user file");

    let requests = server.requests();
    let api = &requests[0];
    assert_eq!(
        (api.host.as_str(), api.path.as_str()),
        ("api.github.com", "/repos/owner/name/releases/latest")
    );
    assert_eq!(api.header("accept"), Some("application/vnd.github+json"));
    for request in &requests {
        assert_eq!(request.header("user-agent"), Some("deskrawl_auto/0.1.0"));
        assert_eq!(request.header("cookie"), None);
        assert_eq!(request.header("referer"), None);
        assert!(
            deskrawl_updater::http::ALLOWED_HOSTS.contains(&request.host.as_str())
                || request.host == "api.github.com"
        );
    }
    assert!(
        requests
            .iter()
            .any(|r| r.host == "release-assets.githubusercontent.com")
    );

    let (removed, failed) = deskrawl_updater::remove_leftovers(&install);
    assert_eq!(removed.len(), 2);
    assert!(failed.is_empty());
    assert!(install.join("notes.txt").is_file());
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_signature_is_rejected_and_downloads_are_kept() {
    let server = TestServer::start().await;
    let key = throwaway_key();
    let mut published = Published::signed(zip_entries(&bundle_entries(b"exe")), &key);
    published.signature = sign_release(&throwaway_key(), &published.sums).into_bytes();
    published.publish(&server);
    let temp = TempDir::new("badsig");
    let updater = server.updater(&release_key(&key), &temp.join("update"));
    let candidate = available(&updater).await;
    let error = updater.prepare(&candidate, false).await.unwrap_err();
    assert!(matches!(error, UpdateError::Signature(_)), "{error}");
    assert!(error.to_string().contains("签名"), "{error}");
    let dir = temp.join("update").join("0.2.0");
    assert!(dir.join(ZIP_NAME).is_file(), "下载的文件保留");
    assert!(!dir.join("staging").exists());

    published.signature = b"not a signature\n".to_vec();
    published.publish(&server);
    let error = updater.prepare(&candidate, false).await.unwrap_err();
    assert!(matches!(error, UpdateError::Signature(_)), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_hash_is_rejected() {
    let server = TestServer::start().await;
    let key = throwaway_key();
    let mut published = Published::signed(zip_entries(&bundle_entries(b"exe")), &key);
    published.sums = format!("{}  {ZIP_NAME}\n", "0".repeat(64)).into_bytes();
    published.signature = sign_release(&key, &published.sums).into_bytes();
    published.publish(&server);
    let temp = TempDir::new("badhash");
    let updater = server.updater(&release_key(&key), &temp.join("update"));
    let candidate = available(&updater).await;
    let error = updater.prepare(&candidate, false).await.unwrap_err();
    assert!(matches!(error, UpdateError::Hash(_)), "{error}");
    assert!(!temp.join("update").join("0.2.0").join("staging").exists());

    published.sums = format!("{}  other.zip\n", "0".repeat(64)).into_bytes();
    published.signature = sign_release(&key, &published.sums).into_bytes();
    published.publish(&server);
    let error = updater.prepare(&candidate, false).await.unwrap_err();
    assert!(error.to_string().contains("没有"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_asset_makes_release_uninstallable() {
    let server = TestServer::start().await;
    let key = throwaway_key();
    let temp = TempDir::new("missing");
    let updater = server.updater(&release_key(&key), &temp.join("update"));
    for omitted in ["SHA256SUMS.sig", "SHA256SUMS", ZIP_NAME] {
        let mut published = Published::signed(zip_entries(&bundle_entries(b"exe")), &key);
        published.omit = vec![omitted];
        published.publish(&server);
        match updater.check(REPO, false).await.unwrap() {
            CheckOutcome::Unavailable { version, reason } => {
                assert_eq!(version.to_string(), "0.2.0");
                assert!(
                    reason.contains("不可安装") && reason.contains(omitted),
                    "{reason}"
                );
            }
            other => panic!("{omitted}: {other:?}"),
        }
    }
    assert!(!temp.join("update").exists(), "不可安装时不下载");
}

#[tokio::test(flavor = "multi_thread")]
async fn oversized_assets_are_rejected() {
    let server = TestServer::start().await;
    let key = throwaway_key();
    let temp = TempDir::new("oversize");
    let updater = server.updater(&release_key(&key), &temp.join("update"));
    let limit = deskrawl_updater::MAX_ASSET_BYTES;

    let mut published = Published::signed(zip_entries(&bundle_entries(b"exe")), &key);
    published.sizes.insert(ZIP_NAME, limit + 1);
    published.publish(&server);
    match updater.check(REPO, false).await.unwrap() {
        CheckOutcome::Unavailable { reason, .. } => {
            assert!(reason.contains("超过上限"), "{reason}")
        }
        other => panic!("{other:?}"),
    }

    let published = Published::signed(zip_entries(&bundle_entries(b"exe")), &key);
    published.publish(&server);
    let candidate = available(&updater).await;
    let mut reply = Reply::ok(b"PK".to_vec());
    reply.declared_length = Some(limit + 1);
    server.route(
        "release-assets.githubusercontent.com",
        &format!("/assets/{ZIP_NAME}"),
        reply,
    );
    let error = updater.prepare(&candidate, false).await.unwrap_err();
    assert!(
        matches!(error, UpdateError::TooLarge { size, limit: l, .. } if size == limit + 1 && l == limit),
        "{error}"
    );
    let dir = temp.join("update").join("0.2.0");
    assert!(!dir.join(ZIP_NAME).exists());
    assert!(!dir.join(format!("{ZIP_NAME}.part")).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn redirects_outside_the_allow_list_are_refused() {
    let server = TestServer::start().await;
    let key = throwaway_key();
    let published = Published::signed(zip_entries(&bundle_entries(b"exe")), &key);
    published.publish(&server);
    let temp = TempDir::new("redirect");
    let updater = server.updater(&release_key(&key), &temp.join("update"));
    let candidate = available(&updater).await;
    let download = "/o/r/releases/download/v0.2.0/SHA256SUMS";

    server.route(
        "github.com",
        download,
        Reply::redirect(&server.url("evil.example", "/x")),
    );
    server.route("evil.example", "/x", Reply::ok(b"evil".to_vec()));
    let error = updater.prepare(&candidate, false).await.unwrap_err();
    assert!(matches!(error, UpdateError::Network { .. }), "{error}");
    assert!(error.to_string().contains("evil.example"), "{error}");
    assert!(
        server.requests().iter().all(|r| r.host != "evil.example"),
        "不得请求被拒绝的主机"
    );

    server.route(
        "github.com",
        download,
        Reply::redirect(&format!("http://github.com:{}/plain", server.port())),
    );
    let error = updater.prepare(&candidate, false).await.unwrap_err();
    assert!(error.to_string().contains("HTTPS"), "{error}");

    server.route(
        "github.com",
        download,
        Reply::redirect(&server.url("github.com", download)),
    );
    let error = updater.prepare(&candidate, false).await.unwrap_err();
    assert!(error.to_string().contains("5 次"), "{error}");
    let hops = server
        .requests()
        .iter()
        .filter(|r| r.path == download)
        .count();
    assert!(
        hops <= 2 + 6 + 1,
        "最多跟随 5 次重定向（实际请求 {hops} 次）"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn zip_traversal_and_unlisted_files_are_rejected() {
    let server = TestServer::start().await;
    let key = throwaway_key();
    let temp = TempDir::new("traversal");
    let updater = server.updater(&release_key(&key), &temp.join("update"));
    let cases: Vec<Vec<(String, Vec<u8>)>> = vec![
        vec![
            (format!("{BUNDLE}/deskrawl_auto.exe"), b"exe".to_vec()),
            (format!("{BUNDLE}/../../escaped.txt"), b"evil".to_vec()),
        ],
        vec![
            (format!("{BUNDLE}/deskrawl_auto.exe"), b"exe".to_vec()),
            ("/abs/escaped.txt".to_owned(), b"evil".to_vec()),
        ],
        vec![
            (format!("{BUNDLE}/deskrawl_auto.exe"), b"exe".to_vec()),
            (format!("{BUNDLE}/evil.dll"), b"evil".to_vec()),
        ],
        vec![
            (format!("{BUNDLE}/deskrawl_auto.exe"), b"exe".to_vec()),
            (format!("{BUNDLE}/DESKRAWL_AUTO.EXE"), b"dup".to_vec()),
        ],
        vec![(format!("{BUNDLE}/README.md"), b"no exe".to_vec())],
    ];
    for entries in cases {
        let published = Published::signed(zip_entries(&entries), &key);
        published.publish(&server);
        let candidate = available(&updater).await;
        let error = updater.prepare(&candidate, false).await.unwrap_err();
        assert!(
            matches!(error, UpdateError::Archive(_)),
            "{entries:?}: {error}"
        );
        let dir = temp.join("update").join("0.2.0");
        assert!(!dir.join("staging").exists());
        assert!(
            !temp.join("escaped.txt").exists() && !temp.join("update").join("escaped.txt").exists()
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_install_restores_original_files() {
    let server = TestServer::start().await;
    let key = throwaway_key();
    let published = Published::signed(zip_entries(&bundle_entries(b"new exe")), &key);
    published.publish(&server);
    let temp = TempDir::new("rollback");
    let updater = server.updater(&release_key(&key), &temp.join("update"));
    let candidate = available(&updater).await;
    let prepared = updater.prepare(&candidate, false).await.unwrap();

    let install = temp.join("app");
    fs::create_dir_all(&install).unwrap();
    let originals = [
        ("CHANGELOG.md", b"old changelog".as_slice()),
        ("LICENSE-MIT", b"old mit"),
        ("README.md", b"old readme"),
        ("deskrawl_auto.exe", b"old exe"),
    ];
    for (name, bytes) in originals {
        fs::write(install.join(name), bytes).unwrap();
    }
    // 不共享删除权限地打开 README.md，使它无法改名；排在它之前的文件已被替换，需要恢复。
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(install.join("README.md"))
        .unwrap();
    let error = updater.install(&prepared, &install).unwrap_err();
    drop(lock);
    let text = error.to_string();
    assert!(matches!(error, UpdateError::Install(_)), "{text}");
    assert!(
        text.contains("README.md") && text.contains("已恢复原有文件"),
        "{text}"
    );
    for (name, bytes) in originals {
        assert_eq!(fs::read(install.join(name)).unwrap(), bytes, "{name}");
    }
    let mut names: Vec<String> = fs::read_dir(&install)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "CHANGELOG.md",
            "LICENSE-MIT",
            "README.md",
            "deskrawl_auto.exe"
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn offline_and_unconfigured_send_nothing() {
    let server = TestServer::start().await;
    let key = throwaway_key();
    let published = Published::signed(zip_entries(&bundle_entries(b"exe")), &key);
    published.publish(&server);
    let temp = TempDir::new("offline");
    let updater = server.updater(&release_key(&key), &temp.join("update"));

    assert!(matches!(
        updater.check(REPO, true).await,
        Err(UpdateError::Offline)
    ));
    assert!(matches!(
        updater.check("", false).await,
        Err(UpdateError::NotConfigured)
    ));
    assert!(matches!(
        updater.check("not a repo", false).await,
        Err(UpdateError::InvalidRepository(_))
    ));
    assert_eq!(server.connections(), 0, "离线或未设置仓库时不得发出请求");

    let candidate = available(&updater).await;
    let connections = server.connections();
    assert!(matches!(
        updater.prepare(&candidate, true).await,
        Err(UpdateError::Offline)
    ));
    assert_eq!(server.connections(), connections);
    assert!(!temp.join("update").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn repository_without_releases_is_up_to_date() {
    let server = TestServer::start().await;
    let key = throwaway_key();
    let temp = TempDir::new("norelease");
    let updater = server.updater(&release_key(&key), &temp.join("update"));
    assert_eq!(
        updater.check(REPO, false).await.unwrap(),
        CheckOutcome::UpToDate { latest: None }
    );
    server.route(
        "api.github.com",
        "/repos/owner/name/releases/latest",
        Reply::status(500),
    );
    assert!(matches!(
        updater.check(REPO, false).await,
        Err(UpdateError::Network { .. })
    ));
}
