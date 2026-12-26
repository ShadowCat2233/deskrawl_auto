//! 角色装备与基础信息的只读读取（M11a，`docs/m11a-spec.md` 第 2 节）。
//!
//! 按未混淆的类型名在 metadata 中取得 `EquipmentManager`、`GameManager`、`PlayerData` 与
//! `HeroData`；运行时类经类型信息引用槽或对象类指针取得，并核对类名、命名空间、token 与所用
//! 字段的偏移。已穿戴槽位来自 `EquipmentManager` 的两个以 `EquipSlotId` 为键的字典，装备实例
//! 经物品注册表按 uid 查找（与背包快照同一套 `InstancePlan` / `AffixPlan`）。
//!
//! 不做任何写入；读不到的部分为 `None`（或空槽位）并记入 `issues`。

use std::collections::HashMap;

use deskrawl_core::{Affix, Instance, InstanceState, ItemDef};
use serde::Serialize;

use crate::auxiliary::{
    AuxiliaryRuntime, AuxiliaryType, NamedField, aux, instances, named, only, statics,
};
use crate::error::GameError;
use crate::identify::LogicalKey;
use crate::il2cpp::{RuntimeClass, read_class};
use crate::model::{EnumConstant, FieldInfo, GameModel};
use crate::obscured;
use crate::plan::{InstancePlan, Scalar};
use crate::process::{MemoryReader, read_bytes, read_u32, read_u64};
use crate::runtime::RuntimeTypes;

const EQUIPMENT: &str = "装备管理器";
const MANAGER: &str = "游戏管理器";
const PLAYER_DATA: &str = "玩家数据";
const HERO_DATA: &str = "英雄数据";

const MAX_DICT_ENTRIES: u64 = 4096;
const MAX_STRING_CHARS: u64 = 256;
const MAX_ARRAY_LEN: u64 = 4096;
const MAX_REGISTRY_ENTRIES: u64 = 100_000;

/// 角色已穿戴装备与基础信息。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct CharacterEquipment {
    /// 当前英雄职业（`HeroClass` 位标志的数值）。
    pub hero_class: Option<i32>,
    /// 主属性枚举值（`PrimaryStat`）。
    pub primary_stat: Option<i32>,
    /// 主属性常量名（如 `Strength`）。
    pub primary_stat_name: Option<String>,
    /// 玩家等级（`PlayerData.Level`，ObscuredInt 解码）。
    pub level: Option<i32>,
    /// 玩家当前金币（`PlayerData.Gold`，ObscuredInt 解码；读取失败为 None）。
    pub gold: Option<i64>,
    /// 最大生命。
    pub max_hp: Option<i64>,
    /// 当前生命。
    pub current_hp: Option<i64>,
    /// 最大法力。
    pub max_mana: Option<i64>,
    /// 当前法力。
    pub current_mana: Option<i64>,
    /// 13 个装备槽位（按 `AllSlots` 顺序，含空槽）。
    pub slots: Vec<EquippedSlot>,
    /// 读取问题（按部分记录，不影响其它部分）。
    pub issues: Vec<String>,
}

/// 一个已穿戴（或空）的装备槽位。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EquippedSlot {
    /// `EquipSlotId` 常量名（`Weapon`…`Back`、`Minion`）。
    pub slot: String,
    /// `EquipSlotId` 枚举值。
    pub slot_value: i32,
    /// 已穿戴物品的唯一 ID。
    pub uid: Option<String>,
    /// 物品定义；空槽为 `None`。
    pub item: Option<ItemDef>,
    /// 装备实例状态。
    pub instance: InstanceState,
}

#[derive(Debug)]
struct EquipmentMeta {
    ty: AuxiliaryType,
    odv: NamedField,
    odw: NamedField,
    all_slots: NamedField,
    slot_constants: Vec<EnumConstant>,
}

#[derive(Debug)]
struct HeroMeta {
    namespace: String,
    name: String,
    token: u32,
    hero_class: NamedField,
    primary_stat: NamedField,
    primary_constants: Vec<EnumConstant>,
}

