//! M12b 累计掉落统计与刷图经验/效率推荐的纯函数实现（`docs/m12b-spec.md` 第 3 章）。
//!
//! 本模块只做内存纯计算：不读进程、不写文件、不访问时钟或网络。时钟值（单调毫秒、UTC 毫秒）
//! 由调用方注入；枚举字符串与物品品类映射由 app 层解析后传入。

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::item_catalog::ItemCategory;

/// 通关计时接受的最短时长（毫秒），短于该值视为异常抖动/信号误报。
pub const MIN_RUN_DURATION_MS: u64 = 5_000;
/// 通关计时接受的最长时长（毫秒），超过视为挂机暂停或切出导致的中断。
pub const MAX_RUN_DURATION_MS: u64 = 7_200_000;
/// 每张地图校准保留的最近样本数上限。
pub const MAX_CALIBRATION_SAMPLES: usize = 30;
/// 校准文件结构版本。
pub const CALIBRATION_SCHEMA: u32 = 1;

// ---------------------------------------------------------------------------
// 3.1 升级经验与非计划经验公式
// ---------------------------------------------------------------------------

/// `GameConfig` 上的经验参数（纯数据）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
/// 公开类型（见 `docs/m12b-spec.md`）。
pub struct XpConfig {
    /// 等级 1 节点怪数参数 `L1`。
    pub mobs_l1: i32,
    /// 等级 5 节点怪数参数 `L5`。
    pub mobs_l5: i32,
    /// 等级 15 节点怪数参数 `L15`。
    pub mobs_l15: i32,
    /// 等级 50 节点怪数参数 `L50`。
    pub mobs_l50: i32,
    /// 满级节点怪数参数 `Lmax`。
    pub mobs_max: i32,
    /// 角色满级等级上限 `MaxLevel`。
    pub max_player_level: i32,
    /// 单怪基础生命参考经验系数 `b`（f32）。
    pub xp_per_base_health: f32,
    /// 单怪经验随等级线性缩放系数 `s`（f32）。
    pub xp_per_level_scale: f32,
    /// 非计划怪等级差衰减窗口 `Z`。
    pub xp_zero_under_level: i32,
}

/// 把非负浮点结果安全转成 `i64`（银行家舍入，非有限或超界时饱和到 0 / `i64::MAX`）。
fn round_to_i64(value: f64, min_value: f64) -> i64 {
    if value.is_nan() {
        return min_value as i64;
    }
    let rounded = value.round_ties_even().max(min_value);
    if rounded >= i64::MAX as f64 {
        i64::MAX
    } else if rounded <= 0.0 {
        min_value as i64
    } else {
        rounded as i64
    }
}

/// 单怪基准经验 `baseXp(level)`：先 f32 乘加转 f64 再乘 `(1 + scale)`，最后银行家舍入。
pub fn base_xp(config: &XpConfig, level: i32) -> i64 {
    let scale_part = (level.saturating_sub(1) as f32) * config.xp_per_level_scale;
    let base_float = config.xp_per_base_health * 100.0_f32;
    let value = f64::from(base_float) * (1.0_f64 + f64::from(scale_part));
    round_to_i64(value, 1.0)
}

fn geometric_interp(a: f64, b: f64, t: f64) -> f64 {
    a * (b / a).powf(t.clamp(0.0, 1.0))
}

/// 分段怪数系数 `mobsFactor(level)`（double）。
pub fn mobs_factor(config: &XpConfig, level: i32) -> f64 {
    let hi = config.max_player_level.max(2);
    let lv = level.clamp(1, hi);
    let l1 = f64::from(config.mobs_l1);
    let l5 = f64::from(config.mobs_l5);
    let l15 = f64::from(config.mobs_l15);
    let l50 = f64::from(config.mobs_l50);
    let lmax = f64::from(config.mobs_max);
    if lv <= 5 {
        geometric_interp(l1, l5, f64::from(lv - 1) * 0.25)
    } else if lv <= 15 {
        geometric_interp(l5, l15, f64::from(lv - 5) / 10.0)
    } else if lv <= 50 {
        geometric_interp(l15, l50, f64::from(lv - 15) / 35.0)
    } else {
        geometric_interp(l50, lmax, f64::from(lv - 50) / f64::from(hi - 50))
    }
}

/// 每级升级所需经验 `xpToNext(level)`；达到满级返回 0。
pub fn xp_to_next(config: &XpConfig, level: i32) -> i64 {
    if level >= config.max_player_level {
        return 0;
    }
    round_to_i64(
        (base_xp(config, level) as f64) * mobs_factor(config, level),
        1.0,
    )
}

/// 非计划怪击杀经验公式（`xp_gain` 为小数加成参数，如 `0.25` 表示 +25%）。
///
/// 严格保持精度顺序：基础经验先按 double 计算取整为 `baseInt`，随后转 f32 依次乘
/// `levelFactor`（f32 除法）、`(1.0f + xpMult)` 与 `map_mult`，最后转 double 做银行家舍入。
pub fn non_plan_mob_xp(
    config: &XpConfig,
    hp: i64,
    enemy_level: i32,
    player_level: i32,
    xp_gain: f64,
    map_mult: f32,
) -> i64 {
    let hp_clamped = hp.max(1);
    let raw_base = (hp_clamped as f64)
        * f64::from(config.xp_per_base_health)
        * (1.0 + f64::from((enemy_level.saturating_sub(1) as f32) * config.xp_per_level_scale));
    let base_int = round_to_i64(raw_base, 1.0);

    let z = config.xp_zero_under_level;
    let level_factor = if z <= 0 {
        1.0_f32
    } else {
        let numerator = i64::from(z) + i64::from(enemy_level) - i64::from(player_level);
        ((numerator as f32) / (z as f32)).clamp(0.0, 1.0)
    };
    let xp_mult = if xp_gain.is_finite() {
        xp_gain as f32
    } else {
        0.0_f32
    };
    let factor = ((1.0_f32 + xp_mult).max(0.0_f32)) * map_mult.max(0.0_f32);
    let value = f64::from(((base_int as f32) * level_factor) * factor);
    round_to_i64(value, 1.0)
}

/// 对已经不含角色经验加成的非计划经验基数按 `xp_gain` 缩放。
pub fn apply_xp_gain(base: i64, xp_gain: f64) -> i64 {
    if base <= 0 || !xp_gain.is_finite() {
        return base.max(0);
    }
    round_to_i64((base as f64) * (1.0 + xp_gain), 0.0)
}

// ---------------------------------------------------------------------------
// 完成键与难度掩码纯函数
// ---------------------------------------------------------------------------

/// 难度分隔完成键格式化：`Normal` 难度直接用原资产键，其余难度拼分隔标记与难度常量名。
pub fn format_completion_key(
    base: &str,
    difficulty_name: &str,
    normal_difficulty_name: &str,
    diff_sep: &str,
) -> String {
    if difficulty_name == normal_difficulty_name {
        base.to_owned()
    } else {
        format!("{base}{diff_sep}{difficulty_name}")
    }
}

