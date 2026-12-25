use super::*;
use crate::assets::tests::{Builder, mono_behaviour_bytes, put_pptr, put_string};
use crate::script_layout::FieldShape;

const ZH: &str = "Chinese (Simplified)";

#[test]
fn parses_quoted_fields_and_line_endings() {
    let rows = parse_csv("\u{feff}Key,English\r\nA,\"x, \"\"y\"\"\nz\"\r\nB,plain\n\n").unwrap();
    assert_eq!(
        rows,
        vec![
            vec!["Key".to_owned(), "English".to_owned()],
            vec!["A".to_owned(), "x, \"y\"\nz".to_owned()],
            vec!["B".to_owned(), "plain".to_owned()],
        ]
    );
    assert_eq!(parse_csv("a,b").unwrap(), vec![vec!["a", "b"]]);
    assert_eq!(parse_csv("a,").unwrap(), vec![vec!["a", ""]]);
    assert!(
        parse_csv("a\n\nb,\"c")
            .unwrap_err()
            .contains("第 3 行：引号没有闭合")
    );
}

#[test]
fn finds_steam_fields_by_name_and_type() {
    let field = |name: &str, type_name: &str, is_static: bool| crate::FieldInfo {
        name: name.to_owned(),
        type_name: type_name.to_owned(),
        type_index: 0,
        token: 0,
        is_static,
        is_const: false,
        offset: None,
    };
    let found = SteamFields::from_fields(&[
        field("SteamItemDefId", "System.Int32", false),
        field("BlackMistSteamItemDefId", "System.Int64", false),
        field("SteamRetired", "System.Boolean", true),
    ]);
    assert_eq!(
        found,
        SteamFields {
            item_def: Some("SteamItemDefId".to_owned()),
            black_mist: None,
            retired: None,
        }
    );
}

#[test]
fn reads_steam_item_def_fields() {
    use FieldShape::Fixed;
    let fields = SteamFields {
        item_def: Some("Steam".to_owned()),
        black_mist: Some("Mist".to_owned()),
        retired: Some("Retired".to_owned()),
    };
    let layout = |names: &[(&str, Option<FieldShape>)]| ScriptLayout {
        fields: names.iter().map(|(n, s)| ((*n).to_owned(), *s)).collect(),
    };
    let full = layout(&[
        ("Label", None),
        ("Steam", Some(Fixed(4))),
        ("Retired", Some(Fixed(4))),
        ("Mist", Some(Fixed(4))),
    ]);
    let data = |steam: i32, retired: u8, mist: i32| {
        let mut out = vec![0xAA; 6];
        out.extend_from_slice(&steam.to_le_bytes());
        out.extend_from_slice(&[retired, 0, 0, 0]);
        out.extend_from_slice(&mist.to_le_bytes());
        out
    };
    assert_eq!(
        fields.read(&full, &data(1234, 1, 0)),
        Ok(SteamItemDefs {
            normal: Some(1234),
            black_mist: None,
            retired: true,
        })
    );
    assert_eq!(
        fields.read(&full, &data(-5, 0, 7)),
        Ok(SteamItemDefs {
            normal: None,
            black_mist: Some(7),
            retired: false,
        })
    );
    // 字段不在该脚本的布局中：视为没有编号，不算无法定位。
    let partial = layout(&[("Label", None), ("Steam", Some(Fixed(4)))]);
    assert_eq!(
        fields.read(&partial, &[1, 2, 3, 4, 9, 0, 0, 0]),
        Ok(SteamItemDefs {
            normal: Some(9),
            ..SteamItemDefs::default()
        })
    );
    // 前后都有形状未知的字段：无法定位。
    let unknown = layout(&[("Label", None), ("Steam", Some(Fixed(4))), ("Tail", None)]);
    assert_eq!(fields.read(&unknown, &[0; 16]), Err(()));
    assert_eq!(
        SteamFields::default().read(&full, &data(1, 1, 1)),
        Ok(SteamItemDefs::default())
    );
}

