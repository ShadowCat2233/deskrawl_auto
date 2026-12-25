//! 托管模式用的只读游戏状态（`docs/managed-spike.md` 第 2.3 节、`docs/managed-spec.md`）。
//!
//! 类按类名在 metadata 中唯一取得；单例经类型信息引用槽取得运行时类，子对象经对象的类指针取得，
//! 都核对类名、命名空间、token 与所用字段的运行时偏移。枚举字段按枚举常量名识别。不含面板状态
//! 与波次进度（预研结论：没有可靠的托管信号）。每一部分独立读取，失败只记入 `issues`。

use std::collections::BTreeMap;

use serde::Serialize;

use crate::auxiliary::{
    AuxiliaryRuntime, AuxiliaryType, NamedField, aux, instances, named, only, statics,
};
use crate::error::GameError;
use crate::il2cpp::{RuntimeClass, read_class};
use crate::model::{EnumConstant, FieldInfo, GameModel};
use crate::process::{MemoryReader, read_bytes, read_u32, read_u64};
use crate::runtime::RuntimeTypes;
use crate::write::{read_int, scalar_size};

const GAME_MANAGER: &str = "游戏管理器";
const AREA_MANAGER: &str = "区域管理器";
const AUTOMATION: &str = "马车自动化";
const COMPLETION: &str = "地图完成界面";
const PLAYER: &str = "玩家战斗控制器";
const CARRIAGE: &str = "马车";
const RUN_PLAN: &str = "本局计划";

const LIST: &str = "System.Collections.Generic.List";
const DICTIONARY: &str = "System.Collections.Generic.Dictionary";
const BOOLEAN: &str = "System.Boolean";
const MAX_DICTIONARY_ENTRIES: u64 = 256;

/// 只读游戏状态。读不到的部分为 `None`，原因在 `issues` 中。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct GameStatus {
    /// 游戏状态枚举常量名（如 `MainMenu`、`Playing`）。
    pub game_state: Option<String>,
    /// 当前区域枚举常量名（如 `Combat`、`Town`、`Fishing`）。
    pub area: Option<String>,
    /// 是否有当前地图。
    pub map_loaded: Option<bool>,
    /// 是否有本局计划（局进行中）。
    pub run_active: Option<bool>,
    /// 本局计划的波次数。
    pub waves: Option<u64>,
    /// 场上敌人数。
    pub enemies: Option<i64>,
    /// 地面掉落物数。
    pub ground_drops: Option<i64>,
    /// 玩家状态枚举常量名。
    pub player: Option<String>,
    /// 马车容量字段。
    pub carriage_capacity: Option<i64>,
    /// 马车上掉落物条目数（两个列表之和）。
    pub carriage_items: Option<i64>,
    /// 马车自动化设置。
    pub automation: Option<CarriageAutomation>,
    /// 地图完成界面是否显示（界面类的静态布尔字段之一为真）。
    pub completion_shown: Option<bool>,
    /// 读取问题（中文，不含地址）。
    pub issues: Vec<String>,
}

/// 马车自动化：按键枚举分组的“键 → 处理方式”与开关，均为枚举常量名或字段名。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CarriageAutomation {
    /// 键类型名 → （键常量名 → 处理方式常量名）。
    pub tables: BTreeMap<String, BTreeMap<String, String>>,
    /// 布尔字段名 → 值。
    pub toggles: BTreeMap<String, bool>,
}

/// 一个枚举实例字段。
#[derive(Debug, Clone, PartialEq, Eq)]
struct EnumField {
    field: NamedField,
    size: u8,
    constants: Vec<EnumConstant>,
}

impl EnumField {
    fn name_of(&self, value: i64) -> String {
        self.constants
            .iter()
            .find(|c| c.value == value)
            .map_or_else(|| value.to_string(), |c| c.name.clone())
    }
}

