//! M13 深度托管领域纯数据类型与运行时状态（全部可序列化、无地址/无 uid 明文持久化）。

use std::collections::BTreeMap;

use deskrawl_core::Affix;
use serde::{Deserialize, Serialize};

use crate::backend::BulkOutcome;
use crate::settings::BulkAction;

/// 地图候选镜像类型（字段与 `deskrawl-game` 的 `MapCandidate` 完全相同）。
pub type MapCandidateLite = deskrawl_game::MapCandidate;

/// 当前穿戴装备槽摘要（轻量纯数据，避免测试直接构造游戏快照嵌套结构）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EquippedSummary {
    /// 已穿戴槽位列表（空槽可不在列表中，或 `affixes` 为空表示空槽）。
    pub slots: Vec<EquippedSummarySlot>,
    /// 英雄职业掩码/标志值（`HeroClass` 为位标志枚举，可直接做 `class_mask & hero_class` 按位与预检）。
    pub hero_class: Option<i32>,
}

/// 一个已穿戴槽位摘要。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EquippedSummarySlot {
    /// 槽位数值（`EquipSlotId` 数值）。
    pub slot_value: i32,
    /// 槽位常量名（`EquipSlotId` 常量名）。
    pub slot_name: String,
    /// 当前穿戴装备 uid（用于回读核对身份，不经回执持久化）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
    /// 当前穿戴词条列表（空槽为空列表，参考总分按 0 计）。
    pub affixes: Vec<Affix>,
}

/// 深度托管可调用的原生动作领域枚举（与协议 `Command` 一一对应，映射代码在 `deskrawl-app`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeAction {
    /// 分批拾取地面掉落物。
    PickupGround {
        /// 单次最多拾取件数。
        max_pickups: u32,
    },
    /// 马车真实载货单件收取并剪枝。
    CarriageCollect {
        /// 单次最多收取件数。
        max_collect: u32,
    },
    /// 单步开启下一个未锁定宝箱。
    OpenNextChest {
        /// 起始背包格下标加 1（0 表示从头扫描）。
        min_slot_plus_one: u32,
    },
    /// 回城或取消传送读条。
    ReturnTown {
        /// true 表示取消读条，false 表示正常发起回城。
        cancel: bool,
    },
    /// 进入普通图或神话图。
    EnterMap {
        /// 目标地图资产键。
        map_id: String,
        /// 神话目标层数（普通图为 0）。
        mythic_tier: u32,
        /// 是否要求当前在城镇。
        require_town: bool,
    },
    /// 切换世界难度。
    SetDifficulty {
        /// `WorldDifficulty` 枚举整数值。
        difficulty: u32,
    },
    /// 单件换装。
    EquipItem {
        /// 目标槽位 `EquipSlotId` 数值。
        equip_slot_id: u32,
        /// 源背包格下标。
        src_index: u32,
    },
    /// 神话结算推进（重刷当前层或进入下一层）。
    MythicAdvance {
        /// true 表示进入下一层，false 表示重刷当前层。
        next_tier: bool,
    },
    /// 死亡恢复（原地复活或回城恢复）。
    RecoverDeath {
        /// true 表示回城恢复，false 表示原地复活重开。
        retreat: bool,
    },
    /// 断线重连加载角色槽位（首参 `newCharacter=false` 固定由协议层保证）。
    ReconnectSlot {
        /// `CharacterMode` 整数值。
        mode: i32,
        /// 角色槽位序号。
        slot_index: u32,
    },
    /// 设置游戏原生自动推进模式（`0`=Off、`1`=Rerun、`2`=NextStage）。
    SetAutoRunMode {
        /// 目标 `AutoRunMode` 枚举整数值（0..=2）。
        mode: u32,
    },
}

