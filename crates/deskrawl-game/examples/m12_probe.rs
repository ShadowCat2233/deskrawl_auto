//! M12 只读预研探针（`docs/m12a-spike.md`、`docs/m12b-spike.md`）：只读核对战斗区与计划状态、
//! 角色等级/经验与公式重算、关卡前置解锁与入场材料余额、材料字典与格子求和口径、可选游戏处置日志。
//!
//! ```text
//! cargo run -p deskrawl-game --example m12_probe -- [--game <游戏目录>] [--pid <PID>]
//! ```
//!
//! 安全约束：只以 `PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION` 读取进程内存；不注入、
//! 不调用任何游戏函数（地图资产键名也从原生对象的名称字符串直接读取，不调用 `Object.GetName`）、
//! 不模拟输入、不写内存或注册表、不联网、不修改存档。控制台不打印物品键名、地图名、日志正文等文本原文，
//! 只打印结构标识、枚举常量名、计数与数值摘要。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::process::ExitCode;

use deskrawl_game::il2cpp::{RuntimeClass, read_class, type_info_slots_for};
use deskrawl_game::obscured::{decode_int, decode_long};
use deskrawl_game::process::{read_bytes, read_u32, read_u64};
use deskrawl_game::runtime::RuntimeTypes;
use deskrawl_game::{FieldInfo, GameConnection, GameInstall, GameModel, GameProcess};

type BoxError = Box<dyn std::error::Error>;

const USAGE: &str = "用法：m12_probe [--game <游戏目录>] [--pid <PID>]";
const IMAGE: &str = "Assembly-CSharp.dll";
const HASH_SET: &str = "System.Collections.Generic.HashSet";
const LIST: &str = "System.Collections.Generic.List";
const DICTIONARY: &str = "System.Collections.Generic.Dictionary";
const MAX_COLLECTION: u64 = 100_000;
const MAX_TEXT_CHARS: u64 = 512;
/// 完成键中的难度分隔标记（由键拼接逻辑确认的固定常量）。
const DIFF_SEPARATOR: &str = "::difficulty::";
/// 完成键中的神话层数分隔标记。
const MYTHIC_SEPARATOR: &str = "::mythic::";

struct Args {
    game: Option<PathBuf>,
    pid: Option<u32>,
}

fn parse_args() -> Result<Args, String> {
    let mut game = None;
    let mut pid = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .and_then(|v| v.into_string().ok())
                .ok_or_else(|| format!("{name} 缺少参数"))
        };
        match arg.to_str() {
            Some("--game") => game = Some(PathBuf::from(value("--game")?)),
            Some("--pid") => {
                pid = Some(
                    value("--pid")?
                        .parse()
                        .map_err(|_| "--pid 需要整数".to_owned())?,
                );
            }
            _ => return Err(format!("无法识别的参数：{}", arg.to_string_lossy())),
        }
    }
    Ok(Args { game, pid })
}

struct Ctx<'a> {
    process: &'a GameProcess,
    model: &'a GameModel,
    rt: &'a RuntimeTypes,
    base: u64,
    slots: BTreeMap<u32, Vec<u32>>,
    names: BTreeMap<&'static str, u32>,
    extra: BTreeMap<&'static str, u32>,
}

