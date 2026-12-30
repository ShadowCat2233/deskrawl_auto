//! settings 文档（`docs/app-spec.md` 第 3.3 节，schema 1）。

use std::collections::BTreeMap;
use std::ops::RangeInclusive;

use deskrawl_adapt::PackageSource;
use deskrawl_core::market::FeeRates;
use deskrawl_core::transfer::SlotCategory;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hotkey::Hotkey;

/// settings 文档的当前 schema。
pub const SETTINGS_SCHEMA: u32 = 1;
/// 监控刷新间隔的允许范围（秒）。
pub const MONITOR_INTERVAL_SECS: RangeInclusive<u32> = 2..=60;
/// 默认监控刷新间隔（秒）。
pub const DEFAULT_MONITOR_INTERVAL_SECS: u32 = 5;
/// 窗口默认宽度。
pub const DEFAULT_WINDOW_WIDTH: u32 = 1280;
/// 窗口默认高度。
pub const DEFAULT_WINDOW_HEIGHT: u32 = 800;
/// 窗口最小宽度。
pub const MIN_WINDOW_WIDTH: u32 = 960;
/// 窗口最小高度。
pub const MIN_WINDOW_HEIGHT: u32 = 600;
/// 保存的窗口尺寸上限，超出视为无效值。
pub const MAX_WINDOW_EDGE: u32 = 16_384;
/// 远程与本地来源条目的最大数量。
pub const MAX_SOURCES: usize = 32;
/// 语言列名的最大字符数。
pub const MAX_LANGUAGE_CHARS: usize = 64;

/// 可以单独重置的区块。
pub const SECTIONS: [&str; 13] = [
    "language", "monitor", "network", "adapt", "window", "writes", "update", "hotkeys", "market",
    "storage", "m14", "m16", "all",
];
/// 仓库分区目标页号上限（与 `deskrawl-game` 的 `MAX_PAGES = 8` 一致）。
pub const MAX_STORAGE_PAGE: u32 = 8;
/// Steam 货币代码的允许范围。
pub const MARKET_CURRENCY: RangeInclusive<u32> = 1..=255;
/// 默认货币：23（人民币）。
pub const DEFAULT_MARKET_CURRENCY: u32 = 23;

/// settings 文档。缺失字段取默认值，未知字段拒绝。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// 文档 schema。
    pub schema: u32,
    /// 显示语言（物品目录的语言列名）；`null` 使用目录默认语言。
    pub language: Option<String>,
    /// 定时刷新快照。
    pub monitor: MonitorSettings,
    /// 网络开关。
    pub network: NetworkSettings,
    /// 适配包来源。
    pub adapt: AdaptSettings,
    /// 窗口位置与大小。
    pub window: WindowSettings,
    /// 写操作（`docs/write-spec.md` 1.2）。
    pub writes: WritesSettings,
    /// 更新检查（`docs/m9-spec.md` 1.1）。
    pub update: UpdateSettings,
    /// 全局热键（`docs/m9-spec.md` 第 2 节）。
    pub hotkeys: HotkeySettings,
    /// Steam 社区市场（`docs/steam-spec.md` 第 4–5 节）。
    pub market: MarketSettings,
    /// 仓库分区（`docs/m11b-spec.md` 第 5.2 节）：物品类别 → 仓库页号。
    pub storage: StorageSettings,
    /// M14 合成、成长预设、神秘商人规划与拍卖上传/出售配置（全部写开关默认关闭）。
    pub m14: M14Settings,
    /// M16 宝石 10 合 1 制作与技能预设配置（`#[serde(default)]`，全部开关默认关闭）。
    #[serde(default)]
    pub m16: M16Settings,
}

