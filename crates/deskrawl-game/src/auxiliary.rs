//! 辅助类型（`docs/catalog-spec.md`）：存档系统与本地化管理器。
//!
//! 二者不是 GAP 逻辑键：按 metadata 中的字段结构唯一识别（规则见 `docs/game-types.md`），
//! 运行时类经类型信息引用槽取得并与 metadata 核对。任何一步失败都只让对应功能不可用
//! （[`GameError::AuxiliaryType`]），不影响连接与快照。

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::{Mutex, MutexGuard};

use crate::error::GameError;
use crate::identify::{LogicalKey, LogicalTypes};
use crate::il2cpp::{RuntimeClass, read_class};
use crate::item_catalog::LocalizationTable;
use crate::model::{FieldInfo, GameModel, TypeInfo};
use crate::process::{MemoryReader, read_u32, read_u64};
use crate::runtime::RuntimeTypes;

/// 存档系统（持有“资源名 → 物品定义”字典）。
pub const SAVE_SYSTEM: &str = "存档系统";
/// 本地化管理器（持有“语言 → 键 → 文本”字典）。
pub const LOCALIZATION_MANAGER: &str = "本地化管理器";

const DICTIONARY: &str = "System.Collections.Generic.Dictionary";
const STRING: &str = "System.String";
const MAX_ASSET_ENTRIES: u64 = 200_000;
const MAX_ASSET_CHARS: u64 = 4096;
const MAX_LANGUAGES: u64 = 64;
const MAX_TEXTS: u64 = 200_000;
const MAX_TEXT_CHARS: u64 = 64 * 1024;
/// 本地化表总文本字节预算（防止损坏字典指针触发 OOM）。
const MAX_LOCALIZATION_BYTES: usize = 64 * 1024 * 1024;

/// 一个已识别字段的名称与 metadata 偏移。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedField {
    /// 字段名。
    pub name: String,
    /// 偏移：实例字段为对象内偏移，静态字段为静态区内偏移。
    pub offset: u64,
}

/// metadata 中识别出的辅助类型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuxiliaryType {
    /// 用途（[`SAVE_SYSTEM`] 或 [`LOCALIZATION_MANAGER`]）。
    pub what: &'static str,
    /// 类型定义索引。
    pub index: u32,
    /// 命名空间。
    pub namespace: String,
    /// 类名。
    pub name: String,
    /// 类型 token。
    pub token: u32,
    /// 存档系统：自身类型的静态单例字段；本地化管理器：语言字典静态字段。
    pub static_field: NamedField,
    /// 存档系统：`Dictionary<string, 物品定义>` 实例字段。
    pub instance_field: Option<NamedField>,
    /// 本地化管理器：唯一的 `string` 静态字段（当前语言），没有或不唯一时为 `None`。
    pub language_field: Option<NamedField>,
}

pub(crate) fn aux(what: &'static str, reason: impl Into<String>) -> GameError {
    GameError::AuxiliaryType {
        what,
        reason: reason.into(),
    }
}

pub(crate) fn named(what: &'static str, field: &FieldInfo) -> Result<NamedField, GameError> {
    let offset = field
        .offset
        .and_then(|o| u64::try_from(o).ok())
        .ok_or_else(|| aux(what, format!("字段 {} 没有有效偏移", field.name)))?;
    Ok(NamedField {
        name: field.name.clone(),
        offset,
    })
}

pub(crate) fn statics(fields: &[FieldInfo]) -> impl Iterator<Item = &FieldInfo> {
    fields.iter().filter(|f| f.is_static && !f.is_const)
}

pub(crate) fn instances(fields: &[FieldInfo]) -> impl Iterator<Item = &FieldInfo> {
    fields.iter().filter(|f| !f.is_static && !f.is_const)
}

fn dictionary_of(key: &str, value: &str) -> String {
    format!("{DICTIONARY}<{key}, {value}>")
}

