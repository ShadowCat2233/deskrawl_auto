//! M13 深度托管设置（`DeepSettings` 及嵌套子设置）：全部 `#[serde(default)]` + `deny_unknown_fields`，
//! 默认值安全关闭所有自动写入动作，兼容 schema 1 旧文档（`docs/m13-spec.md` 7.1）。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// 地图 ID 字符集规则：`^[A-Za-z0-9_-]{1,64}$`。
pub fn valid_map_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn valid_name_token(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && !s.contains('\0')
}

/// 普通战斗中背包没有空格时的操作。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FullBag {
    /// 兼容原有配置，按正常结算流程处理。
    #[default]
    Ignore,
    /// 停下等待玩家。
    Pause,
    /// 回城按当前配置整理。
    ReturnTown,
}

/// 基础刷图策略。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FarmStrategy {
    /// 单图重刷。
    #[default]
    SingleMap,
    /// 双图交替轮刷。
    DualMap,
    /// 自动推图（按前置完成选下一关）。
    PushMap,
    /// 跨难度逐级推进。
    CrossDifficulty,
}

/// 优先玩法（世界首领或神话裂隙优先，条件不满足时冷却回退基础策略）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FarmPriority {
    /// 不优先特定玩法，只走基础策略。
    #[default]
    None,
    /// 世界首领优先。
    WorldBossFirst,
    /// 神话裂隙优先。
    MythicFirst,
}

/// 观星未命中时的处理方式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObserveMissAction {
    /// 回城整理后重进当前同一张图（默认）。
    #[default]
    ReenterSame,
    /// 回城整理后改刷指定图（`observe_switch_map_id`，为空时用 `secondary_map_id`）。
    SwitchMap,
}

/// 死亡恢复策略。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeathPolicy {
    /// 尽量原地复活。
    ReviveInPlace,
    /// 一律回城恢复。
    RetreatTown,
    /// 首次原地复活，本图死亡达上限后回城（默认）。
    #[default]
    ReviveThenTown,
}

/// 5 档品质桶的处置去向。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispositionAction {
    /// 保留（桶不参与处置）。
    #[default]
    Keep,
    /// 出售。
    Sell,
    /// 分解。
    Salvage,
    /// 存入仓库。
    Deposit,
}

/// 满仓溢出策略。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverflowPolicy {
    /// 暂停托管并提示清理（默认）。
    #[default]
    Pause,
    /// 只完成 `Deposit` 桶，暂停所有 `Sell`/`Salvage` 桶并在满仓时暂停。
    DepositOnly,
}

/// 品质分桶处置设置。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DispositionSettings {
    /// 是否启用按品质分桶处置（false 时沿用原 `action` + `make_plan` 逻辑）。
    pub enabled: bool,
    /// 普通桶去向。
    pub common: DispositionAction,
    /// 高级桶去向。
    pub uncommon: DispositionAction,
    /// 稀有桶去向。
    pub rare: DispositionAction,
    /// 传说桶去向。
    pub legendary: DispositionAction,
    /// 神圣桶去向（只允许 `keep` 或 `deposit`）。
    pub divine: DispositionAction,
    /// 满仓溢出策略。
    pub overflow_policy: OverflowPolicy,
}

impl Default for DispositionSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            common: DispositionAction::Keep,
            uncommon: DispositionAction::Keep,
            rare: DispositionAction::Keep,
            legendary: DispositionAction::Keep,
            divine: DispositionAction::Keep,
            overflow_policy: OverflowPolicy::Pause,
        }
    }
}

impl DispositionSettings {
    /// 指定品质桶常量名对应的去向（未知桶名返回 `Keep`）。
    pub fn action_for(&self, rarity_name: &str) -> DispositionAction {
        match rarity_name {
            "Common" => self.common,
            "Uncommon" => self.uncommon,
            "Rare" => self.rare,
            "Legendary" => self.legendary,
            "Divine" => self.divine,
            _ => DispositionAction::Keep,
        }
    }
}

/// 按部位（目标 `EquipSlotId` 常量名）的自动换装偏好模式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotEquipMode {
    /// 不限制品质与名称（沿用全局职业/词条等约束）。
    #[default]
    Unrestricted,
    /// 只接受暗金（`Legendary`）装备；配合 `legendary_base` 可指定具体暗金基础资源键。
    LegendaryOnly,
    /// 该部位不参与自动换装。
    Skip,
}

