//! `actions.json` 的可选 `moves` 数组（`docs/m11b-spec.md` 第 4 节）：合法样例通过，逐项篡改被拒绝。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::actions_value;
use deskrawl_exec_proto::{
    ActionsError, ActionsFile, ArmPayload, MOVE_ARG_COUNT, MoveKey, validate_moves,
};
use serde_json::{Value, json};

fn move_entry(key: &str, class: &str, field: &str) -> Value {
    let returns = if key == "move_storage_to_storage" {
        "System.Void"
    } else {
        "System.Boolean"
    };
    json!({
        "key": key,
        "class": { "image": "Fixture.Game.dll", "namespace": "", "name": class },
        "method": { "token": 100663300, "static": false, "params": ["System.Int32", "System.Int32", "System.Int32"], "returns": returns },
        "rva": 16384,
        "code_sha256_16": "0123456789abcdef0123456789abcdef",
        "receiver": {
            "class": { "image": "Fixture.Game.dll", "namespace": "", "name": class },
            "static_field": field
        },
        "args": []
    })
}

fn moves_value() -> Value {
    json!([
        move_entry("move_inventory_to_storage", "Vault", "Shared"),
        move_entry("move_storage_to_inventory", "Vault", "Shared"),
        move_entry("move_storage_to_storage", "Vault", "Shared"),
    ])
}

fn actions_with_moves() -> Value {
    let mut v = actions_value();
    v["moves"] = moves_value();
    v
}

fn reject(f: impl FnOnce(&mut Value)) -> ActionsError {
    let mut v = actions_with_moves();
    f(&mut v);
    let file: Result<ActionsFile, _> = serde_json::from_value(v);
    match file {
        Err(e) => panic!("应能反序列化：{e}"),
        Ok(file) => file.validate().expect_err("应校验失败"),
    }
}

#[test]
fn valid_moves_round_trip_and_lookup() {
    let file: ActionsFile = serde_json::from_value(actions_with_moves()).unwrap();
    file.validate().unwrap();
    assert_eq!(MOVE_ARG_COUNT, 3);
    for key in MoveKey::ALL {
        let entry = file.move_entry(key).expect("每个搬运条目都存在");
        assert_eq!(entry.move_action(), Some(key));
        assert_eq!(MoveKey::parse(key.as_str()), Some(key));
    }
    assert_eq!(
        file.move_entry(MoveKey::StorageToStorage).unwrap().key,
        "move_storage_to_storage"
    );
    // 序列化后再解析保持一致。
    let json = file.to_json_pretty().unwrap();
    let reparsed = ActionsFile::parse(json.as_bytes()).unwrap();
    assert_eq!(reparsed, file);
    // Arm 载荷携带同样的搬运条目，编解码往返保持一致。
    let payload = ArmPayload::from_actions("fixture-0.0.1-b1", 1, 1, &file).unwrap();
    assert_eq!(payload.moves, file.moves);
    let decoded = ArmPayload::decode(&payload.encode().unwrap()).unwrap();
    assert_eq!(decoded.moves, file.moves);
}

#[test]
fn legacy_file_without_moves_is_still_valid() {
    let file: ActionsFile = serde_json::from_value(actions_value()).unwrap();
    file.validate().unwrap();
    assert!(file.moves.is_none());
    assert!(file.move_entry(MoveKey::InventoryToStorage).is_none());
    // 省略 moves 时序列化结果中不应出现 moves 字段。
    let json = file.to_json_pretty().unwrap();
    assert!(!json.contains("\"moves\""));
    let payload = ArmPayload::from_actions("fixture-0.0.1-b1", 1, 1, &file).unwrap();
    assert!(payload.moves.is_none());
}

#[test]
fn moves_count_must_be_exactly_three() {
    let mut v = actions_with_moves();
    let list = v["moves"].as_array_mut().unwrap();
    list.pop();
    let file: ActionsFile = serde_json::from_value(v).unwrap();
    assert!(matches!(file.validate(), Err(ActionsError::MoveCount(2))));
    let empty: ActionsFile = {
        let mut v = actions_with_moves();
        v["moves"] = json!([]);
        serde_json::from_value(v).unwrap()
    };
    assert!(matches!(empty.validate(), Err(ActionsError::MoveCount(0))));
}

#[test]
fn moves_reject_duplicate_and_missing_keys() {
    let duplicate = reject(|v| {
        v["moves"][1]["key"] = json!("move_inventory_to_storage");
    });
    assert!(matches!(
        duplicate,
        ActionsError::MoveDuplicateKey { entry: 1, .. }
    ));
    let missing = reject(|v| {
        v["moves"][2]["key"] = json!("move_elsewhere");
    });
    assert!(matches!(
        missing,
        ActionsError::MoveField {
            entry: 2,
            field: "key",
            ..
        }
    ));
    let absent = {
        let mut v = actions_with_moves();
        v["moves"][0]["key"] = json!("move_storage_to_inventory");
        let file: ActionsFile = serde_json::from_value(v).unwrap();
        file.validate().unwrap_err()
    };
    assert!(matches!(
        absent,
        ActionsError::MoveDuplicateKey { entry: 1, .. }
    ));
}

#[test]
fn moves_reject_bad_signature_receiver_and_fields() {
    type Mutation = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(&str, Mutation)> = vec![
        (
            "method.static",
            Box::new(|v| v["moves"][0]["method"]["static"] = json!(true)),
        ),
        (
            "method.params",
            Box::new(|v| {
                v["moves"][0]["method"]["params"] = json!(["System.Int32", "System.Int32"])
            }),
        ),
        (
            "method.params",
            Box::new(|v| {
                v["moves"][0]["method"]["params"] =
                    json!(["System.Int32", "System.Int32", "System.Int64"])
            }),
        ),
        (
            "method.returns",
            Box::new(|v| v["moves"][0]["method"]["returns"] = json!("System.Void")),
        ),
        (
            "method.returns",
            Box::new(|v| v["moves"][2]["method"]["returns"] = json!("System.Boolean")),
        ),
        ("rva", Box::new(|v| v["moves"][0]["rva"] = json!(0))),
        (
            "code_sha256_16",
            Box::new(|v| v["moves"][0]["code_sha256_16"] = json!("ABCDEF")),
        ),
        (
            "receiver",
            Box::new(|v| v["moves"][0]["receiver"] = json!(null)),
        ),
        (
            "receiver.static_field",
            Box::new(|v| v["moves"][0]["receiver"]["static_field"] = json!("")),
        ),
        ("args", Box::new(|v| v["moves"][0]["args"] = json!([1]))),
        (
            "class.name",
            Box::new(|v| v["moves"][0]["class"]["name"] = json!("")),
        ),
    ];
    for (field, mutate) in cases {
        let err = reject(mutate);
        match err {
            ActionsError::MoveField { field: f, .. } => assert_eq!(f, field),
            other => panic!("{field}：意外的错误 {other:?}"),
        }
    }
}

#[test]
fn validate_moves_accepts_entries_from_file() {
    let file: ActionsFile = serde_json::from_value(actions_with_moves()).unwrap();
    validate_moves(file.moves.as_ref().unwrap()).unwrap();
}
