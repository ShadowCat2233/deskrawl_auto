//! deskrawl_auto 的游戏读取。
//!
//! 本 crate 实现 `docs/game-spec.md` 的 M3a 部分：定位游戏安装，解析 `GameAssembly.dll`（PE32+）与
//! `global-metadata.dat`（IL2CPP metadata v39），在 DLL 中定位 IL2CPP 元数据注册结构以取得
//! 字段偏移，按结构规则识别逻辑类型并生成布局。M3a 只读取文件，不打开游戏进程。

mod bytes;
mod error;
pub mod identify;
pub mod install;
pub mod layouts;
pub mod metadata;
pub mod model;
pub mod pe;
pub mod registration;
mod sys;

pub use error::GameError;
pub use identify::{LogicalKey, LogicalTypes, identify};
pub use install::GameInstall;
pub use layouts::{Layouts, build_layouts, generate_layouts, sha256_file};
pub use metadata::Metadata;
pub use model::{EnumConstant, FieldInfo, GameModel, MethodInfo, ParameterInfo, TypeInfo};
pub use pe::PeImage;
pub use registration::MetadataRegistration;
