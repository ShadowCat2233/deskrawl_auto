//! 计划（`docs/managed-spike.md` 第 5.1 节第 3 步）：纯函数。
//!
//! 只看背包：`Match` 与 `Unknown` 视为保留（数据缺失时宁可保留），`NoMatch` 视为可处理。
//! 只为会被所选批量操作触及、且尚未锁定的保留物品生成锁定步骤。

use deskrawl_core::{
    Container, ContainerKind, ENGLISH, EnumKind, InstanceState, ItemCatalog, Outcome, Slot, preview,
};
use deskrawl_game::item_catalog::{
    RARITY_PLACEHOLDER, SALVAGE_ALL_KEY, SELL_ALL_KEY, STORE_ALL_KEY,
};
use deskrawl_game::uid_digest;
use serde::{Deserialize, Serialize};

use crate::backend::Observation;
use crate::protection::{action_requires_protection, hard_protection_reason};
use crate::settings::{BulkAction, ManagedSettings};

/// 城镇区域的枚举常量名。
pub const TOWN_AREA: &str = "Town";
/// “游玩中”游戏状态的枚举常量名。
pub const PLAYING_STATE: &str = "Playing";

/// 物品身份（不含 uid 原文）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemRef {
    /// 背包格子下标。
    pub index: u32,
    /// 资源名。
    pub asset: Option<String>,
    /// 显示名。
    pub name: Option<String>,
    /// uid 摘要。
    pub uid_digest: Option<String>,
    /// 装备实例品质常量名。
    pub rarity: Option<String>,
}

impl ItemRef {
    pub(crate) fn of(
        slot: &Slot,
        obs: &Observation,
        names: &dyn Fn(&str) -> Option<String>,
    ) -> Self {
        let asset = slot.item.as_ref().and_then(|d| d.asset.clone());
        Self {
            index: slot.index,
            name: asset.as_deref().and_then(names),
            asset,
            uid_digest: slot.uid.as_deref().map(uid_digest),
            rarity: slot.instance.instance().and_then(|i| {
                obs.catalog
                    .name_of(EnumKind::Rarity, i64::from(i.rarity))
                    .map(str::to_owned)
            }),
        }
    }

    /// 格子中是否仍是这件物品：有 uid 时比较摘要，否则比较资源名。
    pub fn same_as(&self, slot: &Slot) -> bool {
        let digest = slot.uid.as_deref().map(uid_digest);
        match (&self.uid_digest, digest) {
            (Some(a), Some(b)) => *a == b,
            (None, None) => self.asset == slot.item.as_ref().and_then(|d| d.asset.clone()),
            _ => false,
        }
    }
}

/// 锁定步骤的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepOutcome {
    /// 尚未执行。
    Pending,
    /// 已由托管锁定。
    Locked,
    /// 执行时已是锁定（未写入）。
    AlreadyLocked,
    /// 写入被拒绝。
    Refused,
    /// 写入失败。
    Failed,
    /// 读回不一致，已写回原值。
    RolledBack,
    /// 执行前发现物品已变化，未写入。
    Changed,
}

impl StepOutcome {
    /// 文档中的名称。
    pub fn name(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Locked => "locked",
            Self::AlreadyLocked => "already_locked",
            Self::Refused => "refused",
            Self::Failed => "failed",
            Self::RolledBack => "rolled_back",
            Self::Changed => "changed",
        }
    }
}

/// 一个锁定步骤。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockStep {
    /// 物品。
    pub item: ItemRef,
    /// 决定保留的规则（`Unknown` 时为第一条未知规则）。
    pub rule_id: Option<String>,
    /// 判定结果是否为 `Unknown`。
    pub unknown: bool,
    /// 是否由不可关闭的高阶物品硬保护强制保留（M10b）。
    #[serde(default)]
    pub hard_protected: bool,
    /// 硬保护原因（仅 `hard_protected == true` 时有值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protection_reason: Option<String>,
    /// 结果。
    pub outcome: StepOutcome,
    /// M7 写入回执 ID。
    pub receipt: Option<String>,
    /// 说明。
    pub detail: Option<String>,
}