impl Ctx<'_> {
    fn index(&self, name: &str) -> Result<u32, BoxError> {
        if let Some(v) = self.names.get(name) {
            return Ok(*v);
        }
        self.extra
            .get(name)
            .copied()
            .ok_or_else(|| format!("未登记的索引 {name}").into())
    }

    fn verify(&self, class: &RuntimeClass, index: u32) -> Result<(), BoxError> {
        let info = self.model.type_info(index)?;
        if class.name != info.name || class.namespace != info.namespace || class.token != info.token
        {
            return Err(format!(
                "运行时类 {}.{} 与 metadata {} 不一致",
                class.namespace, class.name, info.full_name
            )
            .into());
        }
        Ok(())
    }

    fn class(&self, index: u32) -> Result<RuntimeClass, BoxError> {
        let mut found = BTreeSet::new();
        for rva in self.slots.get(&index).into_iter().flatten() {
            let value = read_u64(self.process, self.base + u64::from(*rva))?;
            if value != 0 && value & 1 == 0 {
                found.insert(value);
            }
        }
        let address = match found.len() {
            1 => found.first().copied().ok_or("引用槽为空")?,
            0 => return Err(format!("类型信息引用槽尚未初始化：index={index}").into()),
            n => return Err(format!("类型信息引用槽给出 {n} 个不同的类指针").into()),
        };
        let class = read_class(self.process, self.rt.offsets(), address)?;
        self.verify(&class, index)?;
        Ok(class)
    }

    fn object_class(&self, object: u64) -> Result<RuntimeClass, BoxError> {
        let address = read_u64(self.process, object + self.rt.offsets().object_class)?;
        Ok(read_class(self.process, self.rt.offsets(), address)?)
    }

    fn offset(&self, class: &RuntimeClass, field: &FieldInfo) -> Result<u64, BoxError> {
        let metadata = field.offset.ok_or("字段没有偏移")?;
        let mut current = class.address;
        for _ in 0..32 {
            if current == 0 {
                break;
            }
            let c = read_class(self.process, self.rt.offsets(), current)?;
            if let Some(f) = c.field(&field.name)
                && f.offset == metadata
            {
                return Ok(u64::try_from(metadata)?);
            }
            current = c.parent;
        }
        Err(format!(
            "运行时类 {} 父类链中未找到偏移匹配的字段 {}",
            class.name, field.name
        )
        .into())
    }

    fn field(
        &self,
        index: u32,
        is_static: bool,
        pred: impl Fn(&FieldInfo) -> bool,
    ) -> Result<FieldInfo, BoxError> {
        let found: Vec<FieldInfo> = self
            .model
            .fields(index)?
            .into_iter()
            .filter(|f| f.is_static == is_static && !f.is_const && pred(f))
            .collect();
        match <[FieldInfo; 1]>::try_from(found) {
            Ok([one]) => Ok(one),
            Err(v) => Err(format!("符合条件的字段有 {} 个（应恰好 1 个）", v.len()).into()),
        }
    }

    /// 按声明类与未混淆字段名取字段（同时核对运行时偏移）。
    fn named_offset(
        &self,
        decl_index: u32,
        class: &RuntimeClass,
        name: &str,
    ) -> Result<u64, BoxError> {
        let field = self.field(decl_index, false, |f| f.name == name)?;
        self.offset(class, &field)
    }

    /// 按声明类的字段偏移与字段类型精确取字段（用于已静态核实的混淆字段）。
    fn offset_at(
        &self,
        decl_index: u32,
        class: &RuntimeClass,
        target_offset: i32,
        type_name: &str,
    ) -> Result<u64, BoxError> {
        let field = self.field(decl_index, false, |f| {
            f.offset == Some(target_offset) && f.type_name == type_name
        })?;
        self.offset(class, &field)
    }

    fn static_offset(&self, index: u32, field: &FieldInfo) -> Result<(u64, u64), BoxError> {
        let class = self.class(index)?;
        let statics = read_u64(
            self.process,
            class.address + self.rt.offsets().class_static_fields,
        )?;
        if statics == 0 {
            return Err("静态字段区为空".into());
        }
        Ok((statics, self.offset(&class, field)?))
    }

    fn singleton(&self, index: u32) -> Result<Option<(RuntimeClass, u64)>, BoxError> {
        let full = self.model.type_info(index)?.full_name;
        let class = self.class(index)?;
        let field = self.field(index, true, |f| f.type_name == full)?;
        let (statics, offset) = self.static_offset(index, &field)?;
        let _ = class;
        let object = read_u64(self.process, statics + offset)?;
        Ok((object != 0).then_some((class, object)))
    }

    fn native_pointer(&self, object: u64) -> Result<u64, BoxError> {
        let mut current = self.object_class(object)?.parent;
        for _ in 0..32 {
            if current == 0 {
                return Err("对象不派生自 UnityEngine.Object".into());
            }
            let parent = read_class(self.process, self.rt.offsets(), current)?;
            if parent.namespace == "UnityEngine" && parent.name == "Object" {
                let field = parent
                    .field("m_CachedPtr")
                    .ok_or("UnityEngine.Object 没有 m_CachedPtr")?;
                return Ok(read_u64(
                    self.process,
                    object + u64::try_from(field.offset)?,
                )?);
            }
            current = parent.parent;
        }
        Err("父类链过深，未找到 UnityEngine.Object".into())
    }

    fn string(&self, object: u64, max_chars: u64) -> Result<String, BoxError> {
        if object == 0 {
            return Ok(String::new());
        }
        Ok(self.rt.string(self.process, object, max_chars)?)
    }

    fn ref_field(
        &self,
        index: u32,
        class: &RuntimeClass,
        object: u64,
        name: &str,
    ) -> Result<u64, BoxError> {
        let offset = self.named_offset(index, class, name)?;
        Ok(read_u64(self.process, object + offset)?)
    }

    fn i32_field(
        &self,
        index: u32,
        class: &RuntimeClass,
        object: u64,
        name: &str,
    ) -> Result<i32, BoxError> {
        let offset = self.named_offset(index, class, name)?;
        Ok(read_u32(self.process, object + offset)? as i32)
    }

    fn u8_field(
        &self,
        index: u32,
        class: &RuntimeClass,
        object: u64,
        name: &str,
    ) -> Result<u8, BoxError> {
        let offset = self.named_offset(index, class, name)?;
        Ok(read_bytes(self.process, object + offset, 1)?[0])
    }

    fn f32_field(
        &self,
        index: u32,
        class: &RuntimeClass,
        object: u64,
        name: &str,
    ) -> Result<f32, BoxError> {
        let offset = self.named_offset(index, class, name)?;
        let b = read_bytes(self.process, object + offset, 4)?;
        Ok(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn f32_at(&self, address: u64) -> Result<f32, BoxError> {
        let b = read_bytes(self.process, address, 4)?;
        Ok(f32::from_le_bytes(
            b.try_into().map_err(|_| "4 字节读取失败")?,
        ))
    }

    /// 读取引用类型数组的全部元素对象地址；数组为空或指针为 0 时返回空向量。
    fn ref_array(&self, array: u64) -> Result<Vec<u64>, BoxError> {
        if array == 0 {
            return Ok(Vec::new());
        }
        let offsets = self.rt.offsets();
        let len = read_u64(self.process, array + offsets.array_length)?;
        if len > MAX_COLLECTION {
            return Err(format!("数组长度 {len} 超过上限").into());
        }
        let data = read_bytes(self.process, array + offsets.array_data, len * 8)?;
        Ok(data
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| u64::from_le_bytes(*c))
            .filter(|p| *p != 0)
            .collect())
    }

    fn list_size(&self, list: u64) -> Result<i32, BoxError> {
        if list == 0 {
            return Ok(0);
        }
        let class = self.object_class(list)?;
        let field = class.field("_size").ok_or("List 没有 _size 字段")?;
        Ok(read_u32(self.process, list + u64::try_from(field.offset)?)? as i32)
    }

    fn collection_int(&self, object: u64, names: &[&str]) -> Result<i32, BoxError> {
        let class = self.object_class(object)?;
        for name in names {
            if let Some(f) = class.field(name) {
                return Ok(read_u32(self.process, object + u64::try_from(f.offset)?)? as i32);
            }
        }
        Err(format!("集合没有字段 {names:?}").into())
    }

    /// 读取 `HashSet<string>` 全部有效字符串（兼容 `_entries` 与 `_slots` 两种布局）。
    fn string_set(&self, set: u64) -> Result<HashSet<String>, BoxError> {
        let mut out = HashSet::new();
        if set == 0 {
            return Ok(out);
        }
        let offsets = self.rt.offsets();
        let class = self.object_class(set)?;
        let (entries_field, count_name, valid_names, value_names, min_valid) =
            if let Some(f) = class.field("_entries") {
                (
                    f,
                    "_count",
                    &["Next", "next"][..],
                    &["Value", "value"][..],
                    -1,
                )
            } else {
                (
                    class
                        .field("_slots")
                        .ok_or("HashSet 没有 _entries 或 _slots")?,
                    "_lastIndex",
                    &["hashCode"][..],
                    &["value"][..],
                    0,
                )
            };
        let count = u64::try_from(self.collection_int(set, &[count_name])?)?;
        let entries = read_u64(self.process, set + u64::try_from(entries_field.offset)?)?;
        if entries == 0 {
            return Ok(out);
        }
        let len = read_u64(self.process, entries + offsets.array_length)?;
        if count > len || len > MAX_COLLECTION {
            return Err("HashSet 条目数不合理".into());
        }
        let array = read_class(
            self.process,
            offsets,
            read_u64(self.process, entries + offsets.object_class)?,
        )?;
        let entry = read_class(self.process, offsets, array.element_class)?;
        let header = i64::from(entry.instance_size) - i64::from(array.element_size);
        let at = |names: &[&str]| -> Result<usize, BoxError> {
            for name in names {
                if let Some(f) = entry.field(name) {
                    return Ok(usize::try_from(i64::from(f.offset) - header)?);
                }
            }
            Err(format!("HashSet 条目没有字段 {names:?}").into())
        };
        let value = at(value_names)?;
        let valid = at(valid_names)?;
        let stride = u64::from(array.element_size);
        let data = read_bytes(self.process, entries + offsets.array_data, count * stride)?;
        for chunk in data.chunks_exact(usize::try_from(stride)?) {
            let valid_val = chunk
                .get(valid..valid + 4)
                .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]));
            let ptr = chunk
                .get(value..value + 8)
                .map(|b| u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]));
            if let (Some(v), Some(p)) = (valid_val, ptr)
                && v >= min_valid
                && p != 0
            {
                out.insert(self.string(p, MAX_TEXT_CHARS)?);
            }
        }
        Ok(out)
    }

    /// 读取 `Dictionary<ItemData, Int32>` 条目（键为物品定义指针，值为 Int32 数量）。
    fn item_count_dictionary(&self, dictionary: u64) -> Result<Vec<(u64, i32)>, BoxError> {
        let mut out = Vec::new();
        if dictionary == 0 {
            return Ok(out);
        }
        let layout = self.rt.dictionary_layout(self.process, dictionary)?;
        let count = u64::from(read_u32(self.process, dictionary + layout.count)?);
        if count == 0 {
            return Ok(out);
        }
        let entries = read_u64(self.process, dictionary + layout.entries)?;
        let len = read_u64(self.process, entries + self.rt.offsets().array_length)?;
        if count > len || len > MAX_COLLECTION {
            return Err("字典条目数不合理".into());
        }
        let array = read_class(
            self.process,
            self.rt.offsets(),
            read_u64(self.process, entries + self.rt.offsets().object_class)?,
        )?;
        let entry = read_class(self.process, self.rt.offsets(), array.element_class)?;
        let header = i64::from(entry.instance_size) - i64::from(array.element_size);
        let next_f = entry
            .field("next")
            .or_else(|| entry.field("Next"))
            .ok_or("字典条目没有 next 字段")?;
        let next = usize::try_from(i64::from(next_f.offset) - header)?;
        let key = usize::try_from(layout.key)?;
        let value = usize::try_from(layout.value)?;
        let stride = usize::try_from(layout.stride)?;
        let data = read_bytes(
            self.process,
            entries + self.rt.offsets().array_data,
            count * layout.stride,
        )?;
        for chunk in data.chunks_exact(stride) {
            let n = i32::from_le_bytes([
                chunk[next],
                chunk[next + 1],
                chunk[next + 2],
                chunk[next + 3],
            ]);
            if n < -1 {
                continue;
            }
            let k = u64::from_le_bytes(chunk[key..key + 8].try_into().map_err(|_| "键读取失败")?);
            let v = i32::from_le_bytes([
                chunk[value],
                chunk[value + 1],
                chunk[value + 2],
                chunk[value + 3],
            ]);
            if k != 0 {
                out.push((k, v));
            }
        }
        Ok(out)
    }

    fn enum_def(&self, name: &str) -> Result<u32, BoxError> {
        match self.model.metadata().find_types("", name)?.as_slice() {
            [one] => Ok(*one),
            _ => Err(format!("枚举 {name} 不唯一").into()),
        }
    }

    fn enum_value_name(&self, def: u32, value: i32) -> Result<String, BoxError> {
        Ok(self
            .model
            .enum_constants(def)?
            .into_iter()
            .find(|c| c.value == i64::from(value))
            .map_or_else(|| format!("未知({value})"), |c| c.name))
    }

    fn enum_named_value(&self, def: u32, name: &str) -> Result<i32, BoxError> {
        self.model
            .enum_constants(def)?
            .into_iter()
            .find(|c| c.name == name)
            .map(|c| i32::try_from(c.value))
            .transpose()?
            .ok_or_else(|| format!("枚举 {name} 没有常量 {name}").into())
    }

    /// 按枚举常量集合识别枚举实例字段并返回 `(字段偏移, 原始值)`。
    fn enum_field_value(
        &self,
        index: u32,
        object: u64,
        constants: &[&str],
    ) -> Result<(u64, i32), BoxError> {
        let class = self.object_class(object)?;
        let mut found = Vec::new();
        for f in self.model.fields(index)? {
            if f.is_static || f.is_const {
                continue;
            }
            let ty = self.model.il2cpp_type(f.type_index)?;
            let Some(def) = self.model.type_definition_of(&ty)? else {
                continue;
            };
            if !self.model.type_info(def)?.is_enum {
                continue;
            }
            let names = self.model.enum_constants(def)?;
            if constants.iter().all(|c| names.iter().any(|n| n.name == *c)) {
                found.push((f, def));
            }
        }
        let [(field, _)] = <[_; 1]>::try_from(found)
            .map_err(|v| format!("匹配 {constants:?} 的枚举字段有 {} 个", v.len()))?;
        let offset = self.offset(&class, &field)?;
        Ok((offset, read_u32(self.process, object + offset)? as i32))
    }

    fn decode_obscured_int(&self, address: u64) -> Result<i32, BoxError> {
        let b = read_bytes(self.process, address, 16)?;
        let u = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        decode_int(u(0), u(4), u(8)).map_err(|e| format!("ObscuredInt 解码失败：{e:?}").into())
    }

    fn decode_obscured_long(&self, address: u64) -> Result<i64, BoxError> {
        let b = read_bytes(self.process, address, 32)?;
        let hash = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let mut h8 = [0u8; 8];
        let mut k8 = [0u8; 8];
        h8.copy_from_slice(&b[8..16]);
        k8.copy_from_slice(&b[16..24]);
        decode_long(hash, u64::from_le_bytes(h8), u64::from_le_bytes(k8))
            .map_err(|e| format!("ObscuredLong 解码失败：{e:?}").into())
    }
}