/// M16 宝石制作与技能预设设置（全部开关默认关闭）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct M16Settings {
    /// 宝石 10 合 1 制作写功能开关（默认 `false`）。
    pub gem_recipe_enabled: bool,
    /// 神秘商人自动购买写功能开关（默认 `false`）。
    pub merchant_buy_enabled: bool,
    /// 手动技能预设切换写功能开关（默认 `false`）。
    pub skill_preset_enabled: bool,
    /// 后台按解锁等级自动切换开关（默认 `false`；仅在 `confirm_auto` 同时为 true 时生效）。
    pub skill_auto_preset_enabled: bool,
    /// 自动后台切换二次确认开关（默认 `false`）。
    pub confirm_auto: bool,
    /// 技能预设列表（最多 32 个，`name` 唯一）。
    pub skill_presets: Vec<deskrawl_core::m16_plan::SkillPreset>,
    /// 最近一次确认 M16 风险文案的时间。
    pub risk_confirmed_at: Option<String>,
}

impl M16Settings {
    /// 校验配置合法性与值域。
    pub fn validate(&self) -> Result<(), String> {
        if self.skill_auto_preset_enabled && !self.skill_preset_enabled {
            return Err(
                "开启 skill_auto_preset_enabled 必须先开启 skill_preset_enabled".to_owned(),
            );
        }
        if self.skill_presets.len() > 32 {
            return Err("m16.skill_presets 最多 32 个预设".to_owned());
        }
        let mut names = std::collections::BTreeSet::new();
        for (i, p) in self.skill_presets.iter().enumerate() {
            if p.name.trim().is_empty()
                || p.name.chars().count() > 64
                || p.name.chars().any(char::is_control)
            {
                return Err(format!(
                    "m16.skill_presets[{i}].name 须为 1–64 个非控制字符"
                ));
            }
            if !names.insert(p.name.clone()) {
                return Err(format!(
                    "m16.skill_presets[{i}].name 预设名称重复：{}",
                    p.name
                ));
            }
            if !(1..=200).contains(&p.min_player_level) {
                return Err(format!(
                    "m16.skill_presets[{i}].min_player_level 必须在 1–200 之间"
                ));
            }
            let mut seen = std::collections::BTreeSet::new();
            for s in &p.slots {
                if s.is_empty() {
                    continue;
                }
                if s.chars().count() > 128 || s.chars().any(char::is_control) {
                    return Err(format!(
                        "m16.skill_presets[{i}].slots 技能 key 非法（长度需 ≤128 且无控制字符）"
                    ));
                }
                if !seen.insert(s.as_str()) {
                    return Err(format!(
                        "m16.skill_presets[{i}] 同一技能不能出现在两个非空槽位：{s}"
                    ));
                }
            }
        }
        Ok(())
    }
}

/// 神秘商人只读规划参数（M14a 恒为 `plan_only`，不执行原生购买）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MerchantStrategySettings {
    /// 商人规划开关（默认 `false`）。
    pub merchant_enabled: bool,
    /// 回城触发比例 0..=100（默认 85）。
    pub return_town_ratio_pct: u32,
    /// 碎片保留线比例 0..=100（默认 0）。
    pub reserve_ratio_pct: u32,
    /// 部位 → 件数映射（缺省视为全 0）。
    pub slot_counts: BTreeMap<String, u32>,
}

impl Default for MerchantStrategySettings {
    fn default() -> Self {
        Self {
            merchant_enabled: false,
            return_town_ratio_pct: 85,
            reserve_ratio_pct: 0,
            slot_counts: BTreeMap::new(),
        }
    }
}

