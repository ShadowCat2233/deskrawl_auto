use super::*;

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
    files.insert(ACTIONS.to_owned(), b"{\"lock\": {}}".to_vec());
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
