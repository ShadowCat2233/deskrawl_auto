//! 逻辑类型在游戏进程中的运行时类对象（`docs/game-spec.md` 第 3.2 节）。
//!
//! 连接时通过类型信息引用槽定位，并与 metadata/M3a 布局逐项核对后缓存。容器与物品注册表必须
//! 在连接时定位（读取单例需要它们的静态区）；其余类型若引用槽尚未被游戏初始化，则在第一次遇到
//! 该类型的对象时从对象的类指针（物品定义沿父类链）取得，同样逐项核对后缓存。

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};

use crate::error::GameError;
use crate::identify::LogicalKey;
use crate::il2cpp::{ExpectedClass, RuntimeClass, RuntimeOffsets, find_in_hierarchy, read_class};
use crate::model::OBJECT_HEADER_SIZE;
use crate::plan::ReadPlan;
use crate::process::{MemoryReader, read_bytes, read_u32, read_u64};

const DICTIONARY_NAMESPACE: &str = "System.Collections.Generic";
const DICTIONARY_NAME: &str = "Dictionary`2";
const MAX_CACHED_DICTIONARIES: usize = 16;

/// 必须在连接时定位的逻辑类型。
pub const REQUIRED_AT_CONNECT: [LogicalKey; 3] = [
    LogicalKey::Inventory,
    LogicalKey::Storage,
    LogicalKey::ItemRegistry,
];

/// 运行时类的来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocateSource {
    /// 连接时由类型信息引用槽定位。
    UsageSlot,
    /// 读取时由对象的类指针取得。
    Object,
}

/// 已定位并核对的运行时类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocatedType {
    /// 逻辑键。
    pub key: LogicalKey,
    /// 类对象地址。
    pub address: u64,
    /// 来源。
    pub source: LocateSource,
}

/// 运行时 `Dictionary<K, V>`（K、V 为引用类型）的布局（由运行时字段表取得）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DictionaryLayout {
    /// 字典类地址。
    pub class: u64,
    /// 条目数组字段偏移。
    pub entries: u64,
    /// 已用条目数字段偏移。
    pub count: u64,
    /// 条目数组类地址。
    pub entries_class: u64,
    /// 条目大小。
    pub stride: u64,
    /// 条目内键的偏移。
    pub key: u64,
    /// 条目内值的偏移。
    pub value: u64,
}

#[derive(Debug, Default)]
struct LazyState {
    located: BTreeMap<LogicalKey, LocatedType>,
    dictionaries: Vec<DictionaryLayout>,
}

/// 运行时类型表与读取计划。
#[derive(Debug)]
pub struct RuntimeTypes {
    offsets: RuntimeOffsets,
    plan: ReadPlan,
    expected: BTreeMap<LogicalKey, ExpectedClass>,
    state: Mutex<LazyState>,
}

impl RuntimeTypes {
    /// 创建空的类型表；随后用 [`Self::locate`] 或 [`Self::insert_verified`] 填充。
    pub fn new(
        offsets: RuntimeOffsets,
        plan: ReadPlan,
        expected: BTreeMap<LogicalKey, ExpectedClass>,
    ) -> Self {
        Self {
            offsets,
            plan,
            expected,
            state: Mutex::new(LazyState::default()),
        }
    }

    /// 运行时结构偏移。
    pub fn offsets(&self) -> &RuntimeOffsets {
        &self.offsets
    }

    /// 读取计划。
    pub fn plan(&self) -> &ReadPlan {
        &self.plan
    }

    /// 逻辑类型的期望值。
    pub fn expected(&self, key: LogicalKey) -> Option<&ExpectedClass> {
        self.expected.get(&key)
    }

    fn state(&self) -> MutexGuard<'_, LazyState> {
        // 状态只在持锁期间整体替换单项，不会处于中间状态，中毒后可继续使用。
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 已定位的全部类型。
    pub fn located(&self) -> Vec<LocatedType> {
        self.state().located.values().copied().collect()
    }

    /// 逻辑类型的类对象地址（尚未定位时为 `None`）。
    pub fn class_of(&self, key: LogicalKey) -> Option<u64> {
        self.state().located.get(&key).map(|l| l.address)
    }

    fn expected_or_err(&self, key: LogicalKey) -> Result<&ExpectedClass, GameError> {
        self.expected
            .get(&key)
            .ok_or_else(|| GameError::RuntimeTypeNotFound {
                key: key.as_str(),
                reason: "缺少该类型的 metadata 信息".to_owned(),
            })
    }

