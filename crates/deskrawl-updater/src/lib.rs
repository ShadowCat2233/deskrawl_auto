//! deskrawl_auto 的更新器（`docs/m9-spec.md` 第 1 节）。
//!
//! - [`Updater::check`]：请求 GitHub `releases/latest`，按语义化版本比较，确认三个资产齐全；
//! - [`Updater::prepare`]：下载资产到 `<数据目录>\runtime\update\<版本>\`，用内置发布公钥验证
//!   `SHA256SUMS.sig`，核对 zip 的 SHA-256，解压到暂存目录；
//! - [`install_files`]：替换可执行文件所在目录中的文件，失败时按相反顺序恢复；
//! - [`restart`] 与 [`remove_leftovers`]：重启与清理上一版本留下的文件。
//!
//! 离线（`offline = true`）或未设置仓库时，检查与下载都直接返回错误，不发出任何请求。
//! [`Network::github`] 是唯一的正式配置；[`Network`] 的字段是普通的库参数，只供测试把请求
//! 指向本地 HTTPS 服务器、注入一次性的测试公钥，命令行与设置都无法修改它们。
//!
//! ```no_run
//! use deskrawl_updater::{CheckOutcome, Network, Updater, UpdaterConfig};
//! # async fn run() -> Result<(), deskrawl_updater::UpdateError> {
//! let updater = Updater::new(UpdaterConfig {
//!     current: semver::Version::new(0, 1, 0),
//!     update_dir: r"C:\data\runtime\update".into(),
//!     network: Network::github()?,
//! });
//! if let CheckOutcome::Available(candidate) = updater.check("owner/name", false).await? {
//!     let prepared = updater.prepare(&candidate, false).await?;
//!     println!("{} 个文件待安装", prepared.files.len());
//! }
//! # Ok(())
//! # }
//! ```

pub mod archive;
mod error;
pub mod github;
pub mod http;
pub mod install;
pub mod release;
pub mod sums;

use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use semver::Version;

pub use error::UpdateError;
pub use github::{Asset, Candidate, CheckOutcome, parse_repository};
pub use http::TlsRoots;
pub use install::{Installed, install_files, remove_leftovers, restart};
pub use release::{RELEASE_KEY_ID, RELEASE_PUBLIC_KEY, ReleaseKey};
pub use reqwest::Url;
pub use semver;

use crate::error::io_error;
use crate::http::ClientOptions;

/// GitHub REST API 地址。
pub const GITHUB_API: &str = "https://api.github.com";
/// 单个资产的大小上限。
pub const MAX_ASSET_BYTES: u64 = 64 * 1024 * 1024;
/// 暂存目录名（位于 `<更新目录>\<版本>\` 下）。
pub const STAGING_DIR: &str = "staging";

/// 网络与信任参数。正式使用 [`Network::github`]。
#[derive(Debug, Clone)]
pub struct Network {
    /// API 根地址。
    pub api_base: Url,
    /// 验证 `SHA256SUMS.sig` 的公钥。
    pub release_key: ReleaseKey,
    /// TLS 信任来源。
    pub roots: TlsRoots,
    /// 固定的主机名解析。
    pub resolve: Vec<(String, SocketAddr)>,
}

impl Network {
    /// 正式配置：`api.github.com`、内置发布公钥、系统证书验证、系统 DNS。
    pub fn github() -> Result<Self, UpdateError> {
        Ok(Self {
            api_base: Url::parse(GITHUB_API)
                .map_err(|e| UpdateError::InvalidRelease(e.to_string()))?,
            release_key: ReleaseKey::builtin().map_err(UpdateError::Signature)?,
            roots: TlsRoots::Platform,
            resolve: Vec::new(),
        })
    }
}

/// 更新器配置。
#[derive(Debug, Clone)]
pub struct UpdaterConfig {
    /// 当前版本。
    pub current: Version,
    /// 下载目录根（`<数据目录>\runtime\update`）。
    pub update_dir: PathBuf,
    /// 网络与信任参数。
    pub network: Network,
}

/// 已下载、已验证、已解压的新版本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    /// 版本号。
    pub version: Version,
    /// 资产所在目录 `<更新目录>\<版本>`。
    pub dir: PathBuf,
    /// 暂存目录。
    pub staging: PathBuf,
    /// 暂存目录中的文件名（按名称排序）。
    pub files: Vec<String>,
}

/// 更新器。本身不保存检查结果，状态由调用方管理。
#[derive(Debug, Clone)]
pub struct Updater {
    config: UpdaterConfig,
}

impl Updater {
    /// 用给定配置创建更新器。
    pub fn new(config: UpdaterConfig) -> Self {
        Self { config }
    }

    /// 当前版本。
    pub fn current(&self) -> &Version {
        &self.config.current
    }

    /// `User-Agent`：只含产品名与版本。
    pub fn user_agent(&self) -> String {
        format!("deskrawl_auto/{}", self.config.current)
    }

    fn client(&self) -> Result<reqwest::Client, UpdateError> {
        http::client(&ClientOptions {
            user_agent: self.user_agent(),
            roots: self.config.network.roots.clone(),
            resolve: self.config.network.resolve.clone(),
        })
        .map_err(|reason| UpdateError::Network {
            url: self.config.network.api_base.to_string(),
            reason,
        })
    }

