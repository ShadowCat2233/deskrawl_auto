//! M12b 累计掉落统计与刷图推荐的只读采集（`docs/m12b-spec.md` 第 2 节）。
//!
//! 识别阶段按未混淆类型名/字段名、枚举常量、方法签名与机器码行为定位布局，分隔标记从
//! 磁盘方法引用的字符串字面量动态提取。运行时全部经只读句柄读取，不调用游戏函数、不写内存；
//! 非致命读取异常记入 `FarmSample.issues`（不含内存地址），进程退出向上返回 `ProcessExited`。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use deskrawl_core::farm_stats::{
    XpConfig, any_diff_completed, entry_mask_bit, entry_requirement_matches, exact_completed,
    xp_to_next,
};
use iced_x86::{Decoder, DecoderOptions, Instruction, MemorySize, Mnemonic, OpKind, Register};
use serde::Serialize;

use crate::auxiliary::aux;
use crate::error::GameError;
use crate::game_state::GameStatus;
use crate::il2cpp::{RuntimeClass, RuntimeOffsets, read_class};
use crate::model::{FieldInfo, GameModel, MethodInfo};
use crate::obscured;
use crate::pe::PeImage;
use crate::process::{MemoryReader, read_bytes, read_u32, read_u64};

const WHAT: &str = "刷图统计与推荐";
const INT32: &str = "System.Int32";
const INT64: &str = "System.Int64";
const SINGLE: &str = "System.Single";
const BOOLEAN: &str = "System.Boolean";
const STRING: &str = "System.String";
const HASHSET_STR: &str = "System.Collections.Generic.HashSet<System.String>";
const ITEMS_DICT: &str = "System.Collections.Generic.Dictionary<System.String, ItemData>";
const MAT_DICT: &str = "System.Collections.Generic.Dictionary<ItemData, System.Int32>";
const WEAR_ITEM_DICT: &str = "System.Collections.Generic.Dictionary<EquipSlotId, ItemData>";
const WEAR_UID_DICT: &str = "System.Collections.Generic.Dictionary<EquipSlotId, System.String>";
const METADATA_IMAGE: &str = "Assembly-CSharp.dll";
const USAGE_STRING_LITERAL: u64 = 5;
const CODE_WINDOW: u64 = 0x2000;
const MAX_CODE_INSTRUCTIONS: usize = 4000;
const MAX_STRING_CHARS: u64 = 512;
const MAX_ARRAY_LEN: u64 = 100_000;
const MAX_MAPS: u64 = 4096;
const MAX_MAP_REQUIREMENTS: u64 = 1024;
const MAX_DICT_ENTRIES: u64 = 100_000;
const MAX_HASHSET_BYTES: u64 = 32 * 1024 * 1024;
const MAX_LOG_ITEMS: i32 = 1000;
const MAX_MYTHIC_TIER_SCAN: i32 = 100;

// ---- 对外输出类型 ----

/// 全容器扁平观测物品条目（实例单件带 `uid`，材料字典与合并格子堆叠不带 `uid`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FarmObservedItem {
    /// 物品定义资源名。
    pub asset: String,
    /// `ItemData.Type` 枚举整数值。
    pub item_type: i32,
    /// `ItemData.EquipSlot` 枚举整数值（无该字段时为 0）。
    pub equip_slot: i32,
    /// `ItemData.Rarity` 枚举整数值。
    pub rarity: i32,
    /// 数量（正数）。
    pub qty: i64,
    /// 实例唯一 ID（仅未合并的单件穿戴物品携带）。
    pub uid: Option<String>,
    /// 是否属于仆从装备。
    pub is_minion: bool,
}

/// 当前局已物化计划收益摘要（`RunPlan` 与当前地图匹配时存在）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ActiveRunSummary {
    /// 计划对应地图资产键。
    pub map_key: String,
    /// 计划怪物物化经验合计（未乘任何加成）。
    pub planned_xp: i64,
    /// 计划波次金币合计。
    pub planned_gold: i64,
    /// 计划波次药水充能合计。
    pub potion_charges: i64,
}

/// 一条入场材料需求视图（已按当前难度掩码过滤）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FarmRequirementView {
    /// 材料资源名（未匹配到字典资源名时为 `None`）。
    pub item_asset: Option<String>,
    /// 需求数量（非负）。
    pub required: i64,
    /// 全容器精确持有量。
    pub owned: i64,
    /// 持有量是否满足需求。
    pub sufficient: bool,
}

/// 单张地图的元数据、解锁与单局经验估算样本。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FarmMapSample {
    /// 完整地图资产键（SSO 名字不可读时为 `None`）。
    pub map_key: Option<String>,
    /// 去掉末尾数字的地图资产键（供本地化名称查找）。
    pub name_key: String,
    /// `CombatMapType` 枚举常量名。
    pub map_type: Option<String>,
    /// `MapType` 原始整数值。
    pub map_type_value: i32,
    /// 是否神话地图。
    pub is_mythic_map: bool,
    /// 推荐使用的默认神话层（非神话图为 0）。
    pub mythic_tier: i32,
    /// 神话层解锁上限（非神话图或分隔标记不可用时为 `None`）。
    pub mythic_max_unlocked_tier: Option<i32>,
    /// 敌人最低等级。
    pub enemy_min_level: i32,
    /// 敌人最高等级。
    pub enemy_max_level: i32,
    /// 标称遭遇数上限。
    pub max_encounters: i32,
    /// 前置地图在当前难度已完成（无前置恒真）。
    pub prereq_exact: bool,
    /// 前置地图在任意难度已完成（界面参考）。
    pub prereq_any: bool,
    /// 地图 `IsUnavailable` 标志（读取异常时为 false 并关闭推荐）。
    pub is_unavailable: bool,
    /// 试玩版锁定（`GameConfig.IsDemo && MapData.IsLockedInDemo`）。
    pub is_locked_in_demo: bool,
    /// 是否为限时活动/世界首领（开放窗口不外部重算）。
    pub time_gate_unknown: bool,
    /// 当前难度是否达到神话地图最低难度要求。
    pub mythic_min_diff_ok: bool,
    /// 当前难度入场材料是否全部满足。
    pub material_ok: bool,
    /// 是否满足刷图推荐候选资格。
    pub eligible: bool,
    /// 入场材料需求列表。
    pub requirements: Vec<FarmRequirementView>,
    /// 当前难度基础倍率叠加默认神话层加成后的地图经验倍率（f32）。
    pub exp_multiplier_at_default_tier: f32,
    /// 非计划经验估算口径（`encounter_template` 或 `level_formula`）。
    pub xp_basis: String,
    /// 未乘角色经验加成的单局非计划经验估算值。
    pub xp_estimate_without_bonus: i64,
    /// 估算每局击杀怪数（诊断用）。
    pub pool_mobs_per_run: f64,
}

/// 游戏处置通知缓冲区的类别计数（不读取条目文本字段）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FarmLogCounts {
    /// 当前缓冲区总条数。
    pub total_size: i64,
    /// 物品获得提示条数。
    pub item_acquired: i64,
    /// 物品处置提示条数。
    pub item_disposed: i64,
    /// 物品丢失提示条数。
    pub item_lost: i64,
}

/// 一轮刷图统计与推荐所需的全部只读观测。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FarmSample {
    /// 离线布局识别是否成功。
    pub layout_ok: bool,
    /// 非致命中文提示（不含地址）。
    pub issues: Vec<String>,
    /// 当前区域枚举常量名。
    pub area: Option<String>,
    /// 游戏状态枚举常量名。
    pub game_state: Option<String>,
    /// 角色模式枚举常量名。
    pub character_mode: Option<String>,
    /// 地图是否加载完成。
    pub map_loaded: Option<bool>,
    /// 是否处于一局进行中。
    pub gm_run_active: Option<bool>,
    /// 结算完成界面是否展示。
    pub completion_shown: Option<bool>,
    /// 当前激活地图资产键。
    pub map_key: Option<String>,
    /// 当前角色等级。
    pub level: Option<i32>,
    /// 当前等级内经验。
    pub current_xp: Option<i64>,
    /// 满级等级上限（无经验配置时为 0）。
    pub max_level: i32,
    /// 升级所需经验（满级为 0）。
    pub xp_to_next: Option<i64>,
    /// 经验配置参数。
    pub xp_config: Option<XpConfig>,
    /// 当前难度枚举整数值（未知时为负）。
    pub difficulty_value: i32,
    /// 当前难度枚举常量名。
    pub difficulty_name: Option<String>,
    /// 当前难度基础经验倍率。
    pub base_exp_multiplier: f32,
    /// 当前难度每图等级金币加成参数。
    pub gold_bonus_per_map_level: f32,
    /// 当前难度每图等级掉落加成参数。
    pub loot_bonus_per_map_level: f32,
    /// 神话地图最低难度枚举整数值。
    pub min_mythic_difficulty: i32,
    /// 神话地图最低难度枚举常量名。
    pub min_mythic_difficulty_name: Option<String>,
    /// 是否试玩版。
    pub is_demo: bool,
    /// 当前局计划收益摘要。
    pub active_run: Option<ActiveRunSummary>,
    /// 全容器观测物品列表。
    pub observed_items: Vec<FarmObservedItem>,
    /// 通知缓冲区类别计数。
    pub log_counts: Option<FarmLogCounts>,
    /// 全地图元数据与推荐状态。
    pub maps: Vec<FarmMapSample>,
}

impl Default for FarmSample {
    fn default() -> Self {
        Self {
            layout_ok: true,
            issues: Vec::new(),
            area: None,
            game_state: None,
            character_mode: None,
            map_loaded: None,
            gm_run_active: None,
            completion_shown: None,
            map_key: None,
            level: None,
            current_xp: None,
            max_level: 0,
            xp_to_next: None,
            xp_config: None,
            difficulty_value: -1,
            difficulty_name: None,
            base_exp_multiplier: 1.0,
            gold_bonus_per_map_level: 0.0,
            loot_bonus_per_map_level: 0.0,
            min_mythic_difficulty: 0,
            min_mythic_difficulty_name: None,
            is_demo: false,
            active_run: None,
            observed_items: Vec::new(),
            log_counts: None,
            maps: Vec::new(),
        }
    }
}

// ---- 布局结构 ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FieldLoc {
    offset: u64,
    size: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClassExpect {
    name: String,
    namespace: String,
    token: u32,
}

