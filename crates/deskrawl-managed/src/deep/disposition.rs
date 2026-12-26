//! 未命中装备按品质分桶处置纯规划与白名单外暴露检查（`docs/m13-spec.md` 7.4.B）。

use deskrawl_core::{
    Container, ContainerKind, EnumKind, InstanceState, ItemCategory, Outcome, Slot, preview,
};

use crate::backend::Observation;
use crate::plan::{ItemRef, LockStep, Plan, StepOutcome, button_label, inventory_signature};
use crate::protection::{action_requires_protection, hard_protection_reason};
use crate::settings::BulkAction;

/// 分桶内部锁定/处理容量上限常量。
pub const DEEP_BUCKET_MAX_LOCKS: usize = 500;

/// M13 分桶自包含的保守硬保护判定：在既有 M10b 硬保护之上叠加数据不完整/黑雾未知/非有限数值保护。
/// 使分桶安全语义不依赖宿主其它未提交改动，任何读取不完整的物品一律作为 keeper 锁定而不出售/分解。
fn deep_hard_protection_reason(slot: &Slot, obs: &Observation) -> Option<&'static str> {
    if let Some(r) = hard_protection_reason(slot, &obs.catalog, obs.item_catalog.as_ref()) {
        return Some(r);
    }
    if !slot.issues.is_empty() {
        return Some("背包格存在读取问题，保守保护");
    }
    if slot.item.is_none() || matches!(slot.instance, InstanceState::Missing) {
        return Some("物品定义或装备实例缺失，保守保护");
    }
    if let Some(inst) = slot.instance.instance() {
        if inst.is_black_mist.is_none() {
            return Some("黑雾标记无法确认，保守保护");
        }
        if inst
            .affixes
            .iter()
            .any(|a| a.value.is_none_or(|v| !v.is_finite()))
        {
            return Some("词条数值无法确认");
        }
    }
    None
}

/// 判断一个背包格是否属于指定品质桶的目标（装备、实例品质等于桶品质且未命中保留规则 `NoMatch`）。
fn is_bucket_target(
    slot: &Slot,
    bucket_rarity_val: i64,
    obs: &Observation,
    outcome: Outcome,
) -> bool {
    if outcome != Outcome::NoMatch {
        return false;
    }
    let Some(def) = &slot.item else { return false };
    let Some(item_type_name) = obs
        .catalog
        .name_of(EnumKind::ItemType, i64::from(def.item_type))
    else {
        return false;
    };
    let catalog_category = def
        .asset
        .as_deref()
        .and_then(|a| obs.item_catalog.as_ref().and_then(|c| c.item_category(a)));
    let category =
        catalog_category.unwrap_or_else(|| ItemCategory::from_item_type_name(item_type_name));
    if category != ItemCategory::Equipment {
        return false;
    }
    let Some(inst) = slot.instance.instance() else {
        return false;
    };
    i64::from(inst.rarity) == bucket_rarity_val
}

