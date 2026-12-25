//! M8 托管预研探针（`docs/managed-spike.md`）：只读打印游戏循环状态，不写游戏内存、不注入、
//! 不调用游戏函数、不模拟输入。
//!
//! ```text
//! cargo run -p deskrawl-game --example state_probe -- [--game <游戏目录>] [--pid <PID>]
//!     [--watch <秒>] [--rounds <次数>] [--scalars] [--receivers]
//! ```
//!
//! 每次采样打印：
//! - 存档系统：角色模式、游戏状态是否为游玩中、是否正在保存、待保存标志（M7 已有的读取）；
//! - 游戏管理器：游戏状态枚举、是否有当前地图与本局计划、计划的波次数、场上敌人与掉落物数量；
//! - 区域管理器：当前区域枚举（战斗、城镇、钓鱼）；
//! - 玩家战斗控制器：玩家状态枚举（含死亡）；
//! - 马车：容量与车上掉落物数量；马车自动化：按品质、按部位的处理方式与三个开关；
//! - 地图完成界面：静态布尔字段；
//! - 面板登记表（静态 `HashSet<面板基类>`）的面板数，以及面板基类各布尔字段为真的面板数
//!   （游戏用原生 `activeInHierarchy` 判断面板是否打开，这些只是候选代理信号）；
//! - 背包：容量、格子数与非空格子数（经 M3b 快照）。
//!
//! `--scalars` 另外列出上述对象的全部标量实例字段，用于观察波次进度等混淆字段的含义。
//!
//! `--receivers` 另外打印进程内执行器（M8c，`docs/executor-spike.md`）调用批量方法时用到的
//! 单例是否存在、其原生 Unity 对象是否存活，以及商人面板“全部出售”所读的筛选开关的值。
//!
//! 定位方式：未混淆的类按类名在 metadata 中取得，混淆的面板登记表按“唯一一个有
//! `HashSet<面板基类>` 静态字段的类型”识别；枚举字段按枚举常量名识别。运行时类经类型信息
//! 引用槽或对象的类指针取得，并核对类名、token 与所用字段的偏移。输出只打印到控制台。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use deskrawl_game::il2cpp::{RuntimeClass, read_class, type_info_slots_for};
use deskrawl_game::metadata::element;
use deskrawl_game::process::{find_game_process, read_bytes, read_u32, read_u64};
use deskrawl_game::runtime::RuntimeTypes;
use deskrawl_game::{FieldInfo, GameConnection, GameInstall, GameModel, GameProcess};

type BoxError = Box<dyn std::error::Error>;

const USAGE: &str = "用法：state_probe [--game <游戏目录>] [--pid <PID>] [--watch <秒>] \
    [--rounds <次数>] [--scalars] [--receivers]";
const DEFAULT_ROUNDS: u64 = 60;
const MAX_DICTIONARY_ENTRIES: u64 = 256;
const CLASSES: [&str; 9] = [
    "PanelBase",
    "GameManager",
    "GameAreaManager",
    "WaveManager",
    "HorseCarriage",
    "PlayerCombatController",
    "CarriageAutomation",
    "CombatMapCompletionUI",
    "RunPlan",
];
/// 三个批量方法的接收对象与它们在执行中读取的单例。
const RECEIVERS: [&str; 8] = [
    "Inventory",
    "Storage",
    "CombatAutomationSystem",
    "SaveSystem",
    "PlayerData",
    "MerchantUI",
    "SalvagePanelUI",
    "StorageUI",
];
const MERCHANT_PANEL: &str = "MerchantUI";
const TOGGLE: &str = "UnityEngine.UI.Toggle";
const TOGGLE_IS_ON: &str = "m_IsOn";
/// `UnityEngine.Object` 保存原生对象指针的字段；原生对象销毁后为 0。
const NATIVE_POINTER: &str = "m_CachedPtr";
const PANEL_BASE: &str = "PanelBase";
const HASH_SET: &str = "System.Collections.Generic.HashSet";
const LIST: &str = "System.Collections.Generic.List";
const DICTIONARY: &str = "System.Collections.Generic.Dictionary";