#[derive(Debug)]
struct ManagerMeta {
    ty: AuxiliaryType,
    hero: NamedField,
    hero_meta: Result<HeroMeta, String>,
}

/// （等级、金币、最大生命、当前生命、最大法力、当前法力）。
type PlayerBasics = (i32, Option<i64>, i64, i64, i64, i64);

#[derive(Debug)]
struct PlayerMeta {
    ty: AuxiliaryType,
    level: NamedField,
    gold: Option<NamedField>,
    max_hp: NamedField,
    current_hp: NamedField,
    max_mana: NamedField,
    current_mana: NamedField,
}

/// metadata 阶段识别出的角色相关类型；连接时据此取得类型信息引用槽。
#[derive(Debug)]
pub(crate) struct CharacterTypes {
    equipment: Result<EquipmentMeta, String>,
    manager: Result<ManagerMeta, String>,
    player: Result<PlayerMeta, String>,
}

/// 运行时读取所需的已定位类型。
#[derive(Debug)]
pub(crate) struct CharacterRuntime {
    equipment: Result<(AuxiliaryRuntime, EquipmentMeta), String>,
    manager: Result<(AuxiliaryRuntime, ManagerMeta), String>,
    player: Result<(AuxiliaryRuntime, PlayerMeta), String>,
}

fn reason(err: GameError) -> String {
    match err {
        GameError::AuxiliaryType { what, reason } => format!("{what}：{reason}"),
        other => other.to_string(),
    }
}

fn invalid(reason: impl Into<String>) -> GameError {
    GameError::InvalidObject {
        reason: reason.into(),
    }
}

fn unique_named(model: &GameModel, what: &'static str, name: &str) -> Result<u32, GameError> {
    match model.metadata().find_types("", name)?.as_slice() {
        [one] => Ok(*one),
        other => Err(aux(
            what,
            format!(
                "metadata 中名为 {name} 的类型有 {} 个（应恰好 1 个）",
                other.len()
            ),
        )),
    }
}

fn aux_type(
    model: &GameModel,
    what: &'static str,
    index: u32,
    static_field: &FieldInfo,
) -> Result<AuxiliaryType, GameError> {
    let info = model.type_info(index)?;
    Ok(AuxiliaryType {
        what,
        index,
        namespace: info.namespace,
        name: info.name,
        token: info.token,
        static_field: named(what, static_field)?,
        instance_field: None,
        language_field: None,
    })
}

/// 静态字段中类型为类型自身的单例字段。
fn singleton_field<'a>(
    fields: &'a [FieldInfo],
    full_name: &str,
) -> Result<&'a FieldInfo, GameError> {
    only(statics(fields).filter(|f| f.type_name == full_name))
        .ok_or_else(|| aux(EQUIPMENT, "没有唯一的自身类型静态字段（单例）"))
}

fn instance_named(
    fields: &[FieldInfo],
    what: &'static str,
    name: &str,
) -> Result<NamedField, GameError> {
    let field = only(instances(fields).filter(|f| f.name == name))
        .ok_or_else(|| aux(what, format!("没有唯一的实例字段 {name}")))?;
    named(what, field)
}

fn enum_constants_of_field(
    model: &GameModel,
    field: &FieldInfo,
    what: &'static str,
) -> Result<Vec<EnumConstant>, GameError> {
    let ty = model.il2cpp_type(field.type_index)?;
    let def = model
        .type_definition_of(&ty)?
        .ok_or_else(|| aux(what, format!("字段 {} 的类型不是枚举", field.name)))?;
    let info = model.type_info(def)?;
    if !info.is_enum {
        return Err(aux(what, format!("字段 {} 的类型不是枚举", field.name)));
    }
    model.enum_constants(def)
}

