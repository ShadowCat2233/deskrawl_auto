//! 加载校验（`docs/gap-spec.md` 第 6 节第 1–6 步）以及签名、检查等包操作。
//!
//! 任何一步失败即拒绝，没有降级路径。解码后的数据只保存在内存中，不写入磁盘。

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::container::PackageFiles;
use crate::data::AdaptationData;
use crate::error::{AdaptError, Step};
use crate::manifest::{GameFingerprint, Manifest, ParsedManifest};
use crate::signature::{ParsedSignature, SecretKey, SignatureFile};
use crate::trust::TrustStore;
use crate::version::Version;

/// 待校验的包：zip 字节，或已解开的包目录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackageInput {
    /// zip 字节。
    Zip(Vec<u8>),
    /// 已解开的包目录。
    Dir(PathBuf),
}

impl PackageInput {
    /// 第 1 步：读取条目并执行容器检查（不要求签名存在）。
    pub fn read_files(&self) -> Result<PackageFiles, AdaptError> {
        match self {
            Self::Zip(bytes) => PackageFiles::from_zip(bytes),
            Self::Dir(dir) => PackageFiles::from_dir(dir),
        }
    }
}

/// 第 3 步的签名策略。
#[derive(Debug, Clone, Copy)]
pub enum SignaturePolicy<'a> {
    /// 按信任库验签：至少 1 个签名来自信任库且通过，任何来自信任库的签名验证失败都拒绝。
    Trusted(&'a TrustStore),
    /// 跳过第 3 步（本机开发用途），结果标注“未验证签名”；此时允许没有签名。
    Skip,
}

/// 校验参数。
#[derive(Debug, Clone, Copy)]
pub struct VerifyOptions<'a> {
    /// 签名策略。
    pub signatures: SignaturePolicy<'a>,
    /// 用于第 5 步的工具版本。
    pub tool_version: Version,
    /// 给出时执行第 6 步。
    pub game_dir: Option<&'a Path>,
}

impl<'a> VerifyOptions<'a> {
    /// 按信任库验签、使用当前工具版本、不检查游戏文件。
    pub fn trusted(trust: &'a TrustStore) -> Self {
        Self {
            signatures: SignaturePolicy::Trusted(trust),
            tool_version: current_tool_version(),
            game_dir: None,
        }
    }
}

/// 当前工具版本。
pub fn current_tool_version() -> Version {
    let part = |text: &str| text.parse().unwrap_or(0);
    Version {
        major: part(env!("CARGO_PKG_VERSION_MAJOR")),
        minor: part(env!("CARGO_PKG_VERSION_MINOR")),
        patch: part(env!("CARGO_PKG_VERSION_PATCH")),
    }
}

/// 某一步的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepStatus {
    /// 通过，附说明。
    Passed(String),
    /// 未执行，附原因。
    Skipped(String),
    /// 失败，附原因。
    Failed(String),
}

/// 一步的记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepRecord {
    /// 步骤。
    pub step: Step,
    /// 结果。
    pub status: StepStatus,
}

/// 单个签名的检查结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureState {
    /// 公钥在信任库中且验签通过。
    Verified,
    /// 公钥不在信任库中，未验证，不计入通过数。
    Untrusted,
    /// 未执行第 3 步。
    NotChecked,
}

/// 签名检查结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureCheck {
    /// 签名者 ID。
    pub key_id: String,
    /// 结果。
    pub state: SignatureState,
}

/// 通过检查的包内容（第 2、4 步），不含签名验证结论。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedPackage {
    /// 包条目。
    pub files: PackageFiles,
    /// manifest 与其 JCS 字节。
    pub manifest: ParsedManifest,
    /// 通过格式检查的签名。
    pub signatures: Vec<ParsedSignature>,
    /// 解码后的 data。
    pub data: AdaptationData,
}

/// 通过校验、可供使用的包。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedPackage {
    /// manifest。
    pub manifest: Manifest,
    /// 解码后的 data。
    pub data: AdaptationData,
    /// 每个签名的检查结果。
    pub signatures: Vec<SignatureCheck>,
    /// 是否执行并通过了第 3 步；为 `false` 时必须向用户标注“未验证签名”。
    pub signature_verified: bool,
    /// 是否执行并通过了第 6 步。
    pub game_verified: bool,
}