fn generic_of(type_name: &str, generic: &str, arg: &str) -> bool {
    type_name == format!("{generic}<{arg}>")
}

/// 结构识别持有当前难度的静态类：静态区偏移 0 与 4 为 `WorldDifficulty`，偏移 8 为 `Nullable<WorldDifficulty>`。
fn find_difficulty_class(model: &GameModel) -> Result<Option<u32>, BoxError> {
    let mut found = Vec::new();
    for index in 0..model.type_count() {
        let info = model.type_info(index)?;
        if info.image.as_deref() != Some(IMAGE)
            || info.is_generic
            || info.is_interface
            || info.is_enum
        {
            continue;
        }
        let fields = model.fields(index)?;
        let static_wd: Vec<i32> = fields
            .iter()
            .filter(|f| f.is_static && f.type_name == "WorldDifficulty")
            .filter_map(|f| f.offset)
            .collect();
        let has_nullable_at_8 = fields.iter().any(|f| {
            f.is_static && f.type_name == "System.Nullable<WorldDifficulty>" && f.offset == Some(8)
        });
        if static_wd.contains(&0) && static_wd.contains(&4) && has_nullable_at_8 {
            found.push(index);
        }
    }
    Ok(found.pop().filter(|_| found.is_empty()))
}

/// 结构识别日志条目类型：实例字段依次为 `String`、`Color`、`NotificationCategory` 枚举、`DateTime`。
fn find_log_entry_type(model: &GameModel) -> Result<Option<(u32, u64)>, BoxError> {
    let mut cat_defs = Vec::new();
    for def in 0..model.type_count() {
        if model.type_info(def)?.is_enum {
            let names = model.enum_constants(def)?;
            if names.iter().any(|c| c.name == "ItemDisposed")
                && names.iter().any(|c| c.name == "ItemAcquired")
            {
                cat_defs.push(def);
            }
        }
    }
    let [cat_def] = <[_; 1]>::try_from(cat_defs.as_slice()).map_err(|_| "通知类别枚举不唯一")?;
    let cat_full = model.type_info(cat_def)?.full_name;
    let mut found = Vec::new();
    for index in 0..model.type_count() {
        let info = model.type_info(index)?;
        if info.image.as_deref() != Some(IMAGE) || info.is_generic || info.is_enum {
            continue;
        }
        let mut instance: Vec<FieldInfo> = model
            .fields(index)?
            .into_iter()
            .filter(|f| !f.is_static && !f.is_const)
            .collect();
        instance.sort_by_key(|f| f.offset);
        let types: Vec<&str> = instance.iter().map(|f| f.type_name.as_str()).collect();
        if types
            == [
                "System.String",
                "UnityEngine.Color",
                cat_full.as_str(),
                "System.DateTime",
            ]
        {
            let offset = u64::try_from(instance[2].offset.unwrap_or(0))?;
            found.push((index, offset));
        }
    }
    Ok(match found.as_slice() {
        [one] => Some(*one),
        _ => None,
    })
}

fn find_static_list_of(
    model: &GameModel,
    element_full: &str,
) -> Result<Option<(u32, FieldInfo)>, BoxError> {
    let target = format!("{LIST}<{element_full}>");
    let mut found = Vec::new();
    for index in 0..model.type_count() {
        let info = model.type_info(index)?;
        if info.image.as_deref() != Some(IMAGE) {
            continue;
        }
        for f in model.fields(index)? {
            if f.is_static && !f.is_const && f.type_name == target {
                found.push((index, f));
            }
        }
    }
    Ok(match found.as_slice() {
        [one] => Some(one.clone()),
        _ => None,
    })
}

/// 从原生 Unity 对象（`m_CachedPtr` 指向处）只读读取 `m_Name` 的短字符串（SSO）编码：
/// 32 字节内联缓冲，最后一个字节保存 `31 - 长度`，正文以 NUL 结尾。仅接受满足全部校验的字符串。
fn read_native_sso_string(ctx: &Ctx, native_object: u64, name_offset: u64) -> Option<String> {
    let raw = read_bytes(ctx.process, native_object.checked_add(name_offset)?, 32).ok()?;
    let size = 31usize.checked_sub(usize::from(*raw.last()?))?;
    if size == 0 || size >= 31 || raw.get(size).copied() != Some(0) {
        return None;
    }
    let body = &raw[..size];
    if !body
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b' ' | b'.'))
    {
        return None;
    }
    String::from_utf8(body.to_vec()).ok()
}

fn native_object_name(
    ctx: &Ctx,
    map_object: u64,
    name_offset: u64,
) -> Result<Option<String>, BoxError> {
    let native = ctx.native_pointer(map_object)?;
    if native == 0 {
        return Ok(None);
    }
    Ok(read_native_sso_string(ctx, native, name_offset))
}

/// 扫描候选偏移，以“能提取出最多出现在完成键集合中的地图名”为准确定原生名称字段偏移。
fn detect_native_name_offset(ctx: &Ctx, maps: &[u64]) -> (u64, usize, usize, usize) {
    let map_idx = ctx.index("MapData");
    let prereq_off: Option<i32> = map_idx.ok().and_then(|i| {
        ctx.field(i, false, |f| f.name == "Prerequisite")
            .ok()?
            .offset
    });
    let mut prereqs = Vec::new();
    if let Some(poff) = prereq_off.and_then(|o| u64::try_from(o).ok()) {
        for m in maps {
            if let Ok(p) = read_u64(ctx.process, m + poff)
                && p != 0
            {
                prereqs.push(p);
            }
        }
    }
    let mut best = (0u64, 0usize, 0usize, 0usize);
    for off in (0x20..=0x80).step_by(8) {
        let mut names = HashSet::new();
        let mut valid = 0usize;
        for m in maps {
            if let Ok(native) = ctx.native_pointer(*m)
                && native != 0
                && let Some(n) = read_native_sso_string(ctx, native, off)
            {
                names.insert(n);
                valid += 1;
            }
        }
        let mut prereq_hit = 0usize;
        for p in &prereqs {
            if let Ok(native) = ctx.native_pointer(*p)
                && native != 0
                && let Some(n) = read_native_sso_string(ctx, native, off)
                && names.contains(&n)
            {
                prereq_hit += 1;
            }
        }
        let distinct = names.len();
        if (prereq_hit, valid, distinct) > (best.1, best.2, best.3) {
            best = (off, prereq_hit, valid, distinct);
        }
    }
    best
}

fn exact_completed_key(base: &str, difficulty_name: &str, normal_value: &str) -> String {
    if difficulty_name == normal_value {
        base.to_owned()
    } else {
        format!("{base}{DIFF_SEPARATOR}{difficulty_name}")
    }
}

/// 复刻游戏 `cit` 单怪基准经验公式（保持 float/double 运算顺序）。
fn cit(config: XpConfig, level: i32) -> i64 {
    let scale_part = (level.saturating_sub(1) as f32) * config.xp_per_level_scale;
    let base_float = config.xp_per_base_health * 100.0_f32;
    let value = f64::from(base_float) * (1.0_f64 + f64::from(scale_part));
    let rounded = value.round_ties_even().max(1.0);
    if rounded >= i64::MAX as f64 {
        i64::MAX
    } else {
        rounded as i64
    }
}

fn gel(a: f64, b: f64, t: f64) -> f64 {
    a * (b / a).powf(t.clamp(0.0, 1.0))
}

fn gek(config: XpConfig, level: i32) -> f64 {
    let hi = config.max_player_level.max(2);
    let lv = level.clamp(1, hi);
    let l1 = f64::from(config.mobs_l1);
    let l5 = f64::from(config.mobs_l5);
    let l15 = f64::from(config.mobs_l15);
    let l50 = f64::from(config.mobs_l50);
    let lmax = f64::from(config.mobs_max);
    if lv <= 5 {
        gel(l1, l5, f64::from(lv - 1) * 0.25)
    } else if lv <= 15 {
        gel(l5, l15, f64::from(lv - 5) / f64::from(15 - 5))
    } else if lv <= 50 {
        gel(l15, l50, f64::from(lv - 15) / f64::from(50 - 15))
    } else {
        gel(l50, lmax, f64::from(lv - 50) / f64::from(hi - 50))
    }
}

fn xp_for_next_level(config: XpConfig, level: i32) -> i64 {
    if level >= config.max_player_level {
        return 0;
    }
    let product = (cit(config, level) as f64) * gek(config, level);
    let rounded = product.round_ties_even().max(1.0);
    if rounded >= i64::MAX as f64 {
        i64::MAX
    } else {
        rounded as i64
    }
}