/// 当前难度精确完成判定。
pub fn exact_completed(
    completed: &HashSet<String>,
    base: &str,
    difficulty_name: &str,
    normal_difficulty_name: &str,
    diff_sep: &str,
) -> bool {
    completed.contains(&format_completion_key(
        base,
        difficulty_name,
        normal_difficulty_name,
        diff_sep,
    ))
}

/// 任意难度完成判定：原键直接命中，或存在 `base + diff_sep` 的 ordinal 前缀匹配。
pub fn any_diff_completed(completed: &HashSet<String>, base: &str, diff_sep: &str) -> bool {
    if completed.contains(base) {
        return true;
    }
    let prefix = format!("{base}{diff_sep}");
    completed.iter().any(|k| k.starts_with(&prefix))
}

/// 当前难度对应的 `WorldDifficultyMask` 位（超出 `0..32` 返回 0 表示不匹配）。
pub fn entry_mask_bit(diff_value: i32) -> i32 {
    if (0..32).contains(&diff_value) {
        1_i32 << diff_value
    } else {
        0
    }
}

/// 入场材料难度掩码匹配（`(mask & bit) != 0`）。
pub fn entry_requirement_matches(difficulties_mask: i32, bit_mask: i32) -> bool {
    bit_mask != 0 && (difficulties_mask & bit_mask) != 0
}

// ---------------------------------------------------------------------------
// 3.2 累计掉落统计状态机 DropTracker
// ---------------------------------------------------------------------------

/// 会话状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// 公开类型（见 `docs/m12b-spec.md`）。
pub enum DropTrackerState {
    /// 尚未开始会话。
    Idle,
    /// 正在统计。
    Running,
    /// 已暂停（保留统计结果供查看，不再更新）。
    Stopped,
}

/// 一次只读采样观察到的物品输入（由 app 把 `item_type`/`rarity` 转成品类与品质常量名）。
#[derive(Debug, Clone, PartialEq, Eq)]
/// 公开类型（见 `docs/m12b-spec.md`）。
pub struct ObservedDropInput {
    /// 物品定义资源名（资产键）。
    pub asset: String,
    /// 物品细分类标识（`ItemCategory.as_str()`）。
    pub category: ItemCategory,
    /// 品质枚举常量名（未知时为 `None`）。
    pub rarity_name: Option<String>,
    /// 观测数量（负值按 0 处理）。
    pub qty: i64,
    /// 实例唯一 ID（无实例 ID 时为 `None`）。
    pub uid: Option<String>,
    /// 是否为仆从装备槽物品。
    pub is_minion: bool,
}

#[derive(Debug, Clone)]
struct GainedUidInfo {
    asset: String,
    category: ItemCategory,
    rarity_name: Option<String>,
    is_minion: bool,
    #[allow(dead_code)]
    first_seen_ms: i64,
}

/// 品类维度的汇总行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
/// 公开类型（见 `docs/m12b-spec.md`）。
pub struct CategoryDropRow {
    /// `ItemCategory.as_str()` 标识。
    pub category: String,
    /// 中文品类标签。
    pub label: String,
    /// `"uid"`（实例 ID 首见去重）或 `"net"`（全容器总量差分净留存）。
    pub mode: String,
    /// `uid` 模式：会话累计获得的件数；`net` 模式：净新增留存数量 `Σ max(0, cur-base)`。
    pub gained: i64,
    /// `uid` 模式：当前仍持有件数；`net` 模式：当前全容器总量。
    pub held_or_current: i64,
    /// `net` 模式下的带符号总量差 `cur - base`（可为负以反映消耗）；`uid` 模式恒为 0。
    pub net_change: i64,
    /// 仆从装备中的累计新增件数/数量。
    pub minion_gained: i64,
    /// 仆从装备中的当前持有件数/数量。
    pub minion_held_or_current: i64,
}

/// 品质维度的汇总行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
/// 公开类型（见 `docs/m12b-spec.md`）。
pub struct RarityDropRow {
    /// 品质枚举常量名（缺失归入 `"Unknown"`）。
    pub rarity: String,
    /// 推荐排序模式。
    pub mode: String,
    /// `uid` 模式为会话累计获得件数，`net` 模式为净新增留存数量。
    pub gained: i64,
    /// `uid` 模式为当前仍持有件数，`net` 模式为当前全容器总量。
    pub held_or_current: i64,
}

/// 单个物品资源（`asset`）的明细行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
/// 公开类型（见 `docs/m12b-spec.md`）。
pub struct AssetDropRow {
    /// 物品定义资源名（资产键）。
    pub asset: String,
    /// 物品细分类标识（`ItemCategory.as_str()`）。
    pub category: String,
    /// 品质枚举常量名（缺失归入 `"Unknown"`）。
    pub rarity: String,
    /// 推荐排序模式。
    pub mode: String,
    /// 是否为仆从装备槽物品。
    pub is_minion: bool,
    /// `uid` 模式为会话累计获得件数，`net` 模式为净新增留存数量。
    pub gained: i64,
    /// `uid` 模式为当前仍持有件数，`net` 模式为当前全容器总量。
    pub held_or_current: i64,
    /// `net` 模式下的带符号总量差（`cur - base`）。
    pub net_change: i64,
}

/// `DropTracker` 汇总快照（可直接 JSON 序列化给前端）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
/// 公开类型（见 `docs/m12b-spec.md`）。
pub struct DropSummary {
    /// 会话当前状态。
    pub state: DropTrackerState,
    /// 会话开始时间（Unix 毫秒时间戳）。
    pub started_at_ms: Option<i64>,
    /// 最近一次有效统计采样时间（Unix 毫秒时间戳）。
    pub last_sample_ms: Option<i64>,
    /// 会话开始后完成统计的采样轮数。
    pub samples_count: u64,
    /// 会话累计获得的去重实例 ID 总数。
    pub total_gained_uids: i64,
    /// 累计获得实例中当前仍持有的数量。
    pub total_held_uids: i64,
    /// 最近一次采样错误的中文说明（不含地址）。
    pub last_error: Option<String>,
    /// 按品类分组的汇总行列表。
    pub category_rows: Vec<CategoryDropRow>,
    /// 按品质分组的汇总行列表。
    pub rarity_rows: Vec<RarityDropRow>,
    /// 按物品资源分组的明细行列表（仅含新增或净变化项）。
    pub asset_rows: Vec<AssetDropRow>,
}

/// 公开类型（见 `docs/m12b-spec.md`）。
pub struct DropTracker {
    state: DropTrackerState,
    baseline_totals: HashMap<String, i64>,
    seen_uids: HashSet<String>,
    gained_uids: HashMap<String, GainedUidInfo>,
    current_uids: HashSet<String>,
    current_totals: HashMap<String, i64>,
    asset_meta: HashMap<String, (ItemCategory, String, bool)>,
    started_at_ms: Option<i64>,
    last_sample_ms: Option<i64>,
    samples_count: u64,
    last_error: Option<String>,
}

fn valid_uid(uid: &Option<String>) -> Option<&str> {
    uid.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 256)
}