impl NativeAction {
    /// 稳定的 snake_case 标签（回执 `action` 字段与 `kind_tag`）。
    pub fn kind_tag(&self) -> &'static str {
        match self {
            Self::PickupGround { .. } => "pickup_ground",
            Self::CarriageCollect { .. } => "carriage_collect",
            Self::OpenNextChest { .. } => "open_next_chest",
            Self::ReturnTown { .. } => "return_town",
            Self::EnterMap { .. } => "enter_map",
            Self::SetDifficulty { .. } => "set_difficulty",
            Self::EquipItem { .. } => "equip_item",
            Self::MythicAdvance { .. } => "mythic_advance",
            Self::RecoverDeath { .. } => "recover_death",
            Self::ReconnectSlot { .. } => "reconnect_slot",
            Self::SetAutoRunMode { .. } => "set_auto_run_mode",
        }
    }

    /// 中文动作摘要标签（回执 `summary` 用，不含内存地址）。
    pub fn label(&self) -> &'static str {
        match self {
            Self::PickupGround { .. } => "拾取地面掉落",
            Self::CarriageCollect { .. } => "马车收取",
            Self::OpenNextChest { .. } => "开启一个宝箱",
            Self::ReturnTown { cancel } => {
                if *cancel {
                    "取消传送读条"
                } else {
                    "主动回城"
                }
            }
            Self::EnterMap { mythic_tier, .. } => {
                if *mythic_tier > 0 {
                    "进入神话关卡"
                } else {
                    "进入普通关卡"
                }
            }
            Self::SetDifficulty { .. } => "切换世界难度",
            Self::EquipItem { .. } => "单件换装",
            Self::MythicAdvance { .. } => "神话裂隙推进",
            Self::RecoverDeath { retreat } => {
                if *retreat {
                    "死亡回城恢复"
                } else {
                    "原地复活重开"
                }
            }
            Self::ReconnectSlot { .. } => "加载角色槽位重连",
            Self::SetAutoRunMode { mode } => match mode {
                0 => "关闭游戏自动推进",
                1 => "开启游戏自动重刷",
                _ => "开启游戏自动下一图",
            },
        }
    }
}

/// 一次原生单步动作请求（仅宿主进程内使用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeRequest {
    /// 领域动作。
    pub action: NativeAction,
    /// 请求/幂等标识。
    pub request_id: String,
    /// 期望的提交前背包摘要（`None` 映射协议 `expected_signature = 0`）。
    pub expected_signature: Option<u64>,
    /// 中文可读动作名。
    pub kind_label: String,
}

/// 一次原生单步动作结果（镜像 `BulkResult` 以便复用展示与回执逻辑）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeResult {
    /// 结果大类。
    pub outcome: BulkOutcome,
    /// 组件返回的 `(returned_a, returned_b)`。
    pub returned: Option<(i32, i32)>,
    /// 执行前背包摘要。
    pub before_signature: Option<String>,
    /// 执行后背包摘要。
    pub after_signature: Option<String>,
    /// 托管异常文本。
    pub exception: Option<String>,
    /// 拒绝/失败/补充中文说明。
    pub detail: Option<String>,
    /// 回执编号。
    pub receipt: String,
    /// 换装半途失败标记（为 true 时状态机必须立即暂停人工检查，绝不重试）。
    pub partial_equip: bool,
    /// 结构化拒绝原因短标签（如 `entry_requirements_failed`/`unclaimed_loot`/`cooldown_or_not_ready`/`item_not_found`/`difficulty_locked`），供宿主回读裁决而无需解析中文文本。
    pub refusal_kind: Option<String>,
}

impl Default for NativeResult {
    fn default() -> Self {
        Self {
            outcome: BulkOutcome::Unknown,
            returned: None,
            before_signature: None,
            after_signature: None,
            exception: None,
            detail: None,
            receipt: String::new(),
            partial_equip: false,
            refusal_kind: None,
        }
    }
}

impl NativeResult {
    /// 构造一个 `Refused` 结果并附带结构化拒绝原因短标签。
    pub fn refused(reason_kind: &str, detail: &str) -> Self {
        Self {
            outcome: BulkOutcome::Refused,
            detail: Some(detail.to_owned()),
            refusal_kind: Some(reason_kind.to_owned()),
            ..Self::default()
        }
    }