fn identify_equipment(model: &GameModel) -> Result<EquipmentMeta, GameError> {
    let index = unique_named(model, EQUIPMENT, "EquipmentManager")?;
    let info = model.type_info(index)?;
    let fields = model.fields(index)?;
    let singleton = singleton_field(&fields, &info.full_name)?;
    let all_slots = only(statics(&fields).filter(|f| f.name == "AllSlots"))
        .ok_or_else(|| aux(EQUIPMENT, "没有静态字段 AllSlots"))?;
    let all_slots_named = named(EQUIPMENT, all_slots)?;
    let slot_constants = {
        let element = all_slots
            .type_name
            .strip_suffix("[]")
            .ok_or_else(|| aux(EQUIPMENT, "AllSlots 不是数组"))?;
        match model.metadata().find_types("", element)?.as_slice() {
            [one] => model.enum_constants(*one)?,
            _ => return Err(aux(EQUIPMENT, format!("找不到槽位枚举类型 {element}"))),
        }
    };
    Ok(EquipmentMeta {
        ty: aux_type(model, EQUIPMENT, index, singleton)?,
        odv: instance_named(&fields, EQUIPMENT, "odv")?,
        odw: instance_named(&fields, EQUIPMENT, "odw")?,
        all_slots: all_slots_named,
        slot_constants,
    })
}

fn identify_manager(model: &GameModel) -> Result<ManagerMeta, GameError> {
    let index = unique_named(model, MANAGER, "GameManager")?;
    let info = model.type_info(index)?;
    let fields = model.fields(index)?;
    let singleton = singleton_field(&fields, &info.full_name)?;
    let hero_field = only(instances(&fields).filter(|f| f.type_name == "HeroData"))
        .ok_or_else(|| aux(MANAGER, "没有唯一的 HeroData 类型实例字段（当前英雄）"))?;
    let hero = named(MANAGER, hero_field)?;
    let hero_meta = (|| -> Result<HeroMeta, GameError> {
        let hero_index = unique_named(model, HERO_DATA, "HeroData")?;
        let hero_info = model.type_info(hero_index)?;
        let hero_fields = model.fields(hero_index)?;
        let class_field = only(instances(&hero_fields).filter(|f| f.name == "Class"))
            .ok_or_else(|| aux(HERO_DATA, "没有实例字段 Class"))?;
        let primary_field = only(instances(&hero_fields).filter(|f| f.name == "PrimaryStat"))
            .ok_or_else(|| aux(HERO_DATA, "没有实例字段 PrimaryStat"))?;
        Ok(HeroMeta {
            namespace: hero_info.namespace,
            name: hero_info.name,
            token: hero_info.token,
            hero_class: named(HERO_DATA, class_field)?,
            primary_stat: named(HERO_DATA, primary_field)?,
            primary_constants: enum_constants_of_field(model, primary_field, HERO_DATA)?,
        })
    })()
    .map_err(reason);
    Ok(ManagerMeta {
        ty: aux_type(model, MANAGER, index, singleton)?,
        hero,
        hero_meta,
    })
}

fn identify_player(model: &GameModel) -> Result<PlayerMeta, GameError> {
    let index = unique_named(model, PLAYER_DATA, "PlayerData")?;
    let info = model.type_info(index)?;
    let fields = model.fields(index)?;
    let singleton = singleton_field(&fields, &info.full_name)?;
    Ok(PlayerMeta {
        ty: aux_type(model, PLAYER_DATA, index, singleton)?,
        level: instance_named(&fields, PLAYER_DATA, "Level")?,
        gold: instance_named(&fields, PLAYER_DATA, "Gold").ok(),
        max_hp: instance_named(&fields, PLAYER_DATA, "MaxHP")?,
        current_hp: instance_named(&fields, PLAYER_DATA, "CurrentHP")?,
        max_mana: instance_named(&fields, PLAYER_DATA, "MaxMana")?,
        current_mana: instance_named(&fields, PLAYER_DATA, "CurrentMana")?,
    })
}

/// 在 metadata 中识别全部需要的类型（失败的部分只记录原因）。
pub(crate) fn identify(model: &GameModel) -> CharacterTypes {
    CharacterTypes::identify(model)
}

