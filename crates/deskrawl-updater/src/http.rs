//! HTTPS 客户端（`docs/m9-spec.md` 第 1.2 节的限制）：只用 HTTPS，只跟随指向允许主机的
//! HTTPS 重定向，最多 5 次；不带 Cookie 与设备标识，`User-Agent` 为 `deskrawl_auto/<版本>`；
//! 不读取系统代理设置。

use std::fs::{self, File};
use std::io::Write;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{ACCEPT, HeaderMap, HeaderValue};
use reqwest::redirect::{Attempt, Policy};
use reqwest::{StatusCode, Url};
use rustls::pki_types::CertificateDer;

use crate::error::{UpdateError, io_error};

/// 允许的下载与重定向目标主机。
pub const ALLOWED_HOSTS: [&str; 3] = [
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
/// 最多跟随的重定向次数。
pub const MAX_REDIRECTS: usize = 5;
/// 单次检查或单次下载的总超时。
pub const TOTAL_TIMEOUT: Duration = Duration::from_secs(120);
/// `releases/latest` 响应体的上限。
pub const MAX_API_BYTES: u64 = 1024 * 1024;

/// 主机是否在允许列表中（比较时不区分大小写）。
pub fn host_allowed(host: &str) -> bool {
    ALLOWED_HOSTS.iter().any(|h| h.eq_ignore_ascii_case(host))
}

/// 下载地址：必须是 HTTPS、主机在允许列表中、不含用户名与密码。
pub fn check_download_url(text: &str) -> Result<Url, String> {
    let url = Url::parse(text).map_err(|e| format!("下载地址 {text:?} 无法解析：{e}"))?;
    if url.scheme() != "https" {
        return Err(format!("下载地址 {text:?} 不是 HTTPS"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(format!("下载地址 {text:?} 含有用户名或密码"));
    }
    match url.host_str() {
        Some(host) if host_allowed(host) => Ok(url),
        _ => Err(format!("下载地址 {text:?} 的主机不在允许列表中")),
    }
}

fn redirect(attempt: Attempt<'_>) -> reqwest::redirect::Action {
    if attempt.previous().len() > MAX_REDIRECTS {
        return attempt.error(format!("重定向超过 {MAX_REDIRECTS} 次"));
    }
    let url = attempt.url();
    let host = url.host_str().unwrap_or("");
    if url.scheme() != "https" {
        let text = format!("拒绝重定向到非 HTTPS 地址 {url}");
        return attempt.error(text);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return attempt.error("拒绝重定向到含有用户名或密码的地址".to_owned());
    }
    if !host_allowed(host) {
        let text = format!("拒绝重定向到不在允许列表中的主机 {host}");
        return attempt.error(text);
    }
    attempt.follow()
}

/// TLS 信任来源。
#[derive(Debug, Clone, Default)]
pub enum TlsRoots {
    /// 系统证书验证（正式使用）。
    #[default]
    Platform,
    /// 只信任给定的根证书（测试中的本地 HTTPS 服务器）。
    Only(Vec<CertificateDer<'static>>),
}

/// 建立客户端所需的参数。
#[derive(Debug, Clone)]
pub struct ClientOptions {
    /// `User-Agent`。
    pub user_agent: String,
    /// TLS 信任来源。
    pub roots: TlsRoots,
    /// 把主机名解析到固定地址（测试中指向本地服务器）。
    pub resolve: Vec<(String, SocketAddr)>,
}

pub(crate) fn client(options: &ClientOptions) -> Result<reqwest::Client, String> {
    use rustls_platform_verifier::BuilderVerifierExt;

    // ring 提供者因不支持后量子密钥交换被标记为弃用；aws-lc-rs 含 OpenSSL 许可证，
    // 不在 deny.toml 允许的许可证内，因此仍用 ring。
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS 配置失败：{e}"))?;
    let tls = match &options.roots {
        TlsRoots::Platform => builder
            .with_platform_verifier()
            .map_err(|e| format!("无法加载系统证书验证器：{e}"))?,
        TlsRoots::Only(certs) => {
            let mut store = rustls::RootCertStore::empty();
            for cert in certs {
                store
                    .add(cert.clone())
                    .map_err(|e| format!("无法加入根证书：{e}"))?;
            }
            builder.with_root_certificates(store)
        }
    }
    .with_no_client_auth();
    let mut builder = reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .https_only(true)
        .redirect(Policy::custom(redirect))
        .referer(false)
        .timeout(TOTAL_TIMEOUT)
        .user_agent(options.user_agent.clone());
    for (host, addr) in &options.resolve {
        builder = builder.resolve(host, *addr);
    }
    builder
        .build()
        .map_err(|e| format!("无法创建 HTTPS 客户端：{e}"))
}

pub(crate) fn describe(error: &reqwest::Error) -> String {
    let kind = if error.is_timeout() {
        "超时"
    } else if error.is_redirect() {
        "重定向被拒绝"
    } else if error.is_connect() {
        "无法连接"
    } else {
        "请求失败"
    };
    let mut text = kind.to_owned();
    let mut source = std::error::Error::source(error);
    while let Some(inner) = source {
        let part = inner.to_string();
        if !text.contains(&part) {
            text.push('：');
            text.push_str(&part);
        }
        source = inner.source();
    }
    text
}

fn network(url: &Url) -> impl Fn(String) -> UpdateError + '_ {
    move |reason| UpdateError::Network {
        url: url.to_string(),
        reason,
    }
}

/// GitHub API 的 JSON 请求。404 返回 `None`（仓库没有正式发布）。
pub(crate) async fn get_api(
    client: &reqwest::Client,
    url: &Url,
) -> Result<Option<Vec<u8>>, UpdateError> {
    let fail = network(url);
    let mut headers = HeaderMap::new();
    headers.insert(
        ACCEPT,
        HeaderValue::from_static("application/vnd.github+json"),
    );
    headers.insert(
        "X-GitHub-Api-Version",
        HeaderValue::from_static("2022-11-28"),
    );
    let mut response = client
        .get(url.clone())
        .headers(headers)
        .send()
        .await
        .map_err(|e| fail(describe(&e)))?;
    match response.status() {
        StatusCode::OK => {}
        StatusCode::NOT_FOUND => return Ok(None),
        other => return Err(fail(format!("服务器返回 HTTP {}", other.as_u16()))),
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| fail(describe(&e)))? {
        if (body.len() + chunk.len()) as u64 > MAX_API_BYTES {
            return Err(fail(format!("响应超过 {MAX_API_BYTES} 字节")));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Some(body))
}

/// 下载一个资产到 `dest`：先写 `<dest>.part`，完成后改名。超过 `limit` 时删除不完整的文件。
pub(crate) async fn download(
    client: &reqwest::Client,
    url: &Url,
    name: &str,
    dest: &Path,
    limit: u64,
) -> Result<u64, UpdateError> {
    let fail = network(url);
    let too_large = |size: u64| UpdateError::TooLarge {
        name: name.to_owned(),
        size,
        limit,
    };
    let mut response = client
        .get(url.clone())
        .header(ACCEPT, "application/octet-stream")
        .send()
        .await
        .map_err(|e| fail(describe(&e)))?;
    if response.status() != StatusCode::OK {
        return Err(fail(format!(
            "服务器返回 HTTP {}",
            response.status().as_u16()
        )));
    }
    if let Some(length) = response.content_length()
        && length > limit
    {
        return Err(too_large(length));
    }
    let part = dest.with_file_name(format!("{name}.part"));
    let mut file = File::create(&part).map_err(io_error(&part))?;
    let mut total = 0u64;
    let outcome = async {
        while let Some(chunk) = response.chunk().await.map_err(|e| fail(describe(&e)))? {
            total += chunk.len() as u64;
            if total > limit {
                return Err(too_large(total));
            }
            file.write_all(&chunk).map_err(io_error(&part))?;
        }
        file.sync_all().map_err(io_error(&part))
    }
    .await;
    drop(file);
    if let Err(error) = outcome {
        let _ = fs::remove_file(&part);
        return Err(error);
    }
    fs::rename(&part, dest).map_err(io_error(dest))?;
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_urls_are_restricted() {
        assert!(check_download_url("https://github.com/o/r/releases/download/v1/a.zip").is_ok());
        assert!(check_download_url("https://GitHub.com/a").is_ok());
        assert!(check_download_url("https://objects.githubusercontent.com/a").is_ok());
        for bad in [
            "http://github.com/a",
            "https://api.github.com/a",
            "https://evil.example/a",
            "https://github.com.evil.example/a",
            "https://user@github.com/a",
            "not a url",
        ] {
            assert!(check_download_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn client_builds_with_both_trust_modes() {
        let mut options = ClientOptions {
            user_agent: "deskrawl_auto/0.0.0".to_owned(),
            roots: TlsRoots::Platform,
            resolve: Vec::new(),
        };
        assert!(client(&options).is_ok());
        options.roots = TlsRoots::Only(Vec::new());
        assert!(client(&options).is_ok());
    }
}