#[test]
fn tolerates_loose_quoting() {
    assert_eq!(
        parse_csv("K, \"a, b\", c\nL,say \"hi\",\"x\"y\n").unwrap(),
        vec![vec!["K", "a, b", " c"], vec!["L", "say \"hi\"", "xy"]]
    );
}

#[test]
fn merges_sheets_by_language_name() {
    let mut table = LocalizationTable::new();
    assert!(LocalizationTable::looks_like_sheet(
        b"\xEF\xBB\xBFKey,LangA,LangB\n"
    ));
    assert!(!LocalizationTable::looks_like_sheet(b"{\"Key\":1}"));
    table
        .add_sheet(b"Key,LangA,LangB\nThingOne,One A,One B\nThingTwo,Two A,\n")
        .unwrap();
    table
        .add_sheet(b"Key,LangB,LangC\nThingOne,dup,dup\nThingThree,Three B,Three C\n")
        .unwrap();
    assert_eq!(table.languages(), ["LangA", "LangB", "LangC"]);
    assert_eq!(table.duplicates, 1);
    assert_eq!(table.sheets(), 2);
    let one = table.text("ThingOne").unwrap();
    assert_eq!(one.get("LangB").map(String::as_str), Some("One B"));
    assert!(!one.contains_key("LangC"));
    let two = table.text("ThingTwo").unwrap();
    assert_eq!(two.len(), 1);
    let three = table.text("ThingThree").unwrap();
    assert_eq!(three.get("LangC").map(String::as_str), Some("Three C"));
    assert!(!three.contains_key("LangA"));
    assert!(table.text("Missing").is_none());
    assert_eq!(table.get("ThingTwo", "LangB"), Some(""));
    assert_eq!(table.get("ThingTwo", "LangZ"), None);

    assert!(table.add_sheet(b"Name,LangA\n").is_err());
    assert!(table.add_sheet(b"Key\n").is_err());
    assert!(table.add_sheet(b"").is_err());
    assert!(table.add_sheet(&[0xFF, 0xFE]).is_err());
}

#[test]
fn localizes_like_the_game() {
    let mut table = LocalizationTable::new();
    table
        .add_sheet(b"Key,English,LangB\nBoth,Both EN,Both B\nOnlyEn,Only EN,\nNone,,\n")
        .unwrap();
    assert_eq!(table.localize("Both", "LangB"), "Both B");
    assert_eq!(table.localize("OnlyEn", "LangB"), "Only EN");
    assert_eq!(table.localize("None", "LangB"), "");
    assert_eq!(table.localize("Missing", "LangB"), "Missing");
}

#[test]
fn builds_table_from_language_dictionaries() {
    let table = LocalizationTable::from_languages(vec![
        (
            "LangA".to_owned(),
            vec![
                ("K1".to_owned(), "a1".to_owned()),
                ("K2".to_owned(), "a2".to_owned()),
                ("K1".to_owned(), "dup".to_owned()),
            ],
        ),
        ("LangB".to_owned(), vec![("K2".to_owned(), "b2".to_owned())]),
    ]);
    assert_eq!(table.languages(), ["LangA", "LangB"]);
    assert_eq!(table.sheets(), 0);
    assert_eq!(table.get("K1", "LangA"), Some("a1"));
    assert_eq!(table.get("K1", "LangB"), Some(""));
    assert_eq!(table.get("K2", "LangB"), Some("b2"));
}

