//! `actions.json` 与 `Arm` 载荷：合法样例通过，逐字段篡改全部被拒绝且错误带字段名。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{ADAPTER_ID, actions, actions_json, actions_value, arm_payload};
use deskrawl_exec_proto::{
    ActionKey, ActionsError, ActionsFile, ArmPayload, ProtoError, validate_adapter_id,
};
use serde_json::{Value, json};

const SALVAGE: usize = 0;
const SELL: usize = 1;
const DEPOSIT: usize = 2;

/// 修改夹具后解析，返回错误。
fn reject(f: impl FnOnce(&mut Value)) -> ActionsError {
    let mut v = actions_value();
    f(&mut v);
    let bytes = serde_json::to_vec(&v).unwrap();
    match ActionsFile::parse(&bytes) {
        Ok(file) => panic!("篡改后的文件不应通过：{file:?}"),
        Err(e) => e,
    }
}

fn entry(v: &mut Value, i: usize) -> &mut Value {
    &mut v["executor"][i]
}

fn assert_field(err: &ActionsError, entry: usize, field: &str) {
    match err {
        ActionsError::Field {
            entry: e, field: f, ..
        } => {
            assert_eq!((*e, *f), (entry, field), "{err}");
            assert!(err.to_string().contains(field), "错误文本应含字段名：{err}");
        }
        other => panic!("应为字段错误 {field}：{other:?}"),
    }
}

#[test]
fn valid_fixture_parses() {
    let file = actions();
    assert_eq!(file.schema, 1);
    assert_eq!(file.executor.len(), 3);
    for key in ActionKey::ALL {
        assert!(file.entry(key).is_some());
    }
    let salvage = file.entry(ActionKey::SalvageAllByRarity).unwrap();
    assert!(salvage.method.is_static);
    assert_eq!(salvage.args, vec![0, 1, 2, 3]);
}

#[test]
fn pretty_json_round_trips() {
    let file = actions();
    let text = file.to_json_pretty().unwrap();
    assert!(text.contains("\"static\": true"));
    assert_eq!(ActionsFile::parse(text.as_bytes()).unwrap(), file);
}

#[test]
fn entry_order_is_free() {
    let mut v = actions_value();
    v["executor"].as_array_mut().unwrap().reverse();
    let file = ActionsFile::parse(&serde_json::to_vec(&v).unwrap()).unwrap();
    assert_eq!(file.executor[0].key, "storage_deposit_all");
}

#[test]
fn schema_must_be_one() {
    let err = reject(|v| v["schema"] = json!(2));
    assert_eq!(err, ActionsError::Schema(2));
    assert_eq!(err.field(), "schema");
}

#[test]
fn missing_entry_is_rejected() {
    let err = reject(|v| {
        v["executor"].as_array_mut().unwrap().remove(SELL);
    });
    assert_eq!(err, ActionsError::EntryCount(2));
    assert_eq!(err.field(), "executor");
}

#[test]
fn extra_entry_is_rejected() {
    let err = reject(|v| {
        let copy = v["executor"][DEPOSIT].clone();
        v["executor"].as_array_mut().unwrap().push(copy);
    });
    assert_eq!(err, ActionsError::EntryCount(4));
}

#[test]
fn duplicate_key_is_rejected() {
    let err = reject(|v| {
        let copy = v["executor"][SELL].clone();
        v["executor"][DEPOSIT] = copy;
    });
    assert_eq!(
        err,
        ActionsError::DuplicateKey {
            entry: DEPOSIT,
            key: "merchant_sell_all".to_owned()
        }
    );
    assert_eq!(err.field(), "key");
}

#[test]
fn unknown_key_is_rejected() {
    let err = reject(|v| entry(v, SELL)["key"] = json!("merchant_buy_all"));
    assert_field(&err, SELL, "key");
}

#[test]
fn salvage_must_be_static_without_receiver() {
    let err = reject(|v| entry(v, SALVAGE)["method"]["static"] = json!(false));
    assert_field(&err, SALVAGE, "method.static");
    let err = reject(|v| {
        entry(v, SALVAGE)["receiver"] = json!({
            "class": { "image": "Fixture.Game.dll", "namespace": "", "name": "X" },
            "static_field": "Y"
        })
    });
    assert_field(&err, SALVAGE, "receiver");
}

