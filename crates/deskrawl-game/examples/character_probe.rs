//! M11a 只读预研探针（`docs/m11a-spike.md`）：只读观察角色已穿戴槽位、当前英雄职业与基础属性、
//! 仆从装备与词条结构。不写游戏内存、不注入、不调用游戏函数、不模拟输入。
//!
//! ```text
//! cargo run -p deskrawl-game --example character_probe -- [--game <游戏目录>] [--pid <PID>]
//! ```
//!
//! 输出仅打印到控制台，用于整理预研结论；本文件与 `docs/m11a-spike.md` 不记录真实游戏文本、
//! 物品名称或 uid 原文。所有类型（含枚举与混淆字段）均按 metadata 中唯一的类型名取得，运行时类
//! 经类型信息引用槽或对象的类指针取得并核对类名、命名空间与 token，所用字段的偏移与 metadata 核对。

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::process::ExitCode;

use deskrawl_game::auxiliary::AuxiliaryRuntime;
use deskrawl_game::il2cpp::{RuntimeClass, read_class, type_info_slots_for};
use deskrawl_game::obscured::{self, ObscuredFloatLayout};
use deskrawl_game::process::{find_game_process, read_bytes, read_u32, read_u64};
use deskrawl_game::runtime::RuntimeTypes;
use deskrawl_game::{FieldInfo, GameConnection, GameInstall, GameModel, GameProcess, LogicalKey};

type BoxError = Box<dyn std::error::Error>;
/// `ref_key_value_dict` 的返回值：条目步长与 (键对象, 值字节) 列表。
type RefKeyValueDict = (u64, Vec<(u64, Vec<u8>)>);

const USAGE: &str = "用法：character_probe [--game <游戏目录>] [--pid <PID>]";

/// metadata 中按名称查找的类型（当前游戏版本下各自唯一）。
const TYPES: [&str; 33] = [
    "EquipmentUI",
    "EquipmentManager",
    "jr",
    "StatType",
    "GameManager",
    "PlayerData",
    "Player",
    "Character",
    "HeroData",
    "PlayerCombatController",
    "PlayerTownController",
    "PlayerFishingController",
    "SlaveManager",
    "SlaveData",
    "ItemData",
    "EquipSlotId",
    "EquipSlotType",
    "HeroClass",
    "PrimaryStat",
    "SlaveEquipSlot",
    "ItemType",
    "ItemRarity",
    "GameState",
    "SlaveSkillKind",
    "ModifierType",
    "SaveSystem",
    "SaveContainer",
    "SaveSlotRecord",
    "SaveData",
    "SavedEquipSlot",
    "SavedSlaveEquip",
    "CharacterMode",
    "ItemEffect",
];

const MAX_DICT_ENTRIES: u64 = 4096;
const MAX_STRING_CHARS: u64 = 256;
const MAX_ARRAY_LEN: u64 = 4096;

#[derive(Default)]
struct Args {
    game: Option<PathBuf>,
    pid: Option<u32>,
    items: Option<String>,
    power: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut parsed = Args::default();
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .and_then(|v| v.into_string().ok())
                .ok_or(format!("{name} 缺少参数"))
        };
        match arg.to_str() {
            Some("--game") => parsed.game = Some(PathBuf::from(value("--game")?)),
            Some("--pid") => {
                parsed.pid = Some(value("--pid")?.parse().map_err(|_| "--pid 需要整数")?);
            }
            Some("--items") => parsed.items = Some(value("--items")?),
            Some("--power") => parsed.power = true,
            _ => return Err(format!("无法识别的参数：{}", arg.to_string_lossy())),
        }
    }
    Ok(parsed)
}

/// 一次连接内的只读访问上下文。
struct Ctx<'a> {
    process: &'a GameProcess,
    model: &'a GameModel,
    rt: &'a RuntimeTypes,
    base: u64,
    slots: BTreeMap<u32, Vec<u32>>,
    names: BTreeMap<&'static str, u32>,
}

