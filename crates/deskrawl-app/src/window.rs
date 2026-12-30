//! 窗口外壳（`docs/app-spec.md` 第 1.4 节）：tao 窗口 + wry（WebView2）。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use deskrawl_app::hotkey::HotkeyCapture;
use deskrawl_app::settings::{MAX_WINDOW_EDGE, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH};
use deskrawl_app::{
    App, AppError, Desktop, Settings, ShellStatus, WindowSettings, open_in_explorer,
};
use deskrawl_http::ShutdownHandle;
use serde_json::json;
use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop, EventLoopProxy};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::{Icon, Window, WindowBuilder};
use wry::{NewWindowResponse, WebContext, WebViewBuilder};

use crate::icon;
use crate::shell::{Capture, Hotkeys, TrayAction, create_tray};
use crate::steam_login::LoginWindow;

/// 窗口标题。
pub const TITLE: &str = "deskrawl_auto";

/// 未安装 WebView2 运行时的说明。
pub const WEBVIEW2_MISSING: &str = "未检测到 Microsoft Edge WebView2 运行时，无法显示助手窗口。\n\n\
     请从微软官方下载页安装“Evergreen”运行时后重新启动：\n\
     https://developer.microsoft.com/microsoft-edge/webview2/";

/// 发往窗口事件循环的事件。
#[derive(Debug, Clone, Copy)]
pub enum UserEvent {
    /// 另一个实例或 `POST /api/v1/window/activate` 请求把窗口置前。
    Activate,
    /// 本机服务已停止（例如收到 `POST /api/v1/shutdown`），窗口随之关闭。
    ServerStopped,
    /// 托盘菜单项或托盘图标单击。
    Tray(TrayAction),
    /// 全局热键按下（热键 ID）。
    Hotkey(u32),
    /// settings 已改变，重新注册老板键。
    SettingsChanged,
    /// 打开（或置前）Steam 登录窗口。
    OpenSteamLogin,
    /// 关闭 Steam 登录窗口（退出登录时）。
    CloseSteamLogin,
}

/// WebView2 运行时是否可用。
pub fn webview2_available() -> bool {
    wry::webview_version().is_ok()
}

/// 桌面集成：窗口模式下可以把窗口置前、捕获组合键；无窗口模式下都不可以。
pub struct ShellDesktop {
    proxy: Option<EventLoopProxy<UserEvent>>,
    capture: Arc<Capture>,
    webview_data: Option<PathBuf>,
}

impl ShellDesktop {
    /// 窗口模式。
    pub fn windowed(
        proxy: EventLoopProxy<UserEvent>,
        capture: Arc<Capture>,
        webview_data: PathBuf,
    ) -> Self {
        Self {
            proxy: Some(proxy),
            capture,
            webview_data: Some(webview_data),
        }
    }

    /// `--no-window` 模式：没有托盘，不注册热键。
    pub fn headless() -> Self {
        Self {
            proxy: None,
            capture: Arc::default(),
            webview_data: None,
        }
    }
}

impl Desktop for ShellDesktop {
    fn open_folder(&self, path: &Path) -> Result<(), String> {
        open_in_explorer(path)
    }

    fn activate_window(&self) -> bool {
        self.proxy
            .as_ref()
            .is_some_and(|proxy| proxy.send_event(UserEvent::Activate).is_ok())
    }

    fn settings_changed(&self, _settings: &Settings) {
        if let Some(proxy) = &self.proxy {
            let _ = proxy.send_event(UserEvent::SettingsChanged);
        }
    }

    fn capture_hotkey(&self, timeout: Duration) -> HotkeyCapture {
        if self.proxy.is_none() {
            return HotkeyCapture::NoWindow;
        }
        self.capture.run(timeout)
    }

    fn open_steam_login(&self) -> Result<(), String> {
        let proxy = self
            .proxy
            .as_ref()
            .ok_or_else(|| "无窗口模式下不能打开 Steam 登录窗口".to_owned())?;
        proxy
            .send_event(UserEvent::OpenSteamLogin)
            .map_err(|_| "窗口已关闭".to_owned())
    }

    fn close_steam_login(&self) {
        if let Some(proxy) = &self.proxy {
            let _ = proxy.send_event(UserEvent::CloseSteamLogin);
        }
    }

    fn clear_webview_cache(&self) -> Option<Result<usize, String>> {
        let dir = self.webview_data.as_ref()?;
        Some(deskrawl_app::clear_webview2_disk_cache(dir))
    }
}

/// 窗口参数。
pub struct WindowOptions {
    /// 本机服务端口。
    pub port: u16,
    /// 上次保存的位置与大小。
    pub saved: WindowSettings,
    /// WebView2 用户数据目录。
    pub webview_data: PathBuf,
    /// Steam 登录窗口独立的 WebView2 用户数据目录。
    pub steam_webview_data: PathBuf,
    /// 本机服务的异步运行时（托盘菜单发起连接、刷新等操作时使用）。
    pub runtime: tokio::runtime::Handle,
    /// 组合键捕获状态（捕获时忽略老板键）。
    pub capture: Arc<Capture>,
}

