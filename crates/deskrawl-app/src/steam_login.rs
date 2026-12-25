//! Steam 登录窗口（`docs/steam-spec.md` 第 2 节）：独立的 tao 窗口 + wry 视图，使用单独的
//! WebView2 用户数据目录（数据目录 `runtime/steam-webview/`），只打开 Steam 官方登录页。
//!
//! 窗口内不注入脚本、不与助手页面通信；账号、密码与令牌只由用户在官方页面中输入。窗口每秒经
//! WebView2 的 Cookie 管理器（wry 的公开接口）读取一次 `steamcommunity.com` 的 Cookie，两个会话
//! Cookie 都出现后交给应用保存并关闭窗口。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use deskrawl_app::{App, CookieSource, LoginPoll};
use tao::dpi::LogicalSize;
use tao::event_loop::EventLoopWindowTarget;
use tao::window::{Icon, Window, WindowBuilder, WindowId};
use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder};

use crate::icon;
use crate::window::UserEvent;

/// 打开的官方登录页。
pub const LOGIN_URL: &str = "https://steamcommunity.com/login/home/";
/// 读取 Cookie 的地址。
const COOKIE_URL: &str = "https://steamcommunity.com/";
/// 登录窗口内允许导航到的主机（只允许 HTTPS、默认端口）。
pub const ALLOWED_HOSTS: [&str; 4] = [
    "steamcommunity.com",
    "store.steampowered.com",
    "login.steampowered.com",
    "help.steampowered.com",
];
/// Cookie 轮询间隔。
pub const POLL_INTERVAL: Duration = Duration::from_secs(1);
const TITLE: &str = "登录 Steam（官方页面）— deskrawl_auto";

/// 登录窗口内的导航是否允许：`https://` + 白名单主机（可带 `:443`），不允许用户信息部分。
pub fn navigation_allowed(url: &str) -> bool {
    if url == "about:blank" {
        return true;
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return false;
    }
    let host = authority.strip_suffix(":443").unwrap_or(authority);
    ALLOWED_HOSTS
        .iter()
        .any(|allowed| host.eq_ignore_ascii_case(allowed))
}

struct WebViewCookies<'a>(&'a WebView);

impl CookieSource for WebViewCookies<'_> {
    fn steam_cookies(&self) -> Result<Vec<(String, String)>, String> {
        self.0
            .cookies_for_url(COOKIE_URL)
            .map(|cookies| {
                cookies
                    .iter()
                    .map(|c| (c.name().to_owned(), c.value().to_owned()))
                    .collect()
            })
            // wry 的错误文本不含 Cookie 内容。
            .map_err(|error| error.to_string())
    }
}

/// 打开中的登录窗口。
pub struct LoginWindow {
    // 视图先于窗口与上下文释放。
    webview: WebView,
    window: Window,
    _context: WebContext,
    next_poll: Instant,
}

impl LoginWindow {
    /// 创建窗口并打开官方登录页。
    pub fn open(target: &EventLoopWindowTarget<UserEvent>, data: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&data).context("无法创建 Steam 登录窗口的数据目录")?;
        let window = WindowBuilder::new()
            .with_title(TITLE)
            .with_inner_size(LogicalSize::new(960.0, 760.0))
            .with_window_icon(Icon::from_rgba(icon::rgba(), icon::SIZE, icon::SIZE).ok())
            .build(target)
            .context("无法创建 Steam 登录窗口")?;
        let mut context = WebContext::new(Some(data));
        let webview = WebViewBuilder::new_with_web_context(&mut context)
            .with_url(LOGIN_URL)
            .with_navigation_handler(|url| navigation_allowed(&url))
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_devtools(false)
            .build(&window)
            .context("无法创建 Steam 登录视图")?;
        Ok(Self {
            webview,
            window,
            _context: context,
            next_poll: Instant::now() + POLL_INTERVAL,
        })
    }

    /// 窗口 ID（区分主窗口与登录窗口的事件）。
    pub fn id(&self) -> WindowId {
        self.window.id()
    }

    /// 置前。
    pub fn focus(&self) {
        self.window.set_visible(true);
        if self.window.is_minimized() {
            self.window.set_minimized(false);
        }
        self.window.set_focus();
    }

    /// 下一次轮询的时间。
    pub fn next_poll(&self) -> Instant {
        self.next_poll
    }

    /// 到时间时读取一次 Cookie；返回 `true` 表示登录完成、窗口应关闭。
    pub fn poll(&mut self, app: &App) -> bool {
        if Instant::now() < self.next_poll {
            return false;
        }
        self.next_poll = Instant::now() + POLL_INTERVAL;
        matches!(
            app.poll_steam_login(&WebViewCookies(&self.webview)),
            LoginPoll::LoggedIn
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_official_https_hosts_are_allowed() {
        for ok in [
            LOGIN_URL,
            "https://steamcommunity.com/",
            "https://STEAMCOMMUNITY.com:443/id/x",
            "https://login.steampowered.com/jwt/finalizelogin",
            "https://store.steampowered.com/login/transfer",
            "https://help.steampowered.com/wizard/HelpWithLogin",
            "about:blank",
        ] {
            assert!(navigation_allowed(ok), "{ok}");
        }
        for bad in [
            "http://steamcommunity.com/",
            "https://steamcommunity.com.evil.example/",
            "https://evil.example/?u=https://steamcommunity.com/",
            "https://steamcommunity.com@evil.example/",
            "https://steamcommunity.com:8443/",
            "https://evilsteamcommunity.com/",
            "steam://openurl/x",
            "javascript:alert(1)",
            "file:///C:/",
            "http://127.0.0.1:1/",
        ] {
            assert!(!navigation_allowed(bad), "{bad}");
        }
    }
}