#[derive(Default)]
struct Args {
    game: Option<PathBuf>,
    pid: Option<u32>,
    watch: Option<u64>,
    rounds: Option<u64>,
    scalars: bool,
    receivers: bool,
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
            Some("--watch") => {
                parsed.watch = Some(value("--watch")?.parse().map_err(|_| "--watch 需要整数")?);
            }
            Some("--rounds") => {
                parsed.rounds = Some(
                    value("--rounds")?
                        .parse()
                        .map_err(|_| "--rounds 需要整数")?,
                );
            }
            Some("--scalars") => parsed.scalars = true,
            Some("--receivers") => parsed.receivers = true,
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
    panels: Option<u32>,
}

impl Ctx<'_> {
    fn index(&self, name: &str) -> Result<u32, BoxError> {
        self.names
            .get(name)
            .copied()
            .ok_or_else(|| format!("metadata 中没有唯一的类型 {name}").into())
    }

    /// 核对运行时类的类名、命名空间与 token。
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

    /// 经类型信息引用槽取得并核对运行时类。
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
            0 => return Err("类型信息引用槽尚未被游戏初始化".into()),
            n => return Err(format!("类型信息引用槽给出 {n} 个不同的类指针").into()),
        };
        let class = read_class(self.process, self.rt.offsets(), address)?;
        self.verify(&class, index)?;
        Ok(class)
    }

    /// 由对象的类指针取得并核对运行时类。
    fn class_of_object(&self, object: u64, index: u32) -> Result<RuntimeClass, BoxError> {
        let address = read_u64(self.process, object + self.rt.offsets().object_class)?;
        let class = read_class(self.process, self.rt.offsets(), address)?;
        self.verify(&class, index)?;
        Ok(class)
    }

    /// 唯一满足 `pred` 的字段（`is_static` 指定静态或实例）。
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

    /// 字段偏移：运行时类中同名字段的偏移必须与 metadata 一致。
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

    /// 类型为自身的静态字段（单例）所指的对象；为空时返回 `None`。
    fn singleton(&self, index: u32) -> Result<Option<(RuntimeClass, u64)>, BoxError> {
        let full = self.model.type_info(index)?.full_name;
        let class = self.class(index)?;
        let field = self.field(index, true, |f| f.type_name == full)?;
        let statics = read_u64(
            self.process,
            class.address + self.rt.offsets().class_static_fields,
        )?;
        if statics == 0 {
            return Ok(None);
        }
        let object = read_u64(self.process, statics + self.offset(&class, &field)?)?;
        Ok((object != 0).then_some((class, object)))
    }

    /// Unity 对象的原生指针字段值；类不派生自 `UnityEngine.Object` 时返回 `None`。
    fn native_pointer(&self, class: &RuntimeClass, object: u64) -> Result<Option<u64>, BoxError> {
        let mut current = class.parent;
        for _ in 0..32 {
            if current == 0 {
                return Ok(None);
            }
            let parent = read_class(self.process, self.rt.offsets(), current)?;
            if parent.namespace == "UnityEngine" && parent.name == "Object" {
                let field = parent
                    .field(NATIVE_POINTER)
                    .ok_or("UnityEngine.Object 没有原生指针字段")?;
                return Ok(Some(read_u64(
                    self.process,
                    object + u64::try_from(field.offset)?,
                )?));
            }
            current = parent.parent;
        }
        Ok(None)
    }

    fn read_int(&self, address: u64, kind: u8) -> Result<String, BoxError> {
        let width = match kind {
            element::BOOLEAN | element::I1 | element::U1 => 1,
            element::I2 | element::U2 | element::CHAR => 2,
            element::I4 | element::U4 | element::R4 => 4,
            element::I8 | element::U8 | element::R8 => 8,
            _ => return Err(format!("不支持的标量种类 {kind}").into()),
        };
        let bytes = read_bytes(self.process, address, width)?;
        let mut b = [0u8; 8];
        b[..bytes.len()].copy_from_slice(&bytes);
        let raw = u64::from_le_bytes(b);
        Ok(match kind {
            element::R4 => format!("{}", f32::from_bits(raw as u32)),
            element::R8 => format!("{}", f64::from_bits(raw)),
            element::I4 => format!("{}", raw as u32 as i32),
            element::I8 => format!("{}", raw as i64),
            _ => format!("{raw}"),
        })
    }

    /// 枚举字段的类型定义索引（非枚举返回 `None`）。
    fn enum_of(&self, field: &FieldInfo) -> Result<Option<u32>, BoxError> {
        let ty = self.model.il2cpp_type(field.type_index)?;
        let Some(def) = self.model.type_definition_of(&ty)? else {
            return Ok(None);
        };
        Ok(self.model.type_info(def)?.is_enum.then_some(def))
    }

    /// 含全部 `constants` 的唯一枚举实例字段，读出值与常量名。
    fn enum_field(
        &self,
        index: u32,
        class: &RuntimeClass,
        object: u64,
        constants: &[&str],
    ) -> Result<String, BoxError> {
        let mut found = Vec::new();
        for f in self.model.fields(index)? {
            if f.is_static || f.is_const {
                continue;
            }
            let Some(def) = self.enum_of(&f)? else {
                continue;
            };
            let names = self.model.enum_constants(def)?;
            if constants.iter().all(|c| names.iter().any(|n| n.name == *c)) {
                found.push((f, names));
            }
        }
        let [(field, names)] = <[_; 1]>::try_from(found)
            .map_err(|v| format!("含 {constants:?} 的枚举字段有 {} 个", v.len()))?;
        let value = read_u32(self.process, object + self.offset(class, &field)?)? as i32;
        let name = names
            .iter()
            .find(|n| n.value == i64::from(value))
            .map_or("?", |n| n.name.as_str());
        Ok(format!("{name}（{value}）"))
    }

    /// 引用类型实例字段的值（对象地址，0 表示空）。
    fn reference(
        &self,
        index: u32,
        class: &RuntimeClass,
        object: u64,
        pred: impl Fn(&FieldInfo) -> bool,
    ) -> Result<u64, BoxError> {
        let field = self.field(index, false, pred)?;
        Ok(read_u64(
            self.process,
            object + self.offset(class, &field)?,
        )?)
    }

    /// 运行时泛型集合对象中按名称取得的 `int` 字段。
    fn collection_int(&self, object: u64, name: &str) -> Result<i32, BoxError> {
        let class = read_u64(self.process, object + self.rt.offsets().object_class)?;
        let class = read_class(self.process, self.rt.offsets(), class)?;
        let field = class
            .field(name)
            .ok_or_else(|| format!("{} 没有字段 {name}", class.name))?;
        Ok(read_u32(self.process, object + u64::try_from(field.offset)?)? as i32)
    }

    fn list_len(&self, list: u64) -> Result<Option<i32>, BoxError> {
        if list == 0 {
            return Ok(None);
        }
        Ok(Some(self.collection_int(list, "_size")?))
    }

    /// `HashSet<T>` 的有效条目数：`_count` 减去 `_freeCount`。
    fn set_len(&self, set: u64) -> Result<Option<i32>, BoxError> {
        if set == 0 {
            return Ok(None);
        }
        let count = self.collection_int(set, "_count")?;
        let free = self.collection_int(set, "_freeCount").unwrap_or(0);
        Ok(Some(count - free))
    }

    /// 元素为引用类型的 `HashSet<T>` 的有效元素。新布局（`_entries`）条目的 `Next` 不小于 -1 时
    /// 有效；旧布局（`_slots`，范围到 `_lastIndex`）槽的 `hashCode` 非负时有效。
    fn set_objects(&self, set: u64) -> Result<Vec<u64>, BoxError> {
        if set == 0 {
            return Ok(Vec::new());
        }
        let offsets = self.rt.offsets();
        let class = read_class(
            self.process,
            offsets,
            read_u64(self.process, set + offsets.object_class)?,
        )?;
        let (entries_field, count_name, valid_name, value_name, min_valid) =
            match class.field("_entries") {
                Some(f) => (f, "_count", "Next", "Value", -1),
                None => (
                    class
                        .field("_slots")
                        .ok_or("集合既没有 _entries 也没有 _slots 字段")?,
                    "_lastIndex",
                    "hashCode",
                    "value",
                    0,
                ),
            };
        let count = u64::try_from(self.collection_int(set, count_name)?)?;
        let entries = read_u64(self.process, set + u64::try_from(entries_field.offset)?)?;
        if entries == 0 || count == 0 {
            return Ok(Vec::new());
        }
        let len = read_u64(self.process, entries + offsets.array_length)?;
        if count > len || len > MAX_DICTIONARY_ENTRIES {
            return Err("集合条目数不合理".into());
        }
        let array = read_class(
            self.process,
            offsets,
            read_u64(self.process, entries + offsets.object_class)?,
        )?;
        let entry = read_class(self.process, offsets, array.element_class)?;
        let header = i64::from(entry.instance_size) - i64::from(array.element_size);
        let at = |name: &str| -> Result<usize, BoxError> {
            let f = entry
                .field(name)
                .ok_or_else(|| format!("集合条目没有字段 {name}"))?;
            Ok(usize::try_from(i64::from(f.offset) - header)?)
        };
        let (next, value) = (at(valid_name)?, at(value_name)?);
        let stride = u64::from(array.element_size);
        let data = read_bytes(self.process, entries + offsets.array_data, count * stride)?;
        let mut out = Vec::new();
        for chunk in data.chunks(usize::try_from(stride)?) {
            let n = chunk
                .get(next..next + 4)
                .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]));
            let v = chunk
                .get(value..value + 8)
                .map(|b| u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]));
            if let (Some(n), Some(v)) = (n, v)
                && n >= min_valid
                && v != 0
            {
                out.push(v);
            }
        }
        Ok(out)
    }

    /// 键、值都是 `int` 枚举的字典的有效条目，按条目数组顺序。条目的 `next` 不小于 -1 时有效。
    fn enum_dictionary(&self, dictionary: u64) -> Result<Vec<(i32, i32)>, BoxError> {
        if dictionary == 0 {
            return Ok(Vec::new());
        }
        let offsets = self.rt.offsets();
        let count = u64::try_from(self.collection_int(dictionary, "_count")?)?;
        let class = read_class(
            self.process,
            offsets,
            read_u64(self.process, dictionary + offsets.object_class)?,
        )?;
        let entries_field = class.field("_entries").ok_or("字典没有 _entries 字段")?;
        let entries = read_u64(
            self.process,
            dictionary + u64::try_from(entries_field.offset)?,
        )?;
        if entries == 0 || count == 0 {
            return Ok(Vec::new());
        }
        let len = read_u64(self.process, entries + offsets.array_length)?;
        if count > len || len > MAX_DICTIONARY_ENTRIES {
            return Err("字典条目数不合理".into());
        }
        let array = read_class(
            self.process,
            offsets,
            read_u64(self.process, entries + offsets.object_class)?,
        )?;
        let entry = read_class(self.process, offsets, array.element_class)?;
        // 值类型字段的运行时偏移是装箱偏移；装箱大小减去数组元素大小即对象头大小。
        let header = i64::from(entry.instance_size) - i64::from(array.element_size);
        let at = |name: &str| -> Result<u64, BoxError> {
            let f = entry
                .field(name)
                .ok_or_else(|| format!("字典条目没有字段 {name}"))?;
            Ok(u64::try_from(i64::from(f.offset) - header)?)
        };
        let (next, key, value) = (at("next")?, at("key")?, at("value")?);
        let stride = u64::from(array.element_size);
        let data = read_bytes(self.process, entries + offsets.array_data, count * stride)?;
        let word = |chunk: &[u8], o: u64| -> Option<i32> {
            let o = usize::try_from(o).ok()?;
            let b = chunk.get(o..o + 4)?;
            Some(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        };
        let mut out = Vec::new();
        for chunk in data.chunks(usize::try_from(stride)?) {
            if let (Some(n), Some(k), Some(v)) =
                (word(chunk, next), word(chunk, key), word(chunk, value))
                && n >= -1
            {
                out.push((k, v));
            }
        }
        Ok(out)
    }

    /// 对象的全部标量实例字段（`名称=值`）。
    fn scalars(&self, index: u32, class: &RuntimeClass, object: u64) -> Result<String, BoxError> {
        let mut out = Vec::new();
        for f in self.model.fields(index)? {
            if f.is_static || f.is_const {
                continue;
            }
            let Some(kind) = self.model.scalar_kind(f.type_index)? else {
                continue;
            };
            let Ok(offset) = self.offset(class, &f) else {
                continue;
            };
            out.push(format!(
                "{}={}",
                f.name,
                self.read_int(object + offset, kind)?
            ));
        }
        Ok(out.join(" "))
    }

    fn enum_name(&self, def: u32, value: i32) -> Result<String, BoxError> {
        Ok(self
            .model
            .enum_constants(def)?
            .into_iter()
            .find(|c| c.value == i64::from(value))
            .map_or_else(|| value.to_string(), |c| c.name))
    }
}