impl Ctx<'_> {
    fn index(&self, name: &str) -> Result<u32, BoxError> {
        self.names
            .get(name)
            .copied()
            .ok_or_else(|| format!("metadata 中没有唯一的类型 {name}").into())
    }

    fn verify(&self, class: &RuntimeClass, index: u32) -> Result<(), BoxError> {
        let info = self.model.type_info(index)?;
        if class.name != info.name || class.namespace != info.namespace || class.token != info.token
        {
            return Err(format!(
                "运行时类 {}.{} 与 metadata 的 {} 不一致",
                class.namespace, class.name, info.full_name
            )
            .into());
        }
        Ok(())
    }

    fn class(&self, index: u32) -> Result<RuntimeClass, BoxError> {
        let mut found = Vec::new();
        for rva in self.slots.get(&index).into_iter().flatten() {
            let value = read_u64(self.process, self.base + u64::from(*rva))?;
            if value != 0 && value & 1 == 0 && !found.contains(&value) {
                found.push(value);
            }
        }
        let address = match found.as_slice() {
            [one] => *one,
            [] => return Err("类型信息引用槽尚未被游戏初始化".into()),
            _ => return Err("类型信息引用槽给出多个不同的类指针".into()),
        };
        let class = read_class(self.process, self.rt.offsets(), address)?;
        self.verify(&class, index)?;
        Ok(class)
    }

    fn class_of_object(&self, object: u64, index: u32) -> Result<RuntimeClass, BoxError> {
        let address = read_u64(self.process, object + self.rt.offsets().object_class)?;
        let class = read_class(self.process, self.rt.offsets(), address)?;
        self.verify(&class, index)?;
        Ok(class)
    }

    fn field(
        &self,
        index: u32,
        is_static: bool,
        pred: impl Fn(&FieldInfo) -> bool,
    ) -> Result<FieldInfo, BoxError> {
        let fields: Vec<FieldInfo> = self
            .model
            .fields(index)?
            .into_iter()
            .filter(|f| f.is_static == is_static && !f.is_const && pred(f))
            .collect();
        match <[FieldInfo; 1]>::try_from(fields) {
            Ok([one]) => Ok(one),
            Err(v) => Err(format!("符合条件的字段有 {} 个（应恰好 1 个）", v.len()).into()),
        }
    }

    fn named_field(&self, index: u32, name: &str) -> Result<FieldInfo, BoxError> {
        self.field(index, false, |f| f.name == name)
    }

    fn offset(&self, class: &RuntimeClass, field: &FieldInfo) -> Result<u64, BoxError> {
        let metadata = field.offset.ok_or("字段没有偏移")?;
        let runtime = class.field(&field.name).map(|f| f.offset);
        if runtime != Some(metadata) {
            return Err(format!(
                "字段 {} 的运行时偏移 {runtime:?} 与 metadata 的 {metadata} 不一致",
                field.name
            )
            .into());
        }
        Ok(u64::try_from(metadata)?)
    }

    fn singleton(&self, index: u32) -> Result<Option<(RuntimeClass, u64)>, BoxError> {
        let full = self.model.type_info(index)?.full_name;
        let class = self.class(index)?;
        let field = self.field(index, true, |f| f.type_name == full)?;
        let statics = class.static_fields;
        if statics == 0 {
            return Ok(None);
        }
        let object = read_u64(self.process, statics + self.offset(&class, &field)?)?;
        Ok((object != 0).then_some((class, object)))
    }

    fn enum_name(&self, type_name: &str, value: i32) -> Result<String, BoxError> {
        let index = self.index(type_name)?;
        let name = self
            .model
            .enum_constants(index)?
            .into_iter()
            .find(|c| c.value == i64::from(value))
            .map_or_else(|| value.to_string(), |c| c.name);
        Ok(name)
    }

    fn enum_value(&self, type_name: &str, constant: &str) -> Result<i32, BoxError> {
        let index = self.index(type_name)?;
        let value = self
            .model
            .enum_constants(index)?
            .into_iter()
            .find(|c| c.name == constant)
            .map(|c| c.value)
            .ok_or_else(|| format!("{type_name} 没有常量 {constant}"))?;
        i32::try_from(value).map_err(|_| format!("{type_name}.{constant} 超出 32 位").into())
    }

    /// 引用类型列表（`List<T>`）中的非空元素对象。
    fn object_list(&self, list: u64) -> Result<Vec<u64>, BoxError> {
        if list == 0 {
            return Ok(Vec::new());
        }
        let offsets = self.rt.offsets();
        let class = read_class(
            self.process,
            offsets,
            read_u64(self.process, list + offsets.object_class)?,
        )?;
        let size_field = class.field("_size").ok_or("列表没有 _size 字段")?;
        let items_field = class.field("_items").ok_or("列表没有 _items 字段")?;
        let count = read_u32(self.process, list + u64::try_from(size_field.offset)?)?;
        if count > u32::try_from(MAX_ARRAY_LEN)? {
            return Err("列表长度不合理".into());
        }
        let items = read_u64(self.process, list + u64::try_from(items_field.offset)?)?;
        if count == 0 || items == 0 {
            return Ok(Vec::new());
        }
        let array_class = read_class(
            self.process,
            offsets,
            read_u64(self.process, items + offsets.object_class)?,
        )?;
        let elem = u64::from(array_class.element_size);
        if elem < 8 {
            return Err("列表元素不是引用类型".into());
        }
        let data = read_bytes(
            self.process,
            items + offsets.array_data,
            u64::from(count) * elem,
        )?;
        let mut out = Vec::new();
        for i in 0..count as usize {
            if let Some(ptr) = le_u64(&data, i * elem as usize)
                && ptr != 0
            {
                out.push(ptr);
            }
        }
        Ok(out)
    }

    fn read_str(&self, object: u64) -> Result<String, BoxError> {
        Ok(self.rt.string(self.process, object, MAX_STRING_CHARS)?)
    }

    /// 引用类型字段的值；字段不存在时返回 `None`。
    fn opt_ref(
        &self,
        index: u32,
        class: &RuntimeClass,
        object: u64,
        name: &str,
    ) -> Result<Option<u64>, BoxError> {
        let Some(field) = self.named_field(index, name).ok() else {
            return Ok(None);
        };
        Ok(Some(read_u64(
            self.process,
            object + self.offset(class, &field)?,
        )?))
    }

    fn list_len(&self, list: u64) -> Result<u32, BoxError> {
        if list == 0 {
            return Ok(0);
        }
        let offsets = self.rt.offsets();
        let class = read_class(
            self.process,
            offsets,
            read_u64(self.process, list + offsets.object_class)?,
        )?;
        let field = class.field("_size").ok_or("列表没有 _size 字段")?;
        Ok(read_u32(self.process, list + u64::try_from(field.offset)?)?)
    }

    fn dict_count(&self, dict: u64) -> Result<u32, BoxError> {
        if dict == 0 {
            return Ok(0);
        }
        let offsets = self.rt.offsets();
        let class = read_class(
            self.process,
            offsets,
            read_u64(self.process, dict + offsets.object_class)?,
        )?;
        let field = class.field("_count").ok_or("字典没有 _count 字段")?;
        Ok(read_u32(self.process, dict + u64::try_from(field.offset)?)?)
    }

    /// 键、值都是引用类型的字典的全部有效条目。
    fn ref_dict(&self, dict: u64) -> Result<Vec<(u64, u64)>, BoxError> {
        if dict == 0 || self.dict_count(dict)? == 0 {
            return Ok(Vec::new());
        }
        Ok(self
            .rt
            .dictionary_entries(self.process, dict, MAX_DICT_ENTRIES)?)
    }

    /// 值为引用类型的字典，键按 32 位枚举（或其他小整数）解释。
    fn int_key_ref_dict(&self, dict: u64) -> Result<Vec<(i32, u64)>, BoxError> {
        if dict == 0 || self.dict_count(dict)? == 0 {
            return Ok(Vec::new());
        }
        let layout = self.rt.dictionary_layout(self.process, dict)?;
        let count = u64::from(read_u32(self.process, dict + layout.count)?);
        let entries = read_u64(self.process, dict + layout.entries)?;
        if count == 0 || entries == 0 {
            return Ok(Vec::new());
        }
        let data = read_bytes(
            self.process,
            entries + self.rt.offsets().array_data,
            count * layout.stride,
        )?;
        let stride = usize::try_from(layout.stride)?;
        let at = |chunk: &[u8], off: u64| -> Option<usize> {
            usize::try_from(off).ok().filter(|&o| o < chunk.len())
        };
        let mut out = Vec::new();
        for chunk in data.chunks_exact(stride) {
            let (Some(k), Some(v)) = (at(chunk, layout.key), at(chunk, layout.value)) else {
                continue;
            };
            let value = chunk
                .get(v..v + 8)
                .map(|b| u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
                .unwrap_or(0);
            let key = chunk
                .get(k..k + 4)
                .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .unwrap_or(0);
            if value != 0 {
                out.push((key, value));
            }
        }
        Ok(out)
    }

    /// 键为 32 位枚举、值为值类型的字典的条目（枚举值 + 值字节）。
    fn int_key_struct_dict(&self, dict: u64) -> Result<Vec<(i32, Vec<u8>)>, BoxError> {
        if dict == 0 || self.dict_count(dict)? == 0 {
            return Ok(Vec::new());
        }
        let layout = self.rt.dictionary_layout(self.process, dict)?;
        let count = u64::from(read_u32(self.process, dict + layout.count)?);
        let entries = read_u64(self.process, dict + layout.entries)?;
        let stride = usize::try_from(layout.stride)?;
        let data = read_bytes(
            self.process,
            entries + self.rt.offsets().array_data,
            count * layout.stride,
        )?;
        let key_at = usize::try_from(layout.key)?;
        let value_at = usize::try_from(layout.value)?;
        let mut out = Vec::new();
        for chunk in data.chunks_exact(stride) {
            if let Some(key) = le_i32(chunk, key_at) {
                out.push((key, chunk.get(value_at..).unwrap_or_default().to_vec()));
            }
        }
        Ok(out)
    }

    /// 键为引用类型、值为值类型的字典的原始条目（每条给出键对象与值字节）。
    fn ref_key_value_dict(&self, dict: u64) -> Result<RefKeyValueDict, BoxError> {
        if dict == 0 || self.dict_count(dict)? == 0 {
            return Ok((0, Vec::new()));
        }
        let layout = self.rt.dictionary_layout(self.process, dict)?;
        let count = u64::from(read_u32(self.process, dict + layout.count)?);
        let entries = read_u64(self.process, dict + layout.entries)?;
        let stride = usize::try_from(layout.stride)?;
        if count == 0 || entries == 0 {
            return Ok((layout.stride, Vec::new()));
        }
        let data = read_bytes(
            self.process,
            entries + self.rt.offsets().array_data,
            count * layout.stride,
        )?;
        let key_at = usize::try_from(layout.key)?;
        let value_at = usize::try_from(layout.value)?;
        let mut out = Vec::new();
        for chunk in data.chunks_exact(stride) {
            let Some(kb) = chunk.get(key_at..key_at + 8) else {
                continue;
            };
            let key = u64::from_le_bytes([kb[0], kb[1], kb[2], kb[3], kb[4], kb[5], kb[6], kb[7]]);
            if key == 0 {
                continue;
            }
            let value = chunk.get(value_at..).unwrap_or_default().to_vec();
            out.push((key, value));
        }
        Ok((layout.stride, out))
    }

    /// `bool[]` 数组的长度与为真的个数。
    fn bool_array(&self, array: u64) -> Result<(u64, u64), BoxError> {
        if array == 0 {
            return Ok((0, 0));
        }
        let offsets = self.rt.offsets();
        let len = read_u64(self.process, array + offsets.array_length)?;
        if len > MAX_ARRAY_LEN {
            return Err("布尔数组长度不合理".into());
        }
        let data = read_bytes(self.process, array + offsets.array_data, len)?;
        Ok((len, data.iter().filter(|&&b| b != 0).count() as u64))
    }

    fn int_array(&self, array: u64) -> Result<Vec<i32>, BoxError> {
        if array == 0 {
            return Ok(Vec::new());
        }
        let offsets = self.rt.offsets();
        let len = read_u64(self.process, array + offsets.array_length)?;
        if len > MAX_ARRAY_LEN {
            return Err("整数数组长度不合理".into());
        }
        let data = read_bytes(self.process, array + offsets.array_data, len * 4)?;
        Ok(data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| i32::from_le_bytes(*b))
            .collect())
    }

    /// 值类型字段（如混淆包装结构）的原始字节。
    fn struct_bytes(
        &self,
        index: u32,
        class: &RuntimeClass,
        object: u64,
        name: &str,
        size: usize,
    ) -> Result<Option<Vec<u8>>, BoxError> {
        let Ok(field) = self.named_field(index, name) else {
            return Ok(None);
        };
        let offset = self.offset(class, &field)?;
        Ok(Some(read_bytes(
            self.process,
            object + offset,
            size as u64,
        )?))
    }
}

