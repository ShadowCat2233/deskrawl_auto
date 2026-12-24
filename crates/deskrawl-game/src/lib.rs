//! deskrawl_auto 的游戏读取。
//!
//! 本 crate 实现 `docs/game-spec.md` 的 M3a 部分：解析 `GameAssembly.dll`（PE32+）。
//! M3a 只读取文件，不打开游戏进程。

mod bytes;
mod error;
pub mod metadata;
pub mod pe;

pub use error::GameError;
pub use metadata::Metadata;
pub use pe::PeImage;
