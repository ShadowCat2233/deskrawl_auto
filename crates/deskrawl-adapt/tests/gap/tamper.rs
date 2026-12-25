//! 第 10.4 节篡改测试：每一项都必须失败，且错误指明步骤。

use deskrawl_adapt::container::{MAX_ENTRY_BYTES, MAX_PACKAGE_BYTES, MAX_SMALL_ENTRY_BYTES};
use deskrawl_adapt::{
    AdaptError, PackageFiles, PackageInput, SecretKey, SignatureFile, Step, load,
};

use crate::common::{
    KEY_ID, RawEntry, Signer, TempDir, failing_step, fixture_game_dir, fixtures, raw_entries,
    raw_zip, step_of, unsigned,
};

fn signed(signer: &Signer) -> PackageFiles {
    signer.sign(unsigned())
}

#[test]
fn untampered_package_passes_steps_one_to_six() {
    let signer = Signer::new();
    let files = signed(&signer);
    let game = fixture_game_dir();
    let loaded = load(
        &PackageInput::Zip(files.to_zip().unwrap()),
        &signer.options(&game),
    )
    .unwrap();
    assert!(loaded.signature_verified && loaded.game_verified);
    let raw = raw_zip(&raw_entries(&files));
    load(&PackageInput::Zip(raw), &signer.options(&game)).unwrap();
}

#[test]
fn every_single_manifest_byte_change_is_rejected() {
    let signer = Signer::new();
    let files = signed(&signer);
    for index in 0..files.manifest.len() {
        let mut tampered = files.clone();
        tampered.manifest[index] ^= 0x01;
        let step = failing_step(&signer, tampered.to_zip().unwrap());
        assert!(
            matches!(step, Step::Manifest | Step::Signatures),
            "第 {index} 个字节：{step}"
        );
    }
}

#[test]
fn manifest_value_change_keeping_json_valid_fails_signature_step() {
    let signer = Signer::new();
    let mut files = signed(&signer);
    let text = String::from_utf8(files.manifest.clone()).unwrap();
    files.manifest = text
        .replace("\"revision\": 1", "\"revision\": 2")
        .into_bytes();
    assert_eq!(
        failing_step(&signer, files.to_zip().unwrap()),
        Step::Signatures
    );
}

#[test]
fn data_byte_changes_are_rejected_at_step_four() {
    let signer = Signer::new();
    let files = signed(&signer);
    for (name, bytes) in &files.data {
        for index in (0..bytes.len()).step_by(5) {
            let mut tampered = files.clone();
            if let Some(data) = tampered.data.get_mut(name) {
                data[index] ^= 0x20;
            }
            let step = failing_step(&signer, tampered.to_zip().unwrap());
            assert_eq!(step, Step::DataFiles, "{name} 第 {index} 个字节");
        }
    }
}

#[test]
fn wrong_key_fails_signature_step() {
    let signer = Signer::new();
    let impostor = SecretKey::generate().unwrap();
    let files = deskrawl_adapt::sign_package(unsigned(), &impostor, KEY_ID, false).unwrap();
    assert_eq!(
        failing_step(&signer, files.to_zip().unwrap()),
        Step::Signatures
    );

    let other_id =
        deskrawl_adapt::sign_package(unsigned(), &impostor, "someone-else", false).unwrap();
    assert_eq!(
        failing_step(&signer, other_id.to_zip().unwrap()),
        Step::Signatures
    );
}

#[test]
fn key_id_different_from_file_name_fails_manifest_step() {
    let signer = Signer::new();
    let mut files = signed(&signer);
    let bytes = files.signatures.remove(KEY_ID).unwrap();
    files.signatures.insert("renamed".to_owned(), bytes);
    assert_eq!(
        failing_step(&signer, files.to_zip().unwrap()),
        Step::Manifest
    );

    let mut files = signed(&signer);
    let original = String::from_utf8(files.signatures[KEY_ID].clone()).unwrap();
    let parsed: SignatureFile = serde_json::from_str(&original).unwrap();
    let forged = SignatureFile {
        key_id: "renamed".to_owned(),
        ..parsed
    };
    files
        .signatures
        .insert(KEY_ID.to_owned(), forged.to_bytes().unwrap());
    assert_eq!(
        failing_step(&signer, files.to_zip().unwrap()),
        Step::Manifest
    );
}

