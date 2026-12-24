use std::io;
use std::path::{Path, PathBuf};

/// 游戏文件解析与布局生成的错误。
#[derive(Debug, thiserror::Error)]
pub enum GameError {
    /// 文件系统操作失败。
    #[error("读取 {} 失败：{source}", path.display())]
    Io {
        /// 出错的路径。
        path: PathBuf,
        /// 底层 I/O 错误。
        #[source]
        source: io::Error,
    },
    /// 读取范围超出数据边界（文件被截断或偏移损坏）。
    #[error("读取{context}越界：偏移 {offset}，长度 {len}，数据大小 {size}")]
    OutOfBounds {
        /// 正在读取的结构。
        context: &'static str,
        /// 起始偏移。
        offset: u64,
        /// 读取长度。
        len: u64,
        /// 数据总大小。
        size: u64,
    },
    /// PE 文件格式不符合要求。
    #[error("GameAssembly.dll 不是有效的 x64 PE 文件：{reason}")]
    InvalidPe {
        /// 原因。
        reason: String,
    },
}

pub(crate) fn io_error(path: &Path) -> impl FnOnce(io::Error) -> GameError + '_ {
    move |source| GameError::Io {
        path: path.to_path_buf(),
        source,
    }
}
