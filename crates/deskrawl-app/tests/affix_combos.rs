//! 词条组合 HTTP 接口集成测试（使用测试替身，全部为虚构数据）。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use deskrawl_core::{Affix, Instance, InstanceState, ItemDef, Slot};
use serde_json::{Value, json};
use support::{Harness, TempDir};

fn rev(h: &Harness) -> String {
    h.get("/api/v1/affix-combos").json()["revision"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn cond(stat: &str, v: f64) -> Value {
    json!({"stat": stat, "kind": null, "op": "gte", "value": v})
}

fn base_combo(name: &str) -> Value {
    json!({
        "name": name,
        "action": "lock",
        "main": [cond("StatMight", 10.0)],
        "sub": [cond("StatGuard", 5.0)],
        "sub_min_hits": 1,
        "pool": [cond("StatMight", 100.0)],
        "pool_min_hits": 0
    })
}

fn save(h: &Harness, group: Value, combo: Value) -> Value {
    let r = h.post(
        "/api/v1/affix-combos/save",
        &json!({"group": group, "combo": combo, "expected_revision": rev(h)}),
    );
    assert_eq!(r.status, 200, "{}", r.text());
    r.json()
}

fn equip_slot(index: u32, uid: &str, asset: &str, affixes: Vec<Affix>) -> Slot {
    Slot {
        index,
        count: 1,
        uid: Some(uid.to_owned()),
        slot_locked: false,
        item: Some(ItemDef {
            asset: Some(asset.to_owned()),
            item_type: 1,
            equip_slot: 1,
            base_rarity: 3,
            class_mask: 1,
            max_stack: 1,
        }),
        instance: InstanceState::Present(Instance {
            item_level: 20,
            rarity: 3,
            locked: false,
            affixes,
            upgrade_level: None,
            is_ancient: None,
            is_black_mist: None,
        }),
        issues: Vec::new(),
    }
}

#[test]
fn crud_revision_and_validation_roundtrip() {
    let h = Harness::start("affix-crud");
    let initial = h.get("/api/v1/affix-combos");
    assert_eq!(initial.status, 200);
    assert_eq!(initial.json()["document"]["groups"], json!([]));
    assert_eq!(h.state()["documents"]["affix_combos"], "ok");

    // 未连接时保存合法结构（valid 为 null）
    let g = json!({"equip_slot": "SlotHand", "asset": "blade_alpha"});
    let saved = save(&h, g.clone(), base_combo("第一组"));
    assert_eq!(saved["created"], true);
    let id1 = saved["combo_id"].as_str().unwrap().to_owned();
    assert!(!id1.is_empty());
    assert_eq!(
        saved["document"]["groups"][0]["combos"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let listed = h.get("/api/v1/affix-combos").json();
    assert_eq!(listed["status"][0]["valid"], Value::Null);

    // 原位更新（同 id）
    let mut edit = base_combo("改名后的组合");
    edit["id"] = json!(id1);
    edit["action"] = json!("mark");
    let saved2 = save(&h, g.clone(), edit);
    assert_eq!(saved2["created"], false);
    assert_eq!(
        saved2["document"]["groups"][0]["combos"][0]["name"],
        "改名后的组合"
    );
    assert_eq!(
        saved2["document"]["groups"][0]["combos"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // 乐观锁冲突 → 409
    let stale = rev(&h);
    let second_saved = save(&h, g.clone(), base_combo("第二条"));
    let id2 = second_saved["combo_id"].as_str().unwrap().to_owned();
    let conflict = h.post(
        "/api/v1/affix-combos/save",
        &json!({"group": g, "combo": base_combo("冲突"), "expected_revision": stale}),
    );
    conflict.assert_error(409, "conflict");

    // 跨分组移动同 id 拒绝 → 400
    let other_g = json!({"equip_slot": "SlotHand", "asset": "other_asset"});
    let mut move_id = base_combo("尝试移动");
    move_id["id"] = json!(id1);
    h.post(
        "/api/v1/affix-combos/save",
        &json!({"group": other_g, "combo": move_id, "expected_revision": rev(&h)}),
    )
    .assert_error(400, "invalid_request");

    // 不存在的 id 删除 → 404；空删除 → 400
    h.post(
        "/api/v1/affix-combos/delete",
        &json!({"ids": ["no-such"], "expected_revision": rev(&h)}),
    )
    .assert_error(404, "not_found");
    h.post(
        "/api/v1/affix-combos/delete",
        &json!({"expected_revision": rev(&h)}),
    )
    .assert_error(400, "invalid_request");

    // 批量按 ids 删除后清理空分组，写盘文件有效且操作日志落盘
    let del_ok = h.post(
        "/api/v1/affix-combos/delete",
        &json!({"ids": [id1, id2], "expected_revision": rev(&h)}),
    );
    assert_eq!(del_ok.status, 200, "{}", del_ok.text());
    assert_eq!(del_ok.json()["deleted"], 2);
    let after_del = h.get("/api/v1/affix-combos").json();
    assert_eq!(after_del["document"]["groups"], json!([]));
    assert_eq!(h.state()["documents"]["affix_combos"], "ok");
}

#[test]
fn copy_append_replace_and_implicit_snapshot_targets() {
    let h = Harness::start("affix-copy");
    // 预置两组同部位不同 asset 的装备 + 一件普通物品，便于隐式目标发现
    let a = equip_slot(
        0,
        "uid-a",
        "blade_alpha",
        vec![Affix {
            stat: 1,
            kind: 0,
            value: Some(15.0),
        }],
    );
    let b = equip_slot(
        2,
        "uid-b",
        "blade_beta",
        vec![Affix {
            stat: 1,
            kind: 0,
            value: Some(15.0),
        }],
    );
    *h.backend.inventory_slots.lock().unwrap() = Some(vec![a, b]);
    h.connect();

    let g_src = json!({"equip_slot": "SlotHand", "asset": "blade_alpha"});
    let saved = save(&h, g_src.clone(), base_combo("源组合"));
    let src_id = saved["combo_id"].as_str().unwrap().to_owned();

    // 显式目标追加到同部位其它资源名分组
    let target = json!({"equip_slot": "SlotHand", "asset": "blade_beta"});
    let cp = h.post(
        "/api/v1/affix-combos/copy",
        &json!({
            "source_ids": [src_id],
            "targets": [target],
            "mode": "append",
            "expected_revision": rev(&h)
        }),
    );
    assert_eq!(cp.status, 200, "{}", cp.text());
    assert_eq!(cp.json()["copied"], 1);
    assert_eq!(cp.json()["created_groups"], 1);
    let doc = cp.json()["document"].clone();
    assert_eq!(doc["groups"].as_array().unwrap().len(), 2);
    let copied_id = doc["groups"][1]["combos"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(copied_id, src_id);

    // 跨部位目标拒绝
    h.post(
        "/api/v1/affix-combos/copy",
        &json!({
            "source_ids": [src_id],
            "targets": [{"equip_slot": "SlotNone", "asset": null}],
            "mode": "append",
            "expected_revision": rev(&h)
        }),
    )
    .assert_error(400, "invalid_request");

    // 隐式目标（不传 targets）：快照中同部位除源 asset 外还有 blade_beta
    let implicit = h.post(
        "/api/v1/affix-combos/copy",
        &json!({
            "source_ids": [src_id],
            "mode": "append",
            "expected_revision": rev(&h)
        }),
    );
    assert_eq!(implicit.status, 200, "{}", implicit.text());
    assert_eq!(implicit.json()["copied"], 1);
    let doc2 = implicit.json()["document"].clone();
    // 目标 blade_beta 组原本有 1 个追加副本，隐式又追加 1 个 → 2 个
    let beta_group = doc2["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["asset"] == "blade_beta")
        .unwrap();
    assert_eq!(beta_group["combos"].as_array().unwrap().len(), 2);

    // Replace：清空目标组原有组合
    let rep = h.post(
        "/api/v1/affix-combos/copy",
        &json!({
            "source_group": g_src,
            "targets": [target],
            "mode": "replace",
            "expected_revision": rev(&h)
        }),
    );
    assert_eq!(rep.status, 200, "{}", rep.text());
    let doc3 = rep.json()["document"].clone();
    let beta_after = doc3["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["asset"] == "blade_beta")
        .unwrap();
    assert_eq!(beta_after["combos"].as_array().unwrap().len(), 1);
}

#[test]
fn import_export_and_corrupt_startup() {
    // 先测损坏启动不覆盖文件
    let dir = TempDir::new("affix-corrupt");
    let config_dir = dir.path().join("data").join("config");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(config_dir.join("affix-combos.json"), b"{ bad").unwrap();
    {
        let h = Harness::start_with(dir, false);
        assert_eq!(h.state()["documents"]["affix_combos"], "corrupt");
        let got = h.get("/api/v1/affix-combos").json();
        assert_eq!(got["document_status"], "corrupt");
        assert_eq!(got["document"]["groups"], json!([]));
        assert_eq!(
            std::fs::read(h.data_dir().join("config").join("affix-combos.json")).unwrap(),
            b"{ bad"
        );
        // 用户主动保存后先备份损坏文件再替换
        save(
            &h,
            json!({"equip_slot": "SlotHand"}),
            base_combo("恢复后新建"),
        );
        assert_eq!(h.state()["documents"]["affix_combos"], "ok");
    }

    let h = Harness::start("affix-import-export");
    let d1 = save(&h, json!({"equip_slot": "SlotHand"}), base_combo("本地1"));
    let local_id = d1["combo_id"].as_str().unwrap().to_owned();

    // 导入同 id 冲突 → 自动改名
    let incoming = json!({
        "schema": 1,
        "groups": [{
            "equip_slot": "SlotHand",
            "combos": [
                {"id": local_id, "name": "导入冲突", "main": [cond("StatMight", 5.0)]},
                {"id": "fresh-import-1", "name": "导入新", "action": "mark"}
            ]
        }]
    });
    let mut bad_incoming = incoming.clone();
    bad_incoming["groups"][0]["combos"][1] =
        json!({"id": "bad-item", "name": "坏", "action": "explode"});
    let err = h.post(
        "/api/v1/affix-combos/import",
        &json!({"document": bad_incoming, "mode": "append", "expected_revision": rev(&h)}),
    );
    let body = err.assert_error(400, "rule_invalid");
    assert!(
        body["errors"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["path"].as_str().unwrap().starts_with("document"))
    );

    let imp = h.post(
        "/api/v1/affix-combos/import",
        &json!({"document": incoming, "mode": "append", "expected_revision": rev(&h)}),
    );
    assert_eq!(imp.status, 200, "{}", imp.text());
    assert_eq!(imp.json()["imported"], 2);
    assert_eq!(imp.json()["renamed"].as_array().unwrap().len(), 1);
    assert_eq!(imp.json()["renamed"][0]["from"], local_id);

    // 导出附件可再次作为 replace 导入（导出无 renamed 冲突）
    let export = h.get("/api/v1/affix-combos/export");
    assert_eq!(export.status, 200);
    let cd = export.header("content-disposition").unwrap_or("");
    assert!(cd.contains("affix-combos.json"), "{cd}");
    let exported_doc: Value = serde_json::from_str(&export.text()).unwrap();
    assert_eq!(exported_doc["schema"], 1);
    assert_eq!(exported_doc["groups"].as_array().unwrap().len(), 1);

    let rep = h.post(
        "/api/v1/affix-combos/import",
        &json!({"document": exported_doc, "mode": "replace", "expected_revision": rev(&h)}),
    );
    assert_eq!(rep.status, 200, "{}", rep.text());
    assert_eq!(rep.json()["renamed"], json!([]));
}

#[test]
fn preview_matches_groups_rarities_and_draft() {
    let h = Harness::start("affix-preview");
    // 未连接预演返回 409
    h.post("/api/v1/affix-combos/preview", &json!({}))
        .assert_error(409, "not_connected");

    let a = equip_slot(
        0,
        "uid-a",
        "blade_alpha",
        vec![
            Affix {
                stat: 1,
                kind: 0,
                value: Some(15.0),
            },
            Affix {
                stat: 2,
                kind: 0,
                value: Some(8.0),
            },
        ],
    );
    let b = equip_slot(
        2,
        "uid-b",
        "blade_beta",
        vec![
            Affix {
                stat: 1,
                kind: 0,
                value: Some(15.0),
            },
            Affix {
                stat: 2,
                kind: 0,
                value: Some(2.0),
            },
        ],
    );
    *h.backend.inventory_slots.lock().unwrap() = Some(vec![a, b]);
    h.connect();

    // 部位通用组合：item A 副词条 8>=5 命中，item B 副词条 2<5 不中
    let s = save(
        &h,
        json!({"equip_slot": "SlotHand"}),
        json!({
            "name": "部位通用",
            "action": "lock",
            "main": [cond("StatMight", 10.0)],
            "sub": [cond("StatGuard", 5.0)],
            "sub_min_hits": 1,
            "pool": [],
            "pool_min_hits": 0
        }),
    );
    let combo_id = s["combo_id"].as_str().unwrap().to_owned();

    // 指定 asset 的禁用组合：全部启用预演不应包含它
    let s2 = save(
        &h,
        json!({"equip_slot": "SlotHand", "asset": "blade_beta"}),
        json!({
            "name": "指定beta禁用",
            "enabled": false,
            "action": "mark",
            "main": [cond("StatMight", 1.0)]
        }),
    );
    let disabled_id = s2["combo_id"].as_str().unwrap().to_owned();

    let p = h.post("/api/v1/affix-combos/preview", &json!({}));
    assert_eq!(p.status, 200, "{}", p.text());
    let body = p.json();
    assert_eq!(body["selected"], 1);
    let entry = &body["combos"][0];
    assert_eq!(entry["id"], combo_id);
    assert_eq!(entry["valid"], true);
    assert_eq!(entry["matched_count"], 1);
    assert_eq!(entry["items"].as_array().unwrap().len(), 1);
    let item = &entry["items"][0];
    assert_eq!(item["container"], "inventory");
    assert_eq!(item["uid"], "uid-a");
    assert_eq!(item["uid_digest"].as_str().unwrap().len(), 16);
    assert_eq!(item["verdict"], "match");
    assert_eq!(item["name"], "阿尔法之刃");

    // 显式 ids 可预演禁用组合（blade_beta 满足 main>=1）
    let p2 = h.post(
        "/api/v1/affix-combos/preview",
        &json!({"ids": [disabled_id]}),
    );
    assert_eq!(p2.json()["combos"][0]["matched_count"], 1);
    assert_eq!(p2.json()["combos"][0]["items"][0]["uid"], "uid-b");

    // 草稿预演（无 id，且不受文档保存影响）
    let pd = h.post(
        "/api/v1/affix-combos/preview",
        &json!({
            "draft": {
                "group": {"equip_slot": "SlotHand"},
                "combo": {"name": "草稿", "action": "mark", "pool": [cond("StatGuard", 7.0)], "pool_min_hits": 1}
            }
        }),
    );
    assert_eq!(pd.status, 200, "{}", pd.text());
    assert_eq!(pd.json()["combos"][0]["matched_count"], 1);
    assert_eq!(pd.json()["combos"][0]["items"][0]["uid"], "uid-a");
    assert_eq!(
        h.get("/api/v1/affix-combos").json()["document"]["groups"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // draft 与 ids 同时非空 → 400
    h.post(
        "/api/v1/affix-combos/preview",
        &json!({"ids": [combo_id], "draft": {"group": {"equip_slot": "SlotHand"}, "combo": {"name": "x"}}}),
    )
    .assert_error(400, "invalid_request");

    // 已连接时保存未知属性常量名返回 400 rule_invalid
    h.post(
        "/api/v1/affix-combos/save",
        &json!({
            "group": {"equip_slot": "SlotHand"},
            "combo": {"name": "未知属性", "main": [cond("StatDoesNotExist", 1.0)]},
            "expected_revision": rev(&h)
        }),
    )
    .assert_error(400, "rule_invalid");
}
