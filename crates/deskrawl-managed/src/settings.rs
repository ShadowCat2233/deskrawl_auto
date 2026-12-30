//! 托管设置与 `managed` 文档（`config/managed.json`，schema 1）。

use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

use crate::deep::settings::DeepSettings;
use crate::machine::MachineState;

/// `managed` 文档当前 schema。
pub const MANAGED_SCHEMA: u32 = 1;
/// 等待用户的默认超时（分钟）。
pub const DEFAULT_AWAIT_TIMEOUT_MINUTES: u32 = 10;
/// 等待用户超时的取值范围（分钟）。
pub const AWAIT_TIMEOUT_RANGE: RangeInclusive<u32> = 1..=60;
/// 每轮最多锁定的件数（与 M7 单批上限一致）。
pub const MAX_LOCKS_PER_ROUND: usize = 50;
/// `max_cycles` 的上限。
pub const MAX_CYCLES_LIMIT: u32 = 10_000;
/// `time_budget_minutes` 的上限（一周）。
pub const MAX_TIME_BUDGET_MINUTES: u32 = 7 * 24 * 60;

/// 请用户在游戏中执行的批量操作。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BulkAction {
    /// 按品质全部分解（只作用于该品质的装备）。
    Salvage,
    /// 商人面板的全部出售（具体范围由游戏面板上的开关决定）。
    Sell,
    /// 仓库面板的全部存入。默认值：唯一不消耗物品的批量操作。
    #[default]
    Deposit,
}

impl BulkAction {
    /// 中文名。
    pub fn label(self) -> &'static str {
        match self {
            Self::Salvage => "全部分解",
            Self::Sell => "全部出售",
            Self::Deposit => "全部存入",
        }
    }
}

/// 托管设置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ManagedSettings {
    /// 批量操作。
    pub action: BulkAction,
    /// 分解的品质（枚举常量名）；`action` 为 `salvage` 时必填。
    pub salvage_rarity: Option<String>,
    /// 等待用户的超时（分钟）。
    pub await_timeout_minutes: u32,
    /// 完成多少轮后停止；0 表示不限。
    pub max_cycles: u32,
    /// 运行多少分钟后停止；0 表示不限。
    pub time_budget_minutes: u32,
    /// 是否由进程内执行器自动执行批量动作（D-022）。默认 `false`：发布版必须由用户自己打开；
    /// 旧文档没有该字段时按 `false` 读入（`serde(default)`），无需迁移 schema。
    pub auto_execute: bool,
    /// M13 深度托管扩展设置（默认关闭，旧文档缺失时按默认安全值读入）。
    #[serde(default)]
    pub deep: DeepSettings,
}

impl Default for ManagedSettings {
    fn default() -> Self {
        Self {
            action: BulkAction::default(),
            salvage_rarity: None,
            await_timeout_minutes: DEFAULT_AWAIT_TIMEOUT_MINUTES,
            max_cycles: 0,
            time_budget_minutes: 0,
            auto_execute: false,
            deep: DeepSettings::default(),
        }
    }
}