#[test]
fn derives_the_most_common_prefix() {
    let keys = [
        "Group.StatA",
        "Group.StatB",
        "Other.StatA",
        "StatA.Desc",
        "Unrelated",
    ];
    let names: BTreeSet<&str> = ["StatA", "StatB", "StatC"].into_iter().collect();
    assert_eq!(derive_prefix(keys, &names), Some(("Group.".to_owned(), 2)));
    let assets: BTreeSet<&str> = ["SwordOne", "Shield"].into_iter().collect();
    assert_eq!(
        derive_prefix(["SwordOne", "SwordOne.Desc", "Shield"], &assets),
        Some((String::new(), 2))
    );
    assert_eq!(derive_prefix(["Nothing"], &assets), None);
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "deskrawl-catalog-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn selects_serialized_file_names() {
    let dir = TempDir::new("names");
    for name in [
        "globalgamemanagers",
        "resources.assets",
        "resources.assets.resS",
        "level0",
        "levelX",
        "boot.config",
    ] {
        std::fs::write(dir.0.join(name), b"").unwrap();
    }
    let names: Vec<String> = serialized_file_paths(&dir.0)
        .unwrap()
        .iter()
        .map(|p| file_key(p))
        .collect();
    assert_eq!(names, ["globalgamemanagers", "level0", "resources.assets"]);
}

fn script(class: &str) -> Vec<u8> {
    let mut out = Vec::new();
    put_string(&mut out, class.as_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&[0; 16]);
    put_string(&mut out, class.as_bytes());
    put_string(&mut out, b"Game");
    put_string(&mut out, b"Assembly-CSharp.dll");
    out
}

fn text_asset(name: &str, body: &str) -> Vec<u8> {
    let mut out = Vec::new();
    put_string(&mut out, name.as_bytes());
    put_string(&mut out, body.as_bytes());
    out
}

/// 合成物品定义的托管字段：图标、效果、随从引用、变长标签、远古原型、属性数组、编号。
fn definition_fields(effect: i32, target: (i32, i64), label: &str, ancient: (i32, i64)) -> Vec<u8> {
    let mut out = Vec::new();
    put_pptr(&mut out, 0, 0);
    out.extend_from_slice(&effect.to_le_bytes());
    put_pptr(&mut out, target.0, target.1);
    put_string(&mut out, label.as_bytes());
    put_pptr(&mut out, ancient.0, ancient.1);
    out.extend_from_slice(&2i32.to_le_bytes());
    for value in [3i32, 4, 5, 6] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.extend_from_slice(&77i32.to_le_bytes());
    out
}

fn definition_layout(extra: bool) -> ScriptLayout {
    use FieldShape::{Array, Fixed};
    let mut fields = vec![
        ("Icon", Some(Fixed(12))),
        ("Effect", Some(Fixed(4))),
        ("SlaveToUnlock", Some(Fixed(12))),
        ("Label", None),
        ("AncientOf", Some(Fixed(12))),
        ("Stats", Some(Array(8))),
        ("Id", Some(Fixed(4))),
    ];
    if extra {
        fields.push(("Socket", Some(Fixed(4))));
    }
    ScriptLayout {
        fields: fields.into_iter().map(|(n, s)| (n.to_owned(), s)).collect(),
    }
}

fn script_key(class: &str) -> ScriptKey {
    (
        class.to_owned(),
        "Game".to_owned(),
        "Assembly-CSharp".to_owned(),
    )
}

fn inputs() -> CatalogInputs {
    CatalogInputs {
        scripts: [
            (script_key("ItemDef"), definition_layout(false)),
            (script_key("RuneDef"), definition_layout(true)),
        ]
        .into_iter()
        .collect(),
        display: Some(DisplayFields {
            effect: "Effect".to_owned(),
            unlock_value: 1,
            unlock_target: "SlaveToUnlock".to_owned(),
            ancient_of: "AncientOf".to_owned(),
        }),
        stat_constants: vec!["StatA".to_owned(), "StatB".to_owned()],
        enum_constants: [
            (
                EnumKind::Rarity,
                vec!["RarityCommon", "RarityEpic", "RarityLegend"],
            ),
            (
                EnumKind::ItemType,
                vec!["TypeWeapon", "TypeArmor", "TypeGem", "TypeRing"],
            ),
            (EnumKind::EquipSlot, vec!["SlotHand", "SlotBody"]),
        ]
        .into_iter()
        .map(|(kind, names)| (kind, names.into_iter().map(str::to_owned).collect()))
        .collect(),
        steam: SteamFields {
            item_def: Some("Id".to_owned()),
            black_mist: Some("Socket".to_owned()),
            retired: None,
        },
        ..CatalogInputs::default()
    }
}

