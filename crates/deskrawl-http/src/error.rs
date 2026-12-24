use std::io;

/// 启动或运行本机 HTTP 服务时可能出现的错误。
#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    /// 无法在 `127.0.0.1` 的指定端口上监听。
    #[error("无法监听 127.0.0.1:{port}：{source}")]
    Bind {
        /// 请求绑定的端口。
        port: u16,
        /// 底层 I/O 错误。
        #[source]
        source: io::Error,
    },
    /// 操作系统安全随机数不可用，无法生成会话令牌。
    #[error("无法生成会话令牌：{0}")]
    Token(#[from] getrandom::Error),
    /// 内嵌首页缺失或不是有效的 UTF-8。
    #[error("内嵌首页资源无效")]
    InvalidIndex,
    /// 服务运行期间发生 I/O 错误。
    #[error("本机服务 I/O 错误：{0}")]
    Io(#[from] io::Error),
}
