//! 锁定写入（`docs/write-spec.md`、`docs/write-spike.md` 第 6 节）。
//!
//! - 按结构识别存档系统的角色模式、“忙”与“待保存”标志，以及游戏管理器的游戏状态；
//! - 读取写入前置检查所需的状态；
//! - 比较并写入单个布尔字节，读回核对，必要时写回原值。
//!
//! 只写布尔字节，不写任何托管引用，不调用游戏函数。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::auxiliary::{
    AuxiliaryRuntime, AuxiliaryType, NamedField, SAVE_SYSTEM, aux, instances, named, only, statics,
    unique_type,
};
use crate::code::{Features, analyze, method_addresses, type_method_addresses};
use crate::error::GameError;
use crate::identify::{LogicalKey, LogicalTypes};
use crate::metadata::element;
use crate::model::{FieldInfo, GameModel};
use crate::process::{MemoryReader, MemoryWriter, read_bytes};
use crate::runtime::RuntimeTypes;

/// 游戏管理器（持有游戏状态）。
pub const GAME_MANAGER: &str = "游戏管理器";

/// 存档系统中“待保存”标志前面的自动保存间隔字段（`docs/write-spike.md` 6.1）。
const AUTOSAVE_INTERVAL: &str = "TownAutosaveInterval";
const ONLINE: &str = "Online";
const MAIN_MENU: &str = "MainMenu";
const PLAYING: &str = "Playing";
const DIGEST_HEX: usize = 16;

/// 锁定字节所在的对象。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LockField {
    /// 装备实例的 `Locked`（uid 非空）。
    Instance,
    /// 格子的 `Locked`（uid 为空的可堆叠物品）。
    Slot,
}

impl LockField {
    /// 序列化名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Instance => "instance",
            Self::Slot => "slot",
        }
    }
}

/// 一个格子当前的锁定状态与身份。不含内存地址。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockSlot {
    /// 写入哪个对象的锁定字节。
    pub field: LockField,
    /// 当前锁定值。
    pub locked: bool,
    /// uid 摘要（[`uid_digest`]）；没有 uid 时为 `None`。
    pub uid_digest: Option<String>,
    /// 物品定义的资源名；存档系统不可用或找不到时为 `None`。
    pub asset: Option<String>,
    /// 格子内容的不透明身份（物品定义与 uid 的摘要），用于写入时确认格子未变。
    pub identity: String,
}

/// uid 摘要：UTF-8 字节的 SHA-256 前 16 位小写十六进制。
pub fn uid_digest(uid: &str) -> String {
    hex_prefix(&Sha256::digest(uid.as_bytes()))
}

fn hex_prefix(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
        .chars()
        .take(DIGEST_HEX)
        .collect()
}

/// 格子内容的身份：物品定义对象与 uid 一起取摘要，不暴露地址。
pub(crate) fn slot_identity(definition: u64, uid: Option<&str>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(definition.to_le_bytes());
    hasher.update(uid.unwrap_or_default().as_bytes());
    hex_prefix(&hasher.finalize())
}

/// 写入前置检查所需的游戏状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SaveState {
    /// 角色模式的枚举值。
    pub character_mode: i64,
    /// 是否在线角色。
    pub online: bool,
    /// 游戏状态是否为“游戏中”。
    pub playing: bool,
    /// 存档系统是否正在保存（“忙”标志）。
    pub saving: bool,
    /// “待保存”标志；结构核对未通过时为 `None`。
    pub dirty: Option<bool>,
}

/// 单字节写入的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ByteOutcome {
    /// 已写入并读回一致。
    Written,
    /// 写入前的值与期望不符，未写入。
    Aborted,
    /// 读回不一致，已写回原值并确认。
    RolledBack,
    /// 读回不一致，写回原值也失败。
    RollbackFailed,
    /// 测试模式：写入并读回一致后已恢复原值并确认。
    Restored,
    /// 测试模式：恢复原值失败。
    RestoreFailed,
}

