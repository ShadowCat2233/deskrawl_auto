//! M12b 刷图累计掉落统计、局耗时校准与刷图推荐的 app 侧编排（`docs/m12b-spec.md` 第 4 节）。
//!
//! 全部游戏读取只经 [`GameBackend::farm_sample`] / [`GameBackend::localization_table`]（只读）。
//! 统计会话与局计时保存在独立 `farm` 锁中，不进 `Inner`、不触发 `snapshot` 快照或 SSE 数据变更。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use deskrawl_core::EnumCatalog;
use deskrawl_core::EnumKind;
use deskrawl_core::ItemCatalog;
use deskrawl_core::ItemCategory;
use deskrawl_core::farm_stats::{
    CALIBRATION_SCHEMA, CalibrationFile, DropTracker, MapRankInput, ObservedDropInput,
    RecommendMetric, RecommendMode, RecommendParams, RunSignal, RunTimer, apply_xp_gain, mean_ms,
    median_ms, rank_maps,
};
use deskrawl_game::item_catalog::LocalizationTable;
use deskrawl_game::{FarmLogCounts, FarmSample};
use serde_json::{Map, Value, json};

use super::{App, effective_language, lock};
use crate::error::AppError;
use crate::query::decode_component;

/// 校准文件相对数据目录的路径。
const CALIBRATION_FILE_NAME: &str = "runtime/map_efficiency.json";
/// 后台采样间隔。
const FARM_SAMPLE_INTERVAL: Duration = Duration::from_secs(2);
/// 校准落盘节流间隔。
const CALIBRATION_FLUSH_INTERVAL: Duration = Duration::from_secs(30);
/// 本地化表缓存有效期。
const LOC_CACHE_TTL: Duration = Duration::from_secs(60);
/// 校准记录条数上限（防异常文件过大）。
const MAX_CALIBRATION_RECORDS: usize = 10_000;

/// `GET /api/v1/farm/overview` 的已校验查询参数。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FarmQuery {
    /// 推荐排序模式。
    pub mode: RecommendMode,
    /// 收益指标。
    pub metric: RecommendMetric,
    /// 固定时长窗口秒数。
    pub fixed_secs: u32,
    /// 未校准地图默认单局耗时秒数。
    pub default_duration_secs: u32,
    /// 角色经验加成小数（如 0.25 表示 +25%）。
    pub xp_gain: f64,
    /// 是否包含不可推荐地图。
    pub include_ineligible: bool,
}

impl Default for FarmQuery {
    fn default() -> Self {
        Self {
            mode: RecommendMode::Efficiency,
            metric: RecommendMetric::Xp,
            fixed_secs: 3600,
            default_duration_secs: 120,
            xp_gain: 0.0,
            include_ineligible: false,
        }
    }
}

impl FarmQuery {
    /// 解析并校验 URL 查询串；非法参数返回 `AppError::InvalidRequest`（HTTP 400）。
    pub fn parse(raw: Option<&str>) -> Result<Self, AppError> {
        let mut q = Self::default();
        for pair in raw.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            let key = decode_component(key)?;
            let value = decode_component(value)?;
            if value.is_empty() {
                continue;
            }
            match key.as_str() {
                "mode" => {
                    q.mode = match value.as_str() {
                        "efficiency" => RecommendMode::Efficiency,
                        "fixed" => RecommendMode::Fixed,
                        _ => return Err(invalid("mode 应为 efficiency 或 fixed")),
                    };
                }
                "metric" => {
                    q.metric = match value.as_str() {
                        "xp" => RecommendMetric::Xp,
                        "gold" => RecommendMetric::Gold,
                        _ => return Err(invalid("metric 应为 xp 或 gold")),
                    };
                }
                "fixed_secs" => {
                    let n: u32 = value
                        .parse()
                        .map_err(|_| invalid("fixed_secs 应为整数秒"))?;
                    if !(60..=86_400).contains(&n) {
                        return Err(invalid("fixed_secs 应在 60–86400 秒之间"));
                    }
                    q.fixed_secs = n;
                }
                "default_duration_secs" => {
                    let n: u32 = value
                        .parse()
                        .map_err(|_| invalid("default_duration_secs 应为整数秒"))?;
                    if !(5..=7_200).contains(&n) {
                        return Err(invalid("default_duration_secs 应在 5–7200 秒之间"));
                    }
                    q.default_duration_secs = n;
                }
                "xp_gain" => {
                    let v: f64 = value.parse().map_err(|_| invalid("xp_gain 应为有限小数"))?;
                    if !v.is_finite() || !(-0.99..=100.0).contains(&v) {
                        return Err(invalid("xp_gain 应在 -0.99 到 100.0 之间"));
                    }
                    q.xp_gain = v;
                }
                "include_ineligible" => {
                    q.include_ineligible = match value.as_str() {
                        "true" => true,
                        "false" => false,
                        _ => return Err(invalid("include_ineligible 应为 true 或 false")),
                    };
                }
                other => return Err(invalid(&format!("未知查询参数 {other}"))),
            }
        }
        Ok(q)
    }

    fn params(&self) -> RecommendParams {
        RecommendParams {
            mode: self.mode,
            metric: self.metric,
            fixed_secs: self.fixed_secs,
            default_duration_secs: self.default_duration_secs,
        }
    }
}

