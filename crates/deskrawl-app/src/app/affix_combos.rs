//! 词条组合宿主文档方法与预演（`docs/affix-combo-spec.md` 第 3、5 节）。
//! 预演纯只读：不装钩子、不写游戏内存、不联网。

use deskrawl_core::{
    AffixComboDoc, ComboStatus, CompiledCombo, EnumCatalog, EnumKind, InstanceState, Verdict,
    evaluate_combo,
};
use deskrawl_game::uid_digest;
use serde_json::{Value, json};

use super::{App, effective_language, lock};
use crate::error::AppError;
use crate::revision::{DocStatus, check_revision, current_revision};

const PREVIEW_ITEM_CAP: usize = 500;
const DOC_KIND: deskrawl_store::DocumentKind = deskrawl_store::DocumentKind::AffixCombos;

impl App {
    /// 当前词条组合文档快照。
    pub fn affix_combos(&self) -> AffixComboDoc {
        self.inner().affix_combos.clone()
    }

    /// 当前内存中的游戏只读快照（未连接为 `None`）。
    pub fn cached_snapshot(&self) -> Option<deskrawl_core::Snapshot> {
        self.inner().snapshot.clone()
    }

    /// `GET /api/v1/affix-combos` 的内容。
    pub fn affix_combos_json(&self) -> Result<Value, AppError> {
        let revision = current_revision(&self.store, DOC_KIND)?;
        let inner = self.inner();
        let compiled = inner
            .enum_catalog
            .as_ref()
            .map(|catalog| inner.affix_combos.compile(catalog));

        let mut status = Vec::new();
        let mut iter_idx = 0usize;
        for group in &inner.affix_combos.groups {
            for combo in &group.combos {
                let (valid, errors): (Value, Value) = match &compiled {
                    Some(entries) => match entries.get(iter_idx).map(|e| &e.status) {
                        Some(ComboStatus::Valid(_)) => (json!(true), json!([])),
                        Some(ComboStatus::Invalid(errs)) => (json!(false), json!(errs)),
                        None => (json!(true), json!([])),
                    },
                    None => (Value::Null, json!([])),
                };
                status.push(json!({ "id": combo.id, "valid": valid, "errors": errors }));
                iter_idx += 1;
            }
        }
        Ok(json!({
            "document": inner.affix_combos,
            "revision": revision,
            "status": status,
            "document_status": inner.affix_combos_status,
        }))
    }

    /// 在文档锁内核对 revision、计算新文档并原子保存。
    pub fn update_affix_combos<T>(
        &self,
        expected_revision: &str,
        edit: impl FnOnce(&AffixComboDoc, Option<&EnumCatalog>) -> Result<(AffixComboDoc, T), AppError>,
    ) -> Result<(String, T), AppError> {
        let _guard = lock(&self.documents);
        check_revision(&self.store, DOC_KIND, expected_revision)?;
        let (current, catalog) = {
            let inner = self.inner();
            (inner.affix_combos.clone(), inner.enum_catalog.clone())
        };
        let (next, extra) = edit(&current, catalog.as_ref())?;
        self.store.save_as(DOC_KIND, &next)?;
        let revision = current_revision(&self.store, DOC_KIND)?;
        {
            let mut inner = self.inner();
            inner.affix_combos = next;
            inner.affix_combos_status = DocStatus::Ok;
        }
        self.publish_state();
        Ok((revision, extra))
    }