#[test]
fn sell_and_deposit_must_be_instance_methods() {
    let err = reject(|v| entry(v, SELL)["method"]["static"] = json!(true));
    assert_field(&err, SELL, "method.static");
    let err = reject(|v| entry(v, DEPOSIT)["method"]["static"] = json!(true));
    assert_field(&err, DEPOSIT, "method.static");
}

#[test]
fn salvage_params_must_be_exactly_one() {
    let err = reject(|v| entry(v, SALVAGE)["method"]["params"] = json!([]));
    assert_field(&err, SALVAGE, "method.params");
    let err =
        reject(|v| entry(v, SALVAGE)["method"]["params"] = json!(["Fixture.Tier", "System.Int32"]));
    assert_field(&err, SALVAGE, "method.params");
    let err = reject(|v| entry(v, SALVAGE)["method"]["params"] = json!([""]));
    assert_field(&err, SALVAGE, "method.params");
}

#[test]
fn sell_and_deposit_must_have_no_params() {
    let err = reject(|v| entry(v, SELL)["method"]["params"] = json!(["System.Int32"]));
    assert_field(&err, SELL, "method.params");
    let err = reject(|v| entry(v, DEPOSIT)["method"]["params"] = json!(["System.Int32"]));
    assert_field(&err, DEPOSIT, "method.params");
}

#[test]
fn return_types_are_checked() {
    let err = reject(|v| entry(v, SALVAGE)["method"]["returns"] = json!("System.Int64"));
    assert_field(&err, SALVAGE, "method.returns");
    let err = reject(|v| entry(v, SELL)["method"]["returns"] = json!("System.Int32"));
    assert_field(&err, SELL, "method.returns");
    let err = reject(|v| entry(v, DEPOSIT)["method"]["returns"] = json!(""));
    assert_field(&err, DEPOSIT, "method.returns");
    let err = reject(|v| entry(v, DEPOSIT)["method"]["returns"] = json!("Fixture.Pair"));
    assert_field(&err, DEPOSIT, "method.returns");
    let err = reject(|v| {
        entry(v, DEPOSIT)["method"]["returns"] =
            json!("System.ValueTuple<System.Int32, System.Int32>")
    });
    assert_field(&err, DEPOSIT, "method.returns");
}

#[test]
fn salvage_args_count_is_checked() {
    let err = reject(|v| entry(v, SALVAGE)["args"] = json!([0, 1, 2]));
    assert_field(&err, SALVAGE, "args");
    let err = reject(|v| entry(v, SALVAGE)["args"] = json!([0, 1, 2, 3, 3]));
    assert_field(&err, SALVAGE, "args");
}

#[test]
fn salvage_args_out_of_range_is_rejected() {
    let err = reject(|v| entry(v, SALVAGE)["args"] = json!([0, 1, 2, 4]));
    assert_field(&err, SALVAGE, "args");
    // 负数与超出 u32 的值在反序列化阶段就被拒绝。
    let err = reject(|v| entry(v, SALVAGE)["args"] = json!([0, 1, 2, -1]));
    assert!(matches!(err, ActionsError::Json(_)));
}

#[test]
fn salvage_args_duplicates_are_rejected() {
    let err = reject(|v| entry(v, SALVAGE)["args"] = json!([0, 1, 1, 3]));
    assert_field(&err, SALVAGE, "args");
}

#[test]
fn sell_and_deposit_args_must_be_empty() {
    let err = reject(|v| entry(v, SELL)["args"] = json!([0]));
    assert_field(&err, SELL, "args");
    let err = reject(|v| entry(v, DEPOSIT)["args"] = json!([1]));
    assert_field(&err, DEPOSIT, "args");
}

#[test]
fn sell_and_deposit_require_receiver() {
    let err = reject(|v| entry(v, SELL)["receiver"] = Value::Null);
    assert_field(&err, SELL, "receiver");
    let err = reject(|v| entry(v, DEPOSIT)["receiver"] = Value::Null);
    assert_field(&err, DEPOSIT, "receiver");
    let err = reject(|v| entry(v, DEPOSIT)["receiver"]["static_field"] = json!(""));
    assert_field(&err, DEPOSIT, "receiver.static_field");
    let err = reject(|v| entry(v, SELL)["receiver"]["class"]["name"] = json!(""));
    assert_field(&err, SELL, "receiver.class.name");
}