/// 单个部位的自动换装偏好。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SlotEquipPref {
    /// 偏好模式。
    pub mode: SlotEquipMode,
    /// 指定暗金的基础资源键（`legendary_only` 时生效；空表示任意暗金）。
    pub legendary_base: Option<String>,
    /// 过渡装规则：`legendary_only` 时允许先用未命中指定暗金的装备过渡（仍须满足提升门槛）。
    pub allow_transition: bool,
}

/// 自动换装设置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EquipUpgradeSettings {
    /// 是否启用自动换装。
    pub enabled: bool,
    /// 最小参考战力提升门槛（有限浮点 `0.0..=100_000.0`；要求 `delta >= 门槛` 且 `delta > 0`）。
    pub min_power_gain: f64,
    /// 跳过的 `EquipSlotId` 常量名列表。
    pub skip_slots: Vec<String>,
    /// 暗金（Legendary）职业常量名白名单（空列表表示不做额外白名单过滤）。
    pub legendary_classes: Vec<String>,
    /// 要求候选与当前装备词条全部可计入参考分（`uncounted == 0`）。
    pub require_counted_affixes: bool,
    /// 按部位（`EquipSlotId` 常量名）覆盖的换装偏好：不限制 / 只接受暗金（可指定暗金名与过渡装）/ 不参与。
    pub slot_prefs: BTreeMap<String, SlotEquipPref>,
}

impl Default for EquipUpgradeSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            min_power_gain: 1.0,
            skip_slots: Vec::new(),
            legendary_classes: Vec::new(),
            require_counted_affixes: true,
            slot_prefs: BTreeMap::new(),
        }
    }
}

/// 旧前端曾使用的错误槽位键 → 游戏 `EquipSlotId` 常量名。
pub fn canonical_equip_slot_id(name: &str) -> &str {
    match name {
        "Legs" => "Pants",
        "Amulet" => "Necklace",
        "Bracers" => "Gloves",
        "Cloak" => "Back",
        other => other,
    }
}

impl EquipUpgradeSettings {
    /// 把旧配置里的错误槽位键改成 `EquipSlotId` 常量名；新旧键并存时保留新键。
    pub fn migrate_legacy_slot_keys(&mut self) {
        let mut migrated = BTreeMap::new();
        for (key, pref) in std::mem::take(&mut self.slot_prefs) {
            let canonical = canonical_equip_slot_id(&key).to_owned();
            if key == canonical {
                migrated.insert(canonical, pref);
            } else {
                migrated.entry(canonical).or_insert(pref);
            }
        }
        self.slot_prefs = migrated;

        let mut seen = BTreeSet::new();
        let mut skip = Vec::new();
        for slot in std::mem::take(&mut self.skip_slots) {
            let canonical = canonical_equip_slot_id(&slot).to_owned();
            if seen.insert(canonical.clone()) {
                skip.push(canonical);
            }
        }
        self.skip_slots = skip;
    }
}

// `min_power_gain` 的校验已保证有限（非 NaN），手动 `Eq` 以便嵌入需要 `Eq` 的 `ManagedSettings`。
impl Eq for EquipUpgradeSettings {}

/// 游戏侧枚举常量表（供 `validate_with_catalog` 核对 `target_difficulty`、槽位名与职业名，不强改 `EnumKind`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameEnumTables {
    /// `WorldDifficulty` 常量 `(名称, 值)`。
    pub world_difficulty: Vec<(String, i64)>,
    /// `EquipSlotId` 常量 `(名称, 值)`。
    pub equip_slot_id: Vec<(String, i64)>,
    /// `HeroClass` 常量 `(名称, 值)`。
    pub hero_class: Vec<(String, i64)>,
}