/// 一轮的计划。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// 生成时间。
    pub created_at: String,
    /// 所用快照的时间。
    pub snapshot_at: String,
    /// 批量操作。
    pub action: BulkAction,
    /// 分解的品质。
    pub rarity: Option<String>,
    /// 游戏中的按钮文本。
    pub button: String,
    /// 启用的规则数。
    pub rules_enabled: u32,
    /// 背包中的物品数。
    pub inventory_items: u32,
    /// 会被批量操作触及、规则要保留的物品数。
    pub keep: u32,
    /// 其中已经锁定的件数。
    pub already_locked: u32,
    /// 硬保护生效的物品总数（出售/分解时强制保留，不可关闭；含已锁定与待锁定）。
    #[serde(default)]
    pub hard_protected_count: u32,
    /// 锁定步骤。
    pub locks: Vec<LockStep>,
    /// 因限额推迟、本计划未包含的锁定件数。
    pub deferred: u32,
    /// 限额说明。
    pub limit: Option<String>,
    /// 预计会被批量操作处理的物品（上限；出售的实际范围由游戏面板开关决定）。
    pub affected: Vec<ItemRef>,
    /// 锁定会被拒绝的原因（例如在线角色）。
    pub write_refusal: Option<String>,
    /// 批量动作如何执行：提交点时写入（自动执行，或保持人工步骤的原因）。
    #[serde(default)]
    pub execution: Option<String>,
    /// 生成计划时的背包内容摘要：用于锁定执行期间检测新入包或格子变化。
    #[serde(default)]
    pub plan_signature: String,
}

impl Plan {
    /// 一句中文摘要。
    pub fn summary(&self) -> String {
        let mut text = format!(
            "{}：保留 {} 件（已锁定 {}），本轮锁定 {} 件，预计处理至多 {} 件",
            self.action.label(),
            self.keep,
            self.already_locked,
            self.locks.len(),
            self.affected.len()
        );
        if self.hard_protected_count > 0 {
            text.push_str(&format!("（含硬保护 {} 件）", self.hard_protected_count));
        }
        if self.deferred > 0 {
            text.push_str(&format!("，推迟 {} 件", self.deferred));
        }
        if self.write_refusal.is_some() {
            text = format!("若允许，将锁定 {} 件；{text}", self.locks.len());
        }
        if let Some(execution) = &self.execution {
            text.push_str(&format!("；{execution}"));
        }
        text
    }
}

/// 处理背包的前置条件：游玩中、在城镇、未在保存、背包可读。失败时返回原因。
pub fn readiness(obs: &Observation) -> Result<&Container, String> {
    let save = obs
        .save
        .as_ref()
        .map_err(|e| format!("无法读取存档状态：{e}"))?;
    match obs.status.game_state.as_deref() {
        Some(PLAYING_STATE) => {}
        Some(other) => return Err(format!("游戏不在游玩状态（{other}）")),
        None => return Err("无法读取游戏状态".to_owned()),
    }
    if !save.playing {
        return Err("游戏不在游玩状态".to_owned());
    }
    match obs.status.area.as_deref() {
        Some(TOWN_AREA) => {}
        Some(other) => return Err(format!("不在城镇（当前区域 {other}）")),
        None => return Err("无法读取当前区域".to_owned()),
    }
    if save.saving {
        return Err("存档系统正在保存".to_owned());
    }
    inventory(obs)
}

/// 读取问题（与“不在城镇”等正常等待区分）：存档状态、游戏状态、区域或背包读不到。
pub fn read_problem(obs: &Observation) -> Option<String> {
    if let Err(e) = &obs.save {
        return Some(format!("无法读取存档状态：{e}"));
    }
    if obs.status.game_state.is_none() {
        return Some("无法读取游戏状态".to_owned());
    }
    if obs.status.area.is_none() {
        return Some("无法读取当前区域".to_owned());
    }
    inventory(obs).err()
}

/// 背包容器。
pub fn inventory(obs: &Observation) -> Result<&Container, String> {
    let snapshot = obs
        .snapshot
        .as_ref()
        .map_err(|e| format!("无法读取背包：{e}"))?;
    snapshot
        .containers
        .iter()
        .find(|c| c.kind == ContainerKind::Inventory && c.available)
        .ok_or_else(|| "背包不可读".to_owned())
}