const SHEET_ONE: &str = "Key,English,Chinese (Simplified)\n\
SwordOne,Sword One,一号剑\n\
Rein,Pact: {slave},契约：{slave}\n\
FoxSlave,Fox,狐狸\n\
UI.Ancient,Ancient,远古\n\
UI.StoreAll,Stash all,全部存放\n";
const SHEET_TWO: &str = "Key,Chinese (Simplified),English,Elvish\n\
Stats.StatA,属性甲,Stat A,\n\
Stats.Other,别的,Other,\n\
Grade_RarityEpic,史诗,Epic,\n\
Grade_RarityLegend,,Legend,Aran\n\
Kind.TypeWeapon,武器,Weapon,\n";

/// 合成安装目录：`resources.assets` 含脚本、本地化表、随从与三个定义（其一为子类）；
/// `sharedassets0.assets` 经外部文件表引用脚本，含远古版本与一个重名定义。
fn write_install(root: &Path, with_sheets: bool) {
    let data = root.join(DATA_DIR);
    std::fs::create_dir_all(&data).unwrap();

    let mut objects = vec![
        (3, 1, script("ItemDef")),
        (4, 1, script("RuneDef")),
        (5, 1, script("Companion")),
        (
            10,
            2,
            mono_behaviour_bytes(3, "SwordOne", &definition_fields(0, (0, 0), "x", (0, 0))),
        ),
        (
            11,
            3,
            mono_behaviour_bytes(4, "RuneTwo", &{
                let mut fields = definition_fields(0, (0, 0), "rune", (0, 0));
                fields.extend_from_slice(&9i32.to_le_bytes());
                fields
            }),
        ),
        (
            12,
            2,
            mono_behaviour_bytes(
                3,
                "Rein_Fox",
                &definition_fields(1, (0, 20), "a longer label", (0, 0)),
            ),
        ),
        (20, 4, mono_behaviour_bytes(5, "FoxSlave", &[])),
    ];
    if with_sheets {
        objects.push((7, 0, text_asset("SheetOne", SHEET_ONE)));
        objects.push((8, 0, text_asset("SheetTwo", SHEET_TWO)));
    }
    let resources = Builder {
        types: vec![
            (CLASS_TEXT_ASSET, -1),
            (CLASS_MONO_SCRIPT, -1),
            (CLASS_MONO_BEHAVIOUR, 0),
            (CLASS_MONO_BEHAVIOUR, 1),
            (CLASS_MONO_BEHAVIOUR, 2),
        ],
        objects,
        scripts: vec![(0, 3), (0, 4), (0, 5)],
        externals: Vec::new(),
    };
    std::fs::write(data.join("resources.assets"), resources.build()).unwrap();

    let shared = Builder {
        types: vec![(CLASS_MONO_BEHAVIOUR, 0)],
        objects: vec![
            (
                30,
                0,
                mono_behaviour_bytes(
                    3,
                    "AncientSword",
                    &definition_fields(0, (0, 0), "", (1, 10)),
                ),
            ),
            (
                31,
                0,
                mono_behaviour_bytes(3, "SwordOne", &definition_fields(0, (0, 0), "", (0, 0))),
            ),
        ],
        scripts: vec![(1, 3)],
        externals: vec!["resources.assets".to_owned()],
    };
    std::fs::write(data.join("sharedassets0.assets"), shared.build()).unwrap();
}

fn names(build: &CatalogBuild, asset: &str) -> Vec<(String, String)> {
    build.catalog.definitions[asset]
        .iter()
        .map(|(l, t)| (l.clone(), t.clone()))
        .collect()
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(l, t)| ((*l).to_owned(), (*t).to_owned()))
        .collect()
}

