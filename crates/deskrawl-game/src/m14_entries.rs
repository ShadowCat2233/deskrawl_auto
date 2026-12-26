//! M14 独立白名单（`M14Actions`）的结构识别（`docs/m14a-spec.md` 第 1.3 节、`docs/m14b-spec.md` 第 3 节）。
//!
//! 全部类、方法、字段、单例与枚举常量由模型结构规则与机器码特征识别，不写死混淆方法名、
//! metadata token、RVA/VA 或字段偏移数值。复用 M13 已识别的 2 个方法、4 个单例与 10 个只读字段。

use std::collections::BTreeMap;

use deskrawl_exec_proto::{
    CODE_DIGEST_LEN, ClassRef, ExecutorEntry, M14Actions, M14Constants, M14MethodKey,
    M14SingletonKey, ManagedActions, ManagedFieldRead, ManagedMethodMode, ManagedSingleton,
    MethodSig, Reads, ReceiverRef, TYPE_BOOLEAN, TYPE_INT32, TYPE_VOID, code_digest_hex,
    m14_field_specs,
};

use crate::executor_entries::discover_save_busy_read;
use crate::identify::identify;
use crate::managed_entries::{
    ClassDesc, FieldDesc, ManagedEntriesError, ManagedModelView, ManagedView, MethodDesc,
};
use crate::model::{EnumConstant, GameModel};

const S: &str = "System.String";
const S_ARR: &str = "System.String[]";
const I: &str = TYPE_INT32;
const B: &str = TYPE_BOOLEAN;
const V: &str = TYPE_VOID;

fn unique_one<T>(rule: &'static str, items: Vec<T>) -> Result<T, ManagedEntriesError> {
    if items.is_empty() {
        return Err(ManagedEntriesError::NotFound { rule });
    }
    if items.len() != 1 {
        return Err(ManagedEntriesError::NotUnique {
            rule,
            count: items.len(),
        });
    }
    items
        .into_iter()
        .next()
        .ok_or(ManagedEntriesError::NotFound { rule })
}

fn class_ref_of(
    view: &dyn ManagedView,
    rule: &'static str,
    type_index: u32,
) -> Result<ClassRef, ManagedEntriesError> {
    let found: Vec<&ClassDesc> = view
        .types()
        .iter()
        .filter(|c| c.type_index == type_index)
        .collect();
    let c = unique_one(rule, found)?;
    if c.nested || c.class.image.is_empty() || c.class.name.is_empty() {
        return Err(ManagedEntriesError::Class { rule });
    }
    Ok(c.class.clone())
}

fn find_class(
    view: &dyn ManagedView,
    rule: &'static str,
    simple_name: &str,
) -> Result<u32, ManagedEntriesError> {
    let found: Vec<u32> = view
        .types()
        .iter()
        .filter(|c| c.class.name == simple_name && !c.nested && !c.is_generic)
        .map(|c| c.type_index)
        .collect();
    unique_one(rule, found)
}

fn class_idx_by_full_name(
    view: &dyn ManagedView,
    rule: &'static str,
    full_name: &str,
) -> Result<u32, ManagedEntriesError> {
    let found: Vec<u32> = view
        .types()
        .iter()
        .filter(|c| c.full_name == full_name && !c.nested)
        .map(|c| c.type_index)
        .collect();
    unique_one(rule, found)
}

fn methods_of_class(view: &dyn ManagedView, type_index: u32) -> Vec<&MethodDesc> {
    view.methods()
        .iter()
        .filter(|m| m.type_index == type_index)
        .collect()
}

fn find_method_rt<'v>(
    view: &'v dyn ManagedView,
    rule: &'static str,
    cls_idx: u32,
    params: &[&str],
    returns: &str,
    is_static: bool,
) -> Result<&'v MethodDesc, ManagedEntriesError> {
    let found: Vec<&MethodDesc> = methods_of_class(view, cls_idx)
        .into_iter()
        .filter(|m| {
            m.is_static == is_static
                && m.runtime_returns == returns
                && m.runtime_params.len() == params.len()
                && m.runtime_params
                    .iter()
                    .zip(params.iter())
                    .all(|(a, b)| a.as_str() == *b)
        })
        .collect();
    unique_one(rule, found)
}

fn singleton_field(
    view: &dyn ManagedView,
    rule: &'static str,
    cls_idx: u32,
) -> Result<ManagedSingleton, ManagedEntriesError> {
    let cls = class_ref_of(view, rule, cls_idx)?;
    let full_name = view
        .types()
        .iter()
        .find(|c| c.type_index == cls_idx)
        .map(|c| c.full_name.as_str())
        .ok_or(ManagedEntriesError::Class { rule })?;
    let found: Vec<FieldDesc> = view
        .fields(cls_idx)
        .into_iter()
        .filter(|f| f.is_static && !f.is_const && f.type_name == full_name && f.offset.is_some())
        .collect();
    let field = unique_one(rule, found)?;
    Ok(ManagedSingleton {
        key: String::new(),
        class: cls,
        static_field: field.name,
    })
}

