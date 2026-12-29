//! M14 宿主后端（`docs/m14a-spec.md`、`docs/m14b-spec.md` 宿主闭环部分）。
//!
//! 安全约束（D-010 / D-016 / D-022 / D-024）：
//! - 所有 M14 写开关默认关闭；开启任一写开关或手动执行写动作必须 `confirm_risk: true`；
//! - **每次真实写入前先完整备份存档目录，且备份先于装钩子/发请求**；备份失败立即中止；
//! - `CubeTransmute` 先原子落盘 `runtime/m14-cube-pending.json` 再投递，任何超时/Unknown/异常分支
//!   只通过只读 `AsyncPoll` 与外部背包快照核验，绝不重发同一批材料；
//! - 天赋/生活技能逐步重读实时状态，任一步非预期立即停止，绝不减点或盲目重试。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use deskrawl_core::cube_plan::{
    CubeCandidateItem, CubeKind, CubePlanInput, CubeRecipeView, plan_cube_batch,
};
use deskrawl_core::growth::{
    LifeSkillNodeView, LifeSkillPlanInput, TalentNodeView, TalentPlanInput, plan_life_skill_learn,
    plan_talent_alloc,
};
use deskrawl_core::merchant_plan::{
    MerchantPlanInput, MerchantQuote, MerchantSlotQuota, plan_merchant_purchase,
};
use deskrawl_core::{ContainerKind, Outcome, preview};
use deskrawl_exec_proto::{
    Command as ExecCommand, M14ArmPayload, M14QueryKind, Outcome as ProtoOutcome,
    Request as ExecRequest, adapter_digest,
};
use deskrawl_managed::hard_protection_reason;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::AppError;
use crate::executor::{CLAIM_TIMEOUT, ExecError, ExecSession, SendOutcome};
use crate::settings::M14Settings;

use super::{App, GameState, lock};

/// M14 写操作风险确认文案（`docs/m14a-spec.md` 第 3.1 节强制包含文本）。
pub const M14_RISK_TEXT: &str =
    "合成概率失败会消耗材料，且产出不保留强化、词条与孔位；每次真实写入前会自动完整备份存档目录";

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const M14_CLAIM_TIMEOUT: Duration = Duration::from_secs(5);
const M14_DONE_TIMEOUT: Duration = Duration::from_secs(10);
const CUBE_PENDING_SCHEMA: u32 = 1;
/// 合成默认只读核验窗口（毫秒）：60 秒。
pub const M14_DEFAULT_CUBE_VERIFY_MS: u64 = 60_000;
const CUBE_VERIFY_MAX_MS: u64 = 120_000;
const GROWTH_MAX_STEPS: u32 = 70;

/// 进程内 M14 只读缓存（不落盘到仓库，遵守 D-009）。
#[derive(Default)]
pub(super) struct M14HostCache {
    pub(super) recipes: Vec<CubeRecipeView>,
}

/// `m14-cube-pending.json` 结构（schema = 1）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CubePendingRecord {
    /// 结构版本，固定 1。
    pub schema: u32,
    /// 本批唯一标识。
    pub intent_id: String,
    /// 固定 `"cube"`。
    pub kind: String,
    /// 合成类别文本（`gem` / `rune` / `equip`）。
    pub cube_kind: String,
    /// 按配方 `count` 个原材料 `ItemUid`（1–10 个）。
    pub uids: Vec<String>,
    /// 与 `uids` 一一对应的背包格下标。
    pub slot_indices: Vec<u32>,
    /// 配方 `from`。
    pub recipe_from: String,
    /// 配方 `to`。
    pub recipe_to: String,
    /// 备份与发起前只读金币（可为 `None`）。
    pub gold_before: Option<i64>,
    /// 发起前背包签名（组件 `before_signature` 或 0）。
    pub inventory_sig_before: u64,
    /// 发起时间（Unix 毫秒）。
    pub started_at_ms: u64,
}

impl CubePendingRecord {
    fn is_well_formed(&self) -> bool {
        let n = self.uids.len();
        self.schema == CUBE_PENDING_SCHEMA
            && self.kind == "cube"
            && (1..=10).contains(&n)
            && self.slot_indices.len() == n
            && {
                let distinct: HashSet<u32> = self.slot_indices.iter().copied().collect();
                distinct.len() == n
            }
            && self.uids.iter().all(|u| !u.is_empty() && u.len() <= 128)
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn cube_kind_tag(kind: CubeKind) -> &'static str {
    match kind {
        CubeKind::Gem => "gem",
        CubeKind::Rune => "rune",
        CubeKind::Equip => "equip",
    }
}

fn switch_enabled(settings: &M14Settings, kind: CubeKind) -> bool {
    match kind {
        CubeKind::Gem => settings.gem_cube_enabled,
        CubeKind::Rune => settings.rune_cube_enabled,
        CubeKind::Equip => settings.equip_cube_enabled,
    }
}

fn send_cmd(
    session: &mut dyn ExecSession,
    adapter_id: &str,
    monotonic_ms: u64,
    command: ExecCommand,
    claim: Duration,
    done: Duration,
) -> Result<SendOutcome, ExecError> {
    let req = ExecRequest {
        command,
        adapter_digest: adapter_digest(adapter_id),
        // D-024：组件 inventory_digest 不启用非零签名核对，恒传 0；身份由 uid/instance_id 精确核对。
        expected_signature: 0,
        deadline_ms: monotonic_ms.saturating_add(done.as_millis() as u64),
    };
    session.send(&req, claim, done)
}

fn outcome_tag(outcome: ProtoOutcome) -> String {
    match outcome {
        ProtoOutcome::Ok => "ok".to_owned(),
        ProtoOutcome::NoOp => "no_op".to_owned(),
        ProtoOutcome::NotStarted => "not_started".to_owned(),
        ProtoOutcome::Failed(r) => format!("failed:{}", r.code()),
        ProtoOutcome::Unknown => "unknown".to_owned(),
        ProtoOutcome::Refused(r) => format!("refused:{}", r.code()),
    }
}

impl App {
    fn cube_pending_path(&self) -> PathBuf {
        self.store()
            .data_dir()
            .runtime_dir()
            .join("m14-cube-pending.json")
    }

