//! 适配包来源（`docs/gap-spec.md` 第 7 节）：`file:<zip>`、`dir:<目录>`、`https://...`。
//!
//! 远程来源只在调用方显式调用 [`PackageSource::fetch`] 或 [`fetch_https`] 时联网；下载内容
//! 只保存在内存中。

use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use reqwest::{StatusCode, Url};

use crate::container::MAX_PACKAGE_BYTES;
use crate::error::{AdaptError, Step, io_error};
use crate::verify::PackageInput;
use crate::version::TOOL_VERSION;

/// 远程下载的总超时。
pub const HTTPS_TIMEOUT: Duration = Duration::from_secs(30);

/// 远程请求的 User-Agent：只含产品名与版本，不含任何设备或客户端标识。
pub fn user_agent() -> String {
    format!("deskrawl_auto/{TOOL_VERSION}")
}

/// 一个适配包来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackageSource {
    /// 本地 zip 文件。
    File(PathBuf),
    /// 已解开的包目录。
    Dir(PathBuf),
    /// HTTPS URL。
    Https(Url),
}

impl PackageSource {
    /// 解析带前缀的来源：`file:<路径>`、`dir:<路径>` 或 `https://...`。
    pub fn parse(text: &str) -> Result<Self, AdaptError> {
        let invalid = |reason: &str| AdaptError::InvalidSource {
            text: text.to_owned(),
            reason: reason.to_owned(),
        };
        if let Some(path) = text.strip_prefix("file:") {
            if path.is_empty() {
                return Err(invalid("缺少 zip 路径"));
            }
            return Ok(Self::File(PathBuf::from(path)));
        }
        if let Some(path) = text.strip_prefix("dir:") {
            if path.is_empty() {
                return Err(invalid("缺少目录路径"));
            }
            return Ok(Self::Dir(PathBuf::from(path)));
        }
        if has_scheme(text, "https") {
            return parse_https(text).map(Self::Https);
        }
        if has_scheme(text, "http") {
            return Err(invalid("远程来源只接受 HTTPS"));
        }
        Err(invalid("需要 file:、dir: 前缀或 https:// URL"))
    }

    /// 命令行参数：带前缀时按 [`PackageSource::parse`]，否则视为本地路径，
    /// 已存在的目录按目录来源处理，其余按 zip 文件处理。
    pub fn from_cli_arg(text: &str) -> Result<Self, AdaptError> {
        let prefixed = text.starts_with("file:")
            || text.starts_with("dir:")
            || has_scheme(text, "https")
            || has_scheme(text, "http");
        if prefixed {
            return Self::parse(text);
        }
        if text.is_empty() {
            return Err(AdaptError::InvalidSource {
                text: String::new(),
                reason: "路径为空".to_owned(),
            });
        }
        let path = PathBuf::from(text);
        Ok(if path.is_dir() {
            Self::Dir(path)
        } else {
            Self::File(path)
        })
    }

    /// 是否需要联网。
    pub fn is_remote(&self) -> bool {
        matches!(self, Self::Https(_))
    }

    /// 读取本地来源；远程来源返回参数错误（请用 [`PackageSource::fetch`]）。
    pub fn read_local(&self) -> Result<PackageInput, AdaptError> {
        match self {
            Self::File(path) => read_zip_file(path).map(PackageInput::Zip),
            Self::Dir(path) => Ok(PackageInput::Dir(path.clone())),
            Self::Https(url) => Err(AdaptError::InvalidArgument {
                reason: format!("{url} 是远程来源，需要显式联网读取"),
            }),
        }
    }

    /// 读取任意来源，远程来源按第 7 节限制下载。
    pub async fn fetch(&self) -> Result<PackageInput, AdaptError> {
        match self {
            Self::Https(url) => fetch_https(url).await.map(PackageInput::Zip),
            local => local.read_local(),
        }
    }
}

impl fmt::Display for PackageSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(path) => write!(f, "file:{}", path.display()),
            Self::Dir(path) => write!(f, "dir:{}", path.display()),
            Self::Https(url) => write!(f, "{url}"),
        }
    }
}

fn has_scheme(text: &str, scheme: &str) -> bool {
    text.len() > scheme.len()
        && text.is_char_boundary(scheme.len())
        && text[..scheme.len()].eq_ignore_ascii_case(scheme)
        && text[scheme.len()..].starts_with("://")
}

fn parse_https(text: &str) -> Result<Url, AdaptError> {
    let invalid = |reason: String| AdaptError::InvalidSource {
        text: text.to_owned(),
        reason,
    };
    let url = Url::parse(text).map_err(|e| invalid(format!("URL 无法解析：{e}")))?;
    if url.scheme() != "https" {
        return Err(invalid("远程来源只接受 HTTPS".to_owned()));
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(invalid("URL 缺少主机名".to_owned()));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid("URL 不得包含用户名或密码".to_owned()));
    }
    Ok(url)
}

