//! deskrawl_auto 的适配包（GAP v1）。
//!
//! 本 crate 实现 `docs/gap-spec.md`：包容器与大小限制、严格 JSON、manifest 校验、
//! RFC 8785 规范化、Ed25519 签名与信任库。

pub mod container;
mod error;
pub mod jcs;
pub mod json;
pub mod manifest;
pub mod signature;
pub mod time;
pub mod trust;
pub mod version;

pub use container::PackageFiles;
pub use error::{AdaptError, Step};
pub use manifest::{Manifest, ParsedManifest};
pub use signature::{PublicKey, SecretKey, SignatureFile};
pub use trust::{BUILTIN_TRUSTED_KEYS, TrustDocument, TrustStore, TrustedKey};
pub use version::{TOOL_VERSION, Version};
