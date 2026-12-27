//! deskrawl_auto 的规则引擎。
//!
//! 本 crate 实现 `docs/core-spec.md`：物品模型、枚举目录、规则文档的解析与校验（含可达性）、
//! 规则编译、三值判定与预览，物品目录与预览显示名（`docs/catalog-spec.md`），以及 Steam 社区市场的
//! 费用换算（[`market`]，`docs/steam-spec.md` 第 5.1 节）。
//! 纯计算：无 I/O、无异步运行时、无平台 API。
//!
//! ```
//! use deskrawl_core::{EnumCatalog, EnumKind, RuleSet, Snapshot, preview};
//!
//! let mut catalog = EnumCatalog::new();
//! catalog.insert(EnumKind::Rarity, vec![("RarityEpic".to_owned(), 3)]);
//! let rules = RuleSet::from_json_str(r#"{"schema": 1, "affix_capacity": {}, "rules": []}"#)
//!     .map_err(|e| e.len())?;
//! let compiled = rules.compile(&catalog).map_err(|e| e.len())?;
//! let snapshot = Snapshot {
//!     captured_at: "2026-12-24T00:00:00.000Z".to_owned(),
//!     complete: true,
//!     issues: Vec::new(),
//!     containers: Vec::new(),
//! };
//! let result = preview(&snapshot, &compiled, &catalog);
//! assert_eq!(result.totals.matched, 0);
//! # Ok::<(), usize>(())
//! ```

pub mod affix_combo;
pub mod auction;
mod catalog;
mod compile;
pub mod cube_plan;
mod error;
mod eval;
pub mod farm_stats;
pub mod growth;
mod item_catalog;
pub mod m16_plan;
pub mod market;
pub mod merchant_plan;
mod model;
pub mod plan_preview;
pub mod power;
mod preview;
mod reach;
mod rules;
pub mod transfer;

pub use affix_combo::{
    AFFIX_COMBO_SCHEMA, AffixCombo, AffixComboDoc, AffixComboGroup, ComboEvaluation, ComboStatus,
    CompiledCombo, CompiledComboEntry, GroupKey, MAX_ASSET_CHARS, MAX_COMBO_GROUPS,
    MAX_COMBOS_PER_GROUP, MAX_COMBOS_TOTAL, MAX_POOL_STATS, MAX_TOTAL_POOL_STATS, evaluate_combo,
};
pub use catalog::{EnumCatalog, EnumKind};
pub use compile::{CompiledCondition, CompiledEntry, CompiledRule, CompiledRuleSet, RuleStatus};
pub use error::RuleError;
pub use eval::{Check, Evaluation, Outcome, Subject, Tri, Verdict, VerdictKind, combine, evaluate};
pub use item_catalog::{
    CatalogSource, ENGLISH, FileStamp, ItemCatalog, ItemCategory, LocalizedText, SteamItemDefs,
    is_simplified_chinese,
};
pub use model::{
    Affix, Container, ContainerKind, Instance, InstanceState, ItemDef, Slot, Snapshot,
};
pub use power::{PowerComparison, PowerScore, compare_affixes, score_affixes, stat_weight};
pub use preview::{
    AffixView, DefinitionView, Flags, InstanceView, InvalidRule, ItemView, Named, Preview,
    RuleCount, RuleExplanation, SlotPreview, Totals, item_view, label_preview, preview,
};
pub use reach::{max_hits, observed_capacity, rule_capacity, single_affix_masks};
pub use rules::{
    Action, CAPACITY_RANGE, EquipOwner, Filter, LevelRange, MAX_ID_LEN, MAX_NAME_CHARS, MAX_RULES,
    MAX_STATS, Op, RULES_SCHEMA, Rule, RuleSet, StatCondition,
};
pub use transfer::{
    Direction, Leftover, LeftoverReason, PageInfo, PlanRequest, PlannedMove, SlotCategory,
    SlotItem, TransferError, TransferPlan, plan_transfer,
};