/// 校验报告：逐步记录，以及最终结果。
#[derive(Debug)]
pub struct VerifyReport {
    /// 已执行或跳过的步骤，按顺序；失败的步骤是最后一条。
    pub steps: Vec<StepRecord>,
    /// 结果。
    pub outcome: Result<LoadedPackage, AdaptError>,
}

struct Recorder {
    steps: Vec<StepRecord>,
}

impl Recorder {
    fn run<T>(
        &mut self,
        step: Step,
        f: impl FnOnce() -> Result<(T, String), AdaptError>,
    ) -> Result<T, AdaptError> {
        match f() {
            Ok((value, detail)) => {
                self.steps.push(StepRecord {
                    step,
                    status: StepStatus::Passed(detail),
                });
                Ok(value)
            }
            Err(error) => {
                let reason = match &error {
                    AdaptError::Rejected { reason, .. } => reason.clone(),
                    other => other.to_string(),
                };
                self.steps.push(StepRecord {
                    step,
                    status: StepStatus::Failed(reason),
                });
                Err(error)
            }
        }
    }

    fn skip(&mut self, step: Step, reason: &str) {
        self.steps.push(StepRecord {
            step,
            status: StepStatus::Skipped(reason.to_owned()),
        });
    }
}

/// 执行第 6 节第 1–6 步（第 6 步仅在给出游戏目录时执行），逐步记录结果。第 7 步需要连接
/// 游戏，由调用方随后用 [`crate::runtime::check_runtime`] 执行。
pub fn verify(input: &PackageInput, options: &VerifyOptions<'_>) -> VerifyReport {
    let mut recorder = Recorder { steps: Vec::new() };
    let outcome = run_steps(&mut recorder, input, options);
    VerifyReport {
        steps: recorder.steps,
        outcome,
    }
}

/// 同 [`verify`]，只返回结果。
pub fn load(
    input: &PackageInput,
    options: &VerifyOptions<'_>,
) -> Result<LoadedPackage, AdaptError> {
    verify(input, options).outcome
}

fn run_steps(
    recorder: &mut Recorder,
    input: &PackageInput,
    options: &VerifyOptions<'_>,
) -> Result<LoadedPackage, AdaptError> {
    let files = recorder.run(Step::Container, || {
        let files = input.read_files()?;
        if let SignaturePolicy::Trusted(_) = options.signatures {
            files.require_signature()?;
        }
        let detail = format!(
            "{} 个 data 条目，{} 个签名",
            files.data.len(),
            files.signatures.len()
        );
        Ok((files, detail))
    })?;
    let (manifest, signatures) = recorder.run(Step::Manifest, || {
        let (manifest, signatures) = check_manifest(&files)?;
        let detail = format!(
            "id {}，revision {}",
            manifest.manifest.id, manifest.manifest.revision
        );
        Ok(((manifest, signatures), detail))
    })?;
    let signature_checks = match options.signatures {
        SignaturePolicy::Trusted(trust) => recorder.run(Step::Signatures, || {
            let checks = check_signatures(&manifest.canonical, &signatures, trust)?;
            let verified: Vec<&str> = checks
                .iter()
                .filter(|c| c.state == SignatureState::Verified)
                .map(|c| c.key_id.as_str())
                .collect();
            let detail = format!("由 {} 签名", verified.join("、"));
            Ok((checks, detail))
        })?,
        SignaturePolicy::Skip => {
            recorder.skip(Step::Signatures, "调用方要求跳过，未验证签名");
            signatures
                .iter()
                .map(|s| SignatureCheck {
                    key_id: s.key_id.clone(),
                    state: SignatureState::NotChecked,
                })
                .collect()
        }
    };
    let data = recorder.run(Step::DataFiles, || {
        let data = check_data(&files, &manifest.manifest)?;
        // actions.json 可选：缺失只意味着执行器不可用，因此在说明里写明而不是报错。
        let actions = match &data.actions {
            // reads 与入口一起由 ActionsFile::validate 校验；缺 reads 的包能通过，但执行器会拒绝 Arm。
            Some(actions) => format!(
                "actions.json 已校验（{} 个执行器入口，{}）",
                actions.executor.len(),
                if actions.reads.is_some() {
                    "含 reads"
                } else {
                    "缺 reads，执行器会拒绝 Arm"
                }
            ),
            None => "无 actions.json".to_owned(),
        };
        let detail = format!(
            "{} 个类型，{} 个静态入口，{} 个枚举，{actions}",
            data.layouts.types.len(),
            data.statics.entries.len(),
            data.enums.enums.len()
        );
        Ok((data, detail))
    })?;
    recorder.run(Step::ToolVersion, || {
        check_tool_version(&manifest.manifest, options.tool_version)?;
        Ok(((), format!("当前版本 {}", options.tool_version)))
    })?;
    let game_verified = match options.game_dir {
        Some(dir) => {
            recorder.run(Step::GameFiles, || {
                check_game_files(&manifest.manifest.game, dir)?;
                Ok(((), "游戏文件 SHA-256 一致".to_owned()))
            })?;
            true
        }
        None => {
            recorder.skip(Step::GameFiles, "未指定游戏目录");
            false
        }
    };
    recorder.skip(Step::Runtime, "需要连接运行中的游戏，由调用方另行执行");
    Ok(LoadedPackage {
        manifest: manifest.manifest,
        data,
        signatures: signature_checks,
        signature_verified: matches!(options.signatures, SignaturePolicy::Trusted(_)),
        game_verified,
    })
}

