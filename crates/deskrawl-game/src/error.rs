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
    /// 无法从注册表找到 Steam。
    #[error("未找到 Steam 安装（{reason}），请手动指定游戏目录")]
    SteamNotFound {
        /// 原因。
        reason: String,
    },
    /// `libraryfolders.vdf` 无法解析。
    #[error("无法解析 Steam 库列表 {}：{reason}", path.display())]
    LibraryFolders {
        /// 文件路径。
        path: PathBuf,
        /// 原因。
        reason: String,
    },
    /// 各 Steam 库中都没有找到游戏。
    #[error(
        "在以下 Steam 库中未找到 Deskrawl，请手动指定游戏目录：{}",
        join_paths(searched)
    )]
    GameNotFound {
        /// 已搜索的库目录。
        searched: Vec<PathBuf>,
    },
    /// 找到多个游戏目录。
    #[error(
        "找到多个 Deskrawl 安装目录，请手动指定其中一个：{}",
        join_paths(candidates)
    )]
    GameAmbiguous {
        /// 候选目录。
        candidates: Vec<PathBuf>,
    },
    /// 指定的目录缺少关键文件。
    #[error("{} 不是有效的 Deskrawl 游戏目录：缺少 {missing}", path.display())]
    InvalidGameDir {
        /// 目录。
        path: PathBuf,
        /// 缺少的文件（相对路径）。
        missing: String,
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
    /// 没有找到承担某个逻辑职责的类型。
    #[error("未能识别逻辑类型 {key}：{reason}")]
    TypeNotFound {
        /// 逻辑键。
        key: &'static str,
        /// 原因。
        reason: String,
    },
    /// 多个类型都符合某个逻辑职责，无法唯一确认。
    #[error("逻辑类型 {key} 有多个候选，无法唯一确认：{}", candidates.join("、"))]
    TypeAmbiguous {
        /// 逻辑键。
        key: &'static str,
        /// 候选类型全名。
        candidates: Vec<String>,
    },
    /// 计算哈希期间文件发生了变化。
    #[error("读取期间 {} 的大小或修改时间发生变化，请在游戏更新完成后重试", path.display())]
    FileChanged {
        /// 文件路径。
        path: PathBuf,
    },
    /// PE 文件格式不符合要求。
    #[error("GameAssembly.dll 不是有效的 x64 PE 文件：{reason}")]
    InvalidPe {
        /// 原因。
        reason: String,
    },
}

fn join_paths(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join("；")
}

pub(crate) fn io_error(path: &Path) -> impl FnOnce(io::Error) -> GameError + '_ {
    move |source| GameError::Io {
        path: path.to_path_buf(),
        source,
    }
}
