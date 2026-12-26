//! GitHub Releases 的 `releases/latest` 响应与资产选择（`docs/m9-spec.md` 第 1.2 节）。

use semver::Version;
use serde::Deserialize;

use crate::error::UpdateError;

/// 校验和文件名。
pub const SUMS_ASSET: &str = "SHA256SUMS";
/// 校验和签名文件名。
pub const SIGNATURE_ASSET: &str = "SHA256SUMS.sig";
/// 更新说明保留的最大字符数。
pub const MAX_NOTES_CHARS: usize = 20_000;

/// 发布包 zip 的文件名。
pub fn zip_asset_name(version: &Version) -> String {
    format!("{}.zip", bundle_name(version))
}

/// 发布包目录名（zip 内的顶层目录）。
pub fn bundle_name(version: &Version) -> String {
    format!("deskrawl_auto-{version}-windows-x64")
}

/// 解析 `owner/name`：owner 为 1–39 个字母、数字或连字符（不以连字符开头或结尾），
/// name 为 1–100 个字母、数字、`.`、`_` 或 `-`，且不是 `.` 或 `..`。
pub fn parse_repository(text: &str) -> Result<(&str, &str), String> {
    let (owner, name) = text
        .split_once('/')
        .ok_or_else(|| format!("{text:?} 应为 owner/name"))?;
    let owner_ok = (1..=39).contains(&owner.len())
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !owner.starts_with('-')
        && !owner.ends_with('-');
    if !owner_ok {
        return Err(format!(
            "owner {owner:?} 应为 1–39 个字母、数字或连字符，且不以连字符开头或结尾"
        ));
    }
    let name_ok = (1..=100).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && name != "."
        && name != "..";
    if !name_ok {
        return Err(format!(
            "name {name:?} 应为 1–100 个字母、数字、点、下划线或连字符"
        ));
    }
    Ok((owner, name))
}

#[derive(Debug, Deserialize)]
struct RawRelease {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<RawAsset>,
}

#[derive(Debug, Deserialize)]
struct RawAsset {
    name: String,
    size: u64,
    browser_download_url: String,
}

/// 一个发布资产。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    /// 文件名。
    pub name: String,
    /// GitHub 报告的字节数。
    pub size: u64,
    /// 下载地址（`browser_download_url`）。
    pub url: String,
}

/// 可安装的新版本：三个资产齐全。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// 版本号。
    pub version: Version,
    /// 更新说明（发布正文，截断到 [`MAX_NOTES_CHARS`]）。
    pub notes: String,
    /// 发布时间（RFC 3339，GitHub 提供）。
    pub published_at: Option<String>,
    /// 发布包 zip。
    pub zip: Asset,
    /// `SHA256SUMS`。
    pub sums: Asset,
    /// `SHA256SUMS.sig`。
    pub signature: Asset,
}

/// 一次检查的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    /// 没有比当前更新的正式版本；`latest` 为最新正式版本（仓库没有发布时为 `None`）。
    UpToDate {
        /// 最新正式版本。
        latest: Option<Version>,
    },
    /// 有可安装的新版本。
    Available(Candidate),
    /// 有新版本，但不可安装（缺少资产或资产过大）。
    Unavailable {
        /// 新版本号。
        version: Version,
        /// 中文原因。
        reason: String,
    },
}

