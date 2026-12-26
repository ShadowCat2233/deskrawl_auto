//! 后端抽象：状态机经它读取游戏、写入锁定与取得时间。

use deskrawl_core::{EnumCatalog, ItemCatalog, RuleSet, Snapshot};
use deskrawl_game::{GameStatus, SaveState};
use serde::{Deserialize, Serialize};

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
    /// 可选物品目录（用于硬保护识别细分类，如金条、缰绳、符文）。
    pub item_catalog: Option<ItemCatalog>,
    /// 写入锁定会被拒绝的原因：写入支持不可用，或在线角色且未允许对在线角色写入。
    pub write_refusal: Option<String>,
    /// 本数据目录中是否已有成功的锁定写入（首次只允许 1 件）。
    pub applied_before: bool,
    /// M13 当前已穿戴装备摘要（可选，不支持的后端为 `None`）。
    pub equipment: Option<crate::deep::types::EquippedSummary>,
    /// M13 地图候选列表（默认空数组）。
    pub maps: Vec<crate::deep::types::MapCandidateLite>,
    /// `WorldDifficulty` 常量 `(名称, 数值)`。
    pub world_difficulties: Vec<(String, i64)>,
    /// `EquipSlotId` 常量 `(名称, 数值)`。
    pub equip_slot_ids: Vec<(String, i64)>,
    /// `HeroClass` 常量 `(名称, 数值)`。
    pub hero_classes: Vec<(String, i64)>,
    /// `CharacterMode` 常量 `(名称, 数值)`（用于重连模式映射）。
    pub character_modes: Vec<(String, i64)>,
}

impl Default for Observation {
    fn default() -> Self {
        Self {
            game_build: None,
            save: Err("默认空观察未连接存档".to_owned()),
            status: GameStatus::default(),
            snapshot: Err("默认空观察无快照".to_owned()),
            rules: RuleSet::default(),
            catalog: EnumCatalog::default(),
            item_catalog: None,
            write_refusal: None,
            applied_before: false,
            equipment: None,
            maps: Vec::new(),
            world_difficulties: Vec::new(),
            equip_slot_ids: Vec::new(),
            hero_classes: Vec::new(),
            character_modes: Vec::new(),
        }
    }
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
    /// 执行器不可用（后端没有实现或尚未启用）。
    #[error("执行器不可用")]
    ExecutorUnavailable,
}

/// 执行器不可用的原因。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum UnavailableReason {
    /// 后端没有实现执行器（默认实现）。
    NotImplemented,
    /// 其他原因（例如适配包没有 `actions.json`、启用前核对失败），附中文说明。
    Other(String),
}

impl UnavailableReason {
    /// 中文说明。
    pub fn text(&self) -> String {
        match self {
            Self::NotImplemented => "后端没有实现执行器".to_owned(),
            Self::Other(detail) => detail.clone(),
        }
    }
}

/// 执行器状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "reason", rename_all = "snake_case")]
pub enum ExecutorStatus {
    /// 可用：已加载并通过启用前核对。
    Available,
    /// 不可用。
    Unavailable(UnavailableReason),
}

/// 执行模式（`docs/executor-spike.md` 第 4.6 节）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BulkMode {
    /// 完整前置检查，不调用游戏方法。
    DryRun,
    /// 只用于存入，且背包恰好有一件未锁定物品。
    Test,
    /// 完整流程。状态机只使用这一种。
    #[default]
    Apply,
}

/// 一次批量执行的请求（`docs/executor-spike.md` 第 5.1 节）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BulkRequest {
    /// 轮次 ID。
    pub round_id: String,
    /// 批量动作。
    pub action: BulkAction,
    /// 分解的品质常量名（只用于分解）。
    pub rarity: Option<String>,
    /// 执行模式。
    pub mode: BulkMode,
    /// 提交点时的背包摘要：执行器读到的背包与之不同就拒绝，防止在计划之外的背包上执行。
    pub expected_signature: String,
}

/// 批量执行的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BulkOutcome {
    /// 已执行，至少处理了一件。
    Ok,
    /// 已执行，没有可处理的物品。
    NoOp,
    /// 没有开始执行（可重试）。
    NotStarted,
    /// 执行失败（例如托管异常）。
    Failed,
    /// 不知道是否执行（例如执行中超时或游戏退出），需要用户检查游戏。
    Unknown,
    /// 执行器在调用前拒绝（前置检查不通过）。
    Refused,
}

impl BulkOutcome {
    /// 文档中的名称。
    pub fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::NoOp => "no_op",
            Self::NotStarted => "not_started",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
            Self::Refused => "refused",
        }
    }
}

/// 一次批量执行的回报。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BulkResult {
    /// 结果。
    pub outcome: BulkOutcome,
    /// 游戏方法的返回值：分解为 `(件数, 0)`，存入为 `(存入格数, 未放入格数)`，出售没有返回值。
    pub returned: Option<(i32, i32)>,
    /// 执行前的背包摘要。
    pub before_signature: Option<String>,
    /// 执行后的背包摘要。
    pub after_signature: Option<String>,
    /// 托管异常文本。
    pub exception: Option<String>,
    /// 拒绝或失败的说明。
    pub detail: Option<String>,
    /// 执行回执编号（真实的 `ExecReceipt` 由应用层写出）。
    pub receipt: String,
}

/// 托管模式的后端。实现者不得模拟输入，也不得改动锁定以外的任何数据；游戏函数只能经
/// [`ManagedBackend::perform`] 由进程内执行器调用（D-022、D-023）。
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

    /// 执行器状态。默认不可用，使没有执行器的后端保持 M8 的人工步骤。
    fn executor_status(&mut self) -> ExecutorStatus {
        ExecutorStatus::Unavailable(UnavailableReason::NotImplemented)
    }

    /// 调用一次批量动作。默认返回 [`ManagedError::ExecutorUnavailable`]。
    fn perform(&mut self, request: &BulkRequest) -> Result<BulkResult, ManagedError> {
        let _ = request;
        Err(ManagedError::ExecutorUnavailable)
    }

    /// 本会话中用户是否已在界面确认“没有在拖拽物品”（D-023）。默认 `false`：未确认就不自动执行。
    fn drag_confirmed(&self) -> bool {
        false
    }

    /// 设置 `writes.allow_online` 的值。默认 `false`：拿不到设置时按不允许处理在线角色。
    fn writes_allow_online(&self) -> bool {
        false
    }

    /// 本数据目录中是否已有成功的自动执行（`apply`）。默认 `false`：首次只允许全部存入（D-023）。
    fn bulk_applied_before(&self) -> bool {
        false
    }

    /// 投递一次 M13 原生单步动作并同步等待组件响应（仅宿主进程内调用游戏函数，D-022/D-020）。
    fn perform_native(
        &mut self,
        request: &crate::deep::types::NativeRequest,
    ) -> Result<crate::deep::types::NativeResult, ManagedError> {
        let _ = request;
        Err(ManagedError::ExecutorUnavailable)
    }

    /// 宿主只读读取已穿戴装备摘要（默认 `Ok(None)`）。
    fn equipment_summary(
        &mut self,
    ) -> Result<Option<crate::deep::types::EquippedSummary>, ManagedError> {
        Ok(None)
    }
}
