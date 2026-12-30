//! 更新接口、老板键捕获与托盘/热键设置（`docs/m9-spec.md` 第 1.4、2 节）的接口测试。
//! 更新器指向本机不可连接的端口，测试不访问互联网。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::atomic::Ordering;
use std::time::Duration;

use deskrawl_app::hotkey::{Hotkey, HotkeyCapture};
use serde_json::{Value, json};
use support::{Harness, TempDir, wait_until};

fn save_settings(h: &Harness, edit: impl FnOnce(&mut Value)) -> support::Response {
    let current = h.get("/api/v1/settings").json();
    let mut settings = current["settings"].clone();
    edit(&mut settings);
    h.post(
        "/api/v1/settings",
        &json!({ "settings": settings, "expected_revision": current["revision"] }),
    )
}

#[test]
fn update_defaults_send_nothing() {
    let h = Harness::start("update-defaults");
    let update = h.get("/api/v1/update").json();
    assert_eq!(update["current"], "0.1.0");
    assert_eq!(update["repository"], "");
    assert_eq!(update["auto_check"], false);
    assert_eq!(update["last_check"], Value::Null);
    assert_eq!(update["status"], "idle");
    assert!(update.get("available").is_none());
    assert_eq!(
        h.state()["update"],
        json!({"status": "idle", "available": null})
    );

    let error = h
        .post("/api/v1/update/check", &json!({}))
        .assert_error(410, "disabled");
    assert!(
        error["detail"]
            .as_str()
            .unwrap()
            .contains("update.repository")
    );
    h.post("/api/v1/update/install", &json!({"saved": true}))
        .assert_error(409, "no_update");
    h.post("/api/v1/update/install", &json!({}))
        .assert_error(400, "invalid_request");
    h.post("/api/v1/update/install", &json!({"saved": "yes"}))
        .assert_error(400, "invalid_request");
    assert_eq!(h.get("/api/v1/update").json()["status"], "idle");
}

#[test]
fn update_is_disabled_offline() {
    let h = Harness::start_with(TempDir::new("update-offline"), true);
    let response = save_settings(&h, |s| s["update"]["repository"] = json!("owner/name"));
    assert_eq!(response.status, 200, "{}", response.text());
    let error = h
        .post("/api/v1/update/check", &json!({}))
        .assert_error(410, "disabled");
    assert!(error["detail"].as_str().unwrap().contains("离线"));
    h.post("/api/v1/update/install", &json!({"saved": true}))
        .assert_error(410, "disabled");

    let h = Harness::start("update-network-off");
    save_settings(&h, |s| {
        s["update"]["repository"] = json!("owner/name");
        s["network"]["enabled"] = json!(false);
    });
    h.post("/api/v1/update/check", &json!({}))
        .assert_error(410, "disabled");
}

#[test]
fn failed_check_is_reported_in_chinese() {
    let h = Harness::start("update-check-fails");
    let response = save_settings(&h, |s| {
        s["update"] = json!({"repository": "owner/name", "auto_check": false});
    });
    assert_eq!(response.status, 200, "{}", response.text());
    let response = h.post("/api/v1/update/check", &json!({}));
    assert_eq!(response.status, 202, "{}", response.text());
    assert_eq!(response.json()["status"], "checking");
    assert!(wait_until(Duration::from_secs(30), || {
        h.get("/api/v1/update").json()["status"] == "failed"
    }));
    let update = h.get("/api/v1/update").json();
    assert!(
        update["message"]
            .as_str()
            .unwrap()
            .starts_with("检查更新失败")
    );
    assert!(update["last_check"].is_string());
    h.post("/api/v1/update/install", &json!({"saved": true}))
        .assert_error(409, "no_update");
    let logs = h.get("/api/v1/logs?category=update").json();
    assert_eq!(logs["entries"][0]["event"], "update_check_failed");
}