/// [`compare_and_write`] 的详细结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ByteWrite {
    /// 写入前再次读到的值。
    pub observed: bool,
    /// 写入的值；未写入时为 `None`。
    pub written: Option<bool>,
    /// 写入后读回的值；读回失败或未写入时为 `None`。
    pub readback: Option<bool>,
    /// 写回原值（回滚或测试恢复）后读回的值。
    pub restored: Option<bool>,
    /// 结果。
    pub outcome: ByteOutcome,
    /// 失败或放弃时的中文说明。
    pub note: Option<String>,
}

fn read_bool(mem: &(impl MemoryReader + ?Sized), address: u64) -> Result<bool, GameError> {
    match read_bytes(mem, address, 1)?.first() {
        Some(0) => Ok(false),
        Some(1) => Ok(true),
        other => Err(GameError::WriteTarget {
            reason: format!("锁定字节的值 {other:?} 不是布尔值"),
        }),
    }
}

/// 比较并写入一个布尔字节（`docs/write-spec.md` 1.3 第 4–5 步，1.4 的 `test` 模式）：
///
/// 1. 再读一次，不等于 `before` 则放弃；
/// 2. 写入 `value` 并读回，不一致时写回 `before` 并再读回确认；
/// 3. `restore` 为真时（测试模式）在读回一致后立即写回 `before` 并读回确认。
///
/// 只有第一次写入本身失败时返回错误（此时内存未改变）；其余情况都记在结果中。
pub fn compare_and_write(
    mem: &(impl MemoryReader + MemoryWriter + ?Sized),
    address: u64,
    before: bool,
    value: bool,
    restore: bool,
) -> Result<ByteWrite, GameError> {
    let observed = read_bool(mem, address)?;
    let mut result = ByteWrite {
        observed,
        written: None,
        readback: None,
        restored: None,
        outcome: ByteOutcome::Aborted,
        note: None,
    };
    if observed != before {
        result.note = Some("写入前的值已被游戏改变，放弃这一项".to_owned());
        return Ok(result);
    }
    mem.write_raw(address, &[u8::from(value)])?;
    result.written = Some(value);
    result.readback = read_bool(mem, address).ok();
    let write_back = |result: &mut ByteWrite| -> bool {
        let ok = mem.write_raw(address, &[u8::from(before)]).is_ok();
        result.restored = read_bool(mem, address).ok();
        ok && result.restored == Some(before)
    };
    if result.readback != Some(value) {
        if write_back(&mut result) {
            result.outcome = ByteOutcome::RolledBack;
            result.note = Some("读回值与写入值不一致，已写回原值".to_owned());
        } else {
            result.outcome = ByteOutcome::RollbackFailed;
            result.note = Some(
                "读回值与写入值不一致，写回原值也失败：该物品的锁定状态可能已改变，请在游戏中检查并手动恢复"
                    .to_owned(),
            );
        }
        return Ok(result);
    }
    if restore {
        if write_back(&mut result) {
            result.outcome = ByteOutcome::Restored;
        } else {
            result.outcome = ByteOutcome::RestoreFailed;
            result.note = Some(
                "测试写入后恢复原值失败：该物品的锁定状态可能已改变，请在游戏中检查并手动恢复"
                    .to_owned(),
            );
        }
        return Ok(result);
    }
    result.outcome = ByteOutcome::Written;
    Ok(result)
}

/// 一个整数字段：名称、偏移与字节数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IntField {
    pub(crate) field: NamedField,
    pub(crate) size: u8,
}

/// 存档系统中写入相关的字段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SaveFields {
    /// 角色模式（枚举）。
    pub(crate) mode: IntField,
    /// 角色模式中“在线”的值。
    pub(crate) online: i64,
    /// “待保存”标志。
    pub(crate) dirty: NamedField,
    /// “忙”标志（为真时保存被推迟）。
    pub(crate) busy: NamedField,
    /// 待保存标志是否经代码核对（仓库变化通知写 1、存档系统写 0）；未核对时不写它。
    pub(crate) dirty_verified: bool,
}

