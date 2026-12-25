//! 轮次记录与每轮的摘要回执（`logs\receipts\managed-<轮 id>.json`）。不含地址，uid 只有摘要。

use serde::{Deserialize, Serialize};

use crate::backend::BulkOutcome;
use crate::bulk::{BulkAttempt, ManualReason};
use crate::machine::{Status, StopOutcome};
use crate::plan::{ItemRef, Plan, StepOutcome};
use crate::settings::BulkAction;

/// 轮次摘要回执 schema。
pub const ROUND_RECEIPT_SCHEMA: u32 = 1;

/// 一条带时间的说明。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    /// 时间。
    pub at: String,
    /// 说明。
    pub reason: String,
}

/// 本轮由托管加上的一把锁（回滚与核验只针对这些锁）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockRecord {
    /// 物品。
    pub item: ItemRef,
    /// M7 写入回执 ID。
    pub receipt: Option<String>,
    /// 加锁时间。
    pub at: String,
}

/// 提交点：计划中的锁定全部完成，开始等待用户执行批量操作。之后不能回滚。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    /// 时间。
    pub at: String,
    /// 开始等待的单调时间（毫秒）。
    pub since_ms: u64,
    /// 提交时的背包摘要。
    pub signature: String,
    /// 请用户按下的按钮文本。
    pub button: String,
    /// 批量操作。
    pub action: BulkAction,
    /// 预计受影响的件数（上限）。
    pub affected: u32,
    /// 是否由执行器自动执行。
    #[serde(default)]
    pub auto: bool,
    /// 没有自动执行的原因（`auto` 为假且打开了自动执行时才有意义）。
    #[serde(default)]
    pub manual: Option<ManualReason>,
}

/// 回滚的一项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RollbackEntry {
    /// 物品。
    pub item: ItemRef,
    /// 是否已解锁（或本来就已解锁）。
    pub ok: bool,
    /// M7 写入回执 ID。
    pub receipt: Option<String>,
    /// 说明。
    pub detail: Option<String>,
    /// 时间。
    pub at: String,
}

/// 批量操作后的核验。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verification {
    /// 时间。
    pub at: String,
    /// 核对的托管锁数。
    pub checked: u32,
    /// 不在原位或不再锁定的托管锁定物品。
    pub missing: Vec<ItemRef>,
    /// 计划中预计处理、现已不在原格的件数。
    pub processed: u32,
    /// 警告（例如执行器报告的件数与读回不一致）；不改变核验结论。
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// 一轮的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoundOutcome {
    /// 核验通过。
    Completed,
    /// 没有可处理的物品，未请用户操作。
    NothingToDo,
    /// 被停止（用户或限额）。
    Stopped,
    /// 已回滚全部托管锁。
    RolledBack,
    /// 回滚未完成。
    RollbackIncomplete,
    /// 严重错误：托管锁定的物品丢失或被解锁。
    Critical,
}

/// 一轮。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Round {
    /// 轮次 ID。
    pub id: String,
    /// 序号（自 1 起，跨运行累计）。
    pub number: u64,
    /// 开始时间。
    pub started_at: String,
    /// 当前计划（恢复后重新计划会替换）。
    pub plan: Option<Plan>,
    /// 已执行完的计划步骤（含被替换的计划中已执行的步骤）。
    pub steps: Vec<crate::plan::LockStep>,
    /// 本轮托管加上的锁。
    pub locked: Vec<LockRecord>,
    /// 提交点。
    pub commit: Option<Commit>,
    /// 暂停记录。
    pub pauses: Vec<Note>,
    /// 回滚记录。
    pub rollback: Vec<RollbackEntry>,
    /// 核验。
    pub verification: Option<Verification>,
    /// 自动执行的记录（每次 `perform` 一条，含执行回执编号）。
    #[serde(default)]
    pub bulk: Vec<BulkAttempt>,
    /// 结果；进行中为 `None`。
    pub outcome: Option<RoundOutcome>,
    /// 结束时间。
    pub finished_at: Option<String>,
}

impl Round {
    /// 新的一轮。
    pub fn new(id: String, number: u64, now: &str) -> Self {
        Self {
            id,
            number,
            started_at: now.to_owned(),
            plan: None,
            steps: Vec::new(),
            locked: Vec::new(),
            commit: None,
            pauses: Vec::new(),
            rollback: Vec::new(),
            verification: None,
            bulk: Vec::new(),
            outcome: None,
            finished_at: None,
        }
    }

    /// 最近一次自动执行的结果是否为“未知”：这时需要用户在游戏中检查背包。
    pub fn needs_game_check(&self) -> bool {
        self.bulk
            .last()
            .is_some_and(|a| a.outcome == Some(BulkOutcome::Unknown))
    }

    /// 已执行步骤中成功锁定的件数。
    pub fn locked_count(&self) -> usize {
        self.steps
            .iter()
            .filter(|s| s.outcome == StepOutcome::Locked)
            .count()
    }
}

/// 一轮的摘要回执。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RoundReceipt {
    /// schema。
    pub schema: u32,
    /// 回执 ID：`managed-<轮次 ID>`。
    pub id: String,
    /// 写出时的状态。
    pub status: Status,
    /// 暂停或停止的原因。
    pub reason: Option<String>,
    /// 停止的结果。
    pub stop: Option<StopOutcome>,
    /// 是否严重错误。
    pub critical: bool,
    /// 自动执行结果未知，需要用户在游戏中检查背包后再继续。
    pub check_game: bool,
    /// 运行模式：托管只在允许写入时执行锁定，计划总是完整生成。
    pub mode: &'static str,
    /// 游戏版本。
    pub game_build: Option<String>,
    /// 轮次。
    pub round: Round,
    /// 写出时间。
    pub written_at: String,
}

impl RoundReceipt {
    /// 一句中文摘要。
    pub fn summary_text(&self) -> String {
        let r = &self.round;
        let outcome = match r.outcome {
            Some(RoundOutcome::Completed) => "完成",
            Some(RoundOutcome::NothingToDo) => "无事可做",
            Some(RoundOutcome::Stopped) => "已停止",
            Some(RoundOutcome::RolledBack) => "已回滚",
            Some(RoundOutcome::RollbackIncomplete) => "回滚未完成",
            Some(RoundOutcome::Critical) => "严重错误",
            None => "进行中",
        };
        let mut text = format!("第 {} 轮{outcome}：锁定 {} 件", r.number, r.locked.len());
        if let Some(attempt) = r.bulk.last() {
            text.push_str(&format!("，自动执行 {}", attempt.outcome_name()));
        }
        if let Some(v) = &r.verification {
            text.push_str(&format!(
                "，核验 {} 件，丢失 {} 件，处理 {} 件",
                v.checked,
                v.missing.len(),
                v.processed
            ));
        }
        if let Some(reason) = &self.reason {
            text.push('；');
            text.push_str(reason);
        }
        text
    }
}