/// M14 配置区块（`docs/m14a-spec.md` 第 3.1 节、`docs/m14b-spec.md` 第 1 节）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct M14Settings {
    /// 宝石合成独立开关。
    pub gem_cube_enabled: bool,
    /// 符文合成独立开关。
    pub rune_cube_enabled: bool,
    /// 装备合成独立开关。
    pub equip_cube_enabled: bool,
    /// 命中已启用规则的物品是否参与合成（默认 `false`：命中规则的物品排除，防误消耗）。
    pub cube_rule_matched_participate: bool,
    /// 允许消耗锁定物品（默认 `false`；为 `true` 时合成前先逐格解锁选中锁定物品，强制保留与硬保护仍生效）。
    pub cube_consume_locked: bool,
    /// 跳过合成的符文基础资源键列表（仅符文合成生效，默认空）。
    pub cube_skip_rune_bases: Vec<String>,
    /// 允许的最高产出品质常量名（如 `Legendary`；`None` 不限制；超出上限的配方不参与规划）。
    pub cube_max_output_rarity: Option<String>,
    /// 天赋预设开关。
    pub talent_preset_enabled: bool,
    /// 天赋最多投入点数（1..=70）。
    pub talent_max_points: u32,
    /// 四职业独立的天赋目标 key 列表（同一 key 重复出现次数作为目标点数）。
    pub talent_plan: BTreeMap<String, Vec<String>>,
    /// 生活技能预设开关。
    pub life_skill_enabled: bool,
    /// 生活技能学习保留金币预算。
    pub life_skill_reserve_gold: u64,
    /// 生活技能优先目标 key 列表。
    pub life_skill_plan: Vec<String>,
    /// 优先目标完成后是否点满其余非 demo 节点。
    pub life_skill_fill_rest: bool,
    /// 神秘商人只读规划参数。
    pub merchant_strategy: MerchantStrategySettings,
    /// 游戏拍卖行上传开关。
    pub auction_upload_enabled: bool,
    /// 联动 Steam 自动出售开关（依赖 `auction_upload_enabled`）。
    pub steam_auto_sell_enabled: bool,
    /// 七类允许类别（默认空数组）。
    pub auction_allowed_categories: Vec<deskrawl_core::auction::AuctionCategory>,
    /// 强制保留名单（基础物品资源键/商品标识）。
    pub auction_force_keep: Vec<String>,
    /// Steam 定价方式：`lowest_listing` 或 `highest_buy_order`。
    pub steam_pricing_mode: String,
    /// 最近一次确认 M14 风险文案的时间。
    pub risk_confirmed_at: Option<String>,
}

impl Default for M14Settings {
    fn default() -> Self {
        Self {
            gem_cube_enabled: false,
            rune_cube_enabled: false,
            equip_cube_enabled: false,
            cube_rule_matched_participate: false,
            cube_consume_locked: false,
            cube_skip_rune_bases: Vec::new(),
            cube_max_output_rarity: None,
            talent_preset_enabled: false,
            talent_max_points: 70,
            talent_plan: BTreeMap::new(),
            life_skill_enabled: false,
            life_skill_reserve_gold: 0,
            life_skill_plan: Vec::new(),
            life_skill_fill_rest: false,
            merchant_strategy: MerchantStrategySettings::default(),
            auction_upload_enabled: false,
            steam_auto_sell_enabled: false,
            auction_allowed_categories: Vec::new(),
            auction_force_keep: Vec::new(),
            steam_pricing_mode: "lowest_listing".to_owned(),
            risk_confirmed_at: None,
        }
    }
}

impl M14Settings {
    /// 任一 M14a 写开关是否开启。
    pub fn any_write_enabled(&self) -> bool {
        self.gem_cube_enabled
            || self.rune_cube_enabled
            || self.equip_cube_enabled
            || self.talent_preset_enabled
            || self.life_skill_enabled
    }

