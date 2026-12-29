//! M16 宿主后端：宝石 10 合 1 原生制作与战斗技能预设切换（`docs/m16-spec.md`）。
//!
//! 安全约束：
//! - 所有写开关默认关闭；手动真实写入必须 `confirm_risk: true`；默认只允许本地（离线）角色。
//! - 每次单件制作 / 单槽技能切换前都重新检查运行时门、独立完整备份存档目录（备份失败绝不投递）。
//! - 制作单次投递前落盘 `runtime/m16-craft-pending.json`；非 Ok / 超时 / 不确定结果绝不重发，
//!   只通过外部只读快照核验材料与产物数量变化决定是否闭环；pending 未闭环冻结后续制作。
//! - 技能切换逐差异槽执行，任一槽非预期立即停止后续槽位，绝不发送空 key 清空技能槽。

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use deskrawl_core::ContainerKind;
use deskrawl_core::m16_plan::{
    AbilityStateView, CraftIngredientView, CraftRecipeView, GemRecipePlanInput, MerchantBuyQuote,
    MerchantBuyStep, plan_gem_recipe, plan_merchant_buy_steps, plan_skill_preset,
};
use deskrawl_exec_proto::{
    Command as ExecCommand, M16ArmPayload, M16IngredientSpec, M16QueryKind,
    Outcome as ProtoOutcome, Request as ExecRequest, adapter_digest,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::AppError;
use crate::executor::{CLAIM_TIMEOUT, ExecError, ExecSession, SendOutcome};
use crate::revision::check_revision;
use crate::settings::M16Settings;
use deskrawl_store::DocumentKind;

use super::{App, lock};

/// M16 写操作风险确认文案。
pub const M16_RISK_TEXT: &str = "宝石制作会永久消耗背包内材料与金币（产出不可还原），技能切换会改变当前战斗技能槽，神秘商人购买会永久扣除对应货币；每次真实写入前会自动完整备份存档目录";
const M16_PENDING_SCHEMA: u32 = 1;
const M16_CLAIM_TIMEOUT: Duration = Duration::from_secs(5);
const M16_DONE_TIMEOUT: Duration = Duration::from_secs(10);
const M16_MAX_RECIPE_PAGES: u32 = 16;
const M16_PAGE_SIZE: u32 = 32;

/// 背包材料快照计数（`m16-craft-pending.json` 用）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetCount {
    /// 物品资源名。
    pub asset: String,
    /// 持有数量。
    pub count: i64,
}

/// `m16-craft-pending.json` 结构（schema = 1）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct M16CraftPendingRecord {
    /// 结构版本，固定 1。
    pub schema: u32,
    /// 本次唯一标识。
    pub intent_id: String,
    /// 目标产出资源名。
    pub output_asset: String,
    /// 单次预期产出数量。
    pub output_qty: i32,
    /// 材料消耗定义（配方材料项）。
    pub ingredients: Vec<CraftIngredientView>,
    /// 执行前背包材料持有快照。
    pub materials_before: Vec<AssetCount>,
    /// 执行前背包目标产物持有总数。
    pub output_before: i64,
    /// 执行前只读金币。
    pub gold_before: Option<i64>,
    /// 金币成本。
    pub gold_cost: i64,
    /// 发起时间（Unix 毫秒）。
    pub started_at_ms: u64,
}

impl M16CraftPendingRecord {
    fn is_well_formed(&self) -> bool {
        self.schema == M16_PENDING_SCHEMA
            && !self.intent_id.is_empty()
            && self.intent_id.len() <= 64
            && !self.output_asset.is_empty()
            && self.output_asset.len() <= 96
            && self.output_qty > 0
            && (1..=4).contains(&self.ingredients.len())
            && !self.materials_before.is_empty()
            && self
                .materials_before
                .iter()
                .all(|m| !m.asset.is_empty() && m.count >= 0)
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn send_cmd(
    session: &mut dyn ExecSession,
    adapter_id: &str,
    monotonic_ms: u64,
    command: ExecCommand,
) -> Result<SendOutcome, ExecError> {
    let req = ExecRequest {
        command,
        adapter_digest: adapter_digest(adapter_id),
        expected_signature: 0,
        deadline_ms: monotonic_ms.saturating_add(M16_DONE_TIMEOUT.as_millis() as u64),
    };
    session.send(&req, M16_CLAIM_TIMEOUT, M16_DONE_TIMEOUT)
}

fn watcher_backoff_secs(consecutive_failures: &mut u32) -> u64 {
    *consecutive_failures = consecutive_failures.saturating_add(1);
    let exp = (*consecutive_failures).saturating_sub(1).min(5);
    30u64.saturating_mul(1u64 << exp).min(900)
}

fn blind_box_slot(asset: &str) -> Option<&str> {
    match asset.strip_prefix("Random")? {
        slot @ ("Helm" | "Chest" | "Belt" | "Boots" | "Necklace" | "Pants" | "Ring" | "Gloves"
        | "Shoulder" | "Weapon") => Some(slot),
        _ => None,
    }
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

fn parse_recipes_json(v: &Value) -> Result<(usize, Vec<CraftRecipeView>), AppError> {
    let total = v.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
    let arr = v
        .get("recipes")
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| AppError::Game("M16 配方查询返回缺少 recipes 数组".to_owned()))?;
    let items: Vec<CraftRecipeView> = serde_json::from_value(Value::Array(arr))
        .map_err(|e| AppError::Game(format!("解析 M16 配方摘要失败：{e}")))?;
    Ok((total, items))
}

fn parse_abilities_json(v: &Value) -> Result<(bool, Vec<AbilityStateView>, [String; 4]), AppError> {
    let ready = v
        .get("book_ready")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let arr = v
        .get("abilities")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let abilities: Vec<AbilityStateView> = serde_json::from_value(Value::Array(arr))
        .map_err(|e| AppError::Game(format!("解析技能状态失败：{e}")))?;
    let mut slots = [String::new(), String::new(), String::new(), String::new()];
    if let Some(sa) = v.get("current_slots").and_then(Value::as_array) {
        for (i, slot) in slots.iter_mut().enumerate() {
            if let Some(s) = sa.get(i).and_then(Value::as_str) {
                *slot = s.to_owned();
            }
        }
    }
    Ok((ready, abilities, slots))
}

struct M16OpGuard<'a> {
    app: &'a App,
    id: String,
    finished: bool,
}

impl Drop for M16OpGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.app
                .finish(&self.id, Err("M16 操作异常中断".to_owned()));
        }
    }
}

impl App {
    fn craft_pending_path(&self) -> PathBuf {
        self.store()
            .data_dir()
            .runtime_dir()
            .join("m16-craft-pending.json")
    }