#[test]
fn code_digest_format_is_checked() {
    for bad in [
        "00112233445566778899AABBCCDDEEFF",
        "00112233445566778899aabbccddeef",
        "00112233445566778899aabbccddeeff0",
        "00112233445566778899aabbccddeefg",
        "",
    ] {
        let err = reject(|v| entry(v, SELL)["code_sha256_16"] = json!(bad));
        assert_field(&err, SELL, "code_sha256_16");
    }
}

#[test]
fn rva_and_token_must_be_nonzero() {
    let err = reject(|v| entry(v, DEPOSIT)["rva"] = json!(0));
    assert_field(&err, DEPOSIT, "rva");
    let err = reject(|v| entry(v, SALVAGE)["method"]["token"] = json!(0));
    assert_field(&err, SALVAGE, "method.token");
}

#[test]
fn class_image_and_name_must_be_nonempty() {
    let err = reject(|v| entry(v, SALVAGE)["class"]["image"] = json!(""));
    assert_field(&err, SALVAGE, "class.image");
    let err = reject(|v| entry(v, SELL)["class"]["name"] = json!(""));
    assert_field(&err, SELL, "class.name");
}

#[test]
fn overlong_strings_are_rejected() {
    let long = "a".repeat(257);
    let ok = "a".repeat(256);
    let err = reject(|v| entry(v, SALVAGE)["class"]["namespace"] = json!(long));
    assert_field(&err, SALVAGE, "class.namespace");
    let err = reject(|v| entry(v, SELL)["receiver"]["static_field"] = json!(long));
    assert_field(&err, SELL, "receiver.static_field");
    let err = reject(|v| entry(v, SALVAGE)["method"]["params"] = json!([long]));
    assert_field(&err, SALVAGE, "method.params");
    // 恰好 256 字节仍然合法。
    let mut v = actions_value();
    entry(&mut v, SALVAGE)["class"]["namespace"] = json!(ok);
    assert!(ActionsFile::parse(&serde_json::to_vec(&v).unwrap()).is_ok());
}

#[test]
fn nul_characters_are_rejected() {
    let err = reject(|v| entry(v, DEPOSIT)["class"]["name"] = json!("Va\u{0}ult"));
    assert_field(&err, DEPOSIT, "class.name");
}

#[test]
fn unknown_fields_are_rejected_at_every_level() {
    for (path, err) in [
        ("top", reject(|v| v["extra"] = json!(1))),
        ("entry", reject(|v| entry(v, SELL)["note"] = json!("x"))),
        (
            "method",
            reject(|v| entry(v, SELL)["method"]["virtual"] = json!(true)),
        ),
        (
            "class",
            reject(|v| entry(v, SELL)["class"]["assembly"] = json!("x")),
        ),
        (
            "receiver",
            reject(|v| entry(v, SELL)["receiver"]["field"] = json!("x")),
        ),
    ] {
        match &err {
            ActionsError::Json(msg) => assert!(msg.contains("unknown field"), "{path}: {msg}"),
            other => panic!("{path}: 应为 JSON 错误：{other:?}"),
        }
    }
}

#[test]
fn missing_fields_are_rejected_with_field_name() {
    let err = reject(|v| {
        entry(v, SELL).as_object_mut().unwrap().remove("rva");
    });
    match err {
        ActionsError::Json(msg) => assert!(msg.contains("rva"), "{msg}"),
        other => panic!("应为 JSON 错误：{other:?}"),
    }
}

#[test]
fn duplicate_json_keys_are_rejected() {
    let text = actions_json().replacen("\"rva\": 4096,", "\"rva\": 4096, \"rva\": 4097,", 1);
    assert!(matches!(
        ActionsFile::parse(text.as_bytes()),
        Err(ActionsError::Json(_))
    ));
}

#[test]
fn non_json_input_is_rejected() {
    for bad in [
        &b""[..],
        b"null",
        b"[]",
        b"{",
        b"\xFF\xFE",
        b"{\"schema\":1}",
    ] {
        assert!(ActionsFile::parse(bad).is_err());
    }
}

