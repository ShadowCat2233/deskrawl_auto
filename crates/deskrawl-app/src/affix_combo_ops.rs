//! 词条组合文档操作纯函数（`docs/affix-combo-spec.md` 第 4 节）：不读写磁盘。

use std::collections::{BTreeSet, HashSet};

use deskrawl_core::{
    AffixCombo, AffixComboDoc, AffixComboGroup, ComboStatus, EnumCatalog, EnumKind, GroupKey,
    MAX_ID_LEN, Snapshot,
};
use serde_json::{Map, Value, json};

use crate::error::AppError;
use crate::rules_ops::ImportMode;

/// 解析分组引用对象 `{equip_slot, asset?}`，拒绝未知字段。
pub fn parse_group_key(value: &Value, field: &str) -> Result<GroupKey, AppError> {
    let map = value.as_object().ok_or_else(|| {
        AppError::InvalidRequest(format!("{field} 应为对象 {{equip_slot, asset}}"))
    })?;
    for key in map.keys() {
        if key != "equip_slot" && key != "asset" {
            return Err(AppError::InvalidRequest(format!(
                "{field}.{key} 为未知字段"
            )));
        }
    }
    let equip_slot = map
        .get("equip_slot")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| AppError::InvalidRequest(format!("{field}.equip_slot 应为字符串")))?;
    if equip_slot.trim().is_empty()
        || equip_slot.chars().count() > 128
        || equip_slot.chars().any(char::is_control)
    {
        return Err(AppError::InvalidRequest(format!(
            "{field}.equip_slot 不能为空、长度不能超过 128 且不能含控制字符"
        )));
    }
    let asset = match map.get("asset") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if !s.trim().is_empty() && s.chars().count() <= 128 => {
            Some(s.clone())
        }
        _ => {
            return Err(AppError::InvalidRequest(format!(
                "{field}.asset 应为非空字符串（≤128 字符）或 null"
            )));
        }
    };
    Ok(GroupKey::new(equip_slot, asset))
}

/// 解析可选分组列表（`None`/`null`/空数组均视为空列表）。
pub fn parse_group_keys(value: Option<&Value>, field: &str) -> Result<Vec<GroupKey>, AppError> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let arr = value
        .as_array()
        .ok_or_else(|| AppError::InvalidRequest(format!("{field} 应为数组")))?;
    let mut out = Vec::with_capacity(arr.len());
    let mut seen = BTreeSet::new();
    for (i, item) in arr.iter().enumerate() {
        let key = parse_group_key(item, &format!("{field}[{i}]"))?;
        if seen.insert(key.clone()) {
            out.push(key);
        }
    }
    Ok(out)
}

/// 解析可选字符串 id 列表；`None`/`null` 返回 `None`；元素不得重复。
pub fn parse_optional_ids(
    value: Option<&Value>,
    field: &str,
) -> Result<Option<Vec<String>>, AppError> {
    let Some(value) = value else { return Ok(None) };
    if value.is_null() {
        return Ok(None);
    }
    let arr = value
        .as_array()
        .ok_or_else(|| AppError::InvalidRequest(format!("{field} 应为字符串数组")))?;
    let mut out = Vec::with_capacity(arr.len());
    let mut seen = HashSet::new();
    for item in arr {
        let s = item
            .as_str()
            .ok_or_else(|| AppError::InvalidRequest(format!("{field} 元素应为字符串")))?;
        if !seen.insert(s.to_owned()) {
            return Err(AppError::InvalidRequest(format!("{field} 中 {s} 重复")));
        }
        out.push(s.to_owned());
    }
    Ok(Some(out))
}

fn prefix_errors(
    errors: Vec<deskrawl_core::RuleError>,
    prefix: &str,
) -> Vec<deskrawl_core::RuleError> {
    errors
        .into_iter()
        .map(|mut e| {
            e.path = if e.path == "$" || e.path.is_empty() {
                prefix.to_owned()
            } else {
                format!("{prefix}.{}", e.path)
            };
            e
        })
        .collect()
}

fn remap_errors(
    errors: Vec<deskrawl_core::RuleError>,
    old_prefix: &str,
    new_prefix: &str,
) -> Vec<deskrawl_core::RuleError> {
    errors
        .into_iter()
        .map(|mut e| {
            if e.path == old_prefix {
                e.path = new_prefix.to_owned();
            } else if let Some(rest) = e.path.strip_prefix(old_prefix)
                && (rest.starts_with('.') || rest.starts_with('['))
            {
                e.path = format!("{new_prefix}{rest}");
            }
            e
        })
        .collect()
}

