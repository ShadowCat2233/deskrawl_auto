//! `deskrawl_auto`：桌面助手可执行文件（`docs/app-spec.md` 第 1 节）。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cli;
mod icon;
mod instance;
mod shell;
mod steam_login;
mod window;

use deskrawl_app::sys;

use std::env;
use std::ffi::OsString;
use std::io::{self, ErrorKind, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::thread;

use anyhow::{Context, Result, anyhow};
use clap::Parser;
use deskrawl_app::{App, AppParts, Desktop, GameReader, ITEM_CATALOG_CACHE, UPDATE_DIR, routes};
use deskrawl_http::{BoundServer, HttpError, Server, ServerConfig};
use deskrawl_steam::SteamConfig;
use deskrawl_store::{DataDir, Store, StoreError};
use deskrawl_updater::semver::Version;
use deskrawl_updater::{Network, Updater, UpdaterConfig};
use tao::event_loop::{EventLoop, EventLoopBuilder};

use crate::cli::Cli;
use crate::shell::Capture;
use crate::window::{ShellDesktop, UserEvent, WindowOptions};

/// 用法错误的退出码（与 clap 一致）。
const EXIT_USAGE: u8 = 2;

/// WebView2 用户数据目录（位于数据目录的 `runtime` 下，丢失无害）。
const WEBVIEW2_DIR: &str = "webview2";

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            sys::attach_parent_console();
            let _ = error.print();
            return ExitCode::from(if error.use_stderr() { EXIT_USAGE } else { 0 });
        }
    };
    if cli.no_window {
        sys::attach_parent_console();
    }
    let windowed = !cli.no_window;
    match run(cli) {
        Ok(code) => code,
        Err(error) => {
            report(windowed, &describe(&error));
            ExitCode::FAILURE
        }
    }
}

/// 输出错误：总是写标准错误；窗口模式下没有可见的控制台，另外弹出对话框。
fn report(windowed: bool, message: &str) {
    eprintln!("错误：{message}");
    if windowed {
        sys::error_box(window::TITLE, message);
    }
}

/// 错误链拼成一行；库错误的 Display 往往已包含其来源，重复的部分只保留一次。
fn describe(error: &anyhow::Error) -> String {
    let mut text = String::new();
    for cause in error.chain() {
        let part = cause.to_string();
        if text.contains(&part) {
            continue;
        }
        if !text.is_empty() {
            text.push('：');
        }
        text.push_str(&part);
    }
    text
}

