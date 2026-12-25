use deskrawl_store::StoreError;

/// Steam 功能的错误。错误信息不含 Cookie、SteamID 全文与请求地址。
#[derive(Debug, thiserror::Error)]
pub enum SteamError {
    /// 离线模式或网络已关闭；没有发出请求。
    #[error("离线模式或网络已关闭，未发送请求")]
    Offline,
    /// 收到 429 后的退避期内；没有发出请求。
    #[error("Steam 请求过于频繁，请 {retry_after} 秒后再试")]
    RateLimited {
        /// 距离退避结束的秒数（向上取整）。
        retry_after: u64,
    },
    /// 会话失效：返回 401/403 或被重定向到登录页。
    #[error("Steam 会话已失效，请重新登录")]
    SessionInvalid,
    /// 重定向指向白名单以外的主机、不是 HTTPS 或次数过多。
    #[error("拒绝跟随 Steam 的重定向（目标不在白名单内或次数过多）")]
    Redirect,
    /// 非预期的 HTTP 状态码。
    #[error("Steam {endpoint} 返回 HTTP {status}")]
    Http {
        /// 接口名。
        endpoint: &'static str,
        /// 状态码。
        status: u16,
    },
    /// 网络错误（连接、超时、TLS 等）。
    #[error("访问 Steam {endpoint} 失败：{reason}")]
    Network {
        /// 接口名。
        endpoint: &'static str,
        /// 原因（不含地址）。
        reason: String,
    },
    /// 响应无法解析。
    #[error("无法解析 Steam {endpoint} 的响应：{reason}")]
    Parse {
        /// 接口名。
        endpoint: &'static str,
        /// 原因（不含响应内容）。
        reason: String,
    },
    /// Steam 明确拒绝（`success` 为假）。
    #[error("Steam 拒绝了请求：{message}")]
    Rejected {
        /// Steam 给出的说明，最多 200 个字符。
        message: String,
    },
    /// 调用参数无效；没有发出请求。
    #[error("参数无效：{0}")]
    InvalidInput(String),
    /// 会话内容无效（Cookie 缺失、格式不符或 SteamID 不是 17 位数字）。
    #[error("Steam 会话无效：{0}")]
    Session(String),
    /// 会话文件读写失败。
    #[error(transparent)]
    Store(#[from] StoreError),
}