impl CharacterTypes {
    /// 在 metadata 中识别全部需要的类型（失败的部分只记录原因）。
    pub(crate) fn identify(model: &GameModel) -> Self {
        Self {
            equipment: identify_equipment(model).map_err(reason),
            manager: identify_manager(model).map_err(reason),
            player: identify_player(model).map_err(reason),
        }
    }

    /// 需要类型信息引用槽的 metadata 类型定义索引。
    pub(crate) fn indices(&self) -> Vec<u32> {
        let mut out = Vec::new();
        if let Ok(meta) = &self.equipment {
            out.push(meta.ty.index);
        }
        if let Ok(meta) = &self.manager {
            out.push(meta.ty.index);
        }
        if let Ok(meta) = &self.player {
            out.push(meta.ty.index);
        }
        out
    }

    /// 用引用槽地址构造运行时读取器。
    pub(crate) fn into_runtime(
        self,
        addresses: impl Fn(u32) -> Option<Vec<u64>>,
    ) -> CharacterRuntime {
        let runtime = |result: Result<AuxiliaryType, String>| -> Result<AuxiliaryRuntime, String> {
            let ty = result?;
            match addresses(ty.index) {
                Some(slots) => Ok(AuxiliaryRuntime::new(ty, slots)),
                None => Err(format!(
                    "{}：GameAssembly.dll 中没有类型信息引用槽",
                    ty.what
                )),
            }
        };
        let equipment = self
            .equipment
            .and_then(|meta| Ok((runtime(Ok(meta.ty.clone()))?, meta)));
        let manager = self
            .manager
            .and_then(|meta| Ok((runtime(Ok(meta.ty.clone()))?, meta)));
        let player = self
            .player
            .and_then(|meta| Ok((runtime(Ok(meta.ty.clone()))?, meta)));
        CharacterRuntime {
            equipment,
            manager,
            player,
        }
    }
}

fn check_fields(
    what: &'static str,
    class: &RuntimeClass,
    fields: &[&NamedField],
) -> Result<(), GameError> {
    for field in fields {
        let runtime = class.field(&field.name).map(|f| i64::from(f.offset));
        if runtime != i64::try_from(field.offset).ok() {
            return Err(aux(
                what,
                format!(
                    "运行时字段 {} 的偏移 {runtime:?} 与 metadata 的 {} 不一致",
                    field.name, field.offset
                ),
            ));
        }
    }
    Ok(())
}

fn offset_u64(offset: i32) -> Result<u64, GameError> {
    u64::try_from(offset).map_err(|_| invalid("字段偏移为负"))
}

fn offset_usize(offset: u64) -> Result<usize, GameError> {
    usize::try_from(offset).map_err(|_| invalid("偏移超出地址空间"))
}

fn le_word(bytes: &[u8], at: usize) -> Option<u64> {
    let raw = bytes.get(at..at + 8)?;
    let mut b = [0u8; 8];
    b.copy_from_slice(raw);
    Some(u64::from_le_bytes(b))
}

fn scalar(plan: Scalar, bytes: &[u8]) -> Result<i64, GameError> {
    plan.read(bytes).ok_or_else(|| invalid("对象字节长度不足"))
}