impl ManagedSettings {
    /// 校验取值范围；返回全部问题。
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        if !AWAIT_TIMEOUT_RANGE.contains(&self.await_timeout_minutes) {
            errors.push(format!(
                "await_timeout_minutes 应为 {}–{}",
                AWAIT_TIMEOUT_RANGE.start(),
                AWAIT_TIMEOUT_RANGE.end()
            ));
        }
        if self.max_cycles > MAX_CYCLES_LIMIT {
            errors.push(format!("max_cycles 应为 0–{MAX_CYCLES_LIMIT}"));
        }
        if self.time_budget_minutes > MAX_TIME_BUDGET_MINUTES {
            errors.push(format!(
                "time_budget_minutes 应为 0–{MAX_TIME_BUDGET_MINUTES}"
            ));
        }
        match (&self.salvage_rarity, self.action) {
            (Some(name), _) if name.trim().is_empty() || name.len() > 64 => {
                errors.push("salvage_rarity 应为 1–64 字符的品质常量名".to_owned());
            }
            (None, BulkAction::Salvage) => {
                errors.push("action 为 salvage 时必须选择 salvage_rarity".to_owned());
            }
            _ => {}
        }
        if let Err(deep_errors) = self.deep.validate() {
            errors.extend(deep_errors);
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    /// 由 JSON 解析并校验。
    pub fn from_value(value: &serde_json::Value) -> Result<Self, Vec<String>> {
        let mut settings: Self = serde_json::from_value(value.clone())
            .map_err(|e| vec![format!("设置格式错误：{e}")])?;
        settings.deep.equip_upgrade.migrate_legacy_slot_keys();
        settings.validate()?;
        Ok(settings)
    }
}

/// `managed` 文档：设置与持久化的状态机状态。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ManagedDocument {
    /// schema，固定为 [`MANAGED_SCHEMA`]。
    pub schema: u32,
    /// 设置。
    pub settings: ManagedSettings,
    /// 状态机状态。
    pub state: MachineState,
}

impl Default for ManagedDocument {
    fn default() -> Self {
        Self {
            schema: MANAGED_SCHEMA,
            settings: ManagedSettings::default(),
            state: MachineState::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn defaults_are_valid_and_reversible() {
        let settings = ManagedSettings::default();
        assert_eq!(settings.action, BulkAction::Deposit);
        assert_eq!(settings.await_timeout_minutes, 10);
        settings.validate().unwrap();
        let value = serde_json::to_value(&settings).unwrap();
        assert_eq!(ManagedSettings::from_value(&value).unwrap(), settings);
    }

    #[test]
    fn invalid_values_are_reported_together() {
        let errors = ManagedSettings::from_value(&serde_json::json!({
            "action": "salvage",
            "await_timeout_minutes": 0,
            "max_cycles": 10_001,
            "time_budget_minutes": 99_999
        }))
        .unwrap_err();
        assert_eq!(errors.len(), 4, "{errors:?}");
        assert!(ManagedSettings::from_value(&serde_json::json!({"bogus": 1})).is_err());
        assert!(ManagedSettings::from_value(&serde_json::json!({"action": "melt"})).is_err());
        let ok = ManagedSettings::from_value(&serde_json::json!({
            "action": "salvage",
            "salvage_rarity": "TierPlain",
            "await_timeout_minutes": 60
        }))
        .unwrap();
        assert_eq!(ok.salvage_rarity.as_deref(), Some("TierPlain"));
    }

    #[test]
    fn document_fills_missing_fields() {
        let doc: ManagedDocument =
            serde_json::from_value(serde_json::json!({"schema": 1})).unwrap();
        assert_eq!(doc, ManagedDocument::default());
    }

    #[test]
    fn auto_execute_defaults_to_false_and_old_documents_still_load() {
        assert!(!ManagedSettings::default().auto_execute);
        // M8 时期的文档没有 auto_execute 字段，状态也没有新增字段。
        let doc: ManagedDocument = serde_json::from_value(serde_json::json!({
            "schema": 1,
            "settings": {"action": "deposit", "salvage_rarity": null,
                         "await_timeout_minutes": 10, "max_cycles": 0, "time_budget_minutes": 0},
            "state": {"status": "paused", "reason": "旧原因", "cycles": 2, "rounds": 3}
        }))
        .unwrap();
        assert!(!doc.settings.auto_execute);
        assert_eq!(doc.state.manual, None);
        assert_eq!(doc.state.not_started, 0);
        assert_eq!(doc.state.cycles, 2);
    }

    #[test]
    fn auto_execute_round_trips() {
        let settings =
            ManagedSettings::from_value(&serde_json::json!({"auto_execute": true})).unwrap();
        assert!(settings.auto_execute);
        let value = serde_json::to_value(&settings).unwrap();
        assert_eq!(value["auto_execute"], true);
        assert!(ManagedSettings::from_value(&serde_json::json!({"auto_execute": "yes"})).is_err());
    }
}