    /// 读取在途制作标记：`Ok(None)` 表示不存在；损坏/结构非法返回 `Conflict` 冻结写入。
    pub fn m16_load_craft_pending(&self) -> Result<Option<M16CraftPendingRecord>, AppError> {
        let path = self.craft_pending_path();
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(AppError::Conflict(format!(
                    "读取 m16-craft-pending.json 失败，已冻结宝石制作：{e}"
                )));
            }
        };
        let rec: M16CraftPendingRecord = serde_json::from_slice(&bytes).map_err(|e| {
            AppError::Conflict(format!(
                "m16-craft-pending.json 已损坏（解析失败），已冻结宝石制作：{e}"
            ))
        })?;
        if !rec.is_well_formed() {
            return Err(AppError::Conflict(
                "m16-craft-pending.json 结构校验失败，已冻结宝石制作".to_owned(),
            ));
        }
        Ok(Some(rec))
    }

    fn write_craft_pending(&self, rec: &M16CraftPendingRecord) -> Result<(), AppError> {
        let path = self.craft_pending_path();
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| {
                AppError::Internal(format!("创建 runtime 目录失败，未投递制作：{e}"))
            })?;
        }
        deskrawl_store::write_json_atomic(&path, rec).map_err(|e| {
            AppError::Internal(format!(
                "原子写入 m16-craft-pending.json 失败，未投递制作：{e}"
            ))
        })
    }

    fn remove_craft_pending(&self) -> Result<(), AppError> {
        let path = self.craft_pending_path();
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(AppError::Internal(format!(
                "删除 m16-craft-pending.json 失败：{e}"
            ))),
        }
    }

    /// M16 写操作运行时门禁（在 M14 通用门禁基础上检查在线角色写入权限）。
    pub(super) fn m16_runtime_gates(&self) -> Result<Value, String> {
        let gates = self.m14_runtime_gates(true)?;
        let save = self
            .backend
            .save_state()
            .map_err(|e| format!("读取存档状态失败：{e}"))?;
        let allow_online = self.inner().settings.writes.allow_online;
        if save.online && !allow_online {
            return Err("当前是在线角色，请先在顶部或设置中开启「允许对在线角色操作」".to_owned());
        }
        Ok(gates)
    }

    /// 在 `native_session` 长驻会话上就绪 `ArmM16` 后执行闭包；与 `ArmM14` 独立槽互不干扰。
    pub(super) fn m16_with_session<T>(
        &self,
        f: impl FnOnce(&mut dyn ExecSession, &str) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
        let ready = self.check_native_ready().map_err(AppError::Game)?;
        let m16_actions = ready.actions.m16.clone().ok_or_else(|| {
            AppError::InvalidRequest(
                "当前 actions.json 缺少 m16 白名单识别段，请重新识别生成执行器规则".to_owned(),
            )
        })?;
        let arm_payload = M16ArmPayload {
            adapter_id: ready.adapter_id.clone(),
            assembly_size: ready.assembly_size,
            assembly_mtime_unix: ready.assembly_mtime,
            m16: m16_actions,
        };
        arm_payload
            .validate()
            .map_err(|e| AppError::InvalidRequest(format!("M16 白名单离线校验失败：{e}")))?;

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
                    .saturating_add(Duration::from_secs(5).as_millis() as u64),
            };
            let probe_ok = matches!(
                sess.send(&probe_req, CLAIM_TIMEOUT, Duration::from_secs(5)),
                Ok(SendOutcome::Responded(ref r)) if r.outcome == ProtoOutcome::Ok
            );
            if !probe_ok {
                let _ = sess.close();
                return Err(AppError::Game(
                    "执行器 Probe 未通过，未执行 M16 操作".to_owned(),
                ));
            }
            cache.session = Some(sess);
            cache.key = Some(key);
        }

        if !cache.m16_armed {
            let now = self.executor.monotonic_ms();
            let armed_ok = match cache.session.as_mut() {
                Some(s) => matches!(
                    send_cmd(s.as_mut(), &ready.adapter_id, now, ExecCommand::ArmM16(arm_payload)),
                    Ok(SendOutcome::Responded(ref r))
                        if r.outcome == ProtoOutcome::Ok && r.m16_armed
                ),
                None => false,
            };
            if !armed_ok {
                cache.m16_armed = false;
                if cache.session.as_deref().is_some_and(|s| !s.is_healthy()) {
                    cache.managed_armed = false;
                    cache.m14_armed = false;
                    cache.key = None;
                    if let Some(old) = cache.session.take() {
                        let _ = old.close();
                    }
                }
                return Err(AppError::Game(
                    "ArmM16 被组件拒绝或超时，未执行 M16 业务命令".to_owned(),
                ));
            }
            cache.m16_armed = true;
        }

        let adapter_id = ready.adapter_id.clone();
        let result = {
            let session = cache
                .session
                .as_deref_mut()
                .ok_or_else(|| AppError::Internal("M16 会话状态异常缺失".to_owned()))?;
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

    fn m16_query(&self, kind: M16QueryKind, offset: u32, limit: u32) -> Result<Value, AppError> {
        self.m16_with_session(|session, adapter_id| {
            let now = self.executor.monotonic_ms();
            match send_cmd(
                session,
                adapter_id,
                now,
                ExecCommand::M16Query {
                    kind,
                    offset,
                    limit,
                },
            ) {
                Ok(SendOutcome::Responded(r)) if r.outcome == ProtoOutcome::Ok => {
                    let val: Value = r
                        .result
                        .as_deref()
                        .and_then(|s| serde_json::from_str(s).ok())
                        .unwrap_or_else(|| json!({}));
                    Ok(val)
                }
                Ok(SendOutcome::Responded(r)) => Err(AppError::Game(format!(
                    "M16 查询被拒绝：outcome={} exception={:?}",
                    outcome_tag(r.outcome),
                    r.exception
                ))),
                Ok(SendOutcome::NotClaimed) => {
                    Err(AppError::Game("M16 查询 NotClaimed".to_owned()))
                }
                Ok(SendOutcome::TimedOut) => Err(AppError::Game("M16 查询 TimedOut".to_owned())),
                Err(e) => Err(AppError::Game(format!("M16 查询投递错误：{e}"))),
            }
        })
    }

    fn fetch_craft_recipes_all(&self) -> Result<Vec<CraftRecipeView>, AppError> {
        let mut all = Vec::new();
        let mut offset = 0u32;
        for _ in 0..M16_MAX_RECIPE_PAGES {
            let v = self.m16_query(M16QueryKind::CraftRecipes, offset, M16_PAGE_SIZE)?;
            let (total, items) = parse_recipes_json(&v)?;
            let n = items.len();
            all.extend(items);
            if n == 0 || all.len() >= total || n < M16_PAGE_SIZE as usize {
                break;
            }
            offset += n as u32;
            if all.len() >= 512 {
                break;
            }
        }
        Ok(all)
    }

    fn fetch_ability_book(
        &self,
    ) -> Result<(bool, Vec<AbilityStateView>, [String; 4], bool), AppError> {
        let v = self.m16_query(M16QueryKind::AbilityBook, 0, 32)?;
        let ready = v
            .get("book_ready")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let slots_ready = v
            .get("slots_ready")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let (r2, abilities, slots) = parse_abilities_json(&v)?;
        Ok((ready && r2, abilities, slots, slots_ready))
    }

    fn inventory_totals(
        &self,
        target: Option<(i64, i64)>,
    ) -> Result<(BTreeMap<String, i64>, i64, i64), AppError> {
        let snap = self.backend.snapshot()?;
        let mut map = BTreeMap::new();
        let mut occupied = 0i64;
        let mut matching = 0;
        for c in &snap.containers {
            if c.kind != ContainerKind::Inventory {
                continue;
            }
            for s in &c.slots {
                if let Some(item) = &s.item {
                    occupied += 1;
                    if s.count > 0
                        && target == Some((i64::from(item.item_type), i64::from(item.equip_slot)))
                    {
                        matching += 1;
                    }
                    if let Some(asset) = &item.asset {
                        *map.entry(asset.clone()).or_insert(0) += i64::from(s.count.max(0));
                    }
                }
            }
        }
        Ok((map, occupied, matching))
    }

    fn inventory_counts_map(&self) -> Result<BTreeMap<String, i64>, AppError> {
        self.inventory_totals(None).map(|(map, _, _)| map)
    }

    /// `GET /api/v1/m16/craft/recipes`：只读配方列表 + 目标计划预览。
    pub fn m16_craft_overview(
        &self,
        output_asset: Option<&str>,
        max_times: u32,
        reserve_gold: i64,
    ) -> Result<Value, AppError> {
        if reserve_gold < 0 {
            return Err(AppError::InvalidRequest("reserve_gold 不能为负".to_owned()));
        }
        let recipes = self.fetch_craft_recipes_all()?;
        let gem_10in1: Vec<CraftRecipeView> = recipes
            .iter()
            .filter(|r| {
                r.output_qty == 1
                    && r.ingredients.len() == 1
                    && r.ingredients[0].amount == 10
                    && r.ingredients[0].asset != r.output_asset
            })
            .cloned()
            .collect();
        let counts = self.inventory_counts_map().unwrap_or_default();
        let gold = self
            .backend
            .character_equipment()
            .ok()
            .and_then(|c| c.gold)
            .unwrap_or(0);
        let target = output_asset
            .map(str::to_owned)
            .or_else(|| gem_10in1.first().map(|r| r.output_asset.clone()));
        let plan = target.as_deref().map(|t| {
            plan_gem_recipe(&GemRecipePlanInput {
                recipes: &recipes,
                output_asset: t,
                inventory_counts: &counts,
                gold,
                reserve_gold,
                max_times: max_times.clamp(1, 10),
            })
        });
        Ok(json!({
            "gem_10in1_recipes": gem_10in1,
            "all_recipe_count": recipes.len(),
            "gold": gold,
            "target_output": target,
            "plan": plan,
            "pending": self.m16_load_craft_pending()?,
            "enabled": self.inner().settings.m16.gem_recipe_enabled,
            "risk_text": M16_RISK_TEXT,
        }))
    }

    /// 外部只读核验一次制作是否已生效：返回 `(applied, definitely_not_applied, detail)`。
    fn verify_craft_delta(&self, rec: &M16CraftPendingRecord) -> (bool, bool, Value) {
        let after = match self.inventory_counts_map() {
            Ok(m) => m,
            Err(e) => {
                return (false, false, json!({"snapshot_error": e.to_string()}));
            }
        };
        let mut mat_ok = true;
        let mut no_mat_consumed = true;
        let mut mat_detail = Vec::new();
        for ing in &rec.ingredients {
            let before = rec
                .materials_before
                .iter()
                .find(|m| m.asset == ing.asset)
                .map_or(0, |m| m.count);
            let now = after.get(&ing.asset).copied().unwrap_or(0);
            let consumed = before - now;
            if consumed < i64::from(ing.amount) {
                mat_ok = false;
            }
            if consumed > 0 {
                no_mat_consumed = false;
            }
            mat_detail.push(
                json!({"asset": ing.asset, "before": before, "after": now, "consumed": consumed}),
            );
        }
        let out_now = after.get(&rec.output_asset).copied().unwrap_or(0);
        let out_gained = out_now - rec.output_before;
        let out_ok = out_gained >= i64::from(rec.output_qty);
        let applied = mat_ok && out_ok;
        let not_applied = no_mat_consumed && out_gained <= 0;
        (
            applied,
            not_applied,
            json!({
                "applied": applied,
                "materials": mat_detail,
                "output_asset": rec.output_asset,
                "output_before": rec.output_before,
                "output_after": out_now,
                "output_gained": out_gained,
            }),
        )
    }

    /// `POST /api/v1/m16/craft/run`：宝石制作逐步执行（每次 count=1，逐步备份与核验）。
    pub fn m16_craft_run(
        &self,
        output_asset: &str,
        times: u32,
        reserve_gold: i64,
        confirm_risk: bool,
        expected_revision: Option<&str>,
    ) -> Result<Value, AppError> {
        if !confirm_risk {
            return Err(AppError::InvalidRequest(format!(
                "执行宝石 10 合 1 必须 confirm_risk: true：{M16_RISK_TEXT}"
            )));
        }
        if !self.inner().settings.m16.gem_recipe_enabled {
            return Err(AppError::InvalidRequest(
                "宝石 10 合 1 写开关（m16.gem_recipe_enabled）未开启".to_owned(),
            ));
        }
        if output_asset.trim().is_empty() || output_asset.len() > 96 {
            return Err(AppError::InvalidRequest("output_asset 非法".to_owned()));
        }
        if !(1..=10).contains(&times) {
            return Err(AppError::InvalidRequest(
                "times 必须在 1–10 之间".to_owned(),
            ));
        }
        if reserve_gold < 0 {
            return Err(AppError::InvalidRequest("reserve_gold 不能为负".to_owned()));
        }
        if let Some(expected) = expected_revision {
            check_revision(self.store(), DocumentKind::Settings, expected)?;
        }
        // 在任何 pending 校验、运行时门禁、查询与备份前占用操作槽，消除 TOCTOU 竞态。
        let op = self.begin("executor")?;
        let mut guard = M16OpGuard {
            app: self,
            id: op.id.clone(),
            finished: false,
        };
        let result = (|| {
            if self.m16_load_craft_pending()?.is_some() {
                return Err(AppError::Conflict(
                    "存在未闭环的宝石制作标记（m16-craft-pending.json），拒绝叠加新制作；请先核验/清除残留 pending"
                        .to_owned(),
                ));
            }
            self.m16_runtime_gates().map_err(AppError::InvalidRequest)?;
            // 严格保证“首次备份在装钩子/开会话之前”：备份失败则 0 会话、0 业务命令、0 pending。
            let pre_backup = self.m14_backup("m16_craft_precheck")?;
            let recipes = self.fetch_craft_recipes_all()?;
            self.run_craft_inner(
                output_asset,
                times,
                reserve_gold,
                &recipes,
                Some(pre_backup),
            )
        })();
        guard.finished = true;
        match &result {
            Ok(v) => self.finish(&guard.id, Ok(format!("M16 宝石制作：{}", v["status"]))),
            Err(e) => self.finish(&guard.id, Err(e.to_string())),
        }
        result
    }

    fn run_craft_inner(
        &self,
        output_asset: &str,
        times: u32,
        reserve_gold: i64,
        recipes: &[CraftRecipeView],
        mut pre_backup: Option<Value>,
    ) -> Result<Value, AppError> {
        let mut steps = Vec::new();
        let mut overall = "completed".to_owned();
        for round in 0..times {
            self.m16_runtime_gates().map_err(AppError::InvalidRequest)?;
            if self.m16_load_craft_pending()?.is_some() {
                overall = "pending_unresolved".to_owned();
                break;
            }
            let counts = self.inventory_counts_map()?;
            let gold = self
                .backend
                .character_equipment()
                .ok()
                .and_then(|c| c.gold)
                .ok_or_else(|| {
                    AppError::Conflict("无法只读确认金币余额，拒绝制作写入".to_owned())
                })?;
            let plan = plan_gem_recipe(&GemRecipePlanInput {
                recipes,
                output_asset,
                inventory_counts: &counts,
                gold,
                reserve_gold,
                max_times: times - round,
            });
            let Some(recipe) = plan.recipe.filter(|_| plan.executable) else {
                overall = format!(
                    "stopped_no_plan:{}",
                    plan.reason.as_deref().unwrap_or("unknown")
                );
                break;
            };
            let mats_before: Vec<AssetCount> = recipe
                .ingredients
                .iter()
                .map(|ing| AssetCount {
                    asset: ing.asset.clone(),
                    count: counts.get(&ing.asset).copied().unwrap_or(0),
                })
                .collect();
            let out_before = counts.get(&recipe.output_asset).copied().unwrap_or(0);
            // 1. 每次单件前完整备份（首轮复用开会话前的 pre_backup；备份失败绝不写 pending、绝不投递）。
            let backup = match pre_backup.take() {
                Some(b) => b,
                None => self.m14_backup("m16_craft")?,
            };
            // 2. 落盘 pending。
            let rec = M16CraftPendingRecord {
                schema: M16_PENDING_SCHEMA,
                intent_id: format!("m16-{}-{}", now_ms(), round),
                output_asset: recipe.output_asset.clone(),
                output_qty: recipe.output_qty,
                ingredients: recipe.ingredients.clone(),
                materials_before: mats_before,
                output_before: out_before,
                gold_before: Some(gold),
                gold_cost: recipe.gold_cost,
                started_at_ms: now_ms(),
            };
            self.write_craft_pending(&rec)?;

            // 3. 投递一次 M16CraftRecipe（count = 1）。
            let ings: Vec<M16IngredientSpec> = recipe
                .ingredients
                .iter()
                .map(|i| M16IngredientSpec {
                    asset: i.asset.clone(),
                    amount: i.amount,
                })
                .collect();
            let send = self.m16_with_session(|session, adapter_id| {
                let now = self.executor.monotonic_ms();
                Ok(send_cmd(
                    session,
                    adapter_id,
                    now,
                    ExecCommand::M16CraftRecipe {
                        output_asset: rec.output_asset.clone(),
                        ingredients: ings.clone(),
                        gold_cost: rec.gold_cost,
                        count: 1,
                    },
                ))
            });

            match send {
                Ok(Ok(SendOutcome::Responded(ref r))) if r.outcome == ProtoOutcome::Ok => {
                    // 轮询外部只读快照核验数量差（最多约 1.2 秒）。
                    let mut verified = None;
                    let mut last_detail = Value::Null;
                    for _ in 0..8 {
                        let (applied, _, detail) = self.verify_craft_delta(&rec);
                        last_detail = detail;
                        if applied {
                            verified = Some(());
                            break;
                        }
                        thread::sleep(Duration::from_millis(150));
                    }
                    if verified.is_some() {
                        self.remove_craft_pending()?;
                        steps.push(json!({
                            "round": round + 1,
                            "status": "ok",
                            "intent_id": rec.intent_id,
                            "verification": last_detail,
                            "backup": backup,
                        }));
                    } else {
                        // 未闭环：保留 pending 冻结后续写入，绝不重发。
                        self.log(
                            "m16",
                            "craft_pending_unresolved",
                            "M16 制作后外部数量未确认，已保留 pending 冻结后续制作".to_owned(),
                            json!({ "intent_id": rec.intent_id }),
                        );
                        steps.push(json!({
                            "round": round + 1,
                            "status": "pending_kept",
                            "intent_id": rec.intent_id,
                            "verification": last_detail,
                            "backup": backup,
                        }));
                        overall = "pending_unresolved".to_owned();
                        break;
                    }
                }
                other => {
                    // 非 Ok / Refused / Unknown / TimedOut / Err：绝不重发，仅用外部快照核验。
                    // 已领取的命令可能延迟生效，快照无变化不能证明未执行。
                    let rejected = match &other {
                        Ok(Ok(SendOutcome::NotClaimed)) => true,
                        Ok(Ok(SendOutcome::Responded(r))) => matches!(
                            r.outcome,
                            ProtoOutcome::NotStarted | ProtoOutcome::Refused(_)
                        ),
                        _ => false,
                    };
                    let send_label = match &other {
                        Ok(Ok(SendOutcome::Responded(r))) => outcome_tag(r.outcome),
                        Ok(Ok(SendOutcome::TimedOut)) => "timed_out".to_owned(),
                        Ok(Ok(SendOutcome::NotClaimed)) => "not_claimed".to_owned(),
                        Ok(Err(e)) => format!("transport_error:{e}"),
                        Err(e) => format!("session_error:{e}"),
                    };
                    let mut outcome_state = 0; // 1 applied, 2 not_applied, 0 uncertain
                    let mut last_detail = Value::Null;
                    for _ in 0..4 {
                        let (applied, not_applied, detail) = self.verify_craft_delta(&rec);
                        last_detail = detail;
                        if applied {
                            outcome_state = 1;
                            break;
                        }
                        if rejected && not_applied {
                            outcome_state = 2;
                            break;
                        }
                        thread::sleep(Duration::from_millis(150));
                    }
                    if outcome_state == 1 || outcome_state == 2 {
                        self.remove_craft_pending()?;
                        steps.push(json!({
                            "round": round + 1,
                            "status": if outcome_state == 1 { "applied_after_nonok" } else { "not_executed" },
                            "send_outcome": send_label,
                            "intent_id": rec.intent_id,
                            "verification": last_detail,
                            "backup": backup,
                        }));
                        overall = if outcome_state == 1 {
                            "stopped_applied_after_nonok".to_owned()
                        } else {
                            "stopped_refused_or_rejected".to_owned()
                        };
                    } else {
                        steps.push(json!({
                            "round": round + 1,
                            "status": "uncertain_pending_kept",
                            "send_outcome": send_label,
                            "intent_id": rec.intent_id,
                            "verification": last_detail,
                            "backup": backup,
                        }));
                        overall = "pending_unresolved".to_owned();
                    }
                    break;
                }
            }
            if round + 1 < times {
                thread::sleep(Duration::from_millis(100));
            }
        }
        Ok(json!({
            "status": overall,
            "steps": steps,
            "pending_after": self.m16_load_craft_pending()?,
        }))
    }

    /// `POST /api/v1/m16/craft/pending/clear`：人工核对后清除残留制作 pending。
    pub fn m16_clear_craft_pending(
        &self,
        confirm_risk: bool,
        intent_id: &str,
    ) -> Result<Value, AppError> {
        if !confirm_risk {
            return Err(AppError::InvalidRequest(
                "人工清除 pending 必须 confirm_risk: true，确认已在游戏内人工核对结果".to_owned(),
            ));
        }
        let rec = self.m16_load_craft_pending()?.ok_or_else(|| {
            AppError::NotFound("当前没有残留的 m16-craft-pending.json".to_owned())
        })?;
        if rec.intent_id != intent_id {
            return Err(AppError::Conflict(
                "intent_id 与当前 pending 记录不一致".to_owned(),
            ));
        }
        let (_, _, detail) = self.verify_craft_delta(&rec);
        self.remove_craft_pending()?;
        self.log(
            "m16",
            "craft_pending_cleared",
            "人工确认后清除 M16 制作 pending".to_owned(),
            json!({ "intent_id": intent_id, "verification_at_clear": detail }),
        );
        Ok(json!({ "cleared": true, "intent_id": intent_id, "verification_at_clear": detail }))
    }

    /// `GET /api/v1/m16/skills`：只读技能列表、当前槽位与预设规划预览。
    pub fn m16_skills_overview(&self) -> Result<Value, AppError> {
        let (book_ready, abilities, current_slots, slots_ready) = self.fetch_ability_book()?;
        let player_level = self
            .backend
            .character_equipment()
            .ok()
            .and_then(|c| c.level);
        let settings = self.inner().settings.m16.clone();
        let plan = if book_ready && slots_ready {
            player_level.map(|lv| {
                plan_skill_preset(lv, &settings.skill_presets, &abilities, &current_slots)
            })
        } else {
            None
        };
        Ok(json!({
            "book_ready": book_ready,
            "slots_ready": slots_ready,
            "abilities": abilities,
            "current_slots": current_slots,
            "player_level": player_level,
            "plan": plan,
            "settings": settings,
            "risk_text": M16_RISK_TEXT,
        }))
    }

    /// `GET /api/v1/m16/skills/presets`：读取当前技能预设配置与 revision。
    pub fn m16_skill_presets_json(&self) -> Result<Value, AppError> {
        let rev = crate::revision::current_revision(self.store(), DocumentKind::Settings)?;
        Ok(json!({
            "settings": self.inner().settings.m16,
            "revision": rev,
        }))
    }

    /// 更新 `settings.m16`（乐观锁 `expected_revision` 可选）。
    pub fn m16_update_skill_preset_settings(
        &self,
        patch: &Value,
        expected_revision: Option<&str>,
        confirm_risk: bool,
    ) -> Result<Value, AppError> {
        let obj = patch
            .as_object()
            .ok_or_else(|| AppError::InvalidRequest("M16 设置更新必须为 JSON 对象".to_owned()))?;
        let old = self.inner().settings.m16.clone();
        let mut merged =
            serde_json::to_value(&old).map_err(|e| AppError::Internal(e.to_string()))?;
        if let Some(m) = merged.as_object_mut() {
            for (k, v) in obj {
                m.insert(k.clone(), v.clone());
            }
        }
        let mut next: M16Settings = serde_json::from_value(merged)
            .map_err(|e| AppError::InvalidRequest(format!("m16 配置无效：{e}")))?;
        next.validate().map_err(AppError::InvalidRequest)?;
        if next.skill_auto_preset_enabled && !next.confirm_auto {
            return Err(AppError::InvalidRequest(
                "开启自动技能预设切换（skill_auto_preset_enabled）必须同时开启 confirm_auto: true"
                    .to_owned(),
            ));
        }
        let risky_transitions = [
            (
                "gem_recipe_enabled",
                old.gem_recipe_enabled,
                next.gem_recipe_enabled,
            ),
            (
                "merchant_buy_enabled",
                old.merchant_buy_enabled,
                next.merchant_buy_enabled,
            ),
            (
                "skill_preset_enabled",
                old.skill_preset_enabled,
                next.skill_preset_enabled,
            ),
            (
                "skill_auto_preset_enabled",
                old.skill_auto_preset_enabled,
                next.skill_auto_preset_enabled,
            ),
        ];
        let newly_enabled: Vec<&str> = risky_transitions
            .iter()
            .filter(|(_, o, n)| !*o && *n)
            .map(|(name, _, _)| *name)
            .collect();
        if !newly_enabled.is_empty() && !confirm_risk {
            return Err(AppError::InvalidRequest(format!(
                "开启 {} 需要 confirm_risk: true：{M16_RISK_TEXT}",
                newly_enabled.join(", ")
            )));
        }
        if confirm_risk && !newly_enabled.is_empty() {
            next.risk_confirmed_at = Some(deskrawl_adapt::time::now_rfc3339());
        }
        let to_store = next.clone();
        let (_s, revision) = self.update_settings(expected_revision, true, move |s| {
            s.m16 = to_store;
            Ok(())
        })?;
        self.log(
            "m16",
            "skill_preset_settings_updated",
            "更新 M16 技能预设设置".to_owned(),
            json!({ "newly_enabled": newly_enabled }),
        );
        Ok(json!({ "settings": next, "revision": revision }))
    }

    /// 执行选定或规划选出的技能预设（逐步备份、逐步回读核验）。
    pub fn m16_skills_apply(
        &self,
        preset_name: Option<String>,
        confirm_risk: bool,
        is_auto: bool,
    ) -> Result<Value, AppError> {
        if !is_auto && !confirm_risk {
            return Err(AppError::InvalidRequest(format!(
                "手动应用技能预设必须 confirm_risk: true：{M16_RISK_TEXT}"
            )));
        }
        let m16_cfg = self.inner().settings.m16.clone();
        if !m16_cfg.skill_preset_enabled {
            return Err(AppError::InvalidRequest(
                "技能预设开关（m16.skill_preset_enabled）未开启".to_owned(),
            ));
        }
        if is_auto && (!m16_cfg.skill_auto_preset_enabled || !m16_cfg.confirm_auto) {
            return Err(AppError::InvalidRequest(
                "自动切换未同时满足 skill_auto_preset_enabled 与 confirm_auto".to_owned(),
            ));
        }
        if let Some(name) = preset_name.as_deref()
            && !m16_cfg.skill_presets.iter().any(|p| p.name == name)
        {
            return Err(AppError::NotFound(format!("技能预设不存在：{name}")));
        }
        // 在门禁与执行前立即占用操作槽，防止与后台 watcher 或并发手动点击竞争。
        let op = self.begin("executor")?;
        let mut guard = M16OpGuard {
            app: self,
            id: op.id.clone(),
            finished: false,
        };
        let result = (|| {
            self.m16_runtime_gates().map_err(AppError::InvalidRequest)?;
            // 仅在真正准备写入差异槽时才执行独立备份，避免 preset 不存在或 already_active 刷爆备份。
            self.run_skill_preset_inner(&m16_cfg, preset_name.as_deref(), is_auto, None)
        })();
        guard.finished = true;
        match &result {
            Ok(v) => self.finish(&guard.id, Ok(format!("M16 技能预设：{}", v["status"]))),
            Err(e) => self.finish(&guard.id, Err(e.to_string())),
        }
        result
    }

    fn run_skill_preset_inner(
        &self,
        cfg: &M16Settings,
        preset_name: Option<&str>,
        is_auto: bool,
        mut pre_backup: Option<Value>,
    ) -> Result<Value, AppError> {
        let mut steps_out = Vec::new();
        let mut final_status = "completed".to_owned();
        let mut chosen_name = preset_name.map(str::to_owned);

        for step_idx in 0..4u32 {
            self.m16_runtime_gates().map_err(AppError::InvalidRequest)?;
            let (book_ready, abilities, current_slots, slots_ready) = self.fetch_ability_book()?;
            if !book_ready || !slots_ready {
                final_status = "stopped_book_not_ready".to_owned();
                break;
            }
            let level = self
                .backend
                .character_equipment()
                .ok()
                .and_then(|c| c.level)
                .ok_or_else(|| {
                    AppError::Conflict("无法只读确认角色等级，拒绝技能切换".to_owned())
                })?;
            let plan = match preset_name {
                Some(name) => {
                    // 指定预设名时：只对该预设做规划（若非可执行则立即报错停止，绝不部分套用）。
                    let preset = cfg
                        .skill_presets
                        .iter()
                        .find(|p| p.name == name)
                        .cloned()
                        .ok_or_else(|| AppError::NotFound(format!("技能预设不存在：{name}")))?;
                    let p = plan_skill_preset(
                        level,
                        std::slice::from_ref(&preset),
                        &abilities,
                        &current_slots,
                    );
                    if p.status == "no_executable_preset" {
                        return Err(AppError::InvalidRequest(format!(
                            "指定技能预设「{name}」在当前等级或已学状态下不可执行"
                        )));
                    }
                    if step_idx == 0 {
                        chosen_name = Some(preset.name);
                    }
                    p
                }
                None => plan_skill_preset(level, &cfg.skill_presets, &abilities, &current_slots),
            };

            let Some(step) = plan.steps.first().cloned() else {
                if step_idx == 0 {
                    final_status = plan.status.clone();
                }
                break;
            };
            let Some(target_key) = self.slot_non_empty_key(&step) else {
                final_status = "stopped_empty_key_guard".to_owned();
                break;
            };
            // 每次切换前独立备份（首步复用开会话前的预检备份）。
            let backup = match pre_backup.take() {
                Some(b) => b,
                None => self.m14_backup("m16_skill_slot")?,
            };
            let slot = step.slot;
            let key_for_send = target_key.clone();
            let send = self.m16_with_session(|session, adapter_id| {
                let now = self.executor.monotonic_ms();
                Ok(send_cmd(
                    session,
                    adapter_id,
                    now,
                    ExecCommand::M16EquipSkill {
                        slot,
                        ability_key: key_for_send,
                        player_level: level,
                    },
                ))
            });
            match send {
                Ok(Ok(SendOutcome::Responded(ref r)))
                    if r.outcome == ProtoOutcome::Ok && r.returned_a == 1 =>
                {
                    // 外部再拉一次技能状态确认槽位已变。
                    let (_, _, slots_after, _) = self.fetch_ability_book()?;
                    if slots_after.get(slot as usize).map(String::as_str)
                        == Some(target_key.as_str())
                    {
                        steps_out.push(json!({
                            "slot": slot,
                            "ability_key": target_key,
                            "previous_key": step.previous_key,
                            "status": "ok",
                            "backup": backup,
                        }));
                    } else {
                        steps_out.push(json!({
                            "slot": slot,
                            "ability_key": target_key,
                            "status": "readback_mismatch_stopped",
                            "slots_after": slots_after,
                            "backup": backup,
                        }));
                        final_status = "unknown_stopped_readback".to_owned();
                        break;
                    }
                }
                other => {
                    let tag = match &other {
                        Ok(Ok(SendOutcome::Responded(r))) => outcome_tag(r.outcome),
                        Ok(Ok(SendOutcome::TimedOut)) => "timed_out".to_owned(),
                        Ok(Ok(SendOutcome::NotClaimed)) => "not_claimed".to_owned(),
                        Ok(Err(e)) => format!("transport_error:{e}"),
                        Err(e) => format!("session_error:{e}"),
                    };
                    steps_out.push(json!({
                        "slot": slot,
                        "ability_key": target_key,
                        "status": tag,
                        "backup": backup,
                    }));
                    final_status = if tag.starts_with("timed_out") {
                        "unknown_stopped_timeout".to_owned()
                    } else {
                        "stopped_unexpected".to_owned()
                    };
                    break;
                }
            }
        }
        if is_auto && !steps_out.is_empty() {
            self.log(
                "m16",
                "auto_skill_preset_applied",
                "后台按等级自动切换技能预设".to_owned(),
                json!({ "preset": chosen_name, "status": final_status, "steps": steps_out.len() }),
            );
        }
        Ok(json!({
            "status": final_status,
            "preset": chosen_name,
            "steps": steps_out,
        }))
    }

    fn slot_non_empty_key(&self, step: &deskrawl_core::m16_plan::SkillEquipStep) -> Option<String> {
        (step.slot < 4 && !step.ability_key.is_empty()).then(|| step.ability_key.clone())
    }

    /// 后台“按解锁等级自动切换技能”任务：默认关闭，需同时开启 `skill_auto_preset_enabled` 与 `confirm_auto`。
    /// 失败时记录 `m16` 日志并按指数退避冷却（30s → 60s → 120s → ... → 上限 15 分钟），避免反复备份与重试风暴。
    pub fn spawn_skill_preset_watcher(self: &Arc<Self>) {
        let app = Arc::clone(self);
        tokio::spawn(async move {
            let mut consecutive_failures = 0u32;
            let mut backoff_until: Option<std::time::Instant> = None;
            loop {
                tokio::select! {
                    () = app.shutdown.triggered() => break,
                    () = tokio::time::sleep(Duration::from_secs(15)) => {}
                }
                let enabled = {
                    let s = &app.inner().settings.m16;
                    s.skill_auto_preset_enabled && s.confirm_auto && s.skill_preset_enabled
                };
                if !enabled {
                    consecutive_failures = 0;
                    backoff_until = None;
                    continue;
                }
                if backoff_until.is_some_and(|until| std::time::Instant::now() < until) {
                    continue;
                }
                if app.connected_session().is_none()
                    || app.require_idle().is_err()
                    || lock(&app.managed).machine().state.status.is_active()
                {
                    continue;
                }
                let app2 = Arc::clone(&app);
                let res = tokio::task::spawn_blocking(move || {
                    if app2.m16_runtime_gates().is_err() {
                        return Ok(None);
                    }
                    let v = app2.m16_skills_overview()?;
                    let Some(plan) = v.get("plan") else {
                        return Ok(None);
                    };
                    if plan.get("status").and_then(Value::as_str) != Some("planned") {
                        return Ok(None);
                    }
                    let preset = plan
                        .get("preset")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    Ok::<_, AppError>(preset)
                })
                .await;
                let preset = match res {
                    Ok(Ok(Some(p))) => p,
                    Ok(Ok(None)) => {
                        consecutive_failures = 0;
                        backoff_until = None;
                        continue;
                    }
                    Ok(Err(e)) => {
                        let secs = watcher_backoff_secs(&mut consecutive_failures);
                        backoff_until = Some(std::time::Instant::now() + Duration::from_secs(secs));
                        app.log(
                            "m16",
                            "auto_skill_preset_failed",
                            format!("后台技能预设规划失败，将在 {secs} 秒后重试：{e}"),
                            json!({ "consecutive_failures": consecutive_failures, "backoff_secs": secs }),
                        );
                        continue;
                    }
                    Err(e) => {
                        let secs = watcher_backoff_secs(&mut consecutive_failures);
                        backoff_until = Some(std::time::Instant::now() + Duration::from_secs(secs));
                        app.log(
                            "m16",
                            "auto_skill_preset_failed",
                            format!("后台技能预设监控任务异常，将在 {secs} 秒后重试：{e}"),
                            json!({ "consecutive_failures": consecutive_failures, "backoff_secs": secs }),
                        );
                        continue;
                    }
                };
                let app3 = Arc::clone(&app);
                let apply_res = tokio::task::spawn_blocking(move || {
                    app3.m16_skills_apply(Some(preset), true, true)
                })
                .await;
                match apply_res {
                    Ok(Ok(v))
                        if matches!(
                            v.get("status").and_then(Value::as_str),
                            Some("completed" | "already_active")
                        ) =>
                    {
                        consecutive_failures = 0;
                        backoff_until = None;
                    }
                    Ok(Ok(v)) => {
                        let status = v
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown")
                            .to_owned();
                        let secs = watcher_backoff_secs(&mut consecutive_failures);
                        backoff_until = Some(std::time::Instant::now() + Duration::from_secs(secs));
                        app.log(
                            "m16",
                            "auto_skill_preset_failed",
                            format!("后台自动切换技能预设未完全成功（{status}），将在 {secs} 秒后重试"),
                            json!({ "status": status, "consecutive_failures": consecutive_failures, "backoff_secs": secs }),
                        );
                    }
                    Ok(Err(e)) => {
                        let secs = watcher_backoff_secs(&mut consecutive_failures);
                        backoff_until = Some(std::time::Instant::now() + Duration::from_secs(secs));
                        app.log(
                            "m16",
                            "auto_skill_preset_failed",
                            format!("后台自动切换技能预设失败，将在 {secs} 秒后重试：{e}"),
                            json!({ "consecutive_failures": consecutive_failures, "backoff_secs": secs }),
                        );
                    }
                    Err(e) => {
                        let secs = watcher_backoff_secs(&mut consecutive_failures);
                        backoff_until = Some(std::time::Instant::now() + Duration::from_secs(secs));
                        app.log(
                            "m16",
                            "auto_skill_preset_failed",
                            format!("后台自动切换技能预设任务异常，将在 {secs} 秒后重试：{e}"),
                            json!({ "consecutive_failures": consecutive_failures, "backoff_secs": secs }),
                        );
                    }
                }
            }
        });
    }
}