/// `Dictionary<枚举, 引用>` 的全部有效条目 `(键, 值对象)`；`_count` 为 0 时返回空表。
fn enum_dict(
    mem: &(impl MemoryReader + ?Sized),
    rt: &RuntimeTypes,
    dictionary: u64,
) -> Result<Vec<(i32, u64)>, GameError> {
    if dictionary == 0 {
        return Ok(Vec::new());
    }
    let offsets = rt.offsets();
    let class = read_class(
        mem,
        offsets,
        read_u64(mem, dictionary + offsets.object_class)?,
    )?;
    let count_field = class
        .field("_count")
        .ok_or_else(|| invalid("字典没有 _count 字段"))?;
    let count = u64::from(read_u32(mem, dictionary + offset_u64(count_field.offset)?)?);
    if count == 0 {
        return Ok(Vec::new());
    }
    if count > MAX_DICT_ENTRIES {
        return Err(invalid("字典条目数超过上限"));
    }
    let layout = rt.dictionary_layout(mem, dictionary)?;
    let entries_addr = dictionary
        .checked_add(layout.entries)
        .ok_or_else(|| invalid("字典条目字段地址溢出"))?;
    let entries = read_u64(mem, entries_addr)?;
    if entries == 0 {
        return Ok(Vec::new());
    }
    let entries_class_addr = entries
        .checked_add(offsets.object_class)
        .ok_or_else(|| invalid("字典条目数组类地址溢出"))?;
    if read_u64(mem, entries_class_addr)? != layout.entries_class {
        return Err(invalid("字典条目数组类与预期不符"));
    }
    let array_len_addr = entries
        .checked_add(offsets.array_length)
        .ok_or_else(|| invalid("字典条目数组长度地址溢出"))?;
    let array_len = read_u64(mem, array_len_addr)?;
    if count > array_len {
        return Err(invalid("字典条目数超出数组长度"));
    }
    let data_addr = entries
        .checked_add(offsets.array_data)
        .ok_or_else(|| invalid("字典条目数据地址溢出"))?;
    let data_len = count
        .checked_mul(layout.stride)
        .ok_or_else(|| invalid("字典条目总字节数溢出"))?;
    let data = read_bytes(mem, data_addr, data_len)?;
    let stride = usize::try_from(layout.stride).map_err(|_| invalid("字典条目步长无效"))?;
    let key_at = usize::try_from(layout.key).map_err(|_| invalid("字典键偏移无效"))?;
    let value_at = usize::try_from(layout.value).map_err(|_| invalid("字典值偏移无效"))?;
    let mut out = Vec::new();
    for chunk in data.chunks_exact(stride) {
        let Some(key_bytes) = chunk.get(key_at..key_at + 4) else {
            continue;
        };
        let key = i32::from_le_bytes([key_bytes[0], key_bytes[1], key_bytes[2], key_bytes[3]]);
        let Some(value) = le_word(chunk, value_at) else {
            continue;
        };
        if value != 0 {
            out.push((key, value));
        }
    }
    Ok(out)
}

/// 物品注册表：物品唯一 ID → 装备实例对象。
fn registry_map(
    mem: &(impl MemoryReader + ?Sized),
    rt: &RuntimeTypes,
) -> Result<HashMap<String, u64>, GameError> {
    let Some(class) = rt.class_of(LogicalKey::ItemRegistry) else {
        return Err(invalid("物品注册表类未定位"));
    };
    let statics = read_u64(mem, class + rt.offsets().class_static_fields)?;
    if statics == 0 {
        return Err(invalid("物品注册表静态区为空"));
    }
    let dictionary = read_u64(mem, statics + rt.plan().registry.dictionary)?;
    if dictionary == 0 {
        return Err(invalid("物品注册表字典为空"));
    }
    let mut map = HashMap::new();
    for (key, value) in rt.dictionary_entries(mem, dictionary, MAX_REGISTRY_ENTRIES)? {
        if let Ok(uid) = rt.string(mem, key, MAX_STRING_CHARS) {
            map.insert(uid, value);
        }
    }
    Ok(map)
}

