//! deskrawl_auto 的托管模式（`docs/managed-spec.md`，方案 (c1)）。
//!
//! 游戏自己循环刷图；托管模式在城镇中用 M5 规则判定背包物品，用 M7 的单字节写入锁定要保留的
//! 物品，再执行一次批量操作（全部分解、全部出售或全部存入），随后读回核验。批量操作默认由用户在
//! 游戏中按按钮；打开 `auto_execute` 且条件满足时，改由进程内执行器经 [`ManagedBackend::perform`]
//! 调用（`docs/executor-spec.md` 第 6 节）。
//!
//! 本 crate 只含纯逻辑：设置、计划、状态机、轮次回执与模拟后端。读取游戏、写入锁定与执行批量
//! 操作都经 [`ManagedBackend`]，真实后端由应用层提供。本 crate 不模拟输入、不直接调用游戏函数。

mod backend;
mod bulk;
mod deep;
mod machine;
mod plan;
mod protection;
mod round;
mod settings;
pub mod sim;

pub use backend::{
    BulkMode, BulkOutcome, BulkRequest, BulkResult, ExecutorStatus, LockOutcome, LockRequest,
    LockResult, ManagedBackend, ManagedError, Now, Observation, UnavailableReason,
};
pub use bulk::{BulkAttempt, MAX_NOT_STARTED, ManualReason};
pub use machine::{
    Command, CommandError, LogNote, Machine, MachineState, Report, Status, StopOutcome,
    restore_state,
};
pub use plan::{
    ItemRef, LockStep, PLAYING_STATE, Plan, StepOutcome, TOWN_AREA, button_label, inventory,
    inventory_signature, make_plan, readiness, slot_locked, static_checks,
};
pub use protection::{action_requires_protection, hard_protection_reason, unprotected_hard_items};
pub use round::{
    Commit, LockRecord, Note, ROUND_RECEIPT_SCHEMA, RollbackEntry, Round, RoundOutcome,
    RoundReceipt, Verification,
};
pub use settings::{
    AWAIT_TIMEOUT_RANGE, BulkAction, DEFAULT_AWAIT_TIMEOUT_MINUTES, MANAGED_SCHEMA,
    MAX_CYCLES_LIMIT, MAX_LOCKS_PER_ROUND, MAX_TIME_BUDGET_MINUTES, ManagedDocument,
    ManagedSettings,
};

pub use deep::disposition::{
    DEEP_BUCKET_MAX_LOCKS, make_disposition_plan, unlocked_outside_affected,
};
pub use deep::equip::{plan_equip_upgrades, relocate_candidate_index};
pub use deep::observe::{OBSERVE_CATEGORY_KEYS, observe_gain, observe_snapshot};
pub use deep::settings::{
    DeathPolicy, DeepSettings, DispositionAction, DispositionSettings, EquipUpgradeSettings,
    FarmPriority, FarmStrategy, GameEnumTables, ObserveMissAction, OverflowPolicy, SlotEquipMode,
    SlotEquipPref, canonical_equip_slot_id,
};
pub use deep::target::{
    DIFFICULTY_RETRY_COOLDOWN_MS, PRIORITY_RETRY_COOLDOWN_MS, choose_next_target,
};
pub use deep::types::{
    DeepRuntime, EquipCandidate, EquippedSummary, EquippedSummarySlot, MapCandidateLite,
    NativeAction, NativeRequest, NativeResult, PendingNative, PendingTarget, TargetDecision,
    TownAfterIntent,
};
