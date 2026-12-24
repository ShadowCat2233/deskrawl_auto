//! deskrawl_auto 的规则引擎。
//!
//! 本 crate 实现 `docs/core-spec.md`：物品模型、枚举目录、规则文档的解析与校验（含可达性）。
//! 纯计算：无 I/O、无异步运行时、无平台 API。
//!
//! ```
//! use deskrawl_core::RuleSet;
//!
//! let rules = RuleSet::from_json_str(r#"{"schema": 1, "affix_capacity": {}, "rules": []}"#)
//!     .map_err(|e| e.len())?;
//! assert!(rules.rules.is_empty());
//! # Ok::<(), usize>(())
//! ```

mod catalog;
mod error;
mod model;
mod reach;
mod rules;

pub use catalog::{EnumCatalog, EnumKind};
pub use error::RuleError;
pub use model::{
    Affix, Container, ContainerKind, Instance, InstanceState, ItemDef, Slot, Snapshot,
};
pub use reach::{max_hits, observed_capacity, rule_capacity, single_affix_masks};
pub use rules::{
    Action, CAPACITY_RANGE, Filter, LevelRange, MAX_ID_LEN, MAX_NAME_CHARS, MAX_RULES, MAX_STATS,
    Op, RULES_SCHEMA, Rule, RuleSet, StatCondition,
};
