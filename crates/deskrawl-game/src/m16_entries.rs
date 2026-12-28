//! M16 独立白名单（`M16Actions`）的结构识别（`docs/m16-spec.md`）。
//!
//! 全部类、方法、字段、单例与枚举常量由模型结构规则识别，不写死混淆方法名、
//! metadata token、RVA/VA 或字段偏移数值。独立于 M13/M14 白名单段。

use deskrawl_exec_proto::{
    CODE_DIGEST_LEN, ClassRef, ExecutorEntry, M16Actions, M16Constants, M16MethodKey,
    M16SingletonKey, ManagedFieldRead, ManagedMethodMode, ManagedSingleton, MethodSig, Reads,
    ReceiverRef, TYPE_BOOLEAN, TYPE_INT32, code_digest_hex, m16_field_specs,
};

use crate::identify::identify;
use crate::managed_entries::{
    ClassDesc, FieldDesc, ManagedEntriesError, ManagedModelView, ManagedView, MethodDesc,
};
use crate::model::GameModel;

const S: &str = "System.String";
const I: &str = TYPE_INT32;
const B: &str = TYPE_BOOLEAN;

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

fn enum_const_value(
    view: &dyn ManagedView,
    rule: &'static str,
    enum_type_index: u32,
    const_name: &str,
) -> Result<i32, ManagedEntriesError> {
    let consts: Vec<i64> = view
        .enum_constants(enum_type_index)
        .into_iter()
        .filter(|c| c.name == const_name)
        .map(|c| c.value)
        .collect();
    let v = unique_one(rule, consts).map_err(|e| match e {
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

fn build_method_entry(
    view: &dyn ManagedView,
    m: &MethodDesc,
    key: M16MethodKey,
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
        ManagedMethodMode::Static | ManagedMethodMode::Dynamic => None,
        ManagedMethodMode::Singleton => {
            let sk = key
                .singleton_key()
                .ok_or(ManagedEntriesError::Class { rule: key.as_str() })?;
            let s = singletons
                .iter()
                .find(|s| s.key == sk.as_str())
                .ok_or(ManagedEntriesError::NotFound { rule: key.as_str() })?;
            if m.class != s.class {
                return Err(ManagedEntriesError::Class { rule: key.as_str() });
            }
            Some(ReceiverRef {
                class: m.class.clone(),
                static_field: s.static_field.clone(),
            })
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

/// 结构定位静态制作服务类（全静态、8 方法、首参数均为 RecipeData、0 实例字段）。
fn locate_craft_class(
    view: &dyn ManagedView,
    recipe_name: &str,
) -> Result<u32, ManagedEntriesError> {
    let cands: Vec<u32> = view
        .types()
        .iter()
        .filter(|c| !c.nested && !c.is_generic && !c.is_enum)
        .filter(|c| {
            let ms = methods_of_class(view, c.type_index);
            let fields = view.fields(c.type_index);
            ms.len() == 8
                && ms.iter().all(|m| {
                    m.is_static && m.runtime_params.first().is_some_and(|p| p == recipe_name)
                })
                && !fields.iter().any(|f| !f.is_static)
        })
        .map(|c| c.type_index)
        .collect();
    unique_one(
        "静态制作服务类（8 个静态 RecipeData 方法、0 实例字段）",
        cands,
    )
}

fn locate_can_craft<'v>(
    view: &'v dyn ManagedView,
    fb_cls: u32,
    fb_methods: &[&'v MethodDesc],
) -> Result<&'v MethodDesc, ManagedEntriesError> {
    let bool_cands: Vec<&MethodDesc> = fb_methods
        .iter()
        .copied()
        .filter(|m| {
            m.is_static
                && m.runtime_returns == B
                && m.runtime_params.len() == 1
                && m.runtime_params[0] == "RecipeData"
        })
        .collect();
    let int_vas: std::collections::BTreeSet<u64> = fb_methods
        .iter()
        .filter(|m| {
            m.is_static
                && m.runtime_returns == I
                && m.runtime_params.len() == 1
                && m.runtime_params[0] == "RecipeData"
        })
        .map(|m| m.va)
        .collect();
    if int_vas.is_empty() {
        return Err(ManagedEntriesError::NotFound {
            rule: "制作材料折算 Int32 辅助方法",
        });
    }
    // 判据：直接调用本类 RecipeData->Int32 材料折算辅助方法的可制作纯检查方法。
    let call_int: Vec<&MethodDesc> = bool_cands
        .iter()
        .copied()
        .filter(|m| {
            view.analysis(m.va)
                .is_some_and(|a| a.calls.iter().any(|t| int_vas.contains(t)))
        })
        .collect();
    if call_int.len() == 1 {
        return Ok(call_int[0]);
    }
    // 消歧兜底：在调用材料折算的候选里，选直接调用非本类外部方法数最多者（die 需查金币与背包）。
    let mut scored: Vec<(&MethodDesc, usize)> = bool_cands
        .iter()
        .copied()
        .map(|m| {
            let external = view
                .analysis(m.va)
                .map(|a| {
                    a.calls
                        .iter()
                        .filter(|t| {
                            view.methods_at(**t)
                                .first()
                                .is_some_and(|cm| cm.type_index != fb_cls)
                        })
                        .count()
                })
                .unwrap_or(0);
            (m, external)
        })
        .collect();
    scored.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    if scored.len() >= 2 && scored[0].1 > scored[1].1 {
        return Ok(scored[0].0);
    }
    let _ = call_int;
    Err(ManagedEntriesError::NotUnique {
        rule: "craft_can_craft 可制作纯检查",
        count: bool_cands.len(),
    })
}

fn build_singletons(view: &dyn ManagedView) -> Result<Vec<ManagedSingleton>, ManagedEntriesError> {
    let mut out = Vec::with_capacity(M16SingletonKey::ALL.len());
    for key in M16SingletonKey::ALL {
        let idx = find_class(view, key.as_str(), key.class_name())?;
        let mut s = singleton_field(view, key.as_str(), idx)?;
        s.key = key.as_str().to_owned();
        out.push(s);
    }
    Ok(out)
}

fn build_fields(view: &dyn ManagedView) -> Result<Vec<ManagedFieldRead>, ManagedEntriesError> {
    let recipe_cls = find_class(view, "RecipeData 配方类", "RecipeData")?;
    let book_cls = find_class(view, "PlayerAbilityBook 技能书", "PlayerAbilityBook")?;
    let ability_cls = find_class(view, "AbilityData 技能数据", "AbilityData")?;
    let player_cls = find_class(view, "Player 角色类", "Player")?;
    let save_cls = find_class(view, "SaveSystem 存档系统", "SaveSystem")?;
    let area_cls = find_class(view, "GameAreaManager 区域管理", "GameAreaManager")?;

    // 材料元素类型由 RecipeData.Ingredients 数组字段元素类名推导，再按类名找唯一非泛型类。
    let ing_field = view
        .fields(recipe_cls)
        .into_iter()
        .find(|f| !f.is_static && f.name == "Ingredients")
        .ok_or(ManagedEntriesError::NotFound {
            rule: "RecipeData.Ingredients",
        })?;
    let elem_name = ing_field
        .value_type
        .strip_suffix("[]")
        .unwrap_or(ing_field.value_type.as_str())
        .to_owned();
    let ing_cls = find_class(view, "CraftingIngredient 材料类", &elem_name)?;

    let mut map: std::collections::BTreeMap<String, ManagedFieldRead> =
        std::collections::BTreeMap::new();
    map.insert(
        "recipe_ingredients".to_owned(),
        typed_field_unique(
            view,
            recipe_cls,
            &ing_field.value_type,
            "recipe_ingredients",
        )?,
    );
    map.insert(
        "recipe_output_item".to_owned(),
        named_field(
            view,
            recipe_cls,
            "OutputItem",
            "ItemData",
            "recipe_output_item",
        )?,
    );
    map.insert(
        "recipe_output_qty".to_owned(),
        named_field(view, recipe_cls, "OutputQuantity", I, "recipe_output_qty")?,
    );
    map.insert(
        "recipe_gold_cost".to_owned(),
        named_field(view, recipe_cls, "GoldCost", I, "recipe_gold_cost")?,
    );
    map.insert(
        "ing_item".to_owned(),
        named_field(view, ing_cls, "Item", "ItemData", "ing_item")?,
    );
    map.insert(
        "ing_amount".to_owned(),
        named_field(view, ing_cls, "Amount", I, "ing_amount")?,
    );

    // 技能字典：PlayerAbilityBook 上以 AbilityData 为值的字符串键字典字段（排除已学等级字典）。
    let book_dict_fields: Vec<FieldDesc> = view
        .fields(book_cls)
        .into_iter()
        .filter(|f| {
            !f.is_static
                && f.value_type
                    .starts_with("System.Collections.Generic.Dictionary<")
                && f.value_type.ends_with("AbilityData>")
        })
        .collect();
    let bf = unique_one("PlayerAbilityBook 技能 key 字典字段", book_dict_fields)?;
    map.insert(
        "book_ability_dict".to_owned(),
        ManagedFieldRead {
            key: "book_ability_dict".to_owned(),
            class: class_ref_of(view, "book_ability_dict", book_cls)?,
            field_offset: field_offset_checked(&bf, "book_ability_dict")?,
            value_type: bf.value_type.clone(),
            is_static: false,
        },
    );

    map.insert(
        "book_player".to_owned(),
        typed_field_unique(view, book_cls, "Player", "book_player")?,
    );
    map.insert(
        "player_ability_controller".to_owned(),
        typed_field_unique(
            view,
            player_cls,
            "PlayerAbilityController",
            "player_ability_controller",
        )?,
    );
    map.insert(
        "ability_level_req".to_owned(),
        named_field(
            view,
            ability_cls,
            "LevelRequirement",
            I,
            "ability_level_req",
        )?,
    );
    map.insert(
        "ability_name".to_owned(),
        named_field(view, ability_cls, "AbilityName", S, "ability_name")?,
    );

    // SaveSystem 物品字典：Dictionary<String, ItemData> 唯一实例字段。
    let save_dict_fields: Vec<FieldDesc> = view
        .fields(save_cls)
        .into_iter()
        .filter(|f| {
            !f.is_static
                && f.value_type
                    .starts_with("System.Collections.Generic.Dictionary<")
                && f.value_type.ends_with("ItemData>")
        })
        .collect();
    let sf = unique_one("SaveSystem 物品字典字段", save_dict_fields)?;
    map.insert(
        "save_item_dict".to_owned(),
        ManagedFieldRead {
            key: "save_item_dict".to_owned(),
            class: class_ref_of(view, "save_item_dict", save_cls)?,
            field_offset: field_offset_checked(&sf, "save_item_dict")?,
            value_type: sf.value_type.clone(),
            is_static: false,
        },
    );

    // Inventory 材料计数表 Dictionary<ItemData, Int32>。
    let inv_cls = find_class(view, "Inventory 背包与材料类", "Inventory")?;
    let inv_dict_fields: Vec<FieldDesc> = view
        .fields(inv_cls)
        .into_iter()
        .filter(|f| {
            !f.is_static
                && f.value_type
                    .starts_with("System.Collections.Generic.Dictionary<")
                && f.value_type.ends_with("Int32>")
        })
        .collect();
    let idf = unique_one("Inventory 材料计数字典字段", inv_dict_fields)?;
    map.insert(
        "inv_material_dict".to_owned(),
        ManagedFieldRead {
            key: "inv_material_dict".to_owned(),
            class: class_ref_of(view, "inv_material_dict", inv_cls)?,
            field_offset: field_offset_checked(&idf, "inv_material_dict")?,
            value_type: idf.value_type.clone(),
            is_static: false,
        },
    );

    // NPC 对话交互商店的商品数组与货币覆盖字段。
    let di_cls = find_class(view, "NPC 对话交互类", "DialogueInteractable")?;
    map.insert(
        "di_merchant_stock".to_owned(),
        typed_field_unique(view, di_cls, "ItemData[]", "di_merchant_stock")?,
    );
    map.insert(
        "di_merchant_currency".to_owned(),
        typed_field_unique(view, di_cls, "ItemData", "di_merchant_currency")?,
    );

    // 区域枚举与角色模式字段（与 M14 同源按字段值类型定位）。
    let ga_enum_cls = view
        .types()
        .iter()
        .find(|c| c.is_enum && c.class.name == "GameArea")
        .map(|c| c.full_name.clone())
        .unwrap_or_else(|| "GameArea".to_owned());
    let cm_enum_cls = view
        .types()
        .iter()
        .find(|c| c.is_enum && c.class.name == "CharacterMode")
        .map(|c| c.full_name.clone())
        .unwrap_or_else(|| "CharacterMode".to_owned());
    map.insert(
        "area_game_area".to_owned(),
        typed_field_unique(view, area_cls, &ga_enum_cls, "area_game_area")
            .or_else(|_| typed_field_unique(view, area_cls, "GameArea", "area_game_area"))?,
    );
    map.insert(
        "save_character_mode".to_owned(),
        typed_field_unique(view, save_cls, &cm_enum_cls, "save_character_mode").or_else(|_| {
            typed_field_unique(view, save_cls, "CharacterMode", "save_character_mode")
        })?,
    );

    let mui_cls = find_class(view, "MerchantUI 面板类", "MerchantUI")?;
    map.insert(
        "mui_currency_item".to_owned(),
        typed_field_unique(view, mui_cls, "ItemData", "mui_currency_item")?,
    );

    let mut out = Vec::with_capacity(15);
    for spec in m16_field_specs() {
        out.push(map.remove(spec.key).ok_or(ManagedEntriesError::NotFound {
            rule: "M16 字段汇总缺失",
        })?);
    }
    Ok(out)
}

/// 在任意 `ManagedView` 上执行 M16 结构识别并做完整离线校验。
pub(crate) fn discover_m16_with(
    view: &dyn ManagedView,
    reads: Reads,
) -> Result<M16Actions, ManagedEntriesError> {
    let recipe_cls = find_class(view, "RecipeData 配方类", "RecipeData")?;
    let recipe_desc = class_ref_of(view, "RecipeData 配方类", recipe_cls)?;
    let recipe_name = recipe_desc.name.as_str();
    let fb_cls = locate_craft_class(view, recipe_name)?;
    let fb_methods = methods_of_class(view, fb_cls);
    let can_craft = locate_can_craft(view, fb_cls, &fb_methods)?;
    let craft_execute = find_method_rt(view, "craft_execute", fb_cls, &["RecipeData", I], B, true)?;

    let book_cls = find_class(view, "PlayerAbilityBook 技能书", "PlayerAbilityBook")?;
    let pc_cls = find_class(
        view,
        "PlayerAbilityController 技能槽控制器",
        "PlayerAbilityController",
    )?;

    let by_key = find_method_rt(view, "ability_by_key", book_cls, &[S], "AbilityData", false)?;
    let is_learned = find_method_rt(
        view,
        "ability_is_learned",
        book_cls,
        &["AbilityData"],
        B,
        false,
    )?;
    let level = find_method_rt(view, "ability_level", book_cls, &["AbilityData"], I, false)?;
    let slot_get = find_method_rt(view, "ability_slot_get", pc_cls, &[I], "AbilityData", false)?;
    let slot_equip = find_method_rt(
        view,
        "ability_slot_equip",
        pc_cls,
        &[I, "AbilityData"],
        B,
        false,
    )?;
    // 类型断言：控制器存在 (Int32, AbilityData)->Void 的内部写槽重载（不写入白名单，防误用无标签校验写槽）。
    let void_setters: Vec<&MethodDesc> = methods_of_class(view, pc_cls)
        .into_iter()
        .filter(|m| {
            !m.is_static
                && m.runtime_returns == "System.Void"
                && m.runtime_params.as_slice()
                    == ["System.Int32".to_owned(), "AbilityData".to_owned()]
        })
        .collect();
    if void_setters.len() != 2 {
        return Err(ManagedEntriesError::NotUnique {
            rule: "PlayerAbilityController (Int32,AbilityData)->Void 写槽重载断言",
            count: void_setters.len(),
        });
    }

    // 神秘商人购买：MerchantUI 上唯一 (ItemData)->Int32 单价计算与 (ItemData,Int32)->Void 购买执行。
    let mui_cls = find_class(view, "MerchantUI 面板类", "MerchantUI")?;
    let unit_price = find_method_rt(view, "merchant_unit_price", mui_cls, &["ItemData"], I, true)?;
    let buy_execute = find_method_rt(
        view,
        "merchant_buy_execute",
        mui_cls,
        &["ItemData", I],
        "System.Void",
        false,
    )?;

    let merchant_show = find_method_rt(
        view,
        "merchant_show",
        mui_cls,
        &[S, "ItemData[]", "ItemData"],
        "System.Void",
        false,
    )?;
    let merchant_balance = find_method_rt(view, "merchant_balance", mui_cls, &[], I, false)?;

    let singletons = build_singletons(view)?;

    let resolved = [
        (M16MethodKey::CraftCanCraft, can_craft),
        (M16MethodKey::CraftExecute, craft_execute),
        (M16MethodKey::AbilityByKey, by_key),
        (M16MethodKey::AbilityIsLearned, is_learned),
        (M16MethodKey::AbilityLevel, level),
        (M16MethodKey::AbilitySlotGet, slot_get),
        (M16MethodKey::AbilitySlotEquip, slot_equip),
        (M16MethodKey::MerchantUnitPrice, unit_price),
        (M16MethodKey::MerchantBuyExecute, buy_execute),
        (M16MethodKey::MerchantShow, merchant_show),
        (M16MethodKey::MerchantBalance, merchant_balance),
    ];
    let mut methods = Vec::with_capacity(M16MethodKey::ALL.len());
    for (key, m) in resolved {
        methods.push(build_method_entry(view, m, key, &singletons)?);
    }
    let fields = build_fields(view)?;

    let gs = enum_class_index(view, "游戏状态枚举", "GameState")?;
    let ga = enum_class_index(view, "区域枚举", "GameArea")?;
    let cm = view
        .types()
        .iter()
        .find(|c| c.is_enum && c.class.name == "CharacterMode")
        .map(|c| c.type_index)
        .ok_or(ManagedEntriesError::NotFound {
            rule: "CharacterMode 枚举",
        })?;
    let constants = M16Constants {
        game_state_playing: enum_const_value(view, "GameState.Playing", gs, "Playing")?,
        game_area_town: enum_const_value(view, "GameArea.Town", ga, "Town")?,
        character_mode_online: enum_const_value(view, "CharacterMode.Online", cm, "Online")?,
    };

    let m16 = M16Actions {
        methods,
        singletons,
        fields,
        constants,
        reads,
    };
    m16.validate()?;
    Ok(m16)
}

/// 从磁盘游戏模型识别 M16 独立白名单（含 `reads.save_busy`），不打开游戏进程。
pub fn discover_m16_actions(model: &GameModel) -> Result<M16Actions, ManagedEntriesError> {
    let logical = identify(model)?;
    let save_busy =
        crate::executor_entries::discover_save_busy_read(model, &logical).map_err(|_| {
            ManagedEntriesError::Field {
                rule: "存档忙标志只读规则",
                reason: "存档忙标志识别失败",
            }
        })?;
    let view = ManagedModelView::new(model)?;
    discover_m16_with(&view, Reads { save_busy })
}

#[cfg(test)]
mod tests {
    use deskrawl_exec_proto::{M16ArmPayload, layout::PAYLOAD_MAX_JSON};

    #[test]
    fn source_lint_no_hardcoded_large_literals_or_obfuscated_short_names() {
        let src = include_str!("m16_entries.rs");
        let prod = src.split("#[cfg(test)]").next().unwrap_or(src);
        assert!(!prod.contains("concat!"));
        // 绝不把 bgt/bgu（无标签校验的内部写槽方法名）写入白名单。
        assert!(!prod.contains("\"bgt\""));
        assert!(!prod.contains("\"bgu\""));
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
        }
    }

    #[test]
    fn real_game_m16_discovery() {
        let Ok(dir) = std::env::var("DESKRAWL_GAME_DIR") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        let install = crate::GameInstall::from_dir(&dir).expect("游戏安装目录有效");
        let model = crate::GameModel::load(&install).expect("GameModel 加载成功");
        let m16 = super::discover_m16_actions(&model).expect("M16 7/3/14 全部唯一识别");
        assert_eq!(m16.methods.len(), 11);
        assert_eq!(m16.singletons.len(), 5);
        assert_eq!(m16.fields.len(), 18);
        m16.validate().expect("M16 离线校验通过");

        for key in deskrawl_exec_proto::M16MethodKey::ALL {
            let e = m16.method_entry(key).unwrap();
            eprintln!(
                "m16 {} -> token={} cls={} params={:?} ret={}",
                key.as_str(),
                e.method.token,
                e.class.name,
                e.method.params,
                e.method.returns
            );
        }

        let payload = M16ArmPayload {
            adapter_id: "m16-test-adapter".to_owned(),
            assembly_size: 64_000_000,
            assembly_mtime_unix: 1_700_000_000,
            m16,
        };
        let json = payload.encode().expect("载荷编码成功");
        eprintln!("M16ArmPayload json bytes = {}", json.len());
        assert!(json.len() <= PAYLOAD_MAX_JSON);
    }
}
