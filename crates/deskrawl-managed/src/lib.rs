//! deskrawl_auto 的托管模式（`docs/managed-spec.md`，方案 (c1)）。
//!
//! 游戏自己循环刷图；托管模式在城镇中用 M5 规则判定背包物品，用 M7 的单字节写入锁定要保留的
//! 物品，再请用户在游戏中按一次批量按钮（全部分解、全部出售或全部存入），随后读回核验。
//!
//! 本 crate 只含纯逻辑：设置、计划、状态机、轮次回执与模拟后端。读取游戏与写入锁定都经
//! [`ManagedBackend`]，真实后端由应用层提供。没有任何自动执行器：不模拟输入、不调用游戏函数。

mod backend;
mod machine;
mod plan;
mod round;
mod settings;
pub mod sim;

pub use backend::{
    LockOutcome, LockRequest, LockResult, ManagedBackend, ManagedError, Now, Observation,
};
pub use machine::{
    Command, CommandError, LogNote, Machine, MachineState, Report, Status, StopOutcome,
    restore_state,
};
pub use plan::{
    ItemRef, LockStep, PLAYING_STATE, Plan, StepOutcome, TOWN_AREA, button_label, inventory,
    inventory_signature, make_plan, readiness, slot_locked, static_checks,
};
pub use round::{
    Commit, LockRecord, Note, ROUND_RECEIPT_SCHEMA, RollbackEntry, Round, RoundOutcome,
    RoundReceipt, Verification,
};
pub use settings::{
    AWAIT_TIMEOUT_RANGE, BulkAction, DEFAULT_AWAIT_TIMEOUT_MINUTES, MANAGED_SCHEMA,
    MAX_CYCLES_LIMIT, MAX_LOCKS_PER_ROUND, MAX_TIME_BUDGET_MINUTES, ManagedDocument,
    ManagedSettings,
};
