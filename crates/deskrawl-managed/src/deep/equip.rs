//! 自动换装纯规划（`docs/m13-spec.md` 7.4.A）：神圣/盲盒/锁定/职业/词条完整度过滤与防震荡去重。

use std::collections::BTreeMap;

use deskrawl_core::{Container, EnumCatalog, EnumKind, compare_affixes, score_affixes};
use deskrawl_game::uid_digest;

use super::settings::{EquipUpgradeSettings, SlotEquipMode};
use super::types::{EquipCandidate, EquippedSummary};

/// `EquipSlotType` 常量名 → 目标 `EquipSlotId` 常量名候选列表（显式名称映射，绝不按数值强转）。
fn slot_type_to_slot_ids(type_name: &str) -> &'static [&'static str] {
    match type_name {
        "Weapon" => &["Weapon"],
        "Helm" => &["Helm"],
        "Chest" => &["Chest"],
        "Pants" => &["Pants"],
        "Boots" => &["Boots"],
        "Belt" => &["Belt"],
        "Ring" => &["Ring1", "Ring2"],
        "Necklace" => &["Necklace"],
        "Shoulder" => &["Shoulder"],
        "Gloves" => &["Gloves"],
        "Back" => &["Back"],
        "Minion" => &["Minion"],
        _ => &[],
    }
}

/// 按提升门槛与防震荡规则规划单件换装队列，按 `(delta 降序, src_index 升序)` 排序。
pub fn plan_equip_upgrades(
    inventory: &Container,
    equipped: &EquippedSummary,
    settings: &EquipUpgradeSettings,
    catalog: &EnumCatalog,
    equip_slot_ids: &[(String, i64)],
    hero_classes: &[(String, i64)],
) -> Vec<EquipCandidate> {
    // 暗金职业白名单掩码并集（常量名 → HeroClass 掩码值按位或）。
    let legendary_mask_union: i64 = hero_classes
        .iter()
        .filter(|(name, _)| settings.legendary_classes.iter().any(|w| w == name))
        .fold(0i64, |acc, (_, v)| acc | *v);

    let mut slots_sorted: Vec<_> = inventory.slots.iter().collect();
    slots_sorted.sort_by_key(|s| s.index);

    // 1. 每个源格只保留其所有可穿目标槽中 delta 最大的一个候选（平局优先映射表中靠前者，如 Ring1 优先于 Ring2）。
    let mut per_source: Vec<EquipCandidate> = Vec::new();
    for slot in slots_sorted {
        if slot.is_locked() || !slot.issues.is_empty() {
            continue;
        }
        let Some(def) = &slot.item else { continue };
        if catalog.name_of(EnumKind::ItemType, i64::from(def.item_type)) != Some("Equipment") {
            continue;
        }
        let Some(inst) = slot.instance.instance() else {
            continue;
        };
        let inst_rarity = catalog.name_of(EnumKind::Rarity, i64::from(inst.rarity));
        let base_rarity = catalog.name_of(EnumKind::Rarity, i64::from(def.base_rarity));
        if inst_rarity == Some("Divine") || base_rarity == Some("Divine") {
            continue;
        }
        if inst_rarity == Some("Legendary")
            && !settings.legendary_classes.is_empty()
            && (i64::from(def.class_mask) & legendary_mask_union) == 0
        {
            continue;
        }
        if let Some(hc) = equipped.hero_class
            && (def.class_mask & hc) == 0
        {
            continue;
        }
        if settings.require_counted_affixes && score_affixes(&inst.affixes, catalog).uncounted > 0 {
            continue;
        }

        let Some(type_name) = catalog.name_of(EnumKind::EquipSlot, i64::from(def.equip_slot))
        else {
            continue;
        };
        let mut best_for_slot: Option<EquipCandidate> = None;
        for target_name in slot_type_to_slot_ids(type_name) {
            if settings.skip_slots.iter().any(|s| s == target_name) {
                continue;
            }
            if let Some(pref) = settings.slot_prefs.get(*target_name) {
                match pref.mode {
                    SlotEquipMode::Skip => continue,
                    SlotEquipMode::LegendaryOnly => {
                        let matches_pref = inst_rarity == Some("Legendary")
                            && pref
                                .legendary_base
                                .as_deref()
                                .is_none_or(|base| def.asset.as_deref() == Some(base));
                        if !matches_pref && !pref.allow_transition {
                            continue;
                        }
                    }
                    SlotEquipMode::Unrestricted => {}
                }
            }
            let Some((_, sid_val)) = equip_slot_ids.iter().find(|(n, _)| n == target_name) else {
                continue;
            };
            let Ok(sid_u32) = u32::try_from(*sid_val) else {
                continue;
            };
            let Ok(sid_i32) = i32::try_from(*sid_val) else {
                continue;
            };
            let current_slot = equipped.slots.iter().find(|s| s.slot_value == sid_i32);
            let current_affixes: &[deskrawl_core::Affix] =
                current_slot.map(|s| s.affixes.as_slice()).unwrap_or(&[]);
            if settings.require_counted_affixes
                && score_affixes(current_affixes, catalog).uncounted > 0
            {
                continue;
            }
            let cmp = compare_affixes(current_affixes, &inst.affixes, catalog);
            // 明确防震荡规则：delta >= min_power_gain 且 delta > 0。
            if !cmp.delta.is_finite() || cmp.delta < settings.min_power_gain || cmp.delta <= 0.0 {
                continue;
            }
            if best_for_slot.as_ref().is_some_and(|b| b.delta >= cmp.delta) {
                continue;
            }
            best_for_slot = Some(EquipCandidate {
                src_index: slot.index,
                equip_slot_id: sid_u32,
                equip_slot_name: (*target_name).to_owned(),
                delta: cmp.delta,
                uid_digest: slot.uid.as_deref().map(uid_digest),
                expected_uid: slot.uid.clone(),
                old_uid_digest: current_slot.and_then(|s| s.uid.as_deref()).map(uid_digest),
            });
        }
        if let Some(b) = best_for_slot {
            per_source.push(b);
        }
    }

    // 2. 同一目标 equip_slot_id 只保留 delta 最大的一件（平局保留 src_index 较小者）。
    let mut by_target: BTreeMap<u32, EquipCandidate> = BTreeMap::new();
    for cand in per_source {
        match by_target.get(&cand.equip_slot_id) {
            None => {
                by_target.insert(cand.equip_slot_id, cand);
            }
            Some(cur) => {
                if cand.delta > cur.delta
                    || (cand.delta == cur.delta && cand.src_index < cur.src_index)
                {
                    by_target.insert(cand.equip_slot_id, cand);
                }
            }
        }
    }

    let mut out: Vec<EquipCandidate> = by_target.into_values().collect();
    out.sort_by(|a, b| {
        b.delta
            .partial_cmp(&a.delta)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.src_index.cmp(&b.src_index))
    });
    out
}

/// 在最新背包快照中按 `uid_digest` 重新定位候选当前所在源格（找不到返回 `None`）。
pub fn relocate_candidate_index(inventory: &Container, uid_digest_hex: &str) -> Option<u32> {
    inventory.slots.iter().find_map(|s| {
        let d = s.uid.as_deref().map(uid_digest)?;
        if d == uid_digest_hex && s.item.is_some() {
            Some(s.index)
        } else {
            None
        }
    })
}