fn enum_const_value(
    view: &dyn ManagedView,
    rule: &'static str,
    enum_type_index: u32,
    const_name: &str,
) -> Result<i32, ManagedEntriesError> {
    let consts: Vec<EnumConstant> = view.enum_constants(enum_type_index);
    let vals: Vec<i64> = consts
        .iter()
        .filter(|c| c.name == const_name)
        .map(|c| c.value)
        .collect();
    let v = unique_one(rule, vals).map_err(|e| match e {
        ManagedEntriesError::NotFound { .. } => ManagedEntriesError::Constant { rule },
        other => other,
    })?;
    i32::try_from(v)
        .ok()
        .filter(|x| (0..1_000_000).contains(x))
        .ok_or(ManagedEntriesError::Constant { rule })
}

fn enum_class_index(
    view: &dyn ManagedView,
    rule: &'static str,
    full_name: &str,
) -> Result<u32, ManagedEntriesError> {
    let found: Vec<u32> = view
        .types()
        .iter()
        .filter(|c| c.is_enum && c.full_name == full_name)
        .map(|c| c.type_index)
        .collect();
    unique_one(rule, found).map_err(|e| match e {
        ManagedEntriesError::NotFound { .. } => ManagedEntriesError::Constant { rule },
        other => other,
    })
}

fn field_offset_checked(f: &FieldDesc, key: &'static str) -> Result<u32, ManagedEntriesError> {
    let off = f.offset.ok_or(ManagedEntriesError::Field {
        rule: key,
        reason: "字段缺少有效偏移",
    })?;
    if off == 0 || off >= deskrawl_exec_proto::MAX_FIELD_OFFSET {
        return Err(ManagedEntriesError::Field {
            rule: key,
            reason: "实例字段偏移超出允许范围",
        });
    }
    Ok(off)
}

fn named_field(
    view: &dyn ManagedView,
    cls_idx: u32,
    field_name: &str,
    value_type: &str,
    key: &'static str,
) -> Result<ManagedFieldRead, ManagedEntriesError> {
    let class = class_ref_of(view, key, cls_idx)?;
    let found: Vec<FieldDesc> = view
        .fields(cls_idx)
        .into_iter()
        .filter(|f| {
            !f.is_static
                && !f.is_const
                && f.name == field_name
                && (f.value_type == value_type || f.type_name == value_type)
        })
        .collect();
    let f = unique_one(key, found)?;
    Ok(ManagedFieldRead {
        key: key.to_owned(),
        class,
        field_offset: field_offset_checked(&f, key)?,
        value_type: f.value_type.clone(),
        is_static: false,
    })
}

fn typed_field_unique(
    view: &dyn ManagedView,
    cls_idx: u32,
    value_type: &str,
    key: &'static str,
) -> Result<ManagedFieldRead, ManagedEntriesError> {
    let class = class_ref_of(view, key, cls_idx)?;
    let found: Vec<FieldDesc> = view
        .fields(cls_idx)
        .into_iter()
        .filter(|f| !f.is_static && !f.is_const && f.value_type == value_type)
        .collect();
    let f = unique_one(key, found)?;
    Ok(ManagedFieldRead {
        key: key.to_owned(),
        class,
        field_offset: field_offset_checked(&f, key)?,
        value_type: f.value_type.clone(),
        is_static: false,
    })
}

fn build_method_entry(
    view: &dyn ManagedView,
    m: &MethodDesc,
    key: M14MethodKey,
    singletons: &[ManagedSingleton],
) -> Result<ExecutorEntry, ManagedEntriesError> {
    let cls_desc = view
        .types()
        .iter()
        .find(|c| c.type_index == m.type_index)
        .ok_or(ManagedEntriesError::Class { rule: key.as_str() })?;
    if cls_desc.nested || m.class.image.is_empty() || m.class.name.is_empty() {
        return Err(ManagedEntriesError::Class { rule: key.as_str() });
    }
    let receiver = match key.mode() {
        ManagedMethodMode::Static => None,
        ManagedMethodMode::Singleton => {
            let sk = key
                .singleton_key()
                .ok_or(ManagedEntriesError::Class { rule: key.as_str() })?;
            let s = singletons
                .iter()
                .find(|s| s.key == sk.as_str())
                .ok_or(ManagedEntriesError::NotFound { rule: key.as_str() })?;
            if s.class != m.class {
                return Err(ManagedEntriesError::Class { rule: key.as_str() });
            }
            Some(ReceiverRef {
                class: m.class.clone(),
                static_field: s.static_field.clone(),
            })
        }
        ManagedMethodMode::Dynamic => {
            return Err(ManagedEntriesError::Class { rule: key.as_str() });
        }
    };
    let w = view.entry_window(m.va)?;
    if w.relocated {
        return Err(ManagedEntriesError::Relocated { rule: key.as_str() });
    }
    if w.rva == 0 || w.window.len() != CODE_DIGEST_LEN {
        return Err(ManagedEntriesError::Code { rule: key.as_str() });
    }
    let code_sha256_16 =
        code_digest_hex(&w.window).ok_or(ManagedEntriesError::Code { rule: key.as_str() })?;
    Ok(ExecutorEntry {
        key: key.as_str().to_owned(),
        class: m.class.clone(),
        method: MethodSig {
            token: m.token,
            is_static: m.is_static,
            params: m.runtime_params.clone(),
            returns: m.runtime_returns.clone(),
        },
        rva: w.rva,
        code_sha256_16,
        receiver,
        args: Vec::new(),
    })
}

