//! M13 原生单步动作的宿主后端（`docs/m13-spec.md` 8.1、7.3、D-016、D-020、D-022）。
//!
//! 长驻会话缓存于 `App.native_session`（受 `begin("executor")` 操作槽串行化）：首次开启会话时
//! `Probe` + `ArmManaged` 各一次，后续投递直接复用；发送超时/IO 错误或 PID/适配包变化时关闭旧会话、
//! 重新开启并重新 `ArmManaged`。旧批量执行前也会调用 `close_cached_native_session` 释放钩子，避免双会话冲突。
//! 所有钩子/共享内存操作都在同步阻塞线程中执行，不跨 `.await` 持有会话或锁。

use std::time::Duration;

use crate::backend::assembly_fingerprint;
use crate::error::AppError;
use crate::executor::SendOutcome;
use crate::executor::{
    CLAIM_TIMEOUT, DONE_TIMEOUT, ExecBackupInfo, NativeReceipt, native_action_command,
    refusal_kind_tag, refused_reason_text,
};
use deskrawl_exec_proto::{
    Command as ExecCommand, FailureReason, ManagedArmPayload, Outcome as ProtoOutcome,
    Request as ExecRequest, adapter_digest,
};
use deskrawl_managed::{
    BulkMode, BulkOutcome, EquippedSummary, EquippedSummarySlot, GameEnumTables, ManagedError,
    NativeAction, NativeRequest, NativeResult, inventory_signature,
};
use serde_json::json;

use super::{App, GameState, lock};

fn now() -> deskrawl_managed::Now {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    deskrawl_managed::Now {
        ms,
        text: deskrawl_adapt::time::now_rfc3339(),
    }
}

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const MAPS_TTL_MS: u64 = 5_000;

/// 缓存的长驻原生会话。
#[derive(Default)]
pub(super) struct NativeSessionCache {
    pub(super) session: Option<Box<dyn crate::executor::ExecSession>>,
    pub(super) managed_armed: bool,
    pub(super) m14_armed: bool,
    pub(super) m16_armed: bool,
    pub(super) key: Option<(u32, String, u64, i64)>,
}

/// `managed`/`observe` 用的枚举常量表与地图 TTL 缓存（与 `native_session` 分开加锁，避免 `observe` 被慢投递阻塞）。
#[derive(Default)]
pub(super) struct NativeMetaCache {
    pub(super) tables_session: Option<u64>,
    pub(super) game_enums: GameEnumTables,
    pub(super) character_modes: Vec<(String, i64)>,
    pub(super) maps_cache: Option<(u64, Vec<deskrawl_managed::MapCandidateLite>)>,
}

/// `managed_observe` 需要的 M13 只读扩展项。
pub(super) struct NativeObsExtras {
    pub(super) maps: Vec<deskrawl_managed::MapCandidateLite>,
    pub(super) world_difficulties: Vec<(String, i64)>,
    pub(super) equip_slot_ids: Vec<(String, i64)>,
    pub(super) hero_classes: Vec<(String, i64)>,
    pub(super) character_modes: Vec<(String, i64)>,
}

pub(super) struct NativeReady {
    pub(super) pid: u32,
    pub(super) adapter_id: String,
    pub(super) dll_path: std::path::PathBuf,
    pub(super) assembly_size: u64,
    pub(super) assembly_mtime: i64,
    pub(super) actions: deskrawl_exec_proto::ActionsFile,
}

fn enum_table_of(model: &deskrawl_game::GameModel, type_name: &str) -> Vec<(String, i64)> {
    let Some(idx) = model
        .metadata()
        .find_types("", type_name)
        .ok()
        .and_then(|v| v.into_iter().next())
    else {
        return Vec::new();
    };
    model
        .enum_constants(idx)
        .unwrap_or_default()
        .into_iter()
        .map(|c| (c.name, c.value))
        .collect()
}

impl App {
    /// 关闭缓存的长驻原生会话并尽力卸载钩子（在旧批量/搬运开新会话前或托管停止/暂停时调用）。
    pub(super) fn close_cached_native_session(&self) {
        let old = {
            let mut cache = lock(&self.native_session);
            cache.managed_armed = false;
            cache.m14_armed = false;
            cache.m16_armed = false;
            cache.key = None;
            cache.session.take()
        };
        if let Some(s) = old {
            let _ = s.close();
        }
    }