    /// 静态范围与联动校验（写开关 false→true 的 `confirm_risk` 门禁由宿主更新接口按旧值核对）。
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=70).contains(&self.talent_max_points) {
            return Err("m14.talent_max_points 必须在 1–70 之间".to_owned());
        }
        if self.merchant_strategy.return_town_ratio_pct > 100
            || self.merchant_strategy.reserve_ratio_pct > 100
        {
            return Err("m14.merchant_strategy 的比例必须在 0–100 之间".to_owned());
        }
        if self.steam_pricing_mode != "lowest_listing"
            && self.steam_pricing_mode != "highest_buy_order"
        {
            return Err(
                "m14.steam_pricing_mode 只能为 lowest_listing 或 highest_buy_order".to_owned(),
            );
        }
        if self.steam_auto_sell_enabled && !self.auction_upload_enabled {
            return Err("开启 Steam 自动出售（steam_auto_sell_enabled）必须先开启游戏拍卖上传（auction_upload_enabled）".to_owned());
        }
        if self.talent_plan.len() > 16 || self.talent_plan.values().any(|list| list.len() > 256) {
            return Err("m14.talent_plan 职业或节点数量超出上限".to_owned());
        }
        if self.life_skill_plan.len() > 256
            || self.auction_force_keep.len() > 512
            || self.cube_skip_rune_bases.len() > 512
        {
            return Err("m14 列表长度超出上限".to_owned());
        }
        if let Some(r) = &self.cube_max_output_rarity
            && (r.is_empty() || r.chars().count() > 64 || r.chars().any(char::is_control))
        {
            return Err("m14.cube_max_output_rarity 非空时须为 1–64 个非控制字符".to_owned());
        }
        for key in self
            .talent_plan
            .values()
            .flatten()
            .map(String::as_str)
            .chain(self.life_skill_plan.iter().map(String::as_str))
            .chain(self.auction_force_keep.iter().map(String::as_str))
            .chain(self.cube_skip_rune_bases.iter().map(String::as_str))
        {
            if key.is_empty() || key.chars().count() > 128 || key.chars().any(char::is_control) {
                return Err("m14 列表中的标识必须为 1–128 个非控制字符".to_owned());
            }
        }
        Ok(())
    }
}

/// 仓库分区设置（保存在 settings 文档 `storage` 字段，schema 随 settings 为 1）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StorageSettings {
    /// 各类别的目标仓库页（0 起）。默认全部归入第 0 页（恒解锁）。
    pub zones: BTreeMap<SlotCategory, u32>,
    /// 后台自动整理开关（默认关闭）：定时把宝石/符文与（背包空格 ≤ 阈值时的）装备存入对应分区页。
    pub auto_organize: bool,
    /// 自动整理检查间隔（秒，2–60，默认 2）。
    pub auto_organize_interval_secs: u32,
    /// 背包剩余空格 ≤ 该值时把装备存入仓库（0 关闭，0–80）。
    pub equip_free_threshold: u32,
    /// 自动整理的装备范围：`all` / `locked`（仅锁定）/ `unlocked`（仅未锁定）。
    pub equip_scope: String,
}

/// 自动整理默认检查间隔（秒）。
pub const DEFAULT_AUTO_ORGANIZE_INTERVAL_SECS: u32 = 2;

impl Default for StorageSettings {
    fn default() -> Self {
        let zones = SlotCategory::ALL.into_iter().map(|cat| (cat, 0)).collect();
        Self {
            zones,
            auto_organize: false,
            auto_organize_interval_secs: DEFAULT_AUTO_ORGANIZE_INTERVAL_SECS,
            equip_free_threshold: 0,
            equip_scope: "all".to_owned(),
        }
    }
}

impl StorageSettings {
    /// 静态校验：页号在 0–7 范围内。页是否存在及是否解锁在读写接口按实时 `StorageState` 检查。
    pub fn validate(&self) -> Result<(), String> {
        for (category, page) in &self.zones {
            if *page >= MAX_STORAGE_PAGE {
                return Err(format!(
                    "storage.zones.{} 的页号 {} 超出 0–{}",
                    category.as_str(),
                    page,
                    MAX_STORAGE_PAGE - 1
                ));
            }
        }
        if !(2..=60).contains(&self.auto_organize_interval_secs) {
            return Err("storage.auto_organize_interval_secs 应为 2–60".to_owned());
        }
        if self.equip_free_threshold > 80 {
            return Err("storage.equip_free_threshold 应为 0–80（0 关闭）".to_owned());
        }
        if !matches!(self.equip_scope.as_str(), "all" | "locked" | "unlocked") {
            return Err("storage.equip_scope 只能为 all、locked 或 unlocked".to_owned());
        }
        Ok(())
    }
}