/// 生成本桶的锁定与处置计划（`locks` 只含需要新加临时锁的非锁定 keeper，绝不截断 keeper；
/// `affected` 只含非 keeper 且当前未锁定的桶目标，超过 `capacity` 时才截断 `affected`）。
pub fn make_disposition_plan(
    obs: &Observation,
    action: BulkAction,
    bucket_rarity: &str,
    capacity: usize,
    now: &str,
    names: &dyn Fn(&str) -> Option<String>,
) -> Result<Plan, String> {
    if obs.rules.rules.iter().all(|r| !r.enabled) {
        // 分桶只处理 `NoMatch` 未命中装备；无启用规则时所有装备均为 NoMatch，但为防“无规则全清”风险直接拒绝。
        return Err(
            "没有启用的规则：按品质分桶仅在存在已启用保留规则时运行，防止无规则全量处置".to_owned(),
        );
    }
    let snapshot = obs
        .snapshot
        .as_ref()
        .map_err(|e| format!("无法读取背包：{e}"))?;
    let inv = crate::plan::inventory(obs)?;
    let bucket_val = obs
        .catalog
        .value_of(EnumKind::Rarity, bucket_rarity)
        .ok_or_else(|| format!("品质桶常量 {bucket_rarity} 不在枚举目录中"))?;
    let compiled = obs
        .rules
        .compile(&obs.catalog)
        .map_err(|errors| format!("规则无效：{} 处错误", errors.len()))?;
    let rules_enabled = obs.rules.rules.iter().filter(|r| r.enabled).count();
    let result = preview(snapshot, &compiled, &obs.catalog);
    let protect_enabled = action_requires_protection(action);

    let mut keep = 0u32;
    let mut already_locked = 0u32;
    let mut hard_protected_count = 0u32;
    let mut wanted: Vec<LockStep> = Vec::new();
    let mut affected: Vec<ItemRef> = Vec::new();

    for pv in result
        .slots
        .iter()
        .filter(|s| s.container == ContainerKind::Inventory)
    {
        let Some(slot) = inv.slots.iter().find(|s| s.index == pv.index) else {
            continue;
        };
        let protection_reason = if protect_enabled {
            deep_hard_protection_reason(slot, obs)
        } else {
            None
        };
        let hard_protected = protection_reason.is_some();
        if hard_protected {
            hard_protected_count += 1;
        }
        let is_bucket = is_bucket_target(slot, bucket_val, obs, pv.outcome);
        // keeper：Sell/Salvage 下的硬保护物品、所有非本桶物品、以及 Match/Unknown 一律视为保留。
        let keeper =
            hard_protected || !is_bucket || matches!(pv.outcome, Outcome::Match | Outcome::Unknown);
        let locked = crate::plan::slot_locked(slot);
        if keeper {
            keep += 1;
            if locked {
                already_locked += 1;
            } else {
                wanted.push(LockStep {
                    item: ItemRef::of(slot, obs, names),
                    rule_id: pv.rule_id.clone(),
                    unknown: pv.outcome == Outcome::Unknown,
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

    wanted.sort_by_key(|s| (!s.hard_protected, s.item.index));
    affected.sort_by_key(|a| a.index);

    if wanted.len() > capacity {
        return Err(format!(
            "需要临时锁定的非本桶保留物品超过 {capacity} 件，请先在游戏中手动锁定或清理背包后再开启按品质处置"
        ));
    }

    let deferred = affected.len().saturating_sub(capacity);
    affected.truncate(capacity);
    let limit = (deferred > 0)
        .then(|| format!("本桶预计处理物品超过 {capacity} 件上限，本次只处理前 {capacity} 件"));

    Ok(Plan {
        created_at: now.to_owned(),
        snapshot_at: snapshot.captured_at.clone(),
        action,
        rarity: (action == BulkAction::Salvage).then(|| bucket_rarity.to_owned()),
        button: button_label(obs.item_catalog.as_ref(), None, action, Some(bucket_rarity)),
        rules_enabled: u32::try_from(rules_enabled).unwrap_or(u32::MAX),
        inventory_items: u32::try_from(inv.slots.len()).unwrap_or(u32::MAX),
        keep,
        already_locked,
        hard_protected_count,
        locks: wanted,
        deferred: u32::try_from(deferred).unwrap_or(u32::MAX),
        limit,
        affected,
        write_refusal: obs.write_refusal.clone(),
        execution: None,
        plan_signature: inventory_signature(inv),
    })
}

/// 白名单外未锁定检查：凡不在 `affected` 中（下标匹配且 `same_as` 身份匹配）且未锁定的非空格子都列入结果。
/// 提交前必须为空（对 `Sell`/`Salvage`/`Deposit` 三个批量动作通用）。
pub fn unlocked_outside_affected(inventory: &Container, affected: &[ItemRef]) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    for slot in &inventory.slots {
        let has_instance = !matches!(slot.instance, InstanceState::None) || slot.item.is_some();
        if !has_instance {
            continue;
        }
        if slot.is_locked() {
            continue;
        }
        let in_white = affected
            .iter()
            .any(|a| a.index == slot.index && a.same_as(slot));
        if !in_white {
            out.push(slot.index);
        }
    }
    out.sort_unstable();
    out
}