fn rarity_label(rarity: &Option<String>) -> String {
    rarity
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("Unknown")
        .to_owned()
}

impl Default for DropTracker {
    fn default() -> Self {
        Self {
            state: DropTrackerState::Idle,
            baseline_totals: HashMap::new(),
            seen_uids: HashSet::new(),
            gained_uids: HashMap::new(),
            current_uids: HashSet::new(),
            current_totals: HashMap::new(),
            asset_meta: HashMap::new(),
            started_at_ms: None,
            last_sample_ms: None,
            samples_count: 0,
            last_error: None,
        }
    }
}

impl DropTracker {
    /// 公开纯函数（见 `docs/m12b-spec.md` 第 3 节）。
    /// 构造新实例。
    pub fn new() -> Self {
        Self::default()
    }

    /// 公开纯函数（见 `docs/m12b-spec.md` 第 3 节）。
    /// 返回当前会话状态。
    pub fn state(&self) -> DropTrackerState {
        self.state
    }

    /// 记录最近错误（不修改统计基线与累计值）；`None` 清除错误。
    pub fn set_error(&mut self, error: Option<String>) {
        self.last_error = error;
    }

    /// 以基线快照开始新会话（清空旧的实例累计与基线表）。
    pub fn start(&mut self, baseline: &[ObservedDropInput], now_ms: i64) {
        self.baseline_totals.clear();
        self.seen_uids.clear();
        self.gained_uids.clear();
        self.current_uids.clear();
        self.current_totals.clear();
        self.asset_meta.clear();

        for item in baseline {
            if item.asset.is_empty() {
                continue;
            }
            if let Some(u) = valid_uid(&item.uid) {
                self.seen_uids.insert(u.to_owned());
                self.current_uids.insert(u.to_owned());
            } else {
                *self.baseline_totals.entry(item.asset.clone()).or_insert(0) += item.qty.max(0);
                self.asset_meta.insert(
                    item.asset.clone(),
                    (
                        item.category,
                        rarity_label(&item.rarity_name),
                        item.is_minion,
                    ),
                );
            }
        }
        self.current_totals = self.baseline_totals.clone();
        self.state = DropTrackerState::Running;
        self.started_at_ms = Some(now_ms);
        self.last_sample_ms = Some(now_ms);
        self.samples_count = 0;
        self.last_error = None;
    }

    /// 以当前快照重置基线并继续统计。
    pub fn reset_baseline(&mut self, current: &[ObservedDropInput], now_ms: i64) {
        self.start(current, now_ms);
    }

    /// 暂停统计（保留当前累计结果供查看）。
    pub fn stop(&mut self) {
        if self.state() == DropTrackerState::Running {
            self.state = DropTrackerState::Stopped;
        }
    }

    /// 清除会话回到 `idle`。
    pub fn clear(&mut self) {
        *self = Self::new();
    }

    /// 接收一轮新观测（仅 `running` 状态生效）。
    pub fn observe(&mut self, items: &[ObservedDropInput], now_ms: i64) {
        if self.state() != DropTrackerState::Running {
            return;
        }
        let mut cur_uids: HashSet<String> = HashSet::new();
        let mut cur_totals: HashMap<String, i64> = HashMap::new();
        for item in items {
            if item.asset.is_empty() {
                continue;
            }
            if let Some(u) = valid_uid(&item.uid) {
                cur_uids.insert(u.to_owned());
                if !self.seen_uids.contains(u) {
                    self.seen_uids.insert(u.to_owned());
                    self.gained_uids.insert(
                        u.to_owned(),
                        GainedUidInfo {
                            asset: item.asset.clone(),
                            category: item.category,
                            rarity_name: item.rarity_name.clone(),
                            is_minion: item.is_minion,
                            first_seen_ms: now_ms,
                        },
                    );
                }
            } else {
                *cur_totals.entry(item.asset.clone()).or_insert(0) += item.qty.max(0);
                self.asset_meta.insert(
                    item.asset.clone(),
                    (
                        item.category,
                        rarity_label(&item.rarity_name),
                        item.is_minion,
                    ),
                );
            }
        }
        self.current_uids = cur_uids;
        self.current_totals = cur_totals;
        self.last_sample_ms = Some(now_ms);
        self.samples_count = self.samples_count.saturating_add(1);
        self.last_error = None;
    }

    /// 汇总当前会话结果。
    pub fn summary(&self) -> DropSummary {
        // 品类聚合键：(mode, category)，避免同品类不同品质被拆成多行。
        let mut cat_acc: BTreeMap<(String, ItemCategory), [i64; 5]> = BTreeMap::new();
        let mut rarity_acc: BTreeMap<(String, String), (i64, i64)> = BTreeMap::new();
        let mut asset_rows: Vec<AssetDropRow> = Vec::new();

        // 实例口径（按 uid 首见去重）：同一 asset 聚合成一行。
        let mut uid_assets: BTreeMap<(&str, ItemCategory, String, bool), (i64, i64)> =
            BTreeMap::new();
        let mut held_total = 0_i64;
        for (uid, info) in &self.gained_uids {
            let held = i64::from(self.current_uids.contains(uid));
            held_total += held;
            let key = (
                info.asset.as_str(),
                info.category,
                rarity_label(&info.rarity_name),
                info.is_minion,
            );
            let e = uid_assets.entry(key).or_insert((0, 0));
            e.0 += 1;
            e.1 += held;
        }
        for ((asset, category, rarity, is_minion), (gained, held)) in uid_assets {
            let e = cat_acc
                .entry(("uid".to_owned(), category))
                .or_insert([0; 5]);
            e[0] += gained;
            e[1] += held;
            if is_minion {
                e[3] += gained;
                e[4] += held;
            }
            let r = rarity_acc
                .entry((rarity.clone(), "uid".to_owned()))
                .or_insert((0, 0));
            r.0 += gained;
            r.1 += held;
            asset_rows.push(AssetDropRow {
                asset: asset.to_owned(),
                category: category.as_str().to_owned(),
                rarity,
                mode: "uid".to_owned(),
                is_minion,
                gained,
                held_or_current: held,
                net_change: 0,
            });
        }

        // 净留存口径（无 uid 的全容器总量差分）：按品类+品质直接累加。
        let mut net_assets: HashSet<&String> = self.baseline_totals.keys().collect();
        for k in self.current_totals.keys() {
            net_assets.insert(k);
        }
        let mut net_cat_totals: BTreeMap<ItemCategory, [i64; 5]> = BTreeMap::new();
        for asset in net_assets {
            let cur = self.current_totals.get(asset).copied().unwrap_or(0);
            let base = self.baseline_totals.get(asset).copied().unwrap_or(0);
            let net_added = (cur - base).max(0);
            let net_change = cur - base;
            let (category, rarity, is_minion) = self.asset_meta.get(asset).cloned().unwrap_or((
                ItemCategory::Other,
                "Unknown".to_owned(),
                false,
            ));
            let cat_e = net_cat_totals.entry(category).or_insert([0; 5]);
            cat_e[0] += net_added;
            cat_e[1] += cur;
            cat_e[2] += net_change;
            if is_minion {
                cat_e[3] += net_added;
                cat_e[4] += cur;
            }
            let r = rarity_acc
                .entry((rarity.clone(), "net".to_owned()))
                .or_insert((0, 0));
            r.0 += net_added;
            r.1 += cur;
            if net_added != 0 || net_change != 0 {
                asset_rows.push(AssetDropRow {
                    asset: asset.clone(),
                    category: category.as_str().to_owned(),
                    rarity: rarity.clone(),
                    mode: "net".to_owned(),
                    is_minion,
                    gained: net_added,
                    held_or_current: cur,
                    net_change,
                });
            }
        }
        for (category, vals) in net_cat_totals {
            cat_acc.insert(("net".to_owned(), category), vals);
        }

        let mut category_rows: Vec<CategoryDropRow> = cat_acc
            .into_iter()
            .map(
                |((mode, category), [gained, held, net_change, minion_gained, minion_held])| {
                    CategoryDropRow {
                        category: category.as_str().to_owned(),
                        label: category.label().to_owned(),
                        mode,
                        gained,
                        held_or_current: held,
                        net_change,
                        minion_gained,
                        minion_held_or_current: minion_held,
                    }
                },
            )
            .collect();
        category_rows.sort_by(|a, b| {
            a.mode
                .cmp(&b.mode)
                .then_with(|| a.category.cmp(&b.category))
        });

        let mut rarity_rows: Vec<RarityDropRow> = rarity_acc
            .into_iter()
            .map(|((rarity, mode), (gained, held))| RarityDropRow {
                rarity,
                mode,
                gained,
                held_or_current: held,
            })
            .collect();
        rarity_rows.sort_by(|a, b| a.mode.cmp(&b.mode).then_with(|| a.rarity.cmp(&b.rarity)));

        asset_rows.sort_by(|a, b| {
            a.mode
                .cmp(&b.mode)
                .then_with(|| b.gained.cmp(&a.gained))
                .then_with(|| a.asset.cmp(&b.asset))
        });

        DropSummary {
            state: self.state(),
            started_at_ms: self.started_at_ms,
            last_sample_ms: self.last_sample_ms,
            samples_count: self.samples_count,
            total_gained_uids: self.gained_uids.len() as i64,
            total_held_uids: held_total,
            last_error: self.last_error.clone(),
            category_rows,
            rarity_rows,
            asset_rows,
        }
    }
}

