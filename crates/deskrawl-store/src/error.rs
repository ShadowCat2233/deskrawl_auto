use std::io;
use std::path::{Path, PathBuf};

use crate::data_dir::DataDirSource;
use crate::document::DocumentKind;
use crate::secret::SecretDocument;

/// 存储层错误。错误信息不包含文档内容。
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// 命令行参数或环境变量给出的数据目录不是绝对路径。
    #[error("{origin}指定的数据目录无效（必须是绝对路径）：{}", path.display())]
    InvalidDataDir {
        /// 路径来源。
        origin: DataDirSource,
        /// 用户给出的路径。
        path: PathBuf,
    },
    /// 无法通过 `SHGetKnownFolderPath` 取得本地应用数据目录。
    #[error("无法获取 Windows 本地应用数据目录（HRESULT 0x{code:08X}）")]
    KnownFolder {
        /// 失败时的 HRESULT。
        code: i32,
    },
    /// 数据目录已被另一个进程（或本进程的另一把锁）占用。
    #[error("数据目录已被另一个 deskrawl_auto 进程占用：{}", path.display())]
    AlreadyLocked {
        /// 锁文件路径。
        path: PathBuf,
    },
    /// 文件系统操作失败。
    #[error("读写 {} 失败：{source}", path.display())]
    Io {
        /// 出错的路径。
        path: PathBuf,
        /// 底层 I/O 错误。
        #[source]
        source: io::Error,
    },
    /// 文档无法解析或缺少有效的 `schema`；损坏文件保持原样。
    #[error("{kind} 已损坏：{reason}")]
    Corrupt {
        /// 损坏的文档。
        kind: DocumentKind,
        /// 损坏原因（不含文件内容）。
        reason: String,
        /// 该文档现有备份 ID，新到旧。
        backups: Vec<String>,
    },
    /// 要恢复的备份本身无法解析，拒绝恢复。
    #[error("{kind} 的备份 {id} 已损坏，拒绝恢复：{reason}")]
    CorruptBackup {
        /// 所属文档。
        kind: DocumentKind,
        /// 备份 ID。
        id: String,
        /// 损坏原因（不含文件内容）。
        reason: String,
    },
    /// 文档 `schema` 高于本程序支持的版本。
    #[error("{kind} 的 schema 版本 {found} 高于本程序支持的 {supported}，请升级 deskrawl_auto")]
    TooNew {
        /// 所属文档。
        kind: DocumentKind,
        /// 文件中的版本。
        found: u64,
        /// 本程序支持的最高版本。
        supported: u32,
    },
    /// 该文档由更新版本的程序写入，本实例拒绝覆盖。
    #[error("{kind} 由更新版本的 deskrawl_auto 写入，已禁止覆盖")]
    WriteRefused {
        /// 所属文档。
        kind: DocumentKind,
    },
    /// 迁移步骤失败；不写盘。
    #[error("{kind} 从 schema {from} 迁移失败：{reason}")]
    Migration {
        /// 所属文档。
        kind: DocumentKind,
        /// 失败步骤的起始版本。
        from: u32,
        /// 失败原因。
        reason: String,
    },
    /// 备份 ID 不是 [`crate::Store::list_backups`] 返回的格式。
    #[error("{kind} 的备份 ID 无效")]
    InvalidBackupId {
        /// 所属文档。
        kind: DocumentKind,
    },
    /// 待保存或待反序列化的内容不符合文档要求。
    #[error("{kind} 的内容无效：{reason}")]
    InvalidDocument {
        /// 所属文档。
        kind: DocumentKind,
        /// 原因。
        reason: String,
    },
    /// 序列化失败。
    #[error("序列化 {kind} 失败：{reason}")]
    Serialize {
        /// 所属文档。
        kind: DocumentKind,
        /// 原因。
        reason: String,
    },
    /// 操作日志记录的字段不符合格式要求。
    #[error("操作日志记录无效：{reason}")]
    InvalidLogRecord {
        /// 原因。
        reason: String,
    },
    /// 操作日志查询参数无效。
    #[error("操作日志查询无效：{reason}")]
    InvalidLogQuery {
        /// 原因。
        reason: String,
    },
    /// 游戏存档备份失败；已删除本次的临时目录。
    #[error("备份游戏存档失败：{reason}")]
    GameSaveBackup {
        /// 原因。
        reason: String,
    },
    /// 回执 ID 不是 [`crate::Store::new_receipt_id`] 返回的格式。
    #[error("回执 ID 无效")]
    InvalidReceiptId,
    /// 回执查询参数无效。
    #[error("回执查询无效：{reason}")]
    InvalidReceiptQuery {
        /// 原因。
        reason: String,
    },
    /// 回执无法序列化或文件已损坏。
    #[error("回执 {id} 无效：{reason}")]
    CorruptReceipt {
        /// 回执 ID。
        id: String,
        /// 原因（不含文件内容）。
        reason: String,
    },
    /// 加密文档无法加密或解密；原因不含文件内容。
    #[error("{kind} 无法读写：{reason}")]
    Secret {
        /// 所属文档。
        kind: SecretDocument,
        /// 原因。
        reason: String,
    },
    /// 操作系统安全随机数不可用。
    #[error("无法生成随机文件名：{0}")]
    Random(#[from] getrandom::Error),
}

pub(crate) fn io_error(path: &Path) -> impl FnOnce(io::Error) -> StoreError + '_ {
    move |source| StoreError::Io {
        path: path.to_path_buf(),
        source,
    }
}