/// 游戏管理器中写入相关的字段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ManagerFields {
    /// 游戏状态（枚举）。
    pub(crate) state: IntField,
    /// 游戏状态中“游戏中”的值。
    pub(crate) playing: i64,
}

pub(crate) fn scalar_size(kind: u8) -> Option<u8> {
    match kind {
        element::BOOLEAN | element::I1 | element::U1 => Some(1),
        element::CHAR | element::I2 | element::U2 => Some(2),
        element::I4 | element::U4 | element::R4 => Some(4),
        element::I8 | element::U8 | element::R8 => Some(8),
        _ => None,
    }
}

/// 字段类型若为含常量 `constant` 的枚举，返回（基础类型字节数，常量值）。
fn enum_with(
    model: &GameModel,
    field: &FieldInfo,
    constant: &str,
) -> Result<Option<(u8, i64)>, GameError> {
    let ty = model.il2cpp_type(field.type_index)?;
    let Some(def) = model.type_definition_of(&ty)? else {
        return Ok(None);
    };
    let constants = model.enum_constants(def)?;
    let Some(value) = constants
        .iter()
        .find(|c| c.name == constant)
        .map(|c| c.value)
    else {
        return Ok(None);
    };
    let size = model
        .scalar_kind(field.type_index)?
        .and_then(scalar_size)
        .ok_or_else(|| {
            aux(
                SAVE_SYSTEM,
                format!("枚举字段 {} 的基础类型未知", field.name),
            )
        })?;
    Ok(Some((size, value)))
}

/// 按偏移排序的实例标量字段：（字段，元素种类）。
fn scalar_fields(
    model: &GameModel,
    fields: &[FieldInfo],
) -> Result<Vec<(FieldInfo, u8)>, GameError> {
    let mut out = Vec::new();
    for f in instances(fields).filter(|f| f.offset.is_some()) {
        if let Some(kind) = model.scalar_kind(f.type_index)? {
            out.push((f.clone(), kind));
        }
    }
    out.sort_by_key(|(f, _)| f.offset);
    Ok(out)
}

/// 待保存标志：紧跟自动保存间隔（`Single`）之后的 `Boolean`，其后还是一个 `Single` 计时字段。
pub(crate) fn pick_dirty(ordered: &[(FieldInfo, u8)]) -> Result<FieldInfo, String> {
    let at = ordered
        .iter()
        .position(|(f, k)| f.name == AUTOSAVE_INTERVAL && *k == element::R4)
        .ok_or("存档系统没有 Single 类型的自动保存间隔字段")?;
    match (ordered.get(at + 1), ordered.get(at + 2)) {
        (Some((dirty, element::BOOLEAN)), Some((_, element::R4))) => Ok(dirty.clone()),
        _ => Err("自动保存间隔之后不是“Boolean 待保存标志 + Single 计时”".to_owned()),
    }
}

/// “忙”标志：存档系统中同时“先比较某个布尔字段是否为 0、又把待保存标志写 1”的方法所比较的
/// 字段（保存方法在忙时推迟保存）；所有这样的方法必须指向同一个字段。
pub(crate) fn pick_busy(
    save_methods: &[Features],
    booleans: &BTreeSet<i64>,
    dirty: i64,
) -> Result<i64, String> {
    let found: BTreeSet<i64> = save_methods
        .iter()
        .filter(|f| f.stores(dirty, 1))
        .filter_map(|f| f.first_byte_test)
        .filter(|d| *d != dirty && booleans.contains(d))
        .collect();
    // 多个候选时，只保留存档系统自己会置 1 的（保存开始时置“忙”）。
    let narrowed: BTreeSet<i64> = if found.len() > 1 {
        found
            .iter()
            .copied()
            .filter(|d| save_methods.iter().any(|f| f.stores(*d, 1)))
            .collect()
    } else {
        found.clone()
    };
    match narrowed.len() {
        1 => narrowed.first().copied().ok_or_else(String::new),
        n => Err(format!(
            "存档系统中符合“忙”标志结构的字段有 {n} 个（应恰好 1 个）：{}",
            found
                .iter()
                .map(|d| format!("0x{d:X}"))
                .collect::<Vec<_>>()
                .join("、")
        )),
    }
}

