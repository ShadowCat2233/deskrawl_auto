//! 错误到退出码的映射：0 成功；1 校验失败；2 参数错误；3 I/O 错误。

use std::fmt;

use deskrawl_adapt::{AdaptError, GameError};
use deskrawl_store::StoreError;

/// 校验失败。
pub const VERIFY_FAILED: u8 = 1;
/// 参数错误。
pub const USAGE: u8 = 2;
/// I/O 错误。
pub const IO: u8 = 3;

/// 命令行参数或用户输入错误。
#[derive(Debug)]
pub struct UsageError(pub String);

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UsageError {}

/// 校验失败，详情已经打印。
#[derive(Debug)]
pub struct AlreadyReported(pub u8);

impl fmt::Display for AlreadyReported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("校验失败")
    }
}

impl std::error::Error for AlreadyReported {}

/// 适配库错误的退出码。
pub fn adapt_code(error: &AdaptError) -> u8 {
    match error {
        AdaptError::Rejected { .. } | AdaptError::Pack { .. } => VERIFY_FAILED,
        AdaptError::Io { .. } | AdaptError::Network { .. } | AdaptError::Random { .. } => IO,
        AdaptError::InvalidSource { .. }
        | AdaptError::KeyFile { .. }
        | AdaptError::AlreadyExists { .. }
        | AdaptError::Trust { .. }
        | AdaptError::InvalidArgument { .. } => USAGE,
        AdaptError::Game(game) => game_code(game),
    }
}

/// 游戏文件解析错误的退出码。
pub fn game_code(error: &GameError) -> u8 {
    match error {
        GameError::Io { .. } | GameError::FileChanged { .. } => IO,
        GameError::InvalidGameDir { .. }
        | GameError::GameNotFound { .. }
        | GameError::GameAmbiguous { .. }
        | GameError::SteamNotFound { .. }
        | GameError::LibraryFolders { .. } => USAGE,
        _ => VERIFY_FAILED,
    }
}

/// 存储层错误的退出码。
pub fn store_code(error: &StoreError) -> u8 {
    match error {
        StoreError::InvalidDataDir { .. } => USAGE,
        _ => IO,
    }
}

/// 任意错误的退出码；无法识别的错误按 I/O 错误处理。
pub fn code_of(error: &anyhow::Error) -> u8 {
    if let Some(reported) = error.downcast_ref::<AlreadyReported>() {
        return reported.0;
    }
    if error.downcast_ref::<UsageError>().is_some() {
        return USAGE;
    }
    if let Some(adapt) = error.downcast_ref::<AdaptError>() {
        return adapt_code(adapt);
    }
    if let Some(game) = error.downcast_ref::<GameError>() {
        return game_code(game);
    }
    if let Some(store) = error.downcast_ref::<StoreError>() {
        return store_code(store);
    }
    IO
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskrawl_adapt::Step;
    use std::path::PathBuf;

    #[test]
    fn maps_error_kinds_to_exit_codes() {
        let rejected = anyhow::Error::new(AdaptError::Rejected {
            step: Step::Signatures,
            reason: String::new(),
        });
        assert_eq!(code_of(&rejected), 1);
        let io = anyhow::Error::new(AdaptError::Io {
            path: PathBuf::new(),
            source: std::io::Error::other("x"),
        });
        assert_eq!(code_of(&io), 3);
        let usage = anyhow::Error::new(AdaptError::InvalidArgument {
            reason: String::new(),
        });
        assert_eq!(code_of(&usage), 2);
        assert_eq!(code_of(&anyhow::Error::new(UsageError(String::new()))), 2);
        assert_eq!(code_of(&anyhow::Error::new(AlreadyReported(1))), 1);
        let store = anyhow::Error::new(StoreError::AlreadyLocked {
            path: PathBuf::new(),
        });
        assert_eq!(code_of(&store), 3);
    }
}