fn run(cli: Cli) -> Result<ExitCode> {
    let windowed = !cli.no_window;
    let data_dir = DataDir::resolve(cli.data_dir.as_deref())?;
    let event_name = instance::event_name(data_dir.root())
        .context("无法确定单实例事件名（数据目录无法访问）")?;
    let lock = match data_dir.lock() {
        Ok(lock) => lock,
        Err(StoreError::AlreadyLocked { .. }) => {
            return Ok(activate_existing(&event_name, windowed));
        }
        Err(other) => return Err(other.into()),
    };

    if windowed && !window::webview2_available() {
        report(windowed, window::WEBVIEW2_MISSING);
        return Ok(ExitCode::FAILURE);
    }
    let event_loop: Option<EventLoop<UserEvent>> =
        windowed.then(|| EventLoopBuilder::with_user_event().build());
    let proxy = event_loop.as_ref().map(EventLoop::create_proxy);

    let listener_proxy = proxy.clone();
    let _listener = instance::listen(event_name, move || match &listener_proxy {
        Some(proxy) => {
            let _ = proxy.send_event(UserEvent::Activate);
        }
        None => print_line("收到另一个实例的启动请求；当前为 --no-window 模式，没有窗口可激活。"),
    })
    .context("无法创建单实例事件")?;

    let store = Store::open(data_dir.clone())?;
    let server = bind(cli.port)?;
    let port = server.local_port();
    let shutdown = server.shutdown_handle();
    let capture = Arc::new(Capture::default());
    let desktop: Arc<dyn Desktop> = Arc::new(match &proxy {
        Some(proxy) => ShellDesktop::windowed(
            proxy.clone(),
            Arc::clone(&capture),
            data_dir.runtime_dir().join(WEBVIEW2_DIR),
        ),
        None => ShellDesktop::headless(),
    });
    let backend = GameReader::new(
        cli.game_dir.clone(),
        data_dir.runtime_dir().join(ITEM_CATALOG_CACHE),
    );
    let updater = Updater::new(UpdaterConfig {
        current: Version::parse(env!("CARGO_PKG_VERSION")).context("当前版本号无效")?,
        update_dir: data_dir.runtime_dir().join(UPDATE_DIR),
        network: Network::github()?,
    });
    let executable = env::current_exe().ok();
    let app = App::new(AppParts {
        store,
        backend: Arc::new(backend),
        desktop,
        shutdown: shutdown.clone(),
        offline: cli.offline,
        updater,
        executable: executable.clone(),
        steam: SteamConfig::official(env!("CARGO_PKG_VERSION"))?,
        executor: Some(Arc::new(deskrawl_app::Win32Executor::new())),
    })?;
    let server = server.with_api(routes::router(Arc::clone(&app)));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("无法启动异步运行时")?;

    let served = match event_loop {
        None => {
            print_line(&format!("http://127.0.0.1:{port}/"));
            serve(&runtime, &app, server)
        }
        Some(event_loop) => {
            let stopped = proxy;
            let server_app = Arc::clone(&app);
            let handle = runtime.handle().clone();
            let server_thread = thread::Builder::new()
                .name("http-server".to_owned())
                .spawn(move || {
                    let result = serve(&runtime, &server_app, server);
                    if let Some(proxy) = stopped {
                        let _ = proxy.send_event(UserEvent::ServerStopped);
                    }
                    result
                })
                .context("无法启动本机服务线程")?;
            let options = WindowOptions {
                port,
                saved: app.settings().window,
                webview_data: data_dir.runtime_dir().join(WEBVIEW2_DIR),
                steam_webview_data: data_dir.steam_webview_dir(),
                runtime: handle,
                capture,
            };
            let shown = window::run(event_loop, options, &app, &shutdown);
            shutdown.trigger();
            let served = server_thread
                .join()
                .map_err(|_| anyhow!("本机服务线程异常结束"))?;
            shown?;
            served
        }
    };
    let restart = app.restart_requested();
    drop(app);
    drop(_listener);
    drop(lock);
    served?;
    if restart {
        // 单实例锁已释放，新进程可以取得它。
        let program = executable.context("无法确定当前可执行文件，不能重新启动")?;
        let args: Vec<OsString> = env::args_os().skip(1).collect();
        deskrawl_updater::restart(&program, &args)?;
    }
    Ok(ExitCode::SUCCESS)
}

/// 运行本机服务直到退出；定时刷新、自动检查更新与服务共享同一个运行时。
fn serve(runtime: &tokio::runtime::Runtime, app: &Arc<App>, server: BoundServer) -> Result<()> {
    runtime.block_on(async {
        app.spawn_monitor();
        app.spawn_update_checker();
        app.spawn_adapt_checker();
        app.spawn_auto_organize();
        app.spawn_skill_preset_watcher();
        app.spawn_leftover_cleanup();
        server.serve().await
    })?;
    Ok(())
}

/// 数据目录已被占用：通知已运行的实例并以 0 退出；通知失败时以 1 退出。
fn activate_existing(event_name: &str, windowed: bool) -> ExitCode {
    match instance::signal(event_name) {
        Ok(()) => {
            if !windowed {
                print_line("助手已在运行，已通知现有实例。");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            report(
                windowed,
                &format!("助手已在运行（无法通知现有实例：{error}）。"),
            );
            ExitCode::FAILURE
        }
    }
}

fn bind(port: u16) -> Result<BoundServer> {
    Server::bind(ServerConfig {
        port,
        version: env!("CARGO_PKG_VERSION").to_owned(),
    })
    .map_err(|error| match error {
        HttpError::Bind { port, source }
            if matches!(
                source.kind(),
                ErrorKind::AddrInUse | ErrorKind::PermissionDenied
            ) =>
        {
            anyhow!(
                "端口 {port} 已被其他程序占用或被系统保留，助手无法启动。\
                 请关闭占用该端口的程序，或用 --port 指定其他端口（{source}）。"
            )
        }
        other => other.into(),
    })
}

/// 打印一行并立即刷新；标准输出可能是管道，读取方按行等待。
fn print_line(text: &str) {
    let mut stdout = io::stdout().lock();
    let _ = writeln!(stdout, "{text}");
    let _ = stdout.flush();
}
