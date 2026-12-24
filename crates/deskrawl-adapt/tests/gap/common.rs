//! 测试夹具与工具：合成适配数据、伪游戏目录、临时目录、手写 zip 构造器。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use deskrawl_adapt::generate::build_package;
use deskrawl_adapt::manifest::GAME_FILE_KEYS;
use deskrawl_adapt::verify::sha256_hex;
use deskrawl_adapt::{
    AdaptError, AdaptationData, GenerateOptions, Manifest, PackageFiles, PackageInput, SecretKey,
    Step, TrustStore, TrustedKey, VerifyOptions, load, sign_package,
};

pub const KEY_ID: &str = "fixture-signer";
pub const CREATED_AT: &str = "2026-12-24T00:00:00Z";

pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
}

pub fn fixture_game_dir() -> PathBuf {
    fixtures().join("game")
}

pub fn fixture_data() -> AdaptationData {
    let mut files = BTreeMap::new();
    for name in ["layouts.json", "statics.json", "enums.json"] {
        let bytes = std::fs::read(fixtures().join("data").join(name)).unwrap();
        files.insert(format!("data/{name}"), bytes);
    }
    AdaptationData::parse(&files).unwrap()
}

pub fn game_files(dir: &Path) -> BTreeMap<String, String> {
    GAME_FILE_KEYS
        .iter()
        .map(|key| {
            let path = dir.join(key.replace('/', "\\"));
            (
                (*key).to_owned(),
                deskrawl_game::sha256_file(&path).unwrap(),
            )
        })
        .collect()
}

pub fn fixed_options() -> GenerateOptions {
    GenerateOptions {
        id: None,
        revision: 1,
        created_at: Some(CREATED_AT.to_owned()),
    }
}

/// 由夹具生成的未签名包。
pub fn unsigned() -> PackageFiles {
    build_package(
        fixture_data(),
        game_files(&fixture_game_dir()),
        "12345".to_owned(),
        &fixed_options(),
    )
    .unwrap()
    .files
}

pub struct Signer {
    pub key: SecretKey,
    pub trust: TrustStore,
}

impl Signer {
    pub fn new() -> Self {
        let key = SecretKey::generate().unwrap();
        let mut trust = TrustStore::empty();
        trust
            .add(
                TrustedKey::new(KEY_ID, "测试", &key.public_key().to_base64(), CREATED_AT).unwrap(),
            )
            .unwrap();
        Self { key, trust }
    }

    pub fn sign(&self, files: PackageFiles) -> PackageFiles {
        sign_package(files, &self.key, KEY_ID, true).unwrap()
    }

    /// 按 `edit` 改写 manifest 与 data，重新计算 `files` 摘要并重新签名，使篡改只命中目标步骤。
    pub fn rebuild(
        &self,
        mut files: PackageFiles,
        edit_data: impl FnOnce(&mut BTreeMap<String, Vec<u8>>),
        edit_manifest: impl FnOnce(&mut Manifest),
    ) -> PackageFiles {
        edit_data(&mut files.data);
        let mut manifest = Manifest::parse(&files.manifest).unwrap().manifest;
        for (name, bytes) in &files.data {
            if let Some(digest) = manifest.files.get_mut(name) {
                digest.sha256 = sha256_hex(bytes);
                digest.size = bytes.len() as u64;
            }
        }
        edit_manifest(&mut manifest);
        files.manifest = manifest.to_pretty_json().unwrap();
        self.resign_raw(files)
    }

    /// 不做任何检查，直接按当前 manifest 字节重新签名。
    pub fn resign_raw(&self, mut files: PackageFiles) -> PackageFiles {
        let canonical = Manifest::parse(&files.manifest).unwrap().canonical;
        let signature = self.key.sign_manifest(KEY_ID, &canonical).unwrap();
        files.signatures.clear();
        files
            .signatures
            .insert(KEY_ID.to_owned(), signature.to_bytes().unwrap());
        files
    }

    pub fn options<'a>(&'a self, game: &'a Path) -> VerifyOptions<'a> {
        VerifyOptions {
            game_dir: Some(game),
            ..VerifyOptions::trusted(&self.trust)
        }
    }
}

/// 以 zip 形式按信任库与夹具游戏目录执行第 1–6 步，返回失败的步骤。
pub fn failing_step(signer: &Signer, zip: Vec<u8>) -> Step {
    let game = fixture_game_dir();
    match load(&PackageInput::Zip(zip), &signer.options(&game)) {
        Ok(_) => panic!("篡改后的包竟然通过了校验"),
        Err(error) => step_of(&error),
    }
}

pub fn step_of(error: &AdaptError) -> Step {
    match error.step() {
        Some(step) => step,
        None => panic!("错误没有指明步骤：{error}"),
    }
}

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(name: &str) -> Self {
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).unwrap();
        let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let path = std::env::temp_dir().join(format!("deskrawl-adapt-test-{name}-{suffix}"));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 手写 zip 的一个条目（仅 stored 方式），可伪造声明大小、属性与重复名。
#[derive(Clone)]
pub struct RawEntry {
    pub name: Vec<u8>,
    pub data: Vec<u8>,
    pub declared_size: Option<u32>,
    pub external_attr: u32,
    pub made_by: u16,
}

impl RawEntry {
    pub fn new(name: &str, data: &[u8]) -> Self {
        Self {
            name: name.as_bytes().to_vec(),
            data: data.to_vec(),
            declared_size: None,
            external_attr: 0o100_644 << 16,
            made_by: 0x0314,
        }
    }
}

pub fn raw_entries(files: &PackageFiles) -> Vec<RawEntry> {
    files
        .entries()
        .into_iter()
        .map(|(name, bytes)| RawEntry::new(&name, bytes))
        .collect()
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

pub fn raw_zip(entries: &[RawEntry]) -> Vec<u8> {
    const UTF8_FLAG: u16 = 0x0800;
    const DOS_DATE_1980_01_01: u16 = 0x0021;
    let mut out = Vec::new();
    let mut central = Vec::new();
    for entry in entries {
        let offset = out.len() as u32;
        let crc = crc32(&entry.data);
        let size = entry.data.len() as u32;
        let declared = entry.declared_size.unwrap_or(size);
        let name_len = entry.name.len() as u16;
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&UTF8_FLAG.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&DOS_DATE_1980_01_01.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&declared.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&entry.name);
        out.extend_from_slice(&entry.data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&entry.made_by.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&UTF8_FLAG.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&DOS_DATE_1980_01_01.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&declared.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&entry.external_attr.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(&entry.name);
    }
    let central_offset = out.len() as u32;
    let count = entries.len() as u16;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// 可复现的伪随机数（xorshift64*）。
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }

    pub fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next_u64() as u8).collect()
    }
}
