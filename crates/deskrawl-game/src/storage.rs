//! 仓库页与格位布局的只读读取（M11b，`docs/m11b-spec.md` 第 2 节）。
//!
//! 读取 `Storage` 单例的已选页与格位数组，按 `docs/m11b-spike.md` 的预研结论计算每页的使用格数
//! 与解锁状态：第 0 页始终解锁；第 1–3 页由玩家对象上的解锁页数决定；第 4 页与第 5–7 页各需
//! 一项 DLC 权益（本地角色读存档系统的两个权益引用，在线角色不读取，按未解锁处理）。
//!
//! 不做任何写入；读不到的部分按保守值（未解锁）处理并记入 `issues`。

use serde::Serialize;

use crate::auxiliary::{AuxiliaryRuntime, AuxiliaryType, NamedField, aux, named, only, statics};
use crate::error::GameError;
use crate::il2cpp::{RuntimeClass, read_class};
use crate::model::{FieldInfo, GameModel};
use crate::plan::Scalar;
use crate::process::{MemoryReader, read_bytes, read_u32, read_u64};
use crate::runtime::RuntimeTypes;

const WHAT: &str = "仓库";
const MANAGER: &str = "游戏管理器";
const PLAYER: &str = "玩家";
const SAVE: &str = "存档系统";

/// 每页格数（`docs/m11b-spike.md` 第 2 节：由游戏分页方法中的除数 50 得出）。
pub const PAGE_SIZE: u32 = 50;
/// 仓库最大页数（同上：分页方法只接受 0–7）。
pub const MAX_PAGES: u32 = 8;
/// 生活技能可解锁的页号范围（1–3）。
const LIFE_SKILL_LAST_PAGE: u32 = 3;
/// 需要第一项 DLC 权益的页号（4）。
const DLC_FIRST_PAGE: u32 = 4;
const MAX_SLOTS: u64 = 4096;

/// 游戏管理器中指向当前玩家对象的控制器字段类型名。
const CONTROLLERS: [&str; 3] = [
    "PlayerCombatController",
    "PlayerTownController",
    "PlayerFishingController",
];
const FEATURE_SET: &str = "LifeSkillFeature";

/// 仓库页与格位布局。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct StorageState {
    /// 格位总数（`Storage` 的格位数组长度）。
    pub capacity: u32,
    /// 每页格数（固定为 [`PAGE_SIZE`]）。
    pub page_size: u32,
    /// 页数（`capacity / page_size`）。
    pub page_count: u32,
    /// 游戏当前选中的页（`Storage` 的已选页字段；0 起）。
    pub selected_page: u32,
    /// 各页状态（按页号升序）。
    pub pages: Vec<StoragePage>,
    /// 读取问题（按部分记录）。
    pub issues: Vec<String>,
}

impl StorageState {
    /// 已解锁页数。
    pub fn unlocked_count(&self) -> u32 {
        self.pages.iter().filter(|p| p.unlocked).count() as u32
    }
}

/// 一页的状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoragePage {
    /// 页号（0 起）。
    pub index: u32,
    /// 是否已解锁。
    pub unlocked: bool,
    /// 非空格数。
    pub used: u32,
    /// 空格数（未解锁页为 0）。
    pub free: u32,
}

#[derive(Debug, Clone)]
struct StorageMeta {
    ty: AuxiliaryType,
    selected: NamedField,
    slots: NamedField,
}

#[derive(Debug, Clone)]
struct PlayerMeta {
    namespace: String,
    name: String,
    token: u32,
    /// 已解锁的额外仓库页数（`Player` 上紧跟生活技能特性集合的 `Int32` 字段）。
    page_count: NamedField,
}

#[derive(Debug, Clone)]
struct ControllerMeta {
    namespace: String,
    name: String,
    token: u32,
    player: NamedField,
}

#[derive(Debug, Clone)]
struct ManagerMeta {
    ty: AuxiliaryType,
    /// 控制器字段与它在 `StorageTypes::controllers` 中的下标。
    controllers: Vec<(NamedField, usize)>,
}

#[derive(Debug, Clone)]
struct EntitlementMeta {
    namespace: String,
    name: String,
    token: u32,
    claimed: NamedField,
}

