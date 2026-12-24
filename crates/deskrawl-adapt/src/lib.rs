//! deskrawl_auto 的适配包（GAP v1）。
//!
//! 本 crate 实现 `docs/gap-spec.md`：包容器与大小限制、严格 JSON、manifest 校验、
//! RFC 8785 规范化、Ed25519 签名与信任库、第 6 节加载校验（第 7 步以
//! [`runtime::check_runtime`] 提供给连接游戏的调用方）、来源读取与本机生成。
//!
//! ```no_run
//! use std::path::Path;
//! use deskrawl_adapt::{PackageInput, TrustStore, VerifyOptions, load};
//!
//! # fn run() -> Result<(), deskrawl_adapt::AdaptError> {
//! let trust = TrustStore::load(Path::new(r"C:\data\config\trust.toml"))?;
//! let input = PackageInput::Zip(std::fs::read("pack.zip").unwrap_or_default());
//! let options = VerifyOptions {
//!     game_dir: Some(Path::new(r"D:\Steam\steamapps\common\Deskrawl")),
//!     ..VerifyOptions::trusted(&trust)
//! };
//! let package = load(&input, &options)?;
//! println!("{} 个类型", package.data.layouts.types.len());
//! # Ok(())
//! # }
//! ```

pub mod container;
pub mod data;
mod error;
pub mod fsutil;
pub mod generate;
pub mod jcs;
pub mod json;
pub mod manifest;
pub mod runtime;
pub mod signature;
pub mod source;
pub mod time;
pub mod trust;
pub mod verify;
pub mod version;

pub use container::PackageFiles;
pub use data::AdaptationData;
pub use deskrawl_game::GameError;
pub use error::{AdaptError, Step};
pub use generate::{
    Adaptation, GenerateOptions, GeneratedPackage, Origin, generate, generate_local,
};
pub use manifest::{Manifest, ParsedManifest};
pub use runtime::{RuntimeField, RuntimeType, check_runtime};
pub use signature::{PublicKey, SecretKey, SignatureFile};
pub use source::{PackageSource, fetch_https};
pub use trust::{BUILTIN_TRUSTED_KEYS, TrustDocument, TrustStore, TrustedKey};
pub use verify::{
    CheckedPackage, LoadedPackage, PackageInput, SignaturePolicy, SignatureState, StepRecord,
    StepStatus, VerifyOptions, VerifyReport, check_package, load, sign_package, verify,
};
pub use version::{TOOL_VERSION, Version};