    pub(super) fn check_native_ready(&self) -> Result<NativeReady, String> {
        let pid = {
            let inner = self.inner();
            match &inner.game {
                GameState::Connected { pid, .. } => *pid,
                _ => return Err("尚未连接游戏".to_owned()),
            }
        };
        let executable = self
            .executable
            .as_deref()
            .ok_or_else(|| "无法确定程序路径，不能校验执行器组件".to_owned())?;
        let (dll_path, _digest) = self
            .executor
            .verify_dll(executable)
            .map_err(|e| e.to_string())?;
        let (adapter_id, actions) = self.resolve_executor_actions_for_native()?;
        let game_dir = self
            .backend
            .game_dir()
            .ok_or_else(|| "找不到游戏安装目录".to_owned())?;
        let (assembly_size, assembly_mtime) = assembly_fingerprint(&game_dir)?;
        self.executor
            .window_available(pid)
            .map_err(|e| e.to_string())?;
        Ok(NativeReady {
            pid,
            adapter_id,
            dll_path,
            assembly_size,
            assembly_mtime,
            actions,
        })
    }

    /// 读取一次已穿戴装备摘要（`ManagedBackend::equipment_summary` 与 `Observation` 填充共用）。
    pub(super) fn managed_equipment_summary(
        &self,
    ) -> Result<Option<EquippedSummary>, ManagedError> {
        let ce = self
            .backend
            .character_equipment()
            .map_err(|e| ManagedError::Read(format!("读取角色装备失败：{e}")))?;
        let slots = ce
            .slots
            .into_iter()
            .map(|e| {
                let affixes = e
                    .instance
                    .instance()
                    .map(|i| i.affixes.clone())
                    .unwrap_or_default();
                EquippedSummarySlot {
                    slot_value: e.slot_value,
                    slot_name: e.slot,
                    uid: e.uid,
                    affixes,
                }
            })
            .collect();
        Ok(Some(EquippedSummary {
            slots,
            hero_class: ce.hero_class,
        }))
    }

    /// `Observation` 的 M13 扩展字段（地图 5 秒 TTL 缓存、枚举表每会话缓存一次）。
    pub(super) fn native_obs_extras(&self) -> NativeObsExtras {
        let session_id = self.connected_session();
        let now_ms = now().ms;

        // 1. 枚举常量表：按会话缓存一次（模型读取失败记空表并缓存尝试，不在每 tick 反复读盘）。
        let cached_tables = {
            let cache = lock(&self.native_meta);
            if cache.tables_session.is_some() && cache.tables_session == session_id {
                Some((cache.game_enums.clone(), cache.character_modes.clone()))
            } else {
                None
            }
        };
        let (game_enums, character_modes) = match cached_tables {
            Some(t) => t,
            None => {
                let mut ge = GameEnumTables::default();
                let mut cm = Vec::new();
                if let Some(dir) = self.backend.game_dir()
                    && let Ok(install) = deskrawl_game::GameInstall::from_dir(&dir)
                    && let Ok(model) = deskrawl_game::GameModel::load(&install)
                {
                    ge.world_difficulty = enum_table_of(&model, "WorldDifficulty");
                    ge.world_difficulty.sort_by_key(|(_, v)| *v);
                    ge.equip_slot_id = enum_table_of(&model, "EquipSlotId");
                    ge.hero_class = enum_table_of(&model, "HeroClass");
                    cm = enum_table_of(&model, "CharacterMode");
                }
                let mut cache = lock(&self.native_meta);
                cache.tables_session = session_id;
                cache.game_enums = ge.clone();
                cache.character_modes = cm.clone();
                (ge, cm)
            }
        };

        // 2. 地图候选：5 秒 TTL。
        let cached_maps = {
            let cache = lock(&self.native_meta);
            cache
                .maps_cache
                .as_ref()
                .and_then(|(t, m)| (now_ms.saturating_sub(*t) < MAPS_TTL_MS).then(|| m.clone()))
        };
        let maps = match cached_maps {
            Some(m) => m,
            None => match self.backend.map_candidates() {
                Ok(m) => {
                    let mut cache = lock(&self.native_meta);
                    cache.maps_cache = Some((now_ms, m.clone()));
                    m
                }
                Err(_) => lock(&self.native_meta)
                    .maps_cache
                    .as_ref()
                    .map(|(_, m)| m.clone())
                    .unwrap_or_default(),
            },
        };

        NativeObsExtras {
            maps,
            world_difficulties: game_enums.world_difficulty,
            equip_slot_ids: game_enums.equip_slot_id,
            hero_classes: game_enums.hero_class,
            character_modes,
        }
    }

