//! M13 深度托管纯逻辑与组合式状态机（`docs/m13-spec.md` 第 7 节）。

pub mod disposition;
pub mod equip;
pub mod observe;
pub mod settings;
pub mod target;
pub mod types;

pub(crate) mod bucket;
pub(crate) mod machine;

pub(crate) use machine::{command_deep, is_deep_status, tick_deep};