    /// 构造一个普通 `Ok` 结果。
    pub fn ok() -> Self {
        Self {
            outcome: BulkOutcome::Ok,
            ..Self::default()
        }
    }

    /// 构造一个 `NoOp` 结果。
    pub fn noop() -> Self {
        Self {
            outcome: BulkOutcome::NoOp,
            ..Self::default()
        }
    }
}

/// 自动换装候选（`delta` 为参考战力提升，`expected_uid` 仅用于会话内回读核对，不写入回执明文）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EquipCandidate {
    /// 计划生成时的源背包格下标（执行时以 `uid_digest` 在最新背包重新定位）。
    pub src_index: u32,
    /// 目标槽位 `EquipSlotId` 数值。
    pub equip_slot_id: u32,
    /// 目标槽位常量名。
    pub equip_slot_name: String,
    /// 参考战力提升 `delta`。
    pub delta: f64,
    /// 计划时源格 uid 摘要。
    pub uid_digest: Option<String>,
    /// 预期换上物品的 uid（会话内核对用；序列化跳过，重启后重新规划）。
    #[serde(default, skip_serializing)]
    pub expected_uid: Option<String>,
    /// 计划时目标槽旧装 uid 摘要（仅用于诊断，不持久化）。
    #[serde(default, skip_serializing)]
    pub old_uid_digest: Option<String>,
}

impl Eq for EquipCandidate {}

/// 原生动作回读后只读核验的强类型目标（绝不解析字符串判断预期）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingTarget {
    /// 进入目标地图并等待地图/层数匹配。
    EnterMap {
        /// 目标地图 ID。
        map_id: String,
        /// 预期神话层数（普通图 0）。
        mythic_tier: u32,
    },
    /// 回城（等待区域为 Town）。
    ReturnTown {
        /// 是否来自死亡回城恢复（需强制地面拾取一次）。
        after_death: bool,
    },
    /// 切换难度（等待静态难度字段回读到预期值）。
    Difficulty {
        /// 预期难度数值。
        expected: u32,
    },
    /// 神话推进（等待面板关闭/层数变化并经过稳定确认）。
    Mythic {
        /// 是否预期进入下一层。
        expect_next_tier: bool,
        /// 推进前所在层数。
        prev_tier: i32,
    },
    /// 死亡恢复（等待玩家不再 `Dead`）。
    DeathRecover {
        /// 是否回城恢复。
        retreat: bool,
    },
    /// 重连（等待进入 Playing 且模式匹配）。
    Reconnect {
        /// 预期 `CharacterMode` 数值。
        mode: i32,
        /// 槽位序号。
        slot_index: u32,
    },
    /// 地面拾取（核对掉落数下降或背包摘要变化）。
    Pickup {
        /// 投递前地面掉落数。
        before_drops: Option<i64>,
        /// 投递前背包签名。
        prev_inv_sig: Option<String>,
    },
    /// 马车收取（核对载货数下降或背包摘要变化）。
    Carriage {
        /// 投递前载货数。
        before_items: Option<i64>,
        /// 投递前背包签名。
        prev_inv_sig: Option<String>,
    },
    /// 开箱（核对背包签名变化或已开槽变化）。
    Chest {
        /// 组件返回的槽位下标（未知为 -1）。
        slot_index: i32,
        /// 投递前背包签名摘要。
        before_uid: Option<String>,
    },
    /// 单件换装（核对目标槽装备身份）。
    Equip {
        /// 目标槽位数值。
        equip_slot_id: u32,
        /// 计划源格下标。
        src_index: u32,
        /// 预期新装备 uid 摘要（核对装备槽 `uid` 摘要匹配）。
        expected_uid_digest: String,
        /// 换前旧装备 uid 摘要。
        old_uid_digest: Option<String>,
        /// 预期新装备 uid（会话内精确比对用）。
        expected_uid: Option<String>,
    },
}

