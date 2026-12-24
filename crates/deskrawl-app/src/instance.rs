//! 单实例（`docs/app-spec.md` 第 1.3 节）。

use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use sha2::{Digest, Sha256};

use crate::sys::NamedEvent;

/// 命名事件的名称前缀。
const EVENT_PREFIX: &str = "Local\\deskrawl_auto-activate-";

/// 监听线程检查退出标志的间隔（毫秒）。
const POLL_MS: u32 = 500;

/// 数据目录对应的事件名。
///
/// 规范化：取真实路径，去掉 `\\?\` 前缀（`\\?\UNC\` 还原为 `\\`），再转小写（Windows 路径不区分大小写），
/// 对其 UTF-8 编码取 SHA-256 的前 16 位十六进制。
pub fn event_name(root: &Path) -> io::Result<String> {
    let canonical = fs::canonicalize(root)?;
    let text = canonical.to_string_lossy();
    let plain = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        text.into_owned()
    };
    let digest = Sha256::digest(plain.to_lowercase().as_bytes());
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    Ok(format!("{EVENT_PREFIX}{hex}"))
}

/// 通知已运行的实例。
pub fn signal(name: &str) -> io::Result<()> {
    NamedEvent::open(name)?.set()
}

/// 后台等待命名事件的线程；丢弃时停止并等待线程结束。
pub struct Listener {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// 创建命名事件并在后台线程等待；每次事件被置位时调用 `on_signal`。
///
/// 事件句柄在线程内创建并持有，创建结果通过通道返回给调用方。
pub fn listen(name: String, mut on_signal: impl FnMut() + Send + 'static) -> io::Result<Listener> {
    let (ready, created) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let thread = thread::Builder::new()
        .name("activate-listener".to_owned())
        .spawn(move || {
            let event = match NamedEvent::create(&name) {
                Ok(event) => {
                    let _ = ready.send(Ok(()));
                    event
                }
                Err(error) => {
                    let _ = ready.send(Err(error));
                    return;
                }
            };
            while !flag.load(Ordering::Relaxed) {
                match event.wait(POLL_MS) {
                    Ok(true) => on_signal(),
                    Ok(false) => {}
                    Err(error) => {
                        eprintln!("单实例监听已停止：{error}");
                        return;
                    }
                }
            }
        })?;
    let mut listener = Listener {
        stop,
        thread: Some(thread),
    };
    match created.recv() {
        Ok(Ok(())) => Ok(listener),
        Ok(Err(error)) => {
            listener.shutdown();
            Err(error)
        }
        Err(_) => {
            listener.shutdown();
            Err(io::Error::other("单实例监听线程意外退出"))
        }
    }
}

impl Listener {
    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::Duration;

    use super::*;

    #[test]
    fn event_name_is_case_insensitive_and_stable() {
        let dir = std::env::temp_dir();
        let lower = event_name(Path::new(&dir.to_string_lossy().to_lowercase())).unwrap();
        let upper = event_name(Path::new(&dir.to_string_lossy().to_uppercase())).unwrap();
        assert_eq!(lower, upper);
        let suffix = lower.strip_prefix(EVENT_PREFIX).unwrap();
        assert_eq!(suffix.len(), 16);
        assert!(suffix.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn missing_directory_has_no_name() {
        let dir = std::env::temp_dir().join(format!("deskrawl-missing-{}", std::process::id()));
        assert!(event_name(&dir).is_err());
    }

    #[test]
    fn listener_receives_signals() {
        let name = format!("{EVENT_PREFIX}test{}", std::process::id());
        let (tx, rx) = mpsc::channel();
        let listener = listen(name.clone(), move || {
            let _ = tx.send(());
        })
        .unwrap();
        signal(&name).unwrap();
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(listener);
        assert!(matches!(
            rx.recv_timeout(Duration::from_millis(100)),
            Err(RecvTimeoutError::Disconnected)
        ));
        assert!(signal(&name).is_err(), "监听结束后事件已关闭");
    }
}