// ---------------------------------------------------------------------------
// 3.3 局计时状态机与实测耗时校准
// ---------------------------------------------------------------------------

/// 局计时输入信号（全部来自只读快照）。
#[derive(Debug, Clone, PartialEq, Eq)]
/// 公开类型（见 `docs/m12b-spec.md`）。
pub struct RunSignal {
    /// 当前游戏区域枚举常量名（如 `Combat`、`Town`）。
    pub area: Option<String>,
    /// 当前游戏状态枚举常量名（如 `Playing`）。
    pub game_state: Option<String>,
    /// 地图资产键。
    pub map_key: Option<String>,
    /// 当前地图是否已加载非空引用。
    pub map_loaded: Option<bool>,
    /// 本局计划引用是否非空激活。
    pub run_active: Option<bool>,
    /// 地图完成界面是否显示。
    pub completion_shown: Option<bool>,
    /// 当前选中难度的枚举常量名。
    pub difficulty_name: String,
    /// 当前神话层数（非神话图为 0）。
    pub mythic_tier: i32,
}

/// 一局完整结束的实测时长样本。
#[derive(Debug, Clone, PartialEq, Eq)]
/// 公开类型（见 `docs/m12b-spec.md`）。
pub struct CompletedRun {
    /// 地图资产键。
    pub map_key: String,
    /// 当前选中难度的枚举常量名。
    pub difficulty_name: String,
    /// 当前神话层数（非神话图为 0）。
    pub mythic_tier: i32,
    /// 实测单局耗时（毫秒）。
    pub duration_ms: u64,
}

#[derive(Debug, Clone)]
struct ActiveTimer {
    map_key: String,
    difficulty_name: String,
    mythic_tier: i32,
    started_mono_ms: u64,
}

/// 局边界计时器：由 `run_active`（GM/WM 计划激活信号）触发开始，完成界面/离开战斗/计划清空结束。
#[derive(Debug, Default)]
/// 公开类型（见 `docs/m12b-spec.md`）。
pub struct RunTimer {
    active: Option<ActiveTimer>,
    cooldown: bool,
    cooldown_map_key: Option<String>,
}

impl RunTimer {
    /// 公开纯函数（见 `docs/m12b-spec.md` 第 3 节）。
    /// 构造新实例。
    pub fn new() -> Self {
        Self::default()
    }

    /// 清空当前进行中的计时（如手动清空校准或切换会话时）。
    pub fn reset(&mut self) {
        self.active = None;
        self.cooldown = false;
        self.cooldown_map_key = None;
    }

    /// 公开纯函数（见 `docs/m12b-spec.md` 第 3 节）。
    /// 返回当前是否正在计时一局。
    pub fn is_tracking(&self) -> bool {
        self.active.is_some()
    }

    /// 推进一轮状态机；一局有效完成时返回 `Some(CompletedRun)`。
    pub fn tick(&mut self, now_mono_ms: u64, signal: &RunSignal) -> Option<CompletedRun> {
        let in_combat_playing = signal.area.as_deref() == Some("Combat")
            && signal.game_state.as_deref() == Some("Playing");

        if let Some(active) = self.active.clone() {
            let map_changed = in_combat_playing
                && signal.run_active == Some(true)
                && signal.map_key.is_some()
                && signal.map_key.as_ref() != Some(&active.map_key);

            if map_changed {
                // 切图重开计时：上一段不完整样本丢弃，从新地图起点重新计时。
                self.cooldown = false;
                self.cooldown_map_key = None;
                self.active = Some(ActiveTimer {
                    map_key: signal.map_key.clone().unwrap_or_default(),
                    difficulty_name: signal.difficulty_name.clone(),
                    mythic_tier: signal.mythic_tier,
                    started_mono_ms: now_mono_ms,
                });
                return None;
            }

            let ended_by_completion =
                signal.completion_shown == Some(true) && signal.area.as_deref() != Some("MainMenu");
            let ended_by_leave = signal.area.as_deref().is_some_and(|a| a != "Combat")
                || signal.run_active == Some(false)
                || signal.game_state.as_deref() == Some("MainMenu");

            if ended_by_completion || ended_by_leave {
                self.active = None;
                let duration_ms = now_mono_ms.saturating_sub(active.started_mono_ms);
                if ended_by_completion {
                    self.cooldown = true;
                    self.cooldown_map_key = Some(active.map_key.clone());
                }
                if !(MIN_RUN_DURATION_MS..=MAX_RUN_DURATION_MS).contains(&duration_ms) {
                    return None;
                }
                return Some(CompletedRun {
                    map_key: active.map_key,
                    difficulty_name: active.difficulty_name,
                    mythic_tier: active.mythic_tier,
                    duration_ms,
                });
            }
            return None;
        }

        // 空闲态：解除去抖条件（回到非战斗区或计划引用清空，或已换到另一张地图）。
        if self.cooldown {
            let left_run = signal.area.as_deref() != Some("Combat")
                || signal.run_active != Some(true)
                || (signal.map_key.is_some() && signal.map_key != self.cooldown_map_key);
            if left_run {
                self.cooldown = false;
                self.cooldown_map_key = None;
            }
        }

        if !self.cooldown
            && in_combat_playing
            && signal.map_loaded == Some(true)
            && signal.run_active == Some(true)
            && signal.map_key.as_deref().is_some_and(|k| !k.is_empty())
        {
            self.active = Some(ActiveTimer {
                map_key: signal.map_key.clone().unwrap_or_default(),
                difficulty_name: signal.difficulty_name.clone(),
                mythic_tier: signal.mythic_tier,
                started_mono_ms: now_mono_ms,
            });
        }
        None
    }
}

