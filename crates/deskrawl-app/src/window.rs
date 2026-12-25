//! 窗口外壳（`docs/app-spec.md` 第 1.4 节）：tao 窗口 + wry（WebView2）。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use deskrawl_app::settings::{MAX_WINDOW_EDGE, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH};
use deskrawl_app::{App, Desktop, WindowSettings, open_in_explorer};
use deskrawl_http::ShutdownHandle;
use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop, EventLoopProxy};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::{Icon, Window, WindowBuilder};
use wry::{NewWindowResponse, WebContext, WebViewBuilder};

use crate::icon;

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
}

/// WebView2 运行时是否可用。
pub fn webview2_available() -> bool {
    wry::webview_version().is_ok()
}

/// 桌面集成：窗口模式下可以把窗口置前；无窗口模式下不可以。
pub struct ShellDesktop {
    proxy: Option<EventLoopProxy<UserEvent>>,
}

impl ShellDesktop {
    /// 窗口模式。
    pub fn windowed(proxy: EventLoopProxy<UserEvent>) -> Self {
        Self { proxy: Some(proxy) }
    }

    /// `--no-window` 模式。
    pub fn headless() -> Self {
        Self { proxy: None }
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
}

/// 窗口参数。
pub struct WindowOptions {
    /// 本机服务端口。
    pub port: u16,
    /// 上次保存的位置与大小。
    pub saved: WindowSettings,
    /// WebView2 用户数据目录。
    pub webview_data: PathBuf,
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
            close_to_tray: false,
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
    app: &App,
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

    event_loop.run_return(|event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent { event, .. } => match event {
                WindowEvent::CloseRequested => {
                    save(&geometry, &window);
                    shutdown.trigger();
                    *control_flow = ControlFlow::Exit;
                }
                WindowEvent::Moved(_) | WindowEvent::Resized(_) => geometry.observe(&window),
                _ => {}
            },
            Event::UserEvent(UserEvent::Activate) => {
                window.set_visible(true);
                if window.is_minimized() {
                    window.set_minimized(false);
                }
                window.set_focus();
            }
            Event::UserEvent(UserEvent::ServerStopped) => {
                save(&geometry, &window);
                *control_flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
    drop(webview);
    Ok(())
}