    /// 核对类对象并登记为逻辑类型 `key`。不一致时返回 [`GameError::RuntimeTypeMismatch`]。
    pub fn insert_verified(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        key: LogicalKey,
        address: u64,
        source: LocateSource,
    ) -> Result<RuntimeClass, GameError> {
        let class = read_class(mem, &self.offsets, address)?;
        self.expected_or_err(key)?.verify(&class)?;
        self.state().located.insert(
            key,
            LocatedType {
                key,
                address,
                source,
            },
        );
        Ok(class)
    }

    /// 由各逻辑类型的引用槽当前值（已初始化的类指针）定位并核对。
    ///
    /// `slots` 为每个逻辑键在进程中的引用槽地址。容器与注册表找不到时报错，其余类型留待读取时取得。
    pub fn locate(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        slots: &BTreeMap<LogicalKey, Vec<u64>>,
    ) -> Result<(), GameError> {
        for key in LogicalKey::ALL {
            let mut classes = Vec::new();
            for &slot in slots.get(&key).map(Vec::as_slice).unwrap_or_default() {
                let value = read_u64(mem, slot)?;
                if value != 0 && value & 1 == 0 && !classes.contains(&value) {
                    classes.push(value);
                }
            }
            match classes.as_slice() {
                [class] => {
                    self.insert_verified(mem, key, *class, LocateSource::UsageSlot)?;
                }
                [] if REQUIRED_AT_CONNECT.contains(&key) => {
                    let reason = if slots.get(&key).is_none_or(Vec::is_empty) {
                        "GameAssembly.dll 中没有该类型的类型信息引用槽".to_owned()
                    } else {
                        "类型信息引用槽尚未被游戏初始化，请进入角色后重试".to_owned()
                    };
                    return Err(GameError::RuntimeTypeNotFound {
                        key: key.as_str(),
                        reason,
                    });
                }
                [] => {}
                many => {
                    return Err(GameError::RuntimeTypeNotFound {
                        key: key.as_str(),
                        reason: format!("{} 个引用槽指向不同的类对象", many.len()),
                    });
                }
            }
        }
        Ok(())
    }

    /// 判断 `class` 是否为逻辑类型 `key` 的类。该类型尚未定位时，若名称与 token 相符则逐项核对
    /// 后登记；核对失败返回 [`GameError::RuntimeTypeMismatch`]。
    pub fn is_class(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        key: LogicalKey,
        class: u64,
    ) -> Result<bool, GameError> {
        if let Some(known) = self.class_of(key) {
            return Ok(known == class);
        }
        let expected = self.expected_or_err(key)?;
        let runtime = read_class(mem, &self.offsets, class)?;
        if !expected.names(&runtime) {
            return Ok(false);
        }
        expected.verify(&runtime)?;
        self.state().located.insert(
            key,
            LocatedType {
                key,
                address: class,
                source: LocateSource::Object,
            },
        );
        Ok(true)
    }

    /// 判断 `class` 或其父类之一是否为逻辑类型 `key` 的类（用于可能被继承的物品定义）。
    pub fn is_class_or_derived(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        key: LogicalKey,
        class: u64,
    ) -> Result<bool, GameError> {
        if let Some(known) = self.class_of(key) {
            let mut current = class;
            for _ in 0..32 {
                if current == 0 {
                    return Ok(false);
                }
                if current == known {
                    return Ok(true);
                }
                current = read_u64(mem, current + self.offsets.class_parent)?;
            }
            return Ok(false);
        }
        let expected = self.expected_or_err(key)?;
        match find_in_hierarchy(mem, &self.offsets, class, expected)? {
            Some(runtime) => self.is_class(mem, key, runtime.address),
            None => Ok(false),
        }
    }

    /// 取得字典的运行时布局；按字典类缓存（物品注册表、存档系统字典等各自一项）。
    pub fn dictionary_layout(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        dictionary: u64,
    ) -> Result<DictionaryLayout, GameError> {
        let class = read_u64(mem, dictionary + self.offsets.object_class)?;
        if let Some(layout) = self.state().dictionaries.iter().find(|l| l.class == class) {
            return Ok(*layout);
        }
        let layout = derive_dictionary_layout(mem, &self.offsets, dictionary, class)?;
        let mut state = self.state();
        if state.dictionaries.len() >= MAX_CACHED_DICTIONARIES {
            state.dictionaries.clear();
        }
        state.dictionaries.push(layout);
        Ok(layout)
    }