/// `m16-merchant-pending.json` 在途购买标记（schema = 1）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct M16MerchantPendingRecord {
    /// 结构版本，固定 1。
    pub schema: u32,
    /// 本次唯一标识。
    pub intent_id: String,
    /// 目标商品资源名 `asset`。
    pub base_item_id: String,
    /// 材料货币资源名（`None` 为金币上下文）。
    pub currency_asset: Option<String>,
    /// 规划时报价（同时作为组件单价上限）。
    pub quoted_price: i64,
    /// 购买前货币总量（金币数或背包内材料总数）。
    pub currency_before: i64,
    /// 购买前目标商品在背包的总数量。
    pub item_before: i64,
    /// 购买前背包非空格子数（盲盒产出为随机装备而非模板资源名本身，需按背包占格增量核验）。
    #[serde(default)]
    pub occupied_before: i64,
    /// 盲盒对应的装备类型、部位和购买前该部位格数。
    #[serde(default)]
    pub equipment_before: Option<(i64, i64, i64)>,
    /// 发起时间（Unix 毫秒）。
    pub started_at_ms: u64,
}

/// `m16_merchant_run` 的参数包（避免超参数个数）。
#[derive(Debug, Clone)]
pub struct MerchantBuyRunParams {
    /// 材料货币资源名（`None` 为金币上下文）。
    pub currency_asset: Option<String>,
    /// 保留货币数量。
    pub reserve_amount: i64,
    /// 最多购买件数（1–20）。
    pub max_count: u32,
    /// 单价上限。
    pub max_unit_price: i64,
    /// 可选显式报价覆盖（测试或指定目标）。
    pub explicit_quotes: Option<Vec<MerchantBuyQuote>>,
    /// 风险确认。
    pub confirm_risk: bool,
    /// 可选 settings 乐观锁。
    pub expected_revision: Option<String>,
}