/// 第 2 步：严格解析并校验 manifest、比对 `files` 与 data 条目集合，并检查每个签名文件的格式。
pub fn check_manifest(
    files: &PackageFiles,
) -> Result<(ParsedManifest, Vec<ParsedSignature>), AdaptError> {
    let reject = |reason: String| AdaptError::rejected(Step::Manifest, reason);
    let manifest =
        Manifest::parse(&files.manifest).map_err(|e| reject(format!("manifest.json：{e}")))?;
    manifest.check_entries(files).map_err(reject)?;
    let signatures = files
        .signatures
        .iter()
        .map(|(id, bytes)| SignatureFile::parse(id, bytes))
        .collect::<Result<Vec<_>, _>>()
        .map_err(reject)?;
    Ok((manifest, signatures))
}

/// 第 3 步：至少 1 个签名的 `key_id` 在信任库中且验签通过；来自信任库的签名只要有一个失败，
/// 整个包就被拒绝。
pub fn check_signatures(
    canonical_manifest: &[u8],
    signatures: &[ParsedSignature],
    trust: &TrustStore,
) -> Result<Vec<SignatureCheck>, AdaptError> {
    let reject = |reason: String| AdaptError::rejected(Step::Signatures, reason);
    let mut checks = Vec::with_capacity(signatures.len());
    for signature in signatures {
        let state = match trust.get(&signature.key_id) {
            Some(entry) => {
                let key = entry.key().map_err(|e| reject(e.to_string()))?;
                if !key.verify_manifest(canonical_manifest, &signature.signature) {
                    return Err(reject(format!(
                        "key_id {} 的签名验证失败（manifest 被修改，或签名所用私钥与信任库中的公钥不符）",
                        signature.key_id
                    )));
                }
                SignatureState::Verified
            }
            None => SignatureState::Untrusted,
        };
        checks.push(SignatureCheck {
            key_id: signature.key_id.clone(),
            state,
        });
    }
    if !checks.iter().any(|c| c.state == SignatureState::Verified) {
        let signers: Vec<&str> = checks.iter().map(|c| c.key_id.as_str()).collect();
        return Err(reject(format!(
            "没有任何签名来自信任库中的公钥（包内签名者：{}）",
            if signers.is_empty() {
                "无".to_owned()
            } else {
                signers.join("、")
            }
        )));
    }
    Ok(checks)
}

/// 小写十六进制 SHA-256。
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 第 4 步：每个 data 条目的大小与 SHA-256 等于 `manifest.files`，随后严格解析并校验内容结构。
pub fn check_data(files: &PackageFiles, manifest: &Manifest) -> Result<AdaptationData, AdaptError> {
    let reject = |reason: String| AdaptError::rejected(Step::DataFiles, reason);
    for (name, digest) in &manifest.files {
        let bytes = files
            .data
            .get(name)
            .ok_or_else(|| reject(format!("缺少 {name}")))?;
        if bytes.len() as u64 != digest.size {
            return Err(reject(format!(
                "{name} 的大小 {} 字节与 manifest 中的 {} 字节不符",
                bytes.len(),
                digest.size
            )));
        }
        let actual = sha256_hex(bytes);
        if actual != digest.sha256 {
            return Err(reject(format!("{name} 的 SHA-256 与 manifest 不符")));
        }
    }
    AdaptationData::parse(&files.data).map_err(reject)
}