#[test]
fn update_and_hotkey_settings_round_trip() {
    let h = Harness::start("update-settings");
    let defaults = h.get("/api/v1/settings").json()["settings"].clone();
    assert_eq!(
        defaults["update"],
        json!({"repository": "", "auto_check": false})
    );
    assert_eq!(defaults["hotkeys"], json!({"toggle_window": null}));
    assert_eq!(defaults["window"]["close_to_tray"], true);

    let response = save_settings(&h, |s| {
        s["update"] = json!({"repository": "owner/name", "auto_check": true});
        s["hotkeys"]["toggle_window"] = json!("alt+ctrl+d");
        s["window"]["close_to_tray"] = json!(false);
    });
    assert_eq!(response.status, 200, "{}", response.text());
    let saved = response.json()["settings"].clone();
    assert_eq!(saved["hotkeys"]["toggle_window"], "Ctrl+Alt+D");
    assert_eq!(saved["window"]["close_to_tray"], false);
    assert_eq!(
        h.desktop.hotkeys.lock().unwrap().last().cloned().flatten(),
        Some("Ctrl+Alt+D".to_owned())
    );
    let update = h.get("/api/v1/update").json();
    assert_eq!(update["repository"], "owner/name");
    assert_eq!(update["auto_check"], true);

    // 关闭窗口时保存位置不会改掉 close_to_tray。
    let mut window = h.app.settings().window;
    window.width = 1400;
    window.close_to_tray = true;
    h.app.save_window(window).unwrap();
    let settings = h.app.settings();
    assert_eq!(settings.window.width, 1400);
    assert!(!settings.window.close_to_tray);

    for bad in [
        json!({"hotkeys": {"toggle_window": "D"}}),
        json!({"hotkeys": {"toggle_window": "Shift+A"}}),
        json!({"update": {"repository": "https://github.com/owner/name"}}),
    ] {
        let response = save_settings(&h, |s| {
            for (section, value) in bad.as_object().unwrap() {
                s[section] = value.clone();
            }
        });
        let error = response.assert_error(400, "invalid_request");
        assert!(error["detail"].is_string(), "{bad}");
    }

    let response = h.post("/api/v1/settings/reset", &json!({"section": "hotkeys"}));
    assert_eq!(
        response.json()["settings"]["hotkeys"]["toggle_window"],
        Value::Null
    );
    let response = h.post("/api/v1/settings/reset", &json!({"section": "update"}));
    assert_eq!(response.json()["settings"]["update"]["repository"], "");
}

#[test]
fn hotkey_capture_depends_on_window_mode() {
    let h = Harness::start("hotkey-capture");
    h.post("/api/v1/window/hotkey-capture", &json!({}))
        .assert_error(410, "disabled");

    h.desktop.window.store(true, Ordering::SeqCst);
    *h.desktop.capture.lock().unwrap() = Some(HotkeyCapture::Pressed(
        Hotkey::parse("Ctrl+Shift+F9").unwrap(),
    ));
    let response = h.post("/api/v1/window/hotkey-capture", &json!({}));
    assert_eq!(response.json(), json!({"hotkey": "Ctrl+Shift+F9"}));

    let response = h.post("/api/v1/window/hotkey-capture", &json!({}));
    assert_eq!(
        response.json(),
        json!({"hotkey": null, "reason": "timeout"})
    );

    *h.desktop.capture.lock().unwrap() = Some(HotkeyCapture::Cancelled);
    let response = h.post("/api/v1/window/hotkey-capture", &json!({}));
    assert_eq!(
        response.json(),
        json!({"hotkey": null, "reason": "cancelled"})
    );

    *h.desktop.capture.lock().unwrap() = Some(deskrawl_app::hotkey::capture_result(
        0x44, false, false, false, false,
    ));
    let error = h
        .post("/api/v1/window/hotkey-capture", &json!({}))
        .assert_error(400, "invalid_request");
    assert!(error["detail"].as_str().unwrap().contains("修饰键"));

    *h.desktop.capture.lock().unwrap() = Some(HotkeyCapture::Busy);
    h.post("/api/v1/window/hotkey-capture", &json!({}))
        .assert_error(409, "busy");
}

#[test]
fn shell_status_is_part_of_state() {
    let h = Harness::start("shell-status");
    assert_eq!(
        h.state()["shell"],
        json!({
            "window": false, "tray": false, "tray_error": null,
            "hotkey": null, "hotkey_registered": false, "hotkey_error": null
        })
    );
    h.app.set_shell_status(deskrawl_app::ShellStatus {
        window: true,
        tray: true,
        tray_error: None,
        hotkey: Some("Ctrl+Alt+D".to_owned()),
        hotkey_registered: false,
        hotkey_error: Some("组合键已被其他程序占用".to_owned()),
    });
    let shell = h.state()["shell"].clone();
    assert_eq!(shell["tray"], true);
    assert_eq!(shell["hotkey_error"], "组合键已被其他程序占用");
}