/// 设备实例的标量字段读取（与快照相同的布局计划）。
fn scalar(plan_field: deskrawl_game::plan::Scalar, bytes: &[u8]) -> Option<i64> {
    plan_field.read(bytes)
}

fn le_i32(b: &[u8], at: usize) -> Option<i32> {
    let raw = b.get(at..at + 4)?;
    Some(i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

fn le_i64(b: &[u8], at: usize) -> Option<i64> {
    let raw = b.get(at..at + 8)?;
    Some(i64::from_le_bytes([
        raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
    ]))
}

fn le_u64(b: &[u8], at: usize) -> Option<u64> {
    le_i64(b, at).map(|v| v as u64)
}

const HASH_BASIS: u32 = 0x811C_9DC6;
const HASH_PRIME: u32 = 0x0100_0192;

fn integrity_hash(bytes: &[u8]) -> u32 {
    let mut hash = HASH_BASIS;
    for byte in bytes {
        hash = (hash ^ u32::from(*byte)).wrapping_mul(HASH_PRIME);
    }
    hash | 1
}

/// 解码 `ObscuredInt`：对候选变换逐一用存储的校验值验证，返回唯一匹配的值。
fn decode_obscured_int(raw: &[u8]) -> String {
    let (Some(hash), Some(hidden), Some(key)) = (
        le_i32(raw, 0).map(|v| v as u32),
        le_i32(raw, 4).map(|v| v as u32),
        le_i32(raw, 8).map(|v| v as u32),
    ) else {
        return "字节不足".into();
    };
    if hash == 0 && hidden == 0 && key == 0 {
        return "0（默认）".into();
    }
    let mut candidates = Vec::new();
    let x = hidden ^ key;
    // 反汇编确认：value = (hiddenValue - currentCryptoKey) ^ currentCryptoKey。
    candidates.push(hidden.wrapping_sub(key) ^ key);
    candidates.push(x);
    candidates.push(obscured::decrypt_bits(hidden, key));
    candidates.push(hidden.swap_bytes() ^ key);
    candidates.push(x.swap_bytes());
    for shift in [8u32, 16, 24] {
        candidates.push(x.rotate_left(shift));
        candidates.push(x.rotate_right(shift));
    }
    for bits in candidates {
        if integrity_hash(&bits.to_le_bytes()) == hash {
            return format!("{}（校验通过）", bits as i32);
        }
    }
    format!("未确认（hash=0x{hash:08X} hidden=0x{hidden:08X} key=0x{key:08X}）")
}

/// 4 字节一组的变体 FNV-1a（不置最低位）。
fn fnv4(bytes: &[u8]) -> u32 {
    let mut hash = HASH_BASIS;
    for byte in bytes {
        hash = (hash ^ u32::from(*byte)).wrapping_mul(HASH_PRIME);
    }
    hash
}

/// `ObscuredLong` 的校验值：低 4 字节做 FNV 后乘一次乘数并算术右移 2 位，
/// 再异或高 4 字节的 FNV 结果（最低位置 1）——由 `lkq()` 反汇编确认。
fn integrity_hash_long(bits: u64) -> u32 {
    let bytes = bits.to_le_bytes();
    let low = fnv4(&bytes[..4]);
    let high = fnv4(&bytes[4..]) | 1;
    (((low as i32) >> 2) as u32) ^ high
}

/// 解码 `ObscuredLong`：与 `ObscuredInt` 相同的 `(hidden - key) ^ key` 变换，校验方式见上。
fn decode_obscured_long(raw: &[u8]) -> String {
    let Some(hash) = le_i32(raw, 0).map(|v| v as u32) else {
        return "字节不足".into();
    };
    let (Some(hidden), Some(key)) = (le_i64(raw, 8), le_i64(raw, 16)) else {
        return "字节不足".into();
    };
    if hash == 0 && hidden == 0 && key == 0 {
        return "0（默认）".into();
    }
    let value = hidden.wrapping_sub(key) ^ key;
    if integrity_hash_long(value as u64) == hash {
        format!("{value}（校验通过）")
    } else {
        format!("未确认（hash=0x{hash:08X}）")
    }
}

/// 解码 `ObscuredDouble`（由 `lhh()` 反汇编确认）：隐藏值按字节置换 [1,0,2,3,7,4,6,5] 后与密钥异或，
/// 校验值 = (位模式 >> 16) 的低 32 位 + 0x7E3779B9 + ((高 32 位 ^ 低 32 位) * 0x1F)。
fn decode_obscured_double(raw: &[u8]) -> String {
    let (Some(hash), Some(hidden), Some(key)) = (
        le_i32(raw, 0).map(|v| v as u32),
        le_i64(raw, 8).map(|v| v as u64),
        le_i64(raw, 16).map(|v| v as u64),
    ) else {
        return "字节不足".into();
    };
    if hash == 0 && hidden == 0 && key == 0 {
        return "0（默认）".into();
    }
    let p = hidden.to_le_bytes();
    let q = [p[1], p[0], p[2], p[3], p[7], p[4], p[6], p[5]];
    let bits = u64::from_le_bytes(q) ^ key;
    let lo = bits as u32;
    let hi = (bits >> 32) as u32;
    let mid = ((bits >> 16) & 0xFFFF_FFFF) as u32;
    let computed = mid
        .wrapping_add(0x7E37_79B9)
        .wrapping_add((hi ^ lo).wrapping_mul(0x1F));
    let value = f64::from_bits(bits);
    if computed == hash {
        format!("{value}（校验通过）")
    } else {
        format!("校验失败（值 {value}，计算 hash 0x{computed:08X}）")
    }
}

fn decode_obscured_float(raw: &[u8]) -> String {
    let layout = ObscuredFloatLayout {
        hash: 0,
        hidden: 4,
        key: 8,
        fake: 12,
    };
    match obscured::decode_raw(raw, &layout) {
        Some(Ok(value)) => format!("{value}"),
        Some(Err(err)) => format!("校验失败（{err}）"),
        None => "字节不足".into(),
    }
}

/// 物品实例注册表：物品唯一 ID → 装备实例对象。
fn registry_map(ctx: &Ctx) -> Result<HashMap<String, u64>, BoxError> {
    let rt = ctx.rt;
    let plan = rt.plan();
    let Some(registry_class) = rt.class_of(LogicalKey::ItemRegistry) else {
        return Err("物品注册表类未定位".into());
    };
    let statics = read_u64(
        ctx.process,
        registry_class + rt.offsets().class_static_fields,
    )?;
    if statics == 0 {
        return Err("物品注册表静态区为空".into());
    }
    let dictionary = read_u64(ctx.process, statics + plan.registry.dictionary)?;
    if dictionary == 0 {
        return Err("物品注册表字典为空".into());
    }
    let mut map = HashMap::new();
    for (key, value) in rt.dictionary_entries(ctx.process, dictionary, 100_000)? {
        if let Ok(uid) = rt.string(ctx.process, key, MAX_STRING_CHARS) {
            map.insert(uid, value);
        }
    }
    Ok(map)
}

fn print_item_header(ctx: &Ctx, item: u64, aux: &AuxiliaryRuntime) -> Result<String, BoxError> {
    let plan = &ctx.rt.plan().definition;
    let asset = aux
        .asset_of(ctx.process, ctx.rt, item)?
        .unwrap_or_else(|| "?".into());
    let bytes = read_bytes(ctx.process, item, plan.size)?;
    let item_type = scalar(plan.item_type, &bytes).unwrap_or(-1) as i32;
    let equip_slot = scalar(plan.equip_slot, &bytes).unwrap_or(-1) as i32;
    let rarity = scalar(plan.base_rarity, &bytes).unwrap_or(-1) as i32;
    let mask = scalar(plan.class_mask, &bytes).unwrap_or(-1) as i32;
    let item_type_name = ctx
        .enum_name("ItemType", item_type)
        .unwrap_or_else(|_| item_type.to_string());
    let slot_name = ctx
        .enum_name("EquipSlotType", equip_slot)
        .unwrap_or_else(|_| equip_slot.to_string());
    let rarity_name = ctx
        .enum_name("ItemRarity", rarity)
        .unwrap_or_else(|_| rarity.to_string());
    let classes = ctx
        .enum_name("HeroClass", mask)
        .unwrap_or_else(|_| format!("0x{mask:X}"));
    let subtype = ctx
        .class_of_object(item, ctx.index("ItemData")?)
        .map(|_| "ItemData 或派生")
        .unwrap_or("非 ItemData");
    Ok(format!(
        "asset={asset}（{subtype}）类型={item_type_name} 部位={slot_name} 品质={rarity_name} 职业={classes}"
    ))
}

/// 打印一个装备实例（GeneratedItemData）的等级、品质与词条。
fn print_instance(ctx: &Ctx, ptr: u64) -> Result<(), BoxError> {
    let offsets = ctx.rt.offsets();
    let plan = &ctx.rt.plan().instance;
    let affix = &ctx.rt.plan().affix;
    let bytes = read_bytes(ctx.process, ptr, plan.size)?;
    let level = scalar(plan.item_level, &bytes).unwrap_or(-1);
    let rarity = scalar(plan.rarity, &bytes).unwrap_or(-1);
    let rarity_name = ctx
        .enum_name("ItemRarity", rarity as i32)
        .unwrap_or_else(|_| rarity.to_string());
    let ancient = plan
        .is_ancient
        .and_then(|s| scalar(s, &bytes))
        .map_or("?".to_owned(), |v| (v != 0).to_string());
    let black_mist = plan
        .is_black_mist
        .and_then(|s| scalar(s, &bytes))
        .map_or("?".to_owned(), |v| (v != 0).to_string());
    let modifiers = le_u64(&bytes, usize::try_from(plan.modifiers)?).unwrap_or(0);
    let mut parts = Vec::new();
    if modifiers != 0 {
        let len = read_u64(ctx.process, modifiers + offsets.array_length)?;
        if len <= MAX_ARRAY_LEN {
            let data = read_bytes(
                ctx.process,
                modifiers + offsets.array_data,
                len * affix.stride,
            )?;
            for raw in data.chunks_exact(usize::try_from(affix.stride)?) {
                let stat = scalar(affix.stat, raw).unwrap_or(-1) as i32;
                let kind = scalar(affix.kind, raw).unwrap_or(-1) as i32;
                let stat_name = ctx
                    .enum_name("StatType", stat)
                    .unwrap_or_else(|_| stat.to_string());
                let kind_name = ctx
                    .enum_name("ModifierType", kind)
                    .unwrap_or_else(|_| kind.to_string());
                let value = match raw.get(usize::try_from(affix.value)?..) {
                    Some(tail) => match obscured::decode_raw(tail, &affix.obscured) {
                        Some(Ok(v)) => format!("{v}"),
                        Some(Err(err)) => format!("校验失败（{err}）"),
                        None => "字节不足".into(),
                    },
                    None => "字节不足".into(),
                };
                parts.push(format!("{stat_name}/{kind_name}={value}"));
            }
        }
    }
    println!(
        "    实例：等级={level} 品质={rarity_name} 远古={ancient} 黑雾={black_mist} 词条[{}]：{}",
        parts.len(),
        parts.join("；")
    );
    Ok(())
}

fn equipment(ctx: &Ctx, aux: &AuxiliaryRuntime) -> Result<(), BoxError> {
    let em = ctx.index("EquipmentManager")?;
    let Some((class, object)) = ctx.singleton(em)? else {
        println!("装备管理器：单例为空（游戏可能尚未进入角色）");
        return Ok(());
    };
    println!("装备管理器：单例存在（类 {}）", class.name);
    let slots_field = ctx.field(em, true, |f| f.name == "AllSlots")?;
    let array = read_u64(
        ctx.process,
        class.static_fields + ctx.offset(&class, &slots_field)?,
    )?;
    let mut slot_names = Vec::new();
    for value in ctx.int_array(array)? {
        slot_names.push(ctx.enum_name("EquipSlotId", value)?);
    }
    println!(
        "AllSlots（{} 个）：{}",
        slot_names.len(),
        slot_names.join(", ")
    );

    let odv_field = ctx.field(em, false, |f| f.name == "odv")?;
    let odv = read_u64(ctx.process, object + ctx.offset(&class, &odv_field)?)?;
    let odw_field = ctx.field(em, false, |f| f.name == "odw")?;
    let odw = read_u64(ctx.process, object + ctx.offset(&class, &odw_field)?)?;
    println!(
        "odv（Dictionary<EquipSlotId, ItemData>）：{} 条（_count={}）；odw（Dictionary<EquipSlotId, string>）：{} 条（_count={}）",
        ctx.int_key_ref_dict(odv)?.len(),
        ctx.dict_count(odv)?,
        ctx.int_key_ref_dict(odw)?.len(),
        ctx.dict_count(odw)?,
    );
    let mut uids = BTreeMap::new();
    for (slot, uid_obj) in ctx.int_key_ref_dict(odw)? {
        uids.insert(slot, ctx.read_str(uid_obj)?);
    }
    let registry = registry_map(ctx)?;
    for (slot, item) in ctx.int_key_ref_dict(odv)? {
        let slot_name = ctx.enum_name("EquipSlotId", slot)?;
        let header = print_item_header(ctx, item, aux)?;
        println!("槽 {slot_name}：{header}");
        if let Some(uid) = uids.get(&slot) {
            match registry.get(uid) {
                Some(&ptr) => print_instance(ctx, ptr)?,
                None => println!("    uid 长度 {}，未在物品注册表找到", uid.len()),
            }
        } else {
            println!("    没有对应的 uid 条目");
        }
    }
    Ok(())
}

fn hero(ctx: &Ctx, aux: &AuxiliaryRuntime) -> Result<(), BoxError> {
    let gm = ctx.index("GameManager")?;
    let Some((class, object)) = ctx.singleton(gm)? else {
        println!("游戏管理器：单例为空");
        return Ok(());
    };
    let state_field = ctx.named_field(gm, "oke")?;
    let state = read_u32(ctx.process, object + ctx.offset(&class, &state_field)?)? as i32;
    println!("游戏管理器：状态={}", ctx.enum_name("GameState", state)?);
    let heroes_field = ctx.named_field(gm, "AvailableHeroes")?;
    let heroes = read_u64(ctx.process, object + ctx.offset(&class, &heroes_field)?)?;
    let hero_count = ctx.list_len(heroes)?;
    let hero_field = ctx.field(gm, false, |f| f.name == "<ojx>k__BackingField")?;
    let hero_obj = read_u64(ctx.process, object + ctx.offset(&class, &hero_field)?)?;
    println!("可用英雄数：{hero_count}；当前英雄对象：{}", hero_obj != 0);
    if hero_obj != 0 {
        let hd = ctx.index("HeroData")?;
        let hclass = ctx.class_of_object(hero_obj, hd)?;
        let name_field = ctx.named_field(hd, "HeroName")?;
        let name_obj = read_u64(ctx.process, hero_obj + ctx.offset(&hclass, &name_field)?)?;
        let name_len = if name_obj != 0 {
            ctx.read_str(name_obj)?.chars().count()
        } else {
            0
        };
        let class_field = ctx.named_field(hd, "Class")?;
        let hero_class =
            read_u32(ctx.process, hero_obj + ctx.offset(&hclass, &class_field)?)? as i32;
        let primary_field = ctx.named_field(hd, "PrimaryStat")?;
        let primary =
            read_u32(ctx.process, hero_obj + ctx.offset(&hclass, &primary_field)?)? as i32;
        let weapon_field = ctx.named_field(hd, "StartingWeapon")?;
        let weapon = read_u64(ctx.process, hero_obj + ctx.offset(&hclass, &weapon_field)?)?;
        let weapon_asset = if weapon != 0 {
            aux.asset_of(ctx.process, ctx.rt, weapon)?
                .unwrap_or_else(|| "?".into())
        } else {
            "-".into()
        };
        let abilities_field = ctx.named_field(hd, "Abilities")?;
        let abilities = read_u64(
            ctx.process,
            hero_obj + ctx.offset(&hclass, &abilities_field)?,
        )?;
        println!(
            "HeroData：HeroName 字符数={name_len} 职业={} 主属性={} 起始武器={weapon_asset} 技能数={}",
            ctx.enum_name("HeroClass", hero_class)?,
            ctx.enum_name("PrimaryStat", primary)?,
            ctx.list_len(abilities)?,
        );
    }
    Ok(())
}

fn player_data(ctx: &Ctx) -> Result<(), BoxError> {
    let pd = ctx.index("PlayerData")?;
    let Some((class, object)) = ctx.singleton(pd)? else {
        println!("玩家数据：单例为空");
        return Ok(());
    };
    let level = ctx.struct_bytes(pd, &class, object, "Level", 16)?;
    let gold = ctx.struct_bytes(pd, &class, object, "Gold", 16)?;
    let xp = ctx.struct_bytes(pd, &class, object, "CurrentXP", 32)?;
    let int_field = |name: &str| -> Result<i64, BoxError> {
        let f = ctx.named_field(pd, name)?;
        Ok(le_i64(
            &read_bytes(ctx.process, object + ctx.offset(&class, &f)?, 8)?,
            0,
        )
        .unwrap_or(-1))
    };
    println!(
        "玩家数据：Level={} Gold={} XP={} MaxHP={} CurrentHP={} MaxMana={} CurrentMana={}",
        level
            .as_deref()
            .map_or("缺少字段".into(), decode_obscured_int),
        gold.as_deref()
            .map_or("缺少字段".into(), decode_obscured_int),
        xp.as_deref()
            .map_or("缺少字段".into(), decode_obscured_long),
        int_field("MaxHP")?,
        int_field("CurrentHP")?,
        int_field("MaxMana")?,
        int_field("CurrentMana")?,
    );
    Ok(())
}

/// 沿运行时类对象父类链查找与 metadata 类型一致的基类。
fn ancestor_class(ctx: &Ctx, class: &RuntimeClass, index: u32) -> Result<RuntimeClass, BoxError> {
    let info = ctx.model.type_info(index)?;
    let mut current = class.clone();
    for _ in 0..32 {
        if current.token == info.token
            && current.name == info.name
            && current.namespace == info.namespace
        {
            return Ok(current);
        }
        if current.parent == 0 {
            break;
        }
        current = read_class(ctx.process, ctx.rt.offsets(), current.parent)?;
    }
    Err(format!("{} 的父类链中没有 {}", class.name, info.full_name).into())
}

fn character_snapshot(ctx: &Ctx, player: u64) -> Result<(), BoxError> {
    let ch = ctx.index("Character")?;
    let pl = ctx.index("Player")?;
    let player_class = ctx.class_of_object(player, pl)?;
    let class = ancestor_class(ctx, &player_class, ch)?;
    let level = ctx.struct_bytes(ch, &class, player, "_level", 16)?;
    let max_health = ctx.struct_bytes(ch, &class, player, "BaseMaxHealth", 32)?;
    let damage = ctx.struct_bytes(ch, &class, player, "BaseDamage", 32)?;
    let primary = ctx.struct_bytes(pl, &player_class, player, "BasePrimaryStat", 20)?;
    println!(
        "Character 基类字段：_level={} BaseMaxHealth={} BaseDamage={}",
        level
            .as_deref()
            .map_or("缺少字段".into(), decode_obscured_int),
        max_health
            .as_deref()
            .map_or("缺少字段".into(), decode_obscured_long),
        damage
            .as_deref()
            .map_or("缺少字段".into(), decode_obscured_long),
    );
    println!(
        "Player 自身字段：BasePrimaryStat={}",
        primary
            .as_deref()
            .map_or("缺少字段".into(), decode_obscured_float),
    );
    // Player 自身：属性字典与装备效果列表。
    let pclass = player_class;
    let mut lists = Vec::new();
    for name in ["pnb", "pnd", "prs"] {
        if let Some(ptr) = ctx.opt_ref(pl, &pclass, player, name)? {
            lists.push(format!("{name}(效果列表)={}", ctx.list_len(ptr)?));
        }
    }
    for name in ["prr", "pru"] {
        if let Some(ptr) = ctx.opt_ref(pl, &pclass, player, name)? {
            lists.push(format!("{name}(词条列表)={}", ctx.list_len(ptr)?));
        }
    }
    println!("Player 列表字段：{}", lists.join(" "));
    let mut dicts = Vec::new();
    for name in ["pmu", "pmv", "pmy", "pmz", "pni", "pnj", "pnk"] {
        if let Some(ptr) = ctx.opt_ref(pl, &pclass, player, name)? {
            let count = ctx.dict_count(ptr)?;
            let keys = match name {
                "pmu" | "pmy" => {
                    let entries = ctx.int_key_struct_dict(ptr)?;
                    let mut names = Vec::new();
                    for (stat, value) in entries {
                        names.push(format!(
                            "{}={}",
                            ctx.enum_name("StatType", stat)?,
                            decode_obscured_double(&value)
                        ));
                    }
                    format!("（{}）", names.join(", "))
                }
                _ => String::new(),
            };
            dicts.push(format!("{name}={count}{keys}"));
        }
    }
    println!(
        "Player 属性字典（Dictionary<StatType, ObscuredDouble> 条目数）：{}",
        dicts.join(" ")
    );
    Ok(())
}

fn player(ctx: &Ctx) -> Result<(), BoxError> {
    let gm = ctx.index("GameManager")?;
    let Some((class, object)) = ctx.singleton(gm)? else {
        return Ok(());
    };
    for controller in [
        "PlayerCombatController",
        "PlayerTownController",
        "PlayerFishingController",
    ] {
        let Some(ctrl) = ctx.opt_ref(gm, &class, object, controller)? else {
            println!("{controller}：GameManager 没有该字段");
            continue;
        };
        if ctrl == 0 {
            println!("{controller}：引用为空");
            continue;
        }
        let ci = ctx.index(controller)?;
        let cclass = ctx.class_of_object(ctrl, ci)?;
        let Some(player) = ctx.opt_ref(ci, &cclass, ctrl, "Player")? else {
            println!("{controller}：没有 Player 字段");
            continue;
        };
        println!(
            "{controller}：Player 引用{}",
            if player == 0 { "为空" } else { "非空" }
        );
        if player != 0 {
            character_snapshot(ctx, player)?;
            return Ok(());
        }
    }
    Ok(())
}

/// 仆从管理器：定义表、每仆从的装备、等级与经验映射、解锁/槽位状态。
fn slaves(ctx: &Ctx, aux: &AuxiliaryRuntime) -> Result<(), BoxError> {
    let sm = ctx.index("SlaveManager")?;
    let Some((class, object)) = ctx.singleton(sm)? else {
        println!("仆从管理器：单例为空");
        return Ok(());
    };
    println!("仆从管理器：单例存在（类 {}）", class.name);
    let get = |name: &str| -> Result<u64, BoxError> {
        let field = ctx.named_field(sm, name)?;
        Ok(read_u64(ctx.process, object + ctx.offset(&class, &field)?)?)
    };
    let pcr = get("pcr")?;
    let pcs = get("pcs")?;
    let pcu = get("pcu")?;
    let pcv = get("pcv")?;
    let pcw = get("pcw")?;
    let pdf = get("pdf")?;
    let pda = get("pda")?;
    let pdb = get("pdb")?;
    let pde = get("pde")?;
    let pdg_field = ctx.named_field(sm, "pdg")?;
    let pdg = read_u32(ctx.process, object + ctx.offset(&class, &pdg_field)?)? as i32;
    let pdh_field = ctx.named_field(sm, "pdh")?;
    let pdh = read_u32(ctx.process, object + ctx.offset(&class, &pdh_field)?)? as i32;

    let mut slave_names: HashMap<u64, String> = HashMap::new();
    for (key, value) in ctx.ref_dict(pcr)? {
        slave_names.insert(value, ctx.read_str(key)?);
    }
    println!(
        "pcr（string→SlaveData）{} 条（_count={}）；pcv（List<SlaveData>）{} 个",
        slave_names.len(),
        ctx.dict_count(pcr)?,
        ctx.list_len(pcv)?
    );
    let label = |ptr: u64| -> String {
        slave_names
            .get(&ptr)
            .map_or_else(|| format!("<0x{ptr:X}>"), Clone::clone)
    };
    println!(
        "pcw={}；pdf={}；pdg={}；pdh={}",
        if pcw == 0 { "空".into() } else { label(pcw) },
        if pdf == 0 { "空".into() } else { label(pdf) },
        ctx.enum_name("SlaveSkillKind", pdg)?,
        pdh,
    );

    // 每仆从的装备（Dictionary<SlaveData, ItemData>）。
    let pairs = ctx.ref_dict(pcs)?;
    println!(
        "pcs（SlaveData→ItemData）{} 条（_count={}）",
        pairs.len(),
        ctx.dict_count(pcs)?
    );
    for (slave, item) in pairs {
        let sd = ctx.index("SlaveData")?;
        let sclass = ctx.class_of_object(slave, sd)?;
        let species_field = ctx.named_field(sd, "Species")?;
        let species = read_u32(ctx.process, slave + ctx.offset(&sclass, &species_field)?)? as i32;
        let capacity_field = ctx.named_field(sd, "Capacity")?;
        let capacity = read_u32(ctx.process, slave + ctx.offset(&sclass, &capacity_field)?)? as i32;
        let item_type = if item != 0 {
            print_item_header(ctx, item, aux)?
        } else {
            "空".into()
        };
        println!(
            "    仆从 {}：种族={} 容量={capacity} 装备：{item_type}",
            label(slave),
            ctx.enum_name("SlaveSpecies", species)
                .unwrap_or_else(|_| "?".into()),
        );
        // 仆从装备定义上的固定词条（FixedStats，StatModifier[]）。
        if item != 0 {
            let id = ctx.index("ItemData")?;
            let iclass = ctx.class_of_object(item, id)?;
            let stats = ctx.named_field(id, "FixedStats")?;
            let array = read_u64(ctx.process, item + ctx.offset(&iclass, &stats)?)?;
            let affix = &ctx.rt.plan().affix;
            if array != 0 {
                let len = read_u64(ctx.process, array + ctx.rt.offsets().array_length)?;
                let mut parts = Vec::new();
                if len <= MAX_ARRAY_LEN {
                    let data = read_bytes(
                        ctx.process,
                        array + ctx.rt.offsets().array_data,
                        len * affix.stride,
                    )?;
                    for raw in data.chunks_exact(usize::try_from(affix.stride)?) {
                        let stat = scalar(affix.stat, raw).unwrap_or(-1) as i32;
                        let kind = scalar(affix.kind, raw).unwrap_or(-1) as i32;
                        let stat_name = ctx
                            .enum_name("StatType", stat)
                            .unwrap_or_else(|_| stat.to_string());
                        let kind_name = ctx
                            .enum_name("ModifierType", kind)
                            .unwrap_or_else(|_| kind.to_string());
                        let value = match raw.get(usize::try_from(affix.value)?..) {
                            Some(tail) => match obscured::decode_raw(tail, &affix.obscured) {
                                Some(Ok(v)) => format!("{v}"),
                                Some(Err(err)) => format!("校验失败（{err}）"),
                                None => "字节不足".into(),
                            },
                            None => "字节不足".into(),
                        };
                        parts.push(format!("{stat_name}/{kind_name}={value}"));
                    }
                }
                println!(
                    "        固定词条 FixedStats[{}]：{}",
                    parts.len(),
                    parts.join("；")
                );
            } else {
                println!("        FixedStats 为空");
            }
        }
    }

    // 等级/经验映射：Dictionary<SlaveData, ValueTuple<int, long>> 与 Dictionary<SlaveData, long>。
    let (_, pda_entries) = match ctx.ref_key_value_dict(pda) {
        Ok(v) => v,
        Err(e) => {
            println!("pda 暂不可读（{e}）");
            (0, Vec::new())
        }
    };
    let mut parts = Vec::new();
    for (slave, value) in &pda_entries {
        let level = le_i32(value, 0).unwrap_or(-1);
        let xp = le_i64(value, 8).unwrap_or(-1);
        parts.push(format!("{}:等级={level},经验={xp}", label(*slave)));
    }
    println!(
        "pda（SlaveData→(int,long)）{} 条：{}",
        pda_entries.len(),
        parts.join("；")
    );
    let (_, pdb_entries) = match ctx.ref_key_value_dict(pdb) {
        Ok(v) => v,
        Err(e) => {
            println!("pdb 暂不可读（{e}）");
            (0, Vec::new())
        }
    };
    let mut parts = Vec::new();
    for (slave, value) in &pdb_entries {
        parts.push(format!(
            "{}={}",
            label(*slave),
            le_i64(value, 0).unwrap_or(-1)
        ));
    }
    println!(
        "pdb（SlaveData→long）{} 条：{}",
        pdb_entries.len(),
        parts.join("；")
    );

    // pcu：每仆从的进度（SlaveManager+jr：int、long、int[]、int[]）。
    let pcu_entries = match ctx.ref_dict(pcu) {
        Ok(v) => v,
        Err(e) => {
            println!("pcu 暂不可读（{e}）");
            Vec::new()
        }
    };
    let mut parts = Vec::new();
    for (slave, progress) in &pcu_entries {
        let jr = ctx.index("jr")?;
        let jclass = ctx.class_of_object(*progress, jr)?;
        let read_ref = |name: &str| -> Result<u64, BoxError> {
            let f = ctx.named_field(jr, name)?;
            Ok(read_u64(ctx.process, *progress + ctx.offset(&jclass, &f)?)?)
        };
        let int_field = |name: &str| -> Result<i64, BoxError> {
            let f = ctx.named_field(jr, name)?;
            Ok(le_i64(
                &read_bytes(ctx.process, *progress + ctx.offset(&jclass, &f)?, 8)?,
                0,
            )
            .unwrap_or(-1))
        };
        let arr_a = ctx.int_array(read_ref("pcf")?)?;
        let arr_b = ctx.int_array(read_ref("pcg")?)?;
        parts.push(format!(
            "{}:pcd={},pce={},pcf={},pcg={}",
            label(*slave),
            int_field("pcd")?,
            int_field("pce")?,
            arr_a.len(),
            arr_b.len()
        ));
    }
    println!(
        "pcu（SlaveData→进度）{} 条：{}",
        pcu_entries.len(),
        parts.join("；")
    );

    let (de_len, de_true) = ctx.bool_array(pde)?;
    println!("pde（bool[]）长度 {de_len}，为真 {de_true}");
    let pdd_field = ctx.field(sm, true, |f| f.name == "pdd")?;
    let pdd_array = read_u64(
        ctx.process,
        class.static_fields + ctx.offset(&class, &pdd_field)?,
    )?;
    let mut slots = Vec::new();
    for value in ctx.int_array(pdd_array)? {
        slots.push(ctx.enum_name("SlaveEquipSlot", value)?);
    }
    println!("静态 pdd（SlaveEquipSlot[]）：{}", slots.join(", "));
    Ok(())
}

/// 存档系统：SaveContainer 的本地与在线槽位记录（SaveSlotRecord → SaveData）。
fn save_data(ctx: &Ctx) -> Result<(), BoxError> {
    let ss = ctx.index("SaveSystem")?;
    let Some((class, object)) = ctx.singleton(ss)? else {
        println!("存档系统：单例为空");
        return Ok(());
    };
    let oyc_field = ctx.named_field(ss, "oyc")?;
    let container = read_u64(ctx.process, object + ctx.offset(&class, &oyc_field)?)?;
    if container == 0 {
        println!("存档系统：SaveContainer 为空");
        return Ok(());
    }
    let sc = ctx.index("SaveContainer")?;
    let cclass = ctx.class_of_object(container, sc)?;
    for list_name in ["LocalSlots", "OnlineSlots"] {
        let list_field = ctx.named_field(sc, list_name)?;
        let list = read_u64(ctx.process, container + ctx.offset(&cclass, &list_field)?)?;
        let records = ctx.object_list(list)?;
        println!("存档容器 {list_name}：{} 条", records.len());
        for (i, record) in records.iter().enumerate() {
            let sr = ctx.index("SaveSlotRecord")?;
            let rclass = ctx.class_of_object(*record, sr)?;
            let int_field = |name: &str| -> Result<i32, BoxError> {
                let f = ctx.named_field(sr, name)?;
                Ok(read_u32(ctx.process, *record + ctx.offset(&rclass, &f)?)? as i32)
            };
            let mode = ctx.enum_name("CharacterMode", int_field("Mode")?)?;
            let data_field = ctx.named_field(sr, "Data")?;
            let sd_ptr = read_u64(ctx.process, *record + ctx.offset(&rclass, &data_field)?)?;
            println!(
                "  记录 {i}：模式={mode} 等级={} Data={}",
                int_field("Level")?,
                sd_ptr != 0
            );
            if sd_ptr == 0 {
                continue;
            }
            let sd = ctx.index("SaveData")?;
            let dclass = ctx.class_of_object(sd_ptr, sd)?;
            let str_len = |name: &str| -> Result<usize, BoxError> {
                let f = ctx.named_field(sd, name)?;
                let ptr = read_u64(ctx.process, sd_ptr + ctx.offset(&dclass, &f)?)?;
                if ptr == 0 {
                    return Ok(0);
                }
                Ok(ctx.read_str(ptr)?.chars().count())
            };
            let int_field = |name: &str| -> Result<i64, BoxError> {
                let f = ctx.named_field(sd, name)?;
                let size = if f.type_name == "System.Int32" { 4 } else { 8 };
                let raw = read_bytes(ctx.process, sd_ptr + ctx.offset(&dclass, &f)?, size)?;
                Ok(match size {
                    4 => le_i32(&raw, 0).map_or(-1, i64::from),
                    _ => le_i64(&raw, 0).unwrap_or(-1),
                })
            };
            let ref_field = |name: &str| -> Result<u64, BoxError> {
                let f = ctx.named_field(sd, name)?;
                Ok(read_u64(ctx.process, sd_ptr + ctx.offset(&dclass, &f)?)?)
            };
            let equip_list = ref_field("EquipmentSlots")?;
            let equip = ctx.object_list(equip_list)?;
            println!(
                "      SaveData：等级={} 最大生命={} 最大伤害={} SelectedHero 字符数={} ActiveSlave 字符数={} EquipmentSlots={}",
                int_field("Level")?,
                int_field("BaseMaxHealth")?,
                int_field("BaseDamage")?,
                str_len("SelectedHero")?,
                str_len("ActiveSlave")?,
                equip.len()
            );
            let ses = ctx.index("SavedEquipSlot")?;
            for slot in equip {
                let sclass = ctx.class_of_object(slot, ses)?;
                let field_len = |name: &str| -> Result<usize, BoxError> {
                    let f = ctx.named_field(ses, name)?;
                    let ptr = read_u64(ctx.process, slot + ctx.offset(&sclass, &f)?)?;
                    Ok(if ptr == 0 {
                        0
                    } else {
                        ctx.read_str(ptr)?.chars().count()
                    })
                };
                let slot_id = {
                    let f = ctx.named_field(ses, "SlotId")?;
                    let ptr = read_u64(ctx.process, slot + ctx.offset(&sclass, &f)?)?;
                    if ptr == 0 {
                        "-".to_owned()
                    } else {
                        ctx.read_str(ptr)?
                    }
                };
                println!(
                    "      已穿戴存档：SlotId={slot_id} ItemName 字符数={} ItemUid 字符数={}",
                    field_len("ItemName")?,
                    field_len("ItemUid")?
                );
            }
            let slave_equip = ref_field("SlaveEquip")?;
            if slave_equip != 0 {
                let se = ctx.index("SavedSlaveEquip")?;
                let seclass = ctx.class_of_object(slave_equip, se)?;
                let borrowed = ctx.named_field(se, "BorrowedSlave")?;
                let borrowed_ptr =
                    read_u64(ctx.process, slave_equip + ctx.offset(&seclass, &borrowed)?)?;
                let kind = ctx.named_field(se, "BorrowedKind")?;
                let kind_val =
                    read_u32(ctx.process, slave_equip + ctx.offset(&seclass, &kind)?)? as i32;
                let index = ctx.named_field(se, "BorrowedIndex")?;
                let index_val =
                    read_u32(ctx.process, slave_equip + ctx.offset(&seclass, &index)?)? as i32;
                println!(
                    "      SlaveEquip：BorrowedSlave 字符数={} BorrowedKind={} BorrowedIndex={index_val}",
                    if borrowed_ptr == 0 {
                        0
                    } else {
                        ctx.read_str(borrowed_ptr)?.chars().count()
                    },
                    ctx.enum_name("SlaveSkillKind", kind_val)?
                );
            }
        }
    }
    Ok(())
}

/// 物品定义表中按装备部位分类的数量，以及 `EquipSlotType.Minion` 的装备（仆从装备）细节。
fn minion_items(ctx: &Ctx, aux: &AuxiliaryRuntime) -> Result<(), BoxError> {
    let ss = ctx.index("SaveSystem")?;
    let Some((class, object)) = ctx.singleton(ss)? else {
        return Ok(());
    };
    let field = ctx.named_field(ss, "oyx")?;
    let dictionary = read_u64(ctx.process, object + ctx.offset(&class, &field)?)?;
    let entries = ctx.ref_dict(dictionary)?;
    let plan = &ctx.rt.plan().definition;
    let affix = &ctx.rt.plan().affix;
    let minion_slot = ctx.enum_value("EquipSlotType", "Minion")?;
    let mut counts: BTreeMap<i32, usize> = BTreeMap::new();
    let mut minion = Vec::new();
    for (_, item) in entries {
        let bytes = read_bytes(ctx.process, item, plan.size)?;
        let slot = scalar(plan.equip_slot, &bytes).unwrap_or(-1) as i32;
        *counts.entry(slot).or_default() += 1;
        if slot != minion_slot {
            continue;
        }
        let asset = aux
            .asset_of(ctx.process, ctx.rt, item)?
            .unwrap_or_else(|| "?".into());
        let item_type = ctx.enum_name(
            "ItemType",
            scalar(plan.item_type, &bytes).unwrap_or(-1) as i32,
        )?;
        let rarity = ctx.enum_name(
            "ItemRarity",
            scalar(plan.base_rarity, &bytes).unwrap_or(-1) as i32,
        )?;
        // FixedStats（StatModifier[]）。
        let id = ctx.index("ItemData")?;
        let obj_class = read_class(
            ctx.process,
            ctx.rt.offsets(),
            read_u64(ctx.process, item + ctx.rt.offsets().object_class)?,
        )?;
        let iclass = ancestor_class(ctx, &obj_class, id)?;
        // FixedStats 声明在 ItemData 上；子类（如 RandomEquipment）对象的基类字段偏移与 metadata 相同。
        let stats_field = ctx.named_field(id, "FixedStats")?;
        let stats_off = u64::try_from(stats_field.offset.ok_or("FixedStats 没有偏移")?)?;
        let array = read_u64(ctx.process, item + stats_off)?;
        let mut stats = Vec::new();
        if array != 0 {
            let len = read_u64(ctx.process, array + ctx.rt.offsets().array_length)?;
            if len <= MAX_ARRAY_LEN {
                let data = read_bytes(
                    ctx.process,
                    array + ctx.rt.offsets().array_data,
                    len * affix.stride,
                )?;
                for raw in data.chunks_exact(usize::try_from(affix.stride)?) {
                    let stat = scalar(affix.stat, raw).unwrap_or(-1) as i32;
                    let kind = scalar(affix.kind, raw).unwrap_or(-1) as i32;
                    let value = match raw.get(usize::try_from(affix.value)?..) {
                        Some(tail) => match obscured::decode_raw(tail, &affix.obscured) {
                            Some(Ok(v)) => format!("{v}"),
                            Some(Err(err)) => format!("校验失败（{err}）"),
                            None => "字节不足".into(),
                        },
                        None => "字节不足".into(),
                    };
                    stats.push(format!(
                        "{}/{kind}={value}",
                        ctx.enum_name("StatType", stat)?
                    ));
                }
            }
        }
        // 实际运行时类名（ItemData 的派生类）、Effect 枚举、EquipmentEffects 数组、AncientOf。
        let effect_field = ctx.named_field(id, "Effect")?;
        let effect = read_u32(ctx.process, item + ctx.offset(&iclass, &effect_field)?)? as i32;
        let effects_field = ctx.named_field(id, "EquipmentEffects")?;
        let effects_array = read_u64(ctx.process, item + ctx.offset(&iclass, &effects_field)?)?;
        let effects_len = if effects_array == 0 {
            0
        } else {
            read_u64(ctx.process, effects_array + ctx.rt.offsets().array_length)?
        };
        let ancient_field = ctx.named_field(id, "AncientOf")?;
        let ancient_of = read_u64(ctx.process, item + ctx.offset(&iclass, &ancient_field)?)?;
        let effect_name = ctx
            .enum_name("ItemEffect", effect)
            .unwrap_or_else(|_| effect.to_string());
        minion.push(format!(
            "{asset}[{}.{}]({item_type},{rarity},Effect={effect_name},EquipmentEffects={effects_len},AncientOf={},FixedStats[{}]={})",
            obj_class.namespace,
            obj_class.name,
            ancient_of != 0,
            stats.len(),
            stats.join(";")
        ));
    }
    let mut summary = Vec::new();
    for (slot, count) in &counts {
        let name = ctx
            .enum_name("EquipSlotType", *slot)
            .unwrap_or_else(|_| slot.to_string());
        summary.push(format!("{name}={count}"));
    }
    println!("物品定义按装备部位：{}", summary.join(" "));
    println!(
        "EquipSlotType.Minion（{minion_slot}）装备 {} 件：{}",
        minion.len(),
        minion.join(" ")
    );
    Ok(())
}

/// 列出某个 `EquipSlotType` 的全部物品定义（资源名、类型、基础品质、固定词条数），用于构造测试夹具。
fn list_slot_items(ctx: &Ctx, aux: &AuxiliaryRuntime, slot_name: &str) -> Result<(), BoxError> {
    let ss = ctx.index("SaveSystem")?;
    let Some((class, object)) = ctx.singleton(ss)? else {
        println!("存档系统：单例为空");
        return Ok(());
    };
    let field = ctx.named_field(ss, "oyx")?;
    let dictionary = read_u64(ctx.process, object + ctx.offset(&class, &field)?)?;
    let entries = ctx.ref_dict(dictionary)?;
    let plan = &ctx.rt.plan().definition;
    let wanted = ctx.enum_value("EquipSlotType", slot_name)?;
    let id = ctx.index("ItemData")?;
    for (_, item) in entries {
        let bytes = read_bytes(ctx.process, item, plan.size)?;
        let slot = scalar(plan.equip_slot, &bytes).unwrap_or(-1) as i32;
        if slot != wanted {
            continue;
        }
        let asset = aux
            .asset_of(ctx.process, ctx.rt, item)?
            .unwrap_or_else(|| "?".into());
        let item_type = ctx.enum_name(
            "ItemType",
            scalar(plan.item_type, &bytes).unwrap_or(-1) as i32,
        )?;
        let rarity = ctx.enum_name(
            "ItemRarity",
            scalar(plan.base_rarity, &bytes).unwrap_or(-1) as i32,
        )?;
        // FixedStats 声明在 ItemData 上；子类（如 RandomEquipment）对象的基类字段偏移与 metadata 相同。
        let stats_field = ctx.named_field(id, "FixedStats")?;
        let stats_off = u64::try_from(stats_field.offset.ok_or("FixedStats 没有偏移")?)?;
        let array = read_u64(ctx.process, item + stats_off)?;
        let stats_len = if array == 0 {
            0
        } else {
            read_u64(ctx.process, array + ctx.rt.offsets().array_length)?
        };
        let classes = ctx.enum_name(
            "HeroClass",
            scalar(plan.class_mask, &bytes).unwrap_or(-1) as i32,
        )?;
        println!("{asset} | {item_type} | {rarity} | FixedStats={stats_len} | 职业={classes}");
    }
    Ok(())
}

/// 读取角色面板的静态属性权重表（EquipmentUI 的三个静态 `(StatType, double)[]`）。
fn power_tables(ctx: &Ctx) -> Result<(), BoxError> {
    let ui = ctx.index("EquipmentUI")?;
    let class = ctx.class(ui)?;
    if class.static_fields == 0 {
        println!("EquipmentUI 静态区尚未初始化");
        return Ok(());
    }
    let offsets = ctx.rt.offsets();
    for name in ["qcs", "qct", "qcu"] {
        let field = ctx.field(ui, true, |f| f.name == name)?;
        let array = read_u64(
            ctx.process,
            class.static_fields + ctx.offset(&class, &field)?,
        )?;
        if array == 0 {
            println!("{name}: 空");
            continue;
        }
        let len = read_u64(ctx.process, array + offsets.array_length)?;
        if len > MAX_ARRAY_LEN {
            println!("{name}: 长度 {len} 不合理");
            continue;
        }
        let arr_class = read_class(
            ctx.process,
            offsets,
            read_u64(ctx.process, array + offsets.object_class)?,
        )?;
        let elem = u64::from(arr_class.element_size);
        if elem < 16 {
            println!("{name}: 元素大小 {elem} 不合理");
            continue;
        }
        let data = read_bytes(ctx.process, array + offsets.array_data, len * elem)?;
        let mut parts = Vec::new();
        for i in 0..len as usize {
            let chunk = &data[i * elem as usize..(i + 1) * elem as usize];
            let stat = le_i32(chunk, 0).unwrap_or(-1);
            let weight = le_i64(chunk, 8)
                .map(|v| f64::from_bits(v as u64))
                .unwrap_or(f64::NAN);
            let stat_name = ctx
                .enum_name("StatType", stat)
                .unwrap_or_else(|_| stat.to_string());
            parts.push(format!("{stat_name}={weight}"));
        }
        println!(
            "{name}（{} 项，元素大小 {elem}）：{}",
            parts.len(),
            parts.join(" ")
        );
    }
    Ok(())
}

fn run(args: &Args) -> Result<(), BoxError> {
    let conn = GameConnection::connect(args.game.as_deref(), args.pid)?;
    let pid = conn.pid();
    let process = GameProcess::open(find_game_process(Some(pid))?)?;
    let install = GameInstall::from_dir(conn.game_dir())?;
    let model = GameModel::load(&install)?;
    let mut names = BTreeMap::new();
    let mut missing = Vec::new();
    for name in TYPES {
        match model.metadata().find_types("", name)?.as_slice() {
            [one] => {
                names.insert(name, *one);
            }
            _ => missing.push(name),
        }
    }
    let indices: Vec<u32> = names.values().copied().collect();
    let slots = type_info_slots_for(model.pe(), &model, &indices)?;
    let ctx = Ctx {
        process: &process,
        model: &model,
        rt: conn.runtime(),
        base: conn.game_assembly_base(),
        slots,
        names,
    };
    println!(
        "连接：PID {pid}，metadata 版本 {}",
        model.metadata().version()
    );
    if !missing.is_empty() {
        println!("未唯一找到的类型：{}", missing.join(", "));
    }
    if args.power {
        return power_tables(&ctx);
    }
    let aux = conn
        .save_system()
        .map_err(|e| format!("存档系统未唯一识别：{e}"))?;
    if let Some(slot) = &args.items {
        return list_slot_items(&ctx, aux, slot);
    }
    let report = |what: &str, r: Result<(), BoxError>| {
        if let Err(e) = r {
            println!("{what}读取失败：{e}");
        }
    };
    report("装备管理器", equipment(&ctx, aux));
    report("英雄与职业", hero(&ctx, aux));
    report("玩家数据", player_data(&ctx));
    report("玩家对象", player(&ctx));
    report("存档数据", save_data(&ctx));
    report("仆从管理器", slaves(&ctx, aux));
    report("仆从装备条目", minion_items(&ctx, aux));
    Ok(())
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("{err}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("错误：{err}");
            ExitCode::FAILURE
        }
    }
}
