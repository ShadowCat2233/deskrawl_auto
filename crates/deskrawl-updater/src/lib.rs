//! deskrawl_auto 的更新器（`docs/m9-spec.md` 第 1 节）。
//!
//! 本 crate 提供发布签名（`docs/app-spec.md` 第 4 节）的签名与验证，供更新器与
//! `deskrawl-adapt release-sign` / `release-verify` 共用。

pub mod release;

pub use release::{RELEASE_KEY_ID, RELEASE_PUBLIC_KEY, ReleaseKey};