fn va_declared_on_class(view: &dyn ManagedView, va: u64, class_name: &str) -> bool {
    view.methods_at(va)
        .iter()
        .any(|m| m.class.name == class_name)
}

fn is_target_of_class(
    view: &dyn ManagedView,
    targets: &std::collections::BTreeSet<u64>,
    class_name: &str,
) -> bool {
    targets
        .iter()
        .any(|&t| va_declared_on_class(view, t, class_name))
}

fn select_m14_methods<'v>(
    view: &'v dyn ManagedView,
) -> Result<BTreeMap<M14MethodKey, &'v MethodDesc>, ManagedEntriesError> {
    use M14MethodKey as MK;
    let mut out: BTreeMap<M14MethodKey, &'v MethodDesc> = BTreeMap::new();

    let save_idx = find_class(view, "save_system 类", "SaveSystem")?;
    let inv_idx = find_class(view, "inventory 类", "Inventory")?;
    let auc_ui_idx = find_class(view, "auction_upload_ui 类", "AuctionUploadSlotUI")?;
    let cloud_idx = find_class(view, "cloud_client 类", "CloudClient")?;
    let tal_idx = find_class(view, "talent_book 类", "PlayerTalentBook")?;
    let ls_idx = find_class(view, "life_skill_book 类", "PlayerLifeSkillBook")?;

    // 1. cube_recipes：SaveSystem 无参返回 CubeRecipe[]。
    out.insert(
        MK::CubeRecipes,
        find_method_rt(
            view,
            MK::CubeRecipes.as_str(),
            save_idx,
            &[],
            "CubeRecipe[]",
            false,
        )?,
    );

    // 2. cube_transmute：SaveSystem (String[], Action<...CubeResult...>) -> Void。
    let cube_transmute_cands: Vec<&MethodDesc> = methods_of_class(view, save_idx)
        .into_iter()
        .filter(|m| {
            !m.is_static
                && m.runtime_returns == V
                && m.runtime_params.len() == 2
                && m.runtime_params[0] == S_ARR
                && m.runtime_params[1].starts_with("System.Action<")
                && m.runtime_params[1].contains("CubeResult")
        })
        .collect();
    out.insert(
        MK::CubeTransmute,
        unique_one(MK::CubeTransmute.as_str(), cube_transmute_cands)?,
    );

    // 3. cube_save：SaveSystem 实例 (Boolean)->Void，含非栈 cmp byte [reg+disp],0（disp>0）且直调 GameManager 方法。
    let save_bool_void: Vec<&MethodDesc> = methods_of_class(view, save_idx)
        .into_iter()
        .filter(|m| !m.is_static && m.runtime_params == [B] && m.runtime_returns == V)
        .collect();
    let mut save_candidates = Vec::new();
    for m in save_bool_void {
        if let Some(a) = view.analysis(m.va)
            && a.instructions
                .iter()
                .any(|i| i.byte_cmp0().is_some_and(|(_, disp)| disp > 0))
            && is_target_of_class(view, &a.calls, "GameManager")
        {
            save_candidates.push(m);
        }
    }
    out.insert(
        MK::CubeSave,
        unique_one(MK::CubeSave.as_str(), save_candidates)?,
    );

    // 4. remove_by_uid_pred：SaveSystem 实例 (Func<...,Boolean>) -> Int32。
    let pred_cands: Vec<&MethodDesc> = methods_of_class(view, save_idx)
        .into_iter()
        .filter(|m| {
            !m.is_static
                && m.runtime_returns == I
                && m.runtime_params.len() == 1
                && m.runtime_params[0].starts_with("System.Func<")
                && m.runtime_params[0].contains("System.Boolean")
        })
        .collect();
    out.insert(
        MK::RemoveByUidPred,
        unique_one(MK::RemoveByUidPred.as_str(), pred_cands)?,
    );

    // 5. inventory_has_uid：Inventory 实例 (String)->Boolean。
    out.insert(
        MK::InventoryHasUid,
        find_method_rt(view, MK::InventoryHasUid.as_str(), inv_idx, &[S], B, false)?,
    );

    // 6. auction_tradable：AuctionUploadSlotUI 静态 (ItemData, String)->Boolean。
    out.insert(
        MK::AuctionTradable,
        find_method_rt(
            view,
            MK::AuctionTradable.as_str(),
            auc_ui_idx,
            &["ItemData", S],
            B,
            true,
        )?,
    );

    // 7. auction_list_fetch：CloudClient 实例 (Action<...AuctionListResponse...>)->Void。
    let list_cands: Vec<&MethodDesc> = methods_of_class(view, cloud_idx)
        .into_iter()
        .filter(|m| {
            !m.is_static
                && m.runtime_returns == V
                && m.runtime_params.len() == 1
                && m.runtime_params[0].starts_with("System.Action<")
                && m.runtime_params[0].contains("AuctionListResponse")
        })
        .collect();
    out.insert(
        MK::AuctionListFetch,
        unique_one(MK::AuctionListFetch.as_str(), list_cands)?,
    );

    // 8. auction_upload：CloudClient 实例 (String, String, Action<...AuctionErrorResponse...>)->Void。
    let upload_cands: Vec<&MethodDesc> = methods_of_class(view, cloud_idx)
        .into_iter()
        .filter(|m| {
            !m.is_static
                && m.runtime_returns == V
                && m.runtime_params.len() == 3
                && m.runtime_params[0] == S
                && m.runtime_params[1] == S
                && m.runtime_params[2].starts_with("System.Action<")
                && m.runtime_params[2].contains("AuctionErrorResponse")
        })
        .collect();
    out.insert(
        MK::AuctionUpload,
        unique_one(MK::AuctionUpload.as_str(), upload_cands)?,
    );

    // 9–10. 按 key 查成长节点。
    out.insert(
        MK::TalentByKey,
        find_method_rt(
            view,
            MK::TalentByKey.as_str(),
            save_idx,
            &[S],
            "TalentData",
            false,
        )?,
    );
    out.insert(
        MK::LifeSkillByKey,
        find_method_rt(
            view,
            MK::LifeSkillByKey.as_str(),
            save_idx,
            &[S],
            "LifeSkillNodeData",
            false,
        )?,
    );

    // 11–12. 天赋加点检查与被查点数方法：先以静态 gin + 剩余点数字段比较定位 can_add，再用 can_add 直调的 (TalentData)->Int32 唯一定位 invested。
    let mut rem_offsets: Vec<u32> = view
        .fields(tal_idx)
        .into_iter()
        .filter(|f| !f.is_static && !f.is_const && f.value_type == I)
        .filter_map(|f| f.offset)
        .filter(|o| *o > 0 && *o < 256)
        .collect();
    rem_offsets.sort_unstable();
    rem_offsets.dedup();
    let rem_off = rem_offsets
        .first()
        .copied()
        .ok_or(ManagedEntriesError::Field {
            rule: "tal_remaining",
            reason: "找不到剩余天赋点偏移",
        })?;
    let gin = find_static_dict_bool(view, tal_idx)?;
    let gin_va = gin.va;
    let can_add_cands: Vec<&MethodDesc> = methods_of_class(view, tal_idx)
        .into_iter()
        .filter(|m| {
            !m.is_static
                && m.runtime_params == ["TalentData"]
                && m.runtime_returns == B
                && view.analysis(m.va).is_some_and(|a| {
                    a.calls.contains(&gin_va)
                        && a.instructions.iter().any(|i| {
                            i.mnemonic == iced_x86::Mnemonic::Cmp
                                && i.mem_bytes == 4
                                && i.op1_imm == Some(0)
                                && i.mem_disp == i64::from(rem_off)
                                && i.mem_base != iced_x86::Register::None
                                && i.mem_base != iced_x86::Register::RSP
                                && i.mem_base != iced_x86::Register::RBP
                                && !i.mem_has_index
                        })
                })
        })
        .collect();
    let can_add = unique_one(MK::TalentCanAdd.as_str(), can_add_cands)?;
    let can_add_calls = view
        .analysis(can_add.va)
        .map(|a| a.calls.clone())
        .unwrap_or_default();
    let invested_cands: Vec<&MethodDesc> = methods_of_class(view, tal_idx)
        .into_iter()
        .filter(|m| {
            !m.is_static
                && m.runtime_params == ["TalentData"]
                && m.runtime_returns == I
                && can_add_calls.contains(&m.va)
        })
        .collect();
    let invested = unique_one(MK::TalentInvested.as_str(), invested_cands)?;
    out.insert(MK::TalentInvested, invested);
    out.insert(MK::TalentCanAdd, can_add);

    // 13. talent_add：实例 (TalentData)->Void 且直接调用 talent_can_add（gij）。
    let can_add_va = can_add.va;
    let add_cands: Vec<&MethodDesc> = methods_of_class(view, tal_idx)
        .into_iter()
        .filter(|m| {
            !m.is_static
                && m.runtime_params == ["TalentData"]
                && m.runtime_returns == V
                && view
                    .analysis(m.va)
                    .is_some_and(|a| a.calls.contains(&can_add_va))
        })
        .collect();
    out.insert(
        MK::TalentAdd,
        unique_one(MK::TalentAdd.as_str(), add_cands)?,
    );

    // 14–15. 生活技能当前等级与下一点费用：恰有 2 个 (LifeSkillNodeData)->Int32，ggo 尾跳 LifeSkillNodeData 方法。
    let level_pair: Vec<&MethodDesc> = methods_of_class(view, ls_idx)
        .into_iter()
        .filter(|m| {
            !m.is_static && m.runtime_params == ["LifeSkillNodeData"] && m.runtime_returns == I
        })
        .collect();
    if level_pair.len() != 2 {
        return Err(ManagedEntriesError::NotUnique {
            rule: MK::LifeSkillLevel.as_str(),
            count: level_pair.len(),
        });
    }
    let cost_cands: Vec<&MethodDesc> = level_pair
        .iter()
        .copied()
        .filter(|m| {
            view.analysis(m.va)
                .is_some_and(|a| is_target_of_class(view, &a.tail_jmps, "LifeSkillNodeData"))
        })
        .collect();
    let cost_m = unique_one(MK::LifeSkillNextCost.as_str(), cost_cands)?;
    let cost_va = cost_m.va;
    for m in level_pair {
        if m.va == cost_va {
            out.insert(MK::LifeSkillNextCost, m);
        } else {
            out.insert(MK::LifeSkillLevel, m);
        }
    }

    // 16. life_skill_learn：实例 (LifeSkillNodeData)->Boolean 且直接调用 PlayerData 的 (Int32)->Void 扣费方法。
    let ls_bool_methods: Vec<&MethodDesc> = methods_of_class(view, ls_idx)
        .into_iter()
        .filter(|m| {
            !m.is_static && m.runtime_params == ["LifeSkillNodeData"] && m.runtime_returns == B
        })
        .collect();
    let mut spend_cands = Vec::new();
    for m in &ls_bool_methods {
        if let Some(a) = view.analysis(m.va) {
            let calls_gold_deduct = a.calls.iter().any(|&t| {
                view.methods_at(t).iter().any(|c| {
                    c.class.name == "PlayerData"
                        && c.runtime_params == [I]
                        && c.runtime_returns == V
                })
            });
            if calls_gold_deduct {
                spend_cands.push(*m);
            }
        }
    }
    let learn_m = unique_one(MK::LifeSkillLearn.as_str(), spend_cands)?;
    let learn_token = learn_m.token;
    out.insert(MK::LifeSkillLearn, learn_m);

    // 17. life_skill_can_learn：非 learn 且直接调用 ggo 的实例 (node)->Boolean。
    let can_learn_cands: Vec<&MethodDesc> = ls_bool_methods
        .into_iter()
        .filter(|m| {
            m.token != learn_token
                && view
                    .analysis(m.va)
                    .is_some_and(|a| a.calls.contains(&cost_va))
        })
        .collect();
    out.insert(
        MK::LifeSkillCanLearn,
        unique_one(MK::LifeSkillCanLearn.as_str(), can_learn_cands)?,
    );

    Ok(out)
}