/// 读取一个装备实例（`GeneratedItemData`）与它的词条。
fn read_instance(
    mem: &(impl MemoryReader + ?Sized),
    rt: &RuntimeTypes,
    object: u64,
) -> Result<Instance, GameError> {
    let offsets = rt.offsets();
    let plan: &InstancePlan = &rt.plan().instance;
    let affix = &rt.plan().affix;
    let bytes = read_bytes(mem, object, plan.size)?;
    let class = le_word(&bytes, offset_usize(offsets.object_class)?)
        .ok_or_else(|| invalid("装备实例字节不足"))?;
    if !rt.is_class(mem, LogicalKey::ItemInstance, class)? {
        return Err(invalid("对象不是装备实例"));
    }
    let mut affixes = Vec::new();
    let modifiers = le_word(&bytes, offset_usize(plan.modifiers)?).unwrap_or(0);
    if modifiers != 0 {
        let (array_class, len) = {
            let len = read_u64(mem, modifiers + offsets.array_length)?;
            if len > MAX_ARRAY_LEN {
                return Err(invalid("词条数组长度超过上限"));
            }
            (
                read_class(
                    mem,
                    offsets,
                    read_u64(mem, modifiers + offsets.object_class)?,
                )?,
                len,
            )
        };
        if !rt.is_class(mem, LogicalKey::Affix, array_class.element_class)? {
            return Err(invalid("词条数组的元素类型不符"));
        }
        let data = read_bytes(mem, modifiers + offsets.array_data, len * affix.stride)?;
        for raw in
            data.chunks_exact(usize::try_from(affix.stride).map_err(|_| invalid("词条步长无效"))?)
        {
            let value = match raw.get(offset_usize(affix.value)?..) {
                Some(tail) => match obscured::decode_raw(tail, &affix.obscured) {
                    Some(Ok(v)) => Some(v),
                    _ => None,
                },
                None => None,
            };
            affixes.push(Affix {
                stat: i32::try_from(scalar(affix.stat, raw)?)
                    .map_err(|_| invalid("词条属性值越界"))?,
                kind: i32::try_from(scalar(affix.kind, raw)?)
                    .map_err(|_| invalid("词条类型值越界"))?,
                value,
            });
        }
    }
    Ok(Instance {
        item_level: i32::try_from(scalar(plan.item_level, &bytes)?)
            .map_err(|_| invalid("装备等级越界"))?,
        rarity: i32::try_from(scalar(plan.rarity, &bytes)?).map_err(|_| invalid("品质越界"))?,
        locked: scalar(plan.locked, &bytes)? != 0,
        affixes,
        upgrade_level: plan
            .upgrade_level
            .map(|s| scalar(s, &bytes))
            .transpose()?
            .map(|v| i32::try_from(v).unwrap_or(i32::MAX)),
        is_ancient: plan
            .is_ancient
            .map(|s| scalar(s, &bytes))
            .transpose()?
            .map(|v| v != 0),
        is_black_mist: plan
            .is_black_mist
            .map(|s| scalar(s, &bytes))
            .transpose()?
            .map(|v| v != 0),
    })
}

fn slot_name(constants: &[EnumConstant], value: i32) -> String {
    constants
        .iter()
        .find(|c| c.value == i64::from(value))
        .map_or_else(|| value.to_string(), |c| c.name.clone())
}

struct Reader<'a, M: MemoryReader + ?Sized> {
    mem: &'a M,
    rt: &'a RuntimeTypes,
    save: Option<&'a AuxiliaryRuntime>,
}