#[test]
fn arm_payload_round_trips() {
    let payload = arm_payload();
    assert_eq!(payload.adapter_id, ADAPTER_ID);
    let json = payload.encode().unwrap();
    assert!(json.len() <= deskrawl_exec_proto::layout::PAYLOAD_MAX_JSON);
    assert_eq!(ArmPayload::decode(&json).unwrap(), payload);
}

#[test]
fn arm_payload_requires_valid_actions() {
    let mut file = actions();
    file.executor[SALVAGE].args = vec![0, 1, 2];
    match ArmPayload::from_actions(ADAPTER_ID, 1, 0, &file) {
        Err(ProtoError::Actions(ActionsError::Field { field, .. })) => assert_eq!(field, "args"),
        other => panic!("应拒绝：{other:?}"),
    }
    file = actions();
    file.schema = 9;
    assert!(matches!(
        ArmPayload::from_actions(ADAPTER_ID, 1, 0, &file),
        Err(ProtoError::Actions(ActionsError::Schema(9)))
    ));
}

#[test]
fn arm_payload_checks_adapter_id_and_size() {
    for bad in ["", "-abc", "Upper", "a b", &"a".repeat(81)] {
        assert!(matches!(
            ArmPayload::from_actions(bad, 1, 0, &actions()),
            Err(ProtoError::InvalidAdapterId(_))
        ));
    }
    assert!(validate_adapter_id(&"a".repeat(80)).is_ok());
    assert_eq!(
        ArmPayload::from_actions(ADAPTER_ID, 0, 0, &actions()),
        Err(ProtoError::InvalidAssemblySize)
    );
}

fn reads(v: &mut Value) -> &mut Value {
    &mut v["reads"]["save_busy"]
}

fn assert_reads_field(err: &ActionsError, field: &str) {
    match err {
        ActionsError::Reads { field: f, .. } => {
            assert_eq!(*f, field, "{err}");
            assert!(err.to_string().contains(field), "错误文本应含字段名：{err}");
            assert_eq!(err.field(), field);
        }
        other => panic!("应为 reads 字段错误 {field}：{other:?}"),
    }
}

#[test]
fn reads_are_parsed_and_round_trip() {
    let file = actions();
    let r = &file.reads.as_ref().unwrap().save_busy;
    assert_eq!(r.class.name, "Archivist");
    assert_eq!(r.static_field, "Instance");
    assert_eq!(r.field_offset, 49);
    let text = file.to_json_pretty().unwrap();
    assert!(text.contains("\"field_offset\": 49"));
    assert_eq!(ActionsFile::parse(text.as_bytes()).unwrap(), file);
}

#[test]
fn missing_reads_is_still_valid_and_not_serialized() {
    let mut v = actions_value();
    v.as_object_mut().unwrap().remove("reads");
    let file = ActionsFile::parse(&serde_json::to_vec(&v).unwrap()).unwrap();
    assert!(file.reads.is_none());
    let text = file.to_json_pretty().unwrap();
    assert!(!text.contains("reads"), "缺失的 reads 不应被写成 null");
}

#[test]
fn reads_field_offset_bounds() {
    let err = reject(|v| reads(v)["field_offset"] = json!(0));
    assert_reads_field(&err, "reads.save_busy.field_offset");
    let err = reject(|v| reads(v)["field_offset"] = json!(65_536));
    assert_reads_field(&err, "reads.save_busy.field_offset");
    let err = reject(|v| reads(v)["field_offset"] = json!(-8));
    assert!(matches!(err, ActionsError::Json(_)));
    let mut v = actions_value();
    reads(&mut v)["field_offset"] = json!(65_535);
    assert!(ActionsFile::parse(&serde_json::to_vec(&v).unwrap()).is_ok());
}