#[test]
fn extra_entries_are_rejected() {
    let signer = Signer::new();
    let files = signed(&signer);
    for name in [
        "readme.txt",
        "data/extra.json",
        "signatures/notes.txt",
        "Manifest.json",
    ] {
        let mut entries = raw_entries(&files);
        entries.push(RawEntry::new(name, b"{}"));
        assert_eq!(
            failing_step(&signer, raw_zip(&entries)),
            Step::Container,
            "{name}"
        );
    }
    let mut entries = raw_entries(&files);
    entries.push(RawEntry::new("data/actions.json", b"{}"));
    assert_eq!(
        failing_step(&signer, raw_zip(&entries)),
        Step::Manifest,
        "manifest.files 未列出的 data 条目"
    );
}

#[test]
fn missing_entries_are_rejected() {
    let signer = Signer::new();
    let files = signed(&signer);
    for name in [
        "manifest.json",
        "data/layouts.json",
        "data/statics.json",
        "data/enums.json",
    ] {
        let entries: Vec<RawEntry> = raw_entries(&files)
            .into_iter()
            .filter(|e| e.name != name.as_bytes())
            .collect();
        assert_eq!(
            failing_step(&signer, raw_zip(&entries)),
            Step::Container,
            "{name}"
        );
    }
    let unsigned_entries: Vec<RawEntry> = raw_entries(&files)
        .into_iter()
        .filter(|e| !e.name.starts_with(b"signatures/"))
        .collect();
    assert_eq!(
        failing_step(&signer, raw_zip(&unsigned_entries)),
        Step::Container
    );

    let with_actions = with_actions_bytes(&signer, &fixture_actions());
    let game = fixture_game_dir();
    let loaded = load(
        &PackageInput::Zip(with_actions.to_zip().unwrap()),
        &signer.options(&game),
    )
    .unwrap();
    assert_eq!(loaded.data.actions.unwrap().executor.len(), 3);
    let mut missing = with_actions;
    missing.data.remove("data/actions.json");
    assert_eq!(
        failing_step(&signer, missing.to_zip().unwrap()),
        Step::Manifest
    );
}

fn fixture_actions() -> Vec<u8> {
    std::fs::read(fixtures().join("data").join("actions.json")).unwrap()
}

/// 加入 `data/actions.json` 并在 manifest 中登记其摘要，使篡改只命中第 4 步的内容校验。
fn with_actions_bytes(signer: &Signer, bytes: &[u8]) -> PackageFiles {
    signer.rebuild(
        unsigned(),
        |data| {
            data.insert("data/actions.json".to_owned(), bytes.to_vec());
        },
        |manifest| {
            manifest.files.insert(
                "data/actions.json".to_owned(),
                deskrawl_adapt::manifest::FileDigest {
                    sha256: deskrawl_adapt::verify::sha256_hex(bytes),
                    size: bytes.len() as u64,
                },
            );
        },
    )
}

#[test]
fn invalid_actions_fail_the_data_step_with_field_names() {
    let signer = Signer::new();
    let text = String::from_utf8(fixture_actions()).unwrap();
    for (bad, field) in [
        ("{}\n".to_owned(), "schema"),
        (
            text.replacen("\"args\": [0, 1, 2, 3]", "\"args\": [0, 1, 2, 9]", 1),
            "args",
        ),
        (
            text.replacen("\"static\": true", "\"static\": false", 1),
            "method.static",
        ),
        (
            text.replacen("\"rva\": 20480", "\"rva\": 20480, \"extra\": 1", 1),
            "extra",
        ),
        (
            text.replacen("\"rva\": 24576", "\"rva\": 24576, \"rva\": 1", 1),
            "重复",
        ),
    ] {
        let zip = with_actions_bytes(&signer, bad.as_bytes())
            .to_zip()
            .unwrap();
        let game = fixture_game_dir();
        let error = load(&PackageInput::Zip(zip), &signer.options(&game)).unwrap_err();
        assert_eq!(step_of(&error), Step::DataFiles, "{field}");
        assert!(error.to_string().contains(field), "{field}: {error}");
    }
}