/// 背包内容的摘要（格子、物品身份与数量；不含锁定状态），用于判断背包是否变化。
pub fn inventory_signature(inventory: &Container) -> String {
    let mut slots: Vec<&Slot> = inventory.slots.iter().collect();
    slots.sort_by_key(|s| s.index);
    // FNV-1a 64：只用于比较，不需要抗碰撞。
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for b in bytes {
            hash ^= u64::from(*b);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    for slot in slots {
        let asset = slot.item.as_ref().and_then(|d| d.asset.as_deref());
        feed(
            format!(
                "{}|{}|{}|{};",
                slot.index,
                slot.uid.as_deref().unwrap_or(""),
                asset.unwrap_or(""),
                slot.count
            )
            .as_bytes(),
        );
    }
    format!("{hash:016x}")
}

/// 格子是否锁定：有装备实例时取实例的锁定标志，否则取格子的锁定标志（与 M7 相同）。
pub fn slot_locked(slot: &Slot) -> bool {
    match &slot.instance {
        InstanceState::Present(i) => i.locked,
        _ => slot.slot_locked,
    }
}

/// 批量操作是否会触及该格子。分解只作用于所选品质的装备实例；出售与存入按全部计（上限）。
fn at_risk(slot: &Slot, rarity: Option<i64>, action: BulkAction) -> bool {
    match action {
        BulkAction::Salvage => match (&slot.instance, rarity) {
            (InstanceState::Present(i), Some(value)) => i64::from(i.rarity) == value,
            _ => false,
        },
        BulkAction::Sell | BulkAction::Deposit => true,
    }
}

fn salvage_rarity(obs: &Observation, settings: &ManagedSettings) -> Result<Option<i64>, String> {
    match (settings.action, settings.salvage_rarity.as_deref()) {
        (BulkAction::Salvage, Some(name)) => obs
            .catalog
            .value_of(EnumKind::Rarity, name)
            .map(Some)
            .ok_or_else(|| format!("枚举目录中没有品质 {name}")),
        (BulkAction::Salvage, None) => Err("尚未选择分解的品质".to_owned()),
        _ => Ok(None),
    }
}

/// 与背包无关的前置检查：设置有效、规则可编译且允许写入、至少一条启用的规则、分解品质存在。
pub fn static_checks(obs: &Observation, settings: &ManagedSettings) -> Result<(), String> {
    settings
        .validate()
        .map_err(|errors| format!("设置无效：{}", errors.join("；")))?;
    let compiled = obs
        .rules
        .compile(&obs.catalog)
        .map_err(|errors| format!("规则无效：{} 处错误", errors.len()))?;
    if !compiled.write_allowed() {
        return Err("规则集中有无效的已启用规则".to_owned());
    }
    if !obs.rules.rules.iter().any(|r| r.enabled) {
        return Err("没有启用的规则：托管模式不会在没有规则时处理物品".to_owned());
    }
    salvage_rarity(obs, settings).map(|_| ())
}

/// 生成计划。`capacity` 是本次最多锁定的件数（每轮限额与首次限额之后的余量）。
pub fn make_plan(
    obs: &Observation,
    settings: &ManagedSettings,
    capacity: usize,
    now: &str,
    names: &dyn Fn(&str) -> Option<String>,
    button: String,
) -> Result<Plan, String> {
    static_checks(obs, settings)?;
    let snapshot = obs
        .snapshot
        .as_ref()
        .map_err(|e| format!("无法读取背包：{e}"))?;
    let inventory = inventory(obs)?;
    let compiled = obs
        .rules
        .compile(&obs.catalog)
        .map_err(|errors| format!("规则无效：{} 处错误", errors.len()))?;
    let rules_enabled = obs.rules.rules.iter().filter(|r| r.enabled).count();
    let rarity = salvage_rarity(obs, settings)?;
    let result = preview(snapshot, &compiled, &obs.catalog);
    let protect_enabled = action_requires_protection(settings.action);
    let mut keep = 0u32;
    let mut already_locked = 0u32;
    let mut hard_protected_count = 0u32;
    let mut wanted = Vec::new();
    let mut affected = Vec::new();
    for preview in result
        .slots
        .iter()
        .filter(|s| s.container == ContainerKind::Inventory)
    {
        let Some(slot) = inventory.slots.iter().find(|s| s.index == preview.index) else {
            continue;
        };
        if !at_risk(slot, rarity, settings.action) {
            continue;
        }
        let protection_reason = if protect_enabled {
            hard_protection_reason(slot, &obs.catalog, obs.item_catalog.as_ref())
        } else {
            None
        };
        let hard_protected = protection_reason.is_some();
        let keeper = hard_protected || matches!(preview.outcome, Outcome::Match | Outcome::Unknown);
        let locked = slot_locked(slot);
        if hard_protected {
            hard_protected_count += 1;
        }
        if keeper {
            keep += 1;
            if locked {
                already_locked += 1;
            } else {
                wanted.push(LockStep {
                    item: ItemRef::of(slot, obs, names),
                    rule_id: preview.rule_id.clone(),
                    unknown: preview.outcome == Outcome::Unknown,
                    hard_protected,
                    protection_reason: protection_reason.map(str::to_owned),
                    outcome: StepOutcome::Pending,
                    receipt: None,
                    detail: None,
                });
            }
        } else if !locked {
            affected.push(ItemRef::of(slot, obs, names));
        }
    }
    // 硬保护物品优先锁定，确保在单轮上限截断时仍优先受到保护。
    wanted.sort_by_key(|step| (!step.hard_protected, step.item.index));
    let deferred = wanted.len().saturating_sub(capacity);
    wanted.truncate(capacity);
    let limit = (deferred > 0).then(|| {
        if obs.applied_before {
            format!("超过每轮锁定上限，{deferred} 件未包含在本次计划中")
        } else {
            "本数据目录第一次锁定只允许 1 件".to_owned()
        }
    });
    Ok(Plan {
        created_at: now.to_owned(),
        snapshot_at: snapshot.captured_at.clone(),
        action: settings.action,
        rarity: settings.salvage_rarity.clone().filter(|_| rarity.is_some()),
        button,
        rules_enabled: u32::try_from(rules_enabled).unwrap_or(u32::MAX),
        inventory_items: u32::try_from(inventory.slots.len()).unwrap_or(u32::MAX),
        keep,
        already_locked,
        hard_protected_count,
        locks: wanted,
        deferred: u32::try_from(deferred).unwrap_or(u32::MAX),
        limit,
        affected,
        write_refusal: obs.write_refusal.clone(),
        execution: None,
        plan_signature: inventory_signature(inventory),
    })
}

fn strip_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.trim().to_owned()
}

