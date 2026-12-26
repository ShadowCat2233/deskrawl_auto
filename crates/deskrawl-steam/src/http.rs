//! HTTPS 客户端、重定向策略与全局限速（`docs/steam-spec.md` 第 1 节）。

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::Url;
use reqwest::redirect::{Action, Attempt, Policy};
use rustls::pki_types::CertificateDer;
use tokio::sync::Mutex;

use crate::error::SteamError;

/// 唯一允许的请求主机。
pub const STEAM_HOST: &str = "steamcommunity.com";
/// 正式地址。
pub const STEAM_BASE: &str = "https://steamcommunity.com/";
/// 全局最小请求间隔。
pub const MIN_INTERVAL: Duration = Duration::from_secs(3);
/// 收到 429 后的退避时长。
pub const BACKOFF: Duration = Duration::from_secs(60);
/// 最多跟随的（同主机）重定向次数。
pub const MAX_REDIRECTS: usize = 3;
/// 单次请求总超时。
pub const TIMEOUT: Duration = Duration::from_secs(30);

/// TLS 信任来源。
#[derive(Debug, Clone, Default)]
pub enum TlsRoots {
    /// 系统证书验证（正式使用）。
    #[default]
    Platform,
    /// 只信任给定的根证书（测试中的本地 HTTPS 服务器）。
    Only(Vec<CertificateDer<'static>>),
}

/// 重定向策略：
/// - 不是 HTTPS 或主机不是 `steamcommunity.com`：报错，不跟随；
/// - 同主机、路径以 `/login` 开头：停止，把 3xx 响应交给调用方判定为会话失效；
/// - 其余同主机重定向最多跟随 [`MAX_REDIRECTS`] 次。
///
/// 错误信息不含目标地址（可能含 SteamID）。
fn redirect(attempt: Attempt<'_>) -> Action {
    let url = attempt.url();
    let same_host = url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case(STEAM_HOST));
    if !same_host {
        return attempt.error("目标不是 steamcommunity.com 的 HTTPS 地址");
    }
    if url.path().starts_with("/login") {
        return attempt.stop();
    }
    if attempt.previous().len() > MAX_REDIRECTS {
        return attempt.error("重定向次数过多");
    }
    attempt.follow()
}

pub(crate) fn build_client(
    user_agent: &str,
    roots: &TlsRoots,
    resolve: &[(String, SocketAddr)],
) -> Result<reqwest::Client, String> {
    use rustls_platform_verifier::BuilderVerifierExt;

    // 与 deskrawl-updater 相同：aws-lc-rs 的许可证不在 deny.toml 允许范围内，仍用 ring。
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS 配置失败：{e}"))?;
    let tls = match roots {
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
        .timeout(TIMEOUT)
        .user_agent(user_agent);
    for (host, addr) in resolve {
        builder = builder.resolve(host, *addr);
    }
    builder
        .build()
        .map_err(|e| format!("无法创建 HTTPS 客户端：{e}"))
}

/// 基础地址必须是 `https://steamcommunity.com[:端口]/`，不含用户名、密码、查询与片段。
pub(crate) fn check_base(base: &Url) -> Result<(), String> {
    let ok = base.scheme() == "https"
        && base
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case(STEAM_HOST))
        && base.username().is_empty()
        && base.password().is_none()
        && base.path() == "/"
        && base.query().is_none()
        && base.fragment().is_none();
    if ok {
        Ok(())
    } else {
        Err("Steam 基础地址必须是 https://steamcommunity.com/".to_owned())
    }
}

/// 网络错误的简短说明；不含请求地址。
pub(crate) fn describe(error: reqwest::Error) -> SteamErrorKind {
    if error.is_redirect() {
        return SteamErrorKind::Redirect;
    }
    let error = error.without_url();
    let kind = if error.is_timeout() {
        "超时"
    } else if error.is_connect() {
        "无法连接"
    } else {
        "请求失败"
    };
    let mut text = kind.to_owned();
    let mut source = std::error::Error::source(&error);
    while let Some(inner) = source {
        let part = inner.to_string();
        if !text.contains(&part) {
            text.push('：');
            text.push_str(&part);
        }
        source = inner.source();
    }
    SteamErrorKind::Network(text)
}

pub(crate) enum SteamErrorKind {
    Redirect,
    Network(String),
}