#[test]
fn reads_strings_are_checked() {
    let err = reject(|v| reads(v)["class"]["image"] = json!(""));
    assert_reads_field(&err, "reads.save_busy.class.image");
    let err = reject(|v| reads(v)["class"]["name"] = json!(""));
    assert_reads_field(&err, "reads.save_busy.class.name");
    let err = reject(|v| reads(v)["static_field"] = json!(""));
    assert_reads_field(&err, "reads.save_busy.static_field");
    let err = reject(|v| reads(v)["class"]["namespace"] = json!("a".repeat(257)));
    assert_reads_field(&err, "reads.save_busy.class.namespace");
    let err = reject(|v| reads(v)["static_field"] = json!("In\u{0}stance"));
    assert_reads_field(&err, "reads.save_busy.static_field");
    // 命名空间可以为空。
    let mut v = actions_value();
    reads(&mut v)["class"]["namespace"] = json!("");
    assert!(ActionsFile::parse(&serde_json::to_vec(&v).unwrap()).is_ok());
}

#[test]
fn reads_unknown_and_missing_fields_are_rejected() {
    for (path, err) in [
        ("reads", reject(|v| v["reads"]["inventory"] = json!({}))),
        ("save_busy", reject(|v| reads(v)["width"] = json!(1))),
        ("class", reject(|v| reads(v)["class"]["token"] = json!(1))),
        ("missing save_busy", reject(|v| v["reads"] = json!({}))),
        (
            "missing field_offset",
            reject(|v| {
                reads(v).as_object_mut().unwrap().remove("field_offset");
            }),
        ),
        ("not an object", reject(|v| v["reads"] = json!([1]))),
    ] {
        assert!(matches!(err, ActionsError::Json(_)), "{path}: {err:?}");
    }
}

#[test]
fn reads_duplicate_keys_are_rejected() {
    let text = actions_json().replacen(
        "\"field_offset\": 49",
        "\"field_offset\": 49, \"field_offset\": 50",
        1,
    );
    assert!(matches!(
        ActionsFile::parse(text.as_bytes()),
        Err(ActionsError::Json(_))
    ));
    let text = actions_json().replacen("\"reads\": {", "\"reads\": {}, \"reads\": {", 1);
    assert!(matches!(
        ActionsFile::parse(text.as_bytes()),
        Err(ActionsError::Json(_))
    ));
}

#[test]
fn arm_payload_carries_reads() {
    let payload = arm_payload();
    assert_eq!(payload.reads, actions().reads);
    let decoded = ArmPayload::decode(&payload.encode().unwrap()).unwrap();
    assert_eq!(decoded.reads, payload.reads);

    let mut file = actions();
    file.reads = None;
    let without = ArmPayload::from_actions(ADAPTER_ID, 1, 0, &file).unwrap();
    assert!(without.reads.is_none());
    let json = without.encode().unwrap();
    assert!(!String::from_utf8(json.clone()).unwrap().contains("reads"));
    assert_eq!(ArmPayload::decode(&json).unwrap(), without);
}

#[test]
fn arm_payload_rejects_bad_reads() {
    let mut payload = arm_payload();
    if let Some(r) = payload.reads.as_mut() {
        r.save_busy.field_offset = 0;
    }
    assert!(matches!(
        payload.encode(),
        Err(ProtoError::Actions(ActionsError::Reads { .. }))
    ));
    let mut v: Value = serde_json::from_slice(&arm_payload().encode().unwrap()).unwrap();
    v["reads"]["save_busy"]["static_field"] = json!("");
    assert!(matches!(
        ArmPayload::decode(&serde_json::to_vec(&v).unwrap()),
        Err(ProtoError::Actions(ActionsError::Reads { .. }))
    ));
}

#[test]
fn arm_payload_decode_rejects_unknown_fields_and_bad_entries() {
    let mut v: Value = serde_json::from_slice(&arm_payload().encode().unwrap()).unwrap();
    v["debug"] = json!(true);
    assert!(matches!(
        ArmPayload::decode(&serde_json::to_vec(&v).unwrap()),
        Err(ProtoError::PayloadJson(_))
    ));
    let mut v: Value = serde_json::from_slice(&arm_payload().encode().unwrap()).unwrap();
    v["entries"].as_array_mut().unwrap().pop();
    assert!(matches!(
        ArmPayload::decode(&serde_json::to_vec(&v).unwrap()),
        Err(ProtoError::Actions(ActionsError::EntryCount(2)))
    ));
    assert!(matches!(
        ArmPayload::decode(&vec![
            b' ';
            deskrawl_exec_proto::layout::PAYLOAD_MAX_JSON + 1
        ]),
        Err(ProtoError::PayloadTooLarge { .. })
    ));
}