impl ClassExpect {
    fn matches(&self, class: &RuntimeClass) -> bool {
        self.name == class.name && self.namespace == class.namespace && self.token == class.token
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClassCheck {
    expect: ClassExpect,
    allow_subclass: bool,
    fields: Vec<(String, u64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SingletonSpec {
    slots: Vec<u64>,
    class: ClassExpect,
    static_field_offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StaticClassSpec {
    slots: Vec<u64>,
    class: ClassExpect,
    field_offset: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ObscuredSpec {
    field_offset: u64,
    rel_hash: u64,
    rel_hidden: u64,
    rel_key: u64,
    size: u64,
}

#[derive(Debug, Clone, Copy)]
struct DictOffsets {
    entries: u64,
    count: u64,
    stride: u64,
    next: usize,
    key: usize,
    value: usize,
}

#[derive(Debug, Default)]
pub(crate) struct FarmCaches {
    verified_classes: Mutex<HashMap<u64, ()>>,
    dict_layouts: Mutex<HashMap<u64, DictOffsets>>,
    name_offset: Mutex<Option<u64>>,
}

impl FarmCaches {
    fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfigLayout {
    mobs_l1: u64,
    mobs_l5: u64,
    mobs_l15: u64,
    mobs_l50: u64,
    mobs_max: u64,
    max_player_level: u64,
    xp_per_base_health: u64,
    xp_per_level_scale: u64,
    xp_zero_under_level: u64,
    is_demo: u64,
    difficulty_tiers: u64,
    min_mythic_difficulty: u64,
    check: ClassCheck,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TierLayout {
    difficulty: u64,
    exp_mult: u64,
    gold_bonus: u64,
    loot_bonus: u64,
    check: ClassCheck,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MapSpecLayout {
    prerequisite: u64,
    map_type: FieldLoc,
    map_type_constants: Vec<(String, i64)>,
    enemy_min_level: u64,
    enemy_max_level: u64,
    is_locked_in_demo: u64,
    is_unavailable: u64,
    entry_requirements: u64,
    max_encounters: u64,
    mythic_exp_bonus: u64,
    normal_pool: Option<u64>,
    boss_encounter: Option<u64>,
    check: ClassCheck,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ItemSpecLayout {
    item_type: FieldLoc,
    rarity: FieldLoc,
    equip_slot: Option<FieldLoc>,
    material_value: i32,
    check: ClassCheck,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SlotSpecLayout {
    item: u64,
    count: u64,
    check: ClassCheck,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReqLayout {
    item: u64,
    amount: u64,
    difficulties: u64,
    check: ClassCheck,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RunLayouts {
    map_id: u64,
    waves: u64,
    check_plan: ClassCheck,
    enemies: u64,
    loot: u64,
    check_wave: ClassCheck,
    gold: u64,
    potion: u64,
    check_loot: ClassCheck,
    enemy_count: u64,
    enemy_xp: u64,
    check_enemy: ClassCheck,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EncounterLayouts {
    enemies: u64,
    weight: u64,
    check_enc: ClassCheck,
    count: u64,
    planned_xp: u64,
    check_spawn: ClassCheck,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LogLayout {
    holder_index: u32,
    static_class: StaticClassSpec,
    category_offset: u64,
    acquired_value: i32,
    disposed_value: i32,
    lost_value: i32,
    check_entry: ClassCheck,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SingletonChecks {
    gm: ClassCheck,
    area: ClassCheck,
    save: ClassCheck,
    inv: ClassCheck,
    storage: ClassCheck,
    equip: ClassCheck,
    player: ClassCheck,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FarmLayout {
    gm_index: u32,
    area_index: u32,
    save_index: u32,
    inv_index: u32,
    storage_index: u32,
    equip_index: u32,
    player_index: u32,
    diff_static_index: u32,
    log_holder_index: Option<u32>,
    gm: SingletonSpec,
    area: SingletonSpec,
    save: SingletonSpec,
    inv: SingletonSpec,
    storage: SingletonSpec,
    equip: SingletonSpec,
    player: SingletonSpec,
    checks: SingletonChecks,
    gm_config: u64,
    gm_active_map: u64,
    gm_plan: Option<u64>,
    area_area: FieldLoc,
    area_constants: Vec<(String, i64)>,
    area_maps: u64,
    save_mode: FieldLoc,
    save_mode_constants: Vec<(String, i64)>,
    save_items_dict: u64,
    completed_set: u64,
    diff_sep: String,
    mythic_sep: Option<String>,
    normal_diff_name: String,
    world_diff_constants: Vec<(String, i64)>,
    mask_constants: Vec<(String, i64)>,
    diff_static: StaticClassSpec,
    inv_slots: u64,
    inv_mat_dict: u64,
    storage_slots: u64,
    wear_items_dict: u64,
    wear_uids_dict: u64,
    minion_slot_id: Option<i32>,
    minion_equip_slot_type: Option<i32>,
    level_obs: ObscuredSpec,
    xp_obs: ObscuredSpec,
    config: ConfigLayout,
    tier: TierLayout,
    map: MapSpecLayout,
    item: ItemSpecLayout,
    slot: SlotSpecLayout,
    req: ReqLayout,
    run: Option<RunLayouts>,
    encounters: Option<EncounterLayouts>,
    log: Option<LogLayout>,
    cached_ptr_offset: u64,
    mythic_value: i32,
}

// ---- 运行时类型入口 ----

/// M12b metadata 识别结果（在 `locate` 阶段离线完成）。
#[derive(Debug)]
pub(crate) struct FarmTypes {
    layout: Result<FarmLayout, String>,
}

impl FarmTypes {
    pub(crate) fn identify(model: &GameModel) -> Self {
        Self {
            layout: identify_layout(model).map_err(|e| reason_of(&e)),
        }
    }

    pub(crate) fn indices(&self) -> Vec<u32> {
        match &self.layout {
            Ok(l) => {
                let mut out = vec![
                    l.gm_index,
                    l.area_index,
                    l.save_index,
                    l.inv_index,
                    l.storage_index,
                    l.equip_index,
                    l.player_index,
                    l.diff_static_index,
                ];
                if let Some(idx) = l.log_holder_index {
                    out.push(idx);
                }
                out
            }
            Err(_) => Vec::new(),
        }
    }

    pub(crate) fn into_runtime(self, slots: impl Fn(u32) -> Option<Vec<u64>>) -> FarmRuntime {
        match self.layout {
            Ok(mut l) => {
                l.gm.slots = slots(l.gm_index).unwrap_or_default();
                l.area.slots = slots(l.area_index).unwrap_or_default();
                l.save.slots = slots(l.save_index).unwrap_or_default();
                l.inv.slots = slots(l.inv_index).unwrap_or_default();
                l.storage.slots = slots(l.storage_index).unwrap_or_default();
                l.equip.slots = slots(l.equip_index).unwrap_or_default();
                l.player.slots = slots(l.player_index).unwrap_or_default();
                l.diff_static.slots = slots(l.diff_static_index).unwrap_or_default();
                if let Some(log) = l.log.as_mut() {
                    log.static_class.slots = slots(log.holder_index).unwrap_or_default();
                }
                FarmRuntime {
                    layout: Ok(l),
                    caches: FarmCaches::default(),
                }
            }
            Err(e) => FarmRuntime {
                layout: Err(e),
                caches: FarmCaches::default(),
            },
        }
    }
}

/// 绑定 `GameConnection` 的 M12b 只读采集器。
#[derive(Debug)]
pub(crate) struct FarmRuntime {
    layout: Result<FarmLayout, String>,
    caches: FarmCaches,
}

impl FarmRuntime {
    pub(crate) fn read(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        offsets: &RuntimeOffsets,
        status: &GameStatus,
    ) -> Result<FarmSample, GameError> {
        match &self.layout {
            Ok(layout) => read_farm(mem, offsets, status, layout, &self.caches),
            Err(detail) => Ok(FarmSample {
                layout_ok: false,
                issues: vec![detail.clone()],
                ..FarmSample::default()
            }),
        }
    }

    /// 只读当前激活地图的原生资产键：复用已验证/缓存的 `m_CachedPtr` SSO 名称偏移，
    /// 并要求该名称属于当前全地图资产名集合（不属于时视为非有效地图资产键返回 `None`）。
    pub(crate) fn active_map_asset_key(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        offsets: &RuntimeOffsets,
    ) -> Result<Option<String>, GameError> {
        let layout = self
            .layout
            .as_ref()
            .map_err(|detail| aux(WHAT, detail.clone()))?;
        let gm_obj = singleton_object(mem, offsets, &layout.gm, &layout.checks.gm)?;
        let area_obj = singleton_object(mem, offsets, &layout.area, &layout.checks.area)?;
        if gm_obj == 0 || area_obj == 0 {
            return Ok(None);
        }
        let map_ptrs: Vec<u64> = match area_obj {
            0 => Vec::new(),
            _ => {
                let arr_ptr = read_u64_at(mem, area_obj + layout.area_maps)?;
                read_ref_array(mem, offsets, arr_ptr, MAX_MAPS)?
                    .into_iter()
                    .filter(|p| *p != 0)
                    .collect()
            }
        };
        if map_ptrs.is_empty() {
            return Ok(None);
        }
        let mut name_off = *FarmCaches::lock(&self.caches.name_offset);
        let mut map_names: HashMap<u64, Option<String>> = HashMap::new();
        if let Some(off) = name_off {
            for m in &map_ptrs {
                if let Some(n) = map_native_name(mem, Some(off), layout.cached_ptr_offset, *m)? {
                    map_names.insert(*m, Some(n));
                }
            }
            if map_names.is_empty() {
                FarmCaches::lock(&self.caches.name_offset).take();
                name_off = None;
            }
        }
        if name_off.is_none()
            && let Some(off) = detect_name_offset(mem, offsets, layout, &map_ptrs, &self.caches)?
        {
            *FarmCaches::lock(&self.caches.name_offset) = Some(off);
            name_off = Some(off);
            for m in &map_ptrs {
                if let Some(n) = map_native_name(mem, Some(off), layout.cached_ptr_offset, *m)? {
                    map_names.insert(*m, Some(n));
                }
            }
        }
        let Some(name_off) = name_off else {
            return Ok(None);
        };
        let active_obj = read_u64_at(mem, gm_obj + layout.gm_active_map)?;
        let Some(active_name) =
            map_native_name(mem, Some(name_off), layout.cached_ptr_offset, active_obj)?
        else {
            return Ok(None);
        };
        let in_set = map_names
            .values()
            .any(|n| n.as_deref() == Some(active_name.as_str()));
        Ok(in_set.then_some(active_name))
    }
}

fn reason_of(err: &GameError) -> String {
    match err {
        GameError::AuxiliaryType { reason, .. } => reason.clone(),
        other => other.to_string(),
    }
}

fn invalid(text: impl Into<String>) -> GameError {
    aux(WHAT, text.into())
}

// ---- 机器码静态识别 ----

#[derive(Debug, Default)]
pub(crate) struct MethodCode {
    pub(crate) literals: BTreeSet<u32>,
    pub(crate) calls: BTreeSet<u64>,
    pub(crate) instructions: Vec<Instruction>,
}

fn string_literal_usage(value: u64) -> Option<u32> {
    if value & 1 == 0 || value >> 32 != 0 || value >> 29 != USAGE_STRING_LITERAL {
        return None;
    }
    u32::try_from((value & 0x1FFF_FFFF) >> 1).ok()
}

/// 固定窗口反汇编（不按 `.pdata` 内部片段截断，仅以连续 ≥4 条 `int3` 或窗口尽头终止）。
pub(crate) fn decode_method_window(pe: &PeImage, va: u64) -> Result<MethodCode, GameError> {
    let rva = pe.va_to_rva(va)?;
    let section = pe
        .section_for_rva(rva)
        .ok_or_else(|| invalid("方法代码地址不在任何节内"))?;
    let sec_len = if section.virtual_size == 0 {
        u64::from(section.raw_size)
    } else {
        u64::from(section.raw_size.min(section.virtual_size))
    };
    let avail = sec_len.saturating_sub(u64::from(rva - section.virtual_address));
    let len = avail.min(CODE_WINDOW);
    if len == 0 {
        return Err(invalid("方法代码窗口为空"));
    }
    let code = pe.read_rva(rva, len, "代码")?;
    let mut decoder = Decoder::with_ip(64, code, va, DecoderOptions::NONE);
    let mut insn = Instruction::default();
    let mut out = MethodCode::default();
    let mut int3_run = 0usize;
    for _ in 0..MAX_CODE_INSTRUCTIONS {
        if !decoder.can_decode() {
            break;
        }
        decoder.decode_out(&mut insn);
        if insn.mnemonic() == Mnemonic::Int3 {
            int3_run += 1;
            if int3_run >= 4 {
                break;
            }
            continue;
        }
        int3_run = 0;
        if insn.is_ip_rel_memory_operand()
            && let Ok(value) = pe.u64_at_va(insn.ip_rel_memory_address(), "引用槽")
            && let Some(index) = string_literal_usage(value)
        {
            out.literals.insert(index);
        }
        if matches!(insn.mnemonic(), Mnemonic::Call | Mnemonic::Jmp)
            && insn.op0_kind() == OpKind::NearBranch64
        {
            out.calls.insert(insn.near_branch_target());
        }
        out.instructions.push(insn);
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RegTag {
    ClassPtr,
    StaticBlock,
}

/// 线性寄存器标记追踪：识别经 `class_static_fields` 载入静态块后读取的候选静态字段位移。
pub(crate) fn hashset_reads(
    insns: &[Instruction],
    class_static_fields: u64,
    candidates: &BTreeSet<u64>,
) -> BTreeSet<i64> {
    let mut tags: HashMap<Register, RegTag> = HashMap::new();
    let mut hits = BTreeSet::new();
    for insn in insns {
        let base_in_static = insn.op1_kind() == OpKind::Memory
            && !insn.is_ip_rel_memory_operand()
            && insn.memory_index() == Register::None
            && tags.get(&insn.memory_base()) == Some(&RegTag::StaticBlock);

        // 先记录读字段（regBase 在写入 dst 前仍是静态块指针）。
        if insn.mnemonic() == Mnemonic::Mov
            && insn.op0_kind() == OpKind::Register
            && insn.op1_kind() == OpKind::Memory
            && insn.memory_size() == MemorySize::UInt64
            && base_in_static
            && insn.memory_displacement64() != class_static_fields
        {
            let disp = insn.memory_displacement64() as i64;
            if disp >= 0 && candidates.contains(&(disp as u64)) {
                hits.insert(disp);
            }
        }

        if insn.mnemonic() == Mnemonic::Mov && insn.op0_kind() == OpKind::Register {
            let dst = insn.op0_register();
            if insn.op1_kind() == OpKind::Memory {
                if insn.is_ip_rel_memory_operand() {
                    tags.insert(dst, RegTag::ClassPtr);
                } else if insn.memory_index() == Register::None
                    && tags.get(&insn.memory_base()) == Some(&RegTag::ClassPtr)
                    && insn.memory_displacement64() == class_static_fields
                {
                    tags.insert(dst, RegTag::StaticBlock);
                } else {
                    tags.remove(&dst);
                }
            } else if insn.op1_kind() == OpKind::Register {
                if let Some(tag) = tags.get(&insn.op1_register()).copied() {
                    tags.insert(dst, tag);
                } else {
                    tags.remove(&dst);
                }
            } else {
                tags.remove(&dst);
            }
        } else if insn.op0_kind() == OpKind::Register
            && !matches!(
                insn.mnemonic(),
                Mnemonic::Cmp | Mnemonic::Test | Mnemonic::Bt
            )
        {
            tags.remove(&insn.op0_register());
        }
    }
    hits
}

fn literal_texts(model: &GameModel, code: &MethodCode) -> Vec<String> {
    code.literals
        .iter()
        .filter_map(|idx| model.metadata().string_literal(*idx).ok())
        .collect()
}

fn is_plain_sep(s: &str) -> bool {
    !s.contains('{')
        && !s.contains('}')
        && !s.is_empty()
        && s.len() <= 32
        && s.is_ascii()
        && s.bytes().all(|b| (0x20..0x7F).contains(&b))
}

fn method_va(
    model: &GameModel,
    addresses: &HashMap<u32, u64>,
    type_index: u32,
    token: u32,
) -> Result<u64, GameError> {
    for g in model.metadata().method_range(type_index)? {
        if model.metadata().method(g)?.token == token
            && let Some(va) = addresses.get(&g)
        {
            return Ok(*va);
        }
    }
    Err(invalid("方法在代码生成模块中没有机器码地址"))
}

fn sig_matches(m: &MethodInfo, ret: &str, params: &[&str]) -> bool {
    m.is_static
        && m.return_type == ret
        && m.parameters.len() == params.len()
        && m.parameters
            .iter()
            .zip(params.iter())
            .all(|(p, expected)| p.type_name == *expected)
}

fn identify_completed_and_seps(
    model: &GameModel,
    save_index: u32,
) -> Result<(u64, String, Option<String>), GameError> {
    let image = model
        .type_info(save_index)?
        .image
        .ok_or_else(|| invalid("SaveSystem 不属于任何镜像"))?;
    let addresses = crate::code::method_addresses(model, &image)?;
    let pe = model.pe();
    let methods = model.methods(save_index)?;

    // 唯一 K：static string (string, WorldDifficulty)
    let ks: Vec<&MethodInfo> = methods
        .iter()
        .filter(|m| sig_matches(m, STRING, &[STRING, "WorldDifficulty"]))
        .collect();
    let [k_method] = ks.as_slice() else {
        return Err(invalid(format!(
            "难度键格式化方法候选有 {} 个（应恰好 1 个）",
            ks.len()
        )));
    };
    let key_va = method_va(model, &addresses, save_index, k_method.token)?;
    let k_code = decode_method_window(pe, key_va)?;
    let diff_seps: BTreeSet<String> = literal_texts(model, &k_code)
        .into_iter()
        .filter(|s| is_plain_sep(s))
        .collect();
    let diff_sep_list = diff_seps.into_iter().collect::<Vec<_>>();
    let [diff_sep] = diff_sep_list.as_slice() else {
        return Err(invalid("难度分隔标记字面量未唯一确定"));
    };

    // E：static bool (string, WorldDifficulty) 且直接调用 K
    let mut exact_codes = Vec::new();
    for m in methods
        .iter()
        .filter(|m| sig_matches(m, BOOLEAN, &[STRING, "WorldDifficulty"]))
    {
        if let Ok(va) = method_va(model, &addresses, save_index, m.token)
            && let Ok(code) = decode_method_window(pe, va)
            && code.calls.contains(&key_va)
        {
            exact_codes.push(code);
        }
    }

    // A：唯一 static bool (string) 且字符串字面量集合包含 diff_sep 原串
    let mut a_codes = Vec::new();
    for m in methods
        .iter()
        .filter(|m| sig_matches(m, BOOLEAN, &[STRING]))
    {
        if let Ok(va) = method_va(model, &addresses, save_index, m.token)
            && let Ok(code) = decode_method_window(pe, va)
            && literal_texts(model, &code).iter().any(|s| s == diff_sep)
        {
            a_codes.push(code);
        }
    }
    let [a_code] = a_codes.as_slice() else {
        return Err(invalid(format!(
            "任意难度完成查询方法候选有 {} 个（应恰好 1 个）",
            a_codes.len()
        )));
    };

    let s_offsets: BTreeSet<u64> = model
        .fields(save_index)?
        .into_iter()
        .filter(|f| f.is_static && !f.is_const && f.type_name == HASHSET_STR)
        .map(|f| offset_u64(&f))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .collect();
    if s_offsets.is_empty() {
        return Err(invalid("SaveSystem 没有静态 HashSet<String> 字段"));
    }

    let class_static_fields = RuntimeOffsets::derive(pe)?.class_static_fields;
    let h_a = hashset_reads(&a_code.instructions, class_static_fields, &s_offsets);
    if h_a.len() != 1 {
        return Err(invalid("任意难度完成查询读取的哈希集合静态字段不唯一"));
    }
    let completed_i64 = *h_a.iter().next().unwrap_or(&-1);
    let completed_off = u64::try_from(completed_i64).map_err(|_| invalid("完成集合偏移无效"))?;
    if !exact_codes.iter().any(|c| {
        hashset_reads(&c.instructions, class_static_fields, &s_offsets).contains(&completed_i64)
    }) {
        return Err(invalid("精确完成查询与任意难度完成查询未共读同一哈希集合"));
    }

    // 神话层分隔标记（非致命）
    let mythic_sep = extract_mythic_sep(model, save_index, &methods, &addresses, pe).ok();

    Ok((completed_off, diff_sep.clone(), mythic_sep))
}

fn extract_mythic_sep(
    model: &GameModel,
    save_index: u32,
    methods: &[MethodInfo],
    addresses: &HashMap<u32, u64>,
    pe: &PeImage,
) -> Result<String, GameError> {
    let mut middles = BTreeSet::new();
    for m in methods
        .iter()
        .filter(|m| sig_matches(m, STRING, &["MapData", INT32]))
    {
        let Ok(va) = method_va(model, addresses, save_index, m.token) else {
            continue;
        };
        let Ok(code) = decode_method_window(pe, va) else {
            continue;
        };
        for text in literal_texts(model, &code) {
            if let Some(mid) = text
                .strip_prefix("{0}")
                .and_then(|rest| rest.strip_suffix("{1}"))
                && is_plain_sep(mid)
            {
                middles.insert(mid.to_owned());
            }
        }
    }
    let middles_list = middles.into_iter().collect::<Vec<_>>();
    let [one] = middles_list.as_slice() else {
        return Err(invalid("神话层分隔标记字面量未唯一确定"));
    };
    Ok(one.clone())
}

// ---- metadata 识别辅助 ----

fn unique_named(model: &GameModel, name: &str) -> Result<u32, GameError> {
    match model.metadata().find_types("", name)?.as_slice() {
        [one] => Ok(*one),
        other => Err(invalid(format!(
            "metadata 中名为 {name} 的类型有 {} 个",
            other.len()
        ))),
    }
}

fn expect_of(model: &GameModel, index: u32) -> Result<ClassExpect, GameError> {
    let info = model.type_info(index)?;
    Ok(ClassExpect {
        name: info.name,
        namespace: info.namespace,
        token: info.token,
    })
}

fn offset_u64(f: &FieldInfo) -> Result<u64, GameError> {
    f.offset
        .and_then(|o| u64::try_from(o).ok())
        .ok_or_else(|| invalid(format!("字段 {} 没有有效实例偏移", f.name)))
}

fn field_loc(model: &GameModel, f: &FieldInfo, expect_size: u8) -> Result<FieldLoc, GameError> {
    let size = model
        .scalar_kind(f.type_index)?
        .and_then(crate::write::scalar_size)
        .ok_or_else(|| invalid(format!("字段 {} 不是标量类型", f.name)))?;
    if size != expect_size {
        return Err(invalid(format!("字段 {} 宽度与预期不符", f.name)));
    }
    Ok(FieldLoc {
        offset: offset_u64(f)?,
        size,
    })
}

fn enum_field_loc(model: &GameModel, f: &FieldInfo) -> Result<(FieldLoc, u32), GameError> {
    let ty = model.il2cpp_type(f.type_index)?;
    let def = model
        .type_definition_of(&ty)?
        .ok_or_else(|| invalid(format!("枚举字段 {} 没有类型定义", f.name)))?;
    if !model.type_info(def)?.is_enum {
        return Err(invalid(format!("字段 {} 不是枚举类型", f.name)));
    }
    let size = model
        .scalar_kind(f.type_index)?
        .and_then(crate::write::scalar_size)
        .ok_or_else(|| invalid(format!("枚举字段 {} 基础类型未知", f.name)))?;
    Ok((
        FieldLoc {
            offset: offset_u64(f)?,
            size,
        },
        def,
    ))
}

fn enum_field_by_constants(
    model: &GameModel,
    what: &str,
    fields: &[FieldInfo],
    type_name: &str,
    required: &[&str],
) -> Result<(FieldLoc, Vec<(String, i64)>), GameError> {
    let mut found = Vec::new();
    for f in fields
        .iter()
        .filter(|f| !f.is_static && !f.is_const && f.type_name == type_name)
    {
        let Ok((loc, def)) = enum_field_loc(model, f) else {
            continue;
        };
        let names = model.enum_constants(def)?;
        if required.iter().all(|c| names.iter().any(|n| n.name == *c)) {
            found.push((loc, names.into_iter().map(|n| (n.name, n.value)).collect()));
        }
    }
    match found.as_slice() {
        [one] => Ok(one.clone()),
        _ => Err(invalid(format!(
            "{what} 的 {type_name} 字段数量为 {}（应恰好 1 个）",
            found.len()
        ))),
    }
}

fn inst_unique<'a>(
    what: &str,
    fields: &'a [FieldInfo],
    pred: impl Fn(&FieldInfo) -> bool,
) -> Result<&'a FieldInfo, GameError> {
    let found: Vec<&FieldInfo> = fields
        .iter()
        .filter(|f| !f.is_static && !f.is_const && pred(f))
        .collect();
    match found.as_slice() {
        [one] => Ok(*one),
        other => Err(invalid(format!(
            "{what} 符合条件的实例字段有 {} 个（应恰好 1 个）",
            other.len()
        ))),
    }
}

fn named_unique<'a>(
    what: &str,
    fields: &'a [FieldInfo],
    name: &str,
    type_name: &str,
) -> Result<&'a FieldInfo, GameError> {
    inst_unique(what, fields, |f| f.name == name && f.type_name == type_name)
}

fn singleton_spec(model: &GameModel, index: u32) -> Result<SingletonSpec, GameError> {
    let class = expect_of(model, index)?;
    let full = model.type_info(index)?.full_name;
    let fields = model.fields(index)?;
    let singletons: Vec<&FieldInfo> = fields
        .iter()
        .filter(|f| f.is_static && !f.is_const && f.type_name == full)
        .collect();
    let [one] = singletons.as_slice() else {
        return Err(invalid(format!(
            "{full} 的单例静态字段有 {} 个",
            singletons.len()
        )));
    };
    Ok(SingletonSpec {
        slots: Vec::new(),
        class,
        static_field_offset: offset_u64(one)?,
    })
}

fn check_of(
    expect: ClassExpect,
    fields: &[&FieldInfo],
    allow_subclass: bool,
) -> Result<ClassCheck, GameError> {
    let list = fields
        .iter()
        .map(|f| Ok((f.name.clone(), offset_u64(f)?)))
        .collect::<Result<Vec<_>, GameError>>()?;
    Ok(ClassCheck {
        expect,
        allow_subclass,
        fields: list,
    })
}

fn const_value(constants: &[(String, i64)], name: &str) -> Result<i64, GameError> {
    constants
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| *v)
        .ok_or_else(|| invalid(format!("枚举缺少常量 {name}")))
}

fn const_name_or_number(constants: &[(String, i64)], value: i64) -> String {
    constants
        .iter()
        .find(|(_, v)| *v == value)
        .map_or_else(|| value.to_string(), |(n, _)| n.clone())
}

fn obscured_spec(model: &GameModel, field: &FieldInfo) -> Result<ObscuredSpec, GameError> {
    let ty = model.il2cpp_type(field.type_index)?;
    let idx = model
        .type_definition_of(&ty)?
        .ok_or_else(|| invalid("防篡改字段没有类型定义"))?;
    let fields = model.fields(idx)?;
    let hash = inst_unique("Obscured", &fields, |f| f.name == "hash")?;
    let hidden = inst_unique("Obscured", &fields, |f| f.name == "hiddenValue")?;
    let key = inst_unique("Obscured", &fields, |f| f.name == "currentCryptoKey")?;
    let base = offset_u64(hash)?;
    let rel = |f: &FieldInfo| -> Result<u64, GameError> {
        offset_u64(f)?
            .checked_sub(base)
            .ok_or_else(|| invalid("防篡改内部字段偏移异常"))
    };
    let rel_hash = rel(hash)?;
    let rel_hidden = rel(hidden)?;
    let rel_key = rel(key)?;
    let size = (rel_key + 8).max(rel_hidden + 8).max(rel_hash + 4);
    Ok(ObscuredSpec {
        field_offset: offset_u64(field)?,
        rel_hash,
        rel_hidden,
        rel_key,
        size,
    })
}

fn optional_inst<'a>(
    fields: &'a [FieldInfo],
    name: &str,
    type_name: &str,
) -> Option<&'a FieldInfo> {
    let found: Vec<&FieldInfo> = fields
        .iter()
        .filter(|f| !f.is_static && !f.is_const && f.name == name && f.type_name == type_name)
        .collect();
    match found.as_slice() {
        [one] => Some(*one),
        _ => None,
    }
}

fn identify_layout(model: &GameModel) -> Result<FarmLayout, GameError> {
    // 7 个单例
    let gm_index = unique_named(model, "GameManager")?;
    let gm = singleton_spec(model, gm_index)?;
    let gm_all = model.fields(gm_index)?;
    let gm_config_f = named_unique("GameManager", &gm_all, "Config", "GameConfig")?;
    let gm_map_f = named_unique("GameManager", &gm_all, "ActiveMap", "MapData")?;
    let gm_plan_f = inst_unique("GameManager", &gm_all, |f| f.type_name == "RunPlan").ok();

    let area_index = unique_named(model, "GameAreaManager")?;
    let area = singleton_spec(model, area_index)?;
    let area_all = model.fields(area_index)?;
    let (area_loc, area_constants) = enum_field_by_constants(
        model,
        "GameAreaManager",
        &area_all,
        "GameArea",
        &["Combat", "Town", "Fishing"],
    )?;
    let area_f = inst_unique("GameAreaManager", &area_all, |f| f.type_name == "GameArea")?;
    let maps_f = inst_unique("GameAreaManager", &area_all, |f| f.type_name == "MapData[]")?;

    let save_index = unique_named(model, "SaveSystem")?;
    let save = singleton_spec(model, save_index)?;
    let save_all = model.fields(save_index)?;
    let (mode_loc, mode_constants) = enum_field_by_constants(
        model,
        "SaveSystem",
        &save_all,
        "CharacterMode",
        &["Local", "Online"],
    )?;
    let mode_f = inst_unique("SaveSystem", &save_all, |f| f.type_name == "CharacterMode")?;
    let save_dict_f = inst_unique("SaveSystem", &save_all, |f| f.type_name == ITEMS_DICT)?;
    let (completed_set_off, diff_sep, mythic_sep) = identify_completed_and_seps(model, save_index)?;

    let inv_index = unique_named(model, "Inventory")?;
    let inv = singleton_spec(model, inv_index)?;
    let inv_all = model.fields(inv_index)?;
    let inv_slots_f = inst_unique("Inventory", &inv_all, |f| f.type_name == "InventorySlot[]")?;
    let inv_dict_f = inst_unique("Inventory", &inv_all, |f| f.type_name == MAT_DICT)?;

    let storage_index = unique_named(model, "Storage")?;
    let storage = singleton_spec(model, storage_index)?;
    let storage_all = model.fields(storage_index)?;
    let storage_slots_f = inst_unique("Storage", &storage_all, |f| {
        f.type_name == "InventorySlot[]"
    })?;

    let equip_index = unique_named(model, "EquipmentManager")?;
    let equip = singleton_spec(model, equip_index)?;
    let equip_all = model.fields(equip_index)?;
    let wear_items_f = inst_unique("EquipmentManager", &equip_all, |f| {
        f.type_name == WEAR_ITEM_DICT
    })?;
    let wear_uids_f = inst_unique("EquipmentManager", &equip_all, |f| {
        f.type_name == WEAR_UID_DICT
    })?;
    let equip_slot_id_idx = unique_named(model, "EquipSlotId")?;
    let equip_slot_id_consts: Vec<(String, i64)> = model
        .enum_constants(equip_slot_id_idx)?
        .into_iter()
        .map(|c| (c.name, c.value))
        .collect();
    let minion_slot_id = equip_slot_id_consts
        .iter()
        .find(|(n, _)| n == "Minion")
        .map(|(_, v)| *v as i32);

    let player_index = unique_named(model, "PlayerData")?;
    let player = singleton_spec(model, player_index)?;
    let player_all = model.fields(player_index)?;
    let level_f = named_unique(
        "PlayerData",
        &player_all,
        "Level",
        "CodeStage.AntiCheat.ObscuredTypes.ObscuredInt",
    )?;
    let xp_f = named_unique(
        "PlayerData",
        &player_all,
        "CurrentXP",
        "CodeStage.AntiCheat.ObscuredTypes.ObscuredLong",
    )?;
    let level_obs = obscured_spec(model, level_f)?;
    let xp_obs = obscured_spec(model, xp_f)?;

    // WorldDifficulty 与当前难度静态类
    let wd_index = unique_named(model, "WorldDifficulty")?;
    let world_diff_constants: Vec<(String, i64)> = model
        .enum_constants(wd_index)?
        .into_iter()
        .map(|c| (c.name, c.value))
        .collect();
    let normal_diff_name = world_diff_constants
        .iter()
        .find(|(n, _)| n == "Normal")
        .or_else(|| world_diff_constants.iter().find(|(_, v)| *v == 0))
        .map(|(n, _)| n.clone())
        .unwrap_or_else(|| "Normal".to_owned());
    let wd_width: u64 = u64::from(
        model
            .fields(wd_index)?
            .into_iter()
            .find(|f| f.name == "value__")
            .and_then(|f| model.scalar_kind(f.type_index).ok().flatten())
            .and_then(crate::write::scalar_size)
            .unwrap_or(4),
    );
    let nullable_wd_name = "System.Nullable<WorldDifficulty>";
    let mut diff_static_candidates = Vec::new();
    for idx in 0..model.type_count() {
        let Ok(ti) = model.type_info(idx) else {
            continue;
        };
        if ti.image.as_deref() != Some(METADATA_IMAGE)
            || ti.is_generic
            || ti.is_enum
            || ti.is_interface
            || ti.is_value_type
        {
            continue;
        }
        let Ok(fields) = model.fields(idx) else {
            continue;
        };
        let wd_statics: Vec<&FieldInfo> = fields
            .iter()
            .filter(|f| f.is_static && !f.is_const && f.type_name == "WorldDifficulty")
            .collect();
        if wd_statics.len() != 2 {
            continue;
        }
        let mut offs = [offset_u64(wd_statics[0])?, offset_u64(wd_statics[1])?];
        offs.sort_unstable();
        if offs[1] != offs[0] + wd_width {
            continue;
        }
        let nullable: Vec<&FieldInfo> = fields
            .iter()
            .filter(|f| f.is_static && !f.is_const && f.type_name == nullable_wd_name)
            .collect();
        let [nullable_f] = nullable.as_slice() else {
            continue;
        };
        if offset_u64(nullable_f)? != offs[1] + wd_width {
            continue;
        }
        diff_static_candidates.push((idx, offs[0]));
    }
    let [(diff_static_index, diff_field_off)] = diff_static_candidates.as_slice() else {
        return Err(invalid(format!(
            "当前难度静态类候选有 {} 个（应恰好 1 个）",
            diff_static_candidates.len()
        )));
    };
    let diff_static_index = *diff_static_index;
    let diff_static = StaticClassSpec {
        slots: Vec::new(),
        class: expect_of(model, diff_static_index)?,
        field_offset: *diff_field_off,
    };

    // WorldDifficultyMask（可选，仅用于一致性诊断）
    let mask_constants: Vec<(String, i64)> = model
        .metadata()
        .find_types("", "WorldDifficultyMask")?
        .first()
        .and_then(|idx| model.enum_constants(*idx).ok())
        .map(|cs| cs.into_iter().map(|c| (c.name, c.value)).collect())
        .unwrap_or_default();

    // GameConfig（经 GameManager.Config 的 type_name 核对为 GameConfig）
    let cfg_index = unique_named(model, "GameConfig")?;
    let cfg_fields = model.fields(cfg_index)?;
    let f_mobs_l1 = named_unique("GameConfig", &cfg_fields, "MobsToLevelAtLevel1", INT32)?;
    let f_mobs_l5 = named_unique("GameConfig", &cfg_fields, "MobsToLevelAtLevel5", INT32)?;
    let f_mobs_l15 = named_unique("GameConfig", &cfg_fields, "MobsToLevelAtLevel15", INT32)?;
    let f_mobs_l50 = named_unique("GameConfig", &cfg_fields, "MobsToLevelAtLevel50", INT32)?;
    let f_mobs_max = named_unique("GameConfig", &cfg_fields, "MobsToLevelAtMaxLevel", INT32)?;
    let f_max_lv = named_unique("GameConfig", &cfg_fields, "MaxPlayerLevel", INT32)?;
    let f_xp_base = named_unique("GameConfig", &cfg_fields, "XpPerBaseHealth", SINGLE)?;
    let f_xp_scale = named_unique("GameConfig", &cfg_fields, "XpPerLevelScale", SINGLE)?;
    let f_xp_zero = named_unique("GameConfig", &cfg_fields, "XpZeroUnderLevel", INT32)?;
    let f_is_demo = named_unique("GameConfig", &cfg_fields, "IsDemo", BOOLEAN)?;
    let f_tiers = named_unique(
        "GameConfig",
        &cfg_fields,
        "DifficultyTiers",
        "DifficultyTierConfig[]",
    )?;
    let f_min_mythic = named_unique(
        "GameConfig",
        &cfg_fields,
        "MinMythicDifficulty",
        "WorldDifficulty",
    )?;
    let config = ConfigLayout {
        mobs_l1: offset_u64(f_mobs_l1)?,
        mobs_l5: offset_u64(f_mobs_l5)?,
        mobs_l15: offset_u64(f_mobs_l15)?,
        mobs_l50: offset_u64(f_mobs_l50)?,
        mobs_max: offset_u64(f_mobs_max)?,
        max_player_level: offset_u64(f_max_lv)?,
        xp_per_base_health: offset_u64(f_xp_base)?,
        xp_per_level_scale: offset_u64(f_xp_scale)?,
        xp_zero_under_level: offset_u64(f_xp_zero)?,
        is_demo: offset_u64(f_is_demo)?,
        difficulty_tiers: offset_u64(f_tiers)?,
        min_mythic_difficulty: offset_u64(f_min_mythic)?,
        check: check_of(
            expect_of(model, cfg_index)?,
            &[
                f_mobs_l1,
                f_mobs_l5,
                f_mobs_l15,
                f_mobs_l50,
                f_mobs_max,
                f_max_lv,
                f_xp_base,
                f_xp_scale,
                f_xp_zero,
                f_is_demo,
                f_tiers,
                f_min_mythic,
            ],
            false,
        )?,
    };
    let _ = gm_config_f;

    // DifficultyTierConfig
    let tier_index = unique_named(model, "DifficultyTierConfig")?;
    let tier_fields = model.fields(tier_index)?;
    let t_diff = named_unique(
        "DifficultyTierConfig",
        &tier_fields,
        "Difficulty",
        "WorldDifficulty",
    )?;
    let t_exp = named_unique(
        "DifficultyTierConfig",
        &tier_fields,
        "ExpMultiplier",
        SINGLE,
    )?;
    let t_gold = named_unique(
        "DifficultyTierConfig",
        &tier_fields,
        "GoldBonusPerMapLevel",
        SINGLE,
    )?;
    let t_loot = named_unique(
        "DifficultyTierConfig",
        &tier_fields,
        "LootBonusPerMapLevel",
        SINGLE,
    )?;
    let tier = TierLayout {
        difficulty: offset_u64(t_diff)?,
        exp_mult: offset_u64(t_exp)?,
        gold_bonus: offset_u64(t_gold)?,
        loot_bonus: offset_u64(t_loot)?,
        check: check_of(
            expect_of(model, tier_index)?,
            &[t_diff, t_exp, t_gold, t_loot],
            false,
        )?,
    };

    // UnityEngine.Object.m_CachedPtr
    let uobj = model.metadata().find_types("UnityEngine", "Object")?;
    let [uobj_idx] = uobj.as_slice() else {
        return Err(invalid("UnityEngine.Object 类型不唯一"));
    };
    let uobj_fields = model.fields(*uobj_idx)?;
    let cached_ptr_f = inst_unique("UnityEngine.Object", &uobj_fields, |f| {
        f.name == "m_CachedPtr"
    })?;
    let cached_ptr_offset = offset_u64(cached_ptr_f)?;
    let cached_ptr_name = cached_ptr_f.name.clone();

    // MapData
    let map_index = unique_named(model, "MapData")?;
    let mf = model.fields(map_index)?;
    let m_prereq = named_unique("MapData", &mf, "Prerequisite", "MapData")?;
    let m_type = named_unique("MapData", &mf, "MapType", "CombatMapType")?;
    let (m_type_loc, m_type_enum) = enum_field_loc(model, m_type)?;
    let map_type_constants: Vec<(String, i64)> = model
        .enum_constants(m_type_enum)?
        .into_iter()
        .map(|c| (c.name, c.value))
        .collect();
    let mythic_value = i32::try_from(const_value(&map_type_constants, "Mythic")?)
        .map_err(|_| invalid("CombatMapType.Mythic 超出 Int32"))?;
    let m_min = named_unique("MapData", &mf, "EnemyMinLevel", INT32)?;
    let m_max = named_unique("MapData", &mf, "EnemyMaxLevel", INT32)?;
    let m_locked = named_unique("MapData", &mf, "IsLockedInDemo", BOOLEAN)?;
    let m_unavail = named_unique("MapData", &mf, "IsUnavailable", BOOLEAN)?;
    let m_entry = named_unique("MapData", &mf, "EntryRequirements", "MapEntryRequirement[]")?;
    let m_max_enc = named_unique("MapData", &mf, "MaxEncounters", INT32)?;
    let m_mexp = named_unique("MapData", &mf, "MythicExpBonusPerTier", SINGLE)?;
    let m_mgold = named_unique("MapData", &mf, "MythicGoldBonusPerTier", SINGLE)?;
    let m_pool_f = optional_inst(&mf, "NormalEncounterPool", "EncounterData[]");
    let m_boss_f = optional_inst(&mf, "BossEncounter", "EncounterData");
    let mut map_check_fields = vec![
        m_prereq, m_type, m_min, m_max, m_locked, m_unavail, m_entry, m_max_enc, m_mexp, m_mgold,
    ];
    if let Some(f) = m_pool_f {
        map_check_fields.push(f);
    }
    if let Some(f) = m_boss_f {
        map_check_fields.push(f);
    }
    let mut map_check = check_of(expect_of(model, map_index)?, &map_check_fields, false)?;
    map_check
        .fields
        .push((cached_ptr_name.clone(), cached_ptr_offset));
    let map_layout = MapSpecLayout {
        prerequisite: offset_u64(m_prereq)?,
        map_type: m_type_loc,
        map_type_constants,
        enemy_min_level: offset_u64(m_min)?,
        enemy_max_level: offset_u64(m_max)?,
        is_locked_in_demo: offset_u64(m_locked)?,
        is_unavailable: offset_u64(m_unavail)?,
        entry_requirements: offset_u64(m_entry)?,
        max_encounters: offset_u64(m_max_enc)?,
        mythic_exp_bonus: offset_u64(m_mexp)?,
        normal_pool: m_pool_f.map(offset_u64).transpose()?,
        boss_encounter: m_boss_f.map(offset_u64).transpose()?,
        check: map_check,
    };

    // 入场材料要求
    let map_req_idx = unique_named(model, "MapEntryRequirement")?;
    let mat_req_idx = unique_named(model, "MaterialRequirement")?;
    let mat_req_fields = model.fields(mat_req_idx)?;
    let map_req_fields = model.fields(map_req_idx)?;
    let req_item_f = named_unique("MaterialRequirement", &mat_req_fields, "Item", "ItemData")?;
    let req_amount_f = named_unique("MaterialRequirement", &mat_req_fields, "Amount", INT32)?;
    let req_diff_f = named_unique(
        "MapEntryRequirement",
        &map_req_fields,
        "Difficulties",
        "WorldDifficultyMask",
    )?;
    let req = ReqLayout {
        item: offset_u64(req_item_f)?,
        amount: offset_u64(req_amount_f)?,
        difficulties: offset_u64(req_diff_f)?,
        check: check_of(
            expect_of(model, map_req_idx)?,
            &[req_item_f, req_amount_f, req_diff_f],
            true,
        )?,
    };

    // ItemData
    let item_index = unique_named(model, "ItemData")?;
    let item_fields = model.fields(item_index)?;
    let it_type_f = named_unique("ItemData", &item_fields, "Type", "ItemType")?;
    let it_rarity_f = named_unique("ItemData", &item_fields, "Rarity", "ItemRarity")?;
    let (it_type_loc, item_type_enum) = enum_field_loc(model, it_type_f)?;
    let item_type_constants: Vec<(String, i64)> = model
        .enum_constants(item_type_enum)?
        .into_iter()
        .map(|c| (c.name, c.value))
        .collect();
    let material_value = i32::try_from(const_value(&item_type_constants, "Material")?)
        .map_err(|_| invalid("ItemType.Material 超出 Int32"))?;
    let (it_slot_loc, _) = match optional_inst(&item_fields, "EquipSlot", "EquipSlotType") {
        Some(f) => {
            let loc = field_loc(model, f, 4)?;
            (Some(loc), Some(f))
        }
        None => (None, None),
    };
    let mut item_check_fields = vec![it_type_f, it_rarity_f];
    if let Some(f) = optional_inst(&item_fields, "EquipSlot", "EquipSlotType") {
        item_check_fields.push(f);
    }
    let mut item_check = check_of(expect_of(model, item_index)?, &item_check_fields, true)?;
    item_check.fields.push((cached_ptr_name, cached_ptr_offset));
    let minion_equip_slot_type = match optional_inst(&item_fields, "EquipSlot", "EquipSlotType") {
        Some(_) => model
            .metadata()
            .find_types("", "EquipSlotType")?
            .first()
            .and_then(|idx| model.enum_constants(*idx).ok())
            .and_then(|cs| cs.into_iter().find(|c| c.name == "Minion"))
            .map(|c| c.value as i32),
        None => None,
    };
    let item_layout = ItemSpecLayout {
        item_type: it_type_loc,
        rarity: field_loc(model, it_rarity_f, 4)?,
        equip_slot: it_slot_loc,
        material_value,
        check: item_check,
    };

    // InventorySlot
    let slot_index = unique_named(model, "InventorySlot")?;
    let sf = model.fields(slot_index)?;
    let s_item = named_unique("InventorySlot", &sf, "Item", "ItemData")?;
    let s_count = named_unique("InventorySlot", &sf, "Count", INT32)?;
    let slot_layout = SlotSpecLayout {
        item: offset_u64(s_item)?,
        count: offset_u64(s_count)?,
        check: check_of(expect_of(model, slot_index)?, &[s_item, s_count], true)?,
    };

    // 可选当前局计划摘要（GM 直接引用）
    let run = match &gm_plan_f {
        Some(plan_f) if plan_f.type_name == "RunPlan" => {
            let rp_idx = unique_named(model, "RunPlan")?;
            let rpf = model.fields(rp_idx)?;
            let rp_map = named_unique("RunPlan", &rpf, "mapId", STRING)?;
            let rp_waves = named_unique("RunPlan", &rpf, "waves", "RunWave[]")?;
            let rw_idx = unique_named(model, "RunWave")?;
            let rwf = model.fields(rw_idx)?;
            let rw_enemies = named_unique("RunWave", &rwf, "enemies", "PlanEnemy[]")?;
            let rw_loot = named_unique("RunWave", &rwf, "loot", "WaveLoot")?;
            let wl_idx = unique_named(model, "WaveLoot")?;
            let wlf = model.fields(wl_idx)?;
            let wl_gold = named_unique("WaveLoot", &wlf, "gold", INT32)?;
            let wl_pot = named_unique("WaveLoot", &wlf, "potionCharges", INT32)?;
            let pe_idx = unique_named(model, "PlanEnemy")?;
            let pef = model.fields(pe_idx)?;
            let pe_count = named_unique("PlanEnemy", &pef, "count", INT32)?;
            let pe_xp = named_unique("PlanEnemy", &pef, "xp", INT64)?;
            Some(RunLayouts {
                map_id: offset_u64(rp_map)?,
                waves: offset_u64(rp_waves)?,
                check_plan: check_of(expect_of(model, rp_idx)?, &[rp_map, rp_waves], false)?,
                enemies: offset_u64(rw_enemies)?,
                loot: offset_u64(rw_loot)?,
                check_wave: check_of(expect_of(model, rw_idx)?, &[rw_enemies, rw_loot], false)?,
                gold: offset_u64(wl_gold)?,
                potion: offset_u64(wl_pot)?,
                check_loot: check_of(expect_of(model, wl_idx)?, &[wl_gold, wl_pot], false)?,
                enemy_count: offset_u64(pe_count)?,
                enemy_xp: offset_u64(pe_xp)?,
                check_enemy: check_of(expect_of(model, pe_idx)?, &[pe_count, pe_xp], false)?,
            })
        }
        _ => None,
    };

    // 可选遭遇池估算字段
    let encounters = match m_pool_f {
        Some(pool_f) => {
            let pool_ty = model.il2cpp_type(pool_f.type_index)?;
            let elem_ty = model.element_type(&pool_ty)?;
            let enc_def = elem_ty.and_then(|t| model.type_definition_of(&t).ok().flatten());
            (|| -> Result<EncounterLayouts, GameError> {
                let enc_idx = enc_def.ok_or_else(|| invalid("EncounterData 数组元素定义未知"))?;
                let ef = model.fields(enc_idx)?;
                let e_enemies = named_unique("EncounterData", &ef, "Enemies", "EnemySpawnEntry[]")?;
                let e_weight = named_unique("EncounterData", &ef, "Weight", SINGLE)?;
                let es_idx = unique_named(model, "EnemySpawnEntry")?;
                let esf = model.fields(es_idx)?;
                let es_count = named_unique("EnemySpawnEntry", &esf, "Count", INT32)?;
                let es_xp = named_unique("EnemySpawnEntry", &esf, "PlannedXP", INT64)?;
                Ok(EncounterLayouts {
                    enemies: offset_u64(e_enemies)?,
                    weight: offset_u64(e_weight)?,
                    check_enc: check_of(expect_of(model, enc_idx)?, &[e_enemies, e_weight], false)?,
                    count: offset_u64(es_count)?,
                    planned_xp: offset_u64(es_xp)?,
                    check_spawn: check_of(expect_of(model, es_idx)?, &[es_count, es_xp], false)?,
                })
            })()
            .ok()
        }
        None => None,
    };

    // 可选通知日志（只读类别枚举值，绝不读取文本字段）
    let log = identify_log_layout(model);

    let checks = {
        let mut gf = vec![gm_config_f, gm_map_f];
        if let Some(pf) = &gm_plan_f {
            gf.push(pf);
        }
        SingletonChecks {
            gm: check_of(gm.class.clone(), &gf, false)?,
            area: check_of(area.class.clone(), &[area_f, maps_f], false)?,
            save: check_of(save.class.clone(), &[mode_f, save_dict_f], false)?,
            inv: check_of(inv.class.clone(), &[inv_slots_f, inv_dict_f], false)?,
            storage: check_of(storage.class.clone(), &[storage_slots_f], false)?,
            equip: check_of(equip.class.clone(), &[wear_items_f, wear_uids_f], false)?,
            player: check_of(player.class.clone(), &[level_f, xp_f], false)?,
        }
    };

    Ok(FarmLayout {
        gm_index,
        area_index,
        save_index,
        inv_index,
        storage_index,
        equip_index,
        player_index,
        diff_static_index,
        log_holder_index: log.as_ref().map(|l| l.holder_index),
        gm,
        area,
        save,
        inv,
        storage,
        equip,
        player,
        checks,
        gm_config: offset_u64(gm_config_f)?,
        gm_active_map: offset_u64(gm_map_f)?,
        gm_plan: gm_plan_f.map(offset_u64).transpose()?,
        area_area: area_loc,
        area_constants,
        area_maps: offset_u64(maps_f)?,
        save_mode: mode_loc,
        save_mode_constants: mode_constants,
        save_items_dict: offset_u64(save_dict_f)?,
        completed_set: completed_set_off,
        diff_sep,
        mythic_sep,
        normal_diff_name,
        world_diff_constants,
        mask_constants,
        diff_static,
        inv_slots: offset_u64(inv_slots_f)?,
        inv_mat_dict: offset_u64(inv_dict_f)?,
        storage_slots: offset_u64(storage_slots_f)?,
        wear_items_dict: offset_u64(wear_items_f)?,
        wear_uids_dict: offset_u64(wear_uids_f)?,
        minion_slot_id,
        minion_equip_slot_type,
        level_obs,
        xp_obs,
        config,
        tier,
        map: map_layout,
        item: item_layout,
        slot: slot_layout,
        req,
        run,
        encounters,
        log,
        cached_ptr_offset,
        mythic_value,
    })
}

fn identify_log_layout(model: &GameModel) -> Option<LogLayout> {
    // 1. NotificationCategory 枚举（含 ItemAcquired 与 ItemDisposed 常量）
    let mut cat_defs = Vec::new();
    for idx in 0..model.type_count() {
        let Ok(ti) = model.type_info(idx) else {
            continue;
        };
        if !ti.is_enum {
            continue;
        }
        let Ok(cs) = model.enum_constants(idx) else {
            continue;
        };
        if cs.iter().any(|c| c.name == "ItemAcquired")
            && cs.iter().any(|c| c.name == "ItemDisposed")
        {
            cat_defs.push((idx, ti.full_name, cs));
        }
    }
    let [(_, cat_full_name, cat_consts)] = cat_defs.as_slice() else {
        return None;
    };
    let cat_type_full = cat_full_name.clone();

    // 2. 日志条目类型：4 个实例字段依次为 String、Color、NotificationCategory、DateTime
    let mut entry_candidates = Vec::new();
    for idx in 0..model.type_count() {
        let Ok(ti) = model.type_info(idx) else {
            continue;
        };
        if ti.is_generic || ti.is_enum || ti.is_value_type || ti.is_interface {
            continue;
        }
        let Ok(fields) = model.fields(idx) else {
            continue;
        };
        let inst: Vec<FieldInfo> = fields
            .into_iter()
            .filter(|f| !f.is_static && !f.is_const)
            .collect();
        if inst.len() == 4
            && inst[0].type_name == STRING
            && inst[1].type_name == "UnityEngine.Color"
            && inst[2].type_name == cat_type_full
            && inst[3].type_name == "System.DateTime"
        {
            entry_candidates.push((idx, inst[2].clone()));
        }
    }
    let [(entry_idx, cat_field)] = entry_candidates.as_slice() else {
        return None;
    };
    let cat_off = offset_u64(cat_field).ok()?;
    let entry_check = check_of(expect_of(model, *entry_idx).ok()?, &[cat_field], false).ok()?;

    // 3. 唯一声明 List<条目类型> 非 const 静态字段的持有类
    let entry_full_name = model.type_info(*entry_idx).ok()?.full_name;
    let list_type_name = format!("System.Collections.Generic.List<{entry_full_name}>");
    let mut holders = Vec::new();
    for idx in 0..model.type_count() {
        let Ok(ti) = model.type_info(idx) else {
            continue;
        };
        if ti.image.as_deref() != Some(METADATA_IMAGE) || ti.is_generic || ti.is_enum {
            continue;
        }
        let Ok(fields) = model.fields(idx) else {
            continue;
        };
        for f in fields
            .iter()
            .filter(|f| f.is_static && !f.is_const && f.type_name == list_type_name)
        {
            if let Ok(off) = offset_u64(f) {
                holders.push((idx, off));
            }
        }
    }
    let [(holder_idx, holder_off)] = holders.as_slice() else {
        return None;
    };
    let acquired = cat_consts.iter().find(|c| c.name == "ItemAcquired")?.value as i32;
    let disposed = cat_consts.iter().find(|c| c.name == "ItemDisposed")?.value as i32;
    let lost = cat_consts.iter().find(|c| c.name == "ItemLost")?.value as i32;

    Some(LogLayout {
        holder_index: *holder_idx,
        static_class: StaticClassSpec {
            slots: Vec::new(),
            class: expect_of(model, *holder_idx).ok()?,
            field_offset: *holder_off,
        },
        category_offset: cat_off,
        acquired_value: acquired,
        disposed_value: disposed,
        lost_value: lost,
        check_entry: entry_check,
    })
}

// ---- 运行时只读辅助 ----

fn read_i32_exact(mem: &(impl MemoryReader + ?Sized), address: u64) -> Result<i32, GameError> {
    let b = read_bytes(mem, address, 4)?;
    Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_i64_exact(mem: &(impl MemoryReader + ?Sized), address: u64) -> Result<i64, GameError> {
    let b = read_bytes(mem, address, 8)?;
    Ok(i64::from_le_bytes([
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
    ]))
}

fn read_u64_at(mem: &(impl MemoryReader + ?Sized), address: u64) -> Result<u64, GameError> {
    read_u64(mem, address)
}

fn read_u32_at(mem: &(impl MemoryReader + ?Sized), address: u64) -> Result<u32, GameError> {
    read_u32(mem, address)
}

fn read_f32(mem: &(impl MemoryReader + ?Sized), address: u64) -> Result<f32, GameError> {
    Ok(f32::from_bits(read_u32_at(mem, address)?))
}

/// 子项软失败包装：进程退出原样向上返回错误，其余读取错误回退为默认值由调用方记提示。
fn soft<T>(r: Result<T, GameError>, fallback: T) -> Result<T, GameError> {
    match r {
        Ok(v) => Ok(v),
        Err(e @ GameError::ProcessExited { .. }) => Err(e),
        Err(_) => Ok(fallback),
    }
}

fn read_bool_strict(mem: &(impl MemoryReader + ?Sized), address: u64) -> Result<bool, GameError> {
    match read_bytes(mem, address, 1)?.as_slice() {
        [0] => Ok(false),
        [1] => Ok(true),
        _ => Err(invalid("布尔字段原始字节不是 0 或 1")),
    }
}

fn read_scalar_i32(
    mem: &(impl MemoryReader + ?Sized),
    address: u64,
    size: u8,
) -> Result<i32, GameError> {
    let raw = crate::write::read_int(mem, address, size)?;
    i32::try_from(raw).map_err(|_| invalid("枚举或整数字段超出 Int32"))
}

fn read_string(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    object: u64,
    max_chars: u64,
) -> Result<String, GameError> {
    if object == 0 {
        return Ok(String::new());
    }
    let len = read_u32_at(mem, object + offsets.string_length)?;
    if u64::from(len) > max_chars {
        return Err(invalid("托管字符串长度超过上限"));
    }
    let raw = read_bytes(mem, object + offsets.string_chars, u64::from(len) * 2)?;
    let wide: Vec<u16> = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    String::from_utf16(&wide).map_err(|_| invalid("托管字符串不是有效 UTF-16"))
}

fn read_ref_array(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    array: u64,
    max_len: u64,
) -> Result<Vec<u64>, GameError> {
    if array == 0 {
        return Ok(Vec::new());
    }
    let len = read_u64_at(mem, array + offsets.array_length)?;
    if len > max_len {
        return Err(invalid("引用数组长度超过上限"));
    }
    if len == 0 {
        return Ok(Vec::new());
    }
    let raw = read_bytes(mem, array + offsets.array_data, len * 8)?;
    Ok(raw
        .as_chunks::<8>()
        .0
        .iter()
        .map(|c| u64::from_le_bytes(*c))
        .collect())
}

fn class_chain(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    start: u64,
) -> Result<Vec<RuntimeClass>, GameError> {
    let mut layers = Vec::new();
    let mut cur = start;
    for _ in 0..32 {
        if cur == 0 {
            break;
        }
        let class = read_class(mem, offsets, cur)?;
        cur = class.parent;
        layers.push(class);
    }
    Ok(layers)
}

fn verify_class_layers(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    class_addr: u64,
    check: &ClassCheck,
) -> Result<(), GameError> {
    let layers = class_chain(mem, offsets, class_addr)?;
    let first = layers.first().ok_or_else(|| invalid("运行时类为空"))?;
    if check.allow_subclass {
        if !layers.iter().any(|l| check.expect.matches(l)) {
            return Err(invalid(format!(
                "运行时类 {}.{} 不在期望类 {} 的继承链上",
                first.namespace, first.name, check.expect.name
            )));
        }
    } else if !check.expect.matches(first) {
        return Err(invalid(format!(
            "运行时类 {}.{} 与期望类 {}.{} 不一致",
            first.namespace, first.name, check.expect.namespace, check.expect.name
        )));
    }
    for (fname, moff) in &check.fields {
        let expected_i32 = i32::try_from(*moff).map_err(|_| invalid("字段偏移超出范围"))?;
        let found = layers.iter().any(|l| {
            l.field(fname)
                .is_some_and(|rf| i64::from(rf.offset) == i64::from(expected_i32))
        });
        if !found {
            return Err(invalid(format!("运行时父链未找到偏移匹配的字段 {fname}")));
        }
    }
    Ok(())
}

fn check_object(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    object: u64,
    check: &ClassCheck,
    caches: &FarmCaches,
) -> Result<(), GameError> {
    if object == 0 {
        return Err(invalid("对象指针为空"));
    }
    let class_addr = read_u64_at(mem, object + offsets.object_class)?;
    if class_addr == 0 {
        return Err(invalid("对象类指针为空"));
    }
    if FarmCaches::lock(&caches.verified_classes).contains_key(&class_addr) {
        return Ok(());
    }
    verify_class_layers(mem, offsets, class_addr, check)?;
    FarmCaches::lock(&caches.verified_classes).insert(class_addr, ());
    Ok(())
}

fn static_block_for(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    slots: &[u64],
    expect: &ClassExpect,
) -> Result<(u64, u64), GameError> {
    let mut found = Vec::new();
    for &slot in slots {
        let value = read_u64_at(mem, slot)?;
        if value != 0 && value & 1 == 0 && !found.contains(&value) {
            found.push(value);
        }
    }
    let [class_addr] = found.as_slice() else {
        return Err(invalid(format!(
            "{} 的类型信息引用槽未唯一解析",
            expect.name
        )));
    };
    let class = read_class(mem, offsets, *class_addr)?;
    if !expect.matches(&class) {
        return Err(invalid(format!(
            "{} 的类型引用槽指向类身份不符",
            expect.name
        )));
    }
    let statics = read_u64_at(mem, class_addr + offsets.class_static_fields)?;
    Ok((*class_addr, statics))
}

fn singleton_object(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    spec: &SingletonSpec,
    check: &ClassCheck,
) -> Result<u64, GameError> {
    let (class_addr, statics) = static_block_for(mem, offsets, &spec.slots, &spec.class)?;
    if statics == 0 {
        return Ok(0);
    }
    let object = read_u64_at(mem, statics + spec.static_field_offset)?;
    if object == 0 {
        return Ok(0);
    }
    if read_u64_at(mem, object + offsets.object_class)? != class_addr {
        return Err(invalid(format!("{} 单例对象类指针不符", spec.class.name)));
    }
    verify_class_layers(mem, offsets, class_addr, check)?;
    Ok(object)
}

fn dictionary_offsets(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    dict: u64,
    caches: &FarmCaches,
) -> Result<DictOffsets, GameError> {
    let dict_class_addr = read_u64_at(mem, dict + offsets.object_class)?;
    if dict_class_addr == 0 {
        return Err(invalid("字典对象类指针为空"));
    }
    let cached = FarmCaches::lock(&caches.dict_layouts)
        .get(&dict_class_addr)
        .copied();
    if let Some(layout) = cached {
        return Ok(layout);
    }
    let dict_class = read_class(mem, offsets, dict_class_addr)?;
    let entries_off = u64::try_from(
        dict_class
            .field("_entries")
            .or_else(|| dict_class.field("entries"))
            .ok_or_else(|| invalid("字典没有 _entries 字段"))?
            .offset,
    )
    .map_err(|_| invalid("字典 _entries 偏移无效"))?;
    let count_off = u64::try_from(
        dict_class
            .field("_count")
            .or_else(|| dict_class.field("count"))
            .ok_or_else(|| invalid("字典没有 _count 字段"))?
            .offset,
    )
    .map_err(|_| invalid("字典 _count 偏移无效"))?;
    let entries_ptr = read_u64_at(mem, dict + entries_off)?;
    if entries_ptr == 0 {
        return Ok(DictOffsets {
            entries: entries_off,
            count: count_off,
            stride: 0,
            next: 0,
            key: 0,
            value: 0,
        });
    }
    let entries_class_addr = read_u64_at(mem, entries_ptr + offsets.object_class)?;
    let layout =
        derive_dict_entry_layout(mem, offsets, entries_class_addr, entries_off, count_off)?;
    FarmCaches::lock(&caches.dict_layouts).insert(dict_class_addr, layout);
    Ok(layout)
}

fn derive_dict_entry_layout(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    entries_array_class_addr: u64,
    entries_off: u64,
    count_off: u64,
) -> Result<DictOffsets, GameError> {
    let array_class = read_class(mem, offsets, entries_array_class_addr)?;
    let entry_class = read_class(mem, offsets, array_class.element_class)?;
    let header = i64::from(entry_class.instance_size) - i64::from(array_class.element_size);
    if header < 0 || array_class.element_size == 0 {
        return Err(invalid("字典条目装箱头差无效"));
    }
    let at = |names: &[&str]| -> Result<usize, GameError> {
        for name in names {
            if let Some(f) = entry_class.field(name) {
                let rel = i64::from(f.offset) - header;
                if let Ok(v) = usize::try_from(rel) {
                    return Ok(v);
                }
            }
        }
        Err(invalid("字典条目缺少预期字段"))
    };
    Ok(DictOffsets {
        entries: entries_off,
        count: count_off,
        stride: u64::from(array_class.element_size),
        next: at(&["next", "Next"])?,
        key: at(&["key", "Key"])?,
        value: at(&["value", "Value"])?,
    })
}

fn read_dict_raw(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    dict: u64,
    caches: &FarmCaches,
) -> Result<Option<(DictOffsets, Vec<u8>)>, GameError> {
    if dict == 0 {
        return Ok(None);
    }
    let mut dl = dictionary_offsets(mem, offsets, dict, caches)?;
    let count = read_u32_at(mem, dict + dl.count)?;
    if count == 0 {
        return Ok(None);
    }
    if u64::from(count) > MAX_DICT_ENTRIES {
        return Err(invalid("字典条目数超过上限"));
    }
    if dl.stride == 0 {
        let entries_ptr = read_u64_at(mem, dict + dl.entries)?;
        if entries_ptr == 0 {
            return Err(invalid("字典有条目但底层数组为空"));
        }
        let entries_class_addr = read_u64_at(mem, entries_ptr + offsets.object_class)?;
        dl = derive_dict_entry_layout(mem, offsets, entries_class_addr, dl.entries, dl.count)?;
        let dict_class_addr = read_u64_at(mem, dict + offsets.object_class)?;
        FarmCaches::lock(&caches.dict_layouts).insert(dict_class_addr, dl);
    }
    let entries = read_u64_at(mem, dict + dl.entries)?;
    if entries == 0 {
        return Err(invalid("字典有条目但底层数组为空"));
    }
    let len = read_u64_at(mem, entries + offsets.array_length)?;
    if u64::from(count) > len || len > MAX_DICT_ENTRIES * 16 {
        return Err(invalid("字典底层数组长度不合理"));
    }
    let total_bytes = u64::from(count)
        .checked_mul(dl.stride)
        .ok_or_else(|| invalid("字典读取字节数溢出"))?;
    if total_bytes > MAX_HASHSET_BYTES || dl.stride == 0 || dl.stride > 1024 {
        return Err(invalid("字典字节量或步长超限"));
    }
    if dl.next + 4 > dl.stride as usize
        || dl.key + 4 > dl.stride as usize
        || dl.value + 4 > dl.stride as usize
    {
        return Err(invalid("字典条目字段偏移超出步长"));
    }
    let data = read_bytes(mem, entries + offsets.array_data, total_bytes)?;
    Ok(Some((dl, data)))
}

fn chunk_i32(chunk: &[u8], off: usize) -> Option<i32> {
    let b = chunk.get(off..off + 4)?;
    Some(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn chunk_u64(chunk: &[u8], off: usize) -> Option<u64> {
    let b = chunk.get(off..off + 8)?;
    Some(u64::from_le_bytes([
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
    ]))
}

fn slice_u32(raw: &[u8], off: u64) -> Option<u32> {
    let at = usize::try_from(off).ok()?;
    let b = raw.get(at..at + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn slice_u64(raw: &[u8], off: u64) -> Option<u64> {
    let at = usize::try_from(off).ok()?;
    let b = raw.get(at..at + 8)?;
    Some(u64::from_le_bytes([
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
    ]))
}

fn chain_field_offset(layers: &[RuntimeClass], names: &[&str]) -> Option<i64> {
    for layer in layers {
        for name in names {
            if let Some(f) = layer.field(name) {
                return Some(i64::from(f.offset));
            }
        }
    }
    None
}

fn read_hashset_strings(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    hs: u64,
) -> Result<HashSet<String>, GameError> {
    let mut out = HashSet::new();
    if hs == 0 {
        return Ok(out);
    }
    let class_addr = read_u64_at(mem, hs + offsets.object_class)?;
    let layers = class_chain(mem, offsets, class_addr)?;
    let slots_off = chain_field_offset(&layers, &["_slots", "slots"]);
    let entries_off = chain_field_offset(&layers, &["_entries", "entries"]);
    let (arr_ptr, limit, is_slots) = if let Some(soff) = slots_off {
        let arr = read_u64_at(
            mem,
            hs + u64::try_from(soff).map_err(|_| invalid("HashSet 偏移无效"))?,
        )?;
        if arr == 0 {
            return Ok(out);
        }
        let last_off = chain_field_offset(&layers, &["_lastIndex", "lastIndex"])
            .ok_or_else(|| invalid("HashSet 缺少 _lastIndex"))?;
        let last = read_i32_exact(mem, hs + last_off as u64)?.max(0) as u64;
        let arr_len = read_u64_at(mem, arr + offsets.array_length)?;
        (arr, last.min(arr_len).min(MAX_ARRAY_LEN), true)
    } else if let Some(eoff) = entries_off {
        let arr = read_u64_at(
            mem,
            hs + u64::try_from(eoff).map_err(|_| invalid("HashSet 偏移无效"))?,
        )?;
        if arr == 0 {
            return Ok(out);
        }
        let count_off = chain_field_offset(&layers, &["_count", "count"])
            .ok_or_else(|| invalid("HashSet 缺少 _count"))?;
        let count = read_i32_exact(mem, hs + count_off as u64)?.max(0) as u64;
        let arr_len = read_u64_at(mem, arr + offsets.array_length)?;
        (arr, count.min(arr_len).min(MAX_ARRAY_LEN), false)
    } else {
        return Err(invalid("HashSet 布局未识别"));
    };
    if limit == 0 {
        return Ok(out);
    }
    let arr_class = read_class(
        mem,
        offsets,
        read_u64_at(mem, arr_ptr + offsets.object_class)?,
    )?;
    let entry_class = read_class(mem, offsets, arr_class.element_class)?;
    let header = i64::from(entry_class.instance_size) - i64::from(arr_class.element_size);
    if header < 0 || arr_class.element_size == 0 {
        return Err(invalid("HashSet 槽位装箱头差无效"));
    }
    let stride = u64::from(arr_class.element_size);
    let h_off = chain_field_offset(
        std::slice::from_ref(&entry_class),
        &["hashCode", "HashCode"],
    )
    .map(|o| o - header);
    let v_off = chain_field_offset(std::slice::from_ref(&entry_class), &["value", "Value"])
        .ok_or_else(|| invalid("HashSet 槽位缺少 value"))?
        - header;
    let n_off = chain_field_offset(std::slice::from_ref(&entry_class), &["next", "Next"])
        .map(|o| o - header);
    let (Some(v_off), Some(h_off)) = (
        u64::try_from(v_off).ok(),
        h_off.and_then(|o| u64::try_from(o).ok()),
    ) else {
        return Err(invalid("HashSet 槽位偏移无效"));
    };
    let n_rel = n_off.and_then(|o| usize::try_from(o).ok());
    if v_off + 8 > stride || h_off + 4 > stride {
        return Err(invalid("HashSet 槽位字段超出步长"));
    }
    let bytes_len = limit
        .checked_mul(stride)
        .filter(|n| *n <= MAX_HASHSET_BYTES)
        .ok_or_else(|| invalid("HashSet 读取字节超限"))?;
    let data = read_bytes(mem, arr_ptr + offsets.array_data, bytes_len)?;
    for chunk in data.chunks_exact(stride as usize) {
        let value_ptr = chunk_u64(chunk, v_off as usize).unwrap_or(0);
        if value_ptr == 0 {
            continue;
        }
        let keep = if is_slots {
            chunk_i32(chunk, h_off as usize).is_some_and(|h| h >= 0)
        } else {
            match n_rel {
                Some(no) => chunk_i32(chunk, no).is_some_and(|n| n >= -1),
                None => true,
            }
        };
        if !keep {
            continue;
        }
        if let Ok(text) = read_string(mem, offsets, value_ptr, MAX_STRING_CHARS) {
            out.insert(text);
        }
    }
    Ok(out)
}

fn read_sso_string(
    mem: &(impl MemoryReader + ?Sized),
    native_object: u64,
    name_offset: u64,
) -> Result<Option<String>, GameError> {
    if native_object == 0 {
        return Ok(None);
    }
    let raw = read_bytes(mem, native_object + name_offset, 32)?;
    let Some(size) = 31usize.checked_sub(usize::from(raw[31])) else {
        return Ok(None);
    };
    if size == 0 || size >= 31 || raw[size] != 0 {
        return Ok(None);
    }
    if !raw[..size]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b' ' | b'.'))
    {
        return Ok(None);
    }
    Ok(String::from_utf8(raw[..size].to_vec()).ok())
}

fn detect_name_offset(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    layout: &FarmLayout,
    map_ptrs: &[u64],
    caches: &FarmCaches,
) -> Result<Option<u64>, GameError> {
    if map_ptrs.is_empty() {
        return Ok(None);
    }
    let mut prereqs = Vec::new();
    let mut seen = HashSet::new();
    for m in map_ptrs {
        if check_object(mem, offsets, *m, &layout.map.check, caches).is_err() {
            continue;
        }
        let p = read_u64_at(mem, *m + layout.map.prerequisite)?;
        if p != 0 && seen.insert(p) {
            prereqs.push(p);
        }
    }
    let mut best: Option<((usize, usize, usize), u64)> = None;
    let mut tied = false;
    for off in (0x20u64..=0x80).step_by(8) {
        let mut names = HashSet::new();
        let mut valid = 0usize;
        for m in map_ptrs {
            let native = read_u64_at(mem, *m + layout.cached_ptr_offset)?;
            if native != 0
                && let Some(n) = read_sso_string(mem, native, off)?
            {
                names.insert(n);
                valid += 1;
            }
        }
        if valid == 0 {
            continue;
        }
        let mut prereq_hit = 0usize;
        let mut prereq_parsed = 0usize;
        for p in &prereqs {
            let native = read_u64_at(mem, *p + layout.cached_ptr_offset)?;
            if native == 0 {
                continue;
            }
            if let Some(n) = read_sso_string(mem, native, off)? {
                prereq_parsed += 1;
                if names.contains(&n) {
                    prereq_hit += 1;
                }
            }
        }
        if prereq_hit != prereq_parsed {
            continue;
        }
        let score = (prereq_hit, valid, names.len());
        match &best {
            None => {
                best = Some((score, off));
                tied = false;
            }
            Some((cur, _)) if score > *cur => {
                best = Some((score, off));
                tied = false;
            }
            Some((cur, _)) if score == *cur => tied = true,
            _ => {}
        }
    }
    if tied {
        return Ok(None);
    }
    Ok(best.map(|(_, off)| off))
}

fn map_native_name(
    mem: &(impl MemoryReader + ?Sized),
    native_off: Option<u64>,
    cached_ptr_offset: u64,
    map_obj: u64,
) -> Result<Option<String>, GameError> {
    if map_obj == 0 {
        return Ok(None);
    }
    let native = read_u64_at(mem, map_obj + cached_ptr_offset)?;
    if native == 0 {
        return Ok(None);
    }
    match native_off {
        Some(off) => read_sso_string(mem, native, off),
        None => Ok(None),
    }
}

#[derive(Clone, Copy)]
struct ItemMeta {
    item_type: i32,
    rarity: i32,
    equip_slot: i32,
}

fn item_meta(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    layout: &FarmLayout,
    caches: &FarmCaches,
    item_ptr: u64,
    round_cache: &mut HashMap<u64, Option<ItemMeta>>,
) -> Result<Option<ItemMeta>, GameError> {
    if let Some(cached) = round_cache.get(&item_ptr) {
        return Ok(*cached);
    }
    let read_inner = || -> Result<Option<ItemMeta>, GameError> {
        check_object(mem, offsets, item_ptr, &layout.item.check, caches)?;
        let it = &layout.item;
        let item_type = read_scalar_i32(mem, item_ptr + it.item_type.offset, it.item_type.size)?;
        let rarity = read_scalar_i32(mem, item_ptr + it.rarity.offset, it.rarity.size)?;
        let equip_slot = match it.equip_slot {
            Some(loc) => read_scalar_i32(mem, item_ptr + loc.offset, loc.size)?,
            None => 0,
        };
        Ok(Some(ItemMeta {
            item_type,
            rarity,
            equip_slot,
        }))
    };
    let result = soft(read_inner(), None)?;
    round_cache.insert(item_ptr, result);
    Ok(result)
}

#[allow(clippy::too_many_arguments)] // 采集上下文与多个并行输出缓冲显式透传
fn accumulate_slot_totals(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    layout: &FarmLayout,
    caches: &FarmCaches,
    arr_ptr: u64,
    slot_totals: &mut HashMap<u64, i64>,
    slot_meta: &mut HashMap<u64, ItemMeta>,
    round_cache: &mut HashMap<u64, Option<ItemMeta>>,
    saw_material_slot: &mut bool,
    issues: &mut Vec<String>,
) -> Result<(), GameError> {
    let arr = match read_ref_array(mem, offsets, arr_ptr, MAX_ARRAY_LEN) {
        Ok(a) => a,
        Err(e @ GameError::ProcessExited { .. }) => return Err(e),
        Err(_) => {
            issues.push("背包或仓库格子数组读取失败，本轮格子物品暂缺".to_owned());
            return Ok(());
        }
    };
    let mut skipped_slots = 0usize;
    for slot_ptr in arr.into_iter().filter(|p| *p != 0) {
        let mut slot_res = || -> Result<(), GameError> {
            check_object(mem, offsets, slot_ptr, &layout.slot.check, caches)?;
            let item_ptr = read_u64_at(mem, slot_ptr + layout.slot.item)?;
            let count = read_i32_exact(mem, slot_ptr + layout.slot.count)?;
            if item_ptr != 0
                && count > 0
                && let Some(meta) = item_meta(mem, offsets, layout, caches, item_ptr, round_cache)?
            {
                if meta.item_type == layout.item.material_value {
                    *saw_material_slot = true;
                } else {
                    let entry = slot_totals.entry(item_ptr).or_insert(0);
                    *entry = entry.saturating_add(i64::from(count));
                    slot_meta.insert(item_ptr, meta);
                }
            }
            Ok(())
        };
        match slot_res() {
            Ok(()) => {}
            Err(e @ GameError::ProcessExited { .. }) => return Err(e),
            Err(_) => skipped_slots += 1,
        }
    }
    if skipped_slots > 0 {
        issues.push("部分背包或仓库格子的类结构核对未通过，已跳过异常格子".to_owned());
    }
    Ok(())
}

fn strip_trailing_digits(s: &str) -> String {
    let trimmed = s.trim_end_matches(|c: char| c.is_ascii_digit());
    if trimmed.is_empty() {
        s.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn enc_body(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    caches: &FarmCaches,
    enc_ptr: u64,
    enc_l: &EncounterLayouts,
) -> Result<(i64, i64), GameError> {
    if enc_ptr == 0 {
        return Ok((0, 0));
    }
    match check_object(mem, offsets, enc_ptr, &enc_l.check_enc, caches) {
        Ok(()) => {}
        Err(e @ GameError::ProcessExited { .. }) => return Err(e),
        Err(_) => return Ok((0, 0)),
    }
    let enemies_arr = read_u64_at(mem, enc_ptr + enc_l.enemies)?;
    let enemies = read_ref_array(mem, offsets, enemies_arr, MAX_ARRAY_LEN)?;
    let mut xp = 0i64;
    let mut mobs = 0i64;
    for e_ptr in enemies.into_iter().filter(|p| *p != 0) {
        match check_object(mem, offsets, e_ptr, &enc_l.check_spawn, caches) {
            Ok(()) => {
                let cnt = read_i32_exact(mem, e_ptr + enc_l.count)?.max(0);
                let planned = read_i64_exact(mem, e_ptr + enc_l.planned_xp)?.max(0);
                xp = xp.saturating_add(i64::from(cnt).saturating_mul(planned));
                mobs = mobs.saturating_add(i64::from(cnt));
            }
            Err(e @ GameError::ProcessExited { .. }) => return Err(e),
            Err(_) => {}
        }
    }
    Ok((xp, mobs))
}

#[allow(clippy::too_many_arguments)] // 地图经验估算输入参数显式透传
fn estimate_map_xp(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    layout: &FarmLayout,
    caches: &FarmCaches,
    map_ptr: u64,
    enemy_min: i32,
    enemy_max: i32,
    max_enc: i32,
    map_exp_mult: f32,
    xp_cfg: Option<&XpConfig>,
    player_level: i32,
    issues: &mut Vec<String>,
) -> Result<(String, i64, f64), GameError> {
    let enemy_level_i64 = (i64::from(enemy_min) + i64::from(enemy_max)) / 2;
    let enemy_level = i32::try_from(enemy_level_i64).unwrap_or(1).max(1);
    let encounters_fallback = f64::from(max_enc.max(1));

    if let (Some(pool_off), Some(enc_l)) = (layout.map.normal_pool, layout.encounters.as_ref()) {
        let pool_arr = read_u64_at(mem, map_ptr + pool_off)?;
        if let Ok(pool_items) = read_ref_array(mem, offsets, pool_arr, MAX_ARRAY_LEN) {
            let mut samples = Vec::new();
            for ep in pool_items.into_iter().filter(|p| *p != 0) {
                if check_object(mem, offsets, ep, &enc_l.check_enc, caches).is_err() {
                    continue;
                }
                let weight = f64::from(soft(read_f32(mem, ep + enc_l.weight), 0.0)?).max(0.0);
                let (xp, mobs) = enc_body(mem, offsets, caches, ep, enc_l)?;
                samples.push((weight, xp, mobs));
            }
            if !samples.is_empty() {
                let sum_w: f64 = samples.iter().map(|s| s.0).sum();
                let (pool_xp, pool_mobs) = if sum_w > 0.0 {
                    let wx: f64 = samples.iter().map(|s| s.0 * s.1 as f64).sum();
                    let wm: f64 = samples.iter().map(|s| s.0 * s.2 as f64).sum();
                    (wx / sum_w, wm / sum_w)
                } else {
                    let n = samples.len() as f64;
                    let ax: f64 = samples.iter().map(|s| s.1 as f64).sum();
                    let am: f64 = samples.iter().map(|s| s.2 as f64).sum();
                    (ax / n, am / n)
                };
                if pool_xp > 0.0 {
                    let est_enc = f64::from(max_enc.max(1));
                    let base_xp_run = pool_xp * est_enc;
                    let boss_xp = match layout.map.boss_encounter {
                        Some(boff) => {
                            let bptr = read_u64_at(mem, map_ptr + boff)?;
                            enc_body(mem, offsets, caches, bptr, enc_l)?.0
                        }
                        None => 0,
                    };
                    let rounded = base_xp_run.round_ties_even();
                    let base_int = if rounded >= i64::MAX as f64 || !rounded.is_finite() {
                        i64::MAX
                    } else {
                        rounded as i64
                    };
                    let total = base_int.saturating_add(boss_xp);
                    return Ok((
                        "encounter_template".to_owned(),
                        total.max(0),
                        pool_mobs * est_enc,
                    ));
                }
                let kills = pool_mobs.max(1.0) * encounters_fallback;
                let kills_int = kills.round_ties_even().max(1.0) as i64;
                if let Some(cfg) = xp_cfg {
                    let per_mob = deskrawl_core::farm_stats::non_plan_mob_xp(
                        cfg,
                        100,
                        enemy_level,
                        player_level,
                        0.0,
                        map_exp_mult,
                    );
                    return Ok((
                        "level_formula".to_owned(),
                        per_mob.saturating_mul(kills_int),
                        kills,
                    ));
                }
            }
        }
    }

    if layout.encounters.is_none() {
        issues.push("遭遇池可选字段未识别，非计划地图经验按标称遭遇数保守估算".to_owned());
    }
    let kills = encounters_fallback;
    let est = match xp_cfg {
        Some(cfg) => {
            let per_mob = deskrawl_core::farm_stats::non_plan_mob_xp(
                cfg,
                100,
                enemy_level,
                player_level,
                0.0,
                map_exp_mult,
            );
            per_mob.saturating_mul(kills as i64)
        }
        None => 0,
    };
    Ok(("level_formula".to_owned(), est.max(0), kills))
}

// ---- 单轮完整采集 ----

fn read_farm(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    status: &GameStatus,
    layout: &FarmLayout,
    caches: &FarmCaches,
) -> Result<FarmSample, GameError> {
    let mut sample = FarmSample {
        layout_ok: true,
        area: status.area.clone(),
        game_state: status.game_state.clone(),
        map_loaded: status.map_loaded,
        gm_run_active: status.run_active,
        completion_shown: status.completion_shown,
        ..FarmSample::default()
    };
    let mut issues = Vec::new();
    let mut item_round_cache: HashMap<u64, Option<ItemMeta>> = HashMap::new();

    let read_singleton = |spec: &SingletonSpec,
                          check: &ClassCheck,
                          label: &str,
                          issues: &mut Vec<String>|
     -> Result<u64, GameError> {
        match singleton_object(mem, offsets, spec, check) {
            Ok(v) => Ok(v),
            Err(e @ GameError::ProcessExited { .. }) => Err(e),
            Err(_) => {
                issues.push(format!("{label} 单例尚未就绪或未通过类结构核对"));
                Ok(0)
            }
        }
    };

    let gm_obj = read_singleton(&layout.gm, &layout.checks.gm, "GameManager", &mut issues)?;
    let area_obj = read_singleton(
        &layout.area,
        &layout.checks.area,
        "GameAreaManager",
        &mut issues,
    )?;
    let save_obj = read_singleton(&layout.save, &layout.checks.save, "SaveSystem", &mut issues)?;
    let inv_obj = read_singleton(&layout.inv, &layout.checks.inv, "Inventory", &mut issues)?;
    let storage_obj = read_singleton(
        &layout.storage,
        &layout.checks.storage,
        "Storage",
        &mut issues,
    )?;
    let equip_obj = read_singleton(
        &layout.equip,
        &layout.checks.equip,
        "EquipmentManager",
        &mut issues,
    )?;
    let player_obj = read_singleton(
        &layout.player,
        &layout.checks.player,
        "PlayerData",
        &mut issues,
    )?;

    if sample.area.is_none()
        && area_obj != 0
        && let Ok(v) = read_scalar_i32(
            mem,
            area_obj + layout.area_area.offset,
            layout.area_area.size,
        )
    {
        let name = const_name_or_number(&layout.area_constants, i64::from(v));
        sample.area = Some(name);
    }
    if save_obj != 0 {
        match read_scalar_i32(
            mem,
            save_obj + layout.save_mode.offset,
            layout.save_mode.size,
        ) {
            Ok(v) => {
                sample.character_mode = layout
                    .save_mode_constants
                    .iter()
                    .find(|(_, val)| *val == i64::from(v))
                    .map(|(n, _)| n.clone());
            }
            Err(e @ GameError::ProcessExited { .. }) => return Err(e),
            Err(_) => issues.push("角色模式字段读取失败".to_owned()),
        }
    }

    // 已完成键集合
    let mut completed_set: HashSet<String> = HashSet::new();
    match static_block_for(mem, offsets, &layout.save.slots, &layout.save.class) {
        Ok((_, statics)) if statics != 0 => {
            let hs = read_u64_at(mem, statics + layout.completed_set)?;
            if hs != 0 {
                match read_hashset_strings(mem, offsets, hs) {
                    Ok(s) => completed_set = s,
                    Err(e @ GameError::ProcessExited { .. }) => return Err(e),
                    Err(_) => {
                        issues.push("完成地图键集合读取失败，本轮前置完成判定不可用".to_owned())
                    }
                }
            }
        }
        Ok(_) => {}
        Err(e @ GameError::ProcessExited { .. }) => return Err(e),
        Err(_) => issues.push("SaveSystem 静态区不可读，完成地图集合暂缺".to_owned()),
    }

    // 当前难度
    match static_block_for(
        mem,
        offsets,
        &layout.diff_static.slots,
        &layout.diff_static.class,
    ) {
        Ok((_, statics)) if statics != 0 => {
            match read_i32_exact(mem, statics + layout.diff_static.field_offset) {
                Ok(v) => {
                    sample.difficulty_value = v;
                    sample.difficulty_name = layout
                        .world_diff_constants
                        .iter()
                        .find(|(_, val)| *val == i64::from(v))
                        .map(|(n, _)| n.clone());
                    if let Some(dname) = &sample.difficulty_name
                        && let Some((_, mv)) =
                            layout.mask_constants.iter().find(|(n, _)| n == dname)
                    {
                        let expected = i64::from(entry_mask_bit(v));
                        if *mv != expected {
                            issues.push(
                                "难度掩码枚举常量与位移掩码不一致，已按游戏掩码规则计算".to_owned(),
                            );
                        }
                    }
                }
                Err(e @ GameError::ProcessExited { .. }) => return Err(e),
                Err(_) => issues.push("当前难度静态字段读取失败".to_owned()),
            }
        }
        Ok(_) => issues.push("当前难度静态字段区尚未初始化".to_owned()),
        Err(e @ GameError::ProcessExited { .. }) => return Err(e),
        Err(_) => issues.push("当前难度静态类引用未解析".to_owned()),
    }

    // GameConfig
    let mut xp_config: Option<XpConfig> = None;
    let mut min_mythic_diff = 0i32;
    let mut is_demo = false;
    if gm_obj != 0 {
        let cfg_ptr = read_u64_at(mem, gm_obj + layout.gm_config)?;
        if cfg_ptr != 0 {
            match check_object(mem, offsets, cfg_ptr, &layout.config.check, caches) {
                Ok(()) => {
                    let c = &layout.config;
                    let read_res = (|| -> Result<XpConfig, GameError> {
                        Ok(XpConfig {
                            mobs_l1: read_i32_exact(mem, cfg_ptr + c.mobs_l1)?,
                            mobs_l5: read_i32_exact(mem, cfg_ptr + c.mobs_l5)?,
                            mobs_l15: read_i32_exact(mem, cfg_ptr + c.mobs_l15)?,
                            mobs_l50: read_i32_exact(mem, cfg_ptr + c.mobs_l50)?,
                            mobs_max: read_i32_exact(mem, cfg_ptr + c.mobs_max)?,
                            max_player_level: read_i32_exact(mem, cfg_ptr + c.max_player_level)?,
                            xp_per_base_health: read_f32(mem, cfg_ptr + c.xp_per_base_health)?,
                            xp_per_level_scale: read_f32(mem, cfg_ptr + c.xp_per_level_scale)?,
                            xp_zero_under_level: read_i32_exact(
                                mem,
                                cfg_ptr + c.xp_zero_under_level,
                            )?,
                        })
                    })();
                    match read_res {
                        Ok(cfg) => {
                            sample.max_level = cfg.max_player_level;
                            xp_config = Some(cfg);
                        }
                        Err(e @ GameError::ProcessExited { .. }) => return Err(e),
                        Err(_) => issues.push("GameConfig 经验参数字段读取失败".to_owned()),
                    }
                    match read_bool_strict(mem, cfg_ptr + c.is_demo) {
                        Ok(v) => is_demo = v,
                        Err(e @ GameError::ProcessExited { .. }) => return Err(e),
                        Err(_) => {
                            issues.push("GameConfig.IsDemo 布尔字节异常，按非试玩处理".to_owned())
                        }
                    }
                    sample.is_demo = is_demo;
                    match read_i32_exact(mem, cfg_ptr + c.min_mythic_difficulty) {
                        Ok(v) => min_mythic_diff = v,
                        Err(e @ GameError::ProcessExited { .. }) => return Err(e),
                        Err(_) => issues.push("MinMythicDifficulty 读取失败".to_owned()),
                    }
                    // 难度档位倍率
                    match read_ref_array(
                        mem,
                        offsets,
                        read_u64_at(mem, cfg_ptr + c.difficulty_tiers)?,
                        256,
                    ) {
                        Ok(tiers) => {
                            let mut found = false;
                            for tptr in tiers.into_iter().filter(|p| *p != 0) {
                                if check_object(mem, offsets, tptr, &layout.tier.check, caches)
                                    .is_err()
                                {
                                    continue;
                                }
                                let dv = read_i32_exact(mem, tptr + layout.tier.difficulty)?;
                                if dv == sample.difficulty_value {
                                    sample.base_exp_multiplier =
                                        read_f32(mem, tptr + layout.tier.exp_mult)?;
                                    sample.gold_bonus_per_map_level =
                                        read_f32(mem, tptr + layout.tier.gold_bonus)?;
                                    sample.loot_bonus_per_map_level =
                                        read_f32(mem, tptr + layout.tier.loot_bonus)?;
                                    found = true;
                                    break;
                                }
                            }
                            if !found && sample.difficulty_name.is_some() {
                                issues
                                    .push("未找到当前难度的配置档位，经验倍率回退 1.0".to_owned());
                            }
                        }
                        Err(e @ GameError::ProcessExited { .. }) => return Err(e),
                        Err(_) => {
                            issues.push("DifficultyTiers 数组读取失败，倍率回退默认值".to_owned())
                        }
                    }
                }
                Err(e @ GameError::ProcessExited { .. }) => return Err(e),
                Err(_) => issues.push("GameConfig 类结构核对未通过".to_owned()),
            }
        }
    }
    sample.xp_config = xp_config;
    sample.min_mythic_difficulty = min_mythic_diff;
    sample.min_mythic_difficulty_name = layout
        .world_diff_constants
        .iter()
        .find(|(_, v)| *v == i64::from(min_mythic_diff))
        .map(|(n, _)| n.clone());
    sample.is_demo = is_demo;

    // 等级与当前经验
    if player_obj != 0 {
        let decode_player = (|| -> Option<(i32, i64)> {
            let lraw = read_bytes(
                mem,
                player_obj + layout.level_obs.field_offset,
                layout.level_obs.size,
            )
            .ok()?;
            let lhash = slice_u32(&lraw, layout.level_obs.rel_hash)?;
            let lh = slice_u32(&lraw, layout.level_obs.rel_hidden)?;
            let lk = slice_u32(&lraw, layout.level_obs.rel_key)?;
            let level = obscured::decode_int(lhash, lh, lk).ok()?;

            let xraw = read_bytes(
                mem,
                player_obj + layout.xp_obs.field_offset,
                layout.xp_obs.size,
            )
            .ok()?;
            let xhash = slice_u32(&xraw, layout.xp_obs.rel_hash)?;
            let xh = slice_u64(&xraw, layout.xp_obs.rel_hidden)?;
            let xk = slice_u64(&xraw, layout.xp_obs.rel_key)?;
            let xp = obscured::decode_long(xhash, xh, xk).ok()?;
            Some((level, xp))
        })();
        match decode_player {
            Some((lv, xp)) => {
                sample.level = Some(lv);
                sample.current_xp = Some(xp);
                if lv >= 1 {
                    sample.xp_to_next = xp_config.map(|c| xp_to_next(&c, lv));
                }
            }
            None => {
                issues.push("玩家等级或当前经验完整性校验失败，本轮经验数据暂缺".to_owned());
            }
        }
    }

    // 原生地图名称偏移自洽定位
    let map_ptrs: Vec<u64> = match area_obj {
        0 => Vec::new(),
        _ => {
            let arr_ptr = read_u64_at(mem, area_obj + layout.area_maps)?;
            match read_ref_array(mem, offsets, arr_ptr, MAX_MAPS) {
                Ok(v) => v.into_iter().filter(|p| *p != 0).collect(),
                Err(e @ GameError::ProcessExited { .. }) => return Err(e),
                Err(_) => {
                    issues.push("全地图数组读取失败".to_owned());
                    Vec::new()
                }
            }
        }
    };
    let cached_name_off = *FarmCaches::lock(&caches.name_offset);
    let mut map_names: HashMap<u64, Option<String>> = HashMap::new();
    if let Some(off) = cached_name_off {
        for m in &map_ptrs {
            map_names.insert(
                *m,
                soft(
                    map_native_name(mem, Some(off), layout.cached_ptr_offset, *m),
                    None,
                )?,
            );
        }
        let valid = map_names.values().filter(|n| n.is_some()).count();
        if !map_ptrs.is_empty() && valid == 0 {
            FarmCaches::lock(&caches.name_offset).take();
            map_names.clear();
        }
    }
    if map_names.is_empty() && !map_ptrs.is_empty() {
        let detected = detect_name_offset(mem, offsets, layout, &map_ptrs, caches)?;
        if let Some(off) = detected {
            *FarmCaches::lock(&caches.name_offset) = Some(off);
            for m in &map_ptrs {
                map_names.insert(
                    *m,
                    soft(
                        map_native_name(mem, Some(off), layout.cached_ptr_offset, *m),
                        None,
                    )?,
                );
            }
        } else {
            issues.push("地图原生名称缓冲自洽定位失败，本轮地图资产键暂缺".to_owned());
        }
    }
    let read_map_name = |map_obj: u64, issues: &mut Vec<String>| -> Option<String> {
        if let Some(n) = map_names.get(&map_obj) {
            return n.clone();
        }
        match map_native_name(
            mem,
            *FarmCaches::lock(&caches.name_offset),
            layout.cached_ptr_offset,
            map_obj,
        ) {
            Ok(v) => v,
            Err(_) => {
                issues.push("地图原生名称读取失败".to_owned());
                None
            }
        }
    };

    // 当前地图资产键
    let mut active_map_key: Option<String> = None;
    if gm_obj != 0 {
        let active_map_obj = read_u64_at(mem, gm_obj + layout.gm_active_map)?;
        if active_map_obj != 0 {
            active_map_key = read_map_name(active_map_obj, &mut issues);
        }
    }
    sample.map_key = active_map_key.clone();

    // 当前局 RunPlan 收益
    if let (Some(plan_off), Some(run_l)) = (layout.gm_plan, layout.run.as_ref())
        && gm_obj != 0
    {
        let plan_ptr = read_u64_at(mem, gm_obj + plan_off)?;
        if plan_ptr != 0 && active_map_key.is_some() {
            match check_object(mem, offsets, plan_ptr, &run_l.check_plan, caches) {
                Ok(()) => {
                    let map_id_ptr = read_u64_at(mem, plan_ptr + run_l.map_id)?;
                    let plan_map_id = read_string(mem, offsets, map_id_ptr, MAX_STRING_CHARS)?;
                    if Some(&plan_map_id) == active_map_key.as_ref() {
                        let waves_arr = read_u64_at(mem, plan_ptr + run_l.waves)?;
                        let waves = read_ref_array(mem, offsets, waves_arr, MAX_ARRAY_LEN)?;
                        let mut planned_xp = 0i64;
                        let mut planned_gold = 0i64;
                        let mut potion_charges = 0i64;
                        for wptr in waves.into_iter().filter(|p| *p != 0) {
                            if check_object(mem, offsets, wptr, &run_l.check_wave, caches).is_err()
                            {
                                continue;
                            }
                            let enemies_arr = read_u64_at(mem, wptr + run_l.enemies)?;
                            if let Ok(enemies) =
                                read_ref_array(mem, offsets, enemies_arr, MAX_ARRAY_LEN)
                            {
                                for ep in enemies.into_iter().filter(|p| *p != 0) {
                                    if check_object(mem, offsets, ep, &run_l.check_enemy, caches)
                                        .is_ok()
                                    {
                                        let cnt =
                                            read_i32_exact(mem, ep + run_l.enemy_count)?.max(0);
                                        let xpv = read_i64_exact(mem, ep + run_l.enemy_xp)?.max(0);
                                        planned_xp = planned_xp
                                            .saturating_add(i64::from(cnt).saturating_mul(xpv));
                                    }
                                }
                            }
                            let loot_ptr = read_u64_at(mem, wptr + run_l.loot)?;
                            if loot_ptr != 0
                                && check_object(mem, offsets, loot_ptr, &run_l.check_loot, caches)
                                    .is_ok()
                            {
                                planned_gold = planned_gold.saturating_add(i64::from(
                                    read_i32_exact(mem, loot_ptr + run_l.gold)?,
                                ));
                                potion_charges = potion_charges.saturating_add(i64::from(
                                    read_i32_exact(mem, loot_ptr + run_l.potion)?,
                                ));
                            }
                        }
                        sample.active_run = Some(ActiveRunSummary {
                            map_key: plan_map_id,
                            planned_xp,
                            planned_gold,
                            potion_charges,
                        });
                    }
                }
                Err(e @ GameError::ProcessExited { .. }) => return Err(e),
                Err(_) => {
                    issues.push("当前局 RunPlan 类结构核对未通过，本轮不采用计划经验".to_owned())
                }
            }
        }
    }

    // SaveSystem 物品字典：asset <-> ItemData* 映射
    let mut asset_of_ptr: HashMap<u64, String> = HashMap::new();
    if save_obj != 0 {
        let dict_ptr = read_u64_at(mem, save_obj + layout.save_items_dict)?;
        match read_dict_raw(mem, offsets, dict_ptr, caches) {
            Ok(Some((dl, data))) => {
                for chunk in data.chunks_exact(dl.stride as usize) {
                    if chunk_i32(chunk, dl.next).is_none_or(|n| n < -1) {
                        continue;
                    }
                    let key_ptr = chunk_u64(chunk, dl.key).unwrap_or(0);
                    let val_ptr = chunk_u64(chunk, dl.value).unwrap_or(0);
                    if key_ptr == 0 || val_ptr == 0 {
                        continue;
                    }
                    if let Ok(text) = read_string(mem, offsets, key_ptr, MAX_STRING_CHARS)
                        && !text.is_empty()
                    {
                        asset_of_ptr.insert(val_ptr, text);
                    }
                }
            }
            Ok(None) => {}
            Err(e @ GameError::ProcessExited { .. }) => return Err(e),
            Err(_) => issues.push("物品定义字典读取失败，物品资源名反查不可用".to_owned()),
        }
    }

    // 材料字典与全容器精确余额
    let mut mat_balance: HashMap<u64, i64> = HashMap::new();
    let mut observed_items: Vec<FarmObservedItem> = Vec::new();
    let mut missing_asset_reported = false;
    if inv_obj != 0 {
        let dict_ptr = read_u64_at(mem, inv_obj + layout.inv_mat_dict)?;
        match read_dict_raw(mem, offsets, dict_ptr, caches) {
            Ok(Some((dl, data))) => {
                for chunk in data.chunks_exact(dl.stride as usize) {
                    if chunk_i32(chunk, dl.next).is_none_or(|n| n < -1) {
                        continue;
                    }
                    let key_ptr = chunk_u64(chunk, dl.key).unwrap_or(0);
                    if key_ptr == 0 {
                        continue;
                    }
                    let qty = chunk_i32(chunk, dl.value).unwrap_or(0).max(0);
                    let Some(meta) =
                        item_meta(mem, offsets, layout, caches, key_ptr, &mut item_round_cache)?
                    else {
                        continue;
                    };
                    if meta.item_type == layout.item.material_value {
                        if qty <= 0 {
                            continue;
                        }
                        let entry = mat_balance.entry(key_ptr).or_insert(0);
                        *entry = entry.saturating_add(i64::from(qty));
                        let asset = asset_of_ptr.get(&key_ptr).cloned();
                        match asset {
                            Some(asset) => observed_items.push(FarmObservedItem {
                                asset,
                                item_type: meta.item_type,
                                equip_slot: meta.equip_slot,
                                rarity: meta.rarity,
                                qty: i64::from(qty),
                                uid: None,
                                is_minion: false,
                            }),
                            None if !missing_asset_reported => {
                                missing_asset_reported = true;
                                issues.push(
                                    "部分材料物品未在物品定义字典中匹配到资源名，已跳过展示"
                                        .to_owned(),
                                );
                            }
                            None => {}
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(e @ GameError::ProcessExited { .. }) => return Err(e),
            Err(_) => issues.push("背包材料数量字典读取失败，本轮材料余额不可用".to_owned()),
        }
    }

    // 背包与仓库格子（材料仅在字典计；非材料按资源名汇总为一条无 uid 记录）
    let mut slot_totals_by_ptr: HashMap<u64, i64> = HashMap::new();
    let mut slot_meta_by_ptr: HashMap<u64, ItemMeta> = HashMap::new();
    let mut saw_material_slot = false;
    let inv_slots_ptr = if inv_obj != 0 {
        read_u64_at(mem, inv_obj + layout.inv_slots)?
    } else {
        0
    };
    let storage_slots_ptr = if storage_obj != 0 {
        read_u64_at(mem, storage_obj + layout.storage_slots)?
    } else {
        0
    };
    for arr_ptr in [inv_slots_ptr, storage_slots_ptr] {
        accumulate_slot_totals(
            mem,
            offsets,
            layout,
            caches,
            arr_ptr,
            &mut slot_totals_by_ptr,
            &mut slot_meta_by_ptr,
            &mut item_round_cache,
            &mut saw_material_slot,
            &mut issues,
        )?;
    }
    if saw_material_slot {
        issues.push("材料物品同时存在于背包或仓库格子中，材料精确余额仍以材料字典为准".to_owned());
    }
    // 按 asset 聚合非材料格子数量
    let mut non_mat_by_asset: BTreeMap<String, (ItemMeta, i64)> = BTreeMap::new();
    let mut missing_slot_asset = false;
    for (item_ptr, total) in &slot_totals_by_ptr {
        let Some(meta) = slot_meta_by_ptr.get(item_ptr) else {
            continue;
        };
        match asset_of_ptr.get(item_ptr) {
            Some(asset) => {
                let entry = non_mat_by_asset.entry(asset.clone()).or_insert((*meta, 0));
                entry.1 = entry.1.saturating_add(*total);
            }
            None => missing_slot_asset = true,
        }
    }
    if missing_slot_asset {
        issues.push("部分格子物品未在物品定义字典中匹配到资源名，已跳过展示".to_owned());
    }
    for (asset, (meta, qty)) in non_mat_by_asset {
        observed_items.push(FarmObservedItem {
            asset,
            item_type: meta.item_type,
            equip_slot: meta.equip_slot,
            rarity: meta.rarity,
            qty,
            uid: None,
            is_minion: false,
        });
    }

    // 穿戴字典（按槽位 Int32 键配对 uid）
    if equip_obj != 0 {
        let items_dict = read_u64_at(mem, equip_obj + layout.wear_items_dict)?;
        let uids_dict = read_u64_at(mem, equip_obj + layout.wear_uids_dict)?;
        let mut wear_items: BTreeMap<i32, u64> = BTreeMap::new();
        let mut wear_uids: BTreeMap<i32, String> = BTreeMap::new();
        let mut wear_read_failed = false;
        match read_dict_raw(mem, offsets, items_dict, caches) {
            Ok(Some((dl, data))) => {
                for chunk in data.chunks_exact(dl.stride as usize) {
                    if chunk_i32(chunk, dl.next).is_none_or(|n| n < -1) {
                        continue;
                    }
                    let slot_key = chunk_i32(chunk, dl.key).unwrap_or(-1);
                    let item_ptr = chunk_u64(chunk, dl.value).unwrap_or(0);
                    if item_ptr != 0 {
                        wear_items.insert(slot_key, item_ptr);
                    }
                }
            }
            Ok(None) => {}
            Err(e @ GameError::ProcessExited { .. }) => return Err(e),
            Err(_) => wear_read_failed = true,
        }
        match read_dict_raw(mem, offsets, uids_dict, caches) {
            Ok(Some((dl, data))) => {
                for chunk in data.chunks_exact(dl.stride as usize) {
                    if chunk_i32(chunk, dl.next).is_none_or(|n| n < -1) {
                        continue;
                    }
                    let slot_key = chunk_i32(chunk, dl.key).unwrap_or(-1);
                    let str_ptr = chunk_u64(chunk, dl.value).unwrap_or(0);
                    if str_ptr != 0
                        && let Ok(text) = read_string(mem, offsets, str_ptr, 256)
                        && !text.trim().is_empty()
                    {
                        wear_uids.insert(slot_key, text);
                    }
                }
            }
            Ok(None) => {}
            Err(e @ GameError::ProcessExited { .. }) => return Err(e),
            Err(_) => wear_read_failed = true,
        }
        if wear_read_failed {
            issues.push("穿戴字典读取失败，本轮穿戴装备未计入观测".to_owned());
        } else {
            let mut uid_mismatch = false;
            for (slot_id, item_ptr) in wear_items {
                let uid = match wear_uids.get(&slot_id) {
                    Some(u) if !u.is_empty() && u.len() <= 256 => Some(u.clone()),
                    _ => {
                        uid_mismatch = true;
                        None
                    }
                };
                let Some(meta) = item_meta(
                    mem,
                    offsets,
                    layout,
                    caches,
                    item_ptr,
                    &mut item_round_cache,
                )?
                else {
                    continue;
                };
                let Some(asset) = asset_of_ptr.get(&item_ptr).cloned() else {
                    if !missing_asset_reported {
                        missing_asset_reported = true;
                        issues.push("部分穿戴物品未匹配到资源名，已跳过".to_owned());
                    }
                    continue;
                };
                let is_minion = layout.minion_slot_id == Some(slot_id)
                    || (layout.minion_equip_slot_type.is_some()
                        && Some(meta.equip_slot) == layout.minion_equip_slot_type);
                observed_items.push(FarmObservedItem {
                    asset,
                    item_type: meta.item_type,
                    equip_slot: meta.equip_slot,
                    rarity: meta.rarity,
                    qty: 1,
                    uid,
                    is_minion,
                });
            }
            if uid_mismatch {
                issues.push(
                    "部分穿戴槽位定义字典与实例 ID 字典未完全配对，对应物品按数量差分统计"
                        .to_owned(),
                );
            }
        }
    }
    sample.observed_items = observed_items;

    // 通知日志类别计数
    if let Some(log_l) = &layout.log
        && let Ok((_, statics)) = static_block_for(
            mem,
            offsets,
            &log_l.static_class.slots,
            &log_l.static_class.class,
        )
        && statics != 0
    {
        let list_ptr = read_u64_at(mem, statics + log_l.static_class.field_offset)?;
        if list_ptr != 0 {
            let list_class = read_u64_at(mem, list_ptr + offsets.object_class)?;
            if let Ok(layers) = class_chain(mem, offsets, list_class) {
                let size_off = chain_field_offset(&layers, &["_size", "size"]);
                let items_off = chain_field_offset(&layers, &["_items", "items"]);
                if let (Some(so), Some(io)) = (size_off, items_off)
                    && let (Ok(so_u), Ok(io_u)) = (u64::try_from(so), u64::try_from(io))
                    && let Ok(size) = read_i32_exact(mem, list_ptr + so_u)
                    && (0..=MAX_LOG_ITEMS).contains(&size)
                {
                    let arr = read_u64_at(mem, list_ptr + io_u)?;
                    let arr_len = if arr != 0 {
                        read_u64_at(mem, arr + offsets.array_length)?
                    } else {
                        0
                    };
                    if size == 0 {
                        sample.log_counts = Some(FarmLogCounts {
                            total_size: 0,
                            item_acquired: 0,
                            item_disposed: 0,
                            item_lost: 0,
                        });
                    } else if arr != 0 && i64::try_from(arr_len).unwrap_or(-1) >= i64::from(size) {
                        let ptrs = read_ref_array(mem, offsets, arr, arr_len.min(MAX_ARRAY_LEN));
                        if let Ok(ptrs) = ptrs {
                            let mut counts = FarmLogCounts {
                                total_size: i64::from(size),
                                item_acquired: 0,
                                item_disposed: 0,
                                item_lost: 0,
                            };
                            for ep in ptrs
                                .into_iter()
                                .take(usize::try_from(size).unwrap_or(0))
                                .filter(|p| *p != 0)
                            {
                                match check_object(mem, offsets, ep, &log_l.check_entry, caches) {
                                    Ok(()) => {
                                        if let Ok(v) =
                                            read_i32_exact(mem, ep + log_l.category_offset)
                                        {
                                            if v == log_l.acquired_value {
                                                counts.item_acquired += 1;
                                            } else if v == log_l.disposed_value {
                                                counts.item_disposed += 1;
                                            } else if v == log_l.lost_value {
                                                counts.item_lost += 1;
                                            }
                                        }
                                    }
                                    Err(e @ GameError::ProcessExited { .. }) => return Err(e),
                                    Err(_) => {}
                                }
                            }
                            sample.log_counts = Some(counts);
                        }
                    }
                }
            }
        }
    }

    // 全地图遍历
    let diff_bit = entry_mask_bit(sample.difficulty_value);
    for map_ptr in map_ptrs {
        let map_res = (|| -> Result<FarmMapSample, GameError> {
            check_object(mem, offsets, map_ptr, &layout.map.check, caches)?;
            let ml = &layout.map;
            let map_type_value =
                read_scalar_i32(mem, map_ptr + ml.map_type.offset, ml.map_type.size)?;
            let map_type = ml
                .map_type_constants
                .iter()
                .find(|(_, v)| *v == i64::from(map_type_value))
                .map(|(n, _)| n.clone());
            let is_mythic_map = map_type_value == layout.mythic_value;
            let time_gate_unknown = matches!(map_type.as_deref(), Some("WorldBoss" | "Heroic"));
            let map_key = read_map_name(map_ptr, &mut issues);
            let name_key = map_key
                .as_deref()
                .map(strip_trailing_digits)
                .unwrap_or_default();
            let prereq_ptr = read_u64_at(mem, map_ptr + ml.prerequisite)?;
            let prereq_key = if prereq_ptr == 0 {
                None
            } else {
                read_map_name(prereq_ptr, &mut issues)
            };

            let prereq_exact = prereq_ptr == 0
                || match (&prereq_key, &sample.difficulty_name) {
                    (Some(k), Some(d)) => exact_completed(
                        &completed_set,
                        k,
                        d,
                        &layout.normal_diff_name,
                        &layout.diff_sep,
                    ),
                    _ => false,
                };
            let prereq_any = prereq_ptr == 0
                || prereq_key
                    .as_deref()
                    .map(|k| any_diff_completed(&completed_set, k, &layout.diff_sep))
                    .unwrap_or(false);

            let mut bool_anomaly = false;
            let is_unavailable = match read_bool_strict(mem, map_ptr + ml.is_unavailable) {
                Ok(v) => v,
                Err(e @ GameError::ProcessExited { .. }) => return Err(e),
                Err(_) => {
                    bool_anomaly = true;
                    false
                }
            };
            let is_locked_in_demo = if is_demo {
                match read_bool_strict(mem, map_ptr + ml.is_locked_in_demo) {
                    Ok(v) => v,
                    Err(e @ GameError::ProcessExited { .. }) => return Err(e),
                    Err(_) => {
                        bool_anomaly = true;
                        false
                    }
                }
            } else {
                false
            };
            if bool_anomaly {
                issues.push("地图布尔标志读取异常（非 0/1 字节），相关地图本轮不推荐".to_owned());
            }

            let mythic_min_diff_ok = if is_mythic_map {
                sample.difficulty_name.is_some() && sample.difficulty_value >= min_mythic_diff
            } else {
                true
            };

            let mythic_max_unlocked_tier: Option<i32> = if !is_mythic_map {
                None
            } else if !mythic_min_diff_ok {
                Some(0)
            } else if let Some(sep) = &layout.mythic_sep {
                let mk = map_key.as_deref().unwrap_or("");
                if mk.is_empty() {
                    Some(1)
                } else {
                    let mut unlocked = 1i32;
                    for t in 1..=MAX_MYTHIC_TIER_SCAN {
                        let pass = t == 1 || completed_set.contains(&format!("{mk}{sep}{}", t - 1));
                        if pass {
                            unlocked = t;
                        } else {
                            break;
                        }
                    }
                    Some(unlocked)
                }
            } else {
                None
            };
            let default_mythic_tier = if !is_mythic_map {
                0
            } else if mythic_min_diff_ok {
                mythic_max_unlocked_tier.unwrap_or(0).max(1)
            } else {
                0
            };

            let mythic_exp_bonus = read_f32(mem, map_ptr + ml.mythic_exp_bonus)?;
            let mythic_bonus = if is_mythic_map {
                (default_mythic_tier.clamp(0, MAX_MYTHIC_TIER_SCAN) as f32) * mythic_exp_bonus
            } else {
                0.0_f32
            };
            let map_exp_mult = sample.base_exp_multiplier + mythic_bonus;

            // 入场材料
            let mut requirements = Vec::new();
            let mut material_ok = true;
            let req_arr = read_u64_at(mem, map_ptr + ml.entry_requirements)?;
            let reqs = read_ref_array(mem, offsets, req_arr, MAX_MAP_REQUIREMENTS)?;
            for rptr in reqs.into_iter().filter(|p| *p != 0) {
                if check_object(mem, offsets, rptr, &layout.req.check, caches).is_err() {
                    issues.push("入场需求条目类结构核对未通过，已跳过".to_owned());
                    continue;
                }
                let diff_mask = read_i32_exact(mem, rptr + layout.req.difficulties)?;
                if !entry_requirement_matches(diff_mask, diff_bit) {
                    continue;
                }
                let item_ptr = read_u64_at(mem, rptr + layout.req.item)?;
                let native_item = if item_ptr == 0 {
                    0
                } else {
                    read_u64_at(mem, item_ptr + layout.cached_ptr_offset).unwrap_or(0)
                };
                if item_ptr == 0 || native_item == 0 {
                    continue;
                }
                let amount = i64::from(read_i32_exact(mem, rptr + layout.req.amount)?.max(0));
                let meta = item_meta(
                    mem,
                    offsets,
                    layout,
                    caches,
                    item_ptr,
                    &mut item_round_cache,
                )?;
                let owned = match meta {
                    Some(m) if m.item_type == layout.item.material_value => {
                        mat_balance.get(&item_ptr).copied().unwrap_or(0)
                    }
                    Some(_) => slot_totals_by_ptr.get(&item_ptr).copied().unwrap_or(0),
                    None => 0,
                };
                let sufficient = owned >= amount;
                material_ok &= sufficient;
                requirements.push(FarmRequirementView {
                    item_asset: asset_of_ptr.get(&item_ptr).cloned(),
                    required: amount,
                    owned,
                    sufficient,
                });
            }

            let enemy_min_level = read_i32_exact(mem, map_ptr + ml.enemy_min_level)?;
            let enemy_max_level = read_i32_exact(mem, map_ptr + ml.enemy_max_level)?;
            let max_encounters = read_i32_exact(mem, map_ptr + ml.max_encounters)?;
            let (xp_basis, xp_est, pool_mobs) = estimate_map_xp(
                mem,
                offsets,
                layout,
                caches,
                map_ptr,
                enemy_min_level,
                enemy_max_level,
                max_encounters,
                map_exp_mult,
                xp_config.as_ref(),
                sample.level.unwrap_or(1).max(1),
                &mut issues,
            )?;

            let eligible = prereq_exact
                && !is_unavailable
                && !is_locked_in_demo
                && material_ok
                && mythic_min_diff_ok
                && map_key.is_some()
                && !bool_anomaly;

            Ok(FarmMapSample {
                map_key,
                name_key,
                map_type,
                map_type_value,
                is_mythic_map,
                mythic_tier: default_mythic_tier,
                mythic_max_unlocked_tier,
                enemy_min_level,
                enemy_max_level,
                max_encounters,
                prereq_exact,
                prereq_any,
                is_unavailable,
                is_locked_in_demo,
                time_gate_unknown,
                mythic_min_diff_ok,
                material_ok,
                eligible,
                requirements,
                exp_multiplier_at_default_tier: map_exp_mult,
                xp_basis,
                xp_estimate_without_bonus: xp_est,
                pool_mobs_per_run: pool_mobs,
            })
        })();
        match map_res {
            Ok(m) => sample.maps.push(m),
            Err(e @ GameError::ProcessExited { .. }) => return Err(e),
            Err(_) => issues.push("部分地图读取异常或类结构核对未通过，已跳过".to_owned()),
        }
    }

    issues.sort();
    issues.dedup();
    sample.issues = issues;
    Ok(sample)
}

#[cfg(test)]
mod tests;
