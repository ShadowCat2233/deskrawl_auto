use std::io;
use std::path::{Path, PathBuf};

/// 更新器错误。`Display` 是给用户看的中文原因。
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    /// `--offline` 或 `network.enabled = false`：不发出任何请求。
    #[error("当前处于离线模式，不检查也不下载更新")]
    Offline,
    /// `update.repository` 为空。
    #[error("未设置更新仓库（update.repository），不检查更新")]
    NotConfigured,
    /// 仓库名不是 `owner/name`。
    #[error("更新仓库名无效：{0}")]
    InvalidRepository(String),
    /// 连接、TLS、重定向或 HTTP 状态错误。
    #[error("网络请求失败（{url}）：{reason}")]
    Network {
        /// 请求的地址。
        url: String,
        /// 原因。
        reason: String,
    },
    /// 整个检查或下载超过总超时。
    #[error("超过总超时（{0} 秒）")]
    Timeout(u64),
    /// 发布信息无法解析或不符合要求。
    #[error("发布信息无效：{0}")]
    InvalidRelease(String),
    /// 资产超过大小上限。
    #[error("资产 {name} 为 {size} 字节，超过上限 {limit} 字节")]
    TooLarge {
        /// 资产名。
        name: String,
        /// 已知或已接收的字节数。
        size: u64,
        /// 上限。
        limit: u64,
    },
    /// `SHA256SUMS.sig` 验证失败。
    #[error("发布签名校验失败：{0}")]
    Signature(String),
    /// zip 的 SHA-256 与 `SHA256SUMS` 不符或缺少记录。
    #[error("SHA-256 校验失败：{0}")]
    Hash(String),
    /// zip 内容不符合发布包要求。
    #[error("发布包内容无效：{0}")]
    Archive(String),
    /// 替换文件失败（已尝试恢复）。
    #[error("安装失败：{0}")]
    Install(String),
    /// 文件读写失败。
    #[error("文件操作失败（{}）：{source}", path.display())]
    Io {
        /// 相关路径。
        path: PathBuf,
        /// 底层错误。
        source: io::Error,
    },
}

pub(crate) fn io_error(path: &Path) -> impl FnOnce(io::Error) -> UpdateError + '_ {
    move |source| UpdateError::Io {
        path: path.to_path_buf(),
        source,
    }
}
