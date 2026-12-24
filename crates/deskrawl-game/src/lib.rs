//! deskrawl_auto 的游戏读取。
//!
//! 本 crate 实现 `docs/game-spec.md` 的 M3a 部分：定位游戏安装，解析 `GameAssembly.dll`（PE32+）与
//! `global-metadata.dat`（IL2CPP metadata v39），在 DLL 中定位 IL2CPP 元数据注册结构以取得
//! 字段偏移。M3a 只读取文件，不打开游戏进程。

mod bytes;
mod error;
pub mod install;
pub mod metadata;
pub mod model;
pub mod pe;
pub mod registration;
mod sys;

pub use error::GameError;
pub use install::GameInstall;
pub use metadata::Metadata;
pub use model::{EnumConstant, FieldInfo, GameModel, MethodInfo, ParameterInfo, TypeInfo};
pub use pe::PeImage;
pub use registration::MetadataRegistration;
