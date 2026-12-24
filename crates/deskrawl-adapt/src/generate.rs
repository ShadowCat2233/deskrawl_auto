//! 本机生成（`docs/gap-spec.md` 第 10.2 节 `generate`）。

use std::collections::BTreeMap;
use std::path::Path;

use deskrawl_game::install::GLOBAL_METADATA;

use crate::container::PackageFiles;
use crate::data::AdaptationData;
use crate::error::AdaptError;
use crate::manifest::{
    FileDigest, GameFingerprint, Generator, Manifest, ORIGIN_SIGNED, SCHEMA, ToolRange,
};
use crate::time::now_rfc3339;
use crate::verify::sha256_hex;
use crate::version::TOOL_VERSION;

/// 生成工具名（写入 `generator.name`）。
pub const GENERATOR_NAME: &str = "deskrawl-adapt";

const HASH_PREFIX_LEN: usize = 12;

/// 适配数据的来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// 来自签名包。
    Signed,
    /// 本机从游戏文件生成，只存在于内存中。
    Local,
}

/// 内存中可供使用的适配数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adaptation {
    /// 来源。
    pub origin: Origin,
    /// 包 ID（本机生成时为默认 ID）。
    pub id: String,
    /// 游戏版本指纹。
    pub game: GameFingerprint,
    /// 解码后的 data。
    pub data: AdaptationData,
    /// 是否验证过签名；本机生成的数据为 `false`。
    pub signature_verified: bool,
}

/// `generate` 的可选参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerateOptions {
    /// 覆盖默认 ID `deskrawl-<game.build 或 local>-<metadata 哈希前 12 位>`。
    pub id: Option<String>,
    /// 修订号，默认 1。
    pub revision: u64,
    /// 覆盖生成时间（RFC 3339 UTC），默认当前时间。
    pub created_at: Option<String>,
}

impl Default for GenerateOptions {
    fn default() -> Self {
        Self {
            id: None,
            revision: 1,
            created_at: None,
        }
    }
}

/// 生成结果：未签名的包条目，以及其中的 manifest 与 data。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedPackage {
    /// 包条目（没有签名）。
    pub files: PackageFiles,
    /// manifest。
    pub manifest: Manifest,
    /// data。
    pub data: AdaptationData,
}

/// 默认包 ID：`deskrawl-<build 或 local>-<metadata SHA-256 前 12 位>`。
pub fn default_id(build: &str, game_files: &BTreeMap<String, String>) -> String {
    let build = if build.is_empty() { "local" } else { build };
    let prefix = game_files
        .get(GLOBAL_METADATA)
        .and_then(|hash| hash.get(..HASH_PREFIX_LEN))
        .unwrap_or("000000000000");
    format!("deskrawl-{build}-{prefix}")
}

/// 从游戏目录生成未签名的包：调用 `deskrawl-game` 的布局生成，`game.build` 从 Steam 应用
/// 清单读取，读不到为空字符串。
pub fn generate(
    game_dir: &Path,
    options: &GenerateOptions,
) -> Result<GeneratedPackage, AdaptError> {
    let layouts = deskrawl_game::generate_layouts(game_dir)?;
    let data = AdaptationData::from_game(&layouts).map_err(|reason| AdaptError::Pack {
        reason: format!("生成的布局不符合第 8 节：{reason}"),
    })?;
    let build = deskrawl_game::steam_build_id(game_dir).unwrap_or_default();
    build_package(data, layouts.game_files, build, options)
}

/// 本机生成并只保留在内存中（`origin` 为本机，不需要签名）。
pub fn generate_local(game_dir: &Path) -> Result<Adaptation, AdaptError> {
    let generated = generate(game_dir, &GenerateOptions::default())?;
    Ok(Adaptation {
        origin: Origin::Local,
        id: generated.manifest.id,
        game: generated.manifest.game,
        data: generated.data,
        signature_verified: false,
    })
}

/// 由已有的 data 与游戏文件指纹组装未签名的包（`generate` 的后半部分）。
pub fn build_package(
    data: AdaptationData,
    game_files: BTreeMap<String, String>,
    build: String,
    options: &GenerateOptions,
) -> Result<GeneratedPackage, AdaptError> {
    let invalid = |reason: String| AdaptError::InvalidArgument { reason };
    data.validate().map_err(invalid)?;
    let data_files = data.to_files().map_err(invalid)?;
    let files = data_files
        .iter()
        .map(|(name, bytes)| {
            (
                name.clone(),
                FileDigest {
                    sha256: sha256_hex(bytes),
                    size: bytes.len() as u64,
                },
            )
        })
        .collect();
    let id = match &options.id {
        Some(id) => id.clone(),
        None => default_id(&build, &game_files),
    };
    let manifest = Manifest {
        schema: SCHEMA,
        id,
        revision: options.revision,
        origin: ORIGIN_SIGNED.to_owned(),
        game: GameFingerprint {
            build,
            files: game_files,
        },
        tool: ToolRange {
            min: TOOL_VERSION.to_owned(),
            max: None,
        },
        files,
        generator: Generator {
            name: GENERATOR_NAME.to_owned(),
            version: TOOL_VERSION.to_owned(),
        },
        created_at: options.created_at.clone().unwrap_or_else(now_rfc3339),
    };
    manifest.validate().map_err(invalid)?;
    let manifest_bytes = manifest.to_pretty_json().map_err(invalid)?;
    Ok(GeneratedPackage {
        files: PackageFiles {
            manifest: manifest_bytes,
            signatures: BTreeMap::new(),
            data: data_files,
        },
        manifest,
        data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::tests::sample;
    use crate::verify::check_package;
    use deskrawl_game::install::GAME_ASSEMBLY;

    fn game_files() -> BTreeMap<String, String> {
        BTreeMap::from([
            (GAME_ASSEMBLY.to_owned(), "a".repeat(64)),
            (GLOBAL_METADATA.to_owned(), "0123456789abcdef".repeat(4)),
        ])
    }

    #[test]
    fn builds_a_package_that_passes_structure_checks() {
        let generated = build_package(
            sample(),
            game_files(),
            "123456".to_owned(),
            &GenerateOptions::default(),
        )
        .unwrap();
        assert_eq!(generated.manifest.id, "deskrawl-123456-0123456789ab");
        assert_eq!(generated.manifest.tool.min, TOOL_VERSION);
        assert!(generated.files.signatures.is_empty());
        let checked = check_package(generated.files.clone()).unwrap();
        assert_eq!(checked.data, generated.data);
        assert_eq!(checked.manifest.manifest, generated.manifest);
    }

    #[test]
    fn default_id_and_overrides() {
        assert_eq!(default_id("", &game_files()), "deskrawl-local-0123456789ab");
        let options = GenerateOptions {
            id: Some("Bad ID".to_owned()),
            ..GenerateOptions::default()
        };
        assert!(matches!(
            build_package(sample(), game_files(), String::new(), &options),
            Err(AdaptError::InvalidArgument { .. })
        ));
        let options = GenerateOptions {
            revision: 7,
            created_at: Some("2026-12-24T00:00:00Z".to_owned()),
            ..GenerateOptions::default()
        };
        let generated = build_package(sample(), game_files(), String::new(), &options).unwrap();
        assert_eq!(generated.manifest.revision, 7);
        assert_eq!(generated.manifest.created_at, "2026-12-24T00:00:00Z");
    }

    #[test]
    fn generate_rejects_non_game_directory() {
        assert!(matches!(
            generate(&std::env::temp_dir(), &GenerateOptions::default()),
            Err(AdaptError::Game(_))
        ));
    }
}
