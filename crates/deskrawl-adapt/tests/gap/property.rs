//! 基于随机字节的属性测试：任意输入都只能得到错误或合法结果，不得 panic。

use std::collections::BTreeMap;

use deskrawl_adapt::json::parse_strict;
use deskrawl_adapt::{
    AdaptationData, Manifest, PackageFiles, PackageInput, SignatureFile, TrustStore, load,
};

use crate::common::{Rng, Signer, fixture_game_dir, raw_entries, raw_zip, unsigned};

const ITERATIONS: usize = 4000;

#[test]
fn random_bytes_never_panic_any_parser() {
    let mut rng = Rng::new(0x5eed_0001);
    let signer = Signer::new();
    let game = fixture_game_dir();
    for _ in 0..ITERATIONS {
        let len = rng.below(512);
        let bytes = rng.bytes(len);
        let _ = PackageFiles::from_zip(&bytes);
        let _ = parse_strict(&bytes);
        let _ = Manifest::parse(&bytes);
        let _ = SignatureFile::parse("fixture-signer", &bytes);
        if let Ok(text) = std::str::from_utf8(&bytes) {
            let _ = TrustStore::from_toml(text);
        }
        let files = BTreeMap::from([
            ("data/layouts.json".to_owned(), bytes.clone()),
            ("data/statics.json".to_owned(), bytes.clone()),
            ("data/enums.json".to_owned(), bytes.clone()),
        ]);
        let _ = AdaptationData::parse(&files);
        assert!(load(&PackageInput::Zip(bytes), &signer.options(&game)).is_err());
    }
}

#[test]
fn random_json_like_text_never_panics() {
    const TOKENS: &[&str] = &[
        "{",
        "}",
        "[",
        "]",
        ":",
        ",",
        "\"",
        "\\",
        "\\u",
        "d800",
        "0",
        "-",
        "1e999",
        "1.5",
        "true",
        "null",
        "\"key\"",
        "\"schema\"",
        " ",
        "\n",
        "\u{feff}",
        "NaN",
        "9007199254740993",
        "\u{0}",
    ];
    let mut rng = Rng::new(0x5eed_0002);
    for _ in 0..ITERATIONS {
        let count = rng.below(40);
        let text: String = (0..count)
            .map(|_| TOKENS[rng.below(TOKENS.len())])
            .collect();
        if let Ok(value) = parse_strict(text.as_bytes()) {
            let _ = deskrawl_adapt::jcs::canonicalize(&value);
        }
        let _ = Manifest::parse(text.as_bytes());
        let _ = TrustStore::from_toml(&text);
    }
}

#[test]
fn mutated_packages_never_panic_and_never_load_altered_data() {
    let signer = Signer::new();
    let game = fixture_game_dir();
    let files = signer.sign(unsigned());
    let original = AdaptationData::parse(&files.data).unwrap();
    let inputs = [files.to_zip().unwrap(), raw_zip(&raw_entries(&files))];
    let mut rng = Rng::new(0x5eed_0003);
    for iteration in 0..ITERATIONS {
        let mut bytes = inputs[iteration % inputs.len()].clone();
        match rng.below(4) {
            0 => {
                let cut = rng.below(bytes.len());
                bytes.truncate(cut);
            }
            1 => {
                let at = rng.below(bytes.len());
                let len = 1 + rng.below(16);
                let extra = rng.bytes(len);
                bytes.splice(at..at, extra);
            }
            _ => {
                for _ in 0..1 + rng.below(8) {
                    let at = rng.below(bytes.len());
                    bytes[at] ^= 1 << rng.below(8);
                }
            }
        }
        if let Ok(loaded) = load(&PackageInput::Zip(bytes), &signer.options(&game)) {
            assert_eq!(
                loaded.data, original,
                "第 {iteration} 次变异后通过校验的数据必须与原包相同"
            );
        }
    }
}