fn show(window: &Window) {
    window.set_visible(true);
    if window.is_minimized() {
        window.set_minimized(false);
    }
    window.set_focus();
}

fn toggle(window: &Window) {
    if window.is_visible() && !window.is_minimized() {
        window.set_visible(false);
    } else {
        show(window);
    }
}

/// 执行托盘菜单中的游戏操作；失败（例如有操作进行中）时记一条操作日志。
fn tray_operation(app: &Arc<App>, runtime: &tokio::runtime::Handle, action: TrayAction) {
    let _guard = runtime.enter();
    let (name, result): (&str, Result<(), AppError>) = match action {
        TrayAction::Connect => ("连接游戏", app.start_connect(None).map(drop)),
        TrayAction::Disconnect => ("断开", app.disconnect()),
        TrayAction::Refresh => ("刷新快照", app.start_refresh().map(drop)),
        TrayAction::Toggle | TrayAction::Quit => return,
    };
    if let Err(error) = result {
        app.log(
            "shell",
            "tray_action_failed",
            format!("托盘菜单“{name}”未执行：{error}"),
            json!({ "action": name }),
        );
    }
}

/// 最近一次“正常”（非最大化、非最小化）状态下的位置与大小，用于关闭时保存。
struct Geometry {
    position: Option<PhysicalPosition<i32>>,
    size: LogicalSize<f64>,
}

impl Geometry {
    fn observe(&mut self, window: &Window) {
        if window.is_maximized() || window.is_minimized() {
            return;
        }
        if let Ok(position) = window.outer_position() {
            self.position = Some(position);
        }
        self.size = window.inner_size().to_logical(window.scale_factor());
    }

    fn settings(&self, maximized: bool) -> WindowSettings {
        WindowSettings {
            x: self.position.map(|p| p.x),
            y: self.position.map(|p| p.y),
            width: clamp_edge(self.size.width, MIN_WINDOW_WIDTH),
            height: clamp_edge(self.size.height, MIN_WINDOW_HEIGHT),
            maximized,
            close_to_tray: true,
        }
    }
}

fn clamp_edge(value: f64, min: u32) -> u32 {
    let rounded = value
        .round()
        .clamp(f64::from(min), f64::from(MAX_WINDOW_EDGE));
    // 已限制在 u32 可表示的范围内。
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let edge = rounded as u32;
    edge
}

/// 保存的位置是否仍落在某个显示器上（以标题栏附近的一点判断），避免窗口出现在已断开的显示器上。
fn position_visible(event_loop: &EventLoop<UserEvent>, x: i32, y: i32) -> bool {
    let probe_x = i64::from(x) + 64;
    let probe_y = i64::from(y) + 16;
    event_loop.available_monitors().any(|monitor| {
        let origin = monitor.position();
        let size = monitor.size();
        let left = i64::from(origin.x);
        let top = i64::from(origin.y);
        (left..left + i64::from(size.width)).contains(&probe_x)
            && (top..top + i64::from(size.height)).contains(&probe_y)
    })
}