fn to_value<T: serde::Serialize>(value: &T) -> Result<Value, AppError> {
    serde_json::to_value(value).map_err(|e| AppError::Internal(format!("词条组合序列化失败：{e}")))
}

fn validate_doc(doc: &AffixComboDoc) -> Result<AffixComboDoc, AppError> {
    AffixComboDoc::from_value(&to_value(doc)?).map_err(AppError::RuleInvalid)
}

fn unique_generated_id(taken: &BTreeSet<String>) -> String {
    (1..=u32::MAX)
        .map(|n| format!("combo-{n}"))
        .find(|id| !taken.contains(id))
        .unwrap_or_else(|| "combo-fallback".to_owned())
}

fn copy_id(base: &str, taken: &BTreeSet<String>) -> String {
    for suffix_num in 1..=10_000u32 {
        let tail = if suffix_num == 1 {
            "-copy".to_owned()
        } else {
            format!("-copy{suffix_num}")
        };
        let keep = MAX_ID_LEN.saturating_sub(tail.len()).min(base.len());
        let candidate = format!("{}{tail}", &base[..base.floor_char_boundary(keep)]);
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
    unique_generated_id(taken)
}

fn import_renamed_id(base: &str, taken: &BTreeSet<String>) -> String {
    for n in 2..=10_000u32 {
        let tail = format!("-{n}");
        let keep = MAX_ID_LEN.saturating_sub(tail.len());
        let candidate = format!("{}{tail}", &base[..base.floor_char_boundary(keep)]);
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
    unique_generated_id(taken)
}

fn all_taken_ids(doc: &AffixComboDoc) -> BTreeSet<String> {
    doc.groups
        .iter()
        .flat_map(|g| g.combos.iter().map(|c| c.id.clone()))
        .collect()
}

fn require_catalog_compile(
    doc: &AffixComboDoc,
    combo_id: &str,
    catalog: Option<&EnumCatalog>,
) -> Result<(), AppError> {
    let Some(catalog) = catalog else {
        return Ok(());
    };
    for entry in doc.compile(catalog) {
        if entry.id == combo_id
            && let ComboStatus::Invalid(errs) = entry.status
        {
            return Err(AppError::RuleInvalid(errs));
        }
    }
    Ok(())
}

/// 保存（新增或原位替换）一个组合，返回 `(新文档, id, 是否新建)`。
pub fn save_combo(
    doc: &AffixComboDoc,
    group_key: &GroupKey,
    combo_value: &Value,
    catalog: Option<&EnumCatalog>,
) -> Result<(AffixComboDoc, String, bool), AppError> {
    if !combo_value.is_object() {
        return Err(AppError::InvalidRequest("combo 应为对象".to_owned()));
    }
    let mut obj = combo_value
        .as_object()
        .cloned()
        .ok_or_else(|| AppError::InvalidRequest("combo 应为对象".to_owned()))?;

    let requested_id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let (id, created) = if requested_id.is_empty() {
        (unique_generated_id(&all_taken_ids(doc)), true)
    } else if let Some((gi, _)) = doc.find_combo(requested_id) {
        if doc.groups[gi].key() != *group_key {
            return Err(AppError::InvalidRequest(
                "组合 id 已存在于其他装备分组，请改名保存或使用复制功能".to_owned(),
            ));
        }
        (requested_id.to_owned(), false)
    } else {
        // 新指定 id 时允许直接指定（格式由下方 from_value 统一校验）。
        (requested_id.to_owned(), true)
    };
    obj.insert("id".to_owned(), Value::String(id.clone()));

    // 先单独用临时文档解析并校验该组合的字段。
    let temp = json!({
        "schema": 1,
        "groups": [{
            "equip_slot": group_key.equip_slot,
            "asset": group_key.asset,
            "combos": [Value::Object(obj)]
        }]
    });
    let parsed_single = AffixComboDoc::from_value(&temp).map_err(|errs| {
        let remapped = remap_errors(errs, "groups[0].combos[0]", "combo");
        let final_errs: Vec<_> = remapped
            .into_iter()
            .map(|mut e| {
                if e.path.starts_with("groups[0]") {
                    e.path = e.path.replacen("groups[0]", "group", 1);
                }
                e
            })
            .collect();
        AppError::RuleInvalid(final_errs)
    })?;
    let combo: AffixCombo = parsed_single.groups[0].combos[0].clone();

    let mut next = doc.clone();
    if let Some(existing_idx) = next.find_group(group_key) {
        let group = &mut next.groups[existing_idx];
        if let Some(pos) = group.combos.iter().position(|c| c.id == id) {
            group.combos[pos] = combo;
        } else {
            group.combos.push(combo);
        }
    } else {
        next.groups.push(AffixComboGroup {
            equip_slot: group_key.equip_slot.clone(),
            asset: group_key.asset.clone(),
            combos: vec![combo],
        });
    }
    let next = validate_doc(&next)?;
    require_catalog_compile(&next, &id, catalog)?;
    Ok((next, id, created))
}

/// 批量删除组合与分组，返回 `(新文档, 删除的组合条数)`。
pub fn delete_combos(
    doc: &AffixComboDoc,
    ids: Option<&[String]>,
    groups: &[GroupKey],
) -> Result<(AffixComboDoc, usize), AppError> {
    let empty_ids: &[String] = &[];
    let ids = ids.unwrap_or(empty_ids);
    if ids.is_empty() && groups.is_empty() {
        return Err(AppError::InvalidRequest(
            "ids 与 groups 至少提供一个".to_owned(),
        ));
    }
    let missing_ids: Vec<&str> = ids
        .iter()
        .filter(|id| doc.find_combo(id).is_none())
        .map(String::as_str)
        .collect();
    if !missing_ids.is_empty() {
        return Err(AppError::NotFound(format!(
            "词条组合不存在：{}",
            missing_ids.join("、")
        )));
    }
    for key in groups {
        if doc.find_group(key).is_none() {
            return Err(AppError::NotFound(format!(
                "装备分组不存在：{}（asset={:?}）",
                key.equip_slot, key.asset
            )));
        }
    }
    let id_set: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let group_set: HashSet<&GroupKey> = groups.iter().collect();
    let mut next = doc.clone();
    let before = next.total_combos();
    for g in &mut next.groups {
        if group_set.contains(&g.key()) {
            g.combos.clear();
        } else {
            g.combos.retain(|c| !id_set.contains(c.id.as_str()));
        }
    }
    next.groups.retain(|g| !g.combos.is_empty());
    let deleted = before.saturating_sub(next.total_combos());
    Ok((next, deleted))
}

/// 复制结果。
#[derive(Debug)]
pub struct CopyOutcome {
    /// 新文档。
    pub doc: AffixComboDoc,
    /// 生成的副本组合数。
    pub copied: usize,
    /// 新建的分组数。
    pub created_groups: usize,
}

/// 复制组合到同部位装备分组（追加或替换）。
pub fn copy_combos(
    doc: &AffixComboDoc,
    source_ids: &[String],
    source_group: Option<&GroupKey>,
    targets: &[GroupKey],
    mode: ImportMode,
    enums: Option<&EnumCatalog>,
    snapshot: Option<&Snapshot>,
) -> Result<CopyOutcome, AppError> {
    // 1. 收集源（按文档顺序，不引用 next 内部内存，后续修改 next 不影响源副本）。
    let source_pairs: Vec<(GroupKey, AffixCombo)> = if !source_ids.is_empty() {
        let wanted: HashSet<&str> = source_ids.iter().map(String::as_str).collect();
        let mut pairs = Vec::new();
        for g in &doc.groups {
            for c in &g.combos {
                if wanted.contains(c.id.as_str()) {
                    pairs.push((g.key(), c.clone()));
                }
            }
        }
        if pairs.len() != wanted.len() {
            return Err(AppError::NotFound("部分源组合 id 不存在".to_owned()));
        }
        pairs
    } else if let Some(sg) = source_group {
        let idx = doc
            .find_group(sg)
            .ok_or_else(|| AppError::NotFound("源装备分组不存在".to_owned()))?;
        let g = &doc.groups[idx];
        if g.combos.is_empty() {
            return Err(AppError::InvalidRequest(
                "源分组内没有可复制组合".to_owned(),
            ));
        }
        g.combos.iter().map(|c| (g.key(), c.clone())).collect()
    } else {
        return Err(AppError::InvalidRequest(
            "source_ids 与 source_group 至少提供一个".to_owned(),
        ));
    };
    if source_pairs.is_empty() {
        return Err(AppError::InvalidRequest("源组合集合为空".to_owned()));
    }

    // 2. 目标列表（显式或快照隐式同部位）。
    let target_list: Vec<GroupKey> = if !targets.is_empty() {
        targets.to_vec()
    } else {
        let snap = snapshot.ok_or_else(|| {
            AppError::InvalidRequest(
                "隐式同部位复制需要当前游戏快照，请显式指定 targets".to_owned(),
            )
        })?;
        let enums = enums.ok_or_else(|| {
            AppError::InvalidRequest(
                "未连接枚举目录，无法隐式匹配部位，请显式指定 targets".to_owned(),
            )
        })?;
        let mut source_slots: Vec<(String, i64)> = Vec::new();
        let mut source_assets: HashSet<(String, String)> = HashSet::new();
        for (gkey, _) in &source_pairs {
            if !source_slots.iter().any(|(n, _)| n == &gkey.equip_slot) {
                let v = enums
                    .value_of(EnumKind::EquipSlot, &gkey.equip_slot)
                    .ok_or_else(|| {
                        AppError::InvalidRequest(format!(
                            "装备部位 {} 不在枚举目录中，请显式指定 targets",
                            gkey.equip_slot
                        ))
                    })?;
                source_slots.push((gkey.equip_slot.clone(), v));
            }
            if let Some(a) = &gkey.asset {
                source_assets.insert((gkey.equip_slot.clone(), a.clone()));
            }
        }
        let mut found: BTreeSet<(String, String)> = BTreeSet::new();
        for container in &snap.containers {
            for slot in &container.slots {
                let Some(def) = &slot.item else { continue };
                let Some(asset) = &def.asset else { continue };
                if asset.trim().is_empty() {
                    continue;
                }
                for (slot_name, slot_val) in &source_slots {
                    if i64::from(def.equip_slot) == *slot_val
                        && !source_assets.contains(&(slot_name.clone(), asset.clone()))
                    {
                        found.insert((slot_name.clone(), asset.clone()));
                    }
                }
            }
        }
        found
            .into_iter()
            .map(|(slot_name, asset)| GroupKey::new(slot_name, Some(asset)))
            .collect()
    };

    if target_list.is_empty() {
        return Err(AppError::InvalidRequest(
            "没有可复制的同部位目标装备分组".to_owned(),
        ));
    }
    let distinct_target_slots: HashSet<&str> =
        target_list.iter().map(|t| t.equip_slot.as_str()).collect();
    let mut checked_src_slots = HashSet::new();
    for (gkey, _) in &source_pairs {
        if checked_src_slots.insert(gkey.equip_slot.as_str())
            && !distinct_target_slots.contains(gkey.equip_slot.as_str())
        {
            return Err(AppError::InvalidRequest(format!(
                "目标列表中没有与源部位 {} 相同的装备分组",
                gkey.equip_slot
            )));
        }
    }

    // 3. 执行复制（Replace 先统一清空目标分组，再分配 id，避免同组自复制丢源）。
    let mut next = doc.clone();
    let mut target_group_indices: Vec<usize> = Vec::with_capacity(target_list.len());
    let mut created_groups = 0usize;
    for t in &target_list {
        let gi = match next.find_group(t) {
            Some(idx) => idx,
            None => {
                next.groups.push(AffixComboGroup {
                    equip_slot: t.equip_slot.clone(),
                    asset: t.asset.clone(),
                    combos: Vec::new(),
                });
                created_groups += 1;
                next.groups.len() - 1
            }
        };
        target_group_indices.push(gi);
    }
    if mode == ImportMode::Replace {
        for &gi in &target_group_indices {
            next.groups[gi].combos.clear();
        }
    }

    let mut taken = all_taken_ids(&next);
    let mut copied = 0usize;
    for (ti, t) in target_list.iter().enumerate() {
        let gi = target_group_indices[ti];
        let applicable: Vec<&AffixCombo> = source_pairs
            .iter()
            .filter(|(gkey, _)| gkey.equip_slot == t.equip_slot)
            .map(|(_, c)| c)
            .collect();
        for src in applicable {
            let mut clone = src.clone();
            let new_id = if mode == ImportMode::Append {
                copy_id(&src.id, &taken)
            } else if taken.contains(&src.id) {
                import_renamed_id(&src.id, &taken)
            } else {
                src.id.clone()
            };
            clone.id = new_id.clone();
            taken.insert(new_id);
            next.groups[gi].combos.push(clone);
            copied += 1;
        }
    }

    let next = validate_doc(&next)?;
    Ok(CopyOutcome {
        doc: next,
        copied,
        created_groups,
    })
}

/// 导入结果。
#[derive(Debug)]
pub struct ImportedCombos {
    /// 新文档。
    pub doc: AffixComboDoc,
    /// 导入的组合条数。
    pub imported: usize,
    /// 因冲突改名的 `(原 id, 新 id)`。
    pub renamed: Vec<(String, String)>,
}

/// 导入整份词条组合文档。
pub fn import_combos(
    doc: &AffixComboDoc,
    document: &Value,
    mode: ImportMode,
) -> Result<ImportedCombos, AppError> {
    let incoming = AffixComboDoc::from_value(document)
        .map_err(|errs| AppError::RuleInvalid(prefix_errors(errs, "document")))?;
    let imported = incoming.total_combos();
    if mode == ImportMode::Replace {
        return Ok(ImportedCombos {
            doc: incoming,
            imported,
            renamed: Vec::new(),
        });
    }

    let mut next = doc.clone();
    let mut taken = all_taken_ids(&next);
    let mut renamed = Vec::new();
    for inc_g in incoming.groups {
        let gi = match next.find_group(&inc_g.key()) {
            Some(idx) => idx,
            None => {
                next.groups.push(AffixComboGroup {
                    equip_slot: inc_g.equip_slot.clone(),
                    asset: inc_g.asset.clone(),
                    combos: Vec::new(),
                });
                next.groups.len() - 1
            }
        };
        for mut combo in inc_g.combos {
            if taken.contains(&combo.id) {
                let new_id = import_renamed_id(&combo.id, &taken);
                renamed.push((combo.id.clone(), new_id.clone()));
                combo.id = new_id;
            }
            taken.insert(combo.id.clone());
            next.groups[gi].combos.push(combo);
        }
    }
    let next = validate_doc(&next)?;
    Ok(ImportedCombos {
        doc: next,
        imported,
        renamed,
    })
}

/// 预演选择：未传 ids 时返回所有启用组合 `(group, combo)`；传 ids 时按给定 id 选（不存在返回 404）。
pub fn select_for_preview(
    doc: &AffixComboDoc,
    ids: Option<&[String]>,
) -> Result<Vec<(AffixComboGroup, AffixCombo)>, AppError> {
    let mut out = Vec::new();
    match ids {
        None => {
            for g in &doc.groups {
                for c in &g.combos {
                    if c.enabled {
                        out.push((g.clone(), c.clone()));
                    }
                }
            }
        }
        Some(wanted) => {
            let mut seen = HashSet::new();
            for id in wanted {
                if !seen.insert(id.as_str()) {
                    return Err(AppError::InvalidRequest(format!("ids 中 {id} 重复")));
                }
                let (gi, ci) = doc
                    .find_combo(id)
                    .ok_or_else(|| AppError::NotFound(format!("词条组合不存在：{id}")))?;
                out.push((doc.groups[gi].clone(), doc.groups[gi].combos[ci].clone()));
            }
        }
    }
    Ok(out)
}

/// 草稿预演：解析 `{group, combo}` 为单个 `(AffixComboGroup, AffixCombo)`（`id` 缺省补 `draft-combo`）。
pub fn parse_draft(
    group_value: &Value,
    combo_value: &Value,
    catalog: &EnumCatalog,
) -> Result<
    (
        AffixComboGroup,
        AffixCombo,
        Box<deskrawl_core::CompiledCombo>,
    ),
    AppError,
> {
    let group_key = parse_group_key(group_value, "draft.group")?;
    let mut obj: Map<String, Value> = combo_value
        .as_object()
        .cloned()
        .ok_or_else(|| AppError::InvalidRequest("draft.combo 应为对象".to_owned()))?;
    let raw_id = obj
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let id = if raw_id.is_empty() {
        "draft-combo".to_owned()
    } else {
        raw_id
    };
    obj.insert("id".to_owned(), Value::String(id));
    let temp = json!({
        "schema": 1,
        "groups": [{
            "equip_slot": group_key.equip_slot,
            "asset": group_key.asset,
            "combos": [Value::Object(obj)]
        }]
    });
    let parsed = AffixComboDoc::from_value(&temp).map_err(|errs| {
        AppError::RuleInvalid(remap_errors(errs, "groups[0].combos[0]", "draft.combo"))
    })?;
    let group = parsed.groups[0].clone();
    let combo = group.combos[0].clone();
    let single_doc = AffixComboDoc {
        schema: 1,
        groups: vec![group.clone()],
    };
    let entries = single_doc.compile(catalog);
    match &entries[0].status {
        ComboStatus::Valid(cc) => Ok((group, combo, cc.clone())),
        ComboStatus::Invalid(errs) => Err(AppError::RuleInvalid(errs.clone())),
    }
}