#[derive(Debug, Clone)]
struct SaveMeta {
    mode: NamedField,
    first: NamedField,
    second: NamedField,
    entitlement: EntitlementMeta,
}

/// metadata 阶段识别出的类型；失败的部分记录原因。
#[derive(Debug, Clone)]
pub(crate) struct StorageTypes {
    storage: Result<StorageMeta, String>,
    manager: Result<ManagerMeta, String>,
    player: Result<PlayerMeta, String>,
    controllers: Vec<ControllerMeta>,
    save: Result<SaveMeta, String>,
}

/// 运行时读取所需的已定位类型。
#[derive(Debug)]
pub(crate) struct StorageRuntime {
    storage: Result<(AuxiliaryRuntime, StorageMeta), String>,
    manager: Result<(AuxiliaryRuntime, ManagerMeta), String>,
    player: Result<PlayerMeta, String>,
    controllers: Vec<ControllerMeta>,
    save: Result<SaveMeta, String>,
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

fn type_named(model: &GameModel, what: &'static str, name: &str) -> Result<u32, GameError> {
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

fn singleton_field<'a>(
    fields: &'a [FieldInfo],
    full_name: &str,
) -> Result<&'a FieldInfo, GameError> {
    only(statics(fields).filter(|f| f.type_name == full_name))
        .ok_or_else(|| aux(WHAT, "没有唯一的自身类型静态字段（单例）"))
}

fn instance_named(
    fields: &[FieldInfo],
    what: &'static str,
    name: &str,
) -> Result<NamedField, GameError> {
    let field = only(
        fields
            .iter()
            .filter(|f| !f.is_static && !f.is_const && f.name == name),
    )
    .ok_or_else(|| aux(what, format!("没有唯一的实例字段 {name}")))?;
    named(what, field)
}

fn identify_storage(model: &GameModel, slot_index: u32) -> Result<StorageMeta, GameError> {
    let index = type_named(model, WHAT, "Storage")?;
    let info = model.type_info(index)?;
    let slot_name = model.type_info(slot_index)?.full_name;
    let slot_array = format!("{slot_name}[]");
    let fields = model.fields(index)?;
    let singleton = singleton_field(&fields, &info.full_name)?;
    let selected = only(
        fields
            .iter()
            .filter(|f| !f.is_static && !f.is_const && f.type_name == "System.Int32"),
    )
    .ok_or_else(|| aux(WHAT, "没有唯一的 Int32 实例字段（已选页）"))?;
    let slots = only(
        fields
            .iter()
            .filter(|f| !f.is_static && !f.is_const && f.type_name == slot_array),
    )
    .ok_or_else(|| {
        aux(
            WHAT,
            format!("没有唯一的 {slot_array} 实例字段（格位数组）"),
        )
    })?;
    Ok(StorageMeta {
        ty: aux_type(model, WHAT, index, singleton)?,
        selected: named(WHAT, selected)?,
        slots: named(WHAT, slots)?,
    })
}

fn identify_player(model: &GameModel) -> Result<PlayerMeta, GameError> {
    let index = type_named(model, PLAYER, "Player")?;
    let info = model.type_info(index)?;
    let feature_index = type_named(model, PLAYER, FEATURE_SET)?;
    let feature = model.type_info(feature_index)?.full_name;
    let set_type = format!("System.Collections.Generic.HashSet<{feature}>");
    let fields = model.fields(index)?;
    let marker = only(
        fields
            .iter()
            .filter(|f| !f.is_static && !f.is_const && f.type_name == set_type),
    )
    .ok_or_else(|| aux(PLAYER, format!("没有唯一的 {set_type} 实例字段")))?;
    let marker_offset = marker
        .offset
        .and_then(|o| u64::try_from(o).ok())
        .ok_or_else(|| aux(PLAYER, "生活技能特性集合字段没有有效偏移"))?;
    // 解锁页数是布局上紧跟该集合的下一个 Int32 实例字段（`docs/m11b-spike.md` 第 2.3 节）。
    let page_count = fields
        .iter()
        .filter(|f| {
            !f.is_static
                && !f.is_const
                && f.type_name == "System.Int32"
                && f.offset
                    .and_then(|o| u64::try_from(o).ok())
                    .is_some_and(|o| o > marker_offset)
        })
        .min_by_key(|f| f.offset.unwrap_or(i32::MAX))
        .ok_or_else(|| aux(PLAYER, "生活技能特性集合之后没有 Int32 字段（解锁页数）"))?;
    Ok(PlayerMeta {
        namespace: info.namespace,
        name: info.name,
        token: info.token,
        page_count: named(PLAYER, page_count)?,
    })
}