/// 已拿到 `NativeResult` 但尚待只读回读确认的进行中原生动作（不跨重启持久化）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingNative {
    /// 中文动作标签。
    pub action_label: String,
    /// 发起时间（Unix 毫秒）。
    pub sent_ms: u64,
    /// 回读超时截止时间（Unix 毫秒）。
    pub deadline_ms: u64,
    /// 原语标签（`NativeAction::kind_tag`）。
    pub kind_tag: String,
    /// 参数摘要文本（只含地图 ID/层数等可显示参数，不含地址）。
    pub param_summary: String,
    /// 强类型预期目标。
    pub target: PendingTarget,
}

/// 回城整理完成后下一步意图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TownAfterIntent {
    /// 选择下一个目标地图入图。
    EnterTarget,
    /// 重新进入刚刷的同一张图。
    ContinueSameMap,
    /// 整理完成后停止。
    StopAfterSort,
    /// 回城整理后重进同一神话图同一层。
    ReenterMythic {
        /// 神话地图 ID。
        map_id: String,
        /// 重进层数。
        tier: u32,
    },
}

/// 目标选择决策（纯函数 `choose_next_target` 输出）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetDecision {
    /// 进入目标地图。
    Target {
        /// 地图 ID。
        map_id: String,
        /// 神话层数（普通图 0）。
        mythic_tier: u32,
        /// 是否世界首领图。
        is_world_boss: bool,
        /// 是否神话图。
        is_mythic: bool,
        /// 来自哪个优先策略（非优先策略回退时为 `None`）。
        from_priority: Option<crate::deep::settings::FarmPriority>,
    },
    /// 先切换到指定难度（随后重新调 `choose_next_target` 拿入图目标）。
    DifficultyStep {
        /// 目标难度数值。
        difficulty: u32,
        /// 目标难度常量名。
        label: String,
    },
    /// 没有可用目标（附中文原因，状态机据此回城或暂停）。
    NoTarget(String),
}

/// 品质分桶执行器的内存态（桶阶段瞬时状态，重启后从 `TownNativePrep` 安全步重新评估）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BucketRuntime {
    /// 桶品质常量名。
    pub rarity_name: String,
    /// 桶批量动作。
    pub action: BulkAction,
    /// 当前阶段。
    pub phase: BucketPhase,
    /// 下一个要执行的锁定步骤下标。
    pub step_index: usize,
    /// 解锁阶段当前锁的失败尝试次数。
    pub unlock_fails: u32,
    /// 警告/跳过说明（汇总进日志与轮次记录）。
    pub notes: Vec<String>,
    /// 若在解锁阶段结束后需按失败/满仓处理的原因。
    pub fail_after_unlock: Option<String>,
    /// 本桶已完成的 `perform` 结果（只投递一次，靠该字段防重复提交）。
    pub last_result: Option<crate::backend::BulkResult>,
    /// 是否为旧非分桶 `make_plan` 计划（true 时提交前不强制 `unlocked_outside_affected`，完成后直接结束第 4 步）。
    pub legacy_plan: bool,
    /// 人工步骤完成后标记（用户在游戏中按完批量按钮并已确认背包变化）。
    pub manual_completed: bool,
    /// 人工步骤开始等待的时间（仅内存）。
    pub manual_since_ms: u64,
}

/// 桶执行器阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BucketPhase {
    /// 正在按 `plan.locks` 加临时锁。
    Locking,
    /// 提交前复核暴露面与硬保护。
    CheckingExposed,
    /// 调用批量 `perform` 并核验。
    Performing,
    /// 清理本桶临时锁（只解 `round.locked`）。
    Unlocking,
}