fn find_static_dict_bool(
    view: &dyn ManagedView,
    tal_idx: u32,
) -> Result<&MethodDesc, ManagedEntriesError> {
    let found: Vec<&MethodDesc> = methods_of_class(view, tal_idx)
        .into_iter()
        .filter(|m| {
            m.is_static
                && m.runtime_params.len() == 2
                && m.runtime_params[0] == "TalentData"
                && m.runtime_params[1].starts_with("System.Collections.Generic.Dictionary<")
                && m.runtime_returns == B
        })
        .collect();
    unique_one("天赋字典检查静态方法", found)
}

fn build_singletons(
    view: &dyn ManagedView,
    managed: &ManagedActions,
) -> Result<Vec<ManagedSingleton>, ManagedEntriesError> {
    let mut out = Vec::with_capacity(M14SingletonKey::ALL.len());
    for key in M14SingletonKey::ALL {
        match key {
            M14SingletonKey::GameManager
            | M14SingletonKey::SaveSystem
            | M14SingletonKey::Inventory
            | M14SingletonKey::AreaManager => {
                let s = managed
                    .singletons
                    .iter()
                    .find(|s| s.key == key.as_str())
                    .ok_or(ManagedEntriesError::NotFound {
                        rule: "M14 复用单例缺失",
                    })?;
                if s.class.name != key.class_name() {
                    return Err(ManagedEntriesError::Class { rule: key.as_str() });
                }
                out.push(s.clone());
            }
            _ => {
                let idx = find_class(view, key.as_str(), key.class_name())?;
                let mut s = singleton_field(view, key.as_str(), idx)?;
                s.key = key.as_str().to_owned();
                out.push(s);
            }
        }
    }
    Ok(out)
}