#[test]
fn builds_catalog_from_synthetic_install() {
    let dir = TempDir::new("build");
    write_install(&dir.0, true);
    let build = build_from_files(&dir.0.join(DATA_DIR), &inputs(), None).unwrap();
    let catalog = &build.catalog;
    assert_eq!(catalog.languages, ["English", ZH, "Elvish"]);
    assert_eq!(catalog.default_language(), Some(ZH));
    assert_eq!(
        catalog.definitions.keys().collect::<Vec<_>>(),
        ["AncientSword", "Rein_Fox", "RuneTwo", "SwordOne"]
    );
    assert_eq!(
        names(&build, "SwordOne"),
        pairs(&[(ZH, "一号剑"), ("English", "Sword One")])
    );
    assert!(catalog.definitions["RuneTwo"].is_empty());
    assert_eq!(
        names(&build, "Rein_Fox"),
        pairs(&[
            (ZH, "契约：狐狸"),
            ("Elvish", "Pact: Fox"),
            ("English", "Pact: Fox"),
        ])
    );
    assert_eq!(
        names(&build, "AncientSword"),
        pairs(&[
            (ZH, "一号剑 (远古)"),
            ("Elvish", "Sword One (Ancient)"),
            ("English", "Sword One (Ancient)"),
        ])
    );
    assert_eq!(catalog.stat_names.keys().collect::<Vec<_>>(), ["StatA"]);
    // 只收录固定的按钮键，表中没有的键不出现。
    assert_eq!(catalog.ui_texts.keys().collect::<Vec<_>>(), ["UI.StoreAll"]);
    assert_eq!(catalog.ui_text("UI.StoreAll", ZH), Some("全部存放"));
    // 品质有一半以上的常量有键；物品类型只有四分之一，视为巧合；装备部位没有键。
    assert_eq!(
        catalog.enum_labels.keys().collect::<Vec<_>>(),
        [&EnumKind::Rarity]
    );
    let rarity = &catalog.enum_labels[&EnumKind::Rarity];
    assert_eq!(
        rarity["RarityEpic"].iter().collect::<Vec<_>>(),
        [
            (&ZH.to_owned(), &"史诗".to_owned()),
            (&"English".to_owned(), &"Epic".to_owned())
        ]
    );
    assert_eq!(
        catalog.enum_label(EnumKind::Rarity, "RarityLegend", ZH),
        Some("Legend")
    );
    assert_eq!(
        catalog.enum_label(EnumKind::Rarity, "RarityLegend", "Elvish"),
        Some("Aran")
    );
    assert!(!rarity.contains_key("RarityCommon"));
    assert_eq!(
        build.locations["AncientSword"],
        ("sharedassets0.assets".to_owned(), 30)
    );
    assert_eq!(
        build.locations["SwordOne"],
        ("resources.assets".to_owned(), 10)
    );
    assert_eq!(
        build.stats,
        CatalogStats {
            files: 2,
            sheets: 2,
            fallback_table: false,
            keys: 10,
            duplicate_keys: 0,
            definitions: 4,
            duplicate_definitions: 1,
            named: 3,
            composed_unlock: 1,
            composed_ancient: 1,
            unresolved_links: 0,
            steam_ids: 4,
            unresolved_steam_ids: 0,
        }
    );
    assert_eq!(catalog.source, CatalogSource::default());
    assert_eq!(catalog.steam_item_def("SwordOne", false), Some(77));
    assert_eq!(catalog.steam_item_def("SwordOne", true), None);
    assert_eq!(
        catalog.steam_item_defs["RuneTwo"],
        SteamItemDefs {
            normal: Some(77),
            black_mist: Some(9),
            retired: false,
        }
    );

    // 没有组合字段时全部按资源名取文本。
    let mut plain = inputs();
    plain.display = None;
    let build = build_from_files(&dir.0.join(DATA_DIR), &plain, None).unwrap();
    assert!(build.catalog.definitions["Rein_Fox"].is_empty());
    assert!(build.catalog.definitions["AncientSword"].is_empty());
    assert_eq!(
        build.stats.composed_unlock + build.stats.composed_ancient,
        0
    );

    // 布局无法定位组合字段时记为未解析，回退为普通定义。
    let mut broken = inputs();
    for layout in broken.scripts.values_mut() {
        layout.fields.insert(0, ("Unknown".to_owned(), None));
        layout.fields.push(("Tail".to_owned(), None));
    }
    let build = build_from_files(&dir.0.join(DATA_DIR), &broken, None).unwrap();
    assert_eq!(build.stats.unresolved_links, 4);
    assert!(build.catalog.definitions["Rein_Fox"].is_empty());
}

