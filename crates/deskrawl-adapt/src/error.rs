use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use deskrawl_game::GameError;

/// `docs/gap-spec.md` 第 6 节的加载校验步骤。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Step {
    /// 第 1 步：容器限制（第 1 节）。
    Container,
    /// 第 2 步：JSON 与 manifest 约束（第 2、3 节），以及签名文件格式（第 4 节）。
    Manifest,
    /// 第 3 步：签名与信任库（第 4、5 节）。
    Signatures,
    /// 第 4 步：`data/` 条目的大小、SHA-256 与内容结构（第 8 节）。
    DataFiles,
    /// 第 5 步：当前工具版本在 `tool` 范围内。
    ToolVersion,
    /// 第 6 步：本机游戏文件的 SHA-256 等于 `game.files`。
    GameFiles,
    /// 第 7 步：运行时类型布局与 `layouts.json` 一致。
    Runtime,
}

impl Step {
    /// 按顺序列出全部步骤。
    pub const ALL: [Self; 7] = [
        Self::Container,
        Self::Manifest,
        Self::Signatures,
        Self::DataFiles,
        Self::ToolVersion,
        Self::GameFiles,
        Self::Runtime,
    ];

    /// 步骤序号（1–7）。
    pub const fn number(self) -> u8 {
        match self {
            Self::Container => 1,
            Self::Manifest => 2,
            Self::Signatures => 3,
            Self::DataFiles => 4,
            Self::ToolVersion => 5,
            Self::GameFiles => 6,
            Self::Runtime => 7,
        }
    }

    /// 步骤名称。
    pub const fn title(self) -> &'static str {
        match self {
            Self::Container => "容器限制",
            Self::Manifest => "JSON 与 manifest",
            Self::Signatures => "签名",
            Self::DataFiles => "data 条目",
            Self::ToolVersion => "工具版本",
            Self::GameFiles => "游戏文件指纹",
            Self::Runtime => "运行时布局",
        }
    }

    /// 机器可读的步骤名。
    pub const fn code(self) -> &'static str {
        match self {
            Self::Container => "container",
            Self::Manifest => "manifest",
            Self::Signatures => "signatures",
            Self::DataFiles => "data",
            Self::ToolVersion => "tool_version",
            Self::GameFiles => "game_files",
            Self::Runtime => "runtime",
        }
    }
}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "第 {} 步（{}）", self.number(), self.title())
    }
}

/// 适配包处理的错误。
#[derive(Debug, thiserror::Error)]
pub enum AdaptError {
    /// 某个加载校验步骤失败，包被拒绝。
    #[error("{step}校验失败：{reason}")]
    Rejected {
        /// 失败的步骤。
        step: Step,
        /// 原因。
        reason: String,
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
    /// 远程来源下载失败。
    #[error("下载 {url} 失败：{reason}")]
    Network {
        /// 请求的 URL。
        url: String,
        /// 原因。
        reason: String,
    },
    /// 来源描述无效。
    #[error("来源 {text} 无效：{reason}")]
    InvalidSource {
        /// 来源原文。
        text: String,
        /// 原因。
        reason: String,
    },
    /// 私钥文件内容无效。
    #[error("私钥文件 {} 无效：{reason}", path.display())]
    KeyFile {
        /// 私钥文件路径。
        path: PathBuf,
        /// 原因。
        reason: String,
    },
    /// 目标已存在，拒绝覆盖。
    #[error("{} 已存在，拒绝覆盖", path.display())]
    AlreadyExists {
        /// 目标路径。
        path: PathBuf,
    },
    /// 信任库内容或操作无效。
    #[error("信任库无效：{reason}")]
    Trust {
        /// 原因。
        reason: String,
    },
    /// 调用参数无效。
    #[error("参数无效：{reason}")]
    InvalidArgument {
        /// 原因。
        reason: String,
    },
    /// 系统随机数源不可用。
    #[error("无法从系统获取随机数：{reason}")]
    Random {
        /// 原因。
        reason: String,
    },
    /// 生成 zip 失败。
    #[error("打包失败：{reason}")]
    Pack {
        /// 原因。
        reason: String,
    },
    /// 读取游戏文件或生成布局失败。
    #[error(transparent)]
    Game(#[from] GameError),
}

impl AdaptError {
    /// 若是校验失败，返回失败的步骤。
    pub fn step(&self) -> Option<Step> {
        match self {
            Self::Rejected { step, .. } => Some(*step),
            _ => None,
        }
    }

    pub(crate) fn rejected(step: Step, reason: impl Into<String>) -> Self {
        Self::Rejected {
            step,
            reason: reason.into(),
        }
    }
}

pub(crate) fn io_error(path: &Path) -> impl FnOnce(io::Error) -> AdaptError + '_ {
    move |source| AdaptError::Io {
        path: path.to_path_buf(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_numbered_in_order() {
        for (i, step) in Step::ALL.iter().enumerate() {
            assert_eq!(usize::from(step.number()), i + 1);
        }
        assert_eq!(Step::Signatures.to_string(), "第 3 步（签名）");
        let error = AdaptError::rejected(Step::DataFiles, "哈希不符");
        assert_eq!(error.step(), Some(Step::DataFiles));
        assert_eq!(error.to_string(), "第 4 步（data 条目）校验失败：哈希不符");
    }
}