/// Steam 社区市场设置。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MarketSettings {
    /// 行情查询使用的 Steam 货币代码，默认 23（人民币）。
    pub currency: u32,
    /// Steam 手续费率，默认 0.05。
    pub steam_fee: f64,
    /// 游戏（发行商）手续费率，默认 0.10。
    pub publisher_fee: f64,
}

impl Default for MarketSettings {
    fn default() -> Self {
        Self {
            currency: DEFAULT_MARKET_CURRENCY,
            steam_fee: 0.05,
            publisher_fee: 0.10,
        }
    }
}

impl MarketSettings {
    /// 费率（百万分之一精度）；超出 0–0.5 或不是有限数时报错。
    pub fn rates(&self) -> Result<FeeRates, String> {
        FeeRates::from_fractions(self.steam_fee, self.publisher_fee)
    }

    /// 校验货币与费率。
    pub fn validate(&self) -> Result<(), String> {
        if !MARKET_CURRENCY.contains(&self.currency) {
            return Err(format!(
                "market.currency 必须在 {}–{} 之间",
                MARKET_CURRENCY.start(),
                MARKET_CURRENCY.end()
            ));
        }
        self.rates().map(drop).map_err(|e| format!("market：{e}"))
    }
}

/// 更新检查设置。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpdateSettings {
    /// GitHub 仓库 `owner/name`；为空时不检查更新，也不发请求。
    pub repository: String,
    /// 是否自动检查：启动 30 秒后一次，之后每 24 小时一次。
    pub auto_check: bool,
}

/// 全局热键设置。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HotkeySettings {
    /// 显示或隐藏窗口的老板键，格式如 `Ctrl+Alt+D`；`null` 不注册。
    pub toggle_window: Option<String>,
}

/// 写操作设置。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WritesSettings {
    /// 是否允许对在线角色写入。在线存档由服务器保存，本地备份无法回滚；默认 `false`。
    pub allow_online: bool,
}

/// 监控设置。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MonitorSettings {
    /// 是否开启定时刷新。
    pub enabled: bool,
    /// 刷新间隔（秒）。
    pub interval_secs: u32,
    /// 持续监控：新获得的装备命中已启用规则时自动锁定（默认关闭）。
    pub auto_lock_new: bool,
}

/// 网络设置。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NetworkSettings {
    /// 为 `false` 时与命令行 `--offline` 等效。
    pub enabled: bool,
}

/// 适配设置。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AdaptSettings {
    /// 适配包来源，格式同 `gap-spec.md` 第 7 节；默认为空，因此默认不发出网络请求。
    pub sources: Vec<String>,
    /// 自动适配检查（默认关闭）：启动 30 秒后与每 5 分钟对首个来源尝试校验并加载最新包。
    pub auto_check: bool,
}

/// 窗口设置。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WindowSettings {
    /// 左上角横坐标（物理像素）；`null` 由系统决定。
    pub x: Option<i32>,
    /// 左上角纵坐标（物理像素）；`null` 由系统决定。
    pub y: Option<i32>,
    /// 宽度（逻辑像素）。
    pub width: u32,
    /// 高度（逻辑像素）。
    pub height: u32,
    /// 是否最大化。
    pub maximized: bool,
    /// 关闭窗口时只隐藏到托盘。
    pub close_to_tray: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            schema: SETTINGS_SCHEMA,
            language: None,
            monitor: MonitorSettings::default(),
            network: NetworkSettings::default(),
            adapt: AdaptSettings::default(),
            window: WindowSettings::default(),
            writes: WritesSettings::default(),
            update: UpdateSettings::default(),
            hotkeys: HotkeySettings::default(),
            market: MarketSettings::default(),
            storage: StorageSettings::default(),
            m14: M14Settings::default(),
            m16: M16Settings::default(),
        }
    }
}

impl Default for MonitorSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_secs: DEFAULT_MONITOR_INTERVAL_SECS,
            auto_lock_new: false,
        }
    }
}

impl Default for NetworkSettings {
    fn default() -> Self {
        Self { enabled: true }
    }
}