/// 一条持久化的地图实测耗时记录（只含时长与键元数据）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// 公开类型（见 `docs/m12b-spec.md`）。
pub struct CalibrationRecord {
    /// 地图资产键。
    pub map_key: String,
    /// 当前选中难度的枚举常量名。
    pub difficulty_name: String,
    /// 当前神话层数（非神话图为 0）。
    pub mythic_tier: i32,
    /// 最近保留的实测耗时毫秒样本数组。
    pub samples_ms: Vec<u64>,
    /// 该记录最后更新时间（Unix 毫秒时间戳）。
    pub updated_at_ms: i64,
}

/// `<数据目录>/runtime/map_efficiency.json` 文件结构。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// 公开类型（见 `docs/m12b-spec.md`）。
pub struct CalibrationFile {
    /// 校准文件结构版本号。
    pub schema: u32,
    /// 游戏 `global-metadata.dat` 的 SHA-256 来源指纹。
    pub metadata_sha256: String,
    /// 游戏构建号（若有）。
    pub game_build: Option<String>,
    /// 各地图（含难度与神话层）的校准记录列表。
    pub records: Vec<CalibrationRecord>,
}

impl CalibrationFile {
    /// 公开纯函数（见 `docs/m12b-spec.md` 第 3 节）。
    pub fn new(metadata_sha256: String, game_build: Option<String>) -> Self {
        Self {
            schema: CALIBRATION_SCHEMA,
            metadata_sha256,
            game_build,
            records: Vec::new(),
        }
    }

    /// 来源指纹是否匹配当前游戏文件与构建号。
    pub fn matches_source(&self, metadata_sha256: &str, game_build: &Option<String>) -> bool {
        self.schema == CALIBRATION_SCHEMA
            && self.metadata_sha256 == metadata_sha256
            && &self.game_build == game_build
    }

    /// 公开纯函数（见 `docs/m12b-spec.md` 第 3 节）。
    pub fn clear(&mut self) {
        self.records.clear();
    }

    /// 公开纯函数（见 `docs/m12b-spec.md` 第 3 节）。
    pub fn find(
        &self,
        map_key: &str,
        difficulty_name: &str,
        mythic_tier: i32,
    ) -> Option<&CalibrationRecord> {
        self.records.iter().find(|r| {
            r.map_key == map_key
                && r.difficulty_name == difficulty_name
                && r.mythic_tier == mythic_tier
        })
    }

    /// 追加一个有效样本（只保留最近 `MAX_CALIBRATION_SAMPLES` 个）。
    pub fn push_sample(&mut self, run: &CompletedRun, updated_at_ms: i64) {
        self.push_key_sample(
            &run.map_key,
            &run.difficulty_name,
            run.mythic_tier,
            run.duration_ms,
            updated_at_ms,
        );
    }

    /// 公开纯函数（见 `docs/m12b-spec.md` 第 3 节）。
    pub fn push_key_sample(
        &mut self,
        map_key: &str,
        difficulty_name: &str,
        mythic_tier: i32,
        duration_ms: u64,
        updated_at_ms: i64,
    ) {
        if !(MIN_RUN_DURATION_MS..=MAX_RUN_DURATION_MS).contains(&duration_ms) || map_key.is_empty()
        {
            return;
        }
        if let Some(rec) = self.records.iter_mut().find(|r| {
            r.map_key == map_key
                && r.difficulty_name == difficulty_name
                && r.mythic_tier == mythic_tier
        }) {
            rec.samples_ms.push(duration_ms);
            if rec.samples_ms.len() > MAX_CALIBRATION_SAMPLES {
                let excess = rec.samples_ms.len() - MAX_CALIBRATION_SAMPLES;
                rec.samples_ms.drain(..excess);
            }
            rec.updated_at_ms = updated_at_ms;
            return;
        }
        self.records.push(CalibrationRecord {
            map_key: map_key.to_owned(),
            difficulty_name: difficulty_name.to_owned(),
            mythic_tier,
            samples_ms: vec![duration_ms],
            updated_at_ms,
        });
    }

    /// 公开纯函数（见 `docs/m12b-spec.md` 第 3 节）。
    /// 返回所有记录合计的样本条数。
    pub fn total_samples(&self) -> usize {
        self.records.iter().map(|r| r.samples_ms.len()).sum()
    }
}

/// 样本中位数毫秒数。
pub fn median_ms(samples: &[u64]) -> Option<u64> {
    if samples.is_empty() {
        return None;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        Some(sorted[mid])
    } else {
        Some(((u128::from(sorted[mid - 1]) + u128::from(sorted[mid])) / 2) as u64)
    }
}

/// 样本平均值毫秒数。
pub fn mean_ms(samples: &[u64]) -> Option<u64> {
    if samples.is_empty() {
        return None;
    }
    let sum: u128 = samples.iter().map(|v| u128::from(*v)).sum();
    Some((sum / samples.len() as u128) as u64)
}

/// 推荐排序模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
/// 公开类型（见 `docs/m12b-spec.md`）。
pub enum RecommendMode {
    /// 单位时间效率（收益 / 有效耗时）。
    Efficiency,
    /// 固定时长内完整通关收益。
    Fixed,
}

/// 推荐收益指标。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
/// 公开类型（见 `docs/m12b-spec.md`）。
pub enum RecommendMetric {
    /// 按经验收益排序。
    Xp,
    /// 按金币收益排序。
    Gold,
}

/// 推荐排序参数（已由 app 校验范围）。
#[derive(Debug, Clone, Copy, PartialEq)]
/// 公开类型（见 `docs/m12b-spec.md`）。
pub struct RecommendParams {
    /// 推荐排序模式。
    pub mode: RecommendMode,
    /// 推荐收益指标（经验或金币）。
    pub metric: RecommendMetric,
    /// 固定时长模式的窗口秒数。
    pub fixed_secs: u32,
    /// 地图尚未校准时使用的默认耗时秒数。
    pub default_duration_secs: u32,
}