fn invalid(msg: &str) -> AppError {
    AppError::InvalidRequest(msg.to_owned())
}

/// `App.farm` 锁保护的内存状态。
pub(crate) struct FarmAppState {
    tracker: DropTracker,
    timer: RunTimer,
    calibration: CalibrationFile,
    calibration_path: PathBuf,
    calibration_dirty: bool,
    last_calibration_flush: Instant,
    persisted: bool,
    last_log_counts: Option<FarmLogCounts>,
    last_sample: Option<FarmSample>,
    loc_table: Option<(Instant, Arc<LocalizationTable>)>,
}

impl FarmAppState {
    /// 启动时加载校准文件；不存在、解析失败或 schema 不符时回退为空表，不报错。
    pub(crate) fn load(calibration_path: PathBuf) -> Self {
        let persisted = calibration_path.is_file();
        let mut calibration = fs::read(&calibration_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<CalibrationFile>(&bytes).ok())
            .filter(|c| c.schema == CALIBRATION_SCHEMA)
            .unwrap_or_else(|| CalibrationFile::new(String::new(), None));
        normalize_calibration(&mut calibration);
        Self {
            tracker: DropTracker::new(),
            timer: RunTimer::new(),
            calibration,
            calibration_path,
            calibration_dirty: false,
            last_calibration_flush: Instant::now(),
            persisted,
            last_log_counts: None,
            last_sample: None,
            loc_table: None,
        }
    }
}

fn normalize_calibration(calibration: &mut CalibrationFile) {
    calibration.records.retain(|r| {
        !r.map_key.is_empty()
            && !r.samples_ms.is_empty()
            && r.samples_ms.iter().all(|ms| {
                (*ms >= deskrawl_core::farm_stats::MIN_RUN_DURATION_MS)
                    && *ms <= deskrawl_core::farm_stats::MAX_RUN_DURATION_MS
            })
    });
    if calibration.records.len() > MAX_CALIBRATION_RECORDS {
        calibration
            .records
            .sort_by_key(|r| std::cmp::Reverse(r.updated_at_ms));
        calibration.records.truncate(MAX_CALIBRATION_RECORDS);
    }
    // 保留原 FIFO 时间顺序，仅从头丢弃最旧样本，不排序以免破坏写入先后。
    for rec in &mut calibration.records {
        if rec.samples_ms.len() > deskrawl_core::farm_stats::MAX_CALIBRATION_SAMPLES {
            let excess = rec.samples_ms.len() - deskrawl_core::farm_stats::MAX_CALIBRATION_SAMPLES;
            rec.samples_ms.drain(..excess);
        }
    }
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn now_mono_ms() -> u64 {
    static BASE: OnceLock<Instant> = OnceLock::new();
    let elapsed = BASE.get_or_init(Instant::now).elapsed().as_millis();
    u64::try_from(elapsed).unwrap_or(u64::MAX)
}

/// 原子写入校准 JSON（临时文件 + rename，Windows 失败回退直写，绝不 panic）。
fn write_calibration_file(path: &Path, calibration: &CalibrationFile) -> Result<(), AppError> {
    let bytes = serde_json::to_vec_pretty(calibration)
        .map_err(|e| AppError::Internal(format!("校准数据序列化失败：{e}")))?;
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)
            .map_err(|e| AppError::Internal(format!("无法创建校准目录：{e}")))?;
    }
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp = PathBuf::from(tmp_os);
    fs::write(&tmp, &bytes)
        .map_err(|e| AppError::Internal(format!("写入校准临时文件失败：{e}")))?;
    if let Err(rename_err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        fs::write(path, &bytes).map_err(|e| {
            AppError::Internal(format!("写入校准文件失败（rename 错误 {rename_err}）：{e}"))
        })?;
    }
    Ok(())
}