impl Default for WindowSettings {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            width: DEFAULT_WINDOW_WIDTH,
            height: DEFAULT_WINDOW_HEIGHT,
            maximized: false,
            close_to_tray: true,
        }
    }
}

impl Settings {
    /// 从 JSON 值解析并整份校验。
    pub fn from_value(value: &Value) -> Result<Self, String> {
        if !value.is_object() {
            return Err("settings 应为 JSON 对象".to_owned());
        }
        let mut settings: Self =
            Self::deserialize(value).map_err(|e| format!("字段不符合要求：{e}"))?;
        settings.validate()?;
        settings.normalize();
        Ok(settings)
    }

    /// 把已通过校验的热键改写为规范写法（如 `ctrl+alt+d` → `Ctrl+Alt+D`）。
    pub fn normalize(&mut self) {
        if let Some(text) = &self.hotkeys.toggle_window
            && let Ok(hotkey) = Hotkey::parse(text)
        {
            self.hotkeys.toggle_window = Some(hotkey.to_string());
        }
    }

    /// 已配置的老板键；未配置或无效时为 `None`。
    pub fn toggle_hotkey(&self) -> Option<Hotkey> {
        self.hotkeys
            .toggle_window
            .as_deref()
            .and_then(|text| Hotkey::parse(text).ok())
    }

    /// 整份校验。
    pub fn validate(&self) -> Result<(), String> {
        if self.schema != SETTINGS_SCHEMA {
            return Err(format!("schema 必须为 {SETTINGS_SCHEMA}"));
        }
        if let Some(language) = &self.language {
            let chars = language.chars().count();
            if chars == 0 || chars > MAX_LANGUAGE_CHARS || language.chars().any(char::is_control) {
                return Err(format!(
                    "language 必须为 1–{MAX_LANGUAGE_CHARS} 个字符且不含控制字符，或为 null"
                ));
            }
        }
        check_interval(self.monitor.interval_secs)?;
        if self.adapt.sources.len() > MAX_SOURCES {
            return Err(format!("adapt.sources 最多 {MAX_SOURCES} 项"));
        }
        for (index, source) in self.adapt.sources.iter().enumerate() {
            PackageSource::parse(source).map_err(|e| format!("adapt.sources[{index}]：{e}"))?;
        }
        let window = &self.window;
        if !(MIN_WINDOW_WIDTH..=MAX_WINDOW_EDGE).contains(&window.width)
            || !(MIN_WINDOW_HEIGHT..=MAX_WINDOW_EDGE).contains(&window.height)
        {
            return Err(format!(
                "window 尺寸必须在 {MIN_WINDOW_WIDTH}×{MIN_WINDOW_HEIGHT} 到 \
                 {MAX_WINDOW_EDGE}×{MAX_WINDOW_EDGE} 之间"
            ));
        }
        if !self.update.repository.is_empty() {
            deskrawl_updater::parse_repository(&self.update.repository)
                .map_err(|e| format!("update.repository：{e}"))?;
        }
        if let Some(text) = &self.hotkeys.toggle_window {
            Hotkey::parse(text).map_err(|e| format!("hotkeys.toggle_window：{e}"))?;
        }
        self.market.validate()?;
        self.storage.validate()?;
        self.m14.validate()?;
        self.m16.validate()
    }

    /// 把一个区块恢复为默认值；`all` 恢复整份文档。
    pub fn reset_section(&mut self, section: &str) -> Result<(), String> {
        let defaults = Self::default();
        match section {
            "language" => self.language = defaults.language,
            "monitor" => self.monitor = defaults.monitor,
            "network" => self.network = defaults.network,
            "adapt" => self.adapt = defaults.adapt,
            "window" => self.window = defaults.window,
            "writes" => self.writes = defaults.writes,
            "update" => self.update = defaults.update,
            "hotkeys" => self.hotkeys = defaults.hotkeys,
            "market" => self.market = defaults.market,
            "storage" => self.storage = defaults.storage,
            "m14" => self.m14 = defaults.m14,
            "m16" => self.m16 = defaults.m16,
            "all" => *self = defaults,
            other => {
                return Err(format!("未知区块 {other:?}，可选：{}", SECTIONS.join("、")));
            }
        }
        Ok(())
    }
}