fn build_fields(
    view: &dyn ManagedView,
    managed: &ManagedActions,
) -> Result<Vec<ManagedFieldRead>, ManagedEntriesError> {
    let mut map: BTreeMap<String, ManagedFieldRead> = BTreeMap::new();
    let specs = m14_field_specs();
    let valid_keys: Vec<&'static str> = specs.iter().map(|s| s.key).collect();

    let save_idx = find_class(view, "save_system 字段宿主", "SaveSystem")?;
    for key in [
        "gm_game_state",
        "gm_scene_busy",
        "area_game_area",
        "inventory_slots",
        "inv_slot_item",
        "inv_slot_uid",
        "inv_slot_locked",
        "item_type",
        "item_rarity",
        "save_character_mode",
    ] {
        let f = managed
            .fields
            .iter()
            .find(|f| f.key == key)
            .cloned()
            .ok_or(ManagedEntriesError::NotFound {
                rule: "M14 复用字段",
            })?;
        if f.is_static {
            return Err(ManagedEntriesError::Field {
                rule: "M14 复用字段",
                reason: "复用字段必须为实例字段",
            });
        }
        map.insert(key.to_owned(), f);
    }

    let gen_cls = find_class(view, "生成物品类", "GeneratedItemData")?;
    map.insert(
        "gen_instance_id".to_owned(),
        typed_field_unique(view, gen_cls, S, "gen_instance_id")?,
    );
    for (key, field_name) in [
        ("gen_upgrade_level", "UpgradeLevel"),
        ("gen_upgrade_attempts", "UpgradeAttempts"),
        ("gen_socket_count", "SocketCount"),
    ] {
        map.insert(
            key.to_owned(),
            named_field(view, gen_cls, field_name, I, key)?,
        );
    }

    let cube_cls = find_class(view, "合成配方类", "CubeRecipe")?;
    for (key, name, ty) in [
        ("cube_from", "from", S),
        ("cube_to", "to", S),
        ("cube_chance", "chance", "System.Single"),
        ("cube_count", "count", I),
        ("cube_gold_cost", "goldCost", I),
        ("cube_min_item_level", "minItemLevel", I),
    ] {
        map.insert(key.to_owned(), named_field(view, cube_cls, name, ty, key)?);
    }

    let cres_cls = find_class(view, "合成结果类", "CubeResult")?;
    for (key, name, ty) in [
        ("cres_upgraded", "upgraded", B),
        ("cres_gold_cost", "goldCost", I),
        ("cres_output_uid", "OutputItemUid", S),
        ("cres_output_item", "outputItem", S),
    ] {
        map.insert(key.to_owned(), named_field(view, cres_cls, name, ty, key)?);
    }

    let tal_cls = find_class(view, "天赋节点类", "TalentData")?;
    for (key, name, ty) in [
        ("tal_max_points", "MaxPoints", I),
        ("tal_level_req", "LevelRequirement", I),
        ("tal_prereq", "Prerequisite", "TalentData"),
        ("tal_demo", "IsLockedInDemo", B),
    ] {
        map.insert(key.to_owned(), named_field(view, tal_cls, name, ty, key)?);
    }

    let tal_book_cls = find_class(view, "天赋书类", "PlayerTalentBook")?;
    {
        let mut ints: Vec<FieldDesc> = view
            .fields(tal_book_cls)
            .into_iter()
            .filter(|f| {
                !f.is_static
                    && !f.is_const
                    && f.value_type == I
                    && f.offset.is_some_and(|o| o > 0 && o < 256)
            })
            .collect();
        ints.sort_by_key(|f| f.offset.unwrap_or(0));
        if ints.is_empty() {
            return Err(ManagedEntriesError::NotFound {
                rule: "tal_remaining",
            });
        }
        if ints.len() > 1 && ints[0].offset == ints[1].offset {
            return Err(ManagedEntriesError::NotUnique {
                rule: "tal_remaining",
                count: 2,
            });
        }
        let f = &ints[0];
        map.insert(
            "tal_remaining".to_owned(),
            ManagedFieldRead {
                key: "tal_remaining".to_owned(),
                class: class_ref_of(view, "tal_remaining", tal_book_cls)?,
                field_offset: field_offset_checked(f, "tal_remaining")?,
                value_type: f.value_type.clone(),
                is_static: false,
            },
        );
    }

    let ls_node_cls = find_class(view, "生活技能节点类", "LifeSkillNodeData")?;
    for (key, name, ty) in [
        ("ls_max_level", "MaxLevel", I),
        ("ls_prereq", "Prerequisite", "LifeSkillNodeData"),
    ] {
        map.insert(
            key.to_owned(),
            named_field(view, ls_node_cls, name, ty, key)?,
        );
    }

    map.insert(
        "gs_gamble_stock".to_owned(),
        typed_field_unique(view, save_idx, "GambleSlotStock[]", "gs_gamble_stock")?,
    );

    let gst_cls = find_class(view, "商人槽库存类", "GambleSlotStock")?;
    for (key, name, ty) in [
        ("gst_slot", "slot", S),
        ("gst_level", "level", I),
        ("gst_items", "items", "GambleStockItem[]"),
    ] {
        map.insert(key.to_owned(), named_field(view, gst_cls, name, ty, key)?);
    }

    let gsi_cls = find_class(view, "商人商品项类", "GambleStockItem")?;
    for (key, name, ty) in [
        ("gsi_base_item", "baseItemId", S),
        ("gsi_slot", "slot", S),
        ("gsi_rarity", "rarity", S),
        ("gsi_price", "price", I),
        ("gsi_item_level", "itemLevel", I),
    ] {
        map.insert(key.to_owned(), named_field(view, gsi_cls, name, ty, key)?);
    }

    let aui_cls = find_class(view, "拍卖列表响应类", "AuctionListResponse")?;
    for (key, name, ty) in [
        ("aui_enabled", "enabled", B),
        ("aui_listings", "listings", "AuctionListing[]"),
    ] {
        map.insert(key.to_owned(), named_field(view, aui_cls, name, ty, key)?);
    }

    let ledger_cls = find_class(view, "拍卖台账父类", "LedgerEntry")?;
    for (key, name) in [
        ("al_instance_id", "instanceId"),
        ("al_base_item", "baseItemId"),
        ("al_rarity", "rarity"),
    ] {
        map.insert(key.to_owned(), named_field(view, ledger_cls, name, S, key)?);
    }

    let al_cls = find_class(view, "拍卖条目类", "AuctionListing")?;
    for (key, name, ty) in [
        ("al_cancel_in", "cancelIn", I),
        ("al_pending", "pending", B),
        ("al_received", "received", B),
    ] {
        map.insert(key.to_owned(), named_field(view, al_cls, name, ty, key)?);
    }

    let aer_cls = find_class(view, "拍卖错误响应类", "AuctionErrorResponse")?;
    for (key, name, ty) in [("aer_error", "error", S), ("aer_cancel_in", "cancelIn", I)] {
        map.insert(key.to_owned(), named_field(view, aer_cls, name, ty, key)?);
    }

    let acr_cls = find_class(view, "拍卖动作响应类", "AuctionActionResponse")?;
    map.insert(
        "acr_mail_unclaimed".to_owned(),
        named_field(view, acr_cls, "mailUnclaimed", I, "acr_mail_unclaimed")?,
    );

    let mut fields = Vec::with_capacity(valid_keys.len());
    for k in valid_keys {
        fields.push(map.remove(k).ok_or(ManagedEntriesError::NotFound {
            rule: "M14 字段汇总缺失",
        })?);
    }
    Ok(fields)
}