/// M13 深度托管设置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeepSettings {
    /// 深度托管总开关（默认关闭，关闭时旧状态机行为 100% 不变）。
    pub enabled: bool,
    /// 基础刷图策略。
    pub strategy: FarmStrategy,
    /// 主地图 ID。
    pub primary_map_id: String,
    /// 副地图 ID（双图轮刷）。
    pub secondary_map_id: String,
    /// 跨难度推进的最高封顶难度常量名。
    pub target_difficulty: Option<String>,
    /// 每个难度刷满多少局后尝试升难度。
    pub runs_per_difficulty: u32,
    /// 优先玩法。
    pub priority: FarmPriority,
    /// 世界首领地图 ID（空为自动选第一个 `WorldBoss` 类型地图）。
    pub world_boss_map_id: String,
    /// 世界首领图目标难度常量名（进入世界首领图前切到该难度；空表示不切换）。
    pub world_boss_difficulty: Option<String>,
    /// 神话地图 ID（空为自动选第一个 `Mythic` 类型地图）。
    pub mythic_map_id: String,
    /// 神话入图起始层数。
    pub mythic_start_tier: u32,
    /// 神话自动跨层上限层数。
    pub mythic_max_tier: u32,
    /// 连续神话推进多少次后回城整理一次（0 表示不主动回城）。
    pub mythic_town_every_runs: u32,
    /// 死亡策略。
    pub death_policy: DeathPolicy,
    /// 单图最大原地复活/回退次数（超过则回城恢复）。
    pub max_deaths_per_map: u32,
    /// 单图超时分钟数（0 关闭超时回退）。
    pub map_timeout_minutes: u32,
    /// 波次停滞秒数（0 关闭停滞检测，非 0 时 `30..=3600`）。
    pub wave_stall_seconds: u32,
    /// 回城/传送超时秒数。
    pub return_town_timeout_seconds: u32,
    /// 稳定确认所需采样数（相邻间隔至少 500ms）。
    pub stabilize_samples: u32,
    /// 回城整理阶段是否地面拾取。
    pub pickup_ground: bool,
    /// 满包处理方式。
    pub full_bag: FullBag,
    /// 场中掉落物达到阈值时是否先原地拾取。
    pub pickup_in_field: bool,
    /// 场中拾取触发阈值。
    pub field_pickup_threshold: u32,
    /// 一次进图内最多场中拾取轮数。
    pub field_pickup_max_rounds: u32,
    /// 观星：结算时按本局新增高价值奖励判定，未命中则跳过本局（不计轮次）并重进/切图（默认关闭）。
    pub observe_stars: bool,
    /// 观星高价值类别键列表（`divine`/`black_mist`/`four_affix_legendary`/`rule_legendary`/`rune`/`gem`/`chest`/`legendary_rein`/`gold_bar`；空表示全部）。
    pub observe_categories: Vec<String>,
    /// 观星未命中处理：`reenter_same`（默认）或 `switch_map`。
    pub observe_miss_action: ObserveMissAction,
    /// 观星切图目标地图 ID（`switch_map` 且为空时使用 `secondary_map_id`）。
    pub observe_switch_map_id: String,
    /// 回城整理阶段是否马车收取。
    pub carriage_collect: bool,
    /// 背包宝箱达到该数量即回城开箱后继续同一地图（0 关闭；1–200；需同时开启 `auto_open_chests` 才会实际开箱）。
    pub return_on_full_chests: u32,
    /// 是否自动单步开箱（默认关）。
    pub auto_open_chests: bool,
    /// 每次回城最多开箱数。
    pub max_chests_per_trip: u32,
    /// 两次开箱最小间隔毫秒数。
    pub chest_interval_ms: u64,
    /// 开箱连续冷却失败上限（达到后结束本次开箱阶段）。
    pub max_chest_failures: u32,
    /// 自动换装设置。
    pub equip_upgrade: EquipUpgradeSettings,
    /// 品质分桶处置设置。
    pub disposition: DispositionSettings,
    /// 每次回城整理后都停止（true 时每刷完一局回城整理即停）。
    pub stop_after_return_town: bool,
    /// 自动重连（默认关闭）。
    pub auto_reconnect: bool,
    /// 重连角色模式（`"Local"` 或 `"Online"`，区分大小写）。
    pub reconnect_mode: Option<String>,
    /// 重连角色槽位序号（`0..16`）。
    pub reconnect_slot_index: Option<u32>,
    /// 最大重连尝试次数。
    pub max_reconnect_attempts: u32,
    /// 重连基础退避秒数。
    pub reconnect_base_delay_seconds: u32,
}

