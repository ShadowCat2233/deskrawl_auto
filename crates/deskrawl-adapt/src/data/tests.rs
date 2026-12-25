use super::*;

/// 虚构的合法 `actions.json`（与集成测试共用同一个夹具文件）。
pub(crate) fn fixture_actions() -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("data")
        .join("actions.json");
    std::fs::read(path).unwrap()
}

#[test]
fn actions_are_typed_validated_and_round_trip() {
    let mut files = sample().to_files().unwrap();
    assert!(!files.contains_key(ACTIONS), "没有 actions 时不输出该文件");
    files.insert(ACTIONS.to_owned(), fixture_actions());
    let data = AdaptationData::parse(&files).unwrap();
    let actions = data.actions.clone().unwrap();
    assert_eq!(actions.executor.len(), 3);
    let again = data.to_files().unwrap();
    assert_eq!(AdaptationData::parse(&again).unwrap(), data);

    for (bad, field) in [
        (b"{\"lock\": {}}".to_vec(), "lock"),
        (b"[]".to_vec(), "actions.json"),
        (
            String::from_utf8(fixture_actions())
                .unwrap()
                .replacen("\"code_sha256_16\": \"a0", "\"code_sha256_16\": \"A0", 1)
                .into_bytes(),
            "code_sha256_16",
        ),
    ] {
        let mut broken = files.clone();
        broken.insert(ACTIONS.to_owned(), bad);
        let err = AdaptationData::parse(&broken).unwrap_err();
        assert!(err.contains(field), "{field}: {err}");
    }

    let mut invalid = data;
    if let Some(a) = invalid.actions.as_mut() {
        a.executor.pop();
    }
    assert!(invalid.validate().unwrap_err().contains("executor"));
}

#[test]
fn actions_reads_are_validated() {
    let mut files = sample().to_files().unwrap();
    files.insert(ACTIONS.to_owned(), fixture_actions());
    let data = AdaptationData::parse(&files).unwrap();
    let reads = data.actions.as_ref().unwrap().reads.clone().unwrap();
    assert_eq!(reads.save_busy.class.name, "Archivist");
    assert_eq!(reads.save_busy.static_field, "Instance");
    assert_eq!(reads.save_busy.field_offset, 49);

    let text = String::from_utf8(fixture_actions()).unwrap();
    for (bad, field) in [
        (
            text.replacen("\"field_offset\": 49", "\"field_offset\": 0", 1),
            "field_offset",
        ),
        (
            text.replacen("\"field_offset\": 49", "\"field_offset\": 65536", 1),
            "field_offset",
        ),
        (
            text.replacen(
                "\"static_field\": \"Instance\"",
                "\"static_field\": \"\"",
                1,
            ),
            "static_field",
        ),
        (
            text.replacen(
                "\"field_offset\": 49",
                "\"field_offset\": 49, \"extra\": 1",
                1,
            ),
            "actions.json",
        ),
    ] {
        assert_ne!(bad, text, "替换必须生效：{field}");
        let mut broken = files.clone();
        broken.insert(ACTIONS.to_owned(), bad.into_bytes());
        let err = AdaptationData::parse(&broken).unwrap_err();
        assert!(err.contains(field), "{field}: {err}");
    }

    // 没有 reads 的 actions.json 仍是合法文件（执行器在 Arm 时拒绝）。
    let mut without = data;
    if let Some(a) = without.actions.as_mut() {
        a.reads = None;
    }
    without.validate().unwrap();
    let again = AdaptationData::parse(&without.to_files().unwrap()).unwrap();
    assert!(again.actions.unwrap().reads.is_none());
}

fn field(name: &str, offset: i32, type_name: &str, is_static: bool) -> FieldLayout {
    FieldLayout {
        name: name.to_owned(),
        offset,
        type_name: type_name.to_owned(),
        token: 0x0400_0001,
        is_static,
    }
}

pub(crate) fn sample() -> AdaptationData {
    let layouts = LayoutsData {
        types: vec![
            TypeLayout {
                key: "inventory".to_owned(),
                namespace: String::new(),
                name: "Bag".to_owned(),
                fields: vec![
                    field("<Instance>k__BackingField", 0, "Bag", true),
                    field("slots", 24, "Slot[]", false),
                ],
            },
            TypeLayout {
                key: "item_registry".to_owned(),
                namespace: "Game".to_owned(),
                name: "Reg".to_owned(),
                fields: vec![
                    field(
                        "cache",
                        0,
                        "System.Collections.Generic.Dictionary<System.String, Item>",
                        true,
                    ),
                    field("threadLocal", -1, "Game.Reg", true),
                ],
            },
            TypeLayout {
                key: "slot".to_owned(),
                namespace: String::new(),
                name: "Slot".to_owned(),
                fields: vec![field("Count", 16, "System.Int32", false)],
            },
        ],
    };
    let statics = derive_statics(&layouts).unwrap();
    AdaptationData {
        layouts,
        statics,
        enums: EnumsData {
            enums: vec![EnumData {
                key: "stat_type".to_owned(),
                name: "Stat".to_owned(),
                values: vec![("Strength".to_owned(), 0), ("Agility".to_owned(), 1)],
            }],
        },
        actions: None,
    }
}

#[test]
fn derives_singleton_and_table_entries() {
    let data = sample();
    let keys: Vec<(&str, &str)> = data
        .statics
        .entries
        .iter()
        .map(|e| (e.key.as_str(), e.field.as_str()))
        .collect();
    assert_eq!(
        keys,
        [
            ("inventory_instance", "<Instance>k__BackingField"),
            ("item_registry_table", "cache")
        ]
    );
    let mut ambiguous = data.layouts.clone();
    ambiguous.types[0]
        .fields
        .push(field("other", 8, "Bag", true));
    assert!(
        derive_statics(&ambiguous)
            .unwrap_err()
            .contains("多个静态入口候选")
    );
}

#[test]
fn files_round_trip_and_validation() {
    let data = sample();
    let mut files = data.to_files().unwrap();
    assert_eq!(AdaptationData::parse(&files).unwrap(), data);
    files.insert(ACTIONS.to_owned(), fixture_actions());
    assert!(AdaptationData::parse(&files).unwrap().actions.is_some());
    files.insert(
        LAYOUTS.to_owned(),
        b"{\"types\": [], \"types\": []}".to_vec(),
    );
    assert!(
        AdaptationData::parse(&files)
            .unwrap_err()
            .contains("重复的键")
    );

    let mut bad = data.clone();
    bad.statics.entries[0].field = "slots".to_owned();
    assert!(
        bad.validate()
            .unwrap_err()
            .contains("不是 inventory 的静态字段")
    );
    let mut bad = data.clone();
    bad.layouts.types[1].key = "inventory".to_owned();
    assert!(bad.validate().is_err());
    let mut bad = data.clone();
    bad.enums.enums[0].key = "Stat".to_owned();
    assert!(bad.validate().is_err());
    let mut bad = data;
    bad.layouts.types[2]
        .fields
        .push(field("Count", 20, "System.Int32", false));
    assert!(bad.validate().unwrap_err().contains("重复"));
}