#[test]
fn classifies_non_equipment_and_converts_colors() {
    assert_eq!(
        classify_item(Some("Equipment"), Some("None"), false),
        ItemCategory::Equipment
    );
    assert_eq!(
        classify_item(Some("RandomEquipment"), Some("None"), false),
        ItemCategory::RandomEquipment
    );
    assert_eq!(
        classify_item(Some("Gem"), Some("None"), false),
        ItemCategory::Gem
    );
    assert_eq!(
        classify_item(Some("Rune"), Some("None"), false),
        ItemCategory::Rune
    );
    assert_eq!(
        classify_item(Some("Consumable"), Some("OpenChest"), false),
        ItemCategory::Chest
    );
    assert_eq!(
        classify_item(Some("Consumable"), Some("UnlockSlave"), false),
        ItemCategory::Rein
    );
    assert_eq!(
        classify_item(Some("Consumable"), Some("TempBuff"), false),
        ItemCategory::Consumable
    );
    assert_eq!(
        classify_item(Some("Commodity"), Some("None"), false),
        ItemCategory::GoldBar
    );
    assert_eq!(
        classify_item(Some("Material"), Some("None"), true),
        ItemCategory::Fish
    );
    assert_eq!(
        classify_item(Some("Material"), Some("None"), false),
        ItemCategory::Material
    );
    assert_eq!(
        classify_item(Some("OtherX"), None, false),
        ItemCategory::Other
    );
    assert_eq!(
        color_to_hex([1.0, 0.5, 0.0, 1.0]).as_deref(),
        Some("#ff8000")
    );
    assert_eq!(color_to_hex([1.2, 0.0, 0.0, 1.0]), None);
    assert_eq!(color_to_hex([f32::NAN, 0.0, 0.0, 1.0]), None);
}

#[test]
fn uses_fallback_table_only_without_sheets() {
    let dir = TempDir::new("fallback");
    write_install(&dir.0, false);
    let data = dir.0.join(DATA_DIR);
    assert!(matches!(
        build_from_files(&data, &inputs(), None),
        Err(GameError::CatalogData { .. })
    ));
    let read = || {
        Ok(LocalizationTable::from_languages(vec![(
            "English".to_owned(),
            vec![
                ("SwordOne".to_owned(), "Sword One".to_owned()),
                ("Stats.StatB".to_owned(), "Stat B".to_owned()),
            ],
        )]))
    };
    let build = build_from_files(&data, &inputs(), Some(&read)).unwrap();
    assert!(build.stats.fallback_table);
    assert_eq!(build.stats.sheets, 0);
    assert_eq!(
        names(&build, "SwordOne"),
        pairs(&[("English", "Sword One")])
    );
    assert_eq!(
        build.catalog.stat_names.keys().collect::<Vec<_>>(),
        ["StatB"]
    );

    let failing =
        || -> Result<LocalizationTable, GameError> { Err(catalog_error("内存不可读")) };
    assert!(build_from_files(&data, &inputs(), Some(&failing)).is_err());

    let empty_dir = TempDir::new("empty");
    assert!(matches!(
        build_from_files(&empty_dir.0, &inputs(), None),
        Err(GameError::CatalogData { .. })
    ));
}

fn synthetic_game(root: &Path) -> GameInstall {
    write_install(root, true);
    std::fs::write(root.join(crate::install::GAME_ASSEMBLY), b"code").unwrap();
    std::fs::write(root.join(crate::install::UNITY_PLAYER), b"player").unwrap();
    let metadata = root.join(crate::install::GLOBAL_METADATA);
    std::fs::create_dir_all(metadata.parent().unwrap()).unwrap();
    std::fs::write(&metadata, b"metadata").unwrap();
    GameInstall::from_dir(root).unwrap()
}