impl Default for DeepSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            strategy: FarmStrategy::SingleMap,
            primary_map_id: String::new(),
            secondary_map_id: String::new(),
            target_difficulty: None,
            runs_per_difficulty: 1,
            priority: FarmPriority::None,
            world_boss_map_id: String::new(),
            world_boss_difficulty: None,
            mythic_map_id: String::new(),
            mythic_start_tier: 1,
            mythic_max_tier: 1,
            mythic_town_every_runs: 5,
            death_policy: DeathPolicy::ReviveThenTown,
            max_deaths_per_map: 3,
            map_timeout_minutes: 15,
            wave_stall_seconds: 180,
            return_town_timeout_seconds: 30,
            stabilize_samples: 2,
            pickup_ground: true,
            full_bag: FullBag::Ignore,
            return_on_full_chests: 0,
            observe_stars: false,
            observe_categories: Vec::new(),
            observe_miss_action: ObserveMissAction::ReenterSame,
            observe_switch_map_id: String::new(),
            pickup_in_field: false,
            field_pickup_threshold: 10,
            field_pickup_max_rounds: 4,
            carriage_collect: true,
            auto_open_chests: false,
            max_chests_per_trip: 20,
            chest_interval_ms: 800,
            max_chest_failures: 5,
            equip_upgrade: EquipUpgradeSettings::default(),
            disposition: DispositionSettings::default(),
            stop_after_return_town: false,
            auto_reconnect: false,
            reconnect_mode: None,
            reconnect_slot_index: None,
            max_reconnect_attempts: 5,
            reconnect_base_delay_seconds: 5,
        }
    }
}

impl Eq for DeepSettings {}

impl DeepSettings {
    /// 纯数值、格式与组合关系校验（不需要枚举目录；`enabled == false` 时也做范围与已填值格式校验，
    /// 但不强制要求策略地图 ID 必填，保证默认安全值可直接通过校验）。
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        let mut check_map_opt = |name: &str, v: &str| {
            if !v.is_empty() && !valid_map_id(v) {
                errors.push(format!(
                    "deep.{name} 不是合法地图 ID（需 1–64 位字母/数字/下划线/连字符）"
                ));
            }
        };
        check_map_opt("primary_map_id", &self.primary_map_id);
        check_map_opt("secondary_map_id", &self.secondary_map_id);
        check_map_opt("world_boss_map_id", &self.world_boss_map_id);
        check_map_opt("mythic_map_id", &self.mythic_map_id);

        if self.enabled {
            match self.strategy {
                FarmStrategy::SingleMap | FarmStrategy::CrossDifficulty => {
                    if !valid_map_id(&self.primary_map_id) {
                        errors.push(
                            "deep.primary_map_id 在当前策略下不能为空且必须为合法地图 ID"
                                .to_owned(),
                        );
                    }
                }
                FarmStrategy::DualMap => {
                    if !valid_map_id(&self.primary_map_id) {
                        errors
                            .push("deep.primary_map_id 在双图策略下必须填写合法地图 ID".to_owned());
                    }
                    if !valid_map_id(&self.secondary_map_id) {
                        errors.push(
                            "deep.secondary_map_id 在双图策略下必须填写合法地图 ID".to_owned(),
                        );
                    }
                    if !self.primary_map_id.is_empty()
                        && !self.secondary_map_id.is_empty()
                        && self.primary_map_id == self.secondary_map_id
                    {
                        errors.push("双图轮刷的两张地图 ID 不能相同".to_owned());
                    }
                }
                FarmStrategy::PushMap => {}
            }
        }