/// 第 5 步：`version` 在 `tool` 范围内。
pub fn check_tool_version(manifest: &Manifest, version: Version) -> Result<(), AdaptError> {
    let reject = |reason: String| AdaptError::rejected(Step::ToolVersion, reason);
    if manifest.tool.contains(version).map_err(reject)? {
        Ok(())
    } else {
        Err(reject(format!(
            "当前工具版本 {version} 不在包要求的范围 {} – {} 内",
            manifest.tool.min,
            manifest.tool.max.as_deref().unwrap_or("不限")
        )))
    }
}

/// 第 6 步：本机游戏文件的 SHA-256 等于 `game.files`（流式计算，前后核对大小与修改时间）。
pub fn check_game_files(game: &GameFingerprint, game_dir: &Path) -> Result<(), AdaptError> {
    let reject = |reason: String| AdaptError::rejected(Step::GameFiles, reason);
    for (name, expected) in &game.files {
        if !crate::manifest::GAME_FILE_KEYS.contains(&name.as_str()) {
            return Err(reject(format!("不允许的游戏文件键：{name}")));
        }
        let path = game_dir.join(name.replace('/', "\\"));
        let actual = deskrawl_game::sha256_file(&path)
            .map_err(|e| reject(format!("无法计算 {name} 的 SHA-256：{e}")))?;
        if &actual != expected {
            return Err(reject(format!(
                "{name} 的 SHA-256 与包不符（本机 {actual}，包内 {expected}），游戏版本不同"
            )));
        }
    }
    Ok(())
}

/// 执行第 2、4 步，不验证签名、不要求签名存在。供打包、签名、检查与比较使用。
pub fn check_package(files: PackageFiles) -> Result<CheckedPackage, AdaptError> {
    let (manifest, signatures) = check_manifest(&files)?;
    let data = check_data(&files, &manifest.manifest)?;
    Ok(CheckedPackage {
        files,
        manifest,
        signatures,
        data,
    })
}

/// 为包签名：先执行第 1、2、4 步的检查，再按第 4 节加入 `signatures/<key_id>.sig`。
/// 同一 `key_id` 已有签名时报错，除非 `replace` 为 `true`。
pub fn sign_package(
    files: PackageFiles,
    key: &SecretKey,
    key_id: &str,
    replace: bool,
) -> Result<PackageFiles, AdaptError> {
    let checked = check_package(files)?;
    if checked.files.signatures.contains_key(key_id) && !replace {
        return Err(AdaptError::InvalidArgument {
            reason: format!("包中已有 key_id 为 {key_id} 的签名；如需替换请使用 --replace"),
        });
    }
    let signature = key.sign_manifest(key_id, &checked.manifest.canonical)?;
    let mut files = checked.files;
    files
        .signatures
        .insert(key_id.to_owned(), signature.to_bytes()?);
    Ok(files)
}