    /// 读取托管字符串（UTF-16），长度超过 `max_chars` 个码元视为无效。
    pub fn string(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        object: u64,
        max_chars: u64,
    ) -> Result<String, GameError> {
        let len = read_u32(mem, object + self.offsets.string_length)?;
        if u64::from(len) > max_chars {
            return Err(invalid(format!("字符串 0x{object:X} 长度 {len} 不合理")));
        }
        let raw = read_bytes(mem, object + self.offsets.string_chars, u64::from(len) * 2)?;
        let wide: Vec<u16> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        String::from_utf16(&wide)
            .map_err(|_| invalid(format!("字符串 0x{object:X} 不是有效的 UTF-16")))
    }

    /// 读取键、值都是引用类型的字典的全部有效条目 `(键对象, 值对象)`，按条目数组顺序。
    pub fn dictionary_entries(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        dictionary: u64,
        max: u64,
    ) -> Result<Vec<(u64, u64)>, GameError> {
        let layout = self.dictionary_layout(mem, dictionary)?;
        let count = u64::from(read_u32(mem, dictionary + layout.count)?);
        if count == 0 {
            return Ok(Vec::new());
        }
        let entries = read_u64(mem, dictionary + layout.entries)?;
        let class = read_u64(mem, entries + self.offsets.object_class)?;
        let len = read_u64(mem, entries + self.offsets.array_length)?;
        if len > max || count > max {
            return Err(invalid(format!(
                "字典 0x{dictionary:X} 的条目数超过上限 {max}"
            )));
        }
        if class != layout.entries_class || count > len {
            return Err(invalid(format!(
                "字典 0x{dictionary:X} 的条目数组与字典状态不一致"
            )));
        }
        let data = read_bytes(
            mem,
            entries + self.offsets.array_data,
            count * layout.stride,
        )?;
        let word = |entry: &[u8], at: u64| {
            let at = at as usize;
            let mut b = [0u8; 8];
            b.copy_from_slice(&entry[at..at + 8]);
            u64::from_le_bytes(b)
        };
        Ok(data
            .chunks_exact(layout.stride as usize)
            .map(|entry| (word(entry, layout.key), word(entry, layout.value)))
            .filter(|&(key, value)| key != 0 && value != 0)
            .collect())
    }
}

fn invalid(reason: String) -> GameError {
    GameError::InvalidObject { reason }
}

fn instance_field(class: &RuntimeClass, names: &[&str]) -> Result<u64, GameError> {
    let field = names
        .iter()
        .find_map(|n| class.field(n))
        .ok_or_else(|| invalid(format!("{} 没有字段 {}", class.name, names.join("/"))))?;
    u64::try_from(field.offset)
        .ok()
        .filter(|&o| o >= OBJECT_HEADER_SIZE as u64)
        .ok_or_else(|| invalid(format!("{} 的字段 {} 偏移无效", class.name, field.name)))
}

fn derive_dictionary_layout(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    dictionary: u64,
    class: u64,
) -> Result<DictionaryLayout, GameError> {
    let dict = read_class(mem, offsets, class)?;
    if dict.namespace != DICTIONARY_NAMESPACE || dict.name != DICTIONARY_NAME {
        return Err(invalid(format!(
            "对象 0x{dictionary:X} 的类型为 {}.{}，不是字典",
            dict.namespace, dict.name
        )));
    }
    let entries = instance_field(&dict, &["_entries", "entries"])?;
    let count = instance_field(&dict, &["_count", "count"])?;
    let entries_array = read_u64(mem, dictionary + entries)?;
    if entries_array == 0 {
        return Err(invalid(format!("字典 0x{dictionary:X} 的条目数组为空")));
    }
    let entries_class = read_u64(mem, entries_array + offsets.object_class)?;
    let array_class = read_class(mem, offsets, entries_class)?;
    let entry = read_class(mem, offsets, array_class.element_class)?;
    let boxed = |name: &str| -> Result<u64, GameError> {
        instance_field(&entry, &[name]).map(|o| o - OBJECT_HEADER_SIZE as u64)
    };
    let key = boxed("key")?;
    let value = boxed("value")?;
    let stride = u64::from(array_class.element_size);
    let unboxed = u64::from(entry.instance_size).saturating_sub(OBJECT_HEADER_SIZE as u64);
    if stride == 0 || stride != unboxed || key + 8 > stride || value + 8 > stride {
        return Err(invalid(format!(
            "字典条目布局不合理（元素大小 {stride}，结构大小 {unboxed}）"
        )));
    }
    Ok(DictionaryLayout {
        class,
        entries,
        count,
        entries_class,
        stride,
        key,
        value,
    })
}