        if let Some(td) = &self.target_difficulty
            && (!valid_name_token(td) || td.trim().is_empty())
        {
            errors.push("deep.target_difficulty 非空时必须是 1–64 字符的非空难度常量名".to_owned());
        }
        if !(1..=1000).contains(&self.runs_per_difficulty) {
            errors.push("deep.runs_per_difficulty 应为 1–1000".to_owned());
        }
        if !(1..=100).contains(&self.mythic_start_tier) {
            errors.push("deep.mythic_start_tier 应为 1–100".to_owned());
        }
        if !(1..=100).contains(&self.mythic_max_tier)
            || self.mythic_max_tier < self.mythic_start_tier
        {
            errors.push("deep.mythic_max_tier 应为 1–100 且不小于 mythic_start_tier".to_owned());
        }
        if self.mythic_town_every_runs > 1000 {
            errors.push("deep.mythic_town_every_runs 应为 0–1000".to_owned());
        }
        if let Some(wd) = &self.world_boss_difficulty
            && (!valid_name_token(wd) || wd.trim().is_empty())
        {
            errors.push(
                "deep.world_boss_difficulty 非空时必须是 1–64 字符的非空难度常量名".to_owned(),
            );
        }
        if self.return_on_full_chests > 200 {
            errors.push("deep.return_on_full_chests 应为 0–200（0 关闭）".to_owned());
        }
        if !self.observe_switch_map_id.is_empty() && !valid_map_id(&self.observe_switch_map_id) {
            errors.push(
                "deep.observe_switch_map_id 不是合法地图 ID（需 1–64 位字母/数字/下划线/连字符）"
                    .to_owned(),
            );
        }
        let mut seen_cats = BTreeSet::new();
        for cat in &self.observe_categories {
            if !crate::deep::observe::valid_observe_category(cat) {
                errors.push(format!(
                    "deep.observe_categories 含未知类别 {cat}（允许：divine/black_mist/four_affix_legendary/rule_legendary/rune/gem/chest/legendary_rein/gold_bar）"
                ));
            }
            if !seen_cats.insert(cat.as_str()) {
                errors.push(format!("deep.observe_categories 重复类别 {cat}"));
            }
        }
        if !(1..=20).contains(&self.max_deaths_per_map) {
            errors.push("deep.max_deaths_per_map 应为 1–20".to_owned());
        }
        if self.map_timeout_minutes > 720 {
            errors.push("deep.map_timeout_minutes 应为 0–720".to_owned());
        }
        if !(self.wave_stall_seconds == 0 || (30..=3600).contains(&self.wave_stall_seconds)) {
            errors.push("deep.wave_stall_seconds 应为 0（关闭）或 30–3600".to_owned());
        }
        if !(5..=300).contains(&self.return_town_timeout_seconds) {
            errors.push("deep.return_town_timeout_seconds 应为 5–300".to_owned());
        }
        if !(2..=5).contains(&self.stabilize_samples) {
            errors.push("deep.stabilize_samples 应为 2–5".to_owned());
        }
        if !(1..=500).contains(&self.field_pickup_threshold) {
            errors.push("deep.field_pickup_threshold 应为 1–500".to_owned());
        }
        if !(1..=16).contains(&self.field_pickup_max_rounds) {
            errors.push("deep.field_pickup_max_rounds 应为 1–16".to_owned());
        }
        if !(1..=200).contains(&self.max_chests_per_trip) {
            errors.push("deep.max_chests_per_trip 应为 1–200".to_owned());
        }
        if !(200..=5000).contains(&self.chest_interval_ms) {
            errors.push("deep.chest_interval_ms 应为 200–5000".to_owned());
        }
        if !(1..=50).contains(&self.max_chest_failures) {
            errors.push("deep.max_chest_failures 应为 1–50".to_owned());
        }
        if !(1..=20).contains(&self.max_reconnect_attempts) {
            errors.push("deep.max_reconnect_attempts 应为 1–20".to_owned());
        }
        if !(5..=120).contains(&self.reconnect_base_delay_seconds) {
            errors.push("deep.reconnect_base_delay_seconds 应为 5–120".to_owned());
        }

        // 自动换装子设置。
        let eq = &self.equip_upgrade;
        if !eq.min_power_gain.is_finite() || !(0.0..=100_000.0).contains(&eq.min_power_gain) {
            errors.push(
                "deep.equip_upgrade.min_power_gain 必须是 0–100000 的有限非负浮点数".to_owned(),
            );
        }
        let mut seen_slots = BTreeSet::new();
        for s in &eq.skip_slots {
            if !valid_name_token(s) {
                errors
                    .push("deep.equip_upgrade.skip_slots 元素应为 1–64 字符且不含 NUL".to_owned());
            }
            seen_slots.insert(s.as_str());
        }
        if seen_slots.len() != eq.skip_slots.len() {
            errors.push("deep.equip_upgrade.skip_slots 不能包含重复项".to_owned());
        }
        for s in &eq.legendary_classes {
            if !valid_name_token(s) {
                errors.push(
                    "deep.equip_upgrade.legendary_classes 元素应为 1–64 字符非空字符串".to_owned(),
                );
            }
        }
        for (slot_name, pref) in &eq.slot_prefs {
            if !valid_name_token(slot_name) {
                errors
                    .push("deep.equip_upgrade.slot_prefs 的键应为 1–64 字符部位常量名".to_owned());
            }
            if let Some(base) = &pref.legendary_base
                && !valid_name_token(base)
            {
                errors.push(format!(
                    "deep.equip_upgrade.slot_prefs.{slot_name}.legendary_base 应为 1–64 字符基础资源键"
                ));
            }
        }