#[test]
fn directory_entries_are_rejected() {
    let signer = Signer::new();
    let files = signed(&signer);
    let mut entries = raw_entries(&files);
    entries.push(RawEntry::new("data/", b""));
    assert_eq!(failing_step(&signer, raw_zip(&entries)), Step::Container);

    let mut entries = raw_entries(&files);
    let mut dir = RawEntry::new("extra", b"");
    dir.external_attr = 0x10;
    dir.made_by = 0x0014;
    entries.push(dir);
    assert_eq!(failing_step(&signer, raw_zip(&entries)), Step::Container);

    let mut entries = raw_entries(&files);
    for entry in &mut entries {
        if entry.name == b"data/enums.json" {
            entry.external_attr = 0x10;
            entry.made_by = 0x0014;
        }
    }
    assert_eq!(
        failing_step(&signer, raw_zip(&entries)),
        Step::Container,
        "DOS 目录属性"
    );

    let mut entries = raw_entries(&files);
    for entry in &mut entries {
        if entry.name == b"data/enums.json" {
            entry.external_attr = 0o120_777 << 16;
        }
    }
    assert_eq!(
        failing_step(&signer, raw_zip(&entries)),
        Step::Container,
        "符号链接"
    );
}

#[test]
fn dot_dot_and_unsafe_paths_are_rejected() {
    let signer = Signer::new();
    let files = signed(&signer);
    for name in [
        "../manifest.json",
        "data/../manifest.json",
        "/data/x.json",
        "C:/x.json",
        "data\\layouts.json",
    ] {
        let mut entries = raw_entries(&files);
        entries.push(RawEntry::new(name, b"{}"));
        assert_eq!(
            failing_step(&signer, raw_zip(&entries)),
            Step::Container,
            "{name}"
        );
    }
    let mut entries = raw_entries(&files);
    for entry in &mut entries {
        if entry.name == b"data/enums.json" {
            entry.name = b"data/../data/enums.json".to_vec();
        }
    }
    assert_eq!(failing_step(&signer, raw_zip(&entries)), Step::Container);
}

#[test]
fn duplicate_zip_entries_are_rejected() {
    let signer = Signer::new();
    let files = signed(&signer);
    let mut entries = raw_entries(&files);
    entries.push(entries[0].clone());
    assert_eq!(failing_step(&signer, raw_zip(&entries)), Step::Container);
}

#[test]
fn oversized_entries_and_packages_are_rejected() {
    let signer = Signer::new();
    let files = signed(&signer);

    let mut entries = raw_entries(&files);
    for entry in &mut entries {
        if entry.name == b"data/layouts.json" {
            entry.data = vec![b' '; MAX_ENTRY_BYTES as usize + 1];
        }
    }
    assert_eq!(
        failing_step(&signer, raw_zip(&entries)),
        Step::Container,
        "data 超过 8 MiB"
    );

    let mut entries = raw_entries(&files);
    entries[0]
        .data
        .resize(MAX_SMALL_ENTRY_BYTES as usize + 1, b' ');
    assert_eq!(
        failing_step(&signer, raw_zip(&entries)),
        Step::Container,
        "manifest 超过 64 KiB"
    );

    let mut big = files.to_zip().unwrap();
    big.resize(MAX_PACKAGE_BYTES as usize + 1, 0);
    assert_eq!(
        failing_step(&signer, big),
        Step::Container,
        "整包超过 16 MiB"
    );

    for declared in [0u32, 1, 10_000, MAX_ENTRY_BYTES as u32 + 1] {
        let mut entries = raw_entries(&files);
        for entry in &mut entries {
            if entry.name == b"data/statics.json" {
                entry.declared_size = Some(declared);
            }
        }
        assert_eq!(
            failing_step(&signer, raw_zip(&entries)),
            Step::Container,
            "声明大小 {declared} 与实际不符"
        );
    }
}

