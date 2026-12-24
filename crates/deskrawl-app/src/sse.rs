//! Server-Sent Events 响应体：从通道逐帧取出已编码的事件。

use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::body::Bytes;
use http_body::{Body, Frame};
use tokio::sync::mpsc;

/// 两次心跳注释之间的间隔。
pub const HEARTBEAT: std::time::Duration = std::time::Duration::from_secs(15);

/// 心跳注释帧。
pub const PING_FRAME: &[u8] = b": ping\n\n";

/// 编码一条事件；`data` 中的换行拆成多行 `data:`。
pub fn frame(name: &str, data: &str) -> Bytes {
    let mut text = format!("event: {name}\n");
    for line in data.split('\n') {
        text.push_str("data: ");
        text.push_str(line.strip_suffix('\r').unwrap_or(line));
        text.push('\n');
    }
    text.push('\n');
    Bytes::from(text)
}

/// 从通道读取帧的响应体；发送端全部丢弃后响应结束。
pub struct SseBody {
    receiver: mpsc::Receiver<Bytes>,
}

impl SseBody {
    /// 包装接收端。
    pub fn new(receiver: mpsc::Receiver<Bytes>) -> Self {
        Self { receiver }
    }
}

impl Body for SseBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        self.receiver
            .poll_recv(cx)
            .map(|chunk| chunk.map(|bytes| Ok(Frame::data(bytes))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_split_lines() {
        assert_eq!(
            frame("state", "{\"a\":1}"),
            Bytes::from_static(b"event: state\ndata: {\"a\":1}\n\n")
        );
        assert_eq!(
            frame("x", "a\r\nb"),
            Bytes::from_static(b"event: x\ndata: a\ndata: b\n\n")
        );
    }
}