impl M16MerchantPendingRecord {
    fn is_well_formed(&self) -> bool {
        self.schema == M16_PENDING_SCHEMA
            && !self.intent_id.is_empty()
            && self.intent_id.len() <= 64
            && !self.base_item_id.is_empty()
            && self.base_item_id.len() <= 96
            && self.quoted_price > 0
            && self.currency_before >= 0
            && self.item_before >= 0
            && self.occupied_before >= 0
    }
}

impl App {
    fn merchant_pending_path(&self) -> PathBuf {
        self.store()
            .data_dir()
            .runtime_dir()
            .join("m16-merchant-pending.json")
    }

    /// 读取在途购买标记；损坏或结构非法返回 `Conflict` 冻结购买。
    pub fn m16_load_merchant_pending(&self) -> Result<Option<M16MerchantPendingRecord>, AppError> {
        let path = self.merchant_pending_path();
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(AppError::Conflict(format!(
                    "读取 m16-merchant-pending.json 失败，已冻结神秘商人购买：{e}"
                )));
            }
        };
        let rec: M16MerchantPendingRecord = serde_json::from_slice(&bytes).map_err(|e| {
            AppError::Conflict(format!(
                "m16-merchant-pending.json 已损坏，已冻结神秘商人购买：{e}"
            ))
        })?;
        if !rec.is_well_formed() {
            return Err(AppError::Conflict(
                "m16-merchant-pending.json 结构校验失败，已冻结神秘商人购买".to_owned(),
            ));
        }
        Ok(Some(rec))
    }

    fn write_merchant_pending(&self, rec: &M16MerchantPendingRecord) -> Result<(), AppError> {
        let path = self.merchant_pending_path();
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| {
                AppError::Internal(format!("创建 runtime 目录失败，未投递购买：{e}"))
            })?;
        }
        deskrawl_store::write_json_atomic(&path, rec).map_err(|e| {
            AppError::Internal(format!(
                "原子写入 m16-merchant-pending.json 失败，未投递购买：{e}"
            ))
        })
    }

    fn remove_merchant_pending(&self) -> Result<(), AppError> {
        let path = self.merchant_pending_path();
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(AppError::Internal(format!(
                "删除 m16-merchant-pending.json 失败：{e}"
            ))),
        }
    }

    fn merchant_currency_total_with_counts(
        &self,
        currency_asset: Option<&str>,
        counts: &BTreeMap<String, i64>,
    ) -> Result<i64, AppError> {
        match currency_asset {
            None => self
                .backend
                .character_equipment()
                .ok()
                .and_then(|c| c.gold)
                .ok_or_else(|| AppError::Conflict("无法只读确认当前金币余额，拒绝购买".to_owned())),
            Some(asset) => {
                // 材料货币（如 SoulShard）存在 Inventory 材料计数字典中而非装备背包槽位，优先读权威材料表。
                if let Some(n) = self.backend.inventory_material_count(asset)? {
                    return Ok(n.max(0));
                }
                Ok(counts.get(asset).copied().unwrap_or(0))
            }
        }
    }

    fn merchant_currency_total(&self, currency_asset: Option<&str>) -> Result<i64, AppError> {
        let counts = match currency_asset {
            Some(_) => self.inventory_counts_map()?,
            None => BTreeMap::new(),
        };
        self.merchant_currency_total_with_counts(currency_asset, &counts)
    }

    fn parse_merchant_quotes_value(
        &self,
        arr: &[Value],
    ) -> Result<Vec<MerchantBuyQuote>, AppError> {
        let mut out = Vec::new();
        for it in arr {
            let base = it
                .get("base_item_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let slot = it
                .get("slot")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let price = it.get("price").and_then(Value::as_i64).unwrap_or(0);
            if base.is_empty() {
                continue;
            }
            out.push(MerchantBuyQuote {
                base_item_id: base,
                slot,
                price,
            });
        }
        Ok(out)
    }

    fn m16_merchant_shop_rows(&self) -> Result<Vec<Value>, AppError> {
        let mut out = Vec::new();
        let mut offset = 0u32;
        loop {
            let v = self.m16_query(M16QueryKind::MerchantShops, offset, 32)?;
            let total = v.get("total").and_then(Value::as_u64).unwrap_or(0);
            let items = v
                .get("items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let got = items.len();
            if got == 0 {
                break;
            }
            out.extend(items);
            offset = offset.saturating_add(got as u32);
            if got < 32 || u64::from(offset) >= total || offset > 4096 {
                break;
            }
        }
        Ok(out)
    }

    fn live_merchant_quotes(
        &self,
        currency_asset: Option<&str>,
    ) -> Result<Vec<MerchantBuyQuote>, AppError> {
        // 1. 优先从 M16 `MerchantShops` 读取当前场景 NPC 商店商品（离线神秘商人 10 部位盲盒在
        //    `DialogueInteractable.MerchantStock` 中，云端 `SaveSystem.oyh` 离线恒空）。
        //    查询错误必须向上透传，绝不静默吞掉后回退到跨币种来源。
        let rows = self.m16_merchant_shop_rows()?;
        let mut out = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for r in rows {
            let row_cur = r.get("currency_asset").and_then(Value::as_str);
            if row_cur != currency_asset {
                continue;
            }
            let base = r
                .get("base_item_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let price = r.get("price").and_then(Value::as_i64).unwrap_or(0);
            if base.is_empty() || price <= 0 {
                continue;
            }
            // 场景中可能存在多个同商品 NPC 实例，报价列表按 (商品, 单价) 去重。
            if !seen.insert((base.clone(), price)) {
                continue;
            }
            out.push(MerchantBuyQuote {
                base_item_id: base,
                slot: r
                    .get("slot")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                price,
            });
        }
        if !out.is_empty() {
            return Ok(out);
        }

        // 2. 场景无匹配商店时回退到 M14 云端库存只读报价，并核对条目货币字段避免跨币种混淆。
        let (_, v) = self.m14_query_value(deskrawl_exec_proto::M14QueryKind::MerchantState, 0)?;
        let mut raw = Vec::new();
        if let Some(slots) = v.get("slots").and_then(Value::as_array) {
            for slot in slots {
                let slot_label = slot.get("slot").and_then(Value::as_str).unwrap_or("");
                if let Some(items) = slot.get("items").and_then(Value::as_array) {
                    for it in items {
                        if let Some(row_cur) = it.get("currency_asset").and_then(Value::as_str)
                            && Some(row_cur) != currency_asset
                        {
                            continue;
                        }
                        let mut m = it.clone();
                        if let Some(obj) = m.as_object_mut()
                            && obj
                                .get("slot")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .is_empty()
                        {
                            obj.insert("slot".to_owned(), json!(slot_label));
                        }
                        raw.push(m);
                    }
                }
            }
        }
        self.parse_merchant_quotes_value(&raw)
    }

    /// `GET /api/v1/m16/merchant/overview`：只读报价与当前货币上下文。
    pub fn m16_merchant_overview(&self, currency_asset: Option<&str>) -> Result<Value, AppError> {
        let quotes = self.live_merchant_quotes(currency_asset)?;
        let budget = self.merchant_currency_total(currency_asset)?;
        Ok(json!({
            "quotes": quotes,
            "quote_count": quotes.len(),
            "currency_asset": currency_asset,
            "budget": budget,
            "enabled": self.inner().settings.m16.merchant_buy_enabled,
            "pending": self.m16_load_merchant_pending()?,
            "risk_text": M16_RISK_TEXT,
        }))
    }

    /// `POST /api/v1/m16/merchant/run`：单件自动购买（逐步预算、独立备份与外部数量核验，不重发）。
    pub fn m16_merchant_run(&self, p: MerchantBuyRunParams) -> Result<Value, AppError> {
        let MerchantBuyRunParams {
            currency_asset,
            reserve_amount,
            max_count,
            max_unit_price,
            explicit_quotes,
            confirm_risk,
            expected_revision,
        } = p;
        let expected_revision = expected_revision.as_deref();
        if !confirm_risk {
            return Err(AppError::InvalidRequest(format!(
                "执行神秘商人自动购买必须 confirm_risk: true：{M16_RISK_TEXT}"
            )));
        }
        if !self.inner().settings.m16.merchant_buy_enabled {
            return Err(AppError::InvalidRequest(
                "神秘商人自动购买开关（m16.merchant_buy_enabled）未开启".to_owned(),
            ));
        }
        if reserve_amount < 0 {
            return Err(AppError::InvalidRequest(
                "reserve_amount 不能为负".to_owned(),
            ));
        }
        if !(1..=20).contains(&max_count) {
            return Err(AppError::InvalidRequest(
                "max_count 必须在 1–20 之间".to_owned(),
            ));
        }
        if !(1..=10_000_000).contains(&max_unit_price) {
            return Err(AppError::InvalidRequest(
                "max_unit_price 必须在 1–10000000 之间".to_owned(),
            ));
        }
        if let Some(cur) = &currency_asset
            && (cur.trim().is_empty() || cur.len() > 96)
        {
            return Err(AppError::InvalidRequest("currency_asset 非法".to_owned()));
        }
        if let Some(expected) = expected_revision {
            check_revision(self.store(), DocumentKind::Settings, expected)?;
        }
        // 在任何 pending 校验、运行时门禁、报价拉取与备份前先占用操作槽，消除 TOCTOU 竞态。
        let op = self.begin("executor")?;
        let mut guard = M16OpGuard {
            app: self,
            id: op.id.clone(),
            finished: false,
        };
        let result = (|| {
            if self.m16_load_merchant_pending()?.is_some() {
                return Err(AppError::Conflict(
                    "存在未闭环的神秘商人购买标记（m16-merchant-pending.json），拒绝叠加；请先核验/清除残留 pending"
                        .to_owned(),
                ));
            }
            self.m16_runtime_gates().map_err(AppError::InvalidRequest)?;
            // 首次完整备份先于装钩子/开会话（备份失败时 0 会话、0 购买命令、无 pending）。
            let pre_backup = self.m14_backup("m16_merchant_precheck")?;
            let quotes = match explicit_quotes {
                Some(q) => q,
                None => self.live_merchant_quotes(currency_asset.as_deref())?,
            };
            self.run_merchant_inner(
                currency_asset.as_deref(),
                reserve_amount,
                max_count,
                max_unit_price,
                &quotes,
                Some(pre_backup),
            )
        })();
        guard.finished = true;
        match &result {
            Ok(v) => self.finish(&guard.id, Ok(format!("M16 商人购买：{}", v["status"]))),
            Err(e) => self.finish(&guard.id, Err(e.to_string())),
        }
        result
    }

    fn verify_merchant_delta(
        &self,
        rec: &M16MerchantPendingRecord,
        price: i64,
    ) -> (bool, bool, Value) {
        // 同一次只读快照同时统计目标商品计数与占格数，读取失败绝不回退 0（防止误判 not_applied 删 pending）。
        let (counts, occupied_now, matching) =
            match self.inventory_totals(rec.equipment_before.map(|(k, p, _)| (k, p))) {
                Ok(pair) => pair,
                Err(e) => {
                    return (
                        false,
                        false,
                        json!({"snapshot_error": format!("只读快照不可用：{e}")}),
                    );
                }
            };
        let cur_now = match self
            .merchant_currency_total_with_counts(rec.currency_asset.as_deref(), &counts)
        {
            Ok(n) => n,
            Err(e) => {
                return (
                    false,
                    false,
                    json!({"snapshot_error": format!("只读货币不可用：{e}")}),
                );
            }
        };
        // 盲盒模板（如 RandomHelm）不在背包物品中时计数为 0，不属于快照读取失败。
        let item_now = counts.get(&rec.base_item_id).copied().unwrap_or(0);
        let slot_gained = occupied_now - rec.occupied_before;
        let spent = rec.currency_before - cur_now;
        let gained = item_now - rec.item_before;
        let equipment_gained = rec.equipment_before.map(|(_, _, before)| matching - before);
        let delivered = if blind_box_slot(&rec.base_item_id).is_some() {
            slot_gained == 1 && equipment_gained == Some(1)
        } else {
            gained == 1
        };
        let applied = (1..=rec.quoted_price).contains(&price) && spent == price && delivered;
        let not_applied = spent <= 0 && gained <= 0 && slot_gained <= 0;
        (
            applied,
            not_applied,
            json!({
                "applied": applied,
                "currency_asset": rec.currency_asset,
                "currency_before": rec.currency_before,
                "currency_after": cur_now,
                "currency_spent": spent, "expected_price": price, "equipment_gained": equipment_gained,
                "item_before": rec.item_before,
                "item_after": item_now,
                "item_gained": gained,
                "occupied_before": rec.occupied_before,
                "occupied_after": occupied_now,
                "occupied_gained": slot_gained,
            }),
        )
    }

    fn run_merchant_inner(
        &self,
        currency_asset: Option<&str>,
        reserve_amount: i64,
        max_count: u32,
        max_unit_price: i64,
        quotes: &[MerchantBuyQuote],
        mut pre_backup: Option<Value>,
    ) -> Result<Value, AppError> {
        let mut steps = Vec::new();
        let mut overall = "completed".to_owned();
        for round in 0..max_count {
            self.m16_runtime_gates().map_err(AppError::InvalidRequest)?;
            if self.m16_load_merchant_pending()?.is_some() {
                overall = "pending_unresolved".to_owned();
                break;
            }
            let counts = self.inventory_counts_map()?;
            let budget = self.merchant_currency_total_with_counts(currency_asset, &counts)?;
            let remaining_cap = max_count - round;
            let plan: Vec<MerchantBuyStep> = plan_merchant_buy_steps(
                quotes,
                budget,
                reserve_amount,
                remaining_cap,
                max_unit_price,
            );
            let Some(step) = plan.into_iter().next() else {
                overall = "completed_budget_or_list_exhausted".to_owned();
                break;
            };
            let target = if let Some(slot) = blind_box_slot(&step.base_item_id) {
                use deskrawl_core::EnumKind;
                let enums = self.backend.enum_catalog()?;
                let (Some(kind), Some(part)) = (
                    enums.value_of(EnumKind::ItemType, "Equipment"),
                    enums.value_of(EnumKind::EquipSlot, slot),
                ) else {
                    return Err(AppError::Internal(format!(
                        "无法确认盲盒装备部位 {slot}，已停止购买"
                    )));
                };
                Some((kind, part))
            } else {
                None
            };
            let (counts, occupied_before, matching) = self.inventory_totals(target)?;
            let budget = self.merchant_currency_total_with_counts(currency_asset, &counts)?;
            if budget.saturating_sub(reserve_amount) < step.quoted_price {
                overall = "completed_budget_or_list_exhausted".to_owned();
                break;
            }
            let item_before = counts.get(&step.base_item_id).copied().unwrap_or(0);
            let backup = match pre_backup.take() {
                Some(b) => b,
                None => self.m14_backup("m16_merchant_buy")?,
            };
            let rec = M16MerchantPendingRecord {
                schema: M16_PENDING_SCHEMA,
                intent_id: format!("m16m-{}-{}", now_ms(), round),
                base_item_id: step.base_item_id.clone(),
                currency_asset: currency_asset.map(str::to_owned),
                quoted_price: step.quoted_price,
                currency_before: budget,
                item_before,
                occupied_before,
                equipment_before: target.map(|(k, p)| (k, p, matching)),
                started_at_ms: now_ms(),
            };
            self.write_merchant_pending(&rec)?;

            let send = self.m16_with_session(|session, adapter_id| {
                let now = self.executor.monotonic_ms();
                Ok(send_cmd(
                    session,
                    adapter_id,
                    now,
                    ExecCommand::M16MerchantBuy {
                        base_item_id: rec.base_item_id.clone(),
                        currency_asset: rec.currency_asset.clone(),
                        max_unit_price: i32::try_from(rec.quoted_price).unwrap_or(i32::MAX),
                    },
                ))
            });

            match send {
                Ok(Ok(SendOutcome::Responded(ref r))) if r.outcome == ProtoOutcome::Ok => {
                    let mut verified = false;
                    let mut last_detail = Value::Null;
                    for _ in 0..8 {
                        let (applied, _, detail) =
                            self.verify_merchant_delta(&rec, i64::from(r.returned_a));
                        last_detail = detail;
                        if applied {
                            verified = true;
                            break;
                        }
                        thread::sleep(Duration::from_millis(150));
                    }
                    if verified {
                        self.remove_merchant_pending()?;
                        steps.push(json!({
                            "round": round + 1,
                            "base_item_id": step.base_item_id,
                            "unit_price": r.returned_a,
                            "status": "ok",
                            "intent_id": rec.intent_id,
                            "verification": last_detail,
                            "backup": backup,
                        }));
                    } else {
                        steps.push(json!({
                            "round": round + 1,
                            "base_item_id": step.base_item_id,
                            "status": "pending_kept",
                            "intent_id": rec.intent_id,
                            "verification": last_detail,
                            "backup": backup,
                        }));
                        overall = "pending_unresolved".to_owned();
                        break;
                    }
                }
                other => {
                    // 已领取的命令可能延迟生效，快照无变化不能证明未执行。
                    let rejected = match &other {
                        Ok(Ok(SendOutcome::NotClaimed)) => true,
                        Ok(Ok(SendOutcome::Responded(r))) => matches!(
                            r.outcome,
                            ProtoOutcome::NotStarted | ProtoOutcome::Refused(_)
                        ),
                        _ => false,
                    };
                    let send_label = match &other {
                        Ok(Ok(SendOutcome::Responded(r))) => outcome_tag(r.outcome),
                        Ok(Ok(SendOutcome::TimedOut)) => "timed_out".to_owned(),
                        Ok(Ok(SendOutcome::NotClaimed)) => "not_claimed".to_owned(),
                        Ok(Err(e)) => format!("transport_error:{e}"),
                        Err(e) => format!("session_error:{e}"),
                    };
                    let mut outcome_state = 0; // 1 applied, 2 not_applied
                    let mut last_detail = Value::Null;
                    for _ in 0..4 {
                        let (applied, not_applied, detail) =
                            self.verify_merchant_delta(&rec, rec.quoted_price);
                        last_detail = detail;
                        if applied {
                            outcome_state = 1;
                            break;
                        }
                        if rejected && not_applied {
                            outcome_state = 2;
                            break;
                        }
                        thread::sleep(Duration::from_millis(150));
                    }
                    if outcome_state == 1 || outcome_state == 2 {
                        self.remove_merchant_pending()?;
                        steps.push(json!({
                            "round": round + 1,
                            "base_item_id": step.base_item_id,
                            "status": if outcome_state == 1 { "applied_after_nonok" } else { "not_executed" },
                            "send_outcome": send_label,
                            "intent_id": rec.intent_id,
                            "verification": last_detail,
                            "backup": backup,
                        }));
                        overall = if outcome_state == 1 {
                            "stopped_applied_after_nonok".to_owned()
                        } else {
                            "stopped_refused_or_rejected".to_owned()
                        };
                    } else {
                        steps.push(json!({
                            "round": round + 1,
                            "base_item_id": step.base_item_id,
                            "status": "uncertain_pending_kept",
                            "send_outcome": send_label,
                            "intent_id": rec.intent_id,
                            "verification": last_detail,
                            "backup": backup,
                        }));
                        overall = "pending_unresolved".to_owned();
                    }
                    break;
                }
            }
            if round + 1 < max_count {
                thread::sleep(Duration::from_millis(100));
            }
        }
        Ok(json!({
            "status": overall,
            "steps": steps,
            "pending_after": self.m16_load_merchant_pending()?,
        }))
    }

    /// `POST /api/v1/m16/merchant/pending/clear`：人工核对后清除残留购买 pending。
    pub fn m16_clear_merchant_pending(
        &self,
        confirm_risk: bool,
        intent_id: &str,
    ) -> Result<Value, AppError> {
        if !confirm_risk {
            return Err(AppError::InvalidRequest(
                "人工清除 pending 必须 confirm_risk: true".to_owned(),
            ));
        }
        let rec = self.m16_load_merchant_pending()?.ok_or_else(|| {
            AppError::NotFound("当前没有残留的 m16-merchant-pending.json".to_owned())
        })?;
        if rec.intent_id != intent_id {
            return Err(AppError::Conflict(
                "intent_id 与当前 pending 记录不一致".to_owned(),
            ));
        }
        let (_, _, detail) = self.verify_merchant_delta(&rec, rec.quoted_price);
        self.remove_merchant_pending()?;
        self.log(
            "m16",
            "merchant_pending_cleared",
            "人工确认后清除 M16 神秘商人购买 pending".to_owned(),
            json!({ "intent_id": intent_id, "verification_at_clear": detail }),
        );
        Ok(json!({ "cleared": true, "intent_id": intent_id, "verification_at_clear": detail }))
    }
}