        // 品质分桶：神圣桶只允许保留或存入。
        if !matches!(
            self.disposition.divine,
            DispositionAction::Keep | DispositionAction::Deposit
        ) {
            errors.push(
                "神圣（divine）品质桶只允许保留（keep）或入库（deposit），禁止出售或分解"
                    .to_owned(),
            );
        }

        // 自动重连：开启时强制校验模式与槽位；未开启但填了 mode 时也校验大小写合法性。
        if self.auto_reconnect {
            if !matches!(self.reconnect_mode.as_deref(), Some("Local" | "Online")) {
                errors.push(
                    "开启自动重连时 reconnect_mode 必须精确填写 Local 或 Online（区分大小写）"
                        .to_owned(),
                );
            }
            if self.reconnect_slot_index.is_none_or(|v| v >= 16) {
                errors
                    .push("开启自动重连时必须填写 reconnect_slot_index（0–15 的整数）".to_owned());
            }
        } else if let Some(mode) = &self.reconnect_mode
            && !matches!(mode.as_str(), "Local" | "Online")
        {
            errors.push("reconnect_mode 只能为 Local 或 Online（区分大小写）".to_owned());
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    /// 结合游戏枚举常量表与 `writes.allow_online` 做完整校验。
    pub fn validate_with_catalog(
        &self,
        enums: &GameEnumTables,
        allow_online: bool,
    ) -> Result<(), Vec<String>> {
        let mut errors: Vec<String> = match self.validate() {
            Ok(()) => Vec::new(),
            Err(errs) => errs,
        };
        if let Some(td) = &self.target_difficulty
            && !td.is_empty()
            && !enums.world_difficulty.is_empty()
            && !enums.world_difficulty.iter().any(|(n, _)| n == td)
        {
            errors.push("deep.target_difficulty 不在游戏 WorldDifficulty 常量表中".to_owned());
        }
        for slot_name in &self.equip_upgrade.skip_slots {
            if valid_name_token(slot_name)
                && !enums.equip_slot_id.is_empty()
                && !enums.equip_slot_id.iter().any(|(n, _)| n == slot_name)
            {
                errors.push(format!(
                    "deep.equip_upgrade.skip_slots 中的槽位名 {slot_name} 不在 EquipSlotId 常量表中"
                ));
            }
        }
        for slot_name in self.equip_upgrade.slot_prefs.keys() {
            if valid_name_token(slot_name)
                && !enums.equip_slot_id.is_empty()
                && !enums.equip_slot_id.iter().any(|(n, _)| n == slot_name)
            {
                errors.push(format!(
                    "deep.equip_upgrade.slot_prefs 中的槽位名 {slot_name} 不在 EquipSlotId 常量表中"
                ));
            }
        }
        if let Some(wd) = &self.world_boss_difficulty
            && !wd.is_empty()
            && !enums.world_difficulty.is_empty()
            && !enums.world_difficulty.iter().any(|(n, _)| n == wd)
        {
            errors.push("deep.world_boss_difficulty 不在游戏 WorldDifficulty 常量表中".to_owned());
        }
        for cls_name in &self.equip_upgrade.legendary_classes {
            if valid_name_token(cls_name) && !enums.hero_class.iter().any(|(n, _)| n == cls_name) {
                errors.push(format!("deep.equip_upgrade.legendary_classes 中的职业名 {cls_name} 不在 HeroClass 常量表中"));
            }
        }
        if self.auto_reconnect && self.reconnect_mode.as_deref() == Some("Online") && !allow_online
        {
            errors.push(
                "在线（Online）模式自动重连需要开启 writes.allow_online（允许对在线角色写入）"
                    .to_owned(),
            );
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    /// 从 JSON 解析并校验（范围与格式校验）。
    pub fn from_value(value: &serde_json::Value) -> Result<Self, Vec<String>> {
        let mut s: Self = serde_json::from_value(value.clone())
            .map_err(|e| vec![format!("deep 设置格式错误：{e}")])?;
        s.equip_upgrade.migrate_legacy_slot_keys();
        s.validate()?;
        Ok(s)
    }
}