    /// 检查 `repository`（`owner/name`）的最新正式版本。离线或仓库为空时不发出请求。
    pub async fn check(
        &self,
        repository: &str,
        offline: bool,
    ) -> Result<CheckOutcome, UpdateError> {
        if offline {
            return Err(UpdateError::Offline);
        }
        if repository.is_empty() {
            return Err(UpdateError::NotConfigured);
        }
        let (owner, name) = parse_repository(repository).map_err(UpdateError::InvalidRepository)?;
        let url = self
            .config
            .network
            .api_base
            .join(&format!("repos/{owner}/{name}/releases/latest"))
            .map_err(|e| UpdateError::InvalidRepository(e.to_string()))?;
        let client = self.client()?;
        let body = tokio::time::timeout(http::TOTAL_TIMEOUT, http::get_api(&client, &url))
            .await
            .map_err(|_| UpdateError::Timeout(http::TOTAL_TIMEOUT.as_secs()))??;
        match body {
            None => Ok(CheckOutcome::UpToDate { latest: None }),
            Some(body) => github::evaluate_release(&body, &self.config.current, MAX_ASSET_BYTES),
        }
    }

    /// 下载并验证 `candidate`，解压到暂存目录。离线时不发出请求。
    ///
    /// 验证顺序：发布签名、zip 的 SHA-256、zip 条目。任何一步失败都返回中文原因，已下载的文件
    /// 保留在 `<更新目录>\<版本>\` 中供用户检查。
    pub async fn prepare(
        &self,
        candidate: &Candidate,
        offline: bool,
    ) -> Result<Prepared, UpdateError> {
        if offline {
            return Err(UpdateError::Offline);
        }
        if !candidate.version.pre.is_empty()
            || !candidate.version.build.is_empty()
            || candidate.version <= self.config.current
        {
            return Err(UpdateError::InvalidRelease(format!(
                "拒绝安装非正式版或非更高版本（目标 {}，当前 {}）",
                candidate.version, self.config.current
            )));
        }
        let expected_zip = github::zip_asset_name(&candidate.version);
        if candidate.sums.name != github::SUMS_ASSET
            || candidate.signature.name != github::SIGNATURE_ASSET
            || candidate.zip.name != expected_zip
        {
            return Err(UpdateError::InvalidRelease(
                "候选版本的资产文件名与预期不符".to_owned(),
            ));
        }
        let version = candidate.version.clone();
        let dir = self.config.update_dir.join(version.to_string());
        fs::create_dir_all(&dir).map_err(io_error(&dir))?;
        let client = self.client()?;
        const MAX_SUMS_BYTES: u64 = 64 * 1024;
        const MAX_SIG_BYTES: u64 = 4 * 1024;
        let downloads = async {
            self.fetch_asset(&client, &candidate.sums, &dir, MAX_SUMS_BYTES)
                .await?;
            self.fetch_asset(&client, &candidate.signature, &dir, MAX_SIG_BYTES)
                .await?;
            self.fetch_asset(&client, &candidate.zip, &dir, MAX_ASSET_BYTES)
                .await?;
            Ok::<(), UpdateError>(())
        };
        tokio::time::timeout(http::TOTAL_TIMEOUT, downloads)
            .await
            .map_err(|_| UpdateError::Timeout(http::TOTAL_TIMEOUT.as_secs()))??;
        self.verify_and_extract(candidate, &dir)
    }

    async fn fetch_asset(
        &self,
        client: &reqwest::Client,
        asset: &Asset,
        dir: &Path,
        max_bytes: u64,
    ) -> Result<(), UpdateError> {
        if asset.size > max_bytes {
            return Err(UpdateError::TooLarge {
                name: asset.name.clone(),
                size: asset.size,
                limit: max_bytes,
            });
        }
        let url = http::check_download_url(&asset.url).map_err(UpdateError::InvalidRelease)?;
        http::download(client, &url, &asset.name, &dir.join(&asset.name), max_bytes).await?;
        Ok(())
    }

    fn verify_and_extract(
        &self,
        candidate: &Candidate,
        dir: &Path,
    ) -> Result<Prepared, UpdateError> {
        let read = |name: &str| {
            let path = dir.join(name);
            fs::read(&path).map_err(io_error(&path))
        };
        let sums = read(&candidate.sums.name)?;
        let signature = read(&candidate.signature.name)?;
        self.config
            .network
            .release_key
            .verify_file(&sums, &signature)
            .map_err(UpdateError::Signature)?;
        let expected = sums::expected_digest(&sums, &candidate.zip.name)?;
        let zip_path = dir.join(&candidate.zip.name);
        let actual = sums::file_digest(&zip_path)?;
        if actual != expected {
            return Err(UpdateError::Hash(format!(
                "{} 的 SHA-256 为 {actual}，SHA256SUMS 中记录的是 {expected}",
                candidate.zip.name
            )));
        }
        let staging = dir.join(STAGING_DIR);
        let files = archive::extract_bundle(
            &zip_path,
            &github::bundle_name(&candidate.version),
            &staging,
        )?;
        Ok(Prepared {
            version: candidate.version.clone(),
            dir: dir.to_path_buf(),
            staging,
            files,
        })
    }

    /// 把 [`Prepared`] 安装到 `install_dir`（当前可执行文件所在目录）。
    pub fn install(
        &self,
        prepared: &Prepared,
        install_dir: &Path,
    ) -> Result<Installed, UpdateError> {
        if !prepared.version.pre.is_empty()
            || !prepared.version.build.is_empty()
            || prepared.version <= self.config.current
        {
            return Err(UpdateError::InvalidRelease(format!(
                "拒绝降级或安装非正式版（目标 {}，当前 {}）",
                prepared.version, self.config.current
            )));
        }
        install_files(
            &prepared.staging,
            &prepared.files,
            install_dir,
            &self.config.current,
            &prepared.version,
        )
    }
}