/// 校验监控间隔。
pub fn check_interval(secs: u32) -> Result<(), String> {
    if MONITOR_INTERVAL_SECS.contains(&secs) {
        Ok(())
    } else {
        Err(format!(
            "interval_secs 必须在 {}–{} 秒之间",
            MONITOR_INTERVAL_SECS.start(),
            MONITOR_INTERVAL_SECS.end()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_match_spec() {
        let value = serde_json::to_value(Settings::default()).unwrap();
        assert_eq!(
            value,
            json!({
                "schema": 1,
                "language": null,
                "monitor": {"enabled": false, "interval_secs": 5, "auto_lock_new": false},
                "network": {"enabled": true},
                "adapt": {"sources": [], "auto_check": false},
                "window": {"x": null, "y": null, "width": 1280, "height": 800, "maximized": false, "close_to_tray": true},
                "writes": {"allow_online": false},
                "update": {"repository": "", "auto_check": false},
                "hotkeys": {"toggle_window": null},
                "market": {"currency": 23, "steam_fee": 0.05, "publisher_fee": 0.1},
                "storage": {
                    "zones": {"material": 0, "consumable": 0, "equipment": 0, "rune": 0, "gem": 0, "commodity": 0},
                    "auto_organize": false, "auto_organize_interval_secs": 2,
                    "equip_free_threshold": 0, "equip_scope": "all",
                },
                "m14": {
                    "gem_cube_enabled": false, "rune_cube_enabled": false, "equip_cube_enabled": false,
                    "cube_rule_matched_participate": false, "cube_consume_locked": false,
                    "cube_skip_rune_bases": [], "cube_max_output_rarity": null,
                    "talent_preset_enabled": false, "talent_max_points": 70, "talent_plan": {},
                    "life_skill_enabled": false, "life_skill_reserve_gold": 0, "life_skill_plan": [], "life_skill_fill_rest": false,
                    "merchant_strategy": {"merchant_enabled": false, "return_town_ratio_pct": 85, "reserve_ratio_pct": 0, "slot_counts": {}},
                    "auction_upload_enabled": false, "steam_auto_sell_enabled": false,
                    "auction_allowed_categories": [], "auction_force_keep": [],
                    "steam_pricing_mode": "lowest_listing", "risk_confirmed_at": null
                },
                "m16": {
                    "gem_recipe_enabled": false,
                    "merchant_buy_enabled": false,
                    "skill_preset_enabled": false,
                    "skill_auto_preset_enabled": false,
                    "confirm_auto": false,
                    "skill_presets": [],
                    "risk_confirmed_at": null,
                }
            })
        );
    }

    #[test]
    fn market_settings_are_validated() {
        let parsed = Settings::from_value(&json!({
            "market": {"currency": 1, "steam_fee": 0.0, "publisher_fee": 0.15}
        }))
        .unwrap();
        assert_eq!(parsed.market.currency, 1);
        assert_eq!(parsed.market.rates().unwrap().publisher_ppm(), 150_000);
        for bad in [
            json!({"market": {"currency": 0}}),
            json!({"market": {"currency": 256}}),
            json!({"market": {"steam_fee": -0.01}}),
            json!({"market": {"publisher_fee": 0.6}}),
            json!({"market": {"steam_fee": "0.05"}}),
            json!({"market": {"fee": 1}}),
        ] {
            assert!(Settings::from_value(&bad).is_err(), "{bad}");
        }
        let mut settings = parsed;
        settings.reset_section("market").unwrap();
        assert_eq!(settings.market, MarketSettings::default());
    }

    #[test]
    fn update_and_hotkey_settings_are_validated() {
        let parsed = Settings::from_value(&json!({
            "update": {"repository": "owner/name", "auto_check": true},
            "hotkeys": {"toggle_window": "ctrl+alt+d"},
            "window": {"close_to_tray": true}
        }))
        .unwrap();
        assert_eq!(parsed.update.repository, "owner/name");
        assert_eq!(parsed.hotkeys.toggle_window.as_deref(), Some("Ctrl+Alt+D"));
        assert_eq!(parsed.toggle_hotkey().unwrap().to_string(), "Ctrl+Alt+D");
        assert!(parsed.window.close_to_tray);
        for bad in [
            json!({"update": {"repository": "no-slash"}}),
            json!({"update": {"repository": "a/b/c"}}),
            json!({"update": {"channel": "beta"}}),
            json!({"hotkeys": {"toggle_window": "D"}}),
            json!({"hotkeys": {"toggle_window": "Ctrl+Nope"}}),
            json!({"hotkeys": {"toggle_window": ""}}),
        ] {
            assert!(Settings::from_value(&bad).is_err(), "{bad}");
        }
        let mut settings = parsed;
        settings.reset_section("hotkeys").unwrap();
        assert_eq!(settings.hotkeys.toggle_window, None);
        settings.reset_section("update").unwrap();
        assert_eq!(settings.update, UpdateSettings::default());
    }

    #[test]
    fn missing_fields_default_and_unknown_fields_fail() {
        let parsed =
            Settings::from_value(&json!({"schema": 1, "monitor": {"enabled": true}})).unwrap();
        assert!(parsed.monitor.enabled);
        assert_eq!(parsed.monitor.interval_secs, 5);
        assert!(parsed.window.close_to_tray);
        assert!(Settings::from_value(&json!({"schema": 1, "extra": 1})).is_err());
        assert!(Settings::from_value(&json!({"monitor": {"speed": 1}})).is_err());
        assert!(Settings::from_value(&json!([])).is_err());
    }

    #[test]
    fn validation_rejects_bad_values() {
        for bad in [
            json!({"schema": 2}),
            json!({"monitor": {"interval_secs": 1}}),
            json!({"monitor": {"interval_secs": 61}}),
            json!({"language": ""}),
            json!({"adapt": {"sources": ["http://example.invalid/a.zip"]}}),
            json!({"window": {"width": 100}}),
        ] {
            assert!(Settings::from_value(&bad).is_err(), "{bad}");
        }
        assert!(Settings::from_value(&json!({"adapt": {"sources": ["dir:C:\\packs\\a"]}})).is_ok());
    }

    #[test]
    fn storage_zones_are_validated_and_reset() {
        let parsed =
            Settings::from_value(&json!({"storage": {"zones": {"gem": 4, "rune": 7}}})).unwrap();
        assert_eq!(parsed.storage.zones.get(&SlotCategory::Gem), Some(&4));
        assert_eq!(parsed.storage.zones.get(&SlotCategory::Material), None);
        for bad in [
            json!({"storage": {"zones": {"gem": 8}}}),
            json!({"storage": {"zones": {"gem": "0"}}}),
            json!({"storage": {"zones": {"unknown_cat": 0}}}),
            json!({"storage": {"extra": 1}}),
        ] {
            assert!(Settings::from_value(&bad).is_err(), "{bad}");
        }
        let mut settings = parsed;
        settings.reset_section("storage").unwrap();
        assert_eq!(settings.storage, StorageSettings::default());
    }

    #[test]
    fn sections_reset_independently() {
        let mut settings = Settings::default();
        settings.monitor.enabled = true;
        settings.network.enabled = false;
        settings.writes.allow_online = true;
        settings.reset_section("monitor").unwrap();
        assert!(!settings.monitor.enabled);
        assert!(!settings.network.enabled);
        settings.reset_section("writes").unwrap();
        assert!(!settings.writes.allow_online);
        settings.reset_section("all").unwrap();
        assert_eq!(settings, Settings::default());
        assert!(settings.reset_section("bogus").is_err());
    }
}