impl<M: MemoryReader + ?Sized> Reader<'_, M> {
    fn class_at(&self, address: u64) -> Result<RuntimeClass, GameError> {
        read_class(self.mem, self.rt.offsets(), address)
    }

    fn read_equipment(
        &self,
        runtime: &AuxiliaryRuntime,
        meta: &EquipmentMeta,
    ) -> Result<Vec<EquippedSlot>, GameError> {
        let object = runtime.singleton(self.mem, self.rt)?;
        let class = self.class_at(runtime.class(self.mem, self.rt)?)?;
        check_fields(EQUIPMENT, &class, &[&meta.odv, &meta.odw])?;
        let plan = &self.rt.plan().definition;
        let offsets = self.rt.offsets();

        let odv = read_u64(self.mem, object + meta.odv.offset)?;
        let odw = read_u64(self.mem, object + meta.odw.offset)?;
        let items: HashMap<i32, u64> = enum_dict(self.mem, self.rt, odv)?.into_iter().collect();
        let mut uids: HashMap<i32, String> = HashMap::new();
        for (slot, string) in enum_dict(self.mem, self.rt, odw)? {
            if let Ok(text) = self.rt.string(self.mem, string, MAX_STRING_CHARS) {
                uids.insert(slot, text);
            }
        }
        let all_slots = read_u64(self.mem, class.static_fields + meta.all_slots.offset)?;
        if all_slots == 0 {
            return Err(invalid("装备槽位表 AllSlots 为空"));
        }
        let len = read_u64(self.mem, all_slots + offsets.array_length)?;
        if len > MAX_ARRAY_LEN {
            return Err(invalid("装备槽位表长度超过上限"));
        }
        let data = read_bytes(self.mem, all_slots + offsets.array_data, len * 4)?;
        let mut registry: Option<HashMap<String, u64>> = None;
        let mut out = Vec::new();
        for raw in data.as_chunks::<4>().0 {
            let value = i32::from_le_bytes(*raw);
            let slot = slot_name(&meta.slot_constants, value);
            let Some(&item_object) = items.get(&value) else {
                out.push(EquippedSlot {
                    slot,
                    slot_value: value,
                    uid: None,
                    item: None,
                    instance: InstanceState::None,
                });
                continue;
            };
            let class_ptr = read_u64(self.mem, item_object + offsets.object_class)?;
            if !self
                .rt
                .is_class_or_derived(self.mem, LogicalKey::ItemDefinition, class_ptr)?
            {
                return Err(invalid("已穿戴槽位的物品定义类型不符"));
            }
            let bytes = read_bytes(self.mem, item_object, plan.size)?;
            let asset = match self.save {
                Some(save) => save.asset_of(self.mem, self.rt, item_object).ok().flatten(),
                None => None,
            };
            let item = ItemDef {
                asset,
                item_type: i32::try_from(scalar(plan.item_type, &bytes)?)
                    .map_err(|_| invalid("物品类型越界"))?,
                equip_slot: i32::try_from(scalar(plan.equip_slot, &bytes)?)
                    .map_err(|_| invalid("装备部位越界"))?,
                base_rarity: i32::try_from(scalar(plan.base_rarity, &bytes)?)
                    .map_err(|_| invalid("品质越界"))?,
                class_mask: i32::try_from(scalar(plan.class_mask, &bytes)?)
                    .map_err(|_| invalid("职业掩码越界"))?,
                max_stack: i32::try_from(scalar(plan.max_stack, &bytes)?)
                    .map_err(|_| invalid("堆叠上限越界"))?,
            };
            let uid = uids.get(&value).cloned();
            let instance = match uid.as_deref() {
                None | Some("") => InstanceState::None,
                Some(uid) => {
                    if registry.is_none() {
                        registry = Some(registry_map(self.mem, self.rt)?);
                    }
                    match registry.as_ref().and_then(|map| map.get(uid)) {
                        Some(&ptr) => {
                            InstanceState::Present(read_instance(self.mem, self.rt, ptr)?)
                        }
                        None => InstanceState::Missing,
                    }
                }
            };
            out.push(EquippedSlot {
                slot,
                slot_value: value,
                uid,
                item: Some(item),
                instance,
            });
        }
        Ok(out)
    }

    fn read_hero(
        &self,
        runtime: &AuxiliaryRuntime,
        meta: &ManagerMeta,
    ) -> Result<(i32, i32, Option<String>), GameError> {
        let hero_meta = meta
            .hero_meta
            .as_ref()
            .map_err(|r| aux(HERO_DATA, r.clone()))?;
        let object = runtime.singleton(self.mem, self.rt)?;
        let class = self.class_at(runtime.class(self.mem, self.rt)?)?;
        check_fields(MANAGER, &class, &[&meta.hero])?;
        let hero = read_u64(self.mem, object + meta.hero.offset)?;
        if hero == 0 {
            return Err(invalid("当前英雄引用为空"));
        }
        let hero_class_ptr = read_u64(self.mem, hero + self.rt.offsets().object_class)?;
        let hero_class = self.class_at(hero_class_ptr)?;
        if hero_class.name != hero_meta.name
            || hero_class.namespace != hero_meta.namespace
            || hero_class.token != hero_meta.token
        {
            return Err(invalid("当前英雄对象的类型与 HeroData 不一致"));
        }
        check_fields(
            HERO_DATA,
            &hero_class,
            &[&hero_meta.hero_class, &hero_meta.primary_stat],
        )?;
        let class_value = read_u32(self.mem, hero + hero_meta.hero_class.offset)? as i32;
        let primary_value = read_u32(self.mem, hero + hero_meta.primary_stat.offset)? as i32;
        let primary_name = hero_meta
            .primary_constants
            .iter()
            .find(|c| c.value == i64::from(primary_value))
            .map(|c| c.name.clone());
        Ok((class_value, primary_value, primary_name))
    }

    fn read_player(
        &self,
        runtime: &AuxiliaryRuntime,
        meta: &PlayerMeta,
    ) -> Result<PlayerBasics, GameError> {
        let object = runtime.singleton(self.mem, self.rt)?;
        let class = self.class_at(runtime.class(self.mem, self.rt)?)?;
        let fields_to_check: Vec<&NamedField> = std::iter::once(&meta.level)
            .chain(meta.gold.iter())
            .chain([
                &meta.max_hp,
                &meta.current_hp,
                &meta.max_mana,
                &meta.current_mana,
            ])
            .collect();
        check_fields(PLAYER_DATA, &class, &fields_to_check)?;
        let level_raw = read_bytes(self.mem, object + meta.level.offset, 16)?;
        let hash = u32::from_le_bytes([level_raw[0], level_raw[1], level_raw[2], level_raw[3]]);
        let hidden = u32::from_le_bytes([level_raw[4], level_raw[5], level_raw[6], level_raw[7]]);
        let key = u32::from_le_bytes([level_raw[8], level_raw[9], level_raw[10], level_raw[11]]);
        let level = obscured::decode_int(hash, hidden, key)
            .map_err(|_| invalid("玩家等级完整性校验失败"))?;
        let read_long = |field: &NamedField| -> Result<i64, GameError> {
            let raw = read_bytes(self.mem, object + field.offset, 8)?;
            Ok(i64::from_le_bytes([
                raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
            ]))
        };
        let gold = match &meta.gold {
            Some(f) => {
                let raw = read_bytes(self.mem, object + f.offset, 16)?;
                let h = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
                let hid = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
                let k = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
                let decoded = obscured::decode_int(h, hid, k)
                    .map_err(|_| invalid("玩家金币完整性校验失败"))?;
                Some(i64::from(decoded))
            }
            None => None,
        };
        Ok((
            level,
            gold,
            read_long(&meta.max_hp)?,
            read_long(&meta.current_hp)?,
            read_long(&meta.max_mana)?,
            read_long(&meta.current_mana)?,
        ))
    }
}