fn identify_controller(model: &GameModel, name: &'static str) -> Result<ControllerMeta, GameError> {
    let index = type_named(model, PLAYER, name)?;
    let info = model.type_info(index)?;
    let fields = model.fields(index)?;
    let player = instance_named(&fields, PLAYER, "Player")?;
    Ok(ControllerMeta {
        namespace: info.namespace,
        name: info.name,
        token: info.token,
        player,
    })
}

fn identify_manager(
    model: &GameModel,
    controllers: &[(String, Option<usize>)],
) -> Result<ManagerMeta, GameError> {
    let index = type_named(model, MANAGER, "GameManager")?;
    let info = model.type_info(index)?;
    let fields = model.fields(index)?;
    let singleton = singleton_field(&fields, &info.full_name)?;
    let mut found = Vec::new();
    for (name, position) in controllers {
        let Some(position) = position else {
            continue;
        };
        let Some(field) = only(
            fields
                .iter()
                .filter(|f| !f.is_static && !f.is_const && f.type_name == *name),
        ) else {
            continue;
        };
        found.push((named(MANAGER, field)?, *position));
    }
    if found.is_empty() {
        return Err(aux(MANAGER, "没有指向玩家控制器的实例字段"));
    }
    Ok(ManagerMeta {
        ty: aux_type(model, MANAGER, index, singleton)?,
        controllers: found,
    })
}

fn identify_save(model: &GameModel) -> Result<SaveMeta, GameError> {
    let save_index = type_named(model, SAVE, "SaveSystem")?;
    let mode_enum = type_named(model, SAVE, "CharacterMode")?;
    let mode_name = model.type_info(mode_enum)?.full_name;
    let fields = model.fields(save_index)?;
    let mode = only(
        fields
            .iter()
            .filter(|f| !f.is_static && !f.is_const && f.type_name == mode_name),
    )
    .ok_or_else(|| aux(SAVE, "没有唯一的角色模式实例字段"))?;
    let ent_index = type_named(model, SAVE, "LocalDlcEntitlement")?;
    let ent_info = model.type_info(ent_index)?;
    let ent_fields = model.fields(ent_index)?;
    let claimed = instance_named(&ent_fields, SAVE, "SharedRewardsClaimed")?;
    let mut holders: Vec<&FieldInfo> = fields
        .iter()
        .filter(|f| !f.is_static && !f.is_const && f.type_name == ent_info.full_name)
        .collect();
    holders.sort_by_key(|f| f.offset.unwrap_or(i32::MAX));
    let [first, second] = holders.as_slice() else {
        return Err(aux(
            SAVE,
            format!(
                "类型为 {} 的实例字段有 {} 个（应恰好 2 个 DLC 权益）",
                ent_info.full_name,
                holders.len()
            ),
        ));
    };
    Ok(SaveMeta {
        mode: named(SAVE, mode)?,
        first: named(SAVE, first)?,
        second: named(SAVE, second)?,
        entitlement: EntitlementMeta {
            namespace: ent_info.namespace,
            name: ent_info.name,
            token: ent_info.token,
            claimed,
        },
    })
}

/// 在 metadata 中识别仓库页读取需要的类型。
pub(crate) fn identify(model: &GameModel, slot_index: Option<u32>) -> StorageTypes {
    let mut controllers = Vec::new();
    let mut positions: Vec<(String, Option<usize>)> = Vec::new();
    for name in CONTROLLERS {
        match identify_controller(model, name) {
            Ok(meta) => {
                positions.push((name.to_owned(), Some(controllers.len())));
                controllers.push(meta);
            }
            Err(_) => positions.push((name.to_owned(), None)),
        }
    }
    let storage = match slot_index {
        Some(slot_index) => identify_storage(model, slot_index).map_err(reason),
        None => Err(format!("{WHAT}：格子类型未识别")),
    };
    StorageTypes {
        storage,
        manager: identify_manager(model, &positions).map_err(reason),
        player: identify_player(model).map_err(reason),
        controllers,
        save: identify_save(model).map_err(reason),
    }
}