/// 待保存标志的核对：存档系统有方法把它写 0（开始保存），仓库有方法把它写 1（变化通知）。
pub(crate) fn dirty_verified(
    save_methods: &[Features],
    storage_methods: &[Features],
    dirty: i64,
) -> bool {
    save_methods.iter().any(|f| f.stores(dirty, 0))
        && storage_methods.iter().any(|f| f.stores(dirty, 1))
}

fn features_of(model: &GameModel, vas: &[u64]) -> Result<Vec<Features>, GameError> {
    let functions = model.pe().runtime_functions()?;
    Ok(vas
        .iter()
        .filter_map(|&va| analyze(model.pe(), &functions, va).ok())
        .collect())
}

/// 识别存档系统中写入相关的字段（需要反汇编存档系统与仓库的方法）。
pub(crate) fn identify_save_fields(
    model: &GameModel,
    logical: &LogicalTypes,
    save: &AuxiliaryType,
) -> Result<SaveFields, GameError> {
    let what = SAVE_SYSTEM;
    let fields = model.fields(save.index)?;
    let mut modes = Vec::new();
    for f in instances(&fields) {
        if let Some((size, online)) = enum_with(model, f, ONLINE)? {
            modes.push((f.clone(), size, online));
        }
    }
    let (mode, mode_size, online) = match modes.as_slice() {
        [one] => one.clone(),
        other => {
            return Err(aux(
                what,
                format!(
                    "含 {ONLINE} 常量的角色模式字段有 {} 个（应恰好 1 个）",
                    other.len()
                ),
            ));
        }
    };
    let ordered = scalar_fields(model, &fields)?;
    let dirty = pick_dirty(&ordered).map_err(|r| aux(what, r))?;
    let dirty_offset = i64::from(dirty.offset.unwrap_or_default());
    let booleans: BTreeSet<i64> = ordered
        .iter()
        .filter(|(_, k)| *k == element::BOOLEAN)
        .filter_map(|(f, _)| f.offset.map(i64::from))
        .collect();
    let image = model
        .type_info(save.index)?
        .image
        .ok_or_else(|| aux(what, "存档系统不属于任何镜像"))?;
    let addresses = method_addresses(model, &image)?;
    let save_methods = features_of(
        model,
        &type_method_addresses(model, &addresses, save.index)?,
    )?;
    let busy_offset =
        pick_busy(&save_methods, &booleans, dirty_offset).map_err(|r| aux(what, r))?;
    let busy = ordered
        .iter()
        .find(|(f, _)| f.offset.map(i64::from) == Some(busy_offset))
        .map(|(f, _)| f.clone())
        .ok_or_else(|| aux(what, "找不到“忙”标志字段"))?;
    let storage = logical
        .get(LogicalKey::Storage)
        .ok_or_else(|| aux(what, "仓库类型未识别"))?;
    let storage_image = model.type_info(storage)?.image.unwrap_or_default();
    let storage_addresses = if storage_image == image {
        addresses
    } else {
        method_addresses(model, &storage_image)?
    };
    let storage_methods = features_of(
        model,
        &type_method_addresses(model, &storage_addresses, storage)?,
    )?;
    Ok(SaveFields {
        mode: IntField {
            field: named(what, &mode)?,
            size: mode_size,
        },
        online,
        dirty: named(what, &dirty)?,
        busy: named(what, &busy)?,
        dirty_verified: dirty_verified(&save_methods, &storage_methods, dirty_offset),
    })
}

