//! 命令行全流程与退出码（`docs/gap-spec.md` 第 9、10.4 节）。
//!
//! 设置 `DESKRAWL_GAME_DIR` 时 `generate` 使用真实游戏目录；否则用 `deskrawl-adapt` 的夹具
//! 组装未签名目录。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use deskrawl_adapt::generate::build_package;
use deskrawl_adapt::manifest::GAME_FILE_KEYS;
use deskrawl_adapt::verify::sha256_hex;
use deskrawl_adapt::{AdaptationData, GenerateOptions, PackageFiles};

const EXE: &str = env!("CARGO_BIN_EXE_deskrawl-adapt");

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "deskrawl-adapt-cli-test-{name}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(args: &[&std::ffi::OsStr]) -> Output {
    Command::new(EXE)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

macro_rules! cli {
    ($($arg:expr),* $(,)?) => {
        run(&[$(std::ffi::OsStr::new(&$arg)),*])
    };
}

fn code(output: &Output) -> i32 {
    output.status.code().unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("deskrawl-adapt")
        .join("tests")
        .join("fixtures")
}

fn real_game_dir() -> Option<PathBuf> {
    std::env::var_os("DESKRAWL_GAME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn game_dir() -> PathBuf {
    real_game_dir().unwrap_or_else(|| fixtures().join("game"))
}

/// 用夹具组装未签名目录（相当于对夹具游戏执行 generate）。
fn fixture_unsigned(out: &Path, revision: u64) {
    let mut files = BTreeMap::new();
    for name in ["layouts.json", "statics.json", "enums.json"] {
        let bytes = std::fs::read(fixtures().join("data").join(name)).unwrap();
        files.insert(format!("data/{name}"), bytes);
    }
    let game = fixtures().join("game");
    let game_files = GAME_FILE_KEYS
        .iter()
        .map(|key| {
            let bytes = std::fs::read(game.join(key.replace('/', "\\"))).unwrap();
            ((*key).to_owned(), sha256_hex(&bytes))
        })
        .collect();
    let options = GenerateOptions {
        revision,
        ..GenerateOptions::default()
    };
    build_package(
        AdaptationData::parse(&files).unwrap(),
        game_files,
        String::new(),
        &options,
    )
    .unwrap()
    .files
    .write_dir(out)
    .unwrap();
}

fn make_unsigned(out: &Path, revision: u64) {
    match real_game_dir() {
        Some(game) => {
            let output = cli!(
                "generate",
                "--game",
                game,
                "--out",
                out,
                "--revision",
                revision.to_string()
            );
            assert_eq!(code(&output), 0, "{}", stderr(&output));
        }
        None => fixture_unsigned(out, revision),
    }
}

struct Signed {
    temp: TempDir,
    zip: PathBuf,
    trust: PathBuf,
}

fn signed_package(name: &str) -> Signed {
    let temp = TempDir::new(name);
    let key = temp.join("test.key");
    let keygen = cli!("keygen", "--out", key);
    assert_eq!(code(&keygen), 0, "{}", stderr(&keygen));
    let public = stdout(&keygen).trim().to_owned();
    assert_eq!(public.len(), 44);

    let dir = temp.join("pkg");
    make_unsigned(&dir, 1);
    let zip = temp.join("p.zip");
    let pack = cli!("pack", dir, "--out", zip);
    assert_eq!(code(&pack), 0, "{}", stderr(&pack));
    let sign = cli!("sign", zip, "--key", key, "--key-id", "test-signer");
    assert_eq!(code(&sign), 0, "{}", stderr(&sign));

    let trust = temp.join("trust.toml");
    let add = cli!(
        "trust",
        "add",
        "--trust",
        trust,
        "--id",
        "test-signer",
        "--public-key",
        public,
        "--yes"
    );
    assert_eq!(code(&add), 0, "{}", stderr(&add));
    Signed { temp, zip, trust }
}

#[test]
fn keygen_generate_pack_sign_verify_round_trip() {
    let signed = signed_package("round-trip");
    let game = game_dir();
    let verify = cli!(
        "verify",
        signed.zip,
        "--trust",
        signed.trust,
        "--game",
        game
    );
    let text = stdout(&verify);
    assert_eq!(code(&verify), 0, "{text}{}", stderr(&verify));
    for step in 1..=6 {
        assert!(text.contains(&format!("第 {step} 步")), "{text}");
    }
    assert!(text.contains("第 6 步（游戏文件指纹）：通过"), "{text}");
    assert!(text.contains("结果：通过"), "{text}");
    assert!(!text.contains("未验证签名"), "{text}");

    let inspect = cli!("inspect", signed.zip, "--trust", signed.trust, "--json");
    assert_eq!(code(&inspect), 0, "{}", stderr(&inspect));
    let json: serde_json::Value = serde_json::from_slice(&inspect.stdout).unwrap();
    assert_eq!(json["signatures"][0]["key_id"], "test-signer");
    assert_eq!(json["signatures"][0]["trusted"], true);
    assert_eq!(json["signatures"][0]["valid"], true);
    assert!(json["types"].as_array().is_some_and(|t| !t.is_empty()));

    let inspect_text = cli!("inspect", signed.zip, "--trust", signed.trust);
    assert!(stdout(&inspect_text).contains("test-signer：在信任库中，验签通过"));
}

#[test]
fn pack_is_deterministic() {
    let temp = TempDir::new("deterministic");
    let dir = temp.join("pkg");
    make_unsigned(&dir, 1);
    let a = temp.join("a.zip");
    let b = temp.join("b.zip");
    assert_eq!(code(&cli!("pack", dir, "--out", a)), 0);
    assert_eq!(code(&cli!("pack", dir, "--out", b)), 0);
    assert_eq!(std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
}

#[test]
fn local_and_unsigned_verification() {
    let temp = TempDir::new("local");
    let dir = temp.join("pkg");
    make_unsigned(&dir, 1);
    let local = cli!("verify", dir, "--local");
    assert_eq!(code(&local), 0, "{}", stderr(&local));
    assert!(stdout(&local).contains("未验证签名"), "{}", stdout(&local));

    let trust = temp.join("trust.toml");
    let strict = cli!("verify", dir, "--trust", trust);
    assert_eq!(code(&strict), 1);
    assert!(
        stdout(&strict).contains("第 1 步（容器限制）：失败"),
        "{}",
        stdout(&strict)
    );
}

#[test]
fn tampered_packages_fail_with_step_named_and_exit_code_one() {
    let signed = signed_package("tamper");
    let files = PackageFiles::from_zip(&std::fs::read(&signed.zip).unwrap()).unwrap();

    let dir = signed.temp.join("tampered");
    files.write_dir(&dir).unwrap();
    let layouts = dir.join("data").join("layouts.json");
    let mut bytes = std::fs::read(&layouts).unwrap();
    bytes[10] ^= 0x01;
    std::fs::write(&layouts, bytes).unwrap();
    let output = cli!("verify", dir, "--trust", signed.trust);
    assert_eq!(code(&output), 1);
    assert!(
        stdout(&output).contains("第 4 步（data 条目）：失败"),
        "{}",
        stdout(&output)
    );

    let other = signed.temp.join("other.key");
    assert_eq!(code(&cli!("keygen", "--out", other)), 0);
    let wrong = signed.temp.join("wrong.zip");
    let resign = cli!(
        "sign",
        signed.zip,
        "--key",
        other,
        "--key-id",
        "test-signer",
        "--replace",
        "--out",
        wrong
    );
    assert_eq!(code(&resign), 0, "{}", stderr(&resign));
    let output = cli!("verify", wrong, "--trust", signed.trust);
    assert_eq!(code(&output), 1);
    assert!(
        stdout(&output).contains("第 3 步（签名）：失败"),
        "{}",
        stdout(&output)
    );

    let json = cli!("verify", wrong, "--trust", signed.trust, "--json");
    assert_eq!(code(&json), 1);
    let value: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["step"], 3);
}

#[test]
fn sign_refuses_duplicate_key_id_without_replace() {
    let signed = signed_package("duplicate-sign");
    let key = signed.temp.join("test.key");
    let output = cli!("sign", signed.zip, "--key", key, "--key-id", "test-signer");
    assert_eq!(code(&output), 2);
    assert!(stderr(&output).contains("--replace"), "{}", stderr(&output));
}

#[test]
fn exit_codes_for_usage_and_io_errors() {
    let temp = TempDir::new("exit-codes");
    assert_eq!(code(&cli!("--help")), 0);
    assert_eq!(code(&cli!("--version")), 0);
    assert_eq!(code(&cli!("verify")), 2);
    assert_eq!(code(&cli!("no-such-command")), 2);
    assert_eq!(
        code(&cli!("verify", temp.join("missing.zip"), "--local")),
        3
    );
    assert_eq!(
        code(&cli!("verify", "http://example.com/p.zip", "--local")),
        2
    );
    assert_eq!(
        code(&cli!(
            "verify",
            temp.join("p.zip"),
            "--local",
            "--game",
            temp.join("nope")
        )),
        2
    );

    let key = temp.join("k.key");
    assert_eq!(code(&cli!("keygen", "--out", key)), 0);
    let again = cli!("keygen", "--out", key);
    assert_eq!(code(&again), 2);
    assert!(stderr(&again).contains("拒绝覆盖"), "{}", stderr(&again));

    let zip = temp.join("p.zip");
    std::fs::write(&zip, b"not a zip").unwrap();
    assert_eq!(
        code(&cli!("sign", zip, "--key", key, "--key-id", "Bad ID")),
        2
    );
    assert_eq!(code(&cli!("sign", zip, "--key", key, "--key-id", "ok")), 1);
    assert_eq!(code(&cli!("verify", zip, "--local")), 1);

    let add = cli!(
        "trust",
        "add",
        "--trust",
        temp.join("t.toml"),
        "--id",
        "x",
        "--public-key",
        "11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo="
    );
    assert_eq!(code(&add), 2, "非终端且没有 --yes 时拒绝");
    assert!(!temp.join("t.toml").exists());
}

#[test]
fn diff_lists_changes() {
    let temp = TempDir::new("diff");
    let a = temp.join("a");
    let b = temp.join("b");
    make_unsigned(&a, 1);
    make_unsigned(&b, 2);
    let same = cli!("diff", a, a);
    assert_eq!(code(&same), 0);
    assert!(stdout(&same).contains("相同"));
    let output = cli!("diff", a, b, "--json");
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let fields: Vec<&str> = value["manifest"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["field"].as_str())
        .collect();
    assert!(fields.contains(&"revision"), "{fields:?}");
}

#[test]
fn trust_commands_use_the_data_directory_by_default() {
    let temp = TempDir::new("trust-data-dir");
    let data_dir = temp.join("data");
    let list = cli!("trust", "list", "--data-dir", data_dir, "--json");
    assert_eq!(code(&list), 0, "{}", stderr(&list));
    let value: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(value["exists"], false);
    assert_eq!(value["keys"].as_array().map(Vec::len), Some(1));
    assert!(!data_dir.exists(), "只读命令不创建数据目录");

    let public = "11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo=";
    let add = cli!(
        "trust",
        "add",
        "--data-dir",
        data_dir,
        "--id",
        "maintainer",
        "--public-key",
        public,
        "--label",
        "维护者",
        "--yes"
    );
    assert_eq!(code(&add), 0, "{}", stderr(&add));
    let file = data_dir.join("config").join("trust.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(
        text.contains("schema = 1") && text.contains("maintainer"),
        "{text}"
    );

    let duplicate = cli!(
        "trust",
        "add",
        "--data-dir",
        data_dir,
        "--id",
        "maintainer",
        "--public-key",
        public,
        "--yes"
    );
    assert_eq!(code(&duplicate), 2);

    // 非交互环境下未传 --yes 时拒绝移除。
    let remove_no_yes = cli!("trust", "remove", "--data-dir", data_dir, "maintainer");
    assert_eq!(code(&remove_no_yes), 2);

    let remove = cli!(
        "trust",
        "remove",
        "--data-dir",
        data_dir,
        "maintainer",
        "--yes"
    );
    assert_eq!(code(&remove), 0, "{}", stderr(&remove));
    let list = cli!("trust", "list", "--data-dir", data_dir, "--json");
    let value: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(value["keys"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        code(&cli!(
            "trust",
            "remove",
            "--data-dir",
            data_dir,
            "maintainer",
            "--yes"
        )),
        2
    );
}

#[test]
fn release_sign_and_verify_round_trip_and_reject_tampering() {
    let temp = TempDir::new("release");
    let key = temp.join("release.key");
    let keygen = cli!("keygen", "--out", key);
    assert_eq!(code(&keygen), 0, "{}", stderr(&keygen));
    let public = stdout(&keygen).trim().to_owned();
    let sums = temp.join("SHA256SUMS");
    let content = format!("{}  deskrawl_auto-0.1.0-windows-x64.zip\n", "ab".repeat(32));
    std::fs::write(&sums, &content).unwrap();
    let sig = temp.join("SHA256SUMS.sig");

    let sign = cli!("release-sign", "--key", key, "--in", sums, "--out", sig);
    assert_eq!(code(&sign), 0, "{}", stderr(&sign));
    let sig_text = std::fs::read_to_string(&sig).unwrap();
    assert_eq!(sig_text.lines().count(), 1);
    assert_eq!(sig_text.trim_end().len(), 88);

    let verify = |sums: &Path, sig: &Path, public: &str| {
        cli!(
            "release-verify",
            "--public-key",
            public,
            "--in",
            sums,
            "--sig",
            sig
        )
    };
    let ok = verify(&sums, &sig, &public);
    assert_eq!(code(&ok), 0, "{}", stderr(&ok));
    assert!(stdout(&ok).contains("验证通过"));

    let tampered = temp.join("SHA256SUMS.tampered");
    std::fs::write(&tampered, content.replacen("ab", "ac", 1)).unwrap();
    let bad = verify(&tampered, &sig, &public);
    assert_eq!(code(&bad), 1);
    assert!(stderr(&bad).contains("验证失败"), "{}", stderr(&bad));

    let mut chars: Vec<char> = sig_text.trim_end().chars().collect();
    chars[10] = if chars[10] == 'A' { 'B' } else { 'A' };
    let bad_sig = temp.join("bad.sig");
    std::fs::write(&bad_sig, chars.into_iter().collect::<String>()).unwrap();
    assert_eq!(code(&verify(&sums, &bad_sig, &public)), 1);
    let garbage = temp.join("garbage.sig");
    std::fs::write(&garbage, "not a signature\n").unwrap();
    assert_eq!(code(&verify(&sums, &garbage, &public)), 1);

    let other_key = temp.join("other.key");
    let other = cli!("keygen", "--out", other_key);
    let other_public = stdout(&other).trim().to_owned();
    assert_eq!(code(&verify(&sums, &sig, &other_public)), 1);

    let secret = deskrawl_adapt::SecretKey::read_file(&key).unwrap();
    let gap = secret.sign_manifest("release", content.as_bytes()).unwrap();
    let gap_sig = temp.join("gap.sig");
    std::fs::write(&gap_sig, format!("{}\n", gap.sig)).unwrap();
    assert_eq!(
        code(&verify(&sums, &gap_sig, &public)),
        1,
        "适配包签名不能冒充发布签名"
    );

    assert_eq!(code(&verify(&sums, &sig, "not-a-key")), 2);
    let missing = verify(&temp.join("missing"), &sig, &public);
    assert_eq!(code(&missing), 3);
}