/// 在任意 `ManagedView` 上执行 M14 结构识别并做完整离线校验。
pub(crate) fn discover_m14_with(
    view: &dyn ManagedView,
    reads: Reads,
    managed: Option<&ManagedActions>,
) -> Result<M14Actions, ManagedEntriesError> {
    let owned_managed;
    let managed = match managed {
        Some(m) => m,
        None => {
            owned_managed = crate::managed_entries::discover_managed_with(view, reads.clone())?;
            &owned_managed
        }
    };
    let singletons = build_singletons(view, managed)?;
    let resolved = select_m14_methods(view)?;

    let mut methods = Vec::with_capacity(M14MethodKey::ALL.len());
    for key in M14MethodKey::ALL {
        match key {
            M14MethodKey::ItemByUid | M14MethodKey::CloudRequestsPending => {
                let m13_key = match key {
                    M14MethodKey::ItemByUid => deskrawl_exec_proto::ManagedKey::ItemByUid,
                    _ => deskrawl_exec_proto::ManagedKey::CloudRequestsPending,
                };
                let e = managed
                    .method_entry(m13_key)
                    .cloned()
                    .ok_or(ManagedEntriesError::NotFound { rule: key.as_str() })?;
                methods.push(ExecutorEntry {
                    key: key.as_str().to_owned(),
                    ..e
                });
            }
            _ => {
                let m = resolved
                    .get(&key)
                    .ok_or(ManagedEntriesError::NotFound { rule: key.as_str() })?;
                methods.push(build_method_entry(view, m, key, &singletons)?);
            }
        }
    }

    let fields = build_fields(view, managed)?;
    let gs = enum_class_index(view, "游戏状态枚举", "GameState")?;
    let ga = enum_class_index(view, "区域枚举", "GameArea")?;
    let cm = class_idx_by_full_name(view, "角色模式枚举", "CharacterMode")?;
    let constants = M14Constants {
        game_state_playing: enum_const_value(view, "GameState.Playing", gs, "Playing")?,
        game_area_town: enum_const_value(view, "GameArea.Town", ga, "Town")?,
        character_mode_online: enum_const_value(view, "CharacterMode.Online", cm, "Online")?,
    };
    let m14 = M14Actions {
        methods,
        singletons,
        fields,
        constants,
        reads,
    };
    m14.validate()?;
    Ok(m14)
}