#[derive(Clone, Copy)]
struct XpConfig {
    mobs_l1: i32,
    mobs_l5: i32,
    mobs_l15: i32,
    mobs_l50: i32,
    mobs_max: i32,
    max_player_level: i32,
    xp_per_base_health: f32,
    xp_per_level_scale: f32,
    xp_zero_under_level: i32,
}

/// 计划快照的可比较指纹（不含字符串原文，用于前后两次读取一致性核对）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct PlanFingerprint {
    map_id: String,
    difficulty: String,
    player_level: i32,
    mythic_tier: i32,
    world_boss_entries_non_null: bool,
    waves: Vec<WaveFingerprint>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WaveFingerprint {
    wave: i32,
    kind: String,
    level: i32,
    enemy_groups: Vec<(String, i32, i64, i32, bool, i64, i64)>,
    gold: i32,
    potion_charges: i32,
    items: Vec<ItemFingerprint>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ItemFingerprint {
    drop_id: String,
    base_item_id: String,
    slot: String,
    rarity: String,
    item_level: i32,
    ancient: bool,
    black_mist: bool,
    sockets: i32,
    qty: i32,
    chest_gold: i32,
    modifiers: Vec<(String, String, u32)>,
}

fn parse_plan(ctx: &Ctx, plan: u64) -> Result<PlanFingerprint, BoxError> {
    let rp = ctx.index("RunPlan")?;
    let rp_class = ctx.object_class(plan)?;
    ctx.verify(&rp_class, rp)?;
    let map_id = ctx.string(ctx.ref_field(rp, &rp_class, plan, "mapId")?, MAX_TEXT_CHARS)?;
    let difficulty = ctx.string(
        ctx.ref_field(rp, &rp_class, plan, "difficulty")?,
        MAX_TEXT_CHARS,
    )?;
    let player_level = ctx.i32_field(rp, &rp_class, plan, "playerLevel")?;
    let mythic_tier = ctx.i32_field(rp, &rp_class, plan, "mythicTier")?;
    let wb = ctx.ref_field(rp, &rp_class, plan, "worldBossEntries")?;
    let waves_array = ctx.ref_field(rp, &rp_class, plan, "waves")?;
    let wave_ptrs = ctx.ref_array(waves_array)?;

    let w_idx = ctx.index("RunWave")?;
    let w_loot = ctx.index("WaveLoot")?;
    let pi = ctx.index("PlanItem")?;
    let pm = ctx.index("PlanModifier")?;
    let pe = ctx.index("PlanEnemy")?;

    let mut waves = Vec::new();
    for wp in wave_ptrs {
        let w_class = ctx.object_class(wp)?;
        ctx.verify(&w_class, w_idx)?;
        let wave = ctx.i32_field(w_idx, &w_class, wp, "wave")?;
        let kind = ctx.string(ctx.ref_field(w_idx, &w_class, wp, "type")?, 64)?;
        let level = ctx.i32_field(w_idx, &w_class, wp, "level")?;
        let enemies_arr = ctx.ref_array(ctx.ref_field(w_idx, &w_class, wp, "enemies")?)?;
        let mut enemy_groups = Vec::new();
        for ep in enemies_arr {
            let pe_class = ctx.object_class(ep)?;
            ctx.verify(&pe_class, pe)?;
            let id = ctx.string(ctx.ref_field(pe, &pe_class, ep, "enemyId")?, 128)?;
            let count = ctx.i32_field(pe, &pe_class, ep, "count")?;
            let xp_bytes = read_bytes(ctx.process, ep + ctx.named_offset(pe, &pe_class, "xp")?, 8)?;
            let xp = i64::from_le_bytes(xp_bytes.try_into().map_err(|_| "xp 读取失败")?);
            let row = ctx.i32_field(pe, &pe_class, ep, "row")?;
            let is_boss = ctx.u8_field(pe, &pe_class, ep, "isBoss")? != 0;
            let hp_bytes = read_bytes(
                ctx.process,
                ep + ctx.named_offset(pe, &pe_class, "baseHealth")?,
                8,
            )?;
            let dmg_bytes = read_bytes(
                ctx.process,
                ep + ctx.named_offset(pe, &pe_class, "baseDamage")?,
                8,
            )?;
            let hp = i64::from_le_bytes(hp_bytes.try_into().map_err(|_| "hp 读取失败")?);
            let dmg = i64::from_le_bytes(dmg_bytes.try_into().map_err(|_| "dmg 读取失败")?);
            enemy_groups.push((id, count, xp, row, is_boss, hp, dmg));
        }
        let loot = ctx.ref_field(w_idx, &w_class, wp, "loot")?;
        let mut gold = 0;
        let mut potion_charges = 0;
        let mut items = Vec::new();
        if loot != 0 {
            let loot_class = ctx.object_class(loot)?;
            ctx.verify(&loot_class, w_loot)?;
            gold = ctx.i32_field(w_loot, &loot_class, loot, "gold")?;
            potion_charges = ctx.i32_field(w_loot, &loot_class, loot, "potionCharges")?;
            for ip in ctx.ref_array(ctx.ref_field(w_loot, &loot_class, loot, "items")?)? {
                let pi_class = ctx.object_class(ip)?;
                ctx.verify(&pi_class, pi)?;
                let mut modifiers = Vec::new();
                for mp in ctx.ref_array(ctx.ref_field(pi, &pi_class, ip, "modifiers")?)? {
                    let pm_class = ctx.object_class(mp)?;
                    ctx.verify(&pm_class, pm)?;
                    let stat = ctx.string(ctx.ref_field(pm, &pm_class, mp, "stat")?, 64)?;
                    let mtype = ctx.string(ctx.ref_field(pm, &pm_class, mp, "type")?, 64)?;
                    let val_off = ctx.named_offset(pm, &pm_class, "value")?;
                    let val = ctx.f32_at(mp + val_off)?;
                    modifiers.push((stat, mtype, val.to_bits()));
                }
                items.push(ItemFingerprint {
                    drop_id: ctx.string(ctx.ref_field(pi, &pi_class, ip, "dropId")?, 128)?,
                    base_item_id: ctx.string(
                        ctx.ref_field(pi, &pi_class, ip, "baseItemId")?,
                        MAX_TEXT_CHARS,
                    )?,
                    slot: ctx.string(ctx.ref_field(pi, &pi_class, ip, "slot")?, 64)?,
                    rarity: ctx.string(ctx.ref_field(pi, &pi_class, ip, "rarity")?, 64)?,
                    item_level: ctx.i32_field(pi, &pi_class, ip, "itemLevel")?,
                    ancient: ctx.u8_field(pi, &pi_class, ip, "ancient")? != 0,
                    black_mist: ctx.u8_field(pi, &pi_class, ip, "blackMist")? != 0,
                    sockets: ctx.i32_field(pi, &pi_class, ip, "sockets")?,
                    qty: ctx.i32_field(pi, &pi_class, ip, "qty")?,
                    chest_gold: ctx.i32_field(pi, &pi_class, ip, "chestGold")?,
                    modifiers,
                });
            }
        }
        waves.push(WaveFingerprint {
            wave,
            kind,
            level,
            enemy_groups,
            gold,
            potion_charges,
            items,
        });
    }
    Ok(PlanFingerprint {
        map_id,
        difficulty,
        player_level,
        mythic_tier,
        world_boss_entries_non_null: wb != 0,
        waves,
    })
}

fn section(title: &str, run: impl FnOnce() -> Result<(), BoxError>) {
    println!("\n=== {title} ===");
    if let Err(err) = run() {
        println!("  读取失败：{err}");
    }
}

fn run(args: &Args) -> Result<(), BoxError> {
    let conn = GameConnection::connect(args.game.as_deref(), args.pid)?;
    let layout = GameConnection::connect(Some(conn.game_dir()), Some(conn.pid()))?;
    let process = GameProcess::open(conn.pid())?;
    println!(
        "打开进程权限校验：请求常量 0x{:X}（只读），PID {}，游戏目录匹配 {}",
        GameProcess::access_rights(),
        process.pid(),
        process.verify_paths(conn.game_dir()).is_ok()
    );
    let install = GameInstall::from_dir(conn.game_dir())?;
    let model = GameModel::load(&install)?;

    let named_types = [
        "GameManager",
        "GameAreaManager",
        "WaveManager",
        "RunPlan",
        "RunWave",
        "WaveLoot",
        "PlanItem",
        "PlanModifier",
        "PlanEnemy",
        "SaveSystem",
        "SaveContainer",
        "WorldBossEntryState",
        "Inventory",
        "InventorySlot",
        "ItemData",
        "PlayerData",
        "Player",
        "Character",
        "PlayerCombatController",
        "GameConfig",
        "DifficultyTierConfig",
        "MapData",
        "MapEntryRequirement",
        "MaterialRequirement",
    ];
    let mut names = BTreeMap::new();
    for name in named_types {
        if let [one] = model.metadata().find_types("", name)?.as_slice() {
            names.insert(name, *one);
        }
    }
    let difficulty_class_index = find_difficulty_class(&model)?;
    let log_entry = find_log_entry_type(&model)?;
    let log_static = match log_entry {
        Some((idx, _)) => {
            let full = model.type_info(idx)?.full_name;
            find_static_list_of(&model, &full)?
        }
        None => None,
    };

    let mut indices: Vec<u32> = names.values().copied().collect();
    for e in [
        &difficulty_class_index.map(|i| ("difficulty_static", i)),
        &log_entry.map(|(i, _)| ("log_entry", i)),
        &log_static.as_ref().map(|(i, _)| ("log_holder", *i)),
    ]
    .into_iter()
    .flatten()
    {
        indices.push(e.1);
    }
    let slots = type_info_slots_for(model.pe(), &model, &indices)?;
    let mut extra = BTreeMap::new();
    if let Some(i) = difficulty_class_index {
        extra.insert("difficulty_static", i);
    }
    if let Some((i, _)) = log_entry {
        extra.insert("log_entry", i);
    }
    if let Some((i, _)) = &log_static {
        extra.insert("log_holder", *i);
    }
    let ctx = Ctx {
        process: &process,
        model: &model,
        rt: layout.runtime(),
        base: layout.game_assembly_base(),
        slots,
        names,
        extra,
    };

    // 预先定位当前难度枚举信息
    let wd_def = ctx.enum_def("WorldDifficulty")?;
    let area_def = ctx.enum_def("GameArea")?;
    let game_state_def = ctx.enum_def("GameState")?;
    let item_type_def = ctx.enum_def("ItemType")?;
    let rarity_def = ctx.enum_def("ItemRarity")?;
    section(
        "ItemType 与 EquipSlotType 枚举常量",
        || -> Result<(), BoxError> {
            let mut it_consts = ctx.model.enum_constants(item_type_def)?;
            it_consts.sort_by_key(|c| c.value);
            println!(
                "  ItemType: {:?}",
                it_consts
                    .iter()
                    .map(|c| format!("{}={}", c.name, c.value))
                    .collect::<Vec<_>>()
            );
            let es_def = ctx.enum_def("EquipSlotType")?;
            let mut es_consts = ctx.model.enum_constants(es_def)?;
            es_consts.sort_by_key(|c| c.value);
            println!(
                "  EquipSlotType: {:?}",
                es_consts
                    .iter()
                    .map(|c| format!("{}={}", c.name, c.value))
                    .collect::<Vec<_>>()
            );
            Ok(())
        },
    );

    // 存档系统与角色模式、完成键集合、物品字典
    let ss_idx = ctx.index("SaveSystem")?;
    let ss = ctx.singleton(ss_idx)?;
    let mut completed_sets: Vec<(i32, HashSet<String>)> = Vec::new();
    let mut item_assets: HashSet<String> = HashSet::new();
    let mut item_by_ptr: HashMap<u64, (String, i32, i32)> = HashMap::new();
    let mut current_diff = 0i32;

    section(
        "存档系统与静态键集合",
        || -> Result<(), BoxError> {
            let (class, object) = ss.clone().ok_or("SaveSystem 单例为空")?;
            let (mode_off, mode_val) =
                ctx.enum_field_value(ss_idx, object, &["Local", "Online"])?;
            println!(
                "  CharacterMode = {}（{}），偏移差 {mode_off:#x}；实例字段总数 {}",
                ctx.enum_value_name(ctx.enum_def("CharacterMode")?, mode_val)?,
                mode_val,
                ctx.model.fields(ss_idx)?.len()
            );
            let class_statics = read_u64(
                ctx.process,
                class.address + ctx.rt.offsets().class_static_fields,
            )?;
            let mut set_fields: Vec<FieldInfo> = ctx
                .model
                .fields(ss_idx)?
                .into_iter()
                .filter(|f| {
                    f.is_static
                        && !f.is_const
                        && f.type_name == format!("{HASH_SET}<System.String>")
                })
                .collect();
            set_fields.sort_by_key(|f| f.offset);
            for f in set_fields {
                let off = ctx.offset(&class, &f)?;
                let set_obj = read_u64(ctx.process, class_statics + off)?;
                let strings = ctx.string_set(set_obj)?;
                let diff_keys = strings
                    .iter()
                    .filter(|s| s.contains(DIFF_SEPARATOR))
                    .count();
                let mythic_keys = strings
                    .iter()
                    .filter(|s| s.contains(MYTHIC_SEPARATOR))
                    .count();
                let set_count = if set_obj != 0 {
                    let c = ctx.collection_int(set_obj, &["_count"])?;
                    let free = ctx.collection_int(set_obj, &["_freeCount"]).unwrap_or(0);
                    (c - free).max(0) as usize
                } else {
                    0
                };
                println!(
                    "  静态 HashSet<string>（静态偏移 {off}）：有效字符串 {}，集合计数字段 {set_count}，含难度分隔符 {diff_keys}，含神话分隔符 {mythic_keys}",
                    strings.len(),
                );
                if let Some(meta_off) = f.offset {
                    completed_sets.push((meta_off, strings));
                }
            }
            // 物品字典（Dictionary<string, ItemData>）实例字段唯一识别
            let dict_field = ctx.field(ss_idx, false, |f| {
                generic_of(&f.type_name, DICTIONARY, "System.String, ItemData")
            })?;
            let dict_off = ctx.offset(&class, &dict_field)?;
            let dict = read_u64(ctx.process, object + dict_off)?;
            if dict != 0 {
                for (k, v) in ctx.rt.dictionary_entries(ctx.process, dict, 50_000)? {
                    let key = ctx.string(k, MAX_TEXT_CHARS)?;
                    item_assets.insert(key.clone());
                    if v != 0 {
                        let vc = ctx.object_class(v)?;
                        let item_idx = ctx.index("ItemData")?;
                        if ctx
                            .offset(&vc, &ctx.field(item_idx, false, |f| f.name == "Type")?)
                            .is_ok()
                        {
                            let type_off = ctx.named_offset(item_idx, &vc, "Type")?;
                            let rar_off = ctx.named_offset(item_idx, &vc, "Rarity")?;
                            let t = read_u32(ctx.process, v + type_off)? as i32;
                            let r = read_u32(ctx.process, v + rar_off)? as i32;
                            item_by_ptr.insert(v, (key, t, r));
                        }
                    }
                }
            }
            println!(
                "  物品字典条目：资产名集合 {} 个，对象索引 {} 个",
                item_assets.len(),
                item_by_ptr.len()
            );
            let _ = (mode_off, rarity_def, item_type_def);
            Ok(())
        },
    );

    // 当前选中难度
    if let Ok(dc_class) = ctx.class(ctx.index("difficulty_static")?)
        && let Ok(sf) = read_u64(
            ctx.process,
            dc_class.address + ctx.rt.offsets().class_static_fields,
        )
    {
        section(
            "当前选中难度与难度配置",
            || -> Result<(), BoxError> {
                let diff_off = ctx.static_offset_field_at(0, "WorldDifficulty")?;
                current_diff = read_u32(ctx.process, sf + diff_off)? as i32;
                println!(
                    "  当前选中难度：{}（{current_diff}）",
                    ctx.enum_value_name(wd_def, current_diff)?
                );
                let gm = ctx
                    .singleton(ctx.index("GameManager")?)?
                    .ok_or("GameManager 为空")?;
                let config = ctx.ref_field(ctx.index("GameManager")?, &gm.0, gm.1, "Config")?;
                let gc_idx = ctx.index("GameConfig")?;
                let gc_class = ctx.object_class(config)?;
                ctx.verify(&gc_class, gc_idx)?;
                let tiers =
                    ctx.ref_array(ctx.ref_field(gc_idx, &gc_class, config, "DifficultyTiers")?)?;
                let dt_idx = ctx.index("DifficultyTierConfig")?;
                let mut found_exp = None;
                for &t in &tiers {
                    let dt_class = ctx.object_class(t)?;
                    ctx.verify(&dt_class, dt_idx)?;
                    let d = ctx.i32_field(dt_idx, &dt_class, t, "Difficulty")?;
                    if d == current_diff {
                        found_exp = Some((
                            ctx.f32_field(dt_idx, &dt_class, t, "ExpMultiplier")?,
                            ctx.f32_field(dt_idx, &dt_class, t, "LootBonusPerMapLevel")?,
                        ));
                    }
                }
                println!(
                    "  难度配置档位数 {}，当前档位 ExpMultiplier/LootBonus = {found_exp:?}；MinMythicDifficulty = {}",
                    tiers.len(),
                    ctx.i32_field(gc_idx, &gc_class, config, "MinMythicDifficulty")?
                );
                Ok(())
            },
        );
    }

    // 地图数组与完成键前置解锁重算（同时用于确定原生名称偏移）
    let area = ctx.singleton(ctx.index("GameAreaManager")?)?;
    let mut map_ptrs: Vec<u64> = Vec::new();
    if let Some((gm_area_class, gm_area_obj)) = &area
        && let Ok(maps_arr) = ctx.ref_field(
            ctx.index("GameAreaManager")?,
            gm_area_class,
            *gm_area_obj,
            "<oez>k__BackingField",
        )
    {
        map_ptrs = ctx.ref_array(maps_arr)?;
    }

    // 完成键集合取静态偏移 16 的集合（静态反汇编确认），并用地图名命中数交叉核对三个集合
    let completed: HashSet<String> = completed_sets
        .iter()
        .find(|(off, _)| *off == 16)
        .map(|(_, s)| s.clone())
        .unwrap_or_default();
    let mut completed_bases: HashSet<String> = HashSet::new();
    for key in &completed {
        if let Some((base, _)) = key.split_once(DIFF_SEPARATOR) {
            completed_bases.insert(base.to_owned());
        } else {
            completed_bases.insert(key.clone());
        }
    }
    let (name_off, prereq_name_hits, name_valid, name_distinct) =
        detect_native_name_offset(&ctx, &map_ptrs);

    section(
        "区域、游戏状态与本局计划（含一致性重读）",
        || -> Result<(), BoxError> {
            let (_gm_area_class, gm_area_obj) = area.clone().ok_or("GameAreaManager 为空")?;
            let (area_off, area_val) = ctx.enum_field_value(
                ctx.index("GameAreaManager")?,
                gm_area_obj,
                &["Combat", "Town", "Fishing"],
            )?;
            let area_name = ctx.enum_value_name(area_def, area_val)?;
            let _ = area_off;
            let gm = ctx
                .singleton(ctx.index("GameManager")?)?
                .ok_or("GameManager 为空")?;
            let gm_idx = ctx.index("GameManager")?;
            let (_, gs_val) = ctx.enum_field_value(gm_idx, gm.1, &["MainMenu", "Playing"])?;
            let active_map = ctx.ref_field(gm_idx, &gm.0, gm.1, "ActiveMap")?;
            let gm_plan = ctx.ref_field(gm_idx, &gm.0, gm.1, "<ojz>k__BackingField")?;

            let wm_field = ctx.field(gm_idx, false, |f| f.type_name == "WaveManager")?;
            let wm = read_u64(ctx.process, gm.1 + ctx.offset(&gm.0, &wm_field)?)?;
            let wm_class = ctx.object_class(wm)?;
            ctx.verify(&wm_class, ctx.index("WaveManager")?)?;
            let wm_plan = if wm != 0 {
                ctx.offset_at(ctx.index("WaveManager")?, &wm_class, 88, "RunPlan")
                    .and_then(|o| Ok(read_u64(ctx.process, wm + o)?))?
            } else {
                0
            };
            let wm_valid = if wm != 0 {
                ctx.offset_at(ctx.index("WaveManager")?, &wm_class, 96, "System.Boolean")
                    .map(|o| read_bytes(ctx.process, wm + o, 1).map(|b| b[0] != 0))??
            } else {
                false
            };
            let wm_map = if wm != 0 {
                read_u64(
                    ctx.process,
                    wm + ctx.offset_at(ctx.index("WaveManager")?, &wm_class, 40, "MapData")?,
                )?
            } else {
                0
            };
            println!(
                "  当前区域 = {}（{area_val}），游戏状态 = {}；ActiveMap 非空 {}（与 WaveManager 当前地图相同 {}）；GameManager.RunPlan 非空 {}，WaveManager 计划引用非空 {}（同一对象 {}），计划有效标志 {}",
                area_name,
                ctx.enum_value_name(game_state_def, gs_val)?,
                active_map != 0,
                active_map == wm_map && active_map != 0,
                gm_plan != 0,
                wm_plan != 0,
                gm_plan == wm_plan,
                wm_valid
            );

            // 探针采样条件：处于战斗区、游玩中且 GameManager.RunPlan 非空。
            // 生产门禁所需的 GM/WM 计划一致性在首次在线采样后依据实测关系确定，此处如实打印诊断值。
            let wm_consistent = gm_plan == wm_plan && wm_valid;
            let gate_open = area_name == "Combat"
                && ctx.enum_value_name(game_state_def, gs_val)? == "Playing"
                && gm_plan != 0;
            println!(
                "  掉落预览采样门禁当前是否放行：{gate_open}（GM 与 WM 计划同对象且 WM 有效标志为真：{wm_consistent}）"
            );
            if gate_open {
                let first = parse_plan(&ctx, gm_plan)?;
                let second = parse_plan(&ctx, gm_plan)?;
                let third_after_active =
                    ctx.ref_field(gm_idx, &gm.0, gm.1, "<ojz>k__BackingField")?;
                let map_name = native_object_name(&ctx, active_map, name_off)?;
                let map_id_matches = map_name.as_deref() == Some(first.map_id.as_str());
                println!(
                    "  计划快照：波次 {}，mapId 与 ActiveMap 原生名称一致 {map_id_matches}，difficulty 非空 {}，playerLevel {}，mythicTier {}；两次完整复制指纹一致 {}，重读计划指针未变 {}",
                    first.waves.len(),
                    !first.difficulty.is_empty(),
                    first.player_level,
                    first.mythic_tier,
                    first == second,
                    gm_plan == third_after_active
                );
                let mut total_items = 0usize;
                let mut resolved = 0usize;
                let mut type_counts: HashMap<String, usize> = HashMap::new();
                let mut rarity_mismatch = 0usize;
                let mut unknown_stat = 0usize;
                let stat_def = ctx.enum_def("StatType")?;
                let stat_names: HashSet<String> = ctx
                    .model
                    .enum_constants(stat_def)?
                    .into_iter()
                    .map(|c| c.name)
                    .collect();
                let mod_names: HashSet<String> = ctx
                    .model
                    .enum_constants(ctx.enum_def("ModifierType")?)?
                    .into_iter()
                    .map(|c| c.name)
                    .collect();
                let mut unknown_mod_type = 0usize;
                let mut empty_base_id = 0usize;
                let mut total_planned_xp: i128 = 0;
                let mut boss_groups = 0usize;
                for w in &first.waves {
                    for (id, count, xp, _, is_boss, _, _) in &w.enemy_groups {
                        let _ = id;
                        total_planned_xp += i128::from(*count) * i128::from(*xp);
                        if *is_boss {
                            boss_groups += 1;
                        }
                    }
                    for it in &w.items {
                        total_items += 1;
                        if it.base_item_id.is_empty() {
                            empty_base_id += 1;
                        }
                        for (s, m, _) in &it.modifiers {
                            if !stat_names.contains(s) {
                                unknown_stat += 1;
                            }
                            if !mod_names.contains(m) {
                                unknown_mod_type += 1;
                            }
                        }
                        if let Some((_, t, r)) = item_by_ptr
                            .iter()
                            .find(|(_, v)| v.0 == it.base_item_id)
                            .map(|(_, v)| v)
                        {
                            resolved += 1;
                            let tname = ctx.enum_value_name(item_type_def, *t)?;
                            *type_counts.entry(tname).or_insert(0) += 1;
                            let rname = ctx.enum_value_name(rarity_def, *r)?;
                            if rname != it.rarity {
                                rarity_mismatch += 1;
                            }
                        }
                    }
                }
                println!(
                    "  计划内容：敌人组总经验（count*xp 求和）= {total_planned_xp}，首领组数 {boss_groups}；物品条目 {total_items}，字典解析成功 {resolved}（空 baseItemId {empty_base_id}），按 ItemType 分布 {type_counts:?}，PlanItem.rarity 与 ItemData.Rarity 不一致条目 {rarity_mismatch}，未知 Stat 词条 {unknown_stat}，未知 ModifierType {unknown_mod_type}"
                );
                // 检查 dropId 重复情况（累计掉落统计去重参考）
                let mut drop_ids = HashSet::new();
                let mut empty_drop_ids = 0usize;
                let mut total_drop_refs = 0usize;
                let mut slot_values = std::collections::BTreeSet::new();
                let mut rarity_values = std::collections::BTreeSet::new();
                let mut wave_types = std::collections::BTreeSet::new();
                let mut wave_numbers: Vec<i32> = first.waves.iter().map(|w| w.wave).collect();
                wave_numbers.sort_unstable();
                let wave_1_based = !wave_numbers.is_empty()
                    && wave_numbers == (1..=wave_numbers.len() as i32).collect::<Vec<_>>();
                for w in &first.waves {
                    wave_types.insert(w.kind.clone());
                    for it in &w.items {
                        total_drop_refs += 1;
                        if it.drop_id.is_empty() {
                            empty_drop_ids += 1;
                        }
                        drop_ids.insert(it.drop_id.as_str());
                        slot_values.insert(it.slot.clone());
                        rarity_values.insert(it.rarity.clone());
                    }
                }
                let equip_slots: HashSet<String> = ctx
                    .model
                    .enum_constants(ctx.enum_def("EquipSlotType")?)?
                    .into_iter()
                    .map(|c| c.name)
                    .collect();
                let slot_in_equip = first
                    .waves
                    .iter()
                    .flat_map(|w| &w.items)
                    .filter(|it| equip_slots.contains(&it.slot))
                    .count();
                println!(
                    "  dropId 引用 {total_drop_refs} 条（空 {empty_drop_ids}），去重后 {} 个；槽位属于 EquipSlotType 常量名的条目 {slot_in_equip}；槽位集合 {slot_values:?}；品质字符串集合 {rarity_values:?}；波次类型集合 {wave_types:?}；波号严格 1..=N {wave_1_based}",
                    drop_ids.len()
                );
            } else {
                println!("  当前未放行预览（例如处于城镇），按规格不解析计划波次");
            }
            let _ = game_state_def;
            Ok(())
        },
    );

    section(
        "HashSet 解析器非空样本交叉核对",
        || -> Result<(), BoxError> {
            for tname in ["GameManager", "WaveManager"] {
                let idx = ctx.index(tname)?;
                let obj = if tname == "GameManager" {
                    ctx.singleton(idx)?.map(|(_, o)| o).unwrap_or(0)
                } else {
                    let gm = ctx
                        .singleton(ctx.index("GameManager")?)?
                        .ok_or("GameManager 为空")?;
                    let wm_off =
                        ctx.named_offset(ctx.index("GameManager")?, &gm.0, "WaveManager")?;
                    read_u64(ctx.process, gm.1 + wm_off)?
                };
                if obj == 0 {
                    continue;
                }
                let oc = ctx.object_class(obj)?;
                for f in ctx.model.fields(idx)? {
                    if f.is_static
                        || f.is_const
                        || !generic_of(&f.type_name, HASH_SET, "System.String")
                    {
                        continue;
                    }
                    let off = ctx.offset(&oc, &f)?;
                    let hs = read_u64(ctx.process, obj + off)?;
                    if hs == 0 {
                        continue;
                    }
                    let c = ctx.collection_int(hs, &["_count"])?;
                    let free = ctx.collection_int(hs, &["_freeCount"]).unwrap_or(0);
                    let parsed = ctx.string_set(hs)?;
                    println!(
                        "  {tname} 的 HashSet<string>（偏移 {off}）：计数 {}，解析 {}，一致 {}",
                        (c - free).max(0),
                        parsed.len(),
                        (c - free).max(0) as usize == parsed.len()
                    );
                }
            }
            Ok(())
        },
    );

    section(
        "角色等级、经验与升级公式重算",
        || -> Result<(), BoxError> {
            let pd = ctx
                .singleton(ctx.index("PlayerData")?)?
                .ok_or("PlayerData 单例为空")?;
            let pd_idx = ctx.index("PlayerData")?;
            let pd_class = ctx.object_class(pd.1)?;
            ctx.verify(&pd_class, pd_idx)?;
            let level_off = ctx.named_offset(pd_idx, &pd_class, "Level")?;
            let xp_off = ctx.named_offset(pd_idx, &pd_class, "CurrentXP")?;
            let level = ctx.decode_obscured_int(pd.1 + level_off)?;
            let xp = ctx.decode_obscured_long(pd.1 + xp_off)?;
            let gm = ctx
                .singleton(ctx.index("GameManager")?)?
                .ok_or("GameManager 为空")?;
            let pcc = ctx.ref_field(
                ctx.index("GameManager")?,
                &gm.0,
                gm.1,
                "PlayerCombatController",
            )?;
            let mut cross = String::from("战斗中 Player 对象当前为空");
            if pcc != 0 {
                let pcc_idx = ctx.index("PlayerCombatController")?;
                let pcc_class = ctx.object_class(pcc)?;
                ctx.verify(&pcc_class, pcc_idx)?;
                let player = ctx.ref_field(pcc_idx, &pcc_class, pcc, "Player")?;
                if player != 0 {
                    let char_idx = ctx.index("Character")?;
                    let pl_class = ctx.object_class(player)?;
                    let l_off = ctx.named_offset(char_idx, &pl_class, "_level")?;
                    let xp_off_p =
                        ctx.named_offset(ctx.index("Player")?, &pl_class, "CurrentXP")?;
                    let plv = ctx.decode_obscured_int(player + l_off)?;
                    let pxp = ctx.decode_obscured_long(player + xp_off_p)?;
                    cross = format!(
                        "战斗实体 Player 等级 {plv}、经验 {pxp}（与 PlayerData 一致：{}）",
                        plv == level && pxp == xp
                    );
                }
            }
            let config_obj = ctx.ref_field(ctx.index("GameManager")?, &gm.0, gm.1, "Config")?;
            let gc_idx = ctx.index("GameConfig")?;
            let gc_class = ctx.object_class(config_obj)?;
            ctx.verify(&gc_class, gc_idx)?;
            let cfg = XpConfig {
                mobs_l1: ctx.i32_field(gc_idx, &gc_class, config_obj, "MobsToLevelAtLevel1")?,
                mobs_l5: ctx.i32_field(gc_idx, &gc_class, config_obj, "MobsToLevelAtLevel5")?,
                mobs_l15: ctx.i32_field(gc_idx, &gc_class, config_obj, "MobsToLevelAtLevel15")?,
                mobs_l50: ctx.i32_field(gc_idx, &gc_class, config_obj, "MobsToLevelAtLevel50")?,
                mobs_max: ctx.i32_field(gc_idx, &gc_class, config_obj, "MobsToLevelAtMaxLevel")?,
                max_player_level: ctx.i32_field(gc_idx, &gc_class, config_obj, "MaxPlayerLevel")?,
                xp_per_base_health: ctx.f32_field(
                    gc_idx,
                    &gc_class,
                    config_obj,
                    "XpPerBaseHealth",
                )?,
                xp_per_level_scale: ctx.f32_field(
                    gc_idx,
                    &gc_class,
                    config_obj,
                    "XpPerLevelScale",
                )?,
                xp_zero_under_level: ctx.i32_field(
                    gc_idx,
                    &gc_class,
                    config_obj,
                    "XpZeroUnderLevel",
                )?,
            };
            println!("  PlayerData Level = {level}，CurrentXP = {xp}；{cross}");
            println!(
                "  XP 参数：MaxPlayerLevel={}，XpPerBaseHealth={}，XpPerLevelScale={}，XpZeroUnderLevel={}，Mobs节点=[{},{},{},{},{}]",
                cfg.max_player_level,
                cfg.xp_per_base_health,
                cfg.xp_per_level_scale,
                cfg.xp_zero_under_level,
                cfg.mobs_l1,
                cfg.mobs_l5,
                cfg.mobs_l15,
                cfg.mobs_l50,
                cfg.mobs_max
            );
            println!(
                "  重算：当前级升级所需 XP = {}，下一级所需 XP = {}；Level1/5/15/50 单怪基准经验 = {}/{}/{}/{}",
                xp_for_next_level(cfg, level),
                xp_for_next_level(cfg, level + 1),
                cit(cfg, 1),
                cit(cfg, 5),
                cit(cfg, 15),
                cit(cfg, 50)
            );
            Ok(())
        },
    );

    section(
        "背包材料余额口径与关卡前置/入场检查",
        || -> Result<(), BoxError> {
            let inv = ctx
                .singleton(ctx.index("Inventory")?)?
                .ok_or("Inventory 单例为空")?;
            let inv_idx = ctx.index("Inventory")?;
            let slots_array = read_u64(
                ctx.process,
                inv.1 + ctx.offset_at(inv_idx, &inv.0, 56, "InventorySlot[]")?,
            )?;
            let dict = read_u64(
                ctx.process,
                inv.1
                    + ctx.offset_at(
                        inv_idx,
                        &inv.0,
                        64,
                        &format!("{DICTIONARY}<ItemData, System.Int32>"),
                    )?,
            )?;
            let mat_dict = ctx.item_count_dictionary(dict)?;
            let slot_ptrs = ctx.ref_array(slots_array)?;
            let islot_idx = ctx.index("InventorySlot")?;
            let item_type_off_field =
                ctx.field(ctx.index("ItemData")?, false, |f| f.name == "Type")?;
            let type_off = u64::try_from(item_type_off_field.offset.ok_or("Type 无偏移")?)?;
            let material_value = ctx.enum_named_value(item_type_def, "Material")?;

            let slot_total_count = slot_ptrs.len();
            let mut slot_sum: HashMap<u64, i64> = HashMap::new();
            for sp in &slot_ptrs {
                let sc = ctx.object_class(*sp)?;
                ctx.verify(&sc, islot_idx)?;
                let item = ctx.ref_field(islot_idx, &sc, *sp, "Item")?;
                let count = ctx.i32_field(islot_idx, &sc, *sp, "Count")?;
                if item != 0 && count > 0 {
                    *slot_sum.entry(item).or_insert(0) += i64::from(count);
                }
            }
            let mut dict_material_total: i64 = 0;
            let mut dict_nonmaterial: usize = 0;
            let mut dict_vs_slot_equal = 0usize;
            let mut dict_vs_slot_diff = 0usize;
            for (item, count) in &mat_dict {
                let t = read_u32(ctx.process, item + type_off)? as i32;
                if t == material_value {
                    dict_material_total += i64::from(*count);
                    let s = slot_sum.get(item).copied().unwrap_or(0);
                    if s == i64::from(*count) {
                        dict_vs_slot_equal += 1;
                    } else {
                        dict_vs_slot_diff += 1;
                    }
                } else {
                    dict_nonmaterial += 1;
                }
            }
            let fuz_balance = |item: u64| -> Result<i64, BoxError> {
                if item == 0 {
                    return Ok(0);
                }
                let t = read_u32(ctx.process, item + type_off)? as i32;
                if t == material_value {
                    Ok(mat_dict
                        .iter()
                        .find(|(k, _)| *k == item)
                        .map_or(0, |(_, v)| i64::from(*v)))
                } else {
                    Ok(slot_sum.get(&item).copied().unwrap_or(0))
                }
            };
            println!(
                "  背包数组元素 {slot_total_count} 个（非空槽位 {len}），字典余额条目 {} 个（材料总数量 {dict_material_total}，非材料条目 {dict_nonmaterial}）；材料字典值与格子求和相等 {dict_vs_slot_equal} 项、不等 {dict_vs_slot_diff} 项",
                mat_dict.len(),
                len = slot_ptrs
                    .iter()
                    .map(|p| ctx
                        .object_class(*p)
                        .and_then(|sc| ctx.ref_field(islot_idx, &sc, *p, "Item")))
                    .filter(|r| matches!(r, Ok(v) if *v != 0))
                    .count()
            );

            // 遍历地图数组，重算前置解锁与按当前难度过滤的入场材料
            let normal_diff = ctx.enum_named_value(wd_def, "Normal")?;
            let diff_name = ctx.enum_value_name(wd_def, current_diff)?;
            let mask = if (0..32).contains(&current_diff) {
                1_i32 << current_diff
            } else {
                0
            };
            let map_idx = ctx.index("MapData")?;
            let prereq_f = ctx.field(map_idx, false, |f| f.name == "Prerequisite")?;
            let prereq_off = u64::try_from(prereq_f.offset.ok_or("Prerequisite 无偏移")?)?;
            let entry_req_f = ctx.field(map_idx, false, |f| f.name == "EntryRequirements")?;
            let entry_req_off =
                u64::try_from(entry_req_f.offset.ok_or("EntryRequirements 无偏移")?)?;
            let mreq_idx = ctx.index("MapEntryRequirement")?;
            let req_amount_f = ctx.field(ctx.index("MaterialRequirement")?, false, |f| {
                f.name == "Amount"
            })?;
            let req_item_f = ctx.field(ctx.index("MaterialRequirement")?, false, |f| {
                f.name == "Item"
            })?;
            let req_mask_f = ctx.field(mreq_idx, false, |f| f.name == "Difficulties")?;
            let req_amount_off = u64::try_from(req_amount_f.offset.ok_or("Amount 无偏移")?)?;
            let req_item_off = u64::try_from(req_item_f.offset.ok_or("Item 无偏移")?)?;
            let req_mask_off = u64::try_from(req_mask_f.offset.ok_or("Difficulties 无偏移")?)?;
            if let Some(mp0) = map_ptrs.first() {
                let mc0 = ctx.object_class(*mp0)?;
                ctx.verify(&mc0, map_idx)?;
                let _ = ctx.offset(&mc0, &prereq_f)?;
                let _ = ctx.offset(&mc0, &entry_req_f)?;
            }

            let mut null_prereq = 0usize;
            let mut prereq_non_null = 0usize;
            let mut exact_unlocked = 0usize;
            let mut any_diff_unlocked = 0usize;
            let mut diff_vs_any_diverge = 0usize;
            let mut map_key_in_sets = vec![0usize; completed_sets.len()];
            let mut maps_with_reqs = 0usize;
            let mut maps_passing_all_reqs = 0usize;
            let mut total_filtered_reqs = 0usize;
            let mut reqs_passing_balance = 0usize;
            let mut null_req_items = 0usize;

            for mp in &map_ptrs {
                let name = native_object_name(&ctx, *mp, name_off)?;
                for (i, (_, set)) in completed_sets.iter().enumerate() {
                    if let Some(n) = &name
                        && set.contains(n)
                    {
                        map_key_in_sets[i] += 1;
                    }
                }
                let prereq = read_u64(ctx.process, mp + prereq_off)?;
                let prereq_name = if prereq != 0 {
                    native_object_name(&ctx, prereq, name_off)?
                } else {
                    None
                };
                if prereq == 0 {
                    null_prereq += 1;
                }
                if prereq != 0 && prereq_name.is_some() {
                    prereq_non_null += 1;
                    let pn = prereq_name.as_deref().unwrap_or_default();
                    let exact = completed.contains(&exact_completed_key(
                        pn,
                        &diff_name,
                        &normal_diff_name(&ctx, wd_def, normal_diff)?,
                    ));
                    let mut any = completed.contains(pn);
                    if !any {
                        let prefix = format!("{pn}{DIFF_SEPARATOR}");
                        any = completed.iter().any(|k| k.starts_with(&prefix));
                    }
                    if exact {
                        exact_unlocked += 1;
                    }
                    if any {
                        any_diff_unlocked += 1;
                    }
                    if exact != any {
                        diff_vs_any_diverge += 1;
                    }
                }
                let reqs = ctx.ref_array(read_u64(ctx.process, mp + entry_req_off)?)?;
                let mut filtered_here = 0usize;
                let mut all_ok = true;
                for r in reqs {
                    let rc0 = ctx.object_class(r)?;
                    ctx.verify(&rc0, mreq_idx)?;
                    let _ = ctx.offset(&rc0, &req_mask_f)?;
                    let m = read_u32(ctx.process, r + req_mask_off)? as i32;
                    if m & mask == 0 {
                        continue;
                    }
                    filtered_here += 1;
                    total_filtered_reqs += 1;
                    let item = read_u64(ctx.process, r + req_item_off)?;
                    let amount = read_u32(ctx.process, r + req_amount_off)? as i32;
                    if item == 0 {
                        null_req_items += 1;
                        continue;
                    }
                    let bal = fuz_balance(item)?;
                    if bal >= i64::from(amount.max(0)) {
                        reqs_passing_balance += 1;
                    } else {
                        all_ok = false;
                    }
                }
                if filtered_here > 0 {
                    maps_with_reqs += 1;
                    if all_ok {
                        maps_passing_all_reqs += 1;
                    }
                }
            }
            let normal_val = normal_diff_name(&ctx, wd_def, normal_diff)?;
            let _ = normal_val;
            println!(
                "  地图数组元素 {} 个，原生名称偏移 {name_off:#x}（有效字符串 {name_valid}，去重 {name_distinct}，前置名落在地图名集合中 {prereq_name_hits}）",
                map_ptrs.len()
            );
            println!(
                "  各静态 HashSet 中原生地图名命中数：{map_key_in_sets:?}（与静态偏移顺序对应）"
            );
            println!(
                "  前置地图为空：{null_prereq}；前置地图非空且名称可读：{prereq_non_null}；当前难度精确完成即前置已解锁：{exact_unlocked}；任意难度完成即前置已解锁：{any_diff_unlocked}（两者结论不同 {diff_vs_any_diverge} 个）"
            );
            println!(
                "  当前难度掩码 {mask} 下有过滤后入场材料的地图 {maps_with_reqs} 个（全部材料足额 {maps_passing_all_reqs} 个）；条目总计 {total_filtered_reqs}（足额 {reqs_passing_balance}，Item 为空跳过 {null_req_items}）"
            );
            Ok(())
        },
    );

    section(
        "可选游戏处置日志（仅统计类别与条数，不读取正文用于展示）",
        || -> Result<(), BoxError> {
            let (holder_idx, holder_field) = log_static
                .as_ref()
                .map(|(i, f)| (*i, f))
                .ok_or("未找到日志列表静态字段")?;
            let (statics, off) = ctx.static_offset(holder_idx, holder_field)?;
            let list = read_u64(ctx.process, statics + off)?;
            if list == 0 {
                println!("  日志列表尚未创建");
                return Ok(());
            }
            let size = ctx.list_size(list)?;
            let lclass = ctx.object_class(list)?;
            let items_f = lclass.field("_items").ok_or("List 没有 _items")?;
            let items_arr = read_u64(ctx.process, list + u64::try_from(items_f.offset)?)?;
            let capacity = if items_arr == 0 {
                0
            } else {
                read_u64(ctx.process, items_arr + ctx.rt.offsets().array_length)?
            };
            let (entry_idx, cat_off) = log_entry.ok_or("日志条目类型未识别")?;
            let mut by_cat: BTreeMap<String, usize> = BTreeMap::new();
            if size > 0 && items_arr != 0 && u64::try_from(size)? <= capacity {
                let raw = read_bytes(
                    ctx.process,
                    items_arr + ctx.rt.offsets().array_data,
                    u64::try_from(size)? * 8,
                )?;
                for c in raw.as_chunks::<8>().0 {
                    let obj = u64::from_le_bytes(*c);
                    if obj == 0 {
                        continue;
                    }
                    ctx.verify(&ctx.object_class(obj)?, entry_idx)?;
                    let cat = read_u32(ctx.process, obj + cat_off)? as i32;
                    let name = ctx.enum_value_name(ctx.enum_def("NotificationCategory")?, cat)?;
                    *by_cat.entry(name).or_insert(0) += 1;
                }
            }
            println!("  日志当前条数 {size}，底层数组容量 {capacity}，类别分布 {by_cat:?}");
            Ok(())
        },
    );

    Ok(())
}

fn normal_diff_name(ctx: &Ctx, wd_def: u32, normal_val: i32) -> Result<String, BoxError> {
    ctx.enum_value_name(wd_def, normal_val)
}

impl Ctx<'_> {
    fn static_offset_field_at(&self, meta_off: i32, type_name: &str) -> Result<u64, BoxError> {
        let idx = self.index("difficulty_static")?;
        let class = self.class(idx)?;
        let field = self.field(idx, true, |f| {
            f.offset == Some(meta_off) && f.type_name == type_name
        })?;
        self.offset(&class, &field)
    }
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("错误：{e}");
            ExitCode::FAILURE
        }
    }
}