/// 批量按钮在游戏中的文本：取物品目录中的界面文本（所选语言 → 英语），去掉富文本标签；
/// 分解按钮的品质占位符替换为品质显示名。目录中没有时用中文说明。
pub fn button_label(
    catalog: Option<&ItemCatalog>,
    language: Option<&str>,
    action: BulkAction,
    rarity: Option<&str>,
) -> String {
    let language = language
        .or_else(|| catalog.and_then(ItemCatalog::default_language))
        .unwrap_or(ENGLISH);
    let rarity_label = rarity.map(|r| {
        catalog
            .and_then(|c| c.enum_label(EnumKind::Rarity, r, language))
            .map_or_else(|| r.to_owned(), strip_tags)
    });
    let key = match action {
        BulkAction::Salvage => SALVAGE_ALL_KEY,
        BulkAction::Sell => SELL_ALL_KEY,
        BulkAction::Deposit => STORE_ALL_KEY,
    };
    let text = catalog.and_then(|c| c.ui_text(key, language)).map(|t| {
        let t = match &rarity_label {
            Some(label) => t.replace(RARITY_PLACEHOLDER, label),
            None => t.replace(RARITY_PLACEHOLDER, ""),
        };
        strip_tags(&t)
    });
    match text.filter(|t| !t.is_empty()) {
        Some(text) => text,
        None => match (action, rarity_label) {
            (BulkAction::Salvage, Some(label)) => format!("全部分解（{label}）"),
            _ => action.label().to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::BTreeMap;

    use deskrawl_core::LocalizedText;

    use super::*;

    fn text(pairs: &[(&str, &str)]) -> LocalizedText {
        pairs
            .iter()
            .map(|(l, t)| ((*l).to_owned(), (*t).to_owned()))
            .collect::<BTreeMap<_, _>>()
    }

    #[test]
    fn button_labels_use_localized_ui_text() {
        let mut catalog = ItemCatalog {
            languages: vec![ENGLISH.to_owned(), "Chinese (Simplified)".to_owned()],
            ..ItemCatalog::default()
        };
        catalog.ui_texts.insert(
            SALVAGE_ALL_KEY.to_owned(),
            text(&[(ENGLISH, "Salvage all <b>{rarity}</b>")]),
        );
        catalog
            .ui_texts
            .insert(STORE_ALL_KEY.to_owned(), text(&[(ENGLISH, "Store All")]));
        catalog
            .enum_labels
            .entry(EnumKind::Rarity)
            .or_default()
            .insert(
                "TierPlain".to_owned(),
                text(&[(ENGLISH, "<color=#fff>Plain</color>")]),
            );
        assert_eq!(
            button_label(
                Some(&catalog),
                Some(ENGLISH),
                BulkAction::Salvage,
                Some("TierPlain")
            ),
            "Salvage all Plain"
        );
        assert_eq!(
            button_label(Some(&catalog), None, BulkAction::Deposit, None),
            "Store All"
        );
        assert_eq!(
            button_label(Some(&catalog), None, BulkAction::Sell, None),
            "全部出售"
        );
        assert_eq!(
            button_label(None, None, BulkAction::Salvage, Some("TierGrand")),
            "全部分解（TierGrand）"
        );
        assert_eq!(strip_tags(" <i>a</i> < b "), "a");
    }
}