/// 在全部非泛型、非接口类型中找出唯一满足 `pred` 的类型。
pub(crate) fn unique_type(
    model: &GameModel,
    what: &'static str,
    pred: impl Fn(&TypeInfo, &[FieldInfo]) -> bool,
) -> Result<(TypeInfo, Vec<FieldInfo>), GameError> {
    let mut found = Vec::new();
    for index in 0..model.type_count() {
        let info = model.type_info(index)?;
        if info.is_generic || info.is_interface || info.is_enum {
            continue;
        }
        let fields = model.fields(index)?;
        if pred(&info, &fields) {
            found.push((info, fields));
        }
    }
    if found.len() == 1
        && let Some(one) = found.pop()
    {
        return Ok(one);
    }
    let names: Vec<&str> = found.iter().map(|(t, _)| t.full_name.as_str()).collect();
    Err(aux(
        what,
        format!(
            "metadata 中符合结构的类型有 {} 个（应恰好 1 个）：{}",
            names.len(),
            names.join(", ")
        ),
    ))
}

pub(crate) fn only<'a>(mut it: impl Iterator<Item = &'a FieldInfo>) -> Option<&'a FieldInfo> {
    let first = it.next()?;
    it.next().is_none().then_some(first)
}

/// 识别背包材料计数单例 `Inventory`：类名为 `Inventory` 且具有自身类型静态单例字段与
/// `Dictionary<ItemData, Int32>` 材料计数字典实例字段。
pub fn identify_inventory_materials(model: &GameModel) -> Result<AuxiliaryType, GameError> {
    const WHAT: &str = "inventory_materials";
    let singleton = |info: &TypeInfo, fields: &[FieldInfo]| {
        only(statics(fields).filter(|f| f.type_name == info.full_name)).cloned()
    };
    let materials = |fields: &[FieldInfo]| {
        only(instances(fields).filter(|f| {
            f.type_name
                .starts_with("System.Collections.Generic.Dictionary<")
                && f.type_name.ends_with("Int32>")
        }))
        .cloned()
    };
    let (info, fields) = unique_type(model, WHAT, |info, fields| {
        info.name == "Inventory" && singleton(info, fields).is_some() && materials(fields).is_some()
    })?;
    let static_field = singleton(&info, &fields).ok_or_else(|| aux(WHAT, "缺少单例字段"))?;
    let instance_field = materials(&fields).ok_or_else(|| aux(WHAT, "缺少材料计数字典字段"))?;
    Ok(AuxiliaryType {
        what: WHAT,
        index: info.index,
        namespace: info.namespace,
        name: info.name,
        token: info.token,
        static_field: named(WHAT, &static_field)?,
        instance_field: Some(named(WHAT, &instance_field)?),
        language_field: None,
    })
}

/// 识别存档系统：唯一一个“恰有一个自身类型的静态字段（单例），并恰有一个
/// `Dictionary<string, 物品定义>` 实例字段”的类型。
pub fn identify_save_system(
    model: &GameModel,
    logical: &LogicalTypes,
) -> Result<AuxiliaryType, GameError> {
    let what = SAVE_SYSTEM;
    let definition = logical
        .get(LogicalKey::ItemDefinition)
        .ok_or_else(|| aux(what, "物品定义类型未识别"))?;
    let dictionary = dictionary_of(STRING, &model.type_info(definition)?.full_name);
    let singleton = |info: &TypeInfo, fields: &[FieldInfo]| {
        only(statics(fields).filter(|f| f.type_name == info.full_name)).cloned()
    };
    let items = |fields: &[FieldInfo]| {
        only(instances(fields).filter(|f| f.type_name == dictionary)).cloned()
    };
    let (info, fields) = unique_type(model, what, |info, fields| {
        singleton(info, fields).is_some() && items(fields).is_some()
    })?;
    let static_field = singleton(&info, &fields).ok_or_else(|| aux(what, "缺少单例字段"))?;
    let instance_field = items(&fields).ok_or_else(|| aux(what, "缺少物品字典字段"))?;
    Ok(AuxiliaryType {
        what,
        index: info.index,
        namespace: info.namespace,
        name: info.name,
        token: info.token,
        static_field: named(what, &static_field)?,
        instance_field: Some(named(what, &instance_field)?),
        language_field: None,
    })
}