impl LoadedPackage {
    /// 内存中的适配数据。
    pub fn adaptation(&self) -> crate::generate::Adaptation {
        crate::generate::Adaptation {
            origin: crate::generate::Origin::Signed,
            id: self.manifest.id.clone(),
            game: self.manifest.game.clone(),
            data: self.data.clone(),
            signature_verified: self.signature_verified,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::tests::sample;
    use crate::generate::{GenerateOptions, build_package};
    use crate::trust::TrustedKey;
    use crate::version::TOOL_VERSION;
    use deskrawl_game::install::{GAME_ASSEMBLY, GLOBAL_METADATA};
    use std::collections::BTreeMap;

    fn unsigned() -> PackageFiles {
        let game_files = BTreeMap::from([
            (GAME_ASSEMBLY.to_owned(), "a".repeat(64)),
            (GLOBAL_METADATA.to_owned(), "b".repeat(64)),
        ]);
        build_package(
            sample(),
            game_files,
            String::new(),
            &GenerateOptions::default(),
        )
        .unwrap()
        .files
    }

    fn trust_with(id: &str, key: &SecretKey) -> TrustStore {
        let mut trust = TrustStore::empty();
        trust
            .add(
                TrustedKey::new(
                    id,
                    "",
                    &key.public_key().to_base64(),
                    "2026-12-24T00:00:00Z",
                )
                .unwrap(),
            )
            .unwrap();
        trust
    }

    fn statuses(report: &VerifyReport) -> Vec<(u8, char)> {
        report
            .steps
            .iter()
            .map(|r| {
                let c = match r.status {
                    StepStatus::Passed(_) => 'P',
                    StepStatus::Skipped(_) => 'S',
                    StepStatus::Failed(_) => 'F',
                };
                (r.step.number(), c)
            })
            .collect()
    }

    #[test]
    fn tool_version_matches_package_version() {
        assert_eq!(current_tool_version().to_string(), TOOL_VERSION);
    }

    #[test]
    fn signed_package_passes_and_records_every_step() {
        let key = SecretKey::generate().unwrap();
        let signed = sign_package(unsigned(), &key, "alice", false).unwrap();
        let input = PackageInput::Zip(signed.to_zip().unwrap());
        let trust = trust_with("alice", &key);
        let report = verify(&input, &VerifyOptions::trusted(&trust));
        assert_eq!(
            statuses(&report),
            [
                (1, 'P'),
                (2, 'P'),
                (3, 'P'),
                (4, 'P'),
                (5, 'P'),
                (6, 'S'),
                (7, 'S')
            ]
        );
        let loaded = report.outcome.unwrap();
        assert!(loaded.signature_verified && !loaded.game_verified);
        assert_eq!(loaded.signatures[0].state, SignatureState::Verified);
        assert_eq!(loaded.adaptation().data, sample());

        assert!(matches!(
            sign_package(signed.clone(), &key, "alice", false),
            Err(AdaptError::InvalidArgument { .. })
        ));
        let replaced = sign_package(signed, &key, "alice", true).unwrap();
        assert_eq!(replaced.signatures.len(), 1);
    }

    #[test]
    fn signature_policy_rules() {
        let alice = SecretKey::generate().unwrap();
        let mallory = SecretKey::generate().unwrap();
        let trust = trust_with("alice", &alice);
        let unsigned_input = PackageInput::Zip(unsigned().to_zip().unwrap());
        let error = load(&unsigned_input, &VerifyOptions::trusted(&trust)).unwrap_err();
        assert_eq!(error.step(), Some(Step::Container));

        let local = VerifyOptions {
            signatures: SignaturePolicy::Skip,
            ..VerifyOptions::trusted(&trust)
        };
        let report = verify(&unsigned_input, &local);
        assert_eq!(statuses(&report)[2], (3, 'S'));
        assert!(!report.outcome.unwrap().signature_verified);

        let only_untrusted = sign_package(unsigned(), &mallory, "mallory", false).unwrap();
        let error = load(
            &PackageInput::Zip(only_untrusted.to_zip().unwrap()),
            &VerifyOptions::trusted(&trust),
        )
        .unwrap_err();
        assert_eq!(error.step(), Some(Step::Signatures));

        let good = sign_package(unsigned(), &alice, "alice", false).unwrap();
        let both = sign_package(good.clone(), &mallory, "mallory", false).unwrap();
        let loaded = load(
            &PackageInput::Zip(both.to_zip().unwrap()),
            &VerifyOptions::trusted(&trust),
        )
        .unwrap();
        assert_eq!(loaded.signatures[1].state, SignatureState::Untrusted);

        let mut trust_both = trust.clone();
        trust_both
            .add(
                TrustedKey::new(
                    "bob",
                    "",
                    &mallory.public_key().to_base64(),
                    "2026-12-24T00:00:00Z",
                )
                .unwrap(),
            )
            .unwrap();
        let forged = sign_package(good, &alice, "bob", false).unwrap();
        let error = load(
            &PackageInput::Zip(forged.to_zip().unwrap()),
            &VerifyOptions::trusted(&trust_both),
        )
        .unwrap_err();
        assert_eq!(
            error.step(),
            Some(Step::Signatures),
            "验签失败的签名使整个包被拒绝"
        );
    }

    #[test]
    fn tool_version_and_game_files_steps() {
        let key = SecretKey::generate().unwrap();
        let trust = trust_with("alice", &key);
        let input = PackageInput::Zip(
            sign_package(unsigned(), &key, "alice", false)
                .unwrap()
                .to_zip()
                .unwrap(),
        );
        let old = VerifyOptions {
            tool_version: Version {
                major: 0,
                minor: 0,
                patch: 1,
            },
            ..VerifyOptions::trusted(&trust)
        };
        assert_eq!(
            load(&input, &old).unwrap_err().step(),
            Some(Step::ToolVersion)
        );
        let dir = std::env::temp_dir();
        let with_game = VerifyOptions {
            game_dir: Some(&dir),
            ..VerifyOptions::trusted(&trust)
        };
        assert_eq!(
            load(&input, &with_game).unwrap_err().step(),
            Some(Step::GameFiles)
        );
    }
}