fn generic_of(type_name: &str, generic: &str, args: &str) -> bool {
    type_name == format!("{generic}<{args}>")
}

fn game_manager(ctx: &Ctx, scalars: bool) -> Result<(), BoxError> {
    let gm = ctx.index("GameManager")?;
    let Some((class, object)) = ctx.singleton(gm)? else {
        println!("游戏管理器：单例为空");
        return Ok(());
    };
    let state = ctx.enum_field(gm, &class, object, &["MainMenu", "Playing"])?;
    let map = ctx.reference(gm, &class, object, |f| f.type_name == "MapData")?;
    let plan = ctx.reference(gm, &class, object, |f| f.type_name == "RunPlan")?;
    let enemies = ctx.reference(gm, &class, object, |f| {
        generic_of(&f.type_name, LIST, "Enemy")
    })?;
    let drops = ctx.reference(gm, &class, object, |f| {
        generic_of(&f.type_name, LIST, "LootDrop")
    })?;
    let waves = if plan == 0 {
        None
    } else {
        let rp = ctx.index("RunPlan")?;
        let rp_class = ctx.class_of_object(plan, rp)?;
        let array = ctx.reference(rp, &rp_class, plan, |f| f.type_name == "RunWave[]")?;
        if array == 0 {
            None
        } else {
            Some(read_u64(
                ctx.process,
                array + ctx.rt.offsets().array_length,
            )?)
        }
    };
    println!(
        "游戏管理器：状态 {state}；当前地图 {}；本局计划 {}（波次 {waves:?}）；敌人 {:?}；地面掉落 {:?}",
        map != 0,
        plan != 0,
        ctx.list_len(enemies)?,
        ctx.list_len(drops)?
    );
    if scalars {
        println!("    标量：{}", ctx.scalars(gm, &class, object)?);
    }
    let follow = |name: &'static str| -> Result<Option<(u32, RuntimeClass, u64)>, BoxError> {
        let index = ctx.index(name)?;
        let child = ctx.reference(gm, &class, object, |f| f.type_name == name)?;
        if child == 0 {
            return Ok(None);
        }
        Ok(Some((index, ctx.class_of_object(child, index)?, child)))
    };
    match follow("WaveManager")? {
        Some((index, c, o)) => {
            println!("波次管理器：已存在");
            if scalars {
                println!("    标量：{}", ctx.scalars(index, &c, o)?);
            }
        }
        None => println!("波次管理器：空"),
    }
    match follow("PlayerCombatController")? {
        Some((index, c, o)) => println!(
            "玩家战斗控制器：玩家状态 {}",
            ctx.enum_field(index, &c, o, &["Running", "Attacking", "Dead"])?
        ),
        None => println!("玩家战斗控制器：空"),
    }
    match follow("HorseCarriage")? {
        Some((index, c, o)) => {
            let capacity = ctx.field(index, false, |f| f.name == "Capacity")?;
            let capacity = read_u32(ctx.process, o + ctx.offset(&c, &capacity)?)? as i32;
            let mut piles = Vec::new();
            for f in ctx.model.fields(index)? {
                if !f.is_static && generic_of(&f.type_name, LIST, "LootDrop") {
                    let list = read_u64(ctx.process, o + ctx.offset(&c, &f)?)?;
                    piles.push(ctx.list_len(list)?);
                }
            }
            println!("马车：容量字段 {capacity}；掉落物列表条目 {piles:?}");
            if scalars {
                println!("    标量：{}", ctx.scalars(index, &c, o)?);
            }
        }
        None => println!("马车：空"),
    }
    Ok(())
}

