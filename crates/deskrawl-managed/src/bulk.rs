//! 自动执行批量动作（`docs/executor-spec.md` 第 6 节）：为什么走人工步骤，以及每次执行的记录。

use serde::{Deserialize, Serialize};

use crate::backend::{BulkMode, BulkOutcome, BulkResult, UnavailableReason};
use crate::settings::BulkAction;

/// 连续多少次“未开始执行”后停止。
pub const MAX_NOT_STARTED: u32 = 3;

/// 提交点之后没有自动执行、而是请用户在游戏中按按钮的原因（供界面显示）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ManualReason {
    /// 设置中没有打开 `auto_execute`。
    AutoExecuteOff,
    /// 在线角色，且设置中没有打开 `writes.allow_online`。
    OnlineNotAllowed,
    /// 本数据目录还没有成功的自动执行：首次只允许全部存入（D-023）。
    FirstApplyDepositOnly,
    /// 执行器不可用。
    ExecutorUnavailable {
        /// 原因。
        reason: UnavailableReason,
    },
    /// 本会话中用户还没有确认“没有在拖拽物品”。
    DragNotConfirmed,
}

impl ManualReason {
    /// 中文说明。
    pub fn text(&self) -> String {
        match self {
            Self::AutoExecuteOff => "未打开自动执行".to_owned(),
            Self::OnlineNotAllowed => "当前是在线角色：设置中未允许对在线角色写入".to_owned(),
            Self::FirstApplyDepositOnly => {
                "本数据目录首次自动执行成功前只允许全部存入，分解与出售保持人工步骤（D-023）"
                    .to_owned()
            }
            Self::ExecutorUnavailable { reason } => format!("执行器不可用：{}", reason.text()),
            Self::DragNotConfirmed => "本次会话尚未确认“没有在拖拽物品”".to_owned(),
        }
    }
}

/// 一次自动执行的记录（写入轮次回执；只记录执行回执编号，真实回执由应用层写出）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BulkAttempt {
    /// 时间。
    pub at: String,
    /// 批量动作。
    pub action: BulkAction,
    /// 分解的品质。
    pub rarity: Option<String>,
    /// 执行模式。
    pub mode: BulkMode,
    /// 结果；`perform` 返回错误时为 `None`。
    pub outcome: Option<BulkOutcome>,
    /// 游戏方法的返回值。
    pub returned: Option<(i32, i32)>,
    /// 执行前的背包摘要。
    pub before_signature: Option<String>,
    /// 执行后的背包摘要。
    pub after_signature: Option<String>,
    /// 托管异常文本。
    pub exception: Option<String>,
    /// 说明（拒绝原因、`perform` 的错误等）。
    pub detail: Option<String>,
    /// 执行回执编号。
    pub receipt: Option<String>,
}

impl BulkAttempt {
    /// 由 `perform` 的结果生成。
    pub fn from_result(
        at: &str,
        action: BulkAction,
        rarity: Option<String>,
        mode: BulkMode,
        result: &BulkResult,
    ) -> Self {
        Self {
            at: at.to_owned(),
            action,
            rarity,
            mode,
            outcome: Some(result.outcome),
            returned: result.returned,
            before_signature: result.before_signature.clone(),
            after_signature: result.after_signature.clone(),
            exception: result.exception.clone(),
            detail: result.detail.clone(),
            receipt: Some(result.receipt.clone()),
        }
    }

    /// `perform` 返回错误时的记录。
    pub fn from_error(
        at: &str,
        action: BulkAction,
        rarity: Option<String>,
        mode: BulkMode,
        error: String,
    ) -> Self {
        Self {
            at: at.to_owned(),
            action,
            rarity,
            mode,
            outcome: None,
            returned: None,
            before_signature: None,
            after_signature: None,
            exception: None,
            detail: Some(error),
            receipt: None,
        }
    }

    /// 结果名（`perform` 出错时为 `error`）。
    pub fn outcome_name(&self) -> &'static str {
        self.outcome.map_or("error", BulkOutcome::name)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn manual_reasons_serialize_with_a_kind_tag() {
        let value = serde_json::to_value(ManualReason::AutoExecuteOff).unwrap();
        assert_eq!(value, serde_json::json!({"kind": "auto_execute_off"}));
        let reason = ManualReason::ExecutorUnavailable {
            reason: UnavailableReason::Other("没有 actions.json".to_owned()),
        };
        let value = serde_json::to_value(&reason).unwrap();
        assert_eq!(value["kind"], "executor_unavailable");
        assert_eq!(value["reason"]["kind"], "other");
        assert_eq!(value["reason"]["detail"], "没有 actions.json");
        let back: ManualReason = serde_json::from_value(value).unwrap();
        assert_eq!(back, reason);
        assert!(reason.text().contains("没有 actions.json"));
        let not_impl = serde_json::to_value(UnavailableReason::NotImplemented).unwrap();
        assert_eq!(not_impl, serde_json::json!({"kind": "not_implemented"}));
    }
}