    /// 读取在途合成标记：`Ok(None)` 表示文件不存在；解析失败或结构非法返回 `Conflict`（冻结合成写入）。
    pub fn m14_load_cube_pending(&self) -> Result<Option<CubePendingRecord>, AppError> {
        let path = self.cube_pending_path();
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(AppError::Conflict(format!(
                    "读取 m14-cube-pending.json 失败，已冻结合成写入：{e}"
                )));
            }
        };
        let rec: CubePendingRecord = serde_json::from_slice(&bytes).map_err(|e| {
            AppError::Conflict(format!(
                "m14-cube-pending.json 已损坏（解析失败），已冻结合成写入：{e}"
            ))
        })?;
        if !rec.is_well_formed() {
            return Err(AppError::Conflict(
                "m14-cube-pending.json 结构校验失败（uids/slots 必须为 1–10 个互异项且 schema=1），已冻结合成写入"
                    .to_owned(),
            ));
        }
        Ok(Some(rec))
    }

    fn write_cube_pending(&self, rec: &CubePendingRecord) -> Result<(), AppError> {
        let path = self.cube_pending_path();
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| {
                AppError::Internal(format!("创建 runtime 目录失败，未投递合成：{e}"))
            })?;
        }
        deskrawl_store::write_json_atomic(&path, rec).map_err(|e| {
            AppError::Internal(format!(
                "原子写入 m14-cube-pending.json 失败，未投递合成：{e}"
            ))
        })
    }

    fn remove_cube_pending(&self) -> Result<(), AppError> {
        let path = self.cube_pending_path();
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(AppError::Internal(format!(
                "删除 m14-cube-pending.json 失败：{e}"
            ))),
        }
    }

    /// M14 只读门检查（开关/确认之外的运行时安全门）：返回门摘要或拒绝原因。
    pub(super) fn m14_runtime_gates(&self, require_town: bool) -> Result<Value, String> {
        if self.executor.mouse_left_down() {
            return Err("检测到鼠标左键正在按下（可能在拖拽物品），拒绝 M14 操作".to_owned());
        }
        let gs = self
            .backend
            .game_state()
            .map_err(|e| format!("读取游戏状态失败：{e}"))?;
        if gs.game_state.as_deref() != Some("Playing") {
            return Err(format!(
                "游戏状态非 Playing（当前 {:?}），拒绝执行",
                gs.game_state
            ));
        }
        if require_town && gs.area.as_deref() != Some("Town") {
            return Err(format!(
                "当前区域非城镇 Town（当前 {:?}），拒绝执行",
                gs.area
            ));
        }
        if gs.portal_casting == Some(true) {
            return Err("传送读条中（portal_casting），拒绝执行".to_owned());
        }
        if gs.scene_switch_busy == Some(true) {
            return Err("场景切换忙（scene_switch_busy），拒绝执行".to_owned());
        }
        let save = self
            .backend
            .save_state()
            .map_err(|e| format!("读取存档状态失败：{e}"))?;
        if save.saving {
            return Err("存档系统正在保存（save_busy），拒绝执行".to_owned());
        }
        let managed_active = lock(&self.managed).machine().state.status.is_active();
        if managed_active {
            return Err(
                "托管正在运行，请先暂停托管使其回到暂停/空闲状态后再执行 M14 操作".to_owned(),
            );
        }
        Ok(json!({
            "in_town": gs.area.as_deref() == Some("Town"),
            "game_state": gs.game_state,
            "area": gs.area,
            "save_saving": save.saving,
            "managed_active": false,
            "mouse_left_down": false,
        }))
    }

    /// 写前完整存档备份（必须在打开执行器会话/装钩子之前调用）。
    pub(super) fn m14_backup(&self, tag: &str) -> Result<Value, AppError> {
        let dirs = self.backend.save_directories()?;
        let b = self
            .store()
            .backup_game_saves(&dirs, &json!({ "source": "m14", "purpose": tag }))
            .map_err(|e| {
                AppError::Conflict(format!("游戏存档备份失败，已中止且未装钩子/未投递：{e}"))
            })?;
        Ok(json!({
            "id": b.id,
            "path": b.path.display().to_string(),
            "files": b.files,
            "bytes": b.bytes,
        }))
    }

    /// 在 M14 长驻会话就绪（必要时 `Probe` + `ArmM14`）的前提下执行闭包。
    /// 闭包内只持有 `native_session` 锁做同步阻塞调用，不跨 `.await`。
    pub(super) fn m14_with_session<T>(
        &self,
        f: impl FnOnce(&mut dyn ExecSession, &str) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
        let ready = self.check_native_ready().map_err(AppError::Game)?;
        let m14_actions = ready.actions.m14.clone().ok_or_else(|| {
            AppError::InvalidRequest(
                "当前 actions.json 缺少 m14 白名单识别段，请重新识别生成执行器规则".to_owned(),
            )
        })?;
        let arm_payload = M14ArmPayload {
            adapter_id: ready.adapter_id.clone(),
            assembly_size: ready.assembly_size,
            assembly_mtime_unix: ready.assembly_mtime,
            m14: m14_actions,
        };
        arm_payload
            .validate()
            .map_err(|e| AppError::InvalidRequest(format!("M14 白名单离线校验失败：{e}")))?;

        let key = (
            ready.pid,
            ready.adapter_id.clone(),
            ready.assembly_size,
            ready.assembly_mtime,
        );
        let mut cache = lock(&self.native_session);
        let need_new = cache.session.is_none() || cache.key.as_ref() != Some(&key);
        if need_new {
            if let Some(old) = cache.session.take() {
                let _ = old.close();
            }
            cache.managed_armed = false;
            cache.m14_armed = false;
            cache.m16_armed = false;
            cache.key = None;
        }
        if cache.session.is_none() {
            let mut sess = self
                .executor
                .open_session(ready.pid, &ready.dll_path)
                .map_err(|e| AppError::Game(format!("无法启动执行器会话：{e}")))?;
            let probe_req = ExecRequest {
                command: ExecCommand::Probe,
                adapter_digest: adapter_digest(&ready.adapter_id),
                expected_signature: 0,
                deadline_ms: self
                    .executor
                    .monotonic_ms()
                    .saturating_add(PROBE_TIMEOUT.as_millis() as u64),
            };
            let probe_ok = matches!(
                sess.send(&probe_req, CLAIM_TIMEOUT, PROBE_TIMEOUT),
                Ok(SendOutcome::Responded(ref r)) if r.outcome == ProtoOutcome::Ok
            );
            if !probe_ok {
                let _ = sess.close();
                return Err(AppError::Game(
                    "执行器 Probe 未通过，未执行 M14 操作".to_owned(),
                ));
            }
            cache.session = Some(sess);
            cache.key = Some(key);
        }

        if !cache.m14_armed {
            let now = self.executor.monotonic_ms();
            let armed_ok = match cache.session.as_mut() {
                Some(s) => matches!(
                    send_cmd(
                        s.as_mut(),
                        &ready.adapter_id,
                        now,
                        ExecCommand::ArmM14(arm_payload),
                        M14_CLAIM_TIMEOUT,
                        M14_DONE_TIMEOUT,
                    ),
                    Ok(SendOutcome::Responded(ref r))
                        if r.outcome == ProtoOutcome::Ok && r.m14_armed
                ),
                None => false,
            };
            if !armed_ok {
                cache.m14_armed = false;
                cache.m16_armed = false;
                cache.managed_armed = false;
                cache.key = None;
                if let Some(old) = cache.session.take() {
                    let _ = old.close();
                }
                return Err(AppError::Game(
                    "ArmM14 被组件拒绝或超时，已关闭会话，未执行 M14 业务命令".to_owned(),
                ));
            }
            cache.m14_armed = true;
        }

        let adapter_id = ready.adapter_id.clone();
        let result = {
            let session = cache
                .session
                .as_deref_mut()
                .ok_or_else(|| AppError::Internal("M14 会话状态异常缺失".to_owned()))?;
            f(session, &adapter_id)
        };
        if cache.session.as_deref().is_some_and(|s| !s.is_healthy()) {
            cache.managed_armed = false;
            cache.m14_armed = false;
            cache.m16_armed = false;
            cache.key = None;
            if let Some(old) = cache.session.take() {
                let _ = old.close();
            }
        }
        result
    }

    pub(super) fn m14_query_value(
        &self,
        kind: M14QueryKind,
        channel: u32,
    ) -> Result<(i32, Value), AppError> {
        self.m14_with_session(|session, adapter_id| {
            let now = self.executor.monotonic_ms();
            match send_cmd(
                session,
                adapter_id,
                now,
                ExecCommand::M14Query { kind, channel },
                M14_CLAIM_TIMEOUT,
                M14_DONE_TIMEOUT,
            ) {
                Ok(SendOutcome::Responded(r)) if r.outcome == ProtoOutcome::Ok => {
                    let val: Value = r
                        .result
                        .as_deref()
                        .and_then(|s| serde_json::from_str(s).ok())
                        .unwrap_or_else(|| json!({}));
                    Ok((r.returned_a, val))
                }
                Ok(SendOutcome::Responded(r)) => Err(AppError::Game(format!(
                    "M14 查询被拒绝：outcome={} exception={:?}",
                    outcome_tag(r.outcome),
                    r.exception
                ))),
                Ok(SendOutcome::NotClaimed) => {
                    Err(AppError::Game("M14 查询 NotClaimed".to_owned()))
                }
                Ok(SendOutcome::TimedOut) => Err(AppError::Game("M14 查询 TimedOut".to_owned())),
                Err(e) => Err(AppError::Game(format!("M14 查询投递错误：{e}"))),
            }
        })
    }

    pub(super) fn async_poll_channel(&self, channel: u32) -> Result<(i32, Value), AppError> {
        self.m14_query_value(M14QueryKind::AsyncPoll, channel)
    }

    pub(super) fn async_clear_channel(&self, channel: u32) {
        let _ = self.m14_with_session(|session, adapter_id| {
            let now = self.executor.monotonic_ms();
            let _ = send_cmd(
                session,
                adapter_id,
                now,
                ExecCommand::M14Query {
                    kind: M14QueryKind::AsyncClear,
                    channel,
                },
                M14_CLAIM_TIMEOUT,
                M14_DONE_TIMEOUT,
            );
            Ok(())
        });
    }

    fn fetch_cube_recipes(&self, force_refresh: bool) -> Result<Vec<CubeRecipeView>, AppError> {
        if !force_refresh {
            let cached = lock(&self.m14_cache).recipes.clone();
            if !cached.is_empty() {
                return Ok(cached);
            }
        }
        let (_, v) = self.m14_query_value(M14QueryKind::CubeRecipes, 0)?;
        let arr = v
            .get("recipes")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| AppError::Game("CubeRecipes 返回缺少 recipes 数组".to_owned()))?;
        let recipes: Vec<CubeRecipeView> = serde_json::from_value(Value::Array(arr))
            .map_err(|e| AppError::Game(format!("解析合成配方失败：{e}")))?;
        lock(&self.m14_cache).recipes = recipes.clone();
        Ok(recipes)
    }

    fn fetch_talent_state(&self) -> Result<(i32, Vec<TalentNodeView>, bool), AppError> {
        let (_, v) = self.m14_query_value(M14QueryKind::TalentState, 0)?;
        let book_ready = v
            .get("book_ready")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let remaining = v.get("remaining").and_then(Value::as_i64).unwrap_or(0) as i32;
        let nodes: Vec<TalentNodeView> = serde_json::from_value(
            v.get("nodes")
                .cloned()
                .unwrap_or_else(|| Value::Array(Vec::new())),
        )
        .map_err(|e| AppError::Game(format!("解析天赋状态失败：{e}")))?;
        Ok((remaining, nodes, book_ready))
    }

    fn fetch_life_skill_state(&self) -> Result<Vec<LifeSkillNodeView>, AppError> {
        let (_, v) = self.m14_query_value(M14QueryKind::LifeSkillState, 0)?;
        let nodes: Vec<LifeSkillNodeView> = serde_json::from_value(
            v.get("nodes")
                .cloned()
                .unwrap_or_else(|| Value::Array(Vec::new())),
        )
        .map_err(|e| AppError::Game(format!("解析生活技能状态失败：{e}")))?;
        Ok(nodes)
    }

    /// `GET /api/v1/m14/overview`：设置、门状态、在途标记与只读组件状态（尽力拉取，错误如实附带）。
    pub fn m14_overview(&self, refresh: bool) -> Result<Value, AppError> {
        let m14_settings = self.inner().settings.m14.clone();
        let pending_info = match self.m14_load_cube_pending() {
            Ok(Some(rec)) => json!({ "state": "present", "record": rec }),
            Ok(None) => json!({ "state": "absent" }),
            Err(e) => json!({ "state": "corrupted", "error": e.to_string() }),
        };
        let connected = matches!(self.inner().game, GameState::Connected { .. });
        let gate_info = self
            .m14_runtime_gates(false)
            .unwrap_or_else(|reason| json!({ "ready": false, "reason": reason }));
        let actions_has_m14 = self
            .resolve_executor_actions_for_native()
            .ok()
            .and_then(|(_, a)| a.m14)
            .is_some();

        let mut recipes_json = Value::Array(
            lock(&self.m14_cache)
                .recipes
                .clone()
                .into_iter()
                .map(|r| serde_json::to_value(r).unwrap_or(Value::Null))
                .collect(),
        );
        let mut recipes_error: Option<String> = None;
        let mut talent_state: Option<Value> = None;
        let mut life_skill_state: Option<Value> = None;
        let mut merchant_state: Option<Value> = None;
        let mut state_error: Option<String> = None;

        if connected && actions_has_m14 {
            match self.fetch_cube_recipes(refresh) {
                Ok(list) => {
                    recipes_json = Value::Array(
                        list.iter()
                            .map(|r| serde_json::to_value(r).unwrap_or(Value::Null))
                            .collect(),
                    );
                }
                Err(e) => recipes_error = Some(e.to_string()),
            }
            match self.m14_query_value(M14QueryKind::TalentState, 0) {
                Ok((_, v)) => talent_state = Some(v),
                Err(e) => {
                    state_error = Some(e.to_string());
                }
            }
            match self.m14_query_value(M14QueryKind::LifeSkillState, 0) {
                Ok((_, v)) => life_skill_state = Some(v),
                Err(e) => {
                    if state_error.is_none() {
                        state_error = Some(e.to_string());
                    }
                }
            }
            match self.m14_query_value(M14QueryKind::MerchantState, 0) {
                Ok((_, v)) => merchant_state = Some(v),
                Err(e) => {
                    if state_error.is_none() {
                        state_error = Some(e.to_string());
                    }
                }
            }
        }

        Ok(json!({
            "settings": m14_settings,
            "risk_text": M14_RISK_TEXT,
            "execution_mode_merchant": "plan_only",
            "connected": connected,
            "actions_m14_available": actions_has_m14,
            "gates": gate_info,
            "pending": pending_info,
            "recipes": recipes_json,
            "recipes_error": recipes_error,
            "talent_state": talent_state,
            "life_skill_state": life_skill_state,
            "merchant_state": merchant_state,
            "state_error": state_error,
        }))
    }

    /// 更新 `settings.m14`：合并部分字段，`confirm_risk` 门禁与 Steam 出售联动校验。
    pub async fn m14_update_settings(
        &self,
        patch: &Value,
        confirm_risk: bool,
    ) -> Result<Value, AppError> {
        let patch_obj = patch.as_object().ok_or_else(|| {
            AppError::InvalidRequest("M14 设置更新字段必须为 JSON 对象".to_owned())
        })?;
        let old = self.inner().settings.m14.clone();
        let mut merged =
            serde_json::to_value(&old).map_err(|e| AppError::Internal(e.to_string()))?;
        if let Some(map) = merged.as_object_mut() {
            for (k, v) in patch_obj {
                map.insert(k.clone(), v.clone());
            }
        }
        let mut next: M14Settings = serde_json::from_value(merged)
            .map_err(|e| AppError::InvalidRequest(format!("m14 配置无效：{e}")))?;

        // 关闭上传时联动关闭 Steam 出售（满足「取消上传同时取消出售」）。
        if old.auction_upload_enabled && !next.auction_upload_enabled {
            next.steam_auto_sell_enabled = false;
        }
        next.validate().map_err(AppError::InvalidRequest)?;

        let risky_transitions = [
            (
                "gem_cube_enabled",
                old.gem_cube_enabled,
                next.gem_cube_enabled,
            ),
            (
                "rune_cube_enabled",
                old.rune_cube_enabled,
                next.rune_cube_enabled,
            ),
            (
                "equip_cube_enabled",
                old.equip_cube_enabled,
                next.equip_cube_enabled,
            ),
            (
                "cube_consume_locked",
                old.cube_consume_locked,
                next.cube_consume_locked,
            ),
            (
                "talent_preset_enabled",
                old.talent_preset_enabled,
                next.talent_preset_enabled,
            ),
            (
                "life_skill_enabled",
                old.life_skill_enabled,
                next.life_skill_enabled,
            ),
            (
                "merchant_enabled",
                old.merchant_strategy.merchant_enabled,
                next.merchant_strategy.merchant_enabled,
            ),
            (
                "auction_upload_enabled",
                old.auction_upload_enabled,
                next.auction_upload_enabled,
            ),
            (
                "steam_auto_sell_enabled",
                old.steam_auto_sell_enabled,
                next.steam_auto_sell_enabled,
            ),
        ];
        let newly_enabled: Vec<&str> = risky_transitions
            .iter()
            .filter(|(_, o, n)| !*o && *n)
            .map(|(name, _, _)| *name)
            .collect();
        if !newly_enabled.is_empty() && !confirm_risk {
            return Err(AppError::InvalidRequest(format!(
                "开启 {} 需要 confirm_risk: true。{M14_RISK_TEXT}；涉及 Steam 出售时还包含真实市场资金/物品挂牌风险",
                newly_enabled.join(", ")
            )));
        }

        // 开启 Steam 自动出售：核验会话有效 + 账号一致性 + 保存初始库存基线（绝不因仅开游戏上传要求 Steam 登录）。
        if !old.steam_auto_sell_enabled && next.steam_auto_sell_enabled {
            if !next.auction_upload_enabled {
                return Err(AppError::InvalidRequest(
                    "开启 Steam 自动出售必须同时开启游戏拍卖上传".to_owned(),
                ));
            }
            let gw = self.steam_api();
            let w = gw.wallet_session(self).await.map_err(|e| {
                AppError::InvalidRequest(format!(
                    "开启 Steam 自动出售失败（Steam 会话无效或游戏账号与 Steam 账号不一致）：{e}"
                ))
            })?;
            let inv = gw.fetch_inventory(self, w.app_id).await.map_err(|e| {
                AppError::InvalidRequest(format!(
                    "开启 Steam 自动出售失败（无法建立上传前库存基线）：{e}"
                ))
            })?;
            // 在设置落盘前先原子写入初始基线（失败则整体拒绝开启）。
            self.persist_steam_baseline_snapshot(&w, &inv)?;
        }

        if confirm_risk && !newly_enabled.is_empty() {
            next.risk_confirmed_at = Some(deskrawl_adapt::time::now_rfc3339());
        }
        let to_store = next.clone();
        let (_settings, revision) = self.update_settings(None, true, move |s| {
            s.m14 = to_store;
            Ok(())
        })?;
        self.log(
            "m14",
            "m14_settings_updated",
            "更新 M14 设置".to_owned(),
            json!({ "newly_enabled": newly_enabled }),
        );
        Ok(json!({ "m14": next, "revision": revision, "risk_text": M14_RISK_TEXT }))
    }

    /// 构造合成材料候选（融合外部快照、装备穿戴列表、`InventoryInstances` 实时实例字段）。
    fn build_cube_candidates(
        &self,
        kind: CubeKind,
        extra_keep_uids: &HashSet<String>,
    ) -> Result<(Vec<CubeCandidateItem>, i64, i64, HashSet<String>), AppError> {
        let snap = self.backend.snapshot()?;
        let inv = snap
            .containers
            .iter()
            .find(|c| c.kind == ContainerKind::Inventory)
            .ok_or_else(|| AppError::Game("外部快照缺少背包容器".to_owned()))?;
        let free_slots = (inv.slot_count as i64 - inv.slots.len() as i64).max(0);
        let gold = self
            .backend
            .character_equipment()
            .ok()
            .and_then(|ce| ce.gold)
            .unwrap_or(i64::MAX / 4);
        let worn: HashSet<String> = self
            .backend
            .character_equipment()
            .map(|ce| {
                ce.slots
                    .into_iter()
                    .filter_map(|s| s.uid)
                    .filter(|u| !u.is_empty())
                    .collect()
            })
            .unwrap_or_default();

        let (_, inv_json) = self.m14_query_value(M14QueryKind::InventoryInstances, 0)?;
        let inst_items: HashMap<String, Value> = inv_json
            .get("items")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|it| {
                it.get("uid")
                    .and_then(Value::as_str)
                    .map(|u| (u.to_owned(), it.clone()))
            })
            .collect();

        let enum_catalog = self.backend.enum_catalog().ok();
        let item_catalog = self.backend.item_catalog().ok();

        let mut out = Vec::new();
        for slot in &inv.slots {
            let Some(uid) = slot.uid.clone().filter(|u| !u.is_empty()) else {
                continue;
            };
            let inst = slot.instance.instance();
            let inst_meta = inst_items.get(&uid);
            let i32_of = |k: &str, fallback: i32| -> i32 {
                inst_meta
                    .and_then(|v| v.get(k))
                    .and_then(Value::as_i64)
                    .and_then(|n| i32::try_from(n).ok())
                    .unwrap_or(fallback)
            };
            let locked = slot.slot_locked
                || inst.is_some_and(|i| i.locked)
                || inst_meta
                    .and_then(|v| v.get("locked"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            let rarity = inst.map_or_else(
                || slot.item.as_ref().map_or(0, |d| d.base_rarity),
                |i| i.rarity,
            );
            let rarity_name = enum_catalog
                .as_ref()
                .and_then(|c| c.name_of(deskrawl_core::EnumKind::Rarity, i64::from(rarity)))
                .map(str::to_owned);
            let category = slot
                .item
                .as_ref()
                .and_then(|d| d.asset.as_deref())
                .and_then(|a| item_catalog.as_ref().and_then(|ic| ic.item_category(a)))
                .or_else(|| {
                    slot.item.as_ref().and_then(|d| {
                        enum_catalog
                            .as_ref()
                            .and_then(|ec| {
                                ec.name_of(
                                    deskrawl_core::EnumKind::ItemType,
                                    i64::from(d.item_type),
                                )
                            })
                            .map(deskrawl_core::ItemCategory::from_item_type_name)
                    })
                })
                .unwrap_or(deskrawl_core::ItemCategory::Other);

            let hard_protected = match kind {
                CubeKind::Equip => enum_catalog
                    .as_ref()
                    .map(|ec| hard_protection_reason(slot, ec, item_catalog.as_ref()).is_some())
                    .unwrap_or(true),
                CubeKind::Rune => {
                    matches!(rarity_name.as_deref(), Some("RuneSet") | Some("Divine"))
                }
                CubeKind::Gem => false,
            };
            out.push(CubeCandidateItem {
                slot_index: slot.index,
                uid: uid.clone(),
                category,
                base_item_key: slot.item.as_ref().and_then(|d| d.asset.clone()),
                rarity,
                rarity_name,
                item_level: inst.map_or(0, |i| i.item_level),
                locked,
                count: i64::from(slot.count),
                upgrade_level: i32_of(
                    "upgrade_level",
                    inst.and_then(|i| i.upgrade_level).unwrap_or(0),
                ),
                upgrade_attempts: i32_of("upgrade_attempts", 0),
                socket_count: i32_of("socket_count", 0),
                hard_protected: hard_protected || extra_keep_uids.contains(&uid),
            });
        }
        Ok((out, gold, free_slots, worn))
    }

    /// 只读核验在途合成 pending（绝不重发 `CubeTransmute`）。
    /// 返回 `(是否已闭环, 核验结果 JSON)`。
    fn verify_cube_pending_loop(
        &self,
        rec: &CubePendingRecord,
        window: Duration,
        step_sleep: Duration,
    ) -> (bool, Value) {
        let start = Instant::now();
        let deadline = start + window;
        loop {
            let mut poll_code: i32 = 3;
            let mut poll_val = Value::Null;
            let mut poll_err: Option<String> = None;
            match self.async_poll_channel(1) {
                Ok((c, v)) => {
                    poll_code = c;
                    poll_val = v;
                }
                Err(e) => poll_err = Some(e.to_string()),
            }

            let bag_uids: Option<HashSet<String>> = self.backend.snapshot().ok().and_then(|s| {
                let inv = s
                    .containers
                    .iter()
                    .find(|c| c.kind == ContainerKind::Inventory)?;
                Some(
                    inv.slots
                        .iter()
                        .filter_map(|sl| sl.uid.clone())
                        .collect::<HashSet<String>>(),
                )
            });
            let still_present = bag_uids
                .as_ref()
                .map(|set| rec.uids.iter().filter(|u| set.contains(*u)).count());
            let out_uid = poll_val
                .get("output_uid")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let product_seen = match (&bag_uids, out_uid) {
                (Some(set), Some(o)) => set.contains(o),
                _ => false,
            };
            let callback_ok = poll_val.get("ok").and_then(Value::as_bool);
            let callback_err = poll_val
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();

            let evidence_consumed = matches!(still_present, Some(n) if n < 9) || product_seen;
            let confirmed_no_op =
                poll_code == 2 && callback_ok == Some(false) && still_present == Some(9);

            if evidence_consumed || confirmed_no_op {
                self.async_clear_channel(1);
                let removed = self.remove_cube_pending();
                let status = if evidence_consumed {
                    "confirmed"
                } else {
                    "no_op_failed"
                };
                return (
                    removed.is_ok(),
                    json!({
                        "status": status,
                        "closed": removed.is_ok(),
                        "intent_id": rec.intent_id,
                        "poll_code": poll_code,
                        "callback_ok": callback_ok,
                        "callback_error": callback_err,
                        "output_uid": out_uid,
                        "materials_missing": still_present.map(|n| 9usize.saturating_sub(n)),
                        "materials_still_present": still_present,
                        "pending_removed": removed.is_ok(),
                        "remove_error": removed.err().map(|e| e.to_string()),
                    }),
                );
            }

            let now = Instant::now();
            if window.is_zero() || now >= deadline {
                // 窗口耗尽或零窗口单次核验：保留 pending，绝不重发。
                return (
                    false,
                    json!({
                        "status": "unknown",
                        "closed": false,
                        "intent_id": rec.intent_id,
                        "poll_code": poll_code,
                        "poll_error": poll_err,
                        "callback_ok": callback_ok,
                        "materials_still_present": still_present,
                        "note": "核验窗口内未能确认闭环，已保留 m14-cube-pending.json，绝不重发同一批材料；可稍后在界面触发只读核验或人工核对清除",
                    }),
                );
            }
            thread::sleep(step_sleep.min(deadline.saturating_duration_since(now)));
        }
    }

    /// `POST /api/v1/m14/cube/run`：手动执行 1..=N 批合成（每次写前备份、先落盘、只核验不重发）。
    pub fn m14_cube_run(
        &self,
        kind: CubeKind,
        max_batches: u32,
        confirm_risk: bool,
        target_from: Option<String>,
        extra_keep_uids: Vec<String>,
        verify_window_ms: u64,
    ) -> Result<Value, AppError> {
        if !confirm_risk {
            return Err(AppError::InvalidRequest(format!(
                "手动执行合成必须 confirm_risk: true：{M14_RISK_TEXT}"
            )));
        }
        let settings = self.inner().settings.m14.clone();
        if !switch_enabled(&settings, kind) {
            return Err(AppError::InvalidRequest(format!(
                "对应合成类别开关（{}）未开启，拒绝执行",
                cube_kind_tag(kind)
            )));
        }
        self.m14_runtime_gates(true)
            .map_err(AppError::InvalidRequest)?;
        let op = self.begin("executor")?;
        let mut guard = M14OpGuard {
            app: self,
            id: op.id.clone(),
            finished: false,
        };
        let result = self.run_cube_batches_inner(
            kind,
            max_batches,
            target_from,
            extra_keep_uids,
            verify_window_ms.min(CUBE_VERIFY_MAX_MS),
        );
        guard.finished = true;
        match &result {
            Ok(v) => self.finish(&guard.id, Ok(format!("合成执行返回：{}", v["status"]))),
            Err(e) => self.finish(&guard.id, Err(e.to_string())),
        }
        result
    }

    /// 只读预演当前已启用规则命中的背包 `ItemUid` 集合（不写、不联网）。
    fn rule_matched_inventory_uids(&self) -> HashSet<String> {
        let inner = self.inner();
        let (Some(snapshot), Some(catalog)) = (&inner.snapshot, &inner.enum_catalog) else {
            return HashSet::new();
        };
        let Ok(compiled) = inner.rules.compile(catalog) else {
            return HashSet::new();
        };
        let result = preview(snapshot, &compiled, catalog);
        result
            .slots
            .iter()
            .filter(|s| s.outcome == Outcome::Match)
            .filter_map(|s| s.item.uid.clone())
            .collect()
    }

    fn run_cube_batches_inner(
        &self,
        kind: CubeKind,
        max_batches: u32,
        target_from: Option<String>,
        extra_keep_uids: Vec<String>,
        verify_window_ms: u64,
    ) -> Result<Value, AppError> {
        // 已存在未闭环 pending（或损坏文件）：先只读核验旧记录或冻结报错，拒绝叠加新写。
        if let Some(old) = self.m14_load_cube_pending()? {
            let (closed, detail) = self.verify_cube_pending_loop(
                &old,
                Duration::from_millis(verify_window_ms.min(CUBE_VERIFY_MAX_MS)),
                Duration::from_millis(500),
            );
            return Ok(json!({
                "status": if closed { "recovered_previous" } else { "pending_unresolved" },
                "recovered_previous": true,
                "verification": detail,
                "batches": [],
                "note": "检测到未闭环旧记录，本轮只核验旧记录、拒绝叠加新批次",
            }));
        }

        let keep_set: HashSet<String> = extra_keep_uids.into_iter().collect();
        let batches_limit = max_batches.clamp(1, 10);
        let window = Duration::from_millis(if verify_window_ms == 0 {
            0
        } else {
            verify_window_ms
        });
        let mut receipts: Vec<Value> = Vec::new();
        let cube_settings = self.inner().settings.m14.clone();
        let skip_bases: HashSet<String> =
            cube_settings.cube_skip_rune_bases.iter().cloned().collect();
        let rule_matched = if cube_settings.cube_rule_matched_participate {
            HashSet::new()
        } else {
            self.rule_matched_inventory_uids()
        };

        for round in 0..batches_limit {
            // 1. 每批真实写入门（主城/忙/托管/鼠标/存档）。
            self.m14_runtime_gates(true)
                .map_err(AppError::InvalidRequest)?;
            // 2. 写前完整备份（严格在打开会话/装钩子之前）。
            let backup = self.m14_backup("cube_batch")?;
            // 3. 只读配方与候选。
            let mut recipes = self.fetch_cube_recipes(false)?;
            let mut output_filter_skipped: Vec<Value> = Vec::new();
            if let Some(max_out) = &cube_settings.cube_max_output_rarity
                && let Ok(catalog) = self.backend.enum_catalog()
            {
                let cap = catalog.value_of(deskrawl_core::EnumKind::Rarity, max_out);
                if let Some(cap) = cap {
                    recipes.retain(|r| {
                        match catalog.value_of(deskrawl_core::EnumKind::Rarity, &r.to) {
                            Some(v) => v <= cap,
                            None => {
                                output_filter_skipped.push(json!({
                                    "from": r.from, "to": r.to, "reason": "output_rarity_unknown"
                                }));
                                false
                            }
                        }
                    });
                }
            }
            let (candidates, gold, free_slots, worn_uids) =
                self.build_cube_candidates(kind, &keep_set)?;
            let plan = plan_cube_batch(&CubePlanInput {
                kind,
                items: candidates,
                recipes,
                gold,
                worn_uids,
                force_keep_uids: keep_set.clone(),
                target_from: target_from.clone(),
                allow_invested: false,
                skip_base_keys: skip_bases.clone(),
                allow_consume_locked: cube_settings.cube_consume_locked,
                rule_matched_uids: rule_matched.clone(),
                rule_matched_participate: cube_settings.cube_rule_matched_participate,
            });
            let Some(batch) = plan.batch else {
                receipts.push(json!({
                    "round": round,
                    "status": "no_batch",
                    "backup": backup,
                    "reason": plan.reason,
                    "best_group_ready": plan.best_group_ready,
                    "unsupported_recipes": plan.unsupported_recipes,
                    "skipped_summary": plan.skipped_summary,
                    "output_filter_skipped": output_filter_skipped,
                    "free_slots": free_slots,
                }));
                break;
            };

            // 3.5 批次含锁定物品（仅当「允许消耗锁定」开启）：本轮不合成，回报待解锁项，
            // 由调用方先经 /inventory/unlock 解锁（逐次备份 + 回执）后再重跑。
            if !batch.locked_slots.is_empty() {
                receipts.push(json!({
                    "round": round,
                    "status": "needs_unlock",
                    "recipe_from": batch.recipe.from,
                    "recipe_to": batch.recipe.to,
                    "group_label": batch.group_label,
                    "slots": batch.slots,
                    "uids": batch.uids,
                    "locked_indices": batch.locked_slots,
                    "unlock_items": batch
                        .locked_slots
                        .iter()
                        .map(|i| json!({ "container": "inventory", "index": i }))
                        .collect::<Vec<_>>(),
                    "backup": backup,
                    "note": "批次含锁定物品且已开启允许消耗锁定：本轮未合成、未解锁；请先对 unlock_items 执行 /inventory/unlock 后重跑合成",
                }));
                break;
            }

            // 4. 发送前原子落盘 pending（失败绝不投递）。
            let rec = CubePendingRecord {
                schema: CUBE_PENDING_SCHEMA,
                intent_id: format!("cube-{}-{}-{}", now_ms(), round, batch.slots[0]),
                kind: "cube".to_owned(),
                cube_kind: cube_kind_tag(kind).to_owned(),
                uids: batch.uids.clone(),
                slot_indices: batch.slots.clone(),
                recipe_from: batch.recipe.from.clone(),
                recipe_to: batch.recipe.to.clone(),
                gold_before: if gold < i64::MAX / 8 {
                    Some(gold)
                } else {
                    None
                },
                inventory_sig_before: 0,
                started_at_ms: now_ms(),
            };
            self.write_cube_pending(&rec)?;

            // 5. 投递一次 CubeTransmute（claim 5s / done 10s）。
            let send_res = self.m14_with_session(|session, adapter_id| {
                let now = self.executor.monotonic_ms();
                Ok(send_cmd(
                    session,
                    adapter_id,
                    now,
                    ExecCommand::CubeTransmute {
                        slots: batch.slots.clone(),
                        uids: batch.uids.clone(),
                    },
                    M14_CLAIM_TIMEOUT,
                    M14_DONE_TIMEOUT,
                ))
            });

            match send_res {
                Ok(Ok(SendOutcome::NotClaimed)) => {
                    self.remove_cube_pending()?;
                    self.async_clear_channel(1);
                    receipts.push(json!({
                        "round": round,
                        "status": "not_claimed",
                        "intent_id": rec.intent_id,
                        "backup": backup,
                        "note": "组件未领取请求，已安全清除 pending，未重发",
                    }));
                    break;
                }
                Ok(Ok(SendOutcome::Responded(ref r)))
                    if matches!(r.outcome, ProtoOutcome::Refused(_) | ProtoOutcome::NoOp) =>
                {
                    self.remove_cube_pending()?;
                    self.async_clear_channel(1);
                    receipts.push(json!({
                        "round": round,
                        "status": "refused_precheck",
                        "outcome": outcome_tag(r.outcome),
                        "exception": r.exception,
                        "intent_id": rec.intent_id,
                        "backup": backup,
                        "note": "组件前置检查明确拒绝（未调用游戏方法），已清除 pending",
                    }));
                    break;
                }
                Ok(Ok(SendOutcome::Responded(ref r))) => {
                    let (closed, verify) =
                        self.verify_cube_pending_loop(&rec, window, Duration::from_millis(500));
                    let status = verify
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_owned();
                    receipts.push(json!({
                        "round": round,
                        "status": status,
                        "send_outcome": outcome_tag(r.outcome),
                        "send_returned_a": r.returned_a,
                        "intent_id": rec.intent_id,
                        "backup": backup,
                        "verification": verify,
                    }));
                    if !closed {
                        break;
                    }
                }
                Ok(Ok(SendOutcome::TimedOut)) | Ok(Err(_)) => {
                    let (closed, verify) =
                        self.verify_cube_pending_loop(&rec, window, Duration::from_millis(500));
                    let status = verify
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_owned();
                    let send_label = if matches!(send_res, Ok(Ok(SendOutcome::TimedOut))) {
                        "timed_out"
                    } else {
                        "transport_error"
                    };
                    receipts.push(json!({
                        "round": round,
                        "status": status,
                        "send_outcome": send_label,
                        "intent_id": rec.intent_id,
                        "backup": backup,
                        "verification": verify,
                    }));
                    if !closed {
                        break;
                    }
                }
                Err(e) => {
                    let (closed, verify) =
                        self.verify_cube_pending_loop(&rec, window, Duration::from_millis(500));
                    let status = verify
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_owned();
                    receipts.push(json!({
                        "round": round,
                        "status": status,
                        "send_outcome": "session_error",
                        "error": e.to_string(),
                        "intent_id": rec.intent_id,
                        "backup": backup,
                        "verification": verify,
                    }));
                    if !closed {
                        break;
                    }
                }
            }

            // 每批之间短暂停顿，避免背包尚未稳定时立刻叠批。
            if round + 1 < batches_limit {
                thread::sleep(Duration::from_millis(200));
            }
        }

        let overall = receipts
            .last()
            .and_then(|r| r.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("no_batch")
            .to_owned();
        Ok(json!({
            "status": overall,
            "source": "m14",
            "batches": receipts,
            "pending_after": self.m14_load_cube_pending().ok().flatten(),
        }))
    }

    /// `POST /api/v1/m14/growth/run`：执行一次天赋或生活技能成长规划（逐步重读 + 逐步备份）。
    pub fn m14_growth_run(
        &self,
        scope: &str,
        confirm_risk: bool,
        class_key: Option<String>,
    ) -> Result<Value, AppError> {
        if !confirm_risk {
            return Err(AppError::InvalidRequest(format!(
                "手动执行成长预设必须 confirm_risk: true：{M14_RISK_TEXT}"
            )));
        }
        let settings = self.inner().settings.m14.clone();
        match scope {
            "talent" if settings.talent_preset_enabled => {}
            "life_skill" if settings.life_skill_enabled => {}
            "talent" | "life_skill" => {
                return Err(AppError::InvalidRequest(format!(
                    "成长预设开关（{scope}）未开启，拒绝执行"
                )));
            }
            _ => {
                return Err(AppError::InvalidRequest(
                    "scope 只能为 talent 或 life_skill".to_owned(),
                ));
            }
        }
        self.m14_runtime_gates(true)
            .map_err(AppError::InvalidRequest)?;
        let op = self.begin("executor")?;
        let mut guard = M14OpGuard {
            app: self,
            id: op.id.clone(),
            finished: false,
        };
        let result = if scope == "talent" {
            self.run_talent_inner(&settings, class_key)
        } else {
            self.run_life_skill_inner(&settings)
        };
        guard.finished = true;
        match &result {
            Ok(v) => self.finish(&guard.id, Ok(format!("成长预设 {scope}：{}", v["status"]))),
            Err(e) => self.finish(&guard.id, Err(e.to_string())),
        }
        result
    }

    fn run_talent_inner(
        &self,
        settings: &M14Settings,
        class_key: Option<String>,
    ) -> Result<Value, AppError> {
        // 职业键：显式传入优先；否则按 hero_class 数字匹配 `hero_<n>`，找不到回退 `"default"`。
        let hero_class = self
            .backend
            .character_equipment()
            .ok()
            .and_then(|ce| ce.hero_class);
        let chosen_class_key = match class_key {
            Some(k) => k,
            None => {
                let cand = hero_class.map(|h| format!("hero_{h}"));
                match cand.filter(|k| settings.talent_plan.contains_key(k)) {
                    Some(k) => k,
                    None => "default".to_owned(),
                }
            }
        };
        let keys = settings
            .talent_plan
            .get(&chosen_class_key)
            .cloned()
            .unwrap_or_default();
        let mut desired: BTreeMap<String, i32> = BTreeMap::new();
        for k in keys {
            *desired.entry(k).or_insert(0) += 1;
        }
        if desired.is_empty() {
            return Ok(json!({
                "status": "noop",
                "scope": "talent",
                "class_key": chosen_class_key,
                "note": "当前职业天赋目标列表为空，未执行任何加点",
                "steps": [],
            }));
        }

        let mut steps_out: Vec<Value> = Vec::new();
        let mut final_status = "ok".to_owned();
        for _ in 0..GROWTH_MAX_STEPS.min(settings.talent_max_points) {
            self.m14_runtime_gates(true)
                .map_err(AppError::InvalidRequest)?;
            // 每次加点前重新拉取实时只读状态。
            let (remaining, nodes, book_ready) = self.fetch_talent_state()?;
            if !book_ready {
                final_status = "stopped_book_not_ready".to_owned();
                break;
            }
            let plan = plan_talent_alloc(&TalentPlanInput {
                nodes: nodes.clone(),
                remaining,
                desired: desired.clone(),
                max_total: i32::try_from(settings.talent_max_points).unwrap_or(70),
            });
            let Some(step) = plan.steps.first() else {
                final_status = if plan.partial {
                    "partial_budget_exhausted".to_owned()
                } else {
                    "completed".to_owned()
                };
                break;
            };
            let node_live = nodes.iter().find(|n| n.key == step.key).cloned();
            let valid_node = node_live
                .filter(|n| !n.demo && n.can_add && n.invested < n.max_points && remaining > 0);
            let Some(n) = valid_node else {
                final_status = "stopped_node_not_addable".to_owned();
                break;
            };
            // D-016：每次 TalentAddPoint 前完整备份。
            let backup = self.m14_backup("talent_point")?;
            let key = step.key.clone();
            let max_cap = settings.talent_max_points;
            let send = self.m14_with_session(|session, adapter_id| {
                let now = self.executor.monotonic_ms();
                Ok(send_cmd(
                    session,
                    adapter_id,
                    now,
                    ExecCommand::TalentAddPoint {
                        key: key.clone(),
                        max_points_cap: max_cap,
                    },
                    M14_CLAIM_TIMEOUT,
                    M14_DONE_TIMEOUT,
                ))
            })?;
            match send {
                Ok(SendOutcome::Responded(r))
                    if r.outcome == ProtoOutcome::Ok && r.returned_a == n.invested + 1 =>
                {
                    steps_out.push(json!({
                        "key": key,
                        "invested_after": r.returned_a,
                        "remaining_after": r.returned_b,
                        "backup": backup,
                    }));
                }
                Ok(SendOutcome::Responded(r)) => {
                    let unknown = matches!(r.outcome, ProtoOutcome::Unknown);
                    steps_out.push(json!({
                        "key": key,
                        "status": outcome_tag(r.outcome),
                        "returned_a": r.returned_a,
                        "expected_a": n.invested + 1,
                        "exception": r.exception,
                        "backup": backup,
                    }));
                    final_status = if unknown {
                        "unknown_stopped"
                    } else {
                        "stopped_unexpected"
                    }
                    .to_owned();
                    break;
                }
                Ok(SendOutcome::TimedOut) | Err(_) => {
                    // 超时绝不重发同一点数：标记 unknown 并停止。
                    final_status = "unknown_stopped_timeout".to_owned();
                    steps_out
                        .push(json!({ "key": key, "status": "timed_out_or_io", "backup": backup }));
                    break;
                }
                Ok(SendOutcome::NotClaimed) => {
                    final_status = "stopped_not_claimed".to_owned();
                    break;
                }
            }
        }
        Ok(json!({
            "status": final_status,
            "scope": "talent",
            "class_key": chosen_class_key,
            "steps": steps_out,
            "note": "只加不减：已投入点数永不洗点",
        }))
    }

    fn run_life_skill_inner(&self, settings: &M14Settings) -> Result<Value, AppError> {
        let mut steps_out: Vec<Value> = Vec::new();
        let mut final_status = "completed".to_owned();
        for _ in 0..GROWTH_MAX_STEPS {
            self.m14_runtime_gates(true)
                .map_err(AppError::InvalidRequest)?;
            let gold = self
                .backend
                .character_equipment()
                .ok()
                .and_then(|ce| ce.gold)
                .ok_or_else(|| {
                    AppError::Conflict(
                        "无法只读确认当前金币余额，拒绝生活技能预算门写入".to_owned(),
                    )
                })?;
            let nodes = self.fetch_life_skill_state()?;
            let reserve = i64::try_from(settings.life_skill_reserve_gold).unwrap_or(i64::MAX / 4);
            let plan = plan_life_skill_learn(&LifeSkillPlanInput {
                nodes: nodes.clone(),
                gold,
                reserve_gold: reserve,
                priority_targets: settings.life_skill_plan.clone(),
                fill_rest: settings.life_skill_fill_rest,
                target_levels: BTreeMap::new(),
            });
            let Some(step) = plan.steps.first() else {
                final_status = "completed".to_owned();
                break;
            };
            let live_node = nodes.iter().find(|n| n.key == step.key).cloned();
            let affordable_and_learnable = live_node.filter(|n| {
                n.can_learn
                    && n.level < n.max_level
                    && n.next_cost > 0
                    && n.next_cost <= i32::try_from(step.max_cost).unwrap_or(i32::MAX)
                    && gold >= i64::from(n.next_cost) + reserve
            });
            let Some(n) = affordable_and_learnable else {
                steps_out.push(json!({
                    "key": step.key,
                    "status": "skipped_budget_or_can_learn",
                    "gold": gold,
                    "reserve_gold": reserve,
                }));
                final_status = "completed_partial_skips".to_owned();
                break;
            };

            let backup = self.m14_backup("life_skill_learn")?;
            let key = step.key.clone();
            let max_cost = step.max_cost;
            let send = self.m14_with_session(|session, adapter_id| {
                let now = self.executor.monotonic_ms();
                Ok(send_cmd(
                    session,
                    adapter_id,
                    now,
                    ExecCommand::LifeSkillLearn {
                        key: key.clone(),
                        max_cost,
                    },
                    M14_CLAIM_TIMEOUT,
                    M14_DONE_TIMEOUT,
                ))
            })?;
            match send {
                Ok(SendOutcome::Responded(r))
                    if r.outcome == ProtoOutcome::Ok && r.returned_a == n.level + 1 =>
                {
                    steps_out.push(json!({
                        "key": key,
                        "level_after": r.returned_a,
                        "cost": r.returned_b,
                        "backup": backup,
                    }));
                }
                Ok(SendOutcome::Responded(r)) => {
                    steps_out.push(json!({
                        "key": key,
                        "status": outcome_tag(r.outcome),
                        "returned_a": r.returned_a,
                        "expected_a": n.level + 1,
                        "exception": r.exception,
                        "backup": backup,
                    }));
                    final_status = if matches!(r.outcome, ProtoOutcome::Unknown) {
                        "unknown_stopped".to_owned()
                    } else {
                        "stopped_unexpected".to_owned()
                    };
                    break;
                }
                Ok(SendOutcome::TimedOut) | Err(_) => {
                    final_status = "unknown_stopped_timeout".to_owned();
                    steps_out
                        .push(json!({ "key": key, "status": "timed_out_or_io", "backup": backup }));
                    break;
                }
                Ok(SendOutcome::NotClaimed) => {
                    final_status = "stopped_not_claimed".to_owned();
                    break;
                }
            }
        }
        Ok(json!({
            "status": final_status,
            "scope": "life_skill",
            "steps": steps_out,
        }))
    }

    /// `POST /api/v1/m14/pending/clear`：仅在只读快照确认本批全部材料都还在背包时允许人工清除陈旧标记。
    pub fn m14_pending_clear(&self, kind: &str, confirm_risk: bool) -> Result<Value, AppError> {
        if kind != "cube" {
            return Err(AppError::InvalidRequest(
                "pending kind 目前仅支持 cube".to_owned(),
            ));
        }
        if !confirm_risk {
            return Err(AppError::InvalidRequest(
                "人工清除在途标记需要 confirm_risk: true".to_owned(),
            ));
        }
        let Some(rec) = self.m14_load_cube_pending()? else {
            return Ok(json!({ "cleared": false, "reason": "no_pending" }));
        };
        let snap = self.backend.snapshot()?;
        let bag_uids: HashSet<String> = snap
            .containers
            .iter()
            .find(|c| c.kind == ContainerKind::Inventory)
            .into_iter()
            .flat_map(|inv| inv.slots.iter().filter_map(|s| s.uid.clone()))
            .collect();
        let still = rec.uids.iter().filter(|u| bag_uids.contains(*u)).count();
        let need = rec.uids.len();
        if still != need {
            return Err(AppError::Conflict(format!(
                "检测到 {still}/{need} 件材料仍在背包（已有材料消失或产物生成），拒绝人工清除 pending；请通过只读核验闭环确认结果"
            )));
        }
        self.remove_cube_pending()?;
        self.async_clear_channel(1);
        Ok(json!({ "cleared": true, "intent_id": rec.intent_id, "materials_still_present": still }))
    }

    /// `GET/POST /api/v1/m14/merchant/plan`：神秘商人只读规划（恒 `execution_mode: "plan_only"`）。
    pub fn m14_merchant_plan(&self, body: &Value) -> Result<Value, AppError> {
        let map = body.as_object();
        let settings = self.inner().settings.m14.clone();
        let ms = &settings.merchant_strategy;

        let num_i64 = |key: &str, default: i64| -> i64 {
            map.and_then(|m| m.get(key))
                .and_then(Value::as_i64)
                .unwrap_or(default)
        };
        let flag = |key: &str, default: bool| -> bool {
            map.and_then(|m| m.get(key))
                .and_then(Value::as_bool)
                .unwrap_or(default)
        };

        // 库存报价：优先使用请求显式 quotes（测试或离线指定），否则从只读 MerchantState 拉取。
        let mut used_live_merchant = false;
        let quotes: Vec<MerchantQuote> =
            if let Some(arr) = map.and_then(|m| m.get("quotes")).and_then(Value::as_array) {
                serde_json::from_value(Value::Array(arr.clone()))
                    .map_err(|e| AppError::InvalidRequest(format!("quotes 格式错误：{e}")))?
            } else if self.m14_merchant_state_available() {
                let (_, ms_json) = self.m14_query_value(M14QueryKind::MerchantState, 0)?;
                used_live_merchant = true;
                let mut out = Vec::new();
                if let Some(slots) = ms_json.get("slots").and_then(Value::as_array) {
                    for slot in slots {
                        let slot_label = slot
                            .get("slot")
                            .or_else(|| slot.get("gst_slot"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        if let Some(items) = slot.get("items").and_then(Value::as_array) {
                            for it in items {
                                if let Some(price) = it.get("price").and_then(Value::as_i64) {
                                    out.push(MerchantQuote {
                                        slot: it
                                            .get("slot")
                                            .and_then(Value::as_str)
                                            .filter(|s| !s.is_empty())
                                            .unwrap_or(slot_label.as_str())
                                            .to_owned(),
                                        price,
                                        // MerchantState 快照未返回库存剩余件数，规划端按每批上限保守限制。
                                        available_count: 99,
                                        base_item_id: it
                                            .get("base_item_id")
                                            .and_then(Value::as_str)
                                            .map(str::to_owned),
                                    });
                                }
                            }
                        }
                    }
                }
                out
            } else {
                Vec::new()
            };

        let bag_free_slots = self
            .backend
            .snapshot()
            .ok()
            .and_then(|s| {
                s.containers
                    .into_iter()
                    .find(|c| c.kind == ContainerKind::Inventory)
                    .map(|inv| (inv.slot_count as i64 - inv.slots.len() as i64).max(0))
            })
            .unwrap_or(0);

        let slot_quotas: Vec<MerchantSlotQuota> = ms
            .slot_counts
            .iter()
            .map(|(slot, count)| MerchantSlotQuota {
                slot: slot.clone(),
                count: *count,
            })
            .collect();

        let mut result = plan_merchant_purchase(&MerchantPlanInput {
            unlocked: flag("unlocked", false),
            shards: num_i64("shards", 0).max(0),
            relic_tier: u32::try_from(num_i64("relic_tier", 0).max(0)).unwrap_or(0),
            return_town_ratio_pct: map
                .and_then(|m| m.get("return_town_ratio_pct"))
                .and_then(Value::as_u64)
                .map(|v| v as u32)
                .unwrap_or(ms.return_town_ratio_pct),
            reserve_ratio_pct: map
                .and_then(|m| m.get("reserve_ratio_pct"))
                .and_then(Value::as_u64)
                .map(|v| v as u32)
                .unwrap_or(ms.reserve_ratio_pct),
            slot_quotas,
            quotes,
            bag_free_slots,
            online: flag("online", used_live_merchant),
            quote_age_ms: num_i64("quote_age_ms", 0).max(0),
            manual_trigger: flag("manual_trigger", false),
        });
        result.reasons.push(
            "M14a 仅提供只读规划（plan_only），不会调用任何原生购买；原生购买窗口路径未验证不开放"
                .to_owned(),
        );
        let mut v = serde_json::to_value(result).map_err(|e| AppError::Internal(e.to_string()))?;
        if let Some(obj) = v.as_object_mut() {
            obj.insert(
                "merchant_enabled_in_settings".to_owned(),
                json!(ms.merchant_enabled),
            );
            obj.insert(
                "shards_input_note".to_owned(),
                json!("shards/relic_tier/unlocked 由调用方传入（默认 shards=0/unlocked=false）；在线库存来自只读 MerchantState"),
            );
        }
        Ok(v)
    }

    fn m14_merchant_state_available(&self) -> bool {
        matches!(self.inner().game, GameState::Connected { .. })
            && self
                .resolve_executor_actions_for_native()
                .ok()
                .and_then(|(_, a)| a.m14)
                .is_some()
    }
}

/// 会话操作槽守卫：函数异常提前返回时也会结束 `executor` 操作槽。
struct M14OpGuard<'a> {
    app: &'a App,
    id: String,
    finished: bool,
}

impl Drop for M14OpGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.app
                .finish(&self.id, Err("M14 操作异常中断".to_owned()));
        }
    }
}
