//! 可执行文件的单实例与启动行为（`docs/app-spec.md` 第 1.2、1.3 节），全部使用 `--no-window` 与临时数据目录。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use support::{TempDir, request};

const BIN: &str = env!("CARGO_BIN_EXE_deskrawl_auto");
const TIMEOUT: Duration = Duration::from_secs(60);

/// 测试结束（包括失败）时结束子进程。
struct Instance {
    child: Child,
    lines: Receiver<String>,
}

impl Instance {
    fn start(data_dir: &Path, port: u16) -> Self {
        let mut child = command(data_dir, port)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self { child, lines }
    }

    fn next_line(&self) -> String {
        self.lines.recv_timeout(TIMEOUT).expect("等待标准输出超时")
    }

    fn port(&self) -> u16 {
        let url = self.next_line();
        let port = url
            .strip_prefix("http://127.0.0.1:")
            .and_then(|rest| rest.strip_suffix('/'))
            .unwrap_or_else(|| panic!("首行不是首页地址：{url:?}"));
        port.parse().unwrap()
    }

    fn wait(&mut self) -> ExitStatus {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "进程未在时限内退出");
            thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn command(data_dir: &Path, port: u16) -> Command {
    let mut command = Command::new(BIN);
    command
        .arg("--no-window")
        .arg("--port")
        .arg(port.to_string())
        .arg("--data-dir")
        .arg(data_dir);
    command
}

fn run_to_end(data_dir: &Path, port: u16) -> Output {
    let mut child = command(data_dir, port)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + TIMEOUT;
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("进程未在时限内退出");
        }
        thread::sleep(Duration::from_millis(50));
    }
    child.wait_with_output().unwrap()
}

fn token(port: u16) -> String {
    let host = format!("127.0.0.1:{port}");
    let page = request(port, "GET", "/", &[("Host", &host)], None);
    assert_eq!(page.status, 200);
    let html = page.text();
    let marker = r#"<meta name="assistant-token" content=""#;
    let start = html.find(marker).expect("首页缺少令牌") + marker.len();
    let end = html[start..].find('"').unwrap() + start;
    html[start..end].to_owned()
}

fn call(port: u16, token: &str, method: &str, path: &str, body: Option<&[u8]>) -> u16 {
    let host = format!("127.0.0.1:{port}");
    let mut headers = vec![("Host", host.as_str()), ("X-Assistant-Token", token)];
    if body.is_some() {
        headers.push(("Content-Type", "application/json"));
    }
    request(port, method, path, &headers, body).status
}

#[test]
fn second_instance_activates_first_and_exits_zero() {
    let dir = TempDir::new("single-instance");
    let mut first = Instance::start(dir.path(), 0);
    let port = first.port();
    let token = token(port);
    assert_eq!(call(port, &token, "GET", "/api/v1/state", None), 200);
    assert_eq!(
        call(port, &token, "POST", "/api/v1/window/activate", Some(b"{}")),
        410,
        "--no-window 模式没有窗口可激活"
    );

    let second = run_to_end(dir.path(), 0);
    assert_eq!(second.status.code(), Some(0), "{second:?}");
    assert!(String::from_utf8_lossy(&second.stdout).contains("助手已在运行"));
    let notice = first.next_line();
    assert!(notice.contains("收到另一个实例的启动请求"), "{notice:?}");

    assert_eq!(
        call(port, &token, "POST", "/api/v1/shutdown", Some(b"{}")),
        200
    );
    assert_eq!(first.wait().code(), Some(0));

    // 锁已释放：同一数据目录可以再次启动。
    let mut again = Instance::start(dir.path(), 0);
    let port = again.port();
    let token = self::token(port);
    assert_eq!(
        call(port, &token, "POST", "/api/v1/shutdown", Some(b"{}")),
        200
    );
    assert_eq!(again.wait().code(), Some(0));
}

#[test]
fn occupied_port_is_reported_in_chinese() {
    let first_dir = TempDir::new("port-owner");
    let second_dir = TempDir::new("port-clash");
    let mut first = Instance::start(first_dir.path(), 0);
    let port = first.port();

    let clash = run_to_end(second_dir.path(), port);
    assert_eq!(clash.status.code(), Some(1), "{clash:?}");
    let stderr = String::from_utf8_lossy(&clash.stderr);
    assert!(stderr.contains(&format!("端口 {port}")), "{stderr}");
    assert!(stderr.contains("--port"), "{stderr}");

    let token = token(port);
    assert_eq!(
        call(port, &token, "POST", "/api/v1/shutdown", Some(b"{}")),
        200
    );
    assert_eq!(first.wait().code(), Some(0));
}