impl SteamErrorKind {
    pub(crate) fn into_error(self, endpoint: &'static str) -> SteamError {
        match self {
            Self::Redirect => SteamError::Redirect,
            Self::Network(reason) => SteamError::Network { endpoint, reason },
        }
    }
}

/// 全局限速：相邻请求至少间隔 `interval`；收到 429 后 `backoff` 内直接拒绝。
#[derive(Debug)]
pub(crate) struct Limiter {
    interval: Duration,
    backoff: Duration,
    state: Mutex<LimiterState>,
}

#[derive(Debug, Default)]
struct LimiterState {
    next_allowed: Option<Instant>,
    backoff_until: Option<Instant>,
}

impl Limiter {
    pub(crate) fn new(interval: Duration, backoff: Duration) -> Self {
        Self {
            interval,
            backoff,
            state: Mutex::new(LimiterState::default()),
        }
    }

    /// 等到可以发送下一个请求；退避期内返回 [`SteamError::RateLimited`]。
    ///
    /// 持锁等待，因此并发调用按顺序逐个放行。
    pub(crate) async fn acquire(&self) -> Result<(), SteamError> {
        let mut state = self.state.lock().await;
        let now = Instant::now();
        if let Some(until) = state.backoff_until {
            if until > now {
                return Err(rate_limited(until - now));
            }
            state.backoff_until = None;
        }
        if let Some(next) = state.next_allowed
            && next > now
        {
            tokio::time::sleep(next - now).await;
        }
        state.next_allowed = Some(Instant::now() + self.interval);
        Ok(())
    }

    /// 收到 429：开始退避，返回对应错误。
    pub(crate) async fn throttled(&self) -> SteamError {
        let mut state = self.state.lock().await;
        state.backoff_until = Some(Instant::now() + self.backoff);
        rate_limited(self.backoff)
    }

    /// 退避剩余时间；不在退避期时为 `None`。
    pub(crate) async fn backoff_remaining(&self) -> Option<Duration> {
        let state = self.state.lock().await;
        let now = Instant::now();
        state.backoff_until.filter(|&u| u > now).map(|u| u - now)
    }
}

fn rate_limited(remaining: Duration) -> SteamError {
    let secs = remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0);
    SteamError::RateLimited {
        retry_after: secs.max(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_must_be_steamcommunity_root() {
        assert!(check_base(&Url::parse(STEAM_BASE).unwrap()).is_ok());
        assert!(check_base(&Url::parse("https://steamcommunity.com:8443/").unwrap()).is_ok());
        for bad in [
            "http://steamcommunity.com/",
            "https://store.steampowered.com/",
            "https://steamcommunity.com.evil.example/",
            "https://u@steamcommunity.com/",
            "https://steamcommunity.com/market/",
            "https://steamcommunity.com/?a=1",
        ] {
            assert!(check_base(&Url::parse(bad).unwrap()).is_err(), "{bad}");
        }
    }

    #[test]
    fn client_builds_with_both_trust_modes() {
        assert!(build_client("deskrawl_auto/0.0.0", &TlsRoots::Platform, &[]).is_ok());
        assert!(build_client("deskrawl_auto/0.0.0", &TlsRoots::Only(Vec::new()), &[]).is_ok());
    }

    #[tokio::test]
    async fn limiter_spaces_requests_and_backs_off() {
        let limiter = Limiter::new(Duration::from_millis(150), Duration::from_millis(300));
        let start = Instant::now();
        limiter.acquire().await.unwrap();
        limiter.acquire().await.unwrap();
        limiter.acquire().await.unwrap();
        assert!(start.elapsed() >= Duration::from_millis(300));

        assert!(limiter.backoff_remaining().await.is_none());
        let err = limiter.throttled().await;
        assert!(matches!(err, SteamError::RateLimited { retry_after: 1 }));
        assert!(matches!(
            limiter.acquire().await,
            Err(SteamError::RateLimited { .. })
        ));
        assert!(limiter.backoff_remaining().await.is_some());
        tokio::time::sleep(Duration::from_millis(350)).await;
        limiter.acquire().await.unwrap();
    }

    #[test]
    fn rate_limited_rounds_up() {
        assert!(matches!(
            rate_limited(Duration::from_millis(59_001)),
            SteamError::RateLimited { retry_after: 60 }
        ));
        assert!(matches!(
            rate_limited(BACKOFF),
            SteamError::RateLimited { retry_after: 60 }
        ));
    }
}