/// 把 game 层扁平观测转换为 core 统计输入（品类与品质常量名在这里解析）。
fn observed_drop_inputs(
    sample: &FarmSample,
    enums: Option<&EnumCatalog>,
    item_catalog: Option<&ItemCatalog>,
) -> Vec<ObservedDropInput> {
    sample
        .observed_items
        .iter()
        .filter(|it| !it.asset.is_empty() && it.qty > 0)
        .map(|it| {
            let type_category = enums
                .and_then(|e| e.name_of(EnumKind::ItemType, i64::from(it.item_type)))
                .map(ItemCategory::from_item_type_name);
            let category = item_catalog
                .and_then(|c| c.item_category(&it.asset))
                .or(type_category)
                .unwrap_or(ItemCategory::Other);
            let rarity_name = enums
                .and_then(|e| e.name_of(EnumKind::Rarity, i64::from(it.rarity)))
                .map(str::to_owned);
            ObservedDropInput {
                asset: it.asset.clone(),
                category,
                rarity_name,
                qty: it.qty,
                uid: it.uid.clone(),
                is_minion: it.is_minion,
            }
        })
        .collect()
}

fn run_signal_from_sample(sample: &FarmSample) -> RunSignal {
    let mythic_tier = sample
        .map_key
        .as_ref()
        .and_then(|mk| {
            sample
                .maps
                .iter()
                .find(|m| m.map_key.as_ref() == Some(mk))
                .map(|m| m.mythic_tier)
        })
        .unwrap_or(0);
    RunSignal {
        area: sample.area.clone(),
        game_state: sample.game_state.clone(),
        map_key: sample.map_key.clone(),
        map_loaded: sample.map_loaded,
        run_active: sample.gm_run_active,
        completion_shown: sample.completion_shown,
        difficulty_name: sample.difficulty_name.clone().unwrap_or_default(),
        mythic_tier,
    }
}