/// 由 `releases/latest` 的响应体判断是否有可安装的新版本。
pub fn evaluate_release(
    body: &[u8],
    current: &Version,
    max_asset_bytes: u64,
) -> Result<CheckOutcome, UpdateError> {
    let raw: RawRelease = serde_json::from_slice(body)
        .map_err(|e| UpdateError::InvalidRelease(format!("无法解析发布信息：{e}")))?;
    if raw.draft || raw.prerelease {
        return Ok(CheckOutcome::UpToDate { latest: None });
    }
    let tag = raw.tag_name.strip_prefix('v').unwrap_or(&raw.tag_name);
    let version = Version::parse(tag).map_err(|e| {
        UpdateError::InvalidRelease(format!("标签 {:?} 不是语义化版本：{e}", raw.tag_name))
    })?;
    if !version.pre.is_empty() || !version.build.is_empty() || version <= *current {
        return Ok(CheckOutcome::UpToDate {
            latest: (version.pre.is_empty() && version.build.is_empty()).then_some(version),
        });
    }
    let zip_name = zip_asset_name(&version);
    let find = |name: &str| raw.assets.iter().find(|a| a.name == name);
    let mut missing = Vec::new();
    let mut chosen = Vec::new();
    for name in [zip_name.as_str(), SUMS_ASSET, SIGNATURE_ASSET] {
        match find(name) {
            Some(asset) => chosen.push(Asset {
                name: asset.name.clone(),
                size: asset.size,
                url: asset.browser_download_url.clone(),
            }),
            None => missing.push(name),
        }
    }
    if !missing.is_empty() {
        return Ok(CheckOutcome::Unavailable {
            version,
            reason: format!("该版本不可安装：缺少资产 {}", missing.join("、")),
        });
    }
    if let Some(big) = chosen.iter().find(|a| a.size > max_asset_bytes) {
        return Ok(CheckOutcome::Unavailable {
            version,
            reason: format!(
                "该版本不可安装：资产 {} 为 {} 字节，超过上限 {max_asset_bytes} 字节",
                big.name, big.size
            ),
        });
    }
    let mut assets = chosen.into_iter();
    let (Some(zip), Some(sums), Some(signature)) = (assets.next(), assets.next(), assets.next())
    else {
        return Err(UpdateError::InvalidRelease("资产列表不完整".to_owned()));
    };
    Ok(CheckOutcome::Available(Candidate {
        version,
        notes: raw
            .body
            .unwrap_or_default()
            .chars()
            .take(MAX_NOTES_CHARS)
            .collect(),
        published_at: raw.published_at,
        zip,
        sums,
        signature,
    }))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const LIMIT: u64 = 64 * 1024 * 1024;

    fn release(tag: &str, names: &[&str]) -> Vec<u8> {
        let assets: Vec<_> = names
            .iter()
            .map(|n| json!({"name": n, "size": 10, "browser_download_url": format!("https://github.com/o/r/releases/download/{tag}/{n}")}))
            .collect();
        serde_json::to_vec(&json!({
            "tag_name": tag, "name": "x", "body": "说明", "draft": false, "prerelease": false,
            "published_at": "2026-12-25T00:00:00Z", "assets": assets, "extra": 1
        }))
        .unwrap()
    }

    fn current() -> Version {
        Version::new(0, 1, 0)
    }

    #[test]
    fn repository_names() {
        assert_eq!(parse_repository("a-b/c.d_e").unwrap(), ("a-b", "c.d_e"));
        for bad in [
            "", "a", "a/", "/b", "a/b/c", "-a/b", "a-/b", "a/..", "a/.", "a b/c", "a/c d",
        ] {
            assert!(parse_repository(bad).is_err(), "{bad}");
        }
        assert!(parse_repository(&format!("{}/b", "a".repeat(40))).is_err());
    }

    #[test]
    fn newer_release_with_all_assets_is_available() {
        let body = release(
            "v0.2.0",
            &[
                "deskrawl_auto-0.2.0-windows-x64.zip",
                "SHA256SUMS",
                "SHA256SUMS.sig",
            ],
        );
        let CheckOutcome::Available(candidate) =
            evaluate_release(&body, &current(), LIMIT).unwrap()
        else {
            panic!("应为可安装");
        };
        assert_eq!(candidate.version, Version::new(0, 2, 0));
        assert_eq!(candidate.notes, "说明");
        assert_eq!(candidate.zip.name, "deskrawl_auto-0.2.0-windows-x64.zip");
        assert_eq!(candidate.signature.name, "SHA256SUMS.sig");
    }

    #[test]
    fn older_equal_and_prerelease_versions_are_ignored() {
        for tag in ["v0.1.0", "0.0.9", "v0.2.0-beta.1"] {
            let outcome = evaluate_release(&release(tag, &[]), &current(), LIMIT).unwrap();
            assert!(matches!(outcome, CheckOutcome::UpToDate { .. }), "{tag}");
        }
        let mut draft: serde_json::Value = serde_json::from_slice(&release("v9.0.0", &[])).unwrap();
        draft["draft"] = json!(true);
        let outcome =
            evaluate_release(&serde_json::to_vec(&draft).unwrap(), &current(), LIMIT).unwrap();
        assert_eq!(outcome, CheckOutcome::UpToDate { latest: None });
        assert!(evaluate_release(&release("latest", &[]), &current(), LIMIT).is_err());
        assert!(evaluate_release(b"[]", &current(), LIMIT).is_err());
    }

    #[test]
    fn missing_or_oversized_assets_make_the_release_unavailable() {
        let body = release(
            "v0.2.0",
            &["deskrawl_auto-0.2.0-windows-x64.zip", "SHA256SUMS"],
        );
        match evaluate_release(&body, &current(), LIMIT).unwrap() {
            CheckOutcome::Unavailable { reason, .. } => assert!(reason.contains("SHA256SUMS.sig")),
            other => panic!("{other:?}"),
        }
        let body = release(
            "v0.2.0",
            &[
                "deskrawl_auto-0.2.0-windows-x64.zip",
                "SHA256SUMS",
                "SHA256SUMS.sig",
            ],
        );
        match evaluate_release(&body, &current(), 5).unwrap() {
            CheckOutcome::Unavailable { reason, .. } => assert!(reason.contains("超过上限")),
            other => panic!("{other:?}"),
        }
    }
}