    /// 只读预演：对当前快照评估词条组合命中情况。
    pub fn preview_affix_combos(
        &self,
        ids: Option<Vec<String>>,
        draft: Option<(Value, Value)>,
    ) -> Result<Value, AppError> {
        let inner = self.inner();
        let snapshot = inner.snapshot.as_ref().ok_or(AppError::NotConnected)?;
        let enums = inner.enum_catalog.as_ref().ok_or(AppError::NotConnected)?;
        let language = effective_language(&inner);
        let lang = language.as_deref();

        // 收集待评估项：(分组, 组合, 编译结果, 错误列表)
        type PreviewTarget = (
            deskrawl_core::AffixComboGroup,
            deskrawl_core::AffixCombo,
            Option<Box<CompiledCombo>>,
            Vec<deskrawl_core::RuleError>,
        );
        let mut targets: Vec<PreviewTarget> = Vec::new();

        if let Some((group_val, combo_val)) = draft {
            if ids.as_ref().is_some_and(|v| !v.is_empty()) {
                return Err(AppError::InvalidRequest(
                    "draft 与 ids 不能同时提供".to_owned(),
                ));
            }
            let (group, combo, cc) =
                crate::affix_combo_ops::parse_draft(&group_val, &combo_val, enums)?;
            targets.push((group, combo, Some(cc), Vec::new()));
        } else {
            let selected =
                crate::affix_combo_ops::select_for_preview(&inner.affix_combos, ids.as_deref())?;
            let compiled = inner.affix_combos.compile(enums);
            for (group, combo) in selected {
                if let Some(entry) = compiled.iter().find(|e| e.id == combo.id) {
                    match &entry.status {
                        ComboStatus::Valid(cc) => {
                            targets.push((group, combo, Some(cc.clone()), Vec::new()));
                        }
                        ComboStatus::Invalid(errs) => {
                            targets.push((group, combo, None, errs.clone()));
                        }
                    }
                }
            }
        }

        let mut combos_out = Vec::with_capacity(targets.len());
        for (group, combo, compiled_opt, errors) in targets {
            let group_json = json!({
                "equip_slot": group.equip_slot,
                "asset": group.asset,
            });
            if let Some(cc) = compiled_opt {
                let mut items = Vec::new();
                let mut matched_count = 0usize;
                let mut unknown_count = 0usize;
                let mut truncated = false;
                for container in &snapshot.containers {
                    for slot in &container.slots {
                        let Some(def) = &slot.item else { continue };
                        if !matches!(slot.instance, InstanceState::Present(_)) {
                            continue;
                        }
                        let eval = evaluate_combo(&cc, &group, container.kind, slot);
                        let (verdict_str, reasons) = match &eval.verdict {
                            Verdict::Match => {
                                matched_count += 1;
                                ("match", Vec::new())
                            }
                            Verdict::Unknown(reasons) => {
                                unknown_count += 1;
                                ("unknown", reasons.clone())
                            }
                            Verdict::NoMatch => continue,
                        };
                        if items.len() >= PREVIEW_ITEM_CAP {
                            truncated = true;
                            continue;
                        }
                        let name = def
                            .asset
                            .as_deref()
                            .and_then(|a| {
                                inner
                                    .item_catalog
                                    .as_ref()
                                    .and_then(|c| c.item_name(a, lang.unwrap_or("English")))
                            })
                            .map(str::to_owned)
                            .or_else(|| def.asset.clone())
                            .unwrap_or_else(|| format!("物品#{}", slot.index));
                        let named = |kind: EnumKind, value: i64| -> Value {
                            let Some(cname) = enums.name_of(kind, value) else {
                                return Value::Null;
                            };
                            let label = inner
                                .item_catalog
                                .as_ref()
                                .zip(lang)
                                .and_then(|(c, l)| c.enum_label(kind, cname, l));
                            json!({ "name": cname, "label": label.unwrap_or(cname) })
                        };
                        items.push(json!({
                            "container": container.kind.as_str(),
                            "index": slot.index,
                            "uid": slot.uid,
                            "uid_digest": slot.uid.as_deref().map(uid_digest),
                            "locked": slot.is_locked(),
                            "name": name,
                            "asset": def.asset,
                            "equip_slot": named(EnumKind::EquipSlot, i64::from(def.equip_slot)),
                            "rarity": named(EnumKind::Rarity, i64::from(def.base_rarity)),
                            "verdict": verdict_str,
                            "reasons": reasons,
                        }));
                    }
                }
                combos_out.push(json!({
                    "id": combo.id,
                    "name": combo.name,
                    "enabled": combo.enabled,
                    "action": combo.action,
                    "group": group_json,
                    "valid": true,
                    "errors": errors,
                    "matched_count": matched_count,
                    "unknown_count": unknown_count,
                    "truncated": truncated,
                    "items": items,
                }));
            } else {
                combos_out.push(json!({
                    "id": combo.id,
                    "name": combo.name,
                    "enabled": combo.enabled,
                    "action": combo.action,
                    "group": group_json,
                    "valid": false,
                    "errors": errors,
                    "matched_count": 0,
                    "unknown_count": 0,
                    "truncated": false,
                    "items": [],
                }));
            }
        }

        Ok(json!({
            "captured_at": snapshot.captured_at,
            "snapshot_complete": snapshot.complete,
            "selected": combos_out.len(),
            "combos": combos_out,
        }))
    }
}