/// 经对象类指针核对的子对象类型。
#[derive(Debug, Clone, PartialEq, Eq)]
struct ChildType {
    what: &'static str,
    name: String,
    namespace: String,
    token: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Player {
    ty: ChildType,
    reference: NamedField,
    state: EnumField,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Carriage {
    ty: ChildType,
    reference: NamedField,
    capacity: NamedField,
    piles: Vec<NamedField>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Plan {
    ty: ChildType,
    waves: NamedField,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ManagerParts {
    state: EnumField,
    map: NamedField,
    plan: NamedField,
    enemies: NamedField,
    drops: NamedField,
    plan_type: Result<Plan, String>,
    player: Result<Player, String>,
    carriage: Result<Carriage, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Table {
    key_type: String,
    field: NamedField,
    keys: Vec<EnumConstant>,
    values: Vec<EnumConstant>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AutomationParts {
    tables: Vec<Table>,
    toggles: Vec<NamedField>,
}

/// metadata 阶段识别出的状态类型；连接时据此取得类型信息引用槽。
#[derive(Debug)]
pub(crate) struct StateTypes {
    manager: Result<(AuxiliaryType, ManagerParts), String>,
    area: Result<(AuxiliaryType, EnumField), String>,
    automation: Result<(AuxiliaryType, AutomationParts), String>,
    completion: Result<(AuxiliaryType, Vec<NamedField>), String>,
}

/// 运行时状态读取。
#[derive(Debug)]
pub(crate) struct StateRuntime {
    manager: Result<(AuxiliaryRuntime, ManagerParts), String>,
    area: Result<(AuxiliaryRuntime, EnumField), String>,
    automation: Result<(AuxiliaryRuntime, AutomationParts), String>,
    completion: Result<(AuxiliaryRuntime, Vec<NamedField>), String>,
}

fn reason(err: GameError) -> String {
    match err {
        GameError::AuxiliaryType { what, reason } => format!("{what}：{reason}"),
        other => other.to_string(),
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

/// 按类名取得的单例类型：恰有一个自身类型的静态字段。
fn singleton_type(
    model: &GameModel,
    what: &'static str,
    name: &str,
) -> Result<(AuxiliaryType, Vec<FieldInfo>), GameError> {
    let index = unique_named(model, what, name)?;
    let full = model.type_info(index)?.full_name;
    let fields = model.fields(index)?;
    let single = only(statics(&fields).filter(|f| f.type_name == full))
        .cloned()
        .ok_or_else(|| aux(what, "缺少单例字段"))?;
    Ok((aux_type(model, what, index, &single)?, fields))
}

fn enum_def(model: &GameModel, field: &FieldInfo) -> Result<Option<u32>, GameError> {
    let ty = model.il2cpp_type(field.type_index)?;
    let Some(def) = model.type_definition_of(&ty)? else {
        return Ok(None);
    };
    Ok(model.type_info(def)?.is_enum.then_some(def))
}

/// 含全部 `constants` 的唯一枚举实例字段。
fn enum_field(
    model: &GameModel,
    what: &'static str,
    fields: &[FieldInfo],
    constants: &[&str],
) -> Result<EnumField, GameError> {
    let mut found = Vec::new();
    for f in instances(fields) {
        let Some(def) = enum_def(model, f)? else {
            continue;
        };
        let names = model.enum_constants(def)?;
        if constants.iter().all(|c| names.iter().any(|n| n.name == *c)) {
            found.push((f.clone(), names));
        }
    }
    let [(field, names)] = <[_; 1]>::try_from(found).map_err(|v| {
        aux(
            what,
            format!(
                "含 {constants:?} 的枚举字段有 {} 个（应恰好 1 个）",
                v.len()
            ),
        )
    })?;
    let size = model
        .scalar_kind(field.type_index)?
        .and_then(scalar_size)
        .ok_or_else(|| aux(what, format!("枚举字段 {} 的基础类型未知", field.name)))?;
    Ok(EnumField {
        field: named(what, &field)?,
        size,
        constants: names,
    })
}

fn unique_instance(
    what: &'static str,
    fields: &[FieldInfo],
    pred: impl Fn(&FieldInfo) -> bool,
) -> Result<NamedField, GameError> {
    let found: Vec<&FieldInfo> = instances(fields).filter(|f| pred(f)).collect();
    match found.as_slice() {
        [one] => named(what, one),
        other => Err(aux(
            what,
            format!("符合条件的实例字段有 {} 个（应恰好 1 个）", other.len()),
        )),
    }
}

fn list_of(type_name: &str, element: &str) -> bool {
    type_name == format!("{LIST}<{element}>")
}

fn child_type(
    model: &GameModel,
    what: &'static str,
    name: &str,
) -> Result<(ChildType, Vec<FieldInfo>), GameError> {
    let index = unique_named(model, what, name)?;
    let info = model.type_info(index)?;
    Ok((
        ChildType {
            what,
            name: info.name,
            namespace: info.namespace,
            token: info.token,
        },
        model.fields(index)?,
    ))
}

fn manager_parts(model: &GameModel) -> Result<(AuxiliaryType, ManagerParts), GameError> {
    let what = GAME_MANAGER;
    let (ty, fields) = singleton_type(model, what, "GameManager")?;
    let reference = |type_name: &str| unique_instance(what, &fields, |f| f.type_name == type_name);
    let plan_type = (|| {
        let (ty, plan_fields) = child_type(model, RUN_PLAN, "RunPlan")?;
        let waves = unique_instance(RUN_PLAN, &plan_fields, |f| f.type_name == "RunWave[]")?;
        Ok::<_, GameError>(Plan { ty, waves })
    })()
    .map_err(reason);
    let player = (|| {
        let (ty, player_fields) = child_type(model, PLAYER, "PlayerCombatController")?;
        let state = enum_field(
            model,
            PLAYER,
            &player_fields,
            &["Running", "Attacking", "Dead"],
        )?;
        Ok::<_, GameError>(Player {
            ty,
            reference: reference("PlayerCombatController")?,
            state,
        })
    })()
    .map_err(reason);
    let carriage = (|| {
        let (ty, carriage_fields) = child_type(model, CARRIAGE, "HorseCarriage")?;
        let capacity = unique_instance(CARRIAGE, &carriage_fields, |f| f.name == "Capacity")?;
        let piles = instances(&carriage_fields)
            .filter(|f| list_of(&f.type_name, "LootDrop"))
            .map(|f| named(CARRIAGE, f))
            .collect::<Result<Vec<_>, _>>()?;
        Ok::<_, GameError>(Carriage {
            ty,
            reference: reference("HorseCarriage")?,
            capacity,
            piles,
        })
    })()
    .map_err(reason);
    let parts = ManagerParts {
        state: enum_field(model, what, &fields, &["MainMenu", "Playing"])?,
        map: reference("MapData")?,
        plan: reference("RunPlan")?,
        enemies: unique_instance(what, &fields, |f| list_of(&f.type_name, "Enemy"))?,
        drops: unique_instance(what, &fields, |f| list_of(&f.type_name, "LootDrop"))?,
        plan_type,
        player,
        carriage,
    };
    Ok((ty, parts))
}

fn area_parts(model: &GameModel) -> Result<(AuxiliaryType, EnumField), GameError> {
    let (ty, fields) = singleton_type(model, AREA_MANAGER, "GameAreaManager")?;
    let area = enum_field(model, AREA_MANAGER, &fields, &["Combat", "Town", "Fishing"])?;
    Ok((ty, area))
}

fn automation_parts(model: &GameModel) -> Result<(AuxiliaryType, AutomationParts), GameError> {
    let what = AUTOMATION;
    let (ty, fields) = singleton_type(model, what, "CarriageAutomation")?;
    let enum_named = |name: &str| -> Result<Vec<EnumConstant>, GameError> {
        let def = unique_named(model, what, name)?;
        model.enum_constants(def)
    };
    let mut tables = Vec::new();
    let mut toggles = Vec::new();
    for f in instances(&fields) {
        if f.type_name == BOOLEAN {
            toggles.push(named(what, f)?);
            continue;
        }
        let Some(rest) = f
            .type_name
            .strip_prefix(DICTIONARY)
            .and_then(|r| r.strip_prefix('<'))
            .and_then(|r| r.strip_suffix('>'))
        else {
            continue;
        };
        let Some((key, value)) = rest.split_once(", ") else {
            continue;
        };
        let (keys, values) = (enum_named(key)?, enum_named(value)?);
        if keys.is_empty() || values.is_empty() {
            continue;
        }
        tables.push(Table {
            key_type: key.to_owned(),
            field: named(what, f)?,
            keys,
            values,
        });
    }
    if tables.is_empty() {
        return Err(aux(what, "没有键、值都是枚举的字典字段"));
    }
    Ok((ty, AutomationParts { tables, toggles }))
}

fn completion_parts(model: &GameModel) -> Result<(AuxiliaryType, Vec<NamedField>), GameError> {
    let what = COMPLETION;
    let index = unique_named(model, what, "CombatMapCompletionUI")?;
    let fields = model.fields(index)?;
    let flags: Vec<&FieldInfo> = statics(&fields)
        .filter(|f| f.type_name == BOOLEAN)
        .collect();
    let first = flags.first().ok_or_else(|| aux(what, "没有静态布尔字段"))?;
    let ty = aux_type(model, what, index, first)?;
    let flags = flags
        .into_iter()
        .map(|f| named(what, f))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((ty, flags))
}

impl StateTypes {
    /// 在 metadata 中识别各部分；某部分失败只让该部分不可用。
    pub(crate) fn identify(model: &GameModel) -> Self {
        Self {
            manager: manager_parts(model).map_err(reason),
            area: area_parts(model).map_err(reason),
            automation: automation_parts(model).map_err(reason),
            completion: completion_parts(model).map_err(reason),
        }
    }

    /// 需要类型信息引用槽的类型定义索引。
    pub(crate) fn indices(&self) -> Vec<u32> {
        let mut out = Vec::new();
        if let Ok((ty, _)) = &self.manager {
            out.push(ty.index);
        }
        if let Ok((ty, _)) = &self.area {
            out.push(ty.index);
        }
        if let Ok((ty, _)) = &self.automation {
            out.push(ty.index);
        }
        if let Ok((ty, _)) = &self.completion {
            out.push(ty.index);
        }
        out
    }

    /// 以各类型的引用槽地址建立运行时读取；`slots` 返回 `None` 时该部分不可用。
    pub(crate) fn into_runtime(self, slots: impl Fn(u32) -> Option<Vec<u64>>) -> StateRuntime {
        fn bind<P>(
            part: Result<(AuxiliaryType, P), String>,
            slots: &impl Fn(u32) -> Option<Vec<u64>>,
        ) -> Result<(AuxiliaryRuntime, P), String> {
            let (ty, parts) = part?;
            let what = ty.what;
            match slots(ty.index) {
                Some(addresses) => Ok((AuxiliaryRuntime::new(ty, addresses), parts)),
                None => Err(format!(
                    "{what}：GameAssembly.dll 中没有该类型的类型信息引用槽"
                )),
            }
        }
        StateRuntime {
            manager: bind(self.manager, &slots),
            area: bind(self.area, &slots),
            automation: bind(self.automation, &slots),
            completion: bind(self.completion, &slots),
        }
    }
}

/// 运行时字段偏移必须与 metadata 一致。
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

struct Reader<'a, M: MemoryReader + ?Sized> {
    mem: &'a M,
    rt: &'a RuntimeTypes,
}

impl<M: MemoryReader + ?Sized> Reader<'_, M> {
    fn class_at(&self, address: u64) -> Result<RuntimeClass, GameError> {
        read_class(self.mem, self.rt.offsets(), address)
    }

    /// 单例对象与已核对的运行时类。
    fn singleton(
        &self,
        runtime: &AuxiliaryRuntime,
        fields: &[&NamedField],
    ) -> Result<(u64, RuntimeClass), GameError> {
        let object = runtime.singleton(self.mem, self.rt)?;
        let class = self.class_at(runtime.class(self.mem, self.rt)?)?;
        check_fields(runtime.ty().what, &class, fields)?;
        Ok((object, class))
    }

    /// 子对象的运行时类：类名、命名空间、token 与字段偏移都要一致。
    fn child(&self, object: u64, ty: &ChildType, fields: &[&NamedField]) -> Result<(), GameError> {
        let class = self.class_at(read_u64(self.mem, object + self.rt.offsets().object_class)?)?;
        if class.name != ty.name || class.namespace != ty.namespace || class.token != ty.token {
            return Err(aux(
                ty.what,
                format!(
                    "运行时类 {}.{} 与 metadata 的 {}.{} 不一致",
                    class.namespace, class.name, ty.namespace, ty.name
                ),
            ));
        }
        check_fields(ty.what, &class, fields)
    }

    fn pointer(&self, object: u64, field: &NamedField) -> Result<u64, GameError> {
        read_u64(self.mem, object + field.offset)
    }

    fn enum_value(&self, object: u64, field: &EnumField) -> Result<String, GameError> {
        let value = read_int(self.mem, object + field.field.offset, field.size)?;
        Ok(field.name_of(value))
    }

    /// 泛型集合对象中按名称取得的 `int` 字段。
    fn collection_int(&self, object: u64, name: &str) -> Result<i64, GameError> {
        let class = self.class_at(read_u64(self.mem, object + self.rt.offsets().object_class)?)?;
        let field = class.field(name).ok_or_else(|| GameError::InvalidObject {
            reason: format!("{} 没有字段 {name}", class.name),
        })?;
        let offset = u64::try_from(field.offset).map_err(|_| GameError::InvalidObject {
            reason: format!("字段 {name} 的偏移无效"),
        })?;
        Ok(i64::from(read_u32(self.mem, object + offset)? as i32))
    }

    fn list_len(&self, list: u64) -> Result<Option<i64>, GameError> {
        if list == 0 {
            return Ok(None);
        }
        self.collection_int(list, "_size").map(Some)
    }

    /// 键、值都是 `int` 枚举的字典的有效条目。条目的 `next` 不小于 -1 时有效。
    fn enum_dictionary(&self, dictionary: u64) -> Result<Vec<(i64, i64)>, GameError> {
        let invalid = |reason: &str| GameError::InvalidObject {
            reason: reason.to_owned(),
        };
        if dictionary == 0 {
            return Ok(Vec::new());
        }
        let offsets = self.rt.offsets();
        let count = u64::try_from(self.collection_int(dictionary, "_count")?)
            .map_err(|_| invalid("字典条目数为负"))?;
        let class = self.class_at(read_u64(self.mem, dictionary + offsets.object_class)?)?;
        let entries_field = class
            .field("_entries")
            .ok_or_else(|| invalid("字典没有 _entries 字段"))?;
        let entries_offset =
            u64::try_from(entries_field.offset).map_err(|_| invalid("_entries 偏移无效"))?;
        let entries = read_u64(self.mem, dictionary + entries_offset)?;
        if entries == 0 || count == 0 {
            return Ok(Vec::new());
        }
        let len = read_u64(self.mem, entries + offsets.array_length)?;
        if count > len || len > MAX_DICTIONARY_ENTRIES {
            return Err(invalid("字典条目数不合理"));
        }
        let array = self.class_at(read_u64(self.mem, entries + offsets.object_class)?)?;
        let entry = self.class_at(array.element_class)?;
        // 值类型字段的运行时偏移是装箱偏移；装箱大小减去数组元素大小即对象头大小。
        let header = i64::from(entry.instance_size) - i64::from(array.element_size);
        let at = |name: &str| -> Result<usize, GameError> {
            let f = entry
                .field(name)
                .ok_or_else(|| invalid("字典条目缺少字段"))?;
            usize::try_from(i64::from(f.offset) - header)
                .map_err(|_| invalid("字典条目字段偏移无效"))
        };
        let (next, key, value) = (at("next")?, at("key")?, at("value")?);
        let stride = u64::from(array.element_size);
        let stride_len = usize::try_from(stride).map_err(|_| invalid("字典条目大小无效"))?;
        if stride_len == 0 {
            return Err(invalid("字典条目大小为 0"));
        }
        let data = read_bytes(self.mem, entries + offsets.array_data, count * stride)?;
        let word = |chunk: &[u8], o: usize| -> Option<i64> {
            let b = chunk.get(o..o + 4)?;
            Some(i64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]])))
        };
        Ok(data
            .chunks(stride_len)
            .filter_map(|chunk| {
                let (n, k, v) = (word(chunk, next)?, word(chunk, key)?, word(chunk, value)?);
                (n >= -1).then_some((k, v))
            })
            .collect())
    }

    fn read_manager(
        &self,
        runtime: &AuxiliaryRuntime,
        parts: &ManagerParts,
        out: &mut GameStatus,
    ) -> Result<(), GameError> {
        let used = [
            &parts.state.field,
            &parts.map,
            &parts.plan,
            &parts.enemies,
            &parts.drops,
        ];
        let (object, _) = self.singleton(runtime, &used)?;
        out.game_state = Some(self.enum_value(object, &parts.state)?);
        out.map_loaded = Some(self.pointer(object, &parts.map)? != 0);
        let plan = self.pointer(object, &parts.plan)?;
        out.run_active = Some(plan != 0);
        out.enemies = self.list_len(self.pointer(object, &parts.enemies)?)?;
        out.ground_drops = self.list_len(self.pointer(object, &parts.drops)?)?;
        if plan != 0 {
            let waves = parts
                .plan_type
                .as_ref()
                .map_err(|r| aux(RUN_PLAN, r.clone()))
                .and_then(|p| {
                    self.child(plan, &p.ty, &[&p.waves])?;
                    let array = self.pointer(plan, &p.waves)?;
                    if array == 0 {
                        return Ok(None);
                    }
                    read_u64(self.mem, array + self.rt.offsets().array_length).map(Some)
                });
            match waves {
                Ok(waves) => out.waves = waves,
                Err(err) => out.issues.push(reason(err)),
            }
        }
        let player = parts
            .player
            .as_ref()
            .map_err(|r| aux(PLAYER, r.clone()))
            .and_then(|p| {
                check_fields(
                    GAME_MANAGER,
                    &self.class_at(runtime.class(self.mem, self.rt)?)?,
                    &[&p.reference],
                )?;
                let child = self.pointer(object, &p.reference)?;
                if child == 0 {
                    return Ok(None);
                }
                self.child(child, &p.ty, &[&p.state.field])?;
                self.enum_value(child, &p.state).map(Some)
            });
        match player {
            Ok(state) => out.player = state,
            Err(err) => out.issues.push(reason(err)),
        }
        let carriage = parts
            .carriage
            .as_ref()
            .map_err(|r| aux(CARRIAGE, r.clone()))
            .and_then(|c| {
                check_fields(
                    GAME_MANAGER,
                    &self.class_at(runtime.class(self.mem, self.rt)?)?,
                    &[&c.reference],
                )?;
                let child = self.pointer(object, &c.reference)?;
                if child == 0 {
                    return Ok(None);
                }
                let mut used: Vec<&NamedField> = vec![&c.capacity];
                used.extend(c.piles.iter());
                self.child(child, &c.ty, &used)?;
                let capacity = i64::from(read_u32(self.mem, child + c.capacity.offset)? as i32);
                let mut items = 0;
                for pile in &c.piles {
                    items += self.list_len(self.pointer(child, pile)?)?.unwrap_or(0);
                }
                Ok(Some((capacity, items)))
            });
        match carriage {
            Ok(Some((capacity, items))) => {
                out.carriage_capacity = Some(capacity);
                out.carriage_items = Some(items);
            }
            Ok(None) => {}
            Err(err) => out.issues.push(reason(err)),
        }
        Ok(())
    }

    fn read_automation(
        &self,
        runtime: &AuxiliaryRuntime,
        parts: &AutomationParts,
    ) -> Result<CarriageAutomation, GameError> {
        let mut used: Vec<&NamedField> = parts.tables.iter().map(|t| &t.field).collect();
        used.extend(parts.toggles.iter());
        let (object, _) = self.singleton(runtime, &used)?;
        let mut out = CarriageAutomation::default();
        for table in &parts.tables {
            let name = |list: &[EnumConstant], v: i64| {
                list.iter()
                    .find(|c| c.value == v)
                    .map_or_else(|| v.to_string(), |c| c.name.clone())
            };
            let entries = self.enum_dictionary(self.pointer(object, &table.field)?)?;
            let map = entries
                .into_iter()
                .map(|(k, v)| (name(&table.keys, k), name(&table.values, v)))
                .collect();
            out.tables.insert(table.key_type.clone(), map);
        }
        for toggle in &parts.toggles {
            let value = read_bytes(self.mem, object + toggle.offset, 1)?;
            out.toggles.insert(
                toggle.name.clone(),
                value.first().copied().unwrap_or(0) != 0,
            );
        }
        Ok(out)
    }

    fn read_completion(
        &self,
        runtime: &AuxiliaryRuntime,
        flags: &[NamedField],
    ) -> Result<bool, GameError> {
        let class = self.class_at(runtime.class(self.mem, self.rt)?)?;
        let used: Vec<&NamedField> = flags.iter().collect();
        check_fields(COMPLETION, &class, &used)?;
        if class.static_fields == 0 {
            return Err(aux(COMPLETION, "静态区尚未初始化"));
        }
        for flag in flags {
            if read_bytes(self.mem, class.static_fields + flag.offset, 1)?.first() == Some(&1) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

impl StateRuntime {
    /// 读取一次状态。不可用或读取失败的部分记入 `issues`。
    pub(crate) fn read(&self, mem: &(impl MemoryReader + ?Sized), rt: &RuntimeTypes) -> GameStatus {
        let reader = Reader { mem, rt };
        let mut out = GameStatus::default();
        match &self.manager {
            Ok((runtime, parts)) => {
                if let Err(err) = reader.read_manager(runtime, parts, &mut out) {
                    out.issues.push(reason(err));
                }
            }
            Err(r) => out.issues.push(r.clone()),
        }
        match &self.area {
            Ok((runtime, area)) => {
                let value = reader
                    .singleton(runtime, &[&area.field])
                    .and_then(|(object, _)| reader.enum_value(object, area));
                match value {
                    Ok(v) => out.area = Some(v),
                    Err(err) => out.issues.push(reason(err)),
                }
            }
            Err(r) => out.issues.push(r.clone()),
        }
        match &self.automation {
            Ok((runtime, parts)) => match reader.read_automation(runtime, parts) {
                Ok(v) => out.automation = Some(v),
                Err(err) => out.issues.push(reason(err)),
            },
            Err(r) => out.issues.push(r.clone()),
        }
        match &self.completion {
            Ok((runtime, flags)) => match reader.read_completion(runtime, flags) {
                Ok(v) => out.completion_shown = Some(v),
                Err(err) => out.issues.push(reason(err)),
            },
            Err(r) => out.issues.push(r.clone()),
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enum_names_fall_back_to_numbers() {
        let field = EnumField {
            field: NamedField {
                name: "state".to_owned(),
                offset: 0x10,
            },
            size: 4,
            constants: vec![
                EnumConstant {
                    name: "Town".to_owned(),
                    value: 1,
                },
                EnumConstant {
                    name: "Combat".to_owned(),
                    value: 0,
                },
            ],
        };
        assert_eq!(field.name_of(1), "Town");
        assert_eq!(field.name_of(7), "7");
    }

    #[test]
    fn field_offsets_must_match_runtime() {
        let class = RuntimeClass {
            address: 1,
            name: "C".to_owned(),
            namespace: String::new(),
            token: 1,
            parent: 0,
            element_class: 0,
            static_fields: 0,
            instance_size: 0x20,
            element_size: 0,
            fields: vec![crate::il2cpp::RuntimeField {
                name: "a".to_owned(),
                parent: 1,
                offset: 0x10,
            }],
        };
        let good = NamedField {
            name: "a".to_owned(),
            offset: 0x10,
        };
        let moved = NamedField {
            name: "a".to_owned(),
            offset: 0x18,
        };
        let missing = NamedField {
            name: "b".to_owned(),
            offset: 0x10,
        };
        assert!(check_fields("x", &class, &[&good]).is_ok());
        assert!(check_fields("x", &class, &[&moved]).is_err());
        assert!(check_fields("x", &class, &[&missing]).is_err());
    }

    #[test]
    fn list_type_names_match_exactly() {
        assert!(list_of(
            "System.Collections.Generic.List<LootDrop>",
            "LootDrop"
        ));
        assert!(!list_of(
            "System.Collections.Generic.List<LootDropX>",
            "LootDrop"
        ));
    }
}
