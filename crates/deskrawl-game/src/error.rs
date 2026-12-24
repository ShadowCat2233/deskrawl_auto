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
    /// metadata 文件的魔数不是 `0xFAB11BAF`。
    #[error("global-metadata.dat 的魔数 0x{found:08X} 不正确（应为 0xFAB11BAF）")]
    BadMetadataMagic {
        /// 文件中的魔数。
        found: u32,
    },
    /// metadata 版本未经验证，拒绝按猜测的结构解析。
    #[error("不支持 global-metadata.dat 版本 {found}（本程序只支持经过验证的版本 {supported}）")]
    UnsupportedMetadataVersion {
        /// 文件中的版本号。
        found: i32,
        /// 支持的版本号。
        supported: i32,
    },
    /// metadata 内容与已知结构不一致。
    #[error("global-metadata.dat 内容无效：{reason}")]
    InvalidMetadata {
        /// 原因。
        reason: String,
    },
    /// 未能在 GameAssembly.dll 中找到 IL2CPP 元数据注册结构。
    #[error("未能在 GameAssembly.dll 中定位 IL2CPP 元数据注册结构：{reason}")]
    RegistrationNotFound {
        /// 原因。
        reason: String,
    },
    /// 找到多个都通过校验的注册结构候选，无法唯一确认。
    #[error("GameAssembly.dll 中有 {count} 个元数据注册结构候选，无法唯一确认")]
    RegistrationAmbiguous {
        /// 候选数量。
        count: usize,
    },
    /// IL2CPP 运行时数据结构内容无效。
    #[error("GameAssembly.dll 中的 IL2CPP 数据无效：{reason}")]
    InvalidIl2Cpp {
        /// 原因。
        reason: String,
    },
    /// 字段偏移未通过自检。
    #[error("类型 {type_name} 的字段 {field} 偏移未通过自检：{reason}")]
    OffsetCheck {
        /// 类型全名。
        type_name: String,
        /// 字段名。
        field: String,
        /// 原因。
        reason: String,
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