/// 深度托管运行时状态（挂在 `MachineState.deep`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeepRuntime {
    /// 双图轮刷游标（0 或 1）。
    pub map_cursor: u32,
    /// 当前战斗图开始时间（Unix 毫秒）。
    pub map_started_ms: Option<u64>,
    /// 上次进度指纹（波次/敌人/局状态）。
    pub map_progress_fingerprint: Option<String>,
    /// 进度指纹上次变化时间。
    pub map_progress_changed_ms: Option<u64>,
    /// 本图累计死亡/超时回退次数。
    pub deaths_in_map: u32,
    /// 稳定确认计数。
    pub stable_count: u32,
    /// 上次稳定键。
    pub last_stability_key: Option<String>,
    /// 上次稳定采样时间。
    pub last_stable_sample_ms: u64,
    /// 本轮稳定确认开始时间。
    pub stabilizing_since_ms: Option<u64>,
    /// 本轮回城超时是否已尝试过取消读条。
    pub cancel_tried: bool,
    /// 本次运行是否已确认游戏原生自动推进（AutoRunMode）被压为 Off。
    #[serde(default)]
    pub auto_run_suppressed: bool,
    /// 已发起、待只读回读核验的原生动作（不跨重启持久化）。
    #[serde(skip)]
    pub pending_native: Option<PendingNative>,
    /// 回城整理子步骤（0 地面拾取、1 马车、2 开箱、3 换装、4 分桶/批量处置、5 完成裁决）。
    pub town_prep_step: u32,
    /// 本次回城已开宝箱数。
    pub chests_done: u32,
    /// 连续冷却开箱失败次数。
    pub chest_failures: u32,
    /// 下次允许开箱时间。
    pub next_chest_ms: u64,
    /// 自动换装候选队列（仅内存缓存，重启恢复后重新规划）。
    #[serde(skip)]
    pub equip_queue: Vec<EquipCandidate>,
    /// 换装队列游标（仅内存）。
    #[serde(skip)]
    pub equip_index: usize,
    /// 换装队列是否已在本步初始化（仅内存）。
    #[serde(skip)]
    pub equip_initialized: bool,
    /// 本次整理待处理品质桶队列。
    pub dispo_buckets: Vec<String>,
    /// 当前处理桶游标。
    pub dispo_index: usize,
    /// 当前桶执行器内存态（重启恢复后不恢复半锁状态，由安全步重新评估）。
    #[serde(skip)]
    pub bucket: Option<BucketRuntime>,
    /// 优先策略冷却截止时间（Unix 毫秒）。
    pub priority_cooldown_until_ms: u64,
    /// 跨难度切换冷却截止时间（Unix 毫秒）。
    pub difficulty_cooldown_until_ms: u64,
    /// 当前难度已完成的阶段局数。
    pub diff_stage_runs: u32,
    /// 跨难度失败回退用旧难度数值。
    pub difficulty_switch_back_to: Option<u32>,
    /// 切难度成功后预期要进的地图。
    pub pending_after_diff_map: Option<String>,
    /// 距上次神话回城整理已累计的神话推进次数。
    pub mythic_runs_since_town: u32,
    /// 神话推进前层数。
    pub mythic_last_tier: Option<i32>,
    /// 当前神话循环预期层数。
    pub mythic_target_tier: u32,
    /// 神话推进冷却/失败重试计数。
    pub mythic_retries: u32,
    /// 神话推进下次允许尝试时间。
    pub mythic_next_attempt_ms: u64,
    /// 本轮场中已拾取轮数。
    pub field_pickup_count: u32,
    /// 上次场中拾取后的地面掉落数（检测零进展防背包满空转）。
    pub field_pickup_last_drops: Option<i64>,
    /// 回城整理后停止意图（用户按钮或预算触发，整理一次后清除并停止）。
    pub stop_after_town_intent: bool,
    /// 重连尝试次数。
    pub reconnect_attempts: u32,
    /// 下次允许重连时间（Unix 毫秒）。
    pub next_reconnect_ms: u64,
    /// 本轮首次进入重连状态时间（用于连接门禁宽限超时）。
    pub reconnect_first_ms: Option<u64>,
    /// 断线前观察到的角色模式（`Local`/`Online`，防误登校验）。
    pub last_character_mode: Option<String>,
    /// 回城整理后去向意图。
    pub settle_intent_after_town: Option<TownAfterIntent>,
    /// 稳定确认目标区域（`"Town"` 或 `"Combat"`）。
    pub stabilize_target_area: String,
    /// 稳定确认期望地图 ID（入图稳定时填写）。
    pub stabilize_map_id: Option<String>,
    /// 稳定确认期望神话层数（神话图入图稳定时填写）。
    pub stabilize_mythic_tier: Option<i32>,
    /// 死亡回城后是否需要强制地面拾取一次（捡回抛撒货物）。
    pub pending_after_death_retreat: bool,
    /// 回城整理后是否触发一次强制拾取（单次开关消费）。
    pub force_pickup_once: bool,
    /// 回城/切图上次投递尝试时间（节流重试间隔至少 2000ms）。
    pub last_attempt_ms: u64,
    /// 当前正在刷的地图 ID。
    pub current_map_id: Option<String>,
    /// 本轮完成回城计数/游标推进是否已在入 `ReturningTown` 前执行（防重复递增）。
    pub round_progressed: bool,
    /// 地面拾取本阶段已投递批次数（仅内存）。
    #[serde(skip)]
    pub town_pile_batches: u32,
    /// 地面拾取上次零进展检测签名（仅内存）。
    #[serde(skip)]
    pub ground_stall_key: Option<String>,
    /// 马车收取本阶段已投递批次数（仅内存）。
    #[serde(skip)]
    pub town_cargo_batches: u32,
    /// 马车收取零进展检测签名（仅内存）。
    #[serde(skip)]
    pub cargo_stall_key: Option<String>,
    /// 本阶段品质桶队列是否已初始化（仅内存）。
    #[serde(skip)]
    pub dispo_initialized: bool,
    /// 本阶段是否已回城后发起入图（防 `EnteringMap` 重复发起）。
    #[serde(skip)]
    pub enter_map_issued: bool,
    /// 本次回城状态是否已发起过 `ReturnTown`（仅内存）。
    #[serde(skip)]
    pub return_town_issued: bool,
    /// 回城读条中断/未切场后的自动重试计数（仅内存，上限 3 次）。
    #[serde(skip)]
    pub return_town_retries: u32,
    /// 上次 `EnterMap` 因材料/前置被拒后的连续失败次数（退避计数）。
    pub base_entry_failures: u32,
    /// 基础入图被拒下次允许重试时间。
    pub base_entry_next_ms: u64,
    /// 来自优先策略入图（被拒时设优先冷却）。
    #[serde(skip)]
    pub entering_from_priority: bool,
    /// 换装回读期待目标槽位 uid（仅内存）。
    #[serde(skip)]
    pub pending_equip_expected_uid: Option<String>,
    /// 临时标记：当前是否处于重连前状态恢复。
    /// 临时标记：当前是否处于重连前状态恢复。
    pub resume_after_reconnect: bool,
    /// 死亡恢复是否选择回城（false 原地复活）。
    #[serde(skip)]
    pub recover_retreat: bool,
    /// 死亡恢复是否已投递待回读。
    #[serde(skip)]
    pub recover_sent: bool,
    /// 死亡恢复投递被拒重试计数。
    #[serde(skip)]
    pub recover_retries: u32,
    /// 神话推进下次投递参数（true 下一层 / false 重刷）。
    #[serde(skip)]
    pub mythic_next_flag: bool,
    /// 神话推进已投递待回读。
    #[serde(skip)]
    pub mythic_advance_sent: bool,
    /// 待进入的目标地图（`EnteringMap` 状态驱动）。
    #[serde(skip)]
    pub pending_enter_map_id: Option<String>,
    /// 待进入神话层数（普通 0）。
    #[serde(skip)]
    pub pending_enter_tier: u32,
    /// 待切换的目标难度数值（切完再选入图目标）。
    #[serde(skip)]
    pub diff_target_diff: Option<u32>,
    /// 入图前置失败后待回退到的旧难度。
    #[serde(skip)]
    pub rollback_diff_to: Option<u32>,
    /// 难度回退完成后待重新规划目标标记。
    #[serde(skip)]
    pub rollback_pending_replan: bool,
    /// 入图返回未拾取掉落被拒后先拾取一次再重进。
    #[serde(skip)]
    pub reenter_pickup_pending: bool,
    /// 未拾取掉落重进重试次数（上限 2）。
    #[serde(skip)]
    pub unclaimed_retries: u32,
    /// 换装 `pending_native` 已被 `step_pending` 确认清除。
    #[serde(skip)]
    pub equip_confirmed: bool,
    /// 旧人工批量流程是否处于 `AwaitingUser` 等待用户按键。
    #[serde(skip)]
    pub legacy_awaiting: bool,
    /// 地面/马车拾取遇到零进展满仓信号。
    pub overflow_detected: bool,
    /// 本次 `ReturningTown` 首次开始尝试的时间（宽限超时计时）。
    #[serde(skip)]
    pub return_town_started_ms: Option<u64>,
    /// 观星：入图时的高价值物品基线（键为 uid 摘要或资源名；不持久化）。
    #[serde(skip)]
    pub observe_baseline: Option<BTreeMap<String, u32>>,
    /// 观星：本局结算前的地面拾取轮数（不持久化）。
    #[serde(skip)]
    pub observe_pickup_rounds: u32,
    /// 观星：累计跳过（未命中高价值奖励）的局数。
    #[serde(default)]
    pub observe_missed_runs: u64,
    /// 观星：未命中切图时，回城整理后要改刷的地图 ID（不持久化）。
    #[serde(skip)]
    pub observe_next_map: Option<String>,
}