/// 读取本地 zip：先按文件大小检查第 1 节的整包上限，读取时再限制一次，防止文件在检查后变大。
pub fn read_zip_file(path: &Path) -> Result<Vec<u8>, AdaptError> {
    let file = File::open(path).map_err(io_error(path))?;
    let metadata = file.metadata().map_err(io_error(path))?;
    if !metadata.is_file() {
        return Err(AdaptError::InvalidSource {
            text: path.display().to_string(),
            reason: "不是普通文件".to_owned(),
        });
    }
    if metadata.len() > MAX_PACKAGE_BYTES {
        return Err(too_large(metadata.len()));
    }
    let mut bytes = Vec::new();
    file.take(MAX_PACKAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error(path))?;
    if bytes.len() as u64 > MAX_PACKAGE_BYTES {
        return Err(too_large(bytes.len() as u64));
    }
    Ok(bytes)
}

fn too_large(size: u64) -> AdaptError {
    AdaptError::rejected(
        Step::Container,
        format!("整包大小 {size} 字节超过上限 {MAX_PACKAGE_BYTES} 字节"),
    )
}

/// 有上限的接收缓冲：超过上限立即失败，不再继续接收。
#[derive(Debug)]
pub struct LimitedBuffer {
    limit: u64,
    data: Vec<u8>,
}

impl LimitedBuffer {
    /// 创建上限为 `limit` 字节的缓冲。
    pub fn new(limit: u64) -> Self {
        Self {
            limit,
            data: Vec::new(),
        }
    }

    /// 追加一段数据；累计超过上限时返回已接收（含本段）的字节数。
    pub fn push(&mut self, chunk: &[u8]) -> Result<(), u64> {
        let total = self.data.len() as u64 + chunk.len() as u64;
        if total > self.limit {
            return Err(total);
        }
        self.data.extend_from_slice(chunk);
        Ok(())
    }

    /// 取出全部数据。
    pub fn into_inner(self) -> Vec<u8> {
        self.data
    }
}

/// 检查响应状态：只接受 200；3xx 表示跳转，按第 7 节拒绝。
pub fn check_status(status: StatusCode) -> Result<(), String> {
    if status == StatusCode::OK {
        Ok(())
    } else if status.is_redirection() {
        Err(format!(
            "服务器要求跳转（HTTP {}），远程来源禁止跳转",
            status.as_u16()
        ))
    } else {
        Err(format!("服务器返回 HTTP {}", status.as_u16()))
    }
}

fn client() -> Result<reqwest::Client, String> {
    use rustls_platform_verifier::BuilderVerifierExt;

    // ring 提供者因不支持后量子密钥交换被标记为弃用；aws-lc-rs 含 OpenSSL 许可证，
    // 不在 deny.toml 允许的许可证内，因此仍用 ring。
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS 配置失败：{e}"))?
        .with_platform_verifier()
        .map_err(|e| format!("无法加载系统证书验证器：{e}"))?
        .with_no_client_auth();
    reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .timeout(HTTPS_TIMEOUT)
        .user_agent(user_agent())
        .build()
        .map_err(|e| format!("无法创建 HTTPS 客户端：{e}"))
}

/// 下载远程包：只接受 HTTPS，禁止跳转，响应不超过 16 MiB，总超时 30 秒，
/// 除 User-Agent 外不发送任何标识。超过大小上限按第 1 步拒绝。
pub async fn fetch_https(url: &Url) -> Result<Vec<u8>, AdaptError> {
    let network = |reason: String| AdaptError::Network {
        url: url.to_string(),
        reason,
    };
    if url.scheme() != "https" {
        return Err(AdaptError::InvalidSource {
            text: url.to_string(),
            reason: "远程来源只接受 HTTPS".to_owned(),
        });
    }
    let client = client().map_err(network)?;
    let mut response = client
        .get(url.clone())
        .send()
        .await
        .map_err(|e| network(describe(&e)))?;
    check_status(response.status()).map_err(network)?;
    if let Some(length) = response.content_length()
        && length > MAX_PACKAGE_BYTES
    {
        return Err(too_large(length));
    }
    let mut buffer = LimitedBuffer::new(MAX_PACKAGE_BYTES);
    while let Some(chunk) = response.chunk().await.map_err(|e| network(describe(&e)))? {
        buffer.push(&chunk).map_err(too_large)?;
    }
    Ok(buffer.into_inner())
}