impl Default for RecommendParams {
    fn default() -> Self {
        Self {
            mode: RecommendMode::Efficiency,
            metric: RecommendMetric::Xp,
            fixed_secs: 3600,
            default_duration_secs: 120,
        }
    }
}

/// 单张地图参与排序的输入。
#[derive(Debug, Clone, PartialEq, Eq)]
/// 公开类型（见 `docs/m12b-spec.md`）。
pub struct MapRankInput {
    /// 地图资产键。
    pub map_key: String,
    /// 是否满足全部推荐门槛（前置精确解锁、可用、材料足额等）。
    pub eligible: bool,
    /// 单局经验收益口径值（是否含 `xp_gain` 由调用方决定并注明）。
    pub xp_per_run: i64,
    /// 单局金币收益（未知时为 0）。
    pub gold_per_run: i64,
    /// 实测耗时中位数毫秒（有有效样本时提供）。
    pub median_duration_ms: Option<u64>,
    /// 实测样本均值毫秒数。
    pub avg_duration_ms: Option<u64>,
    /// 有效实测样本数。
    pub sample_count: usize,
}

/// 排序计算结果（不含展示元数据，app 按 `map_key` 关联回完整地图 JSON）。
#[derive(Debug, Clone, PartialEq, Serialize)]
/// 公开类型（见 `docs/m12b-spec.md`）。
pub struct RankedMap {
    /// 地图资产键。
    pub map_key: String,
    /// 是否满足全部推荐门槛（前置精确解锁、可用、材料足额等）。
    pub eligible: bool,
    /// 是否使用了实测校准耗时（false 表示使用默认标称耗时回退）。
    pub calibrated: bool,
    /// 本次效率计算采用的实际耗时毫秒数。
    pub effective_duration_ms: u64,
    /// 实测样本均值毫秒数。
    pub avg_duration_ms: Option<u64>,
    /// 有效实测样本数。
    pub sample_count: usize,
    /// 按有效耗时折算每小时可完整通关局数。
    pub runs_per_hour: f64,
    /// 单位时间经验效率（每小时经验）。
    pub xp_per_hour: i64,
    /// 单位时间金币效率（每小时金币）。
    pub gold_per_hour: i64,
    /// 固定时长窗口内可完整通关的局数。
    pub complete_runs_in_fixed: u64,
    /// 固定时长窗口内完整通关折算的经验收益。
    pub xp_in_fixed: i64,
    /// 固定时长窗口内完整通关折算的金币收益。
    pub gold_in_fixed: i64,
}

fn duration_metrics(input: &MapRankInput, default_secs: u32) -> (bool, u64) {
    match input.median_duration_ms {
        Some(ms) if ms > 0 => (true, ms),
        _ => (false, u64::from(default_secs.max(1)) * 1000),
    }
}

fn per_hour(per_run: i64, duration_ms: u64) -> i64 {
    if per_run <= 0 || duration_ms == 0 {
        return 0;
    }
    let value = (per_run as f64) * 3_600_000.0 / (duration_ms as f64);
    round_to_i64(value, 0.0)
}

fn in_fixed_window(per_run: i64, duration_ms: u64, fixed_secs: u32) -> (u64, i64) {
    if duration_ms == 0 || fixed_secs == 0 {
        return (0, 0);
    }
    let window_ms = u64::from(fixed_secs) * 1000;
    let runs = window_ms / duration_ms;
    let total = per_run
        .max(0)
        .saturating_mul(runs.min(i64::MAX as u64) as i64);
    (runs, total)
}