/// 识别本地化管理器：唯一一个恰有一个
/// `Dictionary<string, Dictionary<string, string>>` 静态字段的类型。
pub fn identify_localization_manager(model: &GameModel) -> Result<AuxiliaryType, GameError> {
    let what = LOCALIZATION_MANAGER;
    let dictionary = dictionary_of(STRING, &dictionary_of(STRING, STRING));
    let tables =
        |fields: &[FieldInfo]| only(statics(fields).filter(|f| f.type_name == dictionary)).cloned();
    let (info, fields) = unique_type(model, what, |_, fields| tables(fields).is_some())?;
    let static_field = tables(&fields).ok_or_else(|| aux(what, "缺少语言字典字段"))?;
    let language_field = only(statics(&fields).filter(|f| f.type_name == STRING))
        .map(|f| named(what, f))
        .transpose()?;
    Ok(AuxiliaryType {
        what,
        index: info.index,
        namespace: info.namespace,
        name: info.name,
        token: info.token,
        static_field: named(what, &static_field)?,
        instance_field: None,
        language_field,
    })
}

/// 运行时的辅助类型：类型信息引用槽地址与已核对的类地址。
#[derive(Debug)]
pub struct AuxiliaryRuntime {
    ty: AuxiliaryType,
    slots: Vec<u64>,
    class: Mutex<Option<u64>>,
}

impl AuxiliaryRuntime {
    /// `slots` 为该类型的类型信息引用槽的进程地址。
    pub fn new(ty: AuxiliaryType, slots: Vec<u64>) -> Self {
        Self {
            ty,
            slots,
            class: Mutex::new(None),
        }
    }

    /// 识别出的类型。
    pub fn ty(&self) -> &AuxiliaryType {
        &self.ty
    }

    fn cached(&self) -> MutexGuard<'_, Option<u64>> {
        // 只缓存一个已核对的地址，中毒后可继续使用。
        self.class.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 运行时类地址：首次从引用槽取得并与 metadata 核对，之后复用。
    pub fn class(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        rt: &RuntimeTypes,
    ) -> Result<u64, GameError> {
        if let Some(address) = *self.cached() {
            return Ok(address);
        }
        let what = self.ty.what;
        let mut found = Vec::new();
        for &slot in &self.slots {
            let value = read_u64(mem, slot)?;
            // 未初始化的引用槽保存的是编码值（最低位为 1）。
            if value != 0 && value & 1 == 0 && !found.contains(&value) {
                found.push(value);
            }
        }
        let address = match found.as_slice() {
            [address] => *address,
            [] => return Err(aux(what, "类型信息引用槽尚未被游戏初始化")),
            _ => {
                return Err(aux(
                    what,
                    format!("类型信息引用槽给出 {} 个不同的类指针", found.len()),
                ));
            }
        };
        let class = read_class(mem, rt.offsets(), address)?;
        self.verify(&class)?;
        *self.cached() = Some(address);
        Ok(address)
    }

    /// 核对类名、命名空间、token 与所用字段的名称、偏移。
    fn verify(&self, class: &RuntimeClass) -> Result<(), GameError> {
        let ty = &self.ty;
        if class.name != ty.name || class.namespace != ty.namespace || class.token != ty.token {
            return Err(aux(
                ty.what,
                format!(
                    "运行时类 {}.{}（token 0x{:08X}）与 metadata 中的 {}.{}（token 0x{:08X}）不一致",
                    class.namespace, class.name, class.token, ty.namespace, ty.name, ty.token
                ),
            ));
        }
        let used = [
            Some(&ty.static_field),
            ty.instance_field.as_ref(),
            ty.language_field.as_ref(),
        ];
        for field in used.into_iter().flatten() {
            let runtime = class.field(&field.name).map(|f| i64::from(f.offset));
            if runtime != i64::try_from(field.offset).ok() {
                return Err(aux(
                    ty.what,
                    format!(
                        "运行时字段 {} 的偏移 {runtime:?} 与 metadata 的 {} 不一致",
                        field.name, field.offset
                    ),
                ));
            }
        }
        Ok(())
    }