#[test]
fn oversized_directory_package_is_rejected() {
    let signer = Signer::new();
    let temp = TempDir::new("oversize-dir");
    let dir = temp.path().join("pkg");
    signed(&signer).write_dir(&dir).unwrap();
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(dir.join("data").join("layouts.json"))
        .unwrap();
    file.set_len(MAX_ENTRY_BYTES + 1).unwrap();
    drop(file);
    let game = fixture_game_dir();
    let error = load(&PackageInput::Dir(dir), &signer.options(&game)).unwrap_err();
    assert_eq!(step_of(&error), Step::Container);
}

#[test]
fn duplicate_json_keys_are_rejected() {
    let signer = Signer::new();
    let mut files = signed(&signer);
    let text = String::from_utf8(files.manifest.clone()).unwrap();
    files.manifest = text
        .replacen(
            "\"revision\": 1,",
            "\"revision\": 1,\n  \"revision\": 1,",
            1,
        )
        .into_bytes();
    assert_eq!(
        failing_step(&signer, files.to_zip().unwrap()),
        Step::Manifest
    );

    let nested = signer.rebuild(
        unsigned(),
        |data| {
            let text = String::from_utf8(data["data/enums.json"].clone()).unwrap();
            let duplicated = text.replacen(
                "\"key\": \"rarity\",",
                "\"key\": \"rarity\", \"key\": \"rarity\",",
                1,
            );
            assert_ne!(text, duplicated);
            data.insert("data/enums.json".to_owned(), duplicated.into_bytes());
        },
        |_| {},
    );
    assert_eq!(
        failing_step(&signer, nested.to_zip().unwrap()),
        Step::DataFiles
    );

    let mut files = signed(&signer);
    let sig = String::from_utf8(files.signatures[KEY_ID].clone()).unwrap();
    let duplicated = sig.replacen("{", "{\"alg\":\"ed25519\",", 1);
    files
        .signatures
        .insert(KEY_ID.to_owned(), duplicated.into_bytes());
    assert_eq!(
        failing_step(&signer, files.to_zip().unwrap()),
        Step::Manifest
    );
}

#[test]
fn unknown_manifest_fields_are_rejected() {
    let signer = Signer::new();
    for (from, to) in [
        ("\"revision\": 1,", "\"revision\": 1,\n  \"extra\": true,"),
        ("\"build\":", "\"comment\": \"x\",\n    \"build\":"),
        ("\"min\":", "\"note\": null,\n    \"min\":"),
    ] {
        let mut files = unsigned();
        let text = String::from_utf8(files.manifest.clone()).unwrap();
        let changed = text.replacen(from, to, 1);
        assert_ne!(text, changed, "{from}");
        files.manifest = changed.into_bytes();
        let files = PackageFiles {
            signatures: signed(&signer).signatures,
            ..files
        };
        assert_eq!(
            failing_step(&signer, files.to_zip().unwrap()),
            Step::Manifest,
            "{to}"
        );
    }
}

#[test]
fn tool_version_out_of_range_fails_step_five() {
    let signer = Signer::new();
    for (min, max) in [("99.0.0", None), ("0.0.1", Some("0.0.2"))] {
        let files = signer.rebuild(
            unsigned(),
            |_| {},
            |manifest| {
                manifest.tool.min = min.to_owned();
                manifest.tool.max = max.map(str::to_owned);
            },
        );
        assert_eq!(
            failing_step(&signer, files.to_zip().unwrap()),
            Step::ToolVersion,
            "{min}"
        );
    }
}

#[test]
fn game_fingerprint_mismatch_fails_step_six() {
    let signer = Signer::new();
    let files = signer.rebuild(
        unsigned(),
        |_| {},
        |manifest| {
            if let Some(hash) = manifest.game.files.values_mut().next() {
                *hash = "0".repeat(64);
            }
        },
    );
    assert_eq!(
        failing_step(&signer, files.to_zip().unwrap()),
        Step::GameFiles
    );

    let temp = TempDir::new("other-game");
    let error = load(
        &PackageInput::Zip(signed(&signer).to_zip().unwrap()),
        &signer.options(temp.path()),
    )
    .unwrap_err();
    assert_eq!(step_of(&error), Step::GameFiles);
    assert!(matches!(error, AdaptError::Rejected { .. }));
}