impl Default for DeepRuntime {
    fn default() -> Self {
        Self {
            map_cursor: 0,
            map_started_ms: None,
            map_progress_fingerprint: None,
            map_progress_changed_ms: None,
            deaths_in_map: 0,
            stable_count: 0,
            last_stability_key: None,
            last_stable_sample_ms: 0,
            stabilizing_since_ms: None,
            cancel_tried: false,
            auto_run_suppressed: false,
            pending_native: None,
            town_prep_step: 0,
            chests_done: 0,
            chest_failures: 0,
            next_chest_ms: 0,
            equip_queue: Vec::new(),
            equip_index: 0,
            equip_initialized: false,
            dispo_buckets: Vec::new(),
            dispo_index: 0,
            bucket: None,
            priority_cooldown_until_ms: 0,
            difficulty_cooldown_until_ms: 0,
            diff_stage_runs: 0,
            difficulty_switch_back_to: None,
            pending_after_diff_map: None,
            mythic_runs_since_town: 0,
            mythic_last_tier: None,
            mythic_target_tier: 0,
            mythic_retries: 0,
            mythic_next_attempt_ms: 0,
            field_pickup_count: 0,
            field_pickup_last_drops: None,
            stop_after_town_intent: false,
            reconnect_attempts: 0,
            next_reconnect_ms: 0,
            reconnect_first_ms: None,
            last_character_mode: None,
            settle_intent_after_town: Some(TownAfterIntent::EnterTarget),
            stabilize_target_area: "Town".to_owned(),
            stabilize_map_id: None,
            stabilize_mythic_tier: None,
            pending_after_death_retreat: false,
            force_pickup_once: false,
            last_attempt_ms: 0,
            current_map_id: None,
            round_progressed: false,
            town_pile_batches: 0,
            ground_stall_key: None,
            town_cargo_batches: 0,
            cargo_stall_key: None,
            dispo_initialized: false,
            enter_map_issued: false,
            return_town_issued: false,
            return_town_retries: 0,
            base_entry_failures: 0,
            base_entry_next_ms: 0,
            entering_from_priority: false,
            pending_equip_expected_uid: None,
            resume_after_reconnect: false,
            recover_retreat: false,
            recover_sent: false,
            recover_retries: 0,
            mythic_next_flag: false,
            mythic_advance_sent: false,
            pending_enter_map_id: None,
            pending_enter_tier: 0,
            diff_target_diff: None,
            rollback_diff_to: None,
            rollback_pending_replan: false,
            reenter_pickup_pending: false,
            unclaimed_retries: 0,
            equip_confirmed: false,
            legacy_awaiting: false,
            overflow_detected: false,
            return_town_started_ms: None,
            observe_baseline: None,
            observe_pickup_rounds: 0,
            observe_missed_runs: 0,
            observe_next_map: None,
        }
    }
}

impl Eq for DeepRuntime {}