    /// 静态区中 `field` 的值。
    fn static_value(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        rt: &RuntimeTypes,
        field: &NamedField,
    ) -> Result<u64, GameError> {
        let class = self.class(mem, rt)?;
        let statics = read_u64(mem, class + rt.offsets().class_static_fields)?;
        if statics == 0 {
            return Err(aux(self.ty.what, "静态区尚未初始化"));
        }
        read_u64(mem, statics + field.offset)
    }

    /// 单例对象地址（`static_field` 为自身类型的单例时使用）；已核对对象的类型。
    pub fn singleton(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        rt: &RuntimeTypes,
    ) -> Result<u64, GameError> {
        self.singleton_opt(mem, rt)?
            .ok_or_else(|| aux(self.ty.what, "单例为空（游戏可能尚未进入角色）"))
    }

    /// 同 [`Self::singleton`]，但单例字段当前为 `0`（空引用）时返回 `Ok(None)` 而不是错误。
    pub(crate) fn singleton_opt(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        rt: &RuntimeTypes,
    ) -> Result<Option<u64>, GameError> {
        let what = self.ty.what;
        let object = self.static_value(mem, rt, &self.ty.static_field)?;
        if object == 0 {
            return Ok(None);
        }
        if read_u64(mem, object + rt.offsets().object_class)? != self.class(mem, rt)? {
            return Err(aux(what, "单例对象的类型不符"));
        }
        Ok(Some(object))
    }

    /// 核对额外使用的实例字段：运行时类中同名字段的偏移必须与 metadata 一致。
    pub fn check_field(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        rt: &RuntimeTypes,
        field: &NamedField,
    ) -> Result<(), GameError> {
        let class = read_class(mem, rt.offsets(), self.class(mem, rt)?)?;
        let runtime = class.field(&field.name).map(|f| i64::from(f.offset));
        if runtime != i64::try_from(field.offset).ok() {
            return Err(aux(
                self.ty.what,
                format!(
                    "运行时字段 {} 的偏移 {runtime:?} 与 metadata 的 {} 不一致",
                    field.name, field.offset
                ),
            ));
        }
        Ok(())
    }

    fn item_dictionary(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        rt: &RuntimeTypes,
    ) -> Result<u64, GameError> {
        let items = self
            .ty
            .instance_field
            .as_ref()
            .ok_or_else(|| aux(self.ty.what, "该类型没有物品字典"))?;
        let object = self.singleton(mem, rt)?;
        read_u64(mem, object + items.offset)
    }

    /// 在存档系统的物品字典中按资源名反查物品定义对象指针；找不到返回 `Ok(None)`。
    pub fn item_object_by_asset(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        rt: &RuntimeTypes,
        asset: &str,
    ) -> Result<Option<u64>, GameError> {
        let dictionary = self.item_dictionary(mem, rt)?;
        if dictionary == 0 {
            return Ok(None);
        }
        for (key, value) in rt.dictionary_entries(mem, dictionary, MAX_ASSET_ENTRIES)? {
            if rt.string(mem, key, MAX_ASSET_CHARS).ok().as_deref() == Some(asset) {
                return Ok(Some(value));
            }
        }
        Ok(None)
    }

    /// 读取材料计数字典（`Dictionary<ItemData, Int32>`）中指定物品指针的数量（纯外部只读）。
    /// 布局常量经实机核对：`_entries` 引用在字典头后 `+0x18`，`_count` 在 `+0x20`；
    /// 条目数组元素自 `+0x20` 起，每条 24 字节（`hash/next` 8B、`key` 指针 8B、`value` Int32 4B + 4B 对齐）。
    pub fn material_count_of_item(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        rt: &RuntimeTypes,
        item_obj: u64,
    ) -> Result<Option<i64>, GameError> {
        const ENTRIES_REF_OFF: u64 = 0x18;
        const COUNT_OFF: u64 = 0x20;
        const ARRAY_DATA_OFF: u64 = 0x20;
        const ARRAY_LEN_OFF: u64 = 0x18;
        const ENTRY_STRIDE: u64 = 24;
        const ENTRY_KEY_OFF: u64 = 8;
        const ENTRY_VAL_OFF: u64 = 16;
        let field = self
            .ty
            .instance_field
            .as_ref()
            .ok_or_else(|| aux(self.ty.what, "该类型没有材料计数字典"))?;
        let object = self.singleton(mem, rt)?;
        let dict = read_u64(mem, object + field.offset)?;
        if dict == 0 || item_obj == 0 {
            return Ok(None);
        }
        let entries = read_u64(mem, dict + ENTRIES_REF_OFF)?;
        if entries == 0 {
            return Ok(None);
        }
        let count = u64::from(read_u32(mem, dict + COUNT_OFF)?);
        let arr_len = u64::from(read_u32(mem, entries + ARRAY_LEN_OFF)?);
        for i in 0..count.min(arr_len).min(65536) {
            let e = entries + ARRAY_DATA_OFF + i * ENTRY_STRIDE;
            if read_u64(mem, e + ENTRY_KEY_OFF)? == item_obj {
                let raw = read_u32(mem, e + ENTRY_VAL_OFF)?;
                return Ok(Some(i64::from(raw as i32)));
            }
        }
        Ok(None)
    }