impl CharacterRuntime {
    /// 读取角色装备与基础信息。各部分独立读取，失败的部分记入 `issues`。
    pub(crate) fn read(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        rt: &RuntimeTypes,
        save: Option<&AuxiliaryRuntime>,
    ) -> CharacterEquipment {
        let reader = Reader { mem, rt, save };
        let mut out = CharacterEquipment::default();
        match &self.manager {
            Ok((runtime, meta)) => match reader.read_hero(runtime, meta) {
                Ok((hero_class, primary_stat, primary_stat_name)) => {
                    out.hero_class = Some(hero_class);
                    out.primary_stat = Some(primary_stat);
                    out.primary_stat_name = primary_stat_name;
                }
                Err(err) => out.issues.push(reason(err)),
            },
            Err(err) => out.issues.push(err.clone()),
        }
        match &self.player {
            Ok((runtime, meta)) => match reader.read_player(runtime, meta) {
                Ok((level, gold, max_hp, current_hp, max_mana, current_mana)) => {
                    out.level = Some(level);
                    out.gold = gold;
                    out.max_hp = Some(max_hp);
                    out.current_hp = Some(current_hp);
                    out.max_mana = Some(max_mana);
                    out.current_mana = Some(current_mana);
                }
                Err(err) => out.issues.push(reason(err)),
            },
            Err(err) => out.issues.push(err.clone()),
        }
        match &self.equipment {
            Ok((runtime, meta)) => match reader.read_equipment(runtime, meta) {
                Ok(slots) => out.slots = slots,
                Err(err) => out.issues.push(reason(err)),
            },
            Err(err) => out.issues.push(err.clone()),
        }
        out
    }
}