/// 从磁盘游戏模型识别 M14 独立白名单（含 `reads.save_busy`），不打开游戏进程。
pub fn discover_m14_actions(model: &GameModel) -> Result<M14Actions, ManagedEntriesError> {
    let logical = identify(model)?;
    let save_busy =
        discover_save_busy_read(model, &logical).map_err(|_| ManagedEntriesError::Field {
            rule: "存档忙标志只读规则",
            reason: "存档忙标志识别失败",
        })?;
    discover_m14_actions_with_reads(model, Reads { save_busy })
}

/// 复用调用方已有的 `Reads` 识别 M14 白名单。
pub(crate) fn discover_m14_actions_with_reads(
    model: &GameModel,
    reads: Reads,
) -> Result<M14Actions, ManagedEntriesError> {
    let view = ManagedModelView::new(model)?;
    discover_m14_with(&view, reads, None)
}

/// 复用调用方已有的 `Reads` 与已识别的 M13 `ManagedActions` 识别 M14 白名单。
pub(crate) fn discover_m14_actions_with_parts(
    model: &GameModel,
    reads: Reads,
    managed: &ManagedActions,
) -> Result<M14Actions, ManagedEntriesError> {
    let view = ManagedModelView::new(model)?;
    discover_m14_with(&view, reads, Some(managed))
}