    /// 在存档系统的物品字典中查找一个物品定义对象的资源名；找不到时返回 `None`。
    pub fn asset_of(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        rt: &RuntimeTypes,
        definition: u64,
    ) -> Result<Option<String>, GameError> {
        let dictionary = self.item_dictionary(mem, rt)?;
        if dictionary == 0 {
            return Ok(None);
        }
        for (key, value) in rt.dictionary_entries(mem, dictionary, MAX_ASSET_ENTRIES)? {
            if value == definition {
                return rt.string(mem, key, MAX_ASSET_CHARS).map(Some);
            }
        }
        Ok(None)
    }

    /// 读取存档系统的物品字典，返回“物品定义对象地址 → 资源名”；字典为空时返回空表。
    pub fn read_item_assets(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        rt: &RuntimeTypes,
    ) -> Result<HashMap<u64, String>, GameError> {
        let dictionary = self.item_dictionary(mem, rt)?;
        if dictionary == 0 {
            return Ok(HashMap::new());
        }
        let mut out = HashMap::new();
        for (key, value) in rt.dictionary_entries(mem, dictionary, MAX_ASSET_ENTRIES)? {
            if let Entry::Vacant(slot) = out.entry(value) {
                slot.insert(rt.string(mem, key, MAX_ASSET_CHARS)?);
            }
        }
        Ok(out)
    }

    /// 读取本地化管理器的全部语言表与当前语言（若可读）。
    pub fn read_localization(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        rt: &RuntimeTypes,
    ) -> Result<(LocalizationTable, Option<String>), GameError> {
        let what = self.ty.what;
        let dictionary = self.static_value(mem, rt, &self.ty.static_field)?;
        if dictionary == 0 {
            return Err(aux(what, "语言字典尚未创建"));
        }
        let mut languages = Vec::new();
        let mut total_bytes = 0usize;
        for (language, table) in rt.dictionary_entries(mem, dictionary, MAX_LANGUAGES)? {
            let language = rt.string(mem, language, MAX_ASSET_CHARS)?;
            total_bytes = total_bytes.saturating_add(language.len());
            if total_bytes > MAX_LOCALIZATION_BYTES {
                return Err(aux(what, "本地化文本总字节数超出安全上限"));
            }
            let mut texts = Vec::new();
            for (key, text) in rt.dictionary_entries(mem, table, MAX_TEXTS)? {
                let k = rt.string(mem, key, MAX_ASSET_CHARS)?;
                let v = rt.string(mem, text, MAX_TEXT_CHARS)?;
                total_bytes = total_bytes.saturating_add(k.len()).saturating_add(v.len());
                if total_bytes > MAX_LOCALIZATION_BYTES {
                    return Err(aux(what, "本地化文本总字节数超出安全上限"));
                }
                texts.push((k, v));
            }
            languages.push((language, texts));
        }
        if languages.is_empty() {
            return Err(aux(what, "语言字典为空"));
        }
        let current = match &self.ty.language_field {
            Some(field) => match self.static_value(mem, rt, field)? {
                0 => None,
                text => Some(rt.string(mem, text, MAX_ASSET_CHARS)?),
            },
            None => None,
        };
        Ok((LocalizationTable::from_languages(languages), current))
    }
}

#[cfg(test)]
mod tests;
