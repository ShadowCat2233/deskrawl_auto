//! 全流程：生成 → 写目录 → 打包（确定性）→ 签名 → 校验第 1–6 步。
//!
//! 设置 `DESKRAWL_GAME_DIR` 时额外从真实游戏目录生成；否则只用夹具。

use std::path::{Path, PathBuf};

use deskrawl_adapt::{
    GenerateOptions, Origin, PackageFiles, PackageInput, StepStatus, generate, generate_local,
    load, verify,
};

use deskrawl_adapt::generate::build_package;

use crate::common::{
    Signer, TempDir, fixed_options, fixture_data, fixture_game_dir, fixtures, game_files, unsigned,
};

fn real_game_dir() -> Option<PathBuf> {
    std::env::var_os("DESKRAWL_GAME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn round_trip(unsigned: PackageFiles, game: &Path, name: &str) {
    let signer = Signer::new();
    let temp = TempDir::new(name);
    let dir = temp.path().join("pkg");
    unsigned.write_dir(&dir).unwrap();

    let from_dir = PackageFiles::from_dir(&dir).unwrap();
    assert_eq!(from_dir, unsigned);
    let first = from_dir.to_zip().unwrap();
    let second = PackageFiles::from_dir(&dir).unwrap().to_zip().unwrap();
    assert_eq!(first, second, "同一内容两次打包必须逐字节相同");
    assert_eq!(first, unsigned.to_zip().unwrap());

    let signed = signer.sign(PackageFiles::from_zip(&first).unwrap());
    let zip = signed.to_zip().unwrap();
    assert_eq!(
        zip,
        signer
            .sign(PackageFiles::from_zip(&first).unwrap())
            .to_zip()
            .unwrap()
    );

    let report = verify(&PackageInput::Zip(zip.clone()), &signer.options(game));
    let statuses: Vec<(u8, bool)> = report
        .steps
        .iter()
        .map(|r| (r.step.number(), matches!(r.status, StepStatus::Passed(_))))
        .collect();
    assert_eq!(
        statuses,
        [
            (1, true),
            (2, true),
            (3, true),
            (4, true),
            (5, true),
            (6, true),
            (7, false)
        ]
    );
    let loaded = report.outcome.unwrap();
    assert!(loaded.signature_verified && loaded.game_verified);
    let adaptation = loaded.adaptation();
    assert_eq!(adaptation.origin, Origin::Signed);
    assert_eq!(adaptation.data, AdaptationDataOf(&unsigned).get());

    let signed_dir = temp.path().join("signed");
    signed.write_dir(&signed_dir).unwrap();
    let from_signed_dir = load(&PackageInput::Dir(signed_dir), &signer.options(game)).unwrap();
    assert_eq!(from_signed_dir, loaded, "目录来源与 zip 来源的校验结果相同");
}

struct AdaptationDataOf<'a>(&'a PackageFiles);

impl AdaptationDataOf<'_> {
    fn get(&self) -> deskrawl_adapt::AdaptationData {
        deskrawl_adapt::AdaptationData::parse(&self.0.data).unwrap()
    }
}

#[test]
fn fixture_round_trip() {
    let files = unsigned();
    assert_eq!(AdaptationDataOf(&files).get(), fixture_data());
    round_trip(files, &fixture_game_dir(), "fixture");
}

#[test]
fn fixture_with_actions_round_trip() {
    let bytes = std::fs::read(fixtures().join("data").join("actions.json")).unwrap();
    let mut data = fixture_data();
    data.actions = Some(deskrawl_exec_proto::ActionsFile::parse(&bytes).unwrap());
    let generated = build_package(
        data.clone(),
        game_files(&fixture_game_dir()),
        String::new(),
        &fixed_options(),
    )
    .unwrap();
    assert!(generated.files.data.contains_key("data/actions.json"));
    assert!(
        generated.manifest.files.contains_key("data/actions.json"),
        "actions.json 按哈希清单规则登记"
    );
    assert_eq!(generated.actions_skipped, None);
    assert_eq!(AdaptationDataOf(&generated.files).get(), data);
    round_trip(generated.files, &fixture_game_dir(), "fixture-actions");
}

#[test]
fn real_game_round_trip_when_available() {
    let Some(game) = real_game_dir() else {
        eprintln!("未设置 DESKRAWL_GAME_DIR，跳过真实游戏目录的全流程");
        return;
    };
    let options = GenerateOptions::default();
    let generated = generate(&game, &options).unwrap();
    assert!(!generated.data.layouts.types.is_empty());
    // 识别失败不影响生成；是否生成 actions.json 只打印，不作为本测试的条件。
    match &generated.actions_skipped {
        Some(reason) => eprintln!("未生成 actions.json：{reason}"),
        None => assert!(generated.data.actions.is_some()),
    }
    let again = generate(&game, &options).unwrap();
    assert_eq!(
        again.data, generated.data,
        "同一游戏目录两次生成的 data 相同"
    );
    round_trip(generated.files, &game, "real");

    let local = generate_local(&game).unwrap();
    assert_eq!(local.origin, Origin::Local);
    assert!(!local.signature_verified);
    assert_eq!(local.data, generated.data);
}