/// 创建窗口并运行事件循环，直到窗口关闭或服务停止。返回前已保存窗口位置并触发服务退出。
pub fn run(
    mut event_loop: EventLoop<UserEvent>,
    options: WindowOptions,
    app: &Arc<App>,
    shutdown: &ShutdownHandle,
) -> Result<()> {
    let saved = options.saved;
    let mut builder = WindowBuilder::new()
        .with_title(TITLE)
        .with_inner_size(LogicalSize::new(saved.width, saved.height))
        .with_min_inner_size(LogicalSize::new(MIN_WINDOW_WIDTH, MIN_WINDOW_HEIGHT))
        .with_maximized(saved.maximized)
        .with_window_icon(Icon::from_rgba(icon::rgba(), icon::SIZE, icon::SIZE).ok());
    if let (Some(x), Some(y)) = (saved.x, saved.y)
        && position_visible(&event_loop, x, y)
    {
        builder = builder.with_position(PhysicalPosition::new(x, y));
    }
    let window = builder.build(&event_loop).context("无法创建窗口")?;

    let origin = format!("http://127.0.0.1:{}/", options.port);
    let allowed = origin.clone();
    let mut context = WebContext::new(Some(options.webview_data));
    let webview = WebViewBuilder::new_with_web_context(&mut context)
        .with_url(origin)
        .with_navigation_handler(move |url| url.starts_with(&allowed))
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_devtools(cfg!(debug_assertions))
        .build(&window)
        .context("无法创建 WebView2 视图")?;

    let mut geometry = Geometry {
        position: saved
            .x
            .zip(saved.y)
            .map(|(x, y)| PhysicalPosition::new(x, y)),
        size: LogicalSize::new(f64::from(saved.width), f64::from(saved.height)),
    };
    geometry.observe(&window);

    let save = |geometry: &Geometry, window: &Window| {
        if let Err(error) = app.save_window(geometry.settings(window.is_maximized())) {
            eprintln!("无法保存窗口位置：{error}");
        }
    };

    let (tray, tray_error) = match create_tray(event_loop.create_proxy()) {
        Ok(tray) => (Some(tray), None),
        Err(reason) => {
            app.log("shell", "tray_failed", reason.clone(), json!({}));
            (None, Some(reason))
        }
    };
    let mut hotkeys = Hotkeys::new(event_loop.create_proxy());
    let report = |hotkeys: &Hotkeys| {
        app.set_shell_status(ShellStatus {
            window: true,
            tray: tray.is_some(),
            tray_error: tray_error.clone(),
            hotkey: hotkeys.binding(),
            hotkey_registered: hotkeys.registered(),
            hotkey_error: hotkeys.error(),
        });
    };
    let register = |hotkeys: &mut Hotkeys| {
        let before = hotkeys.error();
        hotkeys.apply(app.settings().toggle_hotkey());
        if let Some(reason) = hotkeys.error().filter(|e| before.as_ref() != Some(e)) {
            app.log(
                "shell",
                "hotkey_failed",
                reason,
                json!({ "hotkey": hotkeys.binding() }),
            );
        }
        report(hotkeys);
    };
    register(&mut hotkeys);

    let mut login: Option<LoginWindow> = None;
    let close_login = |login: &mut Option<LoginWindow>| {
        if login.take().is_some() {
            app.steam_login_closed();
        }
    };
    let mut next_tray_refresh = std::time::Instant::now();

    event_loop.run_return(|event, target, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                window_id, event, ..
            } if login.as_ref().is_some_and(|l| l.id() == window_id) => {
                if matches!(event, WindowEvent::CloseRequested) {
                    close_login(&mut login);
                }
            }
            Event::WindowEvent { event, .. } => match event {
                WindowEvent::CloseRequested => {
                    save(&geometry, &window);
                    if app.settings().window.close_to_tray {
                        if tray.is_some() {
                            window.set_visible(false);
                        } else {
                            window.set_minimized(true);
                        }
                    } else {
                        shutdown.trigger();
                        *control_flow = ControlFlow::Exit;
                    }
                }
                WindowEvent::Moved(_) | WindowEvent::Resized(_) => geometry.observe(&window),
                _ => {}
            },
            Event::UserEvent(UserEvent::Activate) => show(&window),
            Event::UserEvent(UserEvent::ServerStopped) => {
                save(&geometry, &window);
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(UserEvent::Tray(TrayAction::Toggle)) => toggle(&window),
            Event::UserEvent(UserEvent::Tray(TrayAction::Quit)) => {
                save(&geometry, &window);
                shutdown.trigger();
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(UserEvent::Tray(action)) => {
                tray_operation(app, &options.runtime, action);
            }
            Event::UserEvent(UserEvent::Hotkey(id)) => {
                if !options.capture.active() && hotkeys.is_toggle(id) {
                    toggle(&window);
                }
            }
            Event::UserEvent(UserEvent::SettingsChanged) => {
                register(&mut hotkeys);
                if app.offline() && login.is_some() {
                    close_login(&mut login);
                }
            }
            Event::UserEvent(UserEvent::OpenSteamLogin) => match &login {
                Some(window) => window.focus(),
                None => match LoginWindow::open(target, options.steam_webview_data.clone()) {
                    Ok(window) => login = Some(window),
                    Err(error) => app.steam_login_unavailable(&format!("{error:#}")),
                },
            },
            Event::UserEvent(UserEvent::CloseSteamLogin) => close_login(&mut login),
            _ => {}
        }
        if let Some(window) = &mut login {
            if window.poll(app) {
                close_login(&mut login);
            } else if *control_flow == ControlFlow::Wait {
                *control_flow = ControlFlow::WaitUntil(window.next_poll());
            }
        }
        if let Some(handle) = &tray {
            let now = std::time::Instant::now();
            if now >= next_tray_refresh {
                let (game_line, managed_line) = app.tray_summary();
                handle.update_summary(&game_line, &managed_line);
                next_tray_refresh = now + Duration::from_secs(2);
            }
            if *control_flow == ControlFlow::Wait {
                *control_flow = ControlFlow::WaitUntil(next_tray_refresh);
            } else if let ControlFlow::WaitUntil(deadline) = *control_flow
                && next_tray_refresh < deadline
            {
                *control_flow = ControlFlow::WaitUntil(next_tray_refresh);
            }
        }
    });
    close_login(&mut login);
    hotkeys.clear();
    drop(tray);
    drop(webview);
    Ok(())
}