    /// `validate_with_catalog` 用的当前枚举常量表（未加载模型时返回空表，由组件运行时再核）。
    pub(super) fn native_game_enum_tables(&self) -> GameEnumTables {
        lock(&self.native_meta).game_enums.clone()
    }

    /// 执行一次 M13 原生单步动作（`ManagedBackend::perform_native` 入口）。
    ///
    /// 流程：五级安全门（不写回执、不装钩子）→ 就绪检查 → D-016 完整存档备份 → 复用会话
    /// （必要时 `Probe`+`ArmManaged`）→ 发送业务命令 → 只读回算摘要 → 写 `NativeReceipt`。
    pub fn execute_native(&self, request: &NativeRequest) -> Result<NativeResult, ManagedError> {
        let allow_online = self.inner().settings.writes.allow_online;
        let drag_confirmed = self
            .drag_confirmed
            .load(std::sync::atomic::Ordering::SeqCst);
        let auto_execute = lock(&self.managed).machine().settings.auto_execute;

        // ---- 0. 纯只读门禁（未通过总安全门不写 Apply 回执、不备份、不装钩子） ----
        let safety_refusal = if !auto_execute {
            Some("设置中未打开自动执行（auto_execute），拒绝原生写入".to_owned())
        } else if !drag_confirmed {
            Some("本次会话尚未确认“没有在拖拽物品”，拒绝原生写入".to_owned())
        } else if self.executor.mouse_left_down() {
            Some("检测到鼠标左键正在按下（可能在拖拽物品），拒绝原生写入".to_owned())
        } else {
            None
        };
        if let Some(reason) = safety_refusal {
            self.log(
                "executor",
                "native_gate_refused",
                format!("{}：{reason}", request.action.label()),
                json!({ "action": request.action.kind_tag() }),
            );
            return Ok(NativeResult {
                outcome: BulkOutcome::Refused,
                detail: Some(reason),
                refusal_kind: Some("safety_gate".to_owned()),
                ..NativeResult::default()
            });
        }

        // ---- 0.5 会话内操作槽互斥（与旧批量 perform 串行化） ----
        let op = self.begin("executor").map_err(|err| match err {
            AppError::Busy => ManagedError::Busy,
            other => ManagedError::Read(other.to_string()),
        })?;
        struct OpGuard<'a> {
            app: &'a App,
            id: String,
            finished: bool,
        }
        impl Drop for OpGuard<'_> {
            fn drop(&mut self) {
                if !self.finished {
                    self.app
                        .finish(&self.id, Err("托管原生动作异常中断".to_owned()));
                }
            }
        }
        let mut guard = OpGuard {
            app: self,
            id: op.id.clone(),
            finished: false,
        };
        let result = self.run_native_guarded(request, allow_online);
        guard.finished = true;
        let summary = result.detail.clone().unwrap_or_else(|| {
            format!("{}完成：{}", request.action.label(), result.outcome.name())
        });
        self.finish(&guard.id, Ok(summary));
        Ok(result)
    }

    fn run_native_guarded(&self, request: &NativeRequest, allow_online: bool) -> NativeResult {
        let started_at = now().text;
        let receipt_id = match self.store.new_receipt_id() {
            Ok(id) => id,
            Err(e) => {
                return NativeResult {
                    outcome: BulkOutcome::Failed,
                    detail: Some(format!("分配回执 ID 失败：{e}")),
                    ..NativeResult::default()
                };
            }
        };
        let round_id = {
            let m = lock(&self.managed).machine().state.clone();
            m.round.map(|r| r.id)
        };
        let mut receipt = NativeReceipt {
            schema: 1,
            id: receipt_id.clone(),
            kind: "executor_native",
            source: "executor",
            action: request.action.kind_tag().to_owned(),
            summary: request.action.label().to_owned(),
            round_id,
            mode: BulkMode::Apply,
            backup: None,
            before_signature: None,
            after_signature: None,
            returned: None,
            outcome: BulkOutcome::Refused,
            exception: None,
            detail: None,
            check_game: false,
            started_at: started_at.clone(),
            finished_at: started_at.clone(),
            allow_online,
        };

        let (mut result, persist_receipt) =
            self.run_native_body(request, allow_online, &mut receipt);
        result.before_signature = receipt.before_signature.clone();
        result.after_signature = receipt.after_signature.clone();
        receipt.outcome = result.outcome;
        receipt.returned = result.returned;
        receipt.exception = result.exception.clone();
        receipt.detail = result.detail.clone();
        receipt.finished_at = now().text;
        receipt.check_game = result.outcome == BulkOutcome::Unknown || result.partial_equip;
        if persist_receipt {
            if let Err(error) = self.store.write_receipt(&receipt.id, &receipt.to_value()) {
                self.log(
                    "executor",
                    "receipt_failed",
                    format!("原生回执 {} 保存失败：{error}", receipt.id),
                    json!({ "receipt": receipt.id }),
                );
            }
            result.receipt = receipt_id;
        }
        result
    }

    fn run_native_body(
        &self,
        request: &NativeRequest,
        allow_online: bool,
        receipt: &mut NativeReceipt,
    ) -> (NativeResult, bool) {
        let ready = match self.check_native_ready() {
            Ok(r) => r,
            Err(reason) => {
                return (
                    NativeResult {
                        outcome: BulkOutcome::Refused,
                        detail: Some(reason.clone()),
                        ..NativeResult::default()
                    },
                    true,
                );
            }
        };
        receipt.summary = request.action.label().to_owned();

        let save = match self.backend.save_state() {
            Ok(s) => s,
            Err(e) => {
                return (
                    NativeResult {
                        outcome: BulkOutcome::Refused,
                        detail: Some(format!("无法读取存档状态：{e}")),
                        ..NativeResult::default()
                    },
                    true,
                );
            }
        };
        if save.online && !allow_online {
            return (
                NativeResult {
                    outcome: BulkOutcome::Refused,
                    detail: Some("当前是在线角色：未开启允许对在线角色写入".to_owned()),
                    refusal_kind: Some("safety_gate".to_owned()),
                    ..NativeResult::default()
                },
                false,
            );
        }
        if save.saving {
            return (
                NativeResult {
                    outcome: BulkOutcome::Refused,
                    detail: Some("存档系统正在保存".to_owned()),
                    refusal_kind: Some("save_busy".to_owned()),
                    ..NativeResult::default()
                },
                true,
            );
        }

        // 非重连动作要求游玩中；重连允许在主菜单。
        if !matches!(request.action, NativeAction::ReconnectSlot { .. }) {
            let st = self.backend.game_state();
            if let Ok(gs) = &st
                && gs.game_state.as_deref() != Some("Playing")
            {
                return (
                    NativeResult {
                        outcome: BulkOutcome::Refused,
                        detail: Some("游戏当前不在游玩状态，拒绝原生动作".to_owned()),
                        refusal_kind: Some("wrong_game_state_or_area".to_owned()),
                        ..NativeResult::default()
                    },
                    true,
                );
            }
        }

        // 背包摘要只读与期望核对。
        let before_sig = self.backend.snapshot().ok().and_then(|s| {
            s.containers
                .iter()
                .find(|c| c.kind == deskrawl_core::ContainerKind::Inventory && c.available)
                .map(inventory_signature)
        });
        receipt.before_signature = before_sig.clone();

        // 投递前宿主只读复核（规范 8.1 第 3 条，均在备份与装钩子之前完成）。
        if let Some(exp) = request.expected_signature.filter(|v| *v != 0)
            && matches!(
                request.action,
                NativeAction::EquipItem { .. } | NativeAction::OpenNextChest { .. }
            )
        {
            let host_sig = before_sig
                .as_deref()
                .and_then(|s| u64::from_str_radix(s, 16).ok());
            if host_sig != Some(exp) {
                return (
                    NativeResult {
                        outcome: BulkOutcome::Refused,
                        detail: Some(
                            "背包摘要与期望不一致（投递前物品已变动），拒绝换装/开箱".to_owned(),
                        ),
                        refusal_kind: Some("inventory_changed".to_owned()),
                        ..NativeResult::default()
                    },
                    false,
                );
            }
        }
        if matches!(request.action, NativeAction::EnterMap { .. })
            && let Ok(gs) = self.backend.game_state()
            && (gs.portal_casting == Some(true) || gs.scene_switch_busy == Some(true))
        {
            return (
                NativeResult {
                    outcome: BulkOutcome::Refused,
                    detail: Some("当前处于传送读条或场景切换忙状态，暂缓入图".to_owned()),
                    refusal_kind: Some("scene_busy".to_owned()),
                    ..NativeResult::default()
                },
                false,
            );
        }

        // D-016：每次 Apply 真实写入前完整备份存档目录（在 open_session/装钩子之前）。
        let backup = self.backend.save_directories().and_then(|dirs| {
            let context = json!({
                "kind": "m13_native",
                "action": request.action.kind_tag(),
                "request_id": request.request_id,
            });
            self.store
                .backup_game_saves(&dirs, &context)
                .map_err(AppError::from)
        });
        match backup {
            Ok(b) => {
                receipt.backup = Some(ExecBackupInfo {
                    id: b.id,
                    path: b.path.display().to_string(),
                    files: b.files,
                    bytes: b.bytes,
                });
            }
            Err(e) => {
                return (
                    NativeResult {
                        outcome: BulkOutcome::Refused,
                        detail: Some(format!("游戏存档备份失败，已取消执行：{e}")),
                        refusal_kind: Some("safety_gate".to_owned()),
                        ..NativeResult::default()
                    },
                    true,
                );
            }
        }

        // ---- 会话复用与投递（native_session 锁覆盖 send 全程；begin("executor") 已串行化执行器操作） ----
        let digest = adapter_digest(&ready.adapter_id);
        let mut cache = lock(&self.native_session);
        let key = (
            ready.pid,
            ready.adapter_id.clone(),
            ready.assembly_size,
            ready.assembly_mtime,
        );
        let need_new_session = cache.session.is_none() || cache.key.as_ref() != Some(&key);

        if need_new_session {
            if let Some(old) = cache.session.take() {
                let _ = old.close();
            }
            cache.managed_armed = false;
            cache.m14_armed = false;
            cache.m16_armed = false;
            cache.key = None;
        }

        if cache.session.is_none() {
            let mut new_sess = match self.executor.open_session(ready.pid, &ready.dll_path) {
                Ok(s) => s,
                Err(e) => {
                    return (
                        NativeResult {
                            outcome: BulkOutcome::NotStarted,
                            detail: Some(format!("无法启动执行器会话：{e}")),
                            ..NativeResult::default()
                        },
                        true,
                    );
                }
            };
            // Probe 确认组件响应。
            let probe = ExecRequest {
                command: ExecCommand::Probe,
                adapter_digest: digest,
                expected_signature: 0,
                deadline_ms: self
                    .executor
                    .monotonic_ms()
                    .saturating_add(PROBE_TIMEOUT.as_millis() as u64),
            };
            let probe_ok = matches!(
                new_sess.send(&probe, CLAIM_TIMEOUT, PROBE_TIMEOUT),
                Ok(SendOutcome::Responded(ref r)) if r.outcome == ProtoOutcome::Ok
            );
            if !probe_ok {
                let _ = new_sess.close();
                return (
                    NativeResult {
                        outcome: BulkOutcome::NotStarted,
                        detail: Some("执行器 Probe 未通过，未发送原生动作".to_owned()),
                        ..NativeResult::default()
                    },
                    true,
                );
            }

            // ArmManaged 装载托管白名单。
            let managed_section = match ready.actions.managed.clone() {
                Some(m) => m,
                None => {
                    let _ = new_sess.close();
                    return (
                        NativeResult {
                            outcome: BulkOutcome::Refused,
                            detail: Some("当前 actions.json 未包含 M13 原生动作识别结果（managed），请在本机模式重新识别生成".to_owned()),
                            ..NativeResult::default()
                        },
                        true,
                    );
                }
            };
            let payload = ManagedArmPayload {
                adapter_id: ready.adapter_id.clone(),
                assembly_size: ready.assembly_size,
                assembly_mtime_unix: ready.assembly_mtime,
                managed: managed_section,
            };
            if let Err(e) = payload.validate() {
                let _ = new_sess.close();
                return (
                    NativeResult {
                        outcome: BulkOutcome::Refused,
                        detail: Some(format!("托管白名单离线校验失败：{e}")),
                        ..NativeResult::default()
                    },
                    true,
                );
            }
            let arm_req = ExecRequest {
                command: ExecCommand::ArmManaged(payload),
                adapter_digest: digest,
                expected_signature: 0,
                deadline_ms: self
                    .executor
                    .monotonic_ms()
                    .saturating_add(DONE_TIMEOUT.as_millis() as u64),
            };
            match new_sess.send(&arm_req, CLAIM_TIMEOUT, DONE_TIMEOUT) {
                Ok(SendOutcome::Responded(resp))
                    if resp.outcome == ProtoOutcome::Ok && resp.managed_armed =>
                {
                    cache.session = Some(new_sess);
                    cache.managed_armed = true;
                    cache.key = Some(key);
                }
                Ok(SendOutcome::Responded(resp)) => {
                    let _ = new_sess.close();
                    return (
                        NativeResult {
                            outcome: BulkOutcome::Refused,
                            detail: Some(format!(
                                "ArmManaged 被组件拒绝（outcome {:?}），未执行动作",
                                resp.outcome
                            )),
                            exception: resp.exception,
                            ..NativeResult::default()
                        },
                        true,
                    );
                }
                _ => {
                    let _ = new_sess.close();
                    return (
                        NativeResult {
                            outcome: BulkOutcome::NotStarted,
                            detail: Some("ArmManaged 未收到成功响应，未执行动作".to_owned()),
                            ..NativeResult::default()
                        },
                        true,
                    );
                }
            }
        }

        if cache.session.is_some() && !cache.managed_armed {
            // 会话可能由 M14 打开（尚未装载 M13 白名单）：补发 ArmManaged，不动 M14 独立槽。
            let arm_result = ready.actions.managed.clone().and_then(|managed| {
                let payload = ManagedArmPayload {
                    adapter_id: ready.adapter_id.clone(),
                    assembly_size: ready.assembly_size,
                    assembly_mtime_unix: ready.assembly_mtime,
                    managed,
                };
                payload.validate().ok()?;
                let arm_req = ExecRequest {
                    command: ExecCommand::ArmManaged(payload),
                    adapter_digest: digest,
                    expected_signature: 0,
                    deadline_ms: self
                        .executor
                        .monotonic_ms()
                        .saturating_add(DONE_TIMEOUT.as_millis() as u64),
                };
                let session = cache.session.as_mut()?;
                match session.send(&arm_req, CLAIM_TIMEOUT, DONE_TIMEOUT) {
                    Ok(SendOutcome::Responded(ref r))
                        if r.outcome == ProtoOutcome::Ok && r.managed_armed =>
                    {
                        Some(())
                    }
                    _ => None,
                }
            });
            if arm_result.is_some() {
                cache.managed_armed = true;
            } else {
                return (
                    NativeResult {
                        outcome: BulkOutcome::Refused,
                        detail: Some("长驻会话补发 ArmManaged 失败，未执行原生动作".to_owned()),
                        ..NativeResult::default()
                    },
                    true,
                );
            }
        }

        let Some(session) = cache.session.as_mut() else {
            return (
                NativeResult {
                    outcome: BulkOutcome::NotStarted,
                    detail: Some("执行器会话未就绪".to_owned()),
                    ..NativeResult::default()
                },
                true,
            );
        };

        let proto_cmd = native_action_command(&request.action);
        // D-024：组件侧 inventory_digest() 返回 None，非零 expected_signature 会被 SignatureMismatch 拒绝；
        // 因此协议层恒写 0，背包一致性由宿主在投递前只读核对（见上方 expected_signature 复核）。
        let cmd_req = ExecRequest {
            command: proto_cmd,
            adapter_digest: digest,
            expected_signature: 0,
            deadline_ms: self
                .executor
                .monotonic_ms()
                .saturating_add(DONE_TIMEOUT.as_millis() as u64),
        };

        let outcome_and_res = match session.send(&cmd_req, CLAIM_TIMEOUT, DONE_TIMEOUT) {
            Ok(SendOutcome::Responded(resp)) => {
                let partial = matches!(
                    resp.outcome,
                    ProtoOutcome::Failed(FailureReason::PartialEquip)
                ) || (matches!(request.action, NativeAction::EquipItem { .. })
                    && resp.outcome != ProtoOutcome::Ok
                    && (3..=5).contains(&resp.returned_b));
                match resp.outcome {
                    ProtoOutcome::Ok => (
                        NativeResult {
                            outcome: BulkOutcome::Ok,
                            returned: Some((resp.returned_a, resp.returned_b)),
                            exception: resp.exception,
                            partial_equip: false,
                            ..NativeResult::default()
                        },
                        true,
                    ),
                    ProtoOutcome::NoOp => (
                        NativeResult {
                            outcome: BulkOutcome::NoOp,
                            returned: Some((resp.returned_a, resp.returned_b)),
                            detail: Some("无符合执行条件的项目（NoOp）".to_owned()),
                            exception: resp.exception,
                            ..NativeResult::default()
                        },
                        true,
                    ),
                    ProtoOutcome::NotStarted => (
                        NativeResult {
                            outcome: BulkOutcome::NotStarted,
                            detail: Some("组件未开始执行".to_owned()),
                            ..NativeResult::default()
                        },
                        true,
                    ),
                    ProtoOutcome::Refused(r) => (
                        NativeResult {
                            outcome: BulkOutcome::Refused,
                            detail: Some(refused_reason_text(r).to_owned()),
                            refusal_kind: Some(refusal_kind_tag(r).to_owned()),
                            exception: resp.exception,
                            ..NativeResult::default()
                        },
                        true,
                    ),
                    ProtoOutcome::Failed(f) => (
                        NativeResult {
                            outcome: BulkOutcome::Failed,
                            partial_equip: partial || f == FailureReason::PartialEquip,
                            detail: Some(format!("原生方法失败：{}", failure_reason_text(f))),
                            exception: resp.exception,
                            returned: Some((resp.returned_a, resp.returned_b)),
                            ..NativeResult::default()
                        },
                        true,
                    ),
                    ProtoOutcome::Unknown => (
                        NativeResult {
                            outcome: BulkOutcome::Unknown,
                            detail: Some("组件返回结果未知，请在游戏中检查".to_owned()),
                            ..NativeResult::default()
                        },
                        true,
                    ),
                }
            }
            Ok(SendOutcome::NotClaimed) => (
                NativeResult {
                    outcome: BulkOutcome::NotStarted,
                    detail: Some("原生命令在领取超时内未被领取（已撤销，未执行）".to_owned()),
                    ..NativeResult::default()
                },
                true,
            ),
            Ok(SendOutcome::TimedOut) => {
                // 超时序号/状态不再可信：关闭并丢弃缓存会话，下次重新 ArmManaged。
                if let Some(s) = cache.session.take() {
                    let _ = s.close();
                }
                cache.managed_armed = false;
                cache.m14_armed = false;
                cache.m16_armed = false;
                cache.key = None;
                (
                    NativeResult {
                        outcome: BulkOutcome::Unknown,
                        detail: Some(
                            "原生命令已被领取但未在完成超时内返回：结果未知，请在游戏中检查"
                                .to_owned(),
                        ),
                        ..NativeResult::default()
                    },
                    true,
                )
            }
            Err(e) => {
                if let Some(s) = cache.session.take() {
                    let _ = s.close();
                }
                cache.managed_armed = false;
                cache.m14_armed = false;
                cache.m16_armed = false;
                cache.key = None;
                (
                    NativeResult {
                        outcome: BulkOutcome::Unknown,
                        detail: Some(format!("原生投递通信错误（{e}）：结果未知，请检查游戏")),
                        ..NativeResult::default()
                    },
                    true,
                )
            }
        };

        // 释放 native_session 锁后回算 after_signature。
        drop(cache);
        if let Ok(snap_after) = self.backend.snapshot() {
            if let Some(inv_after) = snap_after
                .containers
                .iter()
                .find(|c| c.kind == deskrawl_core::ContainerKind::Inventory && c.available)
            {
                receipt.after_signature = Some(inventory_signature(inv_after));
            }
            let at = snap_after.captured_at.clone();
            self.inner().snapshot = Some(snap_after);
            self.publish_snapshot(&at);
        }

        (outcome_and_res.0, true)
    }
}

fn failure_reason_text(f: FailureReason) -> &'static str {
    match f {
        FailureReason::ManagedException => "游戏方法抛出托管异常",
        FailureReason::Internal => "执行器内部错误",
        FailureReason::NativeRejected => "原生方法已调用但同回调内核验未生效",
        FailureReason::PartialEquip => "换装链中途未完成（部分换装）",
    }
}
