//! 后端抽象：状态机经它读取游戏、写入锁定与取得时间。

use deskrawl_core::{EnumCatalog, RuleSet, Snapshot};
use deskrawl_game::{GameStatus, SaveState};
use serde::Serialize;

use crate::settings::BulkAction;

/// 当前时间。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Now {
    /// Unix 毫秒，只用于计算间隔（跨重启仍可比较）。
    pub ms: u64,
    /// 写入文档与回执的时间文本（UTC，RFC 3339）。
    pub text: String,
}

/// 一次观察：只读的游戏状态、背包快照与判定所需的规则。
#[derive(Debug, Clone)]
pub struct Observation {
    /// 当前连接的游戏版本。
    pub game_build: Option<String>,
    /// 存档系统状态（角色模式、游玩中、正在保存）。
    pub save: Result<SaveState, String>,
    /// 区域与游戏状态等。
    pub status: GameStatus,
    /// 背包与仓库快照。
    pub snapshot: Result<Snapshot, String>,
    /// 当前规则。
    pub rules: RuleSet,
    /// 枚举目录。
    pub catalog: EnumCatalog,
    /// 写入锁定会被拒绝的原因：写入支持不可用，或在线角色且未允许对在线角色写入。
    pub write_refusal: Option<String>,
    /// 本数据目录中是否已有成功的锁定写入（首次只允许 1 件）。
    pub applied_before: bool,
}

/// 锁定或解锁一个背包格子的请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockRequest {
    /// 轮次 ID（同一轮的写入共用一次存档备份）。
    pub round_id: String,
    /// 背包格子下标。
    pub index: u32,
    /// 计划时看到的 uid 摘要。
    pub uid_digest: Option<String>,
    /// 目标值：锁定为 `true`。
    pub value: bool,
}

/// 写入结果（对应 M7 单项结果）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LockOutcome {
    /// 已写入并读回一致。
    Written,
    /// 当前值已等于目标值，未写入。
    NoOp,
    /// 前置检查未通过，未写入。
    Refused,
    /// 写入失败。
    Failed,
    /// 读回不一致，已写回原值。
    RolledBack,
}

/// 一次锁定写入的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockResult {
    /// 结果。
    pub outcome: LockOutcome,
    /// M7 写入回执 ID。
    pub receipt: Option<String>,
    /// 说明。
    pub detail: Option<String>,
}

/// 后端错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManagedError {
    /// 未连接游戏。
    #[error("尚未连接游戏")]
    NotConnected,
    /// 读取失败或游戏已退出。
    #[error("{0}")]
    Read(String),
    /// 已有其他操作在运行，稍后重试。
    #[error("已有其他操作在运行")]
    Busy,
}

/// 托管模式的后端。实现者不得模拟输入、调用游戏函数或改动锁定以外的任何数据。
pub trait ManagedBackend {
    /// 当前时间。
    fn now(&self) -> Now;
    /// 读取一次观察。
    fn observe(&mut self) -> Result<Observation, ManagedError>;
    /// 按 M7 流程写入一个格子的锁定值，并写出 M7 回执。
    fn set_lock(&mut self, request: &LockRequest) -> Result<LockResult, ManagedError>;
    /// 新的轮次 ID（与 M7 回执 ID 格式相同）。
    fn new_round_id(&mut self) -> Result<String, ManagedError>;
    /// 物品显示名。
    fn item_name(&self, asset: &str) -> Option<String>;
    /// 批量按钮在游戏中的显示文本。
    fn button_label(&self, action: BulkAction, rarity: Option<&str>) -> String;
}