#[cfg(test)]
mod tests {
    use deskrawl_exec_proto::M14ArmPayload;
    use deskrawl_exec_proto::layout::PAYLOAD_MAX_JSON;

    #[test]
    fn source_lint_no_hardcoded_large_literals_or_obfuscated_short_names() {
        let src = include_str!("m14_entries.rs");
        let prod = src.split("#[cfg(test)]").next().unwrap_or(src);
        for raw_line in prod.lines() {
            let line = raw_line.split_once("//").map_or(raw_line, |(a, _)| a);
            let mut rest = line;
            while let Some(pos) = rest.find("0x") {
                let after = &rest[pos + 2..];
                let hex: String = after
                    .chars()
                    .take_while(|c| c.is_ascii_hexdigit() || *c == '_')
                    .collect();
                let digits = hex.replace('_', "");
                assert!(
                    digits.len() <= 4,
                    "源码中出现超过 4 位的十六进制字面量 0x{hex}"
                );
                rest = &after[hex.len()..];
            }
            let mut no_hex = String::new();
            let mut rem = line;
            while let Some(pos) = rem.find("0x") {
                no_hex.push_str(&rem[..pos]);
                let after = &rem[pos + 2..];
                let hex: String = after
                    .chars()
                    .take_while(|c| c.is_ascii_hexdigit() || *c == '_')
                    .collect();
                rem = &after[hex.len()..];
            }
            no_hex.push_str(rem);
            let chars: Vec<char> = no_hex.chars().collect();
            let mut i = 0;
            while i < chars.len() {
                if chars[i].is_ascii_digit() {
                    let start = i;
                    while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
                        i += 1;
                    }
                    if start > 0
                        && (chars[start - 1].is_ascii_alphanumeric() || chars[start - 1] == '_')
                    {
                        continue;
                    }
                    if i < chars.len() && (chars[i].is_ascii_alphabetic() || chars[i] == '_') {
                        continue;
                    }
                    let tok: String = chars[start..i].iter().filter(|c| **c != '_').collect();
                    if let Ok(v) = tok.parse::<u64>() {
                        assert!(
                            v <= 10_000 || tok == "1000000",
                            "源码中出现可疑大十进制字面量 {tok}"
                        );
                    }
                } else {
                    i += 1;
                }
            }
        }
        assert!(!prod.contains("concat!"));
        // 天赋洗点/减点方法绝不能进入 M14 白名单逻辑键。
        assert!(!prod.contains("\"gix\""));
    }

    #[test]
    fn real_game_m14_discovery_and_payload_budget() {
        let Ok(dir) = std::env::var("DESKRAWL_GAME_DIR") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        let install = crate::GameInstall::from_dir(&dir).expect("游戏安装目录有效");
        let model = crate::GameModel::load(&install).expect("GameModel 加载成功");
        let m14 = super::discover_m14_actions(&model).expect("M14 19/8/51 全部唯一识别");
        assert_eq!(m14.methods.len(), 19);
        assert_eq!(m14.singletons.len(), 8);
        assert_eq!(m14.fields.len(), 51);
        m14.validate().expect("M14 离线校验通过");

        // 打印关键键的 token 便于诊断对照（不含派生数据写盘）。
        for key in deskrawl_exec_proto::M14MethodKey::ALL {
            let e = m14.method_entry(key).unwrap();
            eprintln!(
                "m14 {} -> token={} params={:?} ret={}",
                key.as_str(),
                e.method.token,
                e.method.params,
                e.method.returns
            );
        }

        let payload = M14ArmPayload {
            adapter_id: "m14-test-adapter".to_owned(),
            assembly_size: 64_000_000,
            assembly_mtime_unix: 1_700_000_000,
            m14,
        };
        let json = payload.encode().expect("载荷编码成功");
        eprintln!("M14ArmPayload json bytes = {}", json.len());
        assert!(json.len() <= PAYLOAD_MAX_JSON);
    }
}