/// 识别游戏管理器：唯一一个“恰有一个自身类型的静态字段（单例），并恰有一个含 `MainMenu`
/// 与 `Playing` 常量的枚举实例字段”的类型。
pub(crate) fn identify_game_manager(
    model: &GameModel,
) -> Result<(AuxiliaryType, ManagerFields), GameError> {
    let what = GAME_MANAGER;
    let state = |fields: &[FieldInfo]| -> Option<(FieldInfo, u8, i64)> {
        let mut found = instances(fields).filter_map(|f| {
            let playing = enum_with(model, f, PLAYING).ok().flatten()?;
            enum_with(model, f, MAIN_MENU).ok().flatten()?;
            Some((f.clone(), playing.0, playing.1))
        });
        let first = found.next()?;
        found.next().is_none().then_some(first)
    };
    let singleton = |name: &str, fields: &[FieldInfo]| {
        only(statics(fields).filter(|f| f.type_name == name)).cloned()
    };
    let (info, fields) = unique_type(model, what, |info, fields| {
        singleton(&info.full_name, fields).is_some() && state(fields).is_some()
    })?;
    let static_field =
        singleton(&info.full_name, &fields).ok_or_else(|| aux(what, "缺少单例字段"))?;
    let (state_field, size, playing) =
        state(&fields).ok_or_else(|| aux(what, "缺少游戏状态字段"))?;
    let state = named(what, &state_field)?;
    Ok((
        AuxiliaryType {
            what,
            index: info.index,
            namespace: info.namespace,
            name: info.name,
            token: info.token,
            static_field: named(what, &static_field)?,
            instance_field: Some(state.clone()),
            language_field: None,
        },
        ManagerFields {
            state: IntField { field: state, size },
            playing,
        },
    ))
}

pub(crate) fn read_int(
    mem: &(impl MemoryReader + ?Sized),
    address: u64,
    size: u8,
) -> Result<i64, GameError> {
    let bytes = read_bytes(mem, address, u64::from(size))?;
    let mut b = [0u8; 8];
    b[..bytes.len()].copy_from_slice(&bytes);
    let raw = i64::from_le_bytes(b);
    let shift = 64 - 8 * u32::from(size);
    Ok((raw << shift) >> shift)
}

/// 运行时的写入支持：存档系统字段与游戏管理器。
#[derive(Debug)]
pub(crate) struct WriteRuntime {
    pub(crate) save: SaveFields,
    pub(crate) manager: AuxiliaryRuntime,
    pub(crate) manager_fields: ManagerFields,
    checked: Mutex<bool>,
}

impl WriteRuntime {
    pub(crate) fn new(save: SaveFields, manager: AuxiliaryRuntime, fields: ManagerFields) -> Self {
        Self {
            save,
            manager,
            manager_fields: fields,
            checked: Mutex::new(false),
        }
    }

    /// 首次使用时核对全部额外字段的运行时偏移。
    fn verify(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        rt: &RuntimeTypes,
        save: &AuxiliaryRuntime,
    ) -> Result<(), GameError> {
        let mut checked = self.checked.lock().unwrap_or_else(|e| e.into_inner());
        if *checked {
            return Ok(());
        }
        for field in [&self.save.mode.field, &self.save.dirty, &self.save.busy] {
            save.check_field(mem, rt, field)?;
        }
        self.manager.class(mem, rt)?;
        *checked = true;
        Ok(())
    }

    /// 读取写入前置检查所需的状态。
    pub(crate) fn state(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        rt: &RuntimeTypes,
        save: &AuxiliaryRuntime,
    ) -> Result<SaveState, GameError> {
        self.verify(mem, rt, save)?;
        let object = save.singleton(mem, rt)?;
        let mode = read_int(
            mem,
            object + self.save.mode.field.offset,
            self.save.mode.size,
        )?;
        let saving = read_int(mem, object + self.save.busy.offset, 1)? != 0;
        let dirty = if self.save.dirty_verified {
            Some(read_int(mem, object + self.save.dirty.offset, 1)? != 0)
        } else {
            None
        };
        let manager = self.manager.singleton(mem, rt)?;
        let state = &self.manager_fields.state;
        let game_state = read_int(mem, manager + state.field.offset, state.size)?;
        Ok(SaveState {
            character_mode: mode,
            online: mode == self.save.online,
            playing: game_state == self.manager_fields.playing,
            saving,
            dirty,
        })
    }