#[test]
fn fingerprints_participating_files() {
    let dir = TempDir::new("source");
    let install = synthetic_game(&dir.0);
    let source = catalog_source(&install).unwrap();
    let paths: Vec<&str> = source.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "Deskrawl_Data/il2cpp_data/Metadata/global-metadata.dat",
            "Deskrawl_Data/resources.assets",
            "Deskrawl_Data/sharedassets0.assets",
            "GameAssembly.dll",
        ]
    );
    assert_eq!(source.files[3].size, 4);
    assert!(source.files.iter().all(|f| f.modified > 0));
    assert_eq!(source.metadata_sha256.len(), 64);
    assert_eq!(source.game_build, None);

    std::fs::write(&install.game_assembly, b"changed code").unwrap();
    assert_ne!(catalog_source(&install).unwrap(), source);
}

#[test]
fn caches_round_trip_and_rebuild_on_mismatch() {
    let dir = TempDir::new("cache");
    let install = synthetic_game(&dir.0);
    let cache = dir.0.join("runtime").join("item-catalog.json");
    let builds = std::cell::Cell::new(0);
    let build = || {
        builds.set(builds.get() + 1);
        build_from_files(&install.root.join(DATA_DIR), &inputs(), None).map(|b| b.catalog)
    };

    let first = load_or_build(&install, Some(&cache), build).unwrap();
    assert!(!first.from_cache);
    assert_eq!(first.cache_error, None);
    assert_eq!(first.catalog.source, catalog_source(&install).unwrap());
    let text = std::fs::read_to_string(&cache).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["schema"], CACHE_SCHEMA);
    assert!(value["definitions"]["SwordOne"].is_object());
    assert!(value["enum_labels"]["rarity"]["RarityEpic"].is_object());
    assert_eq!(
        std::fs::read_dir(cache.parent().unwrap()).unwrap().count(),
        1,
        "临时文件应已被替换"
    );

    let second = load_or_build(&install, Some(&cache), build).unwrap();
    assert!(second.from_cache);
    assert_eq!(second.catalog, first.catalog);
    assert_eq!(builds.get(), 1);

    // 损坏。
    std::fs::write(&cache, b"{not json").unwrap();
    assert!(read_cache(&cache, &first.catalog.source).is_none());
    assert!(
        !load_or_build(&install, Some(&cache), build)
            .unwrap()
            .from_cache
    );
    assert_eq!(builds.get(), 2);

    // schema 不符（包括上一版不含枚举显示名的缓存）。
    let mut other = value.clone();
    other["schema"] = (CACHE_SCHEMA - 1).into();
    std::fs::write(&cache, serde_json::to_vec(&other).unwrap()).unwrap();
    assert!(read_cache(&cache, &first.catalog.source).is_none());
    assert!(
        !load_or_build(&install, Some(&cache), build)
            .unwrap()
            .from_cache
    );
    assert_eq!(builds.get(), 3);

    // 指纹不符：游戏文件变化。
    assert!(read_cache(&cache, &first.catalog.source).is_some());
    std::fs::write(&install.global_metadata, b"new metadata").unwrap();
    let rebuilt = load_or_build(&install, Some(&cache), build).unwrap();
    assert!(!rebuilt.from_cache);
    assert_ne!(rebuilt.catalog.source, first.catalog.source);
    assert_eq!(builds.get(), 4);
    assert!(read_cache(&cache, &rebuilt.catalog.source).is_some());

    // 不给缓存路径时总是重建。
    assert!(!load_or_build(&install, None, build).unwrap().from_cache);

    // 缓存目录不可写时只报告原因，目录照常返回。
    let blocked = dir.0.join("blocked");
    std::fs::write(&blocked, b"file").unwrap();
    let load = load_or_build(&install, Some(&blocked.join("cache.json")), build).unwrap();
    assert!(load.cache_error.is_some());
    assert!(!load.catalog.definitions.is_empty());
}
