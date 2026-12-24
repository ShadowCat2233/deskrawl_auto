use std::io;
use std::path::{Path, PathBuf};

/// 游戏文件解析、布局生成与进程只读读取的错误。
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
    /// 枚举进程失败。
    #[error("无法枚举系统进程（错误码 {code}）")]
    ProcessList {
        /// Win32 错误码。
        code: u32,
    },
    /// 没有运行中的游戏进程。
    #[error("没有找到运行中的 Deskrawl.exe，请先启动游戏并进入角色")]
    ProcessNotFound,
    /// 指定的 PID 不是游戏进程。
    #[error("进程 {pid} 不存在或不是 Deskrawl.exe")]
    ProcessNotGame {
        /// 指定的 PID。
        pid: u32,
    },
    /// 有多个游戏进程。
    #[error(
        "找到多个 Deskrawl.exe 进程（PID：{}），请指定其中一个",
        join_pids(pids)
    )]
    ProcessAmbiguous {
        /// 全部候选 PID。
        pids: Vec<u32>,
    },
    /// 打开进程被拒绝。
    #[error(
        "无权读取进程 {pid}（拒绝访问）。游戏可能以管理员身份运行而本程序没有，或游戏受保护；请以相同的权限级别运行本程序"
    )]
    ProcessAccessDenied {
        /// PID。
        pid: u32,
    },
    /// 打开进程或查询进程信息失败。
    #[error("无法访问进程 {pid}：{operation}失败（错误码 {code}）")]
    ProcessQuery {
        /// PID。
        pid: u32,
        /// 失败的操作。
        operation: &'static str,
        /// Win32 错误码或 NTSTATUS。
        code: i64,
    },
    /// 游戏进程已退出。
    #[error("游戏进程 {pid} 已退出，请重新连接")]
    ProcessExited {
        /// PID。
        pid: u32,
    },
    /// 进程或模块的路径不在指定的游戏目录中。
    #[error("{what} 的路径 {} 不在游戏目录 {} 中", actual.display(), expected.display())]
    PathMismatch {
        /// 被核对的对象。
        what: &'static str,
        /// 期望的目录。
        expected: PathBuf,
        /// 实际路径。
        actual: PathBuf,
    },
    /// 进程中找不到某个模块。
    #[error("游戏进程中没有加载 {name}")]
    ModuleNotFound {
        /// 模块文件名。
        name: String,
    },
    /// 进程中的模块与磁盘文件不一致。
    #[error("进程中的 {name} 与磁盘文件不一致（{reason}），游戏可能已更新，请重启游戏")]
    ModuleMismatch {
        /// 模块文件名。
        name: String,
        /// 不一致的项目。
        reason: String,
    },
    /// 读取地址不在用户态范围内。
    #[error("读取地址 0x{address:X}（长度 {len}）不在用户态地址范围内")]
    InvalidAddress {
        /// 地址。
        address: u64,
        /// 长度。
        len: u64,
    },
    /// 单次读取超过上限。
    #[error("单次读取 {len} 字节超过上限 {max} 字节")]
    ReadTooLarge {
        /// 请求长度。
        len: u64,
        /// 上限。
        max: u64,
    },
    /// 读取进程内存失败或不完整。
    #[error("读取进程内存 0x{address:X}（长度 {len}）失败：只读到 {read} 字节（错误码 {code}）")]
    MemoryRead {
        /// 地址。
        address: u64,
        /// 请求长度。
        len: u64,
        /// 实际读到的字节数。
        read: u64,
        /// Win32 错误码。
        code: u32,
    },
    /// 无法从 GameAssembly.dll 的导出函数推导 IL2CPP 运行时结构。
    #[error("无法推导 IL2CPP 运行时结构：{reason}")]
    RuntimeLayout {
        /// 原因。
        reason: String,
    },
    /// 进程中找不到逻辑类型的运行时类对象。
    #[error("未能在游戏进程中定位逻辑类型 {key} 的运行时类：{reason}")]
    RuntimeTypeNotFound {
        /// 逻辑键。
        key: &'static str,
        /// 原因。
        reason: String,
    },
    /// 运行时类与 metadata/M3a 布局不一致。
    #[error("逻辑类型 {key}（{type_name}）的运行时类与游戏文件不一致：{reason}；已中止读取")]
    RuntimeTypeMismatch {
        /// 逻辑键。
        key: &'static str,
        /// 期望的类型全名。
        type_name: String,
        /// 不一致之处。
        reason: String,
    },
    /// 运行时对象结构不符合预期。
    #[error("游戏进程中的对象无效：{reason}")]
    InvalidObject {
        /// 原因。
        reason: String,
    },
    /// Unity 资源文件内容与已知格式不一致。
    #[error("Unity 资源文件 {} 无效：{reason}", path.display())]
    InvalidAssetFile {
        /// 文件路径。
        path: PathBuf,
        /// 原因。
        reason: String,
    },
    /// Unity 资源文件的格式版本未经验证，拒绝按猜测的结构解析。
    #[error(
        "不支持 Unity 资源文件 {} 的格式版本 {found}（本程序只支持经过验证的版本 {supported}）",
        path.display()
    )]
    UnsupportedAssetVersion {
        /// 文件路径。
        path: PathBuf,
        /// 文件中的版本号。
        found: u32,
        /// 支持的版本号。
        supported: u32,
    },
    /// 无法从游戏资源文件建立物品目录。
    #[error("无法建立物品目录：{reason}")]
    CatalogData {
        /// 原因。
        reason: String,
    },
    /// 物品目录缓存写入失败。
    #[error("写入物品目录缓存 {} 失败：{source}", path.display())]
    CacheWrite {
        /// 缓存路径。
        path: PathBuf,
        /// 底层 I/O 错误。
        #[source]
        source: io::Error,
    },
    /// 辅助类型（存档系统、本地化管理器）无法识别或运行时核对失败；只影响显示名。
    #[error("{what}不可用：{reason}")]
    AuxiliaryType {
        /// 辅助类型的中文名。
        what: &'static str,
        /// 原因。
        reason: String,
    },
    /// 写入所需的游戏结构无法识别或核对失败；只影响写入，不影响读取。
    #[error("写入功能不可用：{reason}")]
    WriteUnavailable {
        /// 原因。
        reason: String,
    },
    /// 目标格子当前不可写入（格子为空、实例不存在、内容已变化等）。不含内存地址。
    #[error("{reason}")]
    WriteTarget {
        /// 原因。
        reason: String,
    },
    /// 以写入权限打开进程失败。
    #[error(
        "无法以写入权限打开游戏进程 {pid}（错误码 {code}）；请以与游戏相同的权限级别运行本程序"
    )]
    WriteOpen {
        /// PID。
        pid: u32,
        /// Win32 错误码。
        code: u32,
    },
    /// 写入进程内存失败。不含内存地址。
    #[error("写入游戏内存失败（错误码 {code}）")]
    MemoryWrite {
        /// Win32 错误码。
        code: u32,
    },
    /// 多次重试后读取期间仍有变化。
    #[error("连续 {attempts} 次读取期间游戏数据都在变化，请稍后重试")]
    SnapshotChanged {
        /// 尝试次数。
        attempts: u32,
    },
}

fn join_pids(pids: &[u32]) -> String {
    pids.iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join("、")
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