    /// 待保存标志的地址；未经核对时为 `None`。
    pub(crate) fn dirty_address(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        rt: &RuntimeTypes,
        save: &AuxiliaryRuntime,
    ) -> Result<Option<u64>, GameError> {
        if !self.save.dirty_verified {
            return Ok(None);
        }
        self.verify(mem, rt, save)?;
        Ok(Some(save.singleton(mem, rt)? + self.save.dirty.offset))
    }
}

/// 按结构推出存档目录（`docs/write-spike.md` 4.1）：取调用 `Application.get_dataPath` 的方法，
/// 以及调用这些方法和 `Path.Combine` 的方法所引用的字符串字面量，保留 `root` 下确实存在的
/// 子目录。需要反汇编存档系统所在镜像的全部方法，较慢，由调用方缓存结果。
pub(crate) fn save_directories(
    model: &GameModel,
    save: &AuxiliaryType,
    root: &Path,
) -> Result<Vec<PathBuf>, GameError> {
    let unavailable = |reason: String| GameError::WriteUnavailable { reason };
    let methods_named =
        |namespace: &str, ty: &str, name: &str| -> Result<BTreeSet<u64>, GameError> {
            let mut out = BTreeSet::new();
            for index in model.metadata().find_types(namespace, ty)? {
                let Some(image) = model.type_info(index)?.image else {
                    continue;
                };
                let addresses = method_addresses(model, &image)?;
                for global in model.metadata().method_range(index)? {
                    let method = model.metadata().method(global)?;
                    if model.metadata().string(method.name_index)? == name
                        && let Some(va) = addresses.get(&global)
                    {
                        out.insert(*va);
                    }
                }
            }
            Ok(out)
        };
    let data_path = methods_named("UnityEngine", "Application", "get_dataPath")?;
    let combine = methods_named("System.IO", "Path", "Combine")?;
    if data_path.is_empty() || combine.is_empty() {
        return Err(unavailable(
            "找不到 Application.get_dataPath 或 Path.Combine 的代码".to_owned(),
        ));
    }
    let image = model
        .type_info(save.index)?
        .image
        .ok_or_else(|| unavailable("存档系统不属于任何镜像".to_owned()))?;
    let vas: BTreeSet<u64> = method_addresses(model, &image)?.into_values().collect();
    let functions = model.pe().runtime_functions()?;
    let features: BTreeMap<u64, Features> = vas
        .into_iter()
        .filter_map(|va| analyze(model.pe(), &functions, va).ok().map(|f| (va, f)))
        .collect();
    let roots: BTreeSet<u64> = features
        .iter()
        .filter(|(_, f)| !f.calls.is_disjoint(&data_path))
        .map(|(va, _)| *va)
        .collect();
    let mut dirs = BTreeSet::new();
    for (va, f) in &features {
        let uses_root = roots.contains(va) || !f.calls.is_disjoint(&roots);
        if !uses_root || f.calls.is_disjoint(&combine) {
            continue;
        }
        for &index in &f.literals {
            let Ok(text) = model.metadata().string_literal(index) else {
                continue;
            };
            if is_plain_dir_name(&text) && root.join(&text).is_dir() {
                dirs.insert(root.join(&text));
            }
        }
    }
    if dirs.is_empty() {
        return Err(unavailable("未能推出存档目录".to_owned()));
    }
    Ok(dirs.into_iter().collect())
}

/// 只接受单级目录名：非空、不全是点、不含分隔符与通配符。
pub(crate) fn is_plain_dir_name(text: &str) -> bool {
    !text.is_empty()
        && !text.chars().all(|c| c == '.')
        && !text.contains(['\\', '/', '*', '?', ':'])
}

#[cfg(test)]
mod tests;