fn describe(error: &reqwest::Error) -> String {
    let kind = if error.is_timeout() {
        "超时（30 秒）"
    } else if error.is_connect() {
        "无法连接"
    } else if error.is_redirect() {
        "禁止跳转"
    } else {
        "请求失败"
    };
    let mut text = kind.to_owned();
    let mut source = std::error::Error::source(error);
    while let Some(inner) = source {
        text.push('：');
        text.push_str(&inner.to_string());
        source = inner.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sources() {
        assert_eq!(
            PackageSource::parse("file:C:\\a b\\p.zip").unwrap(),
            PackageSource::File(PathBuf::from("C:\\a b\\p.zip"))
        );
        assert_eq!(
            PackageSource::parse("dir:pkg").unwrap(),
            PackageSource::Dir(PathBuf::from("pkg"))
        );
        let https = PackageSource::parse("HTTPS://example.com/p.zip").unwrap();
        assert!(https.is_remote());
        assert_eq!(https.to_string(), "https://example.com/p.zip");
        for bad in [
            "http://example.com/p.zip",
            "https://user:pw@example.com/p.zip",
            "https://user@example.com/p.zip",
            "https://",
            "ftp://example.com/p.zip",
            "file:",
            "dir:",
            "p.zip",
            "",
        ] {
            assert!(
                matches!(
                    PackageSource::parse(bad),
                    Err(AdaptError::InvalidSource { .. })
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn cli_arguments_fall_back_to_paths() {
        let dir = std::env::temp_dir();
        let text = dir.display().to_string();
        assert_eq!(
            PackageSource::from_cli_arg(&text).unwrap(),
            PackageSource::Dir(dir.clone())
        );
        let zip = dir.join("deskrawl-adapt-does-not-exist.zip");
        assert_eq!(
            PackageSource::from_cli_arg(&zip.display().to_string()).unwrap(),
            PackageSource::File(zip)
        );
        assert!(PackageSource::from_cli_arg("http://example.com/x").is_err());
        assert!(PackageSource::from_cli_arg("").is_err());
    }

    #[test]
    fn local_zip_size_limit_is_step_one() {
        let dir = std::env::temp_dir().join(format!("deskrawl-adapt-src-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let big = dir.join("big.zip");
        let file = File::create(&big).unwrap();
        file.set_len(MAX_PACKAGE_BYTES + 1).unwrap();
        drop(file);
        let error = PackageSource::File(big.clone()).read_local().unwrap_err();
        assert_eq!(error.step(), Some(Step::Container));
        let small = dir.join("small.zip");
        std::fs::write(&small, b"PK").unwrap();
        assert!(matches!(
            PackageSource::File(small).read_local(),
            Ok(PackageInput::Zip(bytes)) if bytes == b"PK"
        ));
        assert!(matches!(
            PackageSource::File(dir.join("missing.zip")).read_local(),
            Err(AdaptError::Io { .. })
        ));
        assert!(matches!(
            PackageSource::File(dir.clone()).read_local(),
            Err(AdaptError::InvalidSource { .. }) | Err(AdaptError::Io { .. })
        ));
        let remote = PackageSource::parse("https://example.com/p.zip").unwrap();
        assert!(matches!(
            remote.read_local(),
            Err(AdaptError::InvalidArgument { .. })
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn limited_buffer_and_status_rules() {
        let mut buffer = LimitedBuffer::new(4);
        buffer.push(b"ab").unwrap();
        buffer.push(b"cd").unwrap();
        assert_eq!(buffer.push(b"e"), Err(5));
        assert_eq!(buffer.into_inner(), b"abcd");
        assert!(check_status(StatusCode::OK).is_ok());
        for status in [301, 302, 307, 308] {
            let error = check_status(StatusCode::from_u16(status).unwrap()).unwrap_err();
            assert!(error.contains("禁止跳转"), "{error}");
        }
        assert!(check_status(StatusCode::NOT_FOUND).is_err());
        assert!(check_status(StatusCode::NO_CONTENT).is_err());
        assert_eq!(user_agent(), format!("deskrawl_auto/{TOOL_VERSION}"));
    }

    #[test]
    fn https_client_builds_and_non_tls_server_fails_as_network_error() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = tokio::spawn(async move {
                use tokio::io::AsyncWriteExt;
                if let Ok((mut stream, _)) = listener.accept().await {
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await;
                }
            });
            let url = Url::parse(&format!("https://127.0.0.1:{port}/p.zip")).unwrap();
            let error = fetch_https(&url).await.unwrap_err();
            assert!(matches!(error, AdaptError::Network { .. }), "{error}");
            server.abort();
        });
    }
}