impl App {
    /// 在 `spawn_monitor` 中调用一次，启动独立的 2 秒刷图采样循环。
    pub(crate) fn spawn_farm_sampler(self: &Arc<Self>) {
        if self.farm_sampler_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let app = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(FARM_SAMPLE_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    () = app.shutdown.triggered() => break,
                    _ = interval.tick() => {}
                }
                app.farm_tick_once().await;
            }
        });
    }

    async fn farm_tick_once(&self) {
        let Some(session) = self.connected_session() else {
            return;
        };
        let backend = Arc::clone(&self.backend);
        let joined = tokio::task::spawn_blocking(move || backend.farm_sample()).await;
        let sample = match joined {
            Ok(Ok(sample)) => sample,
            Ok(Err(AppError::NotConnected)) => return,
            Ok(Err(err @ AppError::GameLost { .. })) => {
                self.mark_game_lost(session, &err);
                self.publish_state();
                lock(&self.farm)
                    .tracker
                    .set_error(Some("游戏进程已退出，刷图统计已暂停更新".to_owned()));
                return;
            }
            Ok(Err(_)) => {
                lock(&self.farm).tracker.set_error(Some(
                    "刷图统计本轮采集失败，已保留基线与累计结果，下一轮自动重试".to_owned(),
                ));
                return;
            }
            Err(_) => {
                lock(&self.farm)
                    .tracker
                    .set_error(Some("刷图统计后台采样任务异常中断".to_owned()));
                return;
            }
        };
        if self.connected_session() != Some(session) {
            return;
        }

        let (inputs, inner_ready) = {
            let inner = self.inner();
            (
                observed_drop_inputs(
                    &sample,
                    inner.enum_catalog.as_ref(),
                    inner.item_catalog.as_ref(),
                ),
                inner.enum_catalog.is_some(),
            )
        };
        self.sync_calibration_source();
        let signal = run_signal_from_sample(&sample);
        let now_ms = now_unix_ms();
        let mono_ms = now_mono_ms();

        let mut farm = lock(&self.farm);
        farm.last_log_counts = sample.log_counts.clone();
        farm.last_sample = Some(sample.clone());
        if !sample.layout_ok {
            farm.tracker.set_error(Some(
                "刷图统计结构校验未通过（layout_ok=false），本轮已跳过".to_owned(),
            ));
            let idle_signal = RunSignal {
                area: None,
                game_state: None,
                map_key: None,
                map_loaded: None,
                run_active: None,
                completion_shown: None,
                difficulty_name: String::new(),
                mythic_tier: 0,
            };
            let _ = farm.timer.tick(mono_ms, &idle_signal);
            return;
        }

        if inner_ready {
            farm.tracker.observe(&inputs, now_ms);
            farm.tracker.set_error(None);
        } else {
            farm.tracker
                .set_error(Some("枚举目录尚未就绪，本轮暂不更新掉落统计".to_owned()));
        }
        if let Some(run) = farm.timer.tick(mono_ms, &signal) {
            let exists = farm
                .calibration
                .find(&run.map_key, &run.difficulty_name, run.mythic_tier)
                .is_some();
            if !exists
                && farm.calibration.records.len() >= MAX_CALIBRATION_RECORDS
                && let Some((idx, _)) = farm
                    .calibration
                    .records
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, r)| r.updated_at_ms)
            {
                farm.calibration.records.remove(idx);
            }
            farm.calibration.push_sample(&run, now_ms);
            farm.calibration_dirty = true;
        }
        let flush_path = farm.calibration_path.clone();
        if farm.calibration_dirty
            && farm.last_calibration_flush.elapsed() >= CALIBRATION_FLUSH_INTERVAL
        {
            match write_calibration_file(&flush_path, &farm.calibration) {
                Ok(()) => {
                    farm.calibration_dirty = false;
                    farm.last_calibration_flush = Instant::now();
                    farm.persisted = true;
                }
                Err(_) => farm
                    .tracker
                    .set_error(Some("校准文件写入失败，将在后续周期重试".to_owned())),
            }
        }
    }

    /// 当物品目录指纹可用时，确保校准文件绑定当前 metadata 指纹；不匹配则清空旧样本。
    fn sync_calibration_source(&self) {
        let fingerprint = {
            let inner = self.inner();
            inner.item_catalog.as_ref().and_then(|c| {
                if c.source.metadata_sha256.is_empty() {
                    None
                } else {
                    Some((
                        c.source.metadata_sha256.clone(),
                        c.source.game_build.clone(),
                    ))
                }
            })
        };
        if let Some((sha, build)) = fingerprint {
            let mut farm = lock(&self.farm);
            if !farm.calibration.matches_source(&sha, &build) {
                farm.calibration = CalibrationFile::new(sha, build);
                farm.calibration_dirty = true;
            }
        }
    }

    /// 60 秒 TTL 缓存本地化表（锁外拉取，失败时保留已有缓存）。
    fn refresh_map_localization(&self) {
        let fresh = {
            let farm = lock(&self.farm);
            farm.loc_table
                .as_ref()
                .is_some_and(|(at, _)| at.elapsed() < LOC_CACHE_TTL)
        };
        if fresh {
            return;
        }
        if let Ok(table) = self.backend.localization_table()
            && let Ok(mut farm) = self.farm.lock()
        {
            farm.loc_table = Some((Instant::now(), Arc::new(table)));
        }
    }

    fn current_loc_table(&self) -> Option<Arc<LocalizationTable>> {
        lock(&self.farm)
            .loc_table
            .as_ref()
            .map(|(_, table)| Arc::clone(table))
    }

    /// `GET /api/v1/farm/overview`：现场读取一次地图与玩家样本（掉落统计来自后台状态机），不写快照。
    pub fn farm_overview_json(&self, query: FarmQuery) -> Result<Value, AppError> {
        self.connected_session().ok_or(AppError::NotConnected)?;
        let sample = match self.backend.farm_sample() {
            Ok(sample) => {
                {
                    let mut farm = lock(&self.farm);
                    farm.last_sample = Some(sample.clone());
                    farm.last_log_counts = sample.log_counts.clone();
                }
                self.sync_calibration_source();
                self.refresh_map_localization();
                sample
            }
            Err(AppError::NotConnected) => {
                let cached = lock(&self.farm).last_sample.clone();
                match cached {
                    Some(s) => s,
                    None => return Err(AppError::NotConnected),
                }
            }
            Err(err) => return Err(err),
        };
        Ok(self.build_overview(&sample, query))
    }

    fn build_overview(&self, sample: &FarmSample, query: FarmQuery) -> Value {
        let (item_catalog, lang) = {
            let inner = self.inner();
            let default_lang = inner
                .item_catalog
                .as_ref()
                .and_then(|c| c.default_language())
                .unwrap_or("English")
                .to_owned();
            let lang = effective_language(&inner).unwrap_or(default_lang);
            (inner.item_catalog.clone(), lang)
        };
        let loc_table = self.current_loc_table();

        let (summary, log_counts, timer_tracking, calibration_meta, calibration) = {
            let farm = lock(&self.farm);
            (
                farm.tracker.summary(),
                sample
                    .log_counts
                    .clone()
                    .or_else(|| farm.last_log_counts.clone()),
                farm.timer.is_tracking(),
                (
                    farm.calibration.records.len(),
                    farm.calibration.total_samples(),
                    farm.persisted,
                ),
                farm.calibration.clone(),
            )
        };

        let item_name_of = |asset: &str| -> String {
            item_catalog
                .as_ref()
                .and_then(|c| c.item_name(asset, &lang))
                .unwrap_or(asset)
                .to_owned()
        };
        let rarity_label_of = |rarity: &str| -> String {
            item_catalog
                .as_ref()
                .and_then(|c| c.enum_label(EnumKind::Rarity, rarity, &lang))
                .unwrap_or(rarity)
                .to_owned()
        };

        let mut session = match serde_json::to_value(&summary) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        };
        let rarity_rows: Vec<Value> = summary
            .rarity_rows
            .iter()
            .map(|r| {
                json!({
                    "rarity": r.rarity,
                    "label": rarity_label_of(&r.rarity),
                    "color": item_catalog.as_ref().and_then(|c| c.rarity_color(&r.rarity)),
                    "mode": r.mode,
                    "gained": r.gained,
                    "held_or_current": r.held_or_current,
                })
            })
            .collect();
        let asset_rows: Vec<Value> = summary
            .asset_rows
            .iter()
            .map(|r| {
                let icon_asset = if deskrawl_game::icons::is_valid_icon_asset(&r.asset) {
                    Some(r.asset.clone())
                } else {
                    None
                };
                json!({
                    "asset": r.asset,
                    "item_name": item_name_of(&r.asset),
                    "icon_asset": icon_asset,
                    "category": r.category,
                    "rarity": r.rarity,
                    "rarity_label": rarity_label_of(&r.rarity),
                    "rarity_color": item_catalog.as_ref().and_then(|c| c.rarity_color(&r.rarity)),
                    "mode": r.mode,
                    "is_minion": r.is_minion,
                    "gained": r.gained,
                    "held_or_current": r.held_or_current,
                    "net_change": r.net_change,
                })
            })
            .collect();
        session.insert("rarity_rows".to_owned(), json!(rarity_rows));
        session.insert("asset_rows".to_owned(), json!(asset_rows));
        session.insert("log_counts".to_owned(), json!(log_counts));
        session.insert("language".to_owned(), json!(lang));
        session.insert("timer_tracking".to_owned(), json!(timer_tracking));

        let diff_name = sample.difficulty_name.clone().unwrap_or_default();
        let diff_label = match diff_name.as_str() {
            "" => "未知难度".to_owned(),
            "Normal" => "普通".to_owned(),
            "Nightmare" => "噩梦".to_owned(),
            other if other.starts_with("Inferno") => other.to_owned(),
            other => other.to_owned(),
        };

        let mut rank_inputs = Vec::new();
        let mut enriched_by_key: HashMap<String, Value> = HashMap::new();
        let mut total_maps = 0usize;
        let mut eligible_maps = 0usize;
        let mut basis_counts: HashMap<&str, usize> = HashMap::new();
        let mut blocked_reason_counts: HashMap<String, usize> = HashMap::new();

        for (idx, m) in sample.maps.iter().enumerate() {
            let mk = m.map_key.clone().unwrap_or_default();
            let rank_key = if mk.is_empty() {
                format!("__unnamed_{idx}")
            } else {
                mk.clone()
            };
            total_maps += 1;
            if m.eligible {
                eligible_maps += 1;
            }

            let display_name = loc_table
                .as_ref()
                .and_then(|t| t.get(&m.name_key, &lang).filter(|s| !s.is_empty()))
                .or_else(|| {
                    loc_table
                        .as_ref()
                        .and_then(|t| t.get(&mk, &lang).filter(|s| !s.is_empty()))
                })
                .map(str::to_owned)
                .unwrap_or_else(|| m.name_key.clone());

            let mut ineligible_reasons = Vec::new();
            if !m.prereq_exact {
                if m.prereq_any {
                    ineligible_reasons.push("前置仅在其他难度完成，需当前难度通关".to_owned());
                } else {
                    ineligible_reasons.push("前置地图当前难度未完成".to_owned());
                }
            }
            if m.is_unavailable {
                ineligible_reasons.push("地图当前不可用".to_owned());
            }
            if m.is_locked_in_demo {
                ineligible_reasons.push("试玩版未开放该地图".to_owned());
            }
            if !m.material_ok {
                ineligible_reasons.push("入场材料不足".to_owned());
            }
            if m.is_mythic_map && !m.mythic_min_diff_ok {
                ineligible_reasons.push(format!(
                    "当前难度未达到神话裂隙最低要求（{}）",
                    sample
                        .min_mythic_difficulty_name
                        .as_deref()
                        .unwrap_or("未知难度")
                ));
            }
            if mk.is_empty() {
                ineligible_reasons.push("地图资源键读取失败".to_owned());
            }
            for reason in &ineligible_reasons {
                *blocked_reason_counts.entry(reason.clone()).or_insert(0) += 1;
            }

            let mut notes = Vec::new();
            if m.time_gate_unknown {
                notes.push("限时开放窗口或首领剩余次数以游戏内为准".to_owned());
            }

            let is_planned_current = sample
                .active_run
                .as_ref()
                .is_some_and(|ar| !mk.is_empty() && ar.map_key == mk);
            let (xp_per_run, xp_basis, gold_per_run, gold_basis, gold_estimated) = if let Some(ar) =
                sample.active_run.as_ref().filter(|_| is_planned_current)
            {
                (
                    ar.planned_xp.max(0),
                    "planned",
                    ar.planned_gold.max(0),
                    "planned",
                    false,
                )
            } else {
                notes.push(
                    "非当前活跃局，金币收益暂不可得（按 0 计入排序，以实测入账为准）".to_owned(),
                );
                (
                    apply_xp_gain(m.xp_estimate_without_bonus, query.xp_gain),
                    m.xp_basis.as_str(),
                    0i64,
                    "unknown",
                    true,
                )
            };
            *basis_counts.entry(xp_basis).or_insert(0) += 1;
            let xp_basis_label = match xp_basis {
                "planned" => "当前局物化计划精确经验（未含额外经验加成）",
                "encounter_template" => "遭遇池模板估算（含地图与难度经验倍率）",
                _ => "等级与怪物参数公式估算（含地图与难度经验倍率）",
            };

            let req_values: Vec<Value> = m
                .requirements
                .iter()
                .map(|r| {
                    let asset = r.item_asset.clone().unwrap_or_default();
                    let icon_asset = if deskrawl_game::icons::is_valid_icon_asset(&asset) {
                        Some(asset.clone())
                    } else {
                        None
                    };
                    let item_name = if asset.is_empty() {
                        "未知材料".to_owned()
                    } else {
                        item_name_of(&asset)
                    };
                    json!({
                        "item_asset": r.item_asset,
                        "item_name": item_name,
                        "icon_asset": icon_asset,
                        "rarity_color": null,
                        "required": r.required,
                        "owned": r.owned,
                        "sufficient": r.sufficient,
                    })
                })
                .collect();

            let rec = calibration.find(&mk, &diff_name, m.mythic_tier);
            let (median_duration_ms, avg_duration_ms, sample_count) = match rec {
                Some(r) => (
                    median_ms(&r.samples_ms),
                    mean_ms(&r.samples_ms),
                    r.samples_ms.len(),
                ),
                None => (None, None, 0),
            };

            rank_inputs.push(MapRankInput {
                map_key: rank_key.clone(),
                eligible: m.eligible && !mk.is_empty(),
                xp_per_run,
                gold_per_run,
                median_duration_ms,
                avg_duration_ms,
                sample_count,
            });
            enriched_by_key.insert(
                rank_key,
                json!({
                    "map_key": m.map_key,
                    "name": display_name,
                    "map_type": m.map_type,
                    "is_mythic_map": m.is_mythic_map,
                    "mythic_tier": m.mythic_tier,
                    "mythic_max_unlocked_tier": m.mythic_max_unlocked_tier,
                    "eligible": m.eligible && !mk.is_empty(),
                    "ineligible_reasons": ineligible_reasons,
                    "notes": notes,
                    "prereq_exact": m.prereq_exact,
                    "prereq_any": m.prereq_any,
                    "is_unavailable": m.is_unavailable,
                    "is_locked_in_demo": m.is_locked_in_demo,
                    "time_gate_unknown": m.time_gate_unknown,
                    "requirements": req_values,
                    "material_ok": m.material_ok,
                    "xp_per_run": xp_per_run,
                    "xp_basis": xp_basis,
                    "xp_basis_label": xp_basis_label,
                    "gold_per_run": gold_per_run,
                    "gold_basis": gold_basis,
                    "gold_estimated": gold_estimated,
                    "enemy_min_level": m.enemy_min_level,
                    "enemy_max_level": m.enemy_max_level,
                    "max_encounters": m.max_encounters,
                    "exp_multiplier_at_default_tier": m.exp_multiplier_at_default_tier,
                    "duration": {
                        "calibrated": false,
                        "sample_count": sample_count,
                        "median_duration_ms": median_duration_ms,
                        "avg_duration_ms": avg_duration_ms,
                        "effective_duration_ms": 0,
                        "note": "尚未校准，按默认标称耗时估算",
                    },
                }),
            );
        }

        let ranked = rank_maps(&rank_inputs, &query.params());
        let mut maps_json = Vec::new();
        for r in ranked {
            if !query.include_ineligible && !r.eligible {
                continue;
            }
            let Some(mut item) = enriched_by_key.remove(&r.map_key) else {
                continue;
            };
            if let Some(obj) = item.as_object_mut() {
                let median = obj
                    .get("duration")
                    .and_then(|d| d.get("median_duration_ms"))
                    .and_then(Value::as_u64);
                let note = if r.calibrated {
                    "已按实测耗时中位数估算"
                } else {
                    "尚未校准，按默认标称耗时估算"
                };
                obj.insert(
                    "duration".to_owned(),
                    json!({
                        "calibrated": r.calibrated,
                        "sample_count": r.sample_count,
                        "median_duration_ms": median,
                        "avg_duration_ms": r.avg_duration_ms,
                        "effective_duration_ms": r.effective_duration_ms,
                        "note": note,
                    }),
                );
                obj.insert("runs_per_hour".to_owned(), json!(r.runs_per_hour));
                obj.insert("xp_per_hour".to_owned(), json!(r.xp_per_hour));
                obj.insert("gold_per_hour".to_owned(), json!(r.gold_per_hour));
                obj.insert(
                    "complete_runs_in_fixed".to_owned(),
                    json!(r.complete_runs_in_fixed),
                );
                obj.insert("xp_in_fixed".to_owned(), json!(r.xp_in_fixed));
                obj.insert("gold_in_fixed".to_owned(), json!(r.gold_in_fixed));
            }
            maps_json.push(item);
        }

        let mode_str = match query.mode {
            RecommendMode::Efficiency => "efficiency",
            RecommendMode::Fixed => "fixed",
        };
        let metric_str = match query.metric {
            RecommendMetric::Xp => "xp",
            RecommendMetric::Gold => "gold",
        };
        let xp_notes: Vec<String> = basis_counts
            .into_iter()
            .map(|(b, n)| format!("{b}: {n} 张地图"))
            .collect();

        json!({
            "session": Value::Object(session),
            "player": {
                "level": sample.level,
                "current_xp": sample.current_xp,
                "xp_to_next": sample.xp_to_next,
                "max_level": sample.max_level,
                "is_max_level": sample.level.is_some_and(|l| l >= sample.max_level) && sample.max_level > 0,
            },
            "difficulty": {
                "value": sample.difficulty_value,
                "name": sample.difficulty_name,
                "label": diff_label,
                "base_exp_multiplier": sample.base_exp_multiplier,
                "min_mythic_difficulty": sample.min_mythic_difficulty,
                "min_mythic_difficulty_name": sample.min_mythic_difficulty_name,
                "is_demo": sample.is_demo,
            },
            "context": {
                "area": sample.area,
                "game_state": sample.game_state,
                "character_mode": sample.character_mode,
                "map_key": sample.map_key,
                "map_loaded": sample.map_loaded,
                "run_active": sample.gm_run_active,
                "active_run": sample.active_run,
            },
            "calibration": {
                "file_name": CALIBRATION_FILE_NAME,
                "calibrated_maps": calibration_meta.0,
                "total_samples": calibration_meta.1,
                "persisted": calibration_meta.2,
            },
            "params": {
                "mode": mode_str,
                "metric": metric_str,
                "fixed_secs": query.fixed_secs,
                "default_duration_secs": query.default_duration_secs,
                "xp_gain": query.xp_gain,
                "include_ineligible": query.include_ineligible,
            },
            "summary": {
                "total_maps": total_maps,
                "eligible_maps": eligible_maps,
                "blocked_summary": blocked_reason_counts,
                "xp_basis_notes": xp_notes,
            },
            "maps": maps_json,
            "issues": sample.issues,
        })
    }

    /// `POST /api/v1/farm/session/start`：现场取全容器快照建立基线并开始统计。
    pub fn farm_session_start(&self) -> Result<Value, AppError> {
        self.session_baseline_change(true)
    }

    /// `POST /api/v1/farm/session/reset`：现场取全容器快照重置基线并继续运行。
    pub fn farm_session_reset(&self) -> Result<Value, AppError> {
        self.session_baseline_change(false)
    }

    fn session_baseline_change(&self, fresh_start: bool) -> Result<Value, AppError> {
        self.connected_session().ok_or(AppError::NotConnected)?;
        let sample = self.backend.farm_sample()?;
        if !sample.layout_ok {
            return Err(AppError::Conflict(
                "刷图统计结构校验未通过（layout_ok=false），无法建立统计基线".to_owned(),
            ));
        }
        self.sync_calibration_source();
        self.refresh_map_localization();
        let inputs = {
            let inner = self.inner();
            observed_drop_inputs(
                &sample,
                inner.enum_catalog.as_ref(),
                inner.item_catalog.as_ref(),
            )
        };
        let now = now_unix_ms();
        {
            let mut farm = lock(&self.farm);
            if fresh_start {
                farm.tracker.start(&inputs, now);
            } else {
                farm.tracker.reset_baseline(&inputs, now);
            }
            farm.last_log_counts = sample.log_counts.clone();
            farm.last_sample = Some(sample.clone());
        }
        Ok(self.build_overview(&sample, FarmQuery::default()))
    }

    /// `POST /api/v1/farm/session/stop`：暂停自动统计但保留结果（不要求仍连接游戏）。
    pub fn farm_session_stop(&self) -> Result<Value, AppError> {
        let sample = {
            let mut farm = lock(&self.farm);
            farm.tracker.stop();
            farm.last_sample.clone()
        };
        let sample = sample
            .or_else(|| self.backend.farm_sample().ok())
            .unwrap_or_default();
        Ok(self.build_overview(&sample, FarmQuery::default()))
    }

    /// `POST /api/v1/farm/calibration/reset`：清空校准与当前计时并立即写空文件（不要求连接）。
    pub fn farm_calibration_reset(&self) -> Result<Value, AppError> {
        self.sync_calibration_source();
        let sample = {
            let mut farm = lock(&self.farm);
            farm.calibration.clear();
            farm.timer.reset();
            write_calibration_file(&farm.calibration_path, &farm.calibration)?;
            farm.calibration_dirty = false;
            farm.last_calibration_flush = Instant::now();
            farm.persisted = true;
            farm.last_sample.clone()
        };
        let sample = sample
            .or_else(|| self.backend.farm_sample().ok())
            .unwrap_or_default();
        Ok(self.build_overview(&sample, FarmQuery::default()))
    }
}
