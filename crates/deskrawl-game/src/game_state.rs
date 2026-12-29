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
use crate::il2cpp::RuntimeOffsets;
use crate::il2cpp::{RuntimeClass, read_class};
use crate::managed_entries::{
    ManagedModelView, carriage_cargo_offset, cloud_pending_count_offset,
    cloud_session_flag_offsets, difficulty_static_layout, gm_scene_busy_offset,
    portal_casting_offset, wm_mythic_target_tier_offset,
};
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
const PORTAL_SYSTEM: &str = "传送系统";
const SAVE_MODE: &str = "存档角色模式";
const CLOUD_CLIENT: &str = "云客户端";
const DIFF_STATIC: &str = "难度静态类";
const WAVE_MANAGER: &str = "波次管理器";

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
    /// 马车上真实载货列表中的掉落物条目数（只统计真实载货列表，不含临时候选列表）。
    pub carriage_items: Option<i64>,
    /// 马车自动化设置。
    pub automation: Option<CarriageAutomation>,
    /// 地图完成界面是否显示（界面类的静态布尔字段之一为真）。
    pub completion_shown: Option<bool>,
    /// 当前激活地图的原生资产键（不匹配资产名集合时为 `None`）。
    pub active_map_key: Option<String>,
    /// 城镇传送读条是否进行中。
    pub portal_casting: Option<bool>,
    /// 切图/区域切换是否处于忙状态（只读布尔字段，不调弹窗方法）。
    pub scene_switch_busy: Option<bool>,
    /// 是否有未决云请求（本地模式恒为 `Some(false)`，在线模式看云客户端计数是否大于 0）。
    pub cloud_pending: Option<bool>,
    /// 当前选中难度枚举常量名。
    pub selected_difficulty: Option<String>,
    /// 难度上限枚举常量名。
    pub max_difficulty: Option<String>,
    /// 神话图目标层数。
    pub mythic_target_tier: Option<i32>,
    /// 在线会话是否就绪（云客户端非空且三个会话就绪布尔字段任一非零）。
    pub cloud_session_ready: Option<bool>,
    /// 地图完成界面完成标志 backing 字段是否非 0（独立定位，区别于任一静态布尔字段求或）。
    pub map_completion_shown: Option<bool>,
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
    cargo: NamedField,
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct CloudParts {
    count: Result<NamedField, String>,
    flags: Result<Vec<NamedField>, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WaveTierParts {
    wave_ref: NamedField,
    wave_ty: ChildType,
    tier: NamedField,
}

/// metadata 阶段识别出的状态类型；连接时据此取得类型信息引用槽。
#[derive(Debug)]
pub(crate) struct StateTypes {
    manager: Result<(AuxiliaryType, ManagerParts), String>,
    area: Result<(AuxiliaryType, EnumField), String>,
    automation: Result<(AuxiliaryType, AutomationParts), String>,
    completion: Result<(AuxiliaryType, Vec<NamedField>), String>,
    portal_cast: Result<(AuxiliaryType, NamedField), String>,
    scene_busy: Result<NamedField, String>,
    wave_tier: Result<WaveTierParts, String>,
    save_mode: Result<(AuxiliaryType, EnumField, i64), String>,
    cloud: Result<(AuxiliaryType, CloudParts), String>,
    diff_fields: Result<(AuxiliaryType, NamedField, NamedField, Vec<EnumConstant>), String>,
    map_completion_flag: Result<NamedField, String>,
}

/// 运行时状态读取。
#[derive(Debug)]
pub(crate) struct StateRuntime {
    manager: Result<(AuxiliaryRuntime, ManagerParts), String>,
    area: Result<(AuxiliaryRuntime, EnumField), String>,
    automation: Result<(AuxiliaryRuntime, AutomationParts), String>,
    completion: Result<(AuxiliaryRuntime, Vec<NamedField>), String>,
    portal_cast: Result<(AuxiliaryRuntime, NamedField), String>,
    scene_busy: Result<NamedField, String>,
    wave_tier: Result<WaveTierParts, String>,
    save_mode: Result<(AuxiliaryRuntime, EnumField, i64), String>,
    cloud: Result<(AuxiliaryRuntime, CloudParts), String>,
    diff_fields: Result<(AuxiliaryRuntime, NamedField, NamedField, Vec<EnumConstant>), String>,
    map_completion_flag: Result<NamedField, String>,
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

fn manager_parts(
    model: &GameModel,
    cargo_off: Result<u32, String>,
) -> Result<(AuxiliaryType, ManagerParts), GameError> {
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
        let cargo_off = cargo_off.map_err(|r| aux(CARRIAGE, r))?;
        let cargo_i32 =
            i32::try_from(cargo_off).map_err(|_| aux(CARRIAGE, "真实载货列表偏移越界"))?;
        let (ty, carriage_fields) = child_type(model, CARRIAGE, "HorseCarriage")?;
        let capacity = unique_instance(CARRIAGE, &carriage_fields, |f| f.name == "Capacity")?;
        let cargo = unique_instance(CARRIAGE, &carriage_fields, |f| {
            f.offset == Some(cargo_i32) && list_of(&f.type_name, "LootDrop")
        })?;
        Ok::<_, GameError>(Carriage {
            ty,
            reference: reference("HorseCarriage")?,
            capacity,
            cargo,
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

fn field_at_off_typed(
    what: &'static str,
    fields: &[FieldInfo],
    off: u32,
    type_name: &str,
    is_static: bool,
) -> Result<NamedField, GameError> {
    let want = i32::try_from(off).ok();
    let found: Vec<&FieldInfo> = fields
        .iter()
        .filter(|f| {
            f.is_static == is_static && !f.is_const && f.offset == want && f.type_name == type_name
        })
        .collect();
    let [one] =
        <[&FieldInfo; 1]>::try_from(found).map_err(|_| aux(what, "按偏移与类型定位字段不唯一"))?;
    named(what, one)
}

fn portal_cast_part(
    model: &GameModel,
    off: Result<u32, String>,
) -> Result<(AuxiliaryType, NamedField), GameError> {
    let what = PORTAL_SYSTEM;
    let (ty, fields) = singleton_type(model, what, "TownPortalSystem")?;
    let off = off.map_err(|r| aux(what, r))?;
    let field = field_at_off_typed(what, &fields, off, BOOLEAN, false)?;
    Ok((ty, field))
}

fn scene_busy_part(model: &GameModel, off: Result<u32, String>) -> Result<NamedField, GameError> {
    let what = GAME_MANAGER;
    let idx = unique_named(model, what, "GameManager")?;
    let fields = model.fields(idx)?;
    let off = off.map_err(|r| aux(what, r))?;
    field_at_off_typed(what, &fields, off, BOOLEAN, false)
}

fn wave_tier_part(model: &GameModel, off: Result<u32, String>) -> Result<WaveTierParts, GameError> {
    let what = WAVE_MANAGER;
    let gm_idx = unique_named(model, GAME_MANAGER, "GameManager")?;
    let gm_fields = model.fields(gm_idx)?;
    let wave_ref = unique_instance(GAME_MANAGER, &gm_fields, |f| f.type_name == "WaveManager")?;
    let (wave_ty, wave_fields) = child_type(model, what, "WaveManager")?;
    let off = off.map_err(|r| aux(what, r))?;
    let tier = field_at_off_typed(what, &wave_fields, off, "System.Int32", false)?;
    Ok(WaveTierParts {
        wave_ref,
        wave_ty,
        tier,
    })
}

fn save_mode_part(model: &GameModel) -> Result<(AuxiliaryType, EnumField, i64), GameError> {
    let what = SAVE_MODE;
    let (ty, fields) = singleton_type(model, what, "SaveSystem")?;
    let em = enum_field(model, what, &fields, &["Local", "Online"])?;
    let online_val = em
        .constants
        .iter()
        .find(|c| c.name == "Online")
        .map(|c| c.value)
        .ok_or_else(|| aux(what, "CharacterMode 枚举缺少 Online 常量"))?;
    Ok((ty, em, online_val))
}

fn cloud_part(
    model: &GameModel,
    view: Result<&ManagedModelView<'_>, &str>,
) -> Result<(AuxiliaryType, CloudParts), GameError> {
    let what = CLOUD_CLIENT;
    let (ty, fields) = singleton_type(model, what, "CloudClient")?;
    let view = view.map_err(|r| aux(what, r))?;
    let count = cloud_pending_count_offset(view)
        .map_err(|e| e.to_string())
        .and_then(|off| {
            field_at_off_typed(what, &fields, off, "System.Int32", false).map_err(|e| e.to_string())
        });
    let flags = cloud_session_flag_offsets(view)
        .map_err(|e| e.to_string())
        .and_then(|offs| {
            if offs.len() != 3 {
                return Err("会话布尔偏移数不为 3".to_owned());
            }
            offs.into_iter()
                .map(|off| {
                    field_at_off_typed(what, &fields, off, BOOLEAN, false)
                        .map_err(|e| e.to_string())
                })
                .collect::<Result<Vec<_>, _>>()
        });
    Ok((ty, CloudParts { count, flags }))
}

fn diff_fields_part(
    model: &GameModel,
    lay: Result<(u32, u32, u32), String>,
) -> Result<(AuxiliaryType, NamedField, NamedField, Vec<EnumConstant>), GameError> {
    let what = DIFF_STATIC;
    let (cls_idx, sel_off, max_off) = lay.map_err(|r| aux(what, r))?;
    let fields = model.fields(cls_idx)?;
    let sel = field_at_off_typed(what, &fields, sel_off, "WorldDifficulty", true)?;
    let max = field_at_off_typed(what, &fields, max_off, "WorldDifficulty", true)?;
    let wd_idx = unique_named(model, what, "WorldDifficulty")?;
    let constants = model.enum_constants(wd_idx)?;
    let sel_fi = fields
        .iter()
        .find(|f| f.is_static && f.name == sel.name && f.offset == i32::try_from(sel_off).ok())
        .ok_or_else(|| aux(what, "缺少当前难度静态字段定义"))?;
    let ty = aux_type(model, what, cls_idx, sel_fi)?;
    Ok((ty, sel, max, constants))
}

fn map_completion_flag_part(model: &GameModel) -> Result<NamedField, GameError> {
    let what = COMPLETION;
    let idx = unique_named(model, what, "CombatMapCompletionUI")?;
    let fields = model.fields(idx)?;
    let flags: Vec<&FieldInfo> = statics(&fields)
        .filter(|f| !f.is_const && f.type_name == BOOLEAN)
        .collect();
    let [one] =
        <[&FieldInfo; 1]>::try_from(flags).map_err(|_| aux(what, "静态非 const 布尔字段不唯一"))?;
    named(what, one)
}

impl StateTypes {
    /// 在 metadata 中识别各部分；某部分失败只让该部分不可用。
    pub(crate) fn identify(model: &GameModel) -> Self {
        // 托管偏移共享定位器与 managed_entries 生成器使用同一套规则函数，避免规则漂移。
        fn u32_rule(
            mv: &Result<ManagedModelView<'_>, String>,
            f: impl FnOnce(
                &dyn crate::managed_entries::ManagedView,
            ) -> Result<u32, crate::managed_entries::ManagedEntriesError>,
        ) -> Result<u32, String> {
            let v = mv.as_ref().map_err(|s| s.clone())?;
            f(v).map_err(|e| e.to_string())
        }
        let mv = ManagedModelView::new(model).map_err(|e| e.to_string());
        let portal_off = u32_rule(&mv, portal_casting_offset);
        let scene_off = u32_rule(&mv, gm_scene_busy_offset);
        let wave_off = u32_rule(&mv, wm_mythic_target_tier_offset);
        let cargo_off = u32_rule(&mv, carriage_cargo_offset);
        let diff_lay = match &mv {
            Ok(v) => difficulty_static_layout(v).map_err(|e| e.to_string()),
            Err(e) => Err(e.clone()),
        };

        Self {
            manager: manager_parts(model, cargo_off).map_err(reason),
            area: area_parts(model).map_err(reason),
            automation: automation_parts(model).map_err(reason),
            completion: completion_parts(model).map_err(reason),
            portal_cast: portal_cast_part(model, portal_off).map_err(reason),
            scene_busy: scene_busy_part(model, scene_off).map_err(reason),
            wave_tier: wave_tier_part(model, wave_off).map_err(reason),
            save_mode: save_mode_part(model).map_err(reason),
            cloud: cloud_part(model, mv.as_ref().map_err(|s| s.as_str())).map_err(reason),
            diff_fields: diff_fields_part(model, diff_lay).map_err(reason),
            map_completion_flag: map_completion_flag_part(model).map_err(reason),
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
        if let Ok((ty, _)) = &self.portal_cast {
            out.push(ty.index);
        }
        if let Ok((ty, _, _)) = &self.save_mode {
            out.push(ty.index);
        }
        if let Ok((ty, _)) = &self.cloud {
            out.push(ty.index);
        }
        if let Ok((ty, _, _, _)) = &self.diff_fields {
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
            portal_cast: bind(self.portal_cast, &slots),
            scene_busy: self.scene_busy,
            wave_tier: self.wave_tier,
            save_mode: match self.save_mode {
                Ok((ty, em, online)) => bind(Ok((ty, em)), &slots).map(|(rt, em)| (rt, em, online)),
                Err(e) => Err(e),
            },
            cloud: bind(self.cloud, &slots),
            diff_fields: match self.diff_fields {
                Ok((ty, sel, max, cs)) => bind(Ok((ty, (sel, max, cs))), &slots)
                    .map(|(rt, (sel, max, cs))| (rt, sel, max, cs)),
                Err(e) => Err(e),
            },
            map_completion_flag: self.map_completion_flag,
        }
    }
}

/// 读静态块内一个 4 字节枚举整数；静态区未初始化时报错。
fn static_i32_value(
    mem: &(impl MemoryReader + ?Sized),
    static_fields: u64,
    off: u64,
) -> Result<i64, GameError> {
    if static_fields == 0 {
        return Err(GameError::InvalidObject {
            reason: "静态区尚未初始化".to_owned(),
        });
    }
    Ok(i64::from(read_u32(mem, static_fields + off)? as i32))
}

/// 读静态块内一个布尔字节：非 0 即 true。
fn static_bool_value(
    mem: &(impl MemoryReader + ?Sized),
    static_fields: u64,
    off: u64,
) -> Result<bool, GameError> {
    if static_fields == 0 {
        return Err(GameError::InvalidObject {
            reason: "静态区尚未初始化".to_owned(),
        });
    }
    Ok(read_bytes(mem, static_fields + off, 1)?
        .first()
        .copied()
        .unwrap_or(0)
        != 0)
}

fn const_name_or_number(constants: &[EnumConstant], value: i64) -> String {
    constants
        .iter()
        .find(|c| c.value == value)
        .map_or_else(|| value.to_string(), |c| c.name.clone())
}

/// 泛型集合 `List<T>` 的 `_size`（经对象类指针查字段偏移），`list == 0` 返回 `Ok(None)`。
fn list_len_offsets(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    list: u64,
) -> Result<Option<i64>, GameError> {
    if list == 0 {
        return Ok(None);
    }
    let class = read_class(mem, offsets, read_u64(mem, list + offsets.object_class)?)?;
    let field = class
        .field("_size")
        .ok_or_else(|| GameError::InvalidObject {
            reason: "列表类缺少 _size 字段".to_owned(),
        })?;
    let off = u64::try_from(field.offset).map_err(|_| GameError::InvalidObject {
        reason: "列表 _size 偏移无效".to_owned(),
    })?;
    Ok(Some(i64::from(read_u32(mem, list + off)? as i32)))
}

/// 只统计单一真实载货列表的元素数（列表空引用时为 0）。
fn read_real_cargo_items(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    cargo_list: u64,
) -> Result<i64, GameError> {
    Ok(list_len_offsets(mem, offsets, cargo_list)?.unwrap_or(0))
}

/// 云未决状态合成：本地（非 Online）模式恒为 `Some(false)` 且不读取云端计数；在线模式取 `online_reading`。
fn resolve_cloud_pending(
    mode_val: Option<i64>,
    online_val: i64,
    online_reading: impl FnOnce() -> Result<Option<bool>, GameError>,
) -> Result<Option<bool>, GameError> {
    match mode_val {
        None => Ok(None),
        Some(v) if v != online_val => Ok(Some(false)),
        Some(_) => online_reading(),
    }
}

/// 依次读取若干布尔字节偏移并做逻辑或。
fn read_flags_or_offsets(
    mem: &(impl MemoryReader + ?Sized),
    base: u64,
    offs: &[u64],
) -> Result<bool, GameError> {
    let mut acc = false;
    for &off in offs {
        if read_bytes(mem, base + off, 1)?
            .first()
            .copied()
            .unwrap_or(0)
            != 0
        {
            acc = true;
        }
    }
    Ok(acc)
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

    fn pointer_field_byte(&self, object: u64, offset: u64) -> Result<bool, GameError> {
        Ok(read_bytes(self.mem, object + offset, 1)?
            .first()
            .copied()
            .unwrap_or(0)
            != 0)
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
                let used: [&NamedField; 2] = [&c.capacity, &c.cargo];
                self.child(child, &c.ty, &used)?;
                let capacity = i64::from(read_u32(self.mem, child + c.capacity.offset)? as i32);
                let cargo_list = self.pointer(child, &c.cargo)?;
                let items = read_real_cargo_items(self.mem, self.rt.offsets(), cargo_list)?;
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

        // ---- M13 新增只读字段：每部分独立读取，失败只记 issues ----
        // 1. 城镇读条标志。
        match &self.portal_cast {
            Ok((runtime, field)) => {
                match reader.singleton(runtime, &[field]).and_then(|(obj, _)| {
                    read_bytes(reader.mem, obj + field.offset, 1)
                        .map(|b| b.first().copied().unwrap_or(0) != 0)
                }) {
                    Ok(v) => out.portal_casting = Some(v),
                    Err(err) => out.issues.push(reason(err)),
                }
            }
            Err(r) => out.issues.push(r.clone()),
        }

        // 2. 切图忙标志与神话目标层数（共用 GameManager 单例 runtime）。
        if let Ok((gm_runtime, _)) = &self.manager {
            match &self.scene_busy {
                Ok(field) => {
                    let val = reader
                        .singleton(gm_runtime, &[field])
                        .and_then(|(obj, _)| reader.pointer_field_byte(obj, field.offset));
                    match val {
                        Ok(v) => out.scene_switch_busy = Some(v),
                        Err(err) => out.issues.push(reason(err)),
                    }
                }
                Err(r) => out.issues.push(r.clone()),
            }
            match &self.wave_tier {
                Ok(w) => {
                    let val = reader
                        .singleton(gm_runtime, &[&w.wave_ref])
                        .and_then(|(obj, _)| reader.pointer(obj, &w.wave_ref))
                        .and_then(|wm_obj| {
                            if wm_obj == 0 {
                                return Ok(None);
                            }
                            reader.child(wm_obj, &w.wave_ty, &[&w.tier])?;
                            read_int(reader.mem, wm_obj + w.tier.offset, 4)
                                .and_then(|v| {
                                    i32::try_from(v).map_err(|_| GameError::InvalidObject {
                                        reason: "神话目标层数超出 i32".to_owned(),
                                    })
                                })
                                .map(Some)
                        });
                    match val {
                        Ok(v) => out.mythic_target_tier = v,
                        Err(err) => out.issues.push(reason(err)),
                    }
                }
                Err(r) => out.issues.push(r.clone()),
            }
        }

        // 3. 角色模式与云端计数/会话就绪。
        let mut mode_val: Option<i64> = None;
        match &self.save_mode {
            Ok((runtime, em, online_val)) => {
                match reader
                    .singleton(runtime, &[&em.field])
                    .and_then(|(obj, _)| read_int(reader.mem, obj + em.field.offset, em.size))
                {
                    Ok(v) => mode_val = Some(v),
                    Err(err) => out.issues.push(reason(err)),
                }
                match resolve_cloud_pending(mode_val, *online_val, || match &self.cloud {
                    Ok((crt, cp)) => {
                        let count_f = cp
                            .count
                            .as_ref()
                            .map_err(|r| aux(CLOUD_CLIENT, r.clone()))?;
                        let Some(cc_obj) = crt.singleton_opt(reader.mem, rt)? else {
                            return Ok(None);
                        };
                        let class_addr = crt.class(reader.mem, rt)?;
                        check_fields(CLOUD_CLIENT, &reader.class_at(class_addr)?, &[count_f])?;
                        let count =
                            i64::from(read_u32(reader.mem, cc_obj + count_f.offset)? as i32);
                        Ok(Some(count > 0))
                    }
                    Err(r) => Err(aux(CLOUD_CLIENT, r.clone())),
                }) {
                    Ok(v) => out.cloud_pending = v,
                    Err(err) => out.issues.push(reason(err)),
                }
            }
            Err(r) => {
                out.issues.push(r.clone());
                out.cloud_pending = None;
            }
        }
        // 若模式读取本身失败但部分结构已知，保持 cloud_pending 为 None（不猜测在线状态）。
        let _ = mode_val;

        match &self.cloud {
            Ok((crt, cp)) => match &cp.flags {
                Ok(flags) => {
                    let res = crt.singleton_opt(reader.mem, rt).and_then(|opt| {
                        let Some(obj) = opt else { return Ok(None) };
                        let offs: Vec<u64> = flags.iter().map(|f| f.offset).collect();
                        // 运行时字段偏移核对后只读 3 个布尔字节。
                        let class_addr = crt.class(reader.mem, rt)?;
                        check_fields(
                            CLOUD_CLIENT,
                            &reader.class_at(class_addr)?,
                            &flags.iter().collect::<Vec<_>>(),
                        )?;
                        read_flags_or_offsets(reader.mem, obj, &offs).map(Some)
                    });
                    match res {
                        Ok(v) => out.cloud_session_ready = v,
                        Err(err) => out.issues.push(reason(err)),
                    }
                }
                Err(r) => out.issues.push(r.clone()),
            },
            Err(r) => out.issues.push(r.clone()),
        }

        // 4. 静态难度枚举字段。
        match &self.diff_fields {
            Ok((runtime, sel, max, constants)) => {
                let class_res = runtime
                    .class(reader.mem, rt)
                    .and_then(|ca| reader.class_at(ca));
                match class_res {
                    Ok(class) => {
                        let sel_v = static_i32_value(reader.mem, class.static_fields, sel.offset);
                        let max_v = static_i32_value(reader.mem, class.static_fields, max.offset);
                        match sel_v {
                            Ok(v) => {
                                out.selected_difficulty = Some(const_name_or_number(constants, v))
                            }
                            Err(err) => out.issues.push(reason(err)),
                        }
                        match max_v {
                            Ok(v) => out.max_difficulty = Some(const_name_or_number(constants, v)),
                            Err(err) => out.issues.push(reason(err)),
                        }
                    }
                    Err(err) => out.issues.push(reason(err)),
                }
            }
            Err(r) => out.issues.push(r.clone()),
        }

        // 5. 地图完成 backing 字段（复用 completion 的类 runtime，独立字段偏移）。
        match &self.completion {
            Ok((runtime, _)) => match &self.map_completion_flag {
                Ok(flag) => {
                    let res = runtime.class(reader.mem, rt).and_then(|ca| {
                        let class = reader.class_at(ca)?;
                        check_fields(COMPLETION, &class, &[flag])?;
                        static_bool_value(reader.mem, class.static_fields, flag.offset)
                    });
                    match res {
                        Ok(v) => out.map_completion_shown = Some(v),
                        Err(err) => out.issues.push(reason(err)),
                    }
                }
                Err(r) => out.issues.push(r.clone()),
            },
            Err(r) => out.issues.push(r.clone()),
        }

        // 去掉重复的问题提示（例如多个字段共享同一未初始化单例时）。
        let mut seen = std::collections::BTreeSet::new();
        out.issues.retain(|msg| seen.insert(msg.clone()));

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

    use std::collections::BTreeMap;

    struct FakeMem {
        data: BTreeMap<u64, u8>,
        fail_from: Option<u64>,
    }

    impl FakeMem {
        fn new() -> Self {
            Self {
                data: BTreeMap::new(),
                fail_from: None,
            }
        }

        fn write_bytes(&mut self, addr: u64, bytes: &[u8]) {
            for (i, b) in bytes.iter().enumerate() {
                self.data.insert(addr + i as u64, *b);
            }
        }

        fn put_u8(&mut self, addr: u64, v: u8) {
            self.data.insert(addr, v);
        }

        fn put_u16(&mut self, addr: u64, v: u16) {
            self.write_bytes(addr, &v.to_le_bytes());
        }

        fn put_u32(&mut self, addr: u64, v: u32) {
            self.write_bytes(addr, &v.to_le_bytes());
        }

        fn put_i32(&mut self, addr: u64, v: i32) {
            self.write_bytes(addr, &v.to_le_bytes());
        }

        fn put_u64(&mut self, addr: u64, v: u64) {
            self.write_bytes(addr, &v.to_le_bytes());
        }

        fn put_cstr(&mut self, addr: u64, s: &str) {
            self.write_bytes(addr, s.as_bytes());
            self.put_u8(addr + s.len() as u64, 0);
        }
    }

    impl MemoryReader for FakeMem {
        fn read_raw(&self, address: u64, buf: &mut [u8]) -> Result<(), GameError> {
            if let Some(f) = self.fail_from
                && address < f + 64
                && address + buf.len() as u64 > f
            {
                return Err(GameError::InvalidObject {
                    reason: "测试注入读取失败".to_owned(),
                });
            }
            for (i, b) in buf.iter_mut().enumerate() {
                *b = self.data.get(&(address + i as u64)).copied().unwrap_or(0);
            }
            Ok(())
        }
    }

    fn test_offsets() -> RuntimeOffsets {
        RuntimeOffsets {
            object_class: 0x00,
            class_name: 0x10,
            class_namespace: 0x18,
            class_element_class: 0x20,
            class_parent: 0x28,
            class_fields: 0x30,
            class_field_count: 0x38,
            class_static_fields: 0x40,
            class_token: 0x48,
            class_instance_size: 0x50,
            class_element_size: 0x54,
            field_stride: 0x20,
            field_name: 0x00,
            field_parent: 0x08,
            field_offset: 0x10,
            array_length: 0x18,
            array_data: 0x20,
            string_length: 0x10,
            string_chars: 0x14,
        }
    }

    fn make_fake_class(
        mem: &mut FakeMem,
        addr: u64,
        name: &str,
        token: u32,
        static_fields: u64,
        fields: &[(&str, i32)],
    ) {
        let off = test_offsets();
        let str_base = addr + 0x2000;
        mem.put_cstr(str_base, name);
        mem.put_cstr(str_base + 0x100, "");
        mem.put_u64(addr + off.class_name, str_base);
        mem.put_u64(addr + off.class_namespace, str_base + 0x100);
        mem.put_u64(addr + off.class_fields, addr + 0x400);
        mem.put_u16(addr + off.class_field_count, fields.len() as u16);
        mem.put_u64(addr + off.class_static_fields, static_fields);
        mem.put_u32(addr + off.class_token, token);
        for (i, (fname, foff)) in fields.iter().enumerate() {
            let rec = addr + 0x400 + i as u64 * off.field_stride;
            let name_ptr = str_base + 0x200 + i as u64 * 0x40;
            mem.put_cstr(name_ptr, fname);
            mem.put_u64(rec + off.field_name, name_ptr);
            mem.put_u64(rec + off.field_parent, addr);
            mem.put_i32(rec + off.field_offset, *foff);
        }
    }

    #[test]
    fn fake_class_layout_can_be_read_by_read_class() {
        let mut mem = FakeMem::new();
        make_fake_class(
            &mut mem,
            0x100000,
            "ListDummy",
            0x1122,
            0,
            &[("_size", 0x18)],
        );
        let c = read_class(&mem, &test_offsets(), 0x100000).expect("读取假类结构");
        assert_eq!(c.name, "ListDummy");
        assert_eq!(c.token, 0x1122);
        assert_eq!(c.field("_size").map(|f| f.offset), Some(0x18));
    }

    #[test]
    fn static_bool_and_i32_helpers_handle_uninit_and_nonzero() {
        let mut mem = FakeMem::new();
        let st = 0x500000;
        mem.put_u8(st, 1);
        mem.put_u8(st + 8, 2);
        mem.put_u8(st + 16, 0);
        mem.put_i32(st + 32, 3);
        assert!(static_bool_value(&mem, st, 0).expect("应读取成功"));
        assert!(
            static_bool_value(&mem, st, 8).expect("读取成功"),
            "非 0 字节视为 true"
        );
        assert!(!static_bool_value(&mem, st, 16).expect("应读取成功"));
        assert!(static_bool_value(&mem, 0, 0).is_err(), "静态区未初始化报错");
        assert_eq!(static_i32_value(&mem, st, 32).expect("应读取成功"), 3);
        assert!(static_i32_value(&mem, 0, 32).is_err());
    }

    #[test]
    fn carriage_items_reads_only_real_cargo_list_not_other_lists() {
        let mut mem = FakeMem::new();
        let off = test_offsets();
        make_fake_class(
            &mut mem,
            0x10000,
            "ListOfLoot",
            0x100,
            0,
            &[("_size", 0x18)],
        );
        let cargo_list = 0x10100;
        let decoy_list = 0x10200;
        mem.put_u64(cargo_list + off.object_class, 0x10000);
        mem.put_u32(cargo_list + 0x18, 5);
        mem.put_u64(decoy_list + off.object_class, 0x10000);
        mem.put_u32(decoy_list + 0x18, 99);

        // 只把真实载货列表指针交给读取函数，临时候选列表不会被算入。
        assert_eq!(
            read_real_cargo_items(&mem, &off, cargo_list).expect("应读取成功"),
            5
        );
        assert_eq!(
            read_real_cargo_items(&mem, &off, 0).expect("读取成功"),
            0,
            "载货列表为空引用时条目数为 0"
        );

        // 模拟读取失败被外层记入 issues，其他字段不受影响。
        mem.fail_from = Some(cargo_list);
        let mut status = GameStatus::default();
        match read_real_cargo_items(&mem, &off, cargo_list) {
            Ok(v) => status.carriage_items = Some(v),
            Err(err) => status.issues.push(reason(err)),
        }
        assert_eq!(status.carriage_items, None);
        assert_eq!(status.issues.len(), 1);
        mem.fail_from = None;
        status.scene_switch_busy = Some(static_bool_value(&mem, 0x500000, 0).unwrap_or(false));
        assert_eq!(
            status.scene_switch_busy,
            Some(false),
            "其他字段继续独立读取"
        );
    }

    #[test]
    fn cloud_pending_local_mode_short_circuits_and_online_reads_count() {
        use std::cell::Cell;
        let online_val = 1i64;
        let local_val = 0i64;
        let calls = Cell::new(0usize);

        // 本地模式：云端计数为 true 或读取器会报错也不调用云端读取。
        let local_v = resolve_cloud_pending(Some(local_val), online_val, || {
            calls.set(calls.get() + 1);
            Ok(Some(true))
        });
        assert_eq!(local_v.expect("应读取成功"), Some(false));
        assert_eq!(calls.get(), 0, "本地模式绝不读取云计数");

        // 模式未知（读取失败）时不猜测在线状态，也不调云端读取。
        let unknown_v = resolve_cloud_pending(None, online_val, || {
            calls.set(calls.get() + 1);
            Ok(Some(true))
        });
        assert_eq!(unknown_v.expect("应读取成功"), None);
        assert_eq!(calls.get(), 0);

        // 在线模式：计数 > 0 为 true、为 0 为 false、不可读为 None。
        assert_eq!(
            resolve_cloud_pending(Some(online_val), online_val, || Ok(Some(true)))
                .expect("应读取成功"),
            Some(true)
        );
        assert_eq!(
            resolve_cloud_pending(Some(online_val), online_val, || Ok(Some(false)))
                .expect("应读取成功"),
            Some(false)
        );
        assert_eq!(
            resolve_cloud_pending(Some(online_val), online_val, || Ok(None)).expect("应读取成功"),
            None
        );
        assert!(
            resolve_cloud_pending(Some(online_val), online_val, || Err(
                GameError::InvalidObject {
                    reason: "测试失败".to_owned(),
                }
            ))
            .is_err()
        );
    }

    #[test]
    fn cloud_session_flags_or_logic_and_failure_propagation() {
        let mut mem = FakeMem::new();
        let base = 0x600000;
        let offs = [0x10, 0x20, 0x30];
        assert!(
            !read_flags_or_offsets(&mem, base, &offs).expect("读取成功"),
            "三个布尔全 0 为 false"
        );
        mem.put_u8(base + 0x30, 1);
        assert!(
            read_flags_or_offsets(&mem, base, &offs).expect("读取成功"),
            "任一非零为 true"
        );
        mem.put_u8(base + 0x30, 0);
        mem.put_u8(base + 0x20, 2);
        assert!(
            read_flags_or_offsets(&mem, base, &offs).expect("读取成功"),
            "非 0 字节按非零处理"
        );

        mem.fail_from = Some(base + 0x30);
        assert!(
            read_flags_or_offsets(&mem, base, &offs).is_err(),
            "不可读时向上返回错误由外层记 issues"
        );
    }

    #[test]
    fn game_status_new_optional_fields_serialize_and_default_to_null() {
        let s = GameStatus::default();
        let v = serde_json::to_value(&s).expect("序列化成功");
        let obj = v.as_object().expect("对象为 JSON map");
        for k in [
            "active_map_key",
            "portal_casting",
            "scene_switch_busy",
            "cloud_pending",
            "selected_difficulty",
            "max_difficulty",
            "mythic_target_tier",
            "cloud_session_ready",
            "map_completion_shown",
        ] {
            assert!(obj.contains_key(k), "JSON 包含新字段 {k}");
            assert!(obj[k].is_null(), "默认未读取时字段 {k} 为 null");
        }
        let populated = GameStatus {
            map_completion_shown: Some(true),
            mythic_target_tier: Some(7),
            selected_difficulty: Some("Normal".to_owned()),
            ..GameStatus::default()
        };
        let pv = serde_json::to_value(&populated).expect("序列化成功");
        assert_eq!(pv["map_completion_shown"], serde_json::json!(true));
        assert_eq!(pv["mythic_target_tier"], serde_json::json!(7));
        assert_eq!(pv["selected_difficulty"], serde_json::json!("Normal"));
    }
}