/// 计算并排序地图推荐结果（`eligible` 优先，再按所选模式/指标降序，同分按 `map_key` 升序）。
pub fn rank_maps(inputs: &[MapRankInput], params: &RecommendParams) -> Vec<RankedMap> {
    let mut out: Vec<RankedMap> = inputs
        .iter()
        .map(|input| {
            let (calibrated, duration_ms) = duration_metrics(input, params.default_duration_secs);
            let runs_per_hour = if duration_ms > 0 {
                3_600_000.0 / duration_ms as f64
            } else {
                0.0
            };
            let (xp_per_hour, gold_per_hour) = (
                per_hour(input.xp_per_run, duration_ms),
                per_hour(input.gold_per_run, duration_ms),
            );
            let (xp_runs, xp_in_fixed) =
                in_fixed_window(input.xp_per_run, duration_ms, params.fixed_secs);
            let (_, gold_in_fixed) =
                in_fixed_window(input.gold_per_run, duration_ms, params.fixed_secs);
            RankedMap {
                map_key: input.map_key.clone(),
                eligible: input.eligible,
                calibrated,
                effective_duration_ms: duration_ms,
                avg_duration_ms: input.avg_duration_ms,
                sample_count: input.sample_count,
                runs_per_hour,
                xp_per_hour,
                gold_per_hour,
                complete_runs_in_fixed: xp_runs,
                xp_in_fixed,
                gold_in_fixed,
            }
        })
        .collect();

    out.sort_by(|a, b| {
        b.eligible.cmp(&a.eligible).then_with(|| {
            let primary = match (params.mode, params.metric) {
                (RecommendMode::Efficiency, RecommendMetric::Xp) => {
                    b.xp_per_hour.cmp(&a.xp_per_hour)
                }
                (RecommendMode::Efficiency, RecommendMetric::Gold) => {
                    b.gold_per_hour.cmp(&a.gold_per_hour)
                }
                (RecommendMode::Fixed, RecommendMetric::Xp) => b.xp_in_fixed.cmp(&a.xp_in_fixed),
                (RecommendMode::Fixed, RecommendMetric::Gold) => {
                    b.gold_in_fixed.cmp(&a.gold_in_fixed)
                }
            };
            primary.then_with(|| a.map_key.cmp(&b.map_key))
        })
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_xp_config() -> XpConfig {
        XpConfig {
            mobs_l1: 2,
            mobs_l5: 35,
            mobs_l15: 900,
            mobs_l50: 20_000,
            mobs_max: 50_000,
            max_player_level: 70,
            xp_per_base_health: 1.0,
            xp_per_level_scale: 0.1,
            xp_zero_under_level: 10,
        }
    }

    #[test]
    fn xp_knots_match_spike_numbers() {
        let cfg = sample_xp_config();
        assert_eq!(base_xp(&cfg, 1), 100);
        assert_eq!(base_xp(&cfg, 5), 140);
        assert_eq!(base_xp(&cfg, 15), 240);
        assert_eq!(base_xp(&cfg, 50), 590);
        assert_eq!(xp_to_next(&cfg, 1), 200);
        assert_eq!(xp_to_next(&cfg, 2), 450);
        assert_eq!(xp_to_next(&cfg, 5), 4_900);
        assert_eq!(xp_to_next(&cfg, 70), 0);
        assert_eq!(xp_to_next(&cfg, 71), 0);
        // level 0 钳制不为负
        assert!(base_xp(&cfg, 0) >= 1);
        assert!(xp_to_next(&cfg, -3) >= 1);
    }

    #[test]
    fn non_plan_mob_xp_applies_level_and_bonus_factors() {
        let mut cfg = sample_xp_config();
        // level=10 时 scale_f32 = 9*0.1f32 ≈ 0.9，baseInt ≈ 200*1.9 = 380；与玩家同等级 levelFactor = 1
        let v_eq = non_plan_mob_xp(&cfg, 200, 10, 10, 0.0, 1.0);
        assert_eq!(v_eq, 380);

        cfg.xp_per_level_scale = 0.0;
        // scale = 0：baseInt = hp*1.0 = 200；等级差 0 → levelFactor = 10/10 = 1.0
        let base = non_plan_mob_xp(&cfg, 200, 10, 10, 0.0, 1.0);
        assert_eq!(base, 200);
        // 经验加成 +50% 与地图倍率 2.0 → 200*1.5*2 = 600
        assert_eq!(non_plan_mob_xp(&cfg, 200, 10, 10, 0.5, 2.0), 600);
        // 玩家远高于怪（等级差超过 Z）→ levelFactor = 0，最低钳制为 1
        assert_eq!(non_plan_mob_xp(&cfg, 200, 1, 70, 0.0, 1.0), 1);
        // Z = 0 时 levelFactor 保护为 1.0
        cfg.xp_zero_under_level = 0;
        assert_eq!(non_plan_mob_xp(&cfg, 100, 1, 70, 0.0, 1.0), 100);
    }

    #[test]
    fn completion_keys_and_masks_are_ordinal() {
        let mut set = HashSet::new();
        let sep = "<sep>";
        set.insert("Beach1".to_owned());
        set.insert("Cave1<sep>Nightmare".to_string());
        assert!(exact_completed(&set, "Beach1", "Normal", "Normal", sep));
        assert!(!exact_completed(&set, "Beach1", "Nightmare", "Normal", sep));
        assert!(exact_completed(&set, "Cave1", "Nightmare", "Normal", sep));
        assert!(any_diff_completed(&set, "Beach1", sep));
        assert!(any_diff_completed(&set, "Cave1", sep));
        assert!(!any_diff_completed(&set, "cave1", sep)); // 大小写敏感
        assert_eq!(entry_mask_bit(0), 1);
        assert_eq!(entry_mask_bit(2), 4);
        assert_eq!(entry_mask_bit(40), 0);
        assert!(entry_requirement_matches(-1, 1));
        assert!(entry_requirement_matches(2, 2));
        assert!(!entry_requirement_matches(1, 2));
        assert!(!entry_requirement_matches(-1, 0));
    }

    fn drop_item(asset: &str, cat: ItemCategory, qty: i64, uid: Option<&str>) -> ObservedDropInput {
        ObservedDropInput {
            asset: asset.to_owned(),
            category: cat,
            rarity_name: Some("Legendary".to_owned()),
            qty,
            uid: uid.map(str::to_owned),
            is_minion: false,
        }
    }

    #[test]
    fn drop_tracker_ignores_baseline_and_transfers() {
        let mut t = DropTracker::new();
        assert_eq!(t.state(), DropTrackerState::Idle);
        let baseline = vec![
            drop_item("SwordA", ItemCategory::Equipment, 1, Some("uid-1")),
            drop_item("GoldOre", ItemCategory::Material, 100, None),
        ];
        t.start(&baseline, 1000);

        // 搬运 uid-1 从背包到穿戴再到仓库，净材料不变：不产生任何新增
        t.observe(
            &[
                drop_item("SwordA", ItemCategory::Equipment, 1, Some("uid-1")),
                drop_item("GoldOre", ItemCategory::Material, 100, None),
            ],
            2000,
        );
        let s = t.summary();
        assert_eq!(s.total_gained_uids, 0);
        assert_eq!(s.asset_rows.len(), 0);

        // 新掉落一件 uid-2，并搬回仓库/背包几次
        t.observe(
            &[
                drop_item("SwordA", ItemCategory::Equipment, 1, Some("uid-2")),
                drop_item("SwordA", ItemCategory::Equipment, 1, Some("uid-1")),
                drop_item("GoldOre", ItemCategory::Material, 120, None),
            ],
            3000,
        );
        t.observe(
            &[
                drop_item("SwordA", ItemCategory::Equipment, 1, Some("uid-2")),
                drop_item("GoldOre", ItemCategory::Material, 120, None),
            ],
            4000,
        );
        let s = t.summary();
        assert_eq!(s.total_gained_uids, 1);
        assert_eq!(s.total_held_uids, 1);
        let uid_row = s
            .asset_rows
            .iter()
            .find(|r| r.mode == "uid")
            .expect("uid row");
        assert_eq!(uid_row.gained, 1);
        assert_eq!(uid_row.held_or_current, 1);
        let mat_row = s
            .asset_rows
            .iter()
            .find(|r| r.asset == "GoldOre")
            .expect("mat row");
        assert_eq!(mat_row.mode, "net");
        assert_eq!(mat_row.gained, 20); // 120 - 100
        assert_eq!(mat_row.net_change, 20);

        // 卖出新装备（uid-2 消失），累计获得保持 1，仍持有降为 0；同 uid 重现仍不重复计累计获得
        t.observe(&[], 5000);
        let s = t.summary();
        assert_eq!(s.total_gained_uids, 1);
        assert_eq!(s.total_held_uids, 0);
        assert_eq!(
            s.asset_rows
                .iter()
                .find(|r| r.mode == "uid")
                .unwrap()
                .held_or_current,
            0
        );

        // 材料被消耗到基线以下 → 净留存新增归零，net_change 为负
        t.observe(
            &[drop_item("GoldOre", ItemCategory::Material, 40, None)],
            6000,
        );
        let s = t.summary();
        let mat_row = s.asset_rows.iter().find(|r| r.asset == "GoldOre").unwrap();
        assert_eq!(mat_row.gained, 0);
        assert_eq!(mat_row.net_change, -60);

        // 暂停后不再更新；重置基线后把当前材料 40 当新基线
        t.stop();
        t.observe(&[drop_item("Gem", ItemCategory::Gem, 5, None)], 7000);
        assert_eq!(t.summary().state, DropTrackerState::Stopped);
        assert_eq!(t.summary().samples_count, 5);
        t.reset_baseline(&[drop_item("Gem", ItemCategory::Gem, 5, None)], 8000);
        t.observe(&[drop_item("Gem", ItemCategory::Gem, 8, None)], 9000);
        let s = t.summary();
        assert_eq!(s.state, DropTrackerState::Running);
        assert_eq!(s.total_gained_uids, 0);
        assert_eq!(s.asset_rows[0].asset, "Gem");
        assert_eq!(s.asset_rows[0].gained, 3);
    }

    fn sig(map: &str, run_active: Option<bool>, completion: Option<bool>) -> RunSignal {
        RunSignal {
            area: Some("Combat".to_owned()),
            game_state: Some("Playing".to_owned()),
            map_key: Some(map.to_owned()),
            map_loaded: Some(true),
            run_active,
            completion_shown: completion,
            difficulty_name: "Normal".to_owned(),
            mythic_tier: 0,
        }
    }

    #[test]
    fn run_timer_emits_once_and_handles_tearing_and_cut() {
        let mut timer = RunTimer::new();
        assert!(
            timer
                .tick(1_000, &sig("M1", Some(false), Some(false)))
                .is_none()
        );
        assert!(
            timer
                .tick(2_000, &sig("M1", Some(true), Some(false)))
                .is_none()
        );
        assert!(timer.is_tracking());

        // 完成界面连续多轮只产出一次样本（时长 60s）
        let done = timer.tick(62_000, &sig("M1", Some(true), Some(true)));
        assert_eq!(done.map(|d| d.duration_ms), Some(60_000));
        assert!(
            timer
                .tick(63_000, &sig("M1", Some(true), Some(true)))
                .is_none()
        );
        assert!(
            timer
                .tick(64_000, &sig("M1", Some(true), Some(false)))
                .is_none()
        );

        // cooldown 未解除时不重开同一图；回到非战斗区后解除去抖
        assert!(
            timer
                .tick(80_000, &sig("M1", Some(true), Some(false)))
                .is_none()
        );
        assert!(!timer.is_tracking());
        let mut town = sig("M1", Some(false), Some(false));
        town.area = Some("Town".to_owned());
        assert!(timer.tick(90_000, &town).is_none());
        assert!(
            timer
                .tick(100_000, &sig("M1", Some(true), Some(false)))
                .is_none()
        );
        assert!(timer.is_tracking());
        // 中途切到 M2：丢弃 M1 不完整计时并以 M2 起点计时
        assert!(
            timer
                .tick(110_000, &sig("M2", Some(true), Some(false)))
                .is_none()
        );
        let done_m2 = timer
            .tick(160_000, &sig("M2", Some(false), Some(false)))
            .unwrap();
        assert_eq!(done_m2.map_key, "M2");
        assert_eq!(done_m2.duration_ms, 50_000);

        // 超短与超长样本被丢弃；area=None 时不误结束也不误开始
        let mut t2 = RunTimer::new();
        assert!(
            t2.tick(1_000_000, &sig("M", Some(true), Some(false)))
                .is_none()
        );
        let mut unknown = sig("M", Some(true), Some(false));
        unknown.area = None;
        assert!(t2.tick(1_002_000, &unknown).is_none());
        assert!(t2.is_tracking());
        assert!(
            t2.tick(1_003_000, &sig("M", Some(false), Some(false)))
                .is_none()
        ); // 仅 3s < 5s

        let mut t3 = RunTimer::new();
        assert!(t3.tick(0, &sig("M", Some(true), Some(false))).is_none());
        assert!(
            t3.tick(
                MAX_RUN_DURATION_MS + 10,
                &sig("M", Some(false), Some(false))
            )
            .is_none()
        );
    }

    #[test]
    fn calibration_fifo_median_and_ranking_modes() {
        let mut cal = CalibrationFile::new("abc".to_owned(), Some("1".to_owned()));
        assert!(cal.matches_source("abc", &Some("1".to_owned())));
        assert!(!cal.matches_source("def", &Some("1".to_owned())));

        for i in 1..=35_u64 {
            cal.push_key_sample("A", "Normal", 0, i * 10_000, i as i64);
        }
        let rec = cal.find("A", "Normal", 0).unwrap();
        assert_eq!(rec.samples_ms.len(), MAX_CALIBRATION_SAMPLES);
        assert_eq!(rec.samples_ms.first().copied(), Some(60_000));
        assert_eq!(median_ms(&rec.samples_ms), Some(205_000)); // 最近 30 个为 60..350k 步长 10k，中位 (200k+210k)/2
        assert_eq!(median_ms(&[30_000, 10_000, 20_000]), Some(20_000));
        assert_eq!(mean_ms(&[10_000, 20_000]), Some(15_000));

        // 用 A 中位耗时构造排序：A 单局经验 1000 耗时 180s，B 单局经验 800 耗时 60s
        let inputs = vec![
            MapRankInput {
                map_key: "A".to_owned(),
                eligible: true,
                xp_per_run: 1_000,
                gold_per_run: 50,
                median_duration_ms: Some(180_000),
                avg_duration_ms: Some(185_000),
                sample_count: 5,
            },
            MapRankInput {
                map_key: "B".to_owned(),
                eligible: true,
                xp_per_run: 800,
                gold_per_run: 10,
                median_duration_ms: None,
                avg_duration_ms: None,
                sample_count: 0,
            },
        ];
        let mut params = RecommendParams {
            default_duration_secs: 60,
            ..RecommendParams::default()
        };
        let eff = rank_maps(&inputs, &params);
        assert!(eff[0].map_key == "B"); // B: 800/min=48000/h 或 800*60/h; A: 1000/180s=20k/h
        assert!(!eff[0].calibrated); // B 未校准
        assert_eq!(eff[0].effective_duration_ms, 60_000);
        assert!(eff[1].calibrated);

        params.mode = RecommendMode::Fixed;
        params.fixed_secs = 3600;
        // 固定 1 小时：B 可跑 60 局 × 800 = 48000；A 可跑 20 局 × 1000 = 20000，B 仍更高
        let fixed = rank_maps(&inputs, &params);
        assert_eq!(fixed[0].complete_runs_in_fixed, 60);
        assert_eq!(fixed[0].xp_in_fixed, 48_000);

        // 若 A 耗时 20s、B 耗时 90s，固定时长折算偏 A 的短局多跑；此处构造 C 单局极高收益验证模式差异
        let inputs2 = vec![
            MapRankInput {
                map_key: "Short".to_owned(),
                eligible: true,
                xp_per_run: 100,
                gold_per_run: 1,
                median_duration_ms: Some(10_000),
                avg_duration_ms: None,
                sample_count: 3,
            },
            MapRankInput {
                map_key: "Long".to_owned(),
                eligible: true,
                xp_per_run: 1_000,
                gold_per_run: 1,
                median_duration_ms: Some(60_000),
                avg_duration_ms: None,
                sample_count: 3,
            },
        ];
        // Efficiency 指标：Short 100/10s = 36000/h > Long 1000/60s = 60000/h? 60000 > 36000，Long 更高
        params.mode = RecommendMode::Efficiency;
        assert_eq!(rank_maps(&inputs2, &params)[0].map_key, "Long");
        // Fixed 60s：Short 跑 6 局 = 600 < Long 1 局 1000，还是 Long 高；改成 fixed_secs=50 时 Short 5局=500 vs Long 0局=0 → Short 第一
        params.mode = RecommendMode::Fixed;
        params.fixed_secs = 50;
        assert_eq!(rank_maps(&inputs2, &params)[0].map_key, "Short");

        // 不可推荐地图排在后面，即使收益更高
        let mut inelig = inputs2.clone();
        inelig[0].eligible = false;
        inelig[0].xp_per_run = 999_999;
        assert_eq!(rank_maps(&inelig, &params)[0].map_key, "Long");
    }
}