fn area_manager(ctx: &Ctx) -> Result<(), BoxError> {
    let am = ctx.index("GameAreaManager")?;
    match ctx.singleton(am)? {
        Some((class, object)) => println!(
            "区域管理器：当前区域 {}",
            ctx.enum_field(am, &class, object, &["Combat", "Town", "Fishing"])?
        ),
        None => println!("区域管理器：单例为空"),
    }
    Ok(())
}

fn carriage_automation(ctx: &Ctx) -> Result<(), BoxError> {
    let ca = ctx.index("CarriageAutomation")?;
    let Some((class, object)) = ctx.singleton(ca)? else {
        println!("马车自动化：单例为空");
        return Ok(());
    };
    let mut parts = Vec::new();
    for f in ctx.model.fields(ca)? {
        if f.is_static || f.is_const {
            continue;
        }
        if f.type_name == "System.Boolean" {
            let v = read_bytes(ctx.process, object + ctx.offset(&class, &f)?, 1)?;
            parts.push(format!(
                "{}={}",
                f.name,
                v.first().copied().unwrap_or(0) != 0
            ));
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
        let Some((key_name, value_name)) = rest.split_once(", ") else {
            continue;
        };
        let find = |name: &str| -> Result<u32, BoxError> {
            match ctx.model.metadata().find_types("", name)?.as_slice() {
                [one] => Ok(*one),
                _ => Err(format!("枚举 {name} 不唯一").into()),
            }
        };
        let (key_def, value_def) = (find(key_name)?, find(value_name)?);
        let dict = read_u64(ctx.process, object + ctx.offset(&class, &f)?)?;
        let entries: Vec<String> = ctx
            .enum_dictionary(dict)?
            .into_iter()
            .map(|(k, v)| {
                Ok(format!(
                    "{}→{}",
                    ctx.enum_name(key_def, k)?,
                    ctx.enum_name(value_def, v)?
                ))
            })
            .collect::<Result<_, BoxError>>()?;
        parts.push(format!("按 {key_name}：[{}]", entries.join(", ")));
    }
    println!("马车自动化：{}", parts.join("；"));
    Ok(())
}

fn completion_ui(ctx: &Ctx) -> Result<(), BoxError> {
    let ui = ctx.index("CombatMapCompletionUI")?;
    let class = ctx.class(ui)?;
    if class.static_fields == 0 {
        println!("地图完成界面：静态区尚未初始化");
        return Ok(());
    }
    let mut parts = Vec::new();
    for f in ctx.model.fields(ui)? {
        if f.is_static && !f.is_const && f.type_name == "System.Boolean" {
            let v = read_bytes(
                ctx.process,
                class.static_fields + ctx.offset(&class, &f)?,
                1,
            )?;
            parts.push(format!(
                "{}={}",
                f.name,
                v.first().copied().unwrap_or(0) != 0
            ));
        }
    }
    println!("地图完成界面：静态布尔 {}", parts.join(" "));
    Ok(())
}

fn open_panels(ctx: &Ctx) -> Result<(), BoxError> {
    let Some(index) = ctx.panels else {
        println!("面板登记表：未唯一识别");
        return Ok(());
    };
    let class = ctx.class(index)?;
    let field = ctx.field(index, true, |f| {
        generic_of(&f.type_name, HASH_SET, PANEL_BASE)
    })?;
    if class.static_fields == 0 {
        println!("面板登记表：静态区尚未初始化");
        return Ok(());
    }
    let set = read_u64(
        ctx.process,
        class.static_fields + ctx.offset(&class, &field)?,
    )?;
    let panels = ctx.set_objects(set)?;
    // 游戏判断面板是否打开用的是原生 GameObject 的 activeInHierarchy，这里只统计面板基类的托管
    // 布尔字段，作为候选代理信号对照观察。
    let base = ctx.index(PANEL_BASE)?;
    let mut counts = Vec::new();
    for f in ctx.model.fields(base)? {
        if f.is_static || f.is_const || f.type_name != "System.Boolean" {
            continue;
        }
        let offset = u64::try_from(f.offset.ok_or("字段没有偏移")?)?;
        let mut on = 0;
        for &panel in &panels {
            if read_bytes(ctx.process, panel + offset, 1)?.first() == Some(&1) {
                on += 1;
            }
        }
        counts.push(format!("{}={on}", f.name));
    }
    println!(
        "面板登记表：{:?} 个面板；面板基类布尔字段为真的个数 {}",
        ctx.set_len(set)?,
        counts.join(" ")
    );
    Ok(())
}

/// 进程内执行器的接收对象：单例是否存在、原生对象是否存活（M8c）。
fn receivers(ctx: &Ctx) -> Result<(), BoxError> {
    for name in RECEIVERS {
        let line = match ctx.index(name).and_then(|i| ctx.singleton(i)) {
            Ok(Some((class, object))) => match ctx.native_pointer(&class, object)? {
                Some(0) => "存在，原生对象已销毁".to_owned(),
                Some(_) => "存在，原生对象存活".to_owned(),
                None => "存在（不是 Unity 对象）".to_owned(),
            },
            Ok(None) => "单例为空".to_owned(),
            Err(e) => format!("未取得：{e}"),
        };
        println!("接收对象 {name}：{line}");
    }
    merchant_toggles(ctx)
}

/// 商人面板“全部出售”按面板上的开关筛选（类型、品质）。面板关闭时对象仍在，开关值随 PlayerPrefs
/// 保存，所以执行前可以只读取得出售范围，用来生成预期结果。
fn merchant_toggles(ctx: &Ctx) -> Result<(), BoxError> {
    let index = ctx.index(MERCHANT_PANEL)?;
    let Some((class, object)) = ctx.singleton(index)? else {
        println!("商人面板：单例为空");
        return Ok(());
    };
    let offsets = ctx.rt.offsets();
    let mut parts = Vec::new();
    for f in ctx.model.fields(index)? {
        if f.is_static || f.is_const || f.type_name != TOGGLE {
            continue;
        }
        let offset = ctx.offset(&class, &f)?;
        let toggle = read_u64(ctx.process, object + offset)?;
        if toggle == 0 {
            parts.push(format!("+0x{offset:X}=空"));
            continue;
        }
        let toggle_class = read_class(
            ctx.process,
            offsets,
            read_u64(ctx.process, toggle + offsets.object_class)?,
        )?;
        let is_on = toggle_class
            .field(TOGGLE_IS_ON)
            .ok_or("开关没有 m_IsOn 字段")?;
        let value = read_bytes(ctx.process, toggle + u64::try_from(is_on.offset)?, 1)?;
        parts.push(format!(
            "+0x{offset:X}={}",
            value.first().copied().unwrap_or(0) != 0
        ));
    }
    println!("商人面板出售筛选开关（按字段偏移）：{}", parts.join(" "));
    Ok(())
}

/// 面板登记表：唯一一个有 `HashSet<面板基类>` 静态字段的类型。
fn panel_registry(model: &GameModel) -> Result<Option<u32>, BoxError> {
    let mut found = Vec::new();
    for index in 0..model.type_count() {
        let info = model.type_info(index)?;
        if info.is_generic || info.is_interface || info.is_enum {
            continue;
        }
        if model
            .fields(index)?
            .iter()
            .any(|f| f.is_static && generic_of(&f.type_name, HASH_SET, PANEL_BASE))
        {
            found.push(index);
        }
    }
    Ok(match found.as_slice() {
        [one] => Some(*one),
        _ => None,
    })
}

fn sample(ctx: &Ctx, conn: &mut GameConnection, args: &Args) -> Result<(), BoxError> {
    let scalars = args.scalars;
    match conn.save_state() {
        Ok(s) => println!(
            "存档系统：角色模式 {}（在线 {}）；游玩中 {}；保存中 {}；待保存 {:?}",
            s.character_mode, s.online, s.playing, s.saving, s.dirty
        ),
        Err(e) => println!("存档系统：{e}"),
    }
    let report = |what: &str, r: Result<(), BoxError>| {
        if let Err(e) = r {
            println!("{what}读取失败：{e}");
        }
    };
    report("游戏管理器", game_manager(ctx, scalars));
    report("区域管理器", area_manager(ctx));
    report("马车自动化", carriage_automation(ctx));
    report("地图完成界面", completion_ui(ctx));
    report("面板登记表", open_panels(ctx));
    if args.receivers {
        report("执行器接收对象", receivers(ctx));
    }
    match conn.snapshot() {
        Ok(s) => {
            let inv = &s.containers.inventory;
            println!(
                "背包：格子 {}，非空 {}，空 {}；仓库：格子 {}，非空 {}",
                inv.slot_count,
                inv.slots.len(),
                inv.slot_count.saturating_sub(inv.slots.len() as u64),
                s.containers.storage.slot_count,
                s.containers.storage.slots.len()
            );
        }
        Err(e) => println!("快照失败：{e}"),
    }
    Ok(())
}

fn run(args: &Args) -> Result<(), BoxError> {
    // 快照与存档状态需要可变连接，类型定位另用一个只读连接的运行时表。
    let mut conn = GameConnection::connect(args.game.as_deref(), args.pid)?;
    let layout = GameConnection::connect(args.game.as_deref(), Some(conn.pid()))?;
    let process = GameProcess::open(find_game_process(Some(conn.pid()))?)?;
    let install = GameInstall::from_dir(conn.game_dir())?;
    let model = GameModel::load(&install)?;
    let mut names = BTreeMap::new();
    for name in CLASSES.into_iter().chain(RECEIVERS) {
        if let [one] = model.metadata().find_types("", name)?.as_slice() {
            names.insert(name, *one);
        }
    }
    let panels = panel_registry(&model)?;
    let mut indices: Vec<u32> = names.values().copied().collect();
    indices.extend(panels);
    let slots = type_info_slots_for(model.pe(), &model, &indices)?;
    let ctx = Ctx {
        process: &process,
        model: &model,
        rt: layout.runtime(),
        base: layout.game_assembly_base(),
        slots,
        names,
        panels,
    };
    let rounds = if args.watch.is_some() {
        args.rounds.unwrap_or(DEFAULT_ROUNDS)
    } else {
        1
    };
    for round in 0..rounds {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        println!("\n--- 采样 {round}（Unix 秒 {now}）---");
        sample(&ctx, &mut conn, args)?;
        if let Some(secs) = args.watch
            && round + 1 < rounds
        {
            std::thread::sleep(Duration::from_secs(secs));
        }
    }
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
