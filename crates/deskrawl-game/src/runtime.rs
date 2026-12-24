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
use crate::process::{MemoryReader, read_u64};

const DICTIONARY_NAMESPACE: &str = "System.Collections.Generic";
const DICTIONARY_NAME: &str = "Dictionary`2";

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

/// 运行时 `Dictionary<string, 装备实例>` 的布局（由运行时字段表取得）。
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
    dictionary: Option<DictionaryLayout>,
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

    /// 取得字典的运行时布局；字典类或条目数组类与缓存不同时重新推导。
    pub fn dictionary_layout(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        dictionary: u64,
    ) -> Result<DictionaryLayout, GameError> {
        let class = read_u64(mem, dictionary + self.offsets.object_class)?;
        if let Some(layout) = self.state().dictionary
            && layout.class == class
        {
            return Ok(layout);
        }
        let layout = derive_dictionary_layout(mem, &self.offsets, dictionary, class)?;
        self.state().dictionary = Some(layout);
        Ok(layout)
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
            "物品注册表对象的类型为 {}.{}，不是字典",
            dict.namespace, dict.name
        )));
    }
    let entries = instance_field(&dict, &["_entries", "entries"])?;
    let count = instance_field(&dict, &["_count", "count"])?;
    let entries_array = read_u64(mem, dictionary + entries)?;
    if entries_array == 0 {
        return Err(invalid("物品注册表的条目数组为空".to_owned()));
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