impl StorageTypes {
    /// 需要类型信息引用槽的 metadata 类型定义索引。
    pub(crate) fn indices(&self) -> Vec<u32> {
        let mut out = Vec::new();
        if let Ok(meta) = &self.storage {
            out.push(meta.ty.index);
        }
        if let Ok(meta) = &self.manager {
            out.push(meta.ty.index);
        }
        out
    }

    /// 用引用槽地址构造运行时读取器。
    pub(crate) fn into_runtime(
        self,
        addresses: impl Fn(u32) -> Option<Vec<u64>>,
    ) -> StorageRuntime {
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
        let storage = self
            .storage
            .and_then(|meta| Ok((runtime(Ok(meta.ty.clone()))?, meta)));
        let manager = self
            .manager
            .and_then(|meta| Ok((runtime(Ok(meta.ty.clone()))?, meta)));
        StorageRuntime {
            storage,
            manager,
            player: self.player,
            controllers: self.controllers,
            save: self.save,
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

fn scalar(plan: Scalar, bytes: &[u8]) -> Result<i64, GameError> {
    plan.read(bytes)
        .ok_or_else(|| invalid("格子对象字节长度不足"))
}

impl StorageRuntime {
    /// 读取仓库页与格位布局。各部分独立读取，失败的部分记入 `issues` 并按保守值处理。
    pub(crate) fn read(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        rt: &RuntimeTypes,
        save: Option<&AuxiliaryRuntime>,
    ) -> StorageState {
        let mut state = StorageState {
            page_size: PAGE_SIZE,
            ..StorageState::default()
        };
        let (runtime, meta) = match &self.storage {
            Ok(v) => v,
            Err(err) => {
                state.issues.push(err.clone());
                return state;
            }
        };
        let (capacity, used, selected_page) =
            match read_slots(mem, rt, runtime, meta, &mut state.issues) {
                Ok(value) => value,
                Err(err) => {
                    state.issues.push(reason(err));
                    return state;
                }
            };
        state.capacity = capacity;
        state.page_count = capacity / PAGE_SIZE;
        state.selected_page = selected_page;

        // 解锁状态：第 0 页始终解锁；第 1–3 页看生活技能页数；第 4 页与第 5–7 页看 DLC 权益。
        let mut life_skill = 0u32;
        let mut dlc = (false, false);
        let mut dlc_error: Option<String> = None;
        if state.page_count > 1 {
            match (|| -> Result<u32, GameError> {
                let (manager, manager_meta) =
                    self.manager.as_ref().map_err(|r| aux(MANAGER, r.clone()))?;
                let player_meta = self.player.as_ref().map_err(|r| aux(PLAYER, r.clone()))?;
                read_player_pages(
                    mem,
                    rt,
                    manager,
                    manager_meta,
                    player_meta,
                    &self.controllers,
                )
            })() {
                Ok(value) => life_skill = value,
                Err(err) => state
                    .issues
                    .push(format!("解锁页数：{}；第 1–3 页按未解锁处理", reason(err))),
            }
            match &self.save {
                Ok(meta) => match save {
                    Some(save) => match read_dlc(mem, rt, save, meta) {
                        Ok(flags) => dlc = flags,
                        Err(err) => dlc_error = Some(reason(err)),
                    },
                    None => dlc_error = Some(format!("{SAVE}不可用")),
                },
                Err(err) => dlc_error = Some(err.clone()),
            }
            if let Some(err) = dlc_error {
                state
                    .issues
                    .push(format!("DLC 仓库页：{err}；第 4–7 页按未解锁处理"));
            }
        }

        for page in 0..state.page_count {
            let unlocked = if page == 0 {
                true
            } else if page <= LIFE_SKILL_LAST_PAGE {
                page <= life_skill
            } else if page == DLC_FIRST_PAGE {
                dlc.0
            } else if page < MAX_PAGES {
                dlc.1
            } else {
                false
            };
            let used = used.get(page as usize).copied().unwrap_or(0);
            state.pages.push(StoragePage {
                index: page,
                unlocked,
                used,
                free: if unlocked { PAGE_SIZE - used } else { 0 },
            });
        }
        state
    }
}

/// 读取 `Storage` 的已选页、格位数组长度与每页非空格数。
fn read_slots(
    mem: &(impl MemoryReader + ?Sized),
    rt: &RuntimeTypes,
    runtime: &AuxiliaryRuntime,
    meta: &StorageMeta,
    issues: &mut Vec<String>,
) -> Result<(u32, Vec<u32>, u32), GameError> {
    let object = runtime.singleton(mem, rt)?;
    let class_addr = runtime.class(mem, rt)?;
    let class = read_class(mem, rt.offsets(), class_addr)?;
    check_fields(WHAT, &class, &[&meta.selected, &meta.slots])?;
    let selected = read_u32(
        mem,
        object
            .checked_add(meta.selected.offset)
            .ok_or_else(|| invalid("已选页字段地址溢出"))?,
    )?;
    let array = read_u64(
        mem,
        object
            .checked_add(meta.slots.offset)
            .ok_or_else(|| invalid("格位数组字段地址溢出"))?,
    )?;
    if array == 0 {
        return Err(invalid("格位数组为空"));
    }
    let offsets = rt.offsets();
    let expected_slot_class = rt.class_of(crate::identify::LogicalKey::Slot);
    if let Some(expected_slot) = expected_slot_class {
        let array_class = read_u64(
            mem,
            array
                .checked_add(offsets.object_class)
                .ok_or_else(|| invalid("格位数组类地址溢出"))?,
        )?;
        let elem_class = read_u64(
            mem,
            array_class
                .checked_add(offsets.class_element_class)
                .ok_or_else(|| invalid("格位数组元素类地址溢出"))?,
        )?;
        if elem_class != expected_slot {
            return Err(invalid("格位数组元素类与 Slot 不匹配"));
        }
    }
    let length = read_u64(
        mem,
        array
            .checked_add(offsets.array_length)
            .ok_or_else(|| invalid("格位数组长度地址溢出"))?,
    )?;
    if length == 0 || length > MAX_SLOTS {
        return Err(invalid("格位数组长度不合理"));
    }
    let capacity = u32::try_from(length).map_err(|_| invalid("格位数组长度超出 32 位"))?;
    if !capacity.is_multiple_of(PAGE_SIZE) || capacity / PAGE_SIZE > MAX_PAGES {
        return Err(invalid(format!(
            "格位总数 {capacity} 不是 {PAGE_SIZE} 的整数倍或超过 {MAX_PAGES} 页"
        )));
    }
    let pointers_addr = array
        .checked_add(offsets.array_data)
        .ok_or_else(|| invalid("格位数组数据地址溢出"))?;
    let pointers_len = length
        .checked_mul(8)
        .ok_or_else(|| invalid("格位数组字节数溢出"))?;
    let pointers = read_bytes(mem, pointers_addr, pointers_len)?;
    let plan = &rt.plan().slot;
    let mut used = vec![0u32; (capacity / PAGE_SIZE) as usize];
    for (index, chunk) in pointers.as_chunks::<8>().0.iter().enumerate() {
        let slot = u64::from_le_bytes(*chunk);
        if slot == 0 {
            continue;
        }
        if let Some(expected_slot) = expected_slot_class {
            let slot_class = read_u64(
                mem,
                slot.checked_add(offsets.object_class)
                    .ok_or_else(|| invalid("格子对象类地址溢出"))?,
            )?;
            if slot_class != expected_slot {
                return Err(invalid(format!("第 {index} 个格子对象类与 Slot 不匹配")));
            }
        }
        let bytes = read_bytes(mem, slot, plan.size)?;
        let item_at =
            usize::try_from(plan.item).map_err(|_| invalid("物品引用偏移超出地址空间"))?;
        let item_raw = bytes
            .get(item_at..item_at + 8)
            .ok_or_else(|| invalid("格子对象字节长度不足"))?;
        let mut word = [0u8; 8];
        word.copy_from_slice(item_raw);
        let item = u64::from_le_bytes(word);
        let count = scalar(plan.count, &bytes)?;
        if item == 0 || count <= 0 {
            continue;
        }
        let page = index as u32 / PAGE_SIZE;
        if let Some(entry) = used.get_mut(page as usize) {
            *entry += 1;
        } else {
            issues.push(format!("第 {index} 个格子超出页数范围"));
        }
    }
    // 已选页越界时按第 0 页处理，不影响读取。
    let selected_page = if selected < capacity / PAGE_SIZE {
        selected
    } else {
        issues.push(format!("已选页 {selected} 超出页数范围"));
        0
    };
    Ok((capacity, used, selected_page))
}

fn read_player_pages(
    mem: &(impl MemoryReader + ?Sized),
    rt: &RuntimeTypes,
    manager: &AuxiliaryRuntime,
    meta: &ManagerMeta,
    player_meta: &PlayerMeta,
    controllers: &[ControllerMeta],
) -> Result<u32, GameError> {
    let object = manager.singleton(mem, rt)?;
    let class_addr = manager.class(mem, rt)?;
    let class = read_class(mem, rt.offsets(), class_addr)?;
    let fields: Vec<&NamedField> = meta.controllers.iter().map(|(f, _)| f).collect();
    check_fields(MANAGER, &class, &fields)?;
    for (field, position) in &meta.controllers {
        let controller = read_u64(mem, object + field.offset)?;
        if controller == 0 {
            continue;
        }
        let controller_meta = controllers
            .get(*position)
            .ok_or_else(|| invalid("控制器下标超出范围"))?;
        let controller_class = class_of(mem, rt, controller)?;
        if !matches(
            &controller_class,
            &controller_meta.namespace,
            &controller_meta.name,
            controller_meta.token,
        ) {
            return Err(invalid("玩家控制器对象的类型与 metadata 不一致"));
        }
        check_fields(PLAYER, &controller_class, &[&controller_meta.player])?;
        let player = read_u64(mem, controller + controller_meta.player.offset)?;
        if player == 0 {
            continue;
        }
        let player_class = class_of(mem, rt, player)?;
        if !matches(
            &player_class,
            &player_meta.namespace,
            &player_meta.name,
            player_meta.token,
        ) {
            return Err(invalid("玩家对象的类型与 metadata 不一致"));
        }
        check_fields(PLAYER, &player_class, &[&player_meta.page_count])?;
        let value = read_u32(mem, player + player_meta.page_count.offset)?;
        if value > MAX_PAGES {
            return Err(invalid("玩家对象上的解锁页数超出上限"));
        }
        return Ok(value);
    }
    Err(invalid("游戏管理器没有非空的玩家对象"))
}

fn read_dlc(
    mem: &(impl MemoryReader + ?Sized),
    rt: &RuntimeTypes,
    save: &AuxiliaryRuntime,
    meta: &SaveMeta,
) -> Result<(bool, bool), GameError> {
    let object = save.singleton(mem, rt)?;
    let class_addr = save.class(mem, rt)?;
    let class = read_class(mem, rt.offsets(), class_addr)?;
    check_fields(SAVE, &class, &[&meta.mode, &meta.first, &meta.second])?;
    let mode = read_u32(mem, object + meta.mode.offset)?;
    // 角色模式 1 为在线：在线角色的 DLC 权益来自云端客户端，不在此读取。
    if mode == 1 {
        return Err(invalid("在线角色不读取 DLC 仓库页权益"));
    }
    let read_one = |field: &NamedField| -> Result<bool, GameError> {
        let pointer = read_u64(mem, object + field.offset)?;
        if pointer == 0 {
            return Ok(false);
        }
        let ent_class = class_of(mem, rt, pointer)?;
        if !matches(
            &ent_class,
            &meta.entitlement.namespace,
            &meta.entitlement.name,
            meta.entitlement.token,
        ) {
            return Err(invalid("DLC 权益对象的类型与 metadata 不一致"));
        }
        check_fields(SAVE, &ent_class, &[&meta.entitlement.claimed])?;
        Ok(read_bytes(mem, pointer + meta.entitlement.claimed.offset, 1)?[0] != 0)
    };
    Ok((read_one(&meta.first)?, read_one(&meta.second)?))
}

fn class_of(
    mem: &(impl MemoryReader + ?Sized),
    rt: &RuntimeTypes,
    object: u64,
) -> Result<RuntimeClass, GameError> {
    let ptr = read_u64(mem, object + rt.offsets().object_class)?;
    read_class(mem, rt.offsets(), ptr)
}

fn matches(class: &RuntimeClass, namespace: &str, name: &str, token: u32) -> bool {
    class.namespace == namespace && class.name == name && class.token == token
}
