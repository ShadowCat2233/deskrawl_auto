//! 只读快照（`docs/game-spec.md` 第 3.3、3.4 节）。
//!
//! 一次读取期间记录读到的每一段原始字节；读完后逐段重新读取比对，任何一段不同（或已不可读）
//! 都说明游戏在读取期间修改了数据，此时丢弃结果整体重试，避免返回新旧状态混合的快照。

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::auxiliary::AuxiliaryRuntime;
use crate::error::GameError;
use crate::identify::LogicalKey;
use crate::obscured;
use crate::process::{MemoryReader, read_bytes, read_u64};
use crate::runtime::RuntimeTypes;

/// 快照结构版本。
pub const SNAPSHOT_SCHEMA: u32 = 1;
/// 首次读取之后的最大重试次数。
pub const MAX_RETRIES: u32 = 3;
const MAX_SLOTS: u64 = 100_000;
const MAX_AFFIXES: u64 = 256;
const MAX_STRING_CHARS: u64 = 4096;
const MAX_REGISTRY_ENTRIES: u64 = 200_000;
/// 单次快照读取的累计内存预算（防止损坏指针指向重复页触发 OOM）。
const MAX_RECORDER_BYTES: usize = 128 * 1024 * 1024;

/// 快照。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Snapshot {
    /// 结构版本，固定为 1。
    pub schema: u32,
    /// 游戏进程 PID。
    pub pid: u32,
    /// 读取时间（UTC，RFC 3339，毫秒）。
    pub captured_at: String,
    /// 是否所有容器与格子都读取成功。
    pub complete: bool,
    /// 快照级问题（容器不可用、注册表不可读、资源名不可用等）。资源名问题不影响 `complete`。
    pub issues: Vec<String>,
    /// 容器。
    pub containers: Containers,
}

/// 背包与仓库。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Containers {
    /// 背包。
    pub inventory: ContainerSnapshot,
    /// 仓库。
    pub storage: ContainerSnapshot,
}

/// 一个容器。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ContainerSnapshot {
    /// 容器是否可读。
    pub available: bool,
    /// 格子总数（含空格子）。
    pub slot_count: u64,
    /// 非空格子，按 `index` 升序。
    pub slots: Vec<SlotSnapshot>,
}

impl ContainerSnapshot {
    fn unavailable() -> Self {
        Self {
            available: false,
            slot_count: 0,
            slots: Vec::new(),
        }
    }
}

/// 一个非空格子。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SlotSnapshot {
    /// 格子序号。
    pub index: u64,
    /// 数量。
    pub count: i64,
    /// 物品唯一 ID；游戏中为 null 或空字符串时为 `None`。
    pub uid: Option<String>,
    /// 格子锁定标志。
    pub slot_locked: bool,
    /// 物品定义。
    pub item: Option<ItemSnapshot>,
    /// 装备实例；没有 `uid`，或 `uid` 在注册表中找不到时为 `null`。
    pub instance: Option<InstanceSnapshot>,
    /// 该格子读取中遇到的问题。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<String>,
}

/// 物品定义。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemSnapshot {
    /// 资源名：不是物品定义的托管字段，取自存档系统的“资源名 → 物品定义”字典
    /// （见 `docs/game-types.md`）；字典不可用或找不到时省略。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    /// 物品类型。
    pub item_type: i64,
    /// 装备部位。
    pub equip_slot: i64,
    /// 基础品质。
    pub base_rarity: i64,
    /// 可用职业位掩码。
    pub class_mask: i64,
    /// 最大堆叠数。
    pub max_stack: i64,
}

/// 装备实例。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InstanceSnapshot {
    /// 物品等级。
    pub item_level: i64,
    /// 品质。
    pub rarity: i64,
    /// 锁定。
    pub locked: bool,
    /// 词条。
    pub affixes: Vec<AffixSnapshot>,
    /// 强化等级。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upgrade_level: Option<i64>,
    /// 是否远古物品。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_ancient: Option<bool>,
    /// 是否黑雾物品。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_black_mist: Option<bool>,
}

/// 一条词条。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AffixSnapshot {
    /// 属性枚举值。
    pub stat: i64,
    /// 数值类型枚举值。
    pub kind: i64,
    /// 数值；完整性校验失败时为 `null`（同时记入格子问题）。
    pub value: Option<f64>,
}

/// 记录每次成功读取的内存读取器。
struct Recorder<'a, M: MemoryReader + ?Sized> {
    inner: &'a M,
    log: RefCell<Vec<(u64, Vec<u8>)>>,
    bytes: Cell<usize>,
}

impl<'a, M: MemoryReader + ?Sized> Recorder<'a, M> {
    fn new(inner: &'a M) -> Self {
        Self {
            inner,
            log: RefCell::new(Vec::new()),
            bytes: Cell::new(0),
        }
    }

    /// 重新读取全部记录并比对。
    fn unchanged(&self) -> bool {
        let log = self.log.borrow();
        let mut buf = Vec::new();
        for (address, bytes) in log.iter() {
            buf.clear();
            buf.resize(bytes.len(), 0);
            if self.inner.read_raw(*address, &mut buf).is_err() || buf != *bytes {
                return false;
            }
        }
        true
    }
}

impl<M: MemoryReader + ?Sized> MemoryReader for Recorder<'_, M> {
    fn read_raw(&self, address: u64, buf: &mut [u8]) -> Result<(), GameError> {
        let next = self.bytes.get().saturating_add(buf.len());
        if next > MAX_RECORDER_BYTES {
            return Err(GameError::InvalidObject {
                reason: format!("单次快照读取累计字节数超过安全上限（{MAX_RECORDER_BYTES} 字节）"),
            });
        }
        self.inner.read_raw(address, buf)?;
        self.bytes.set(next);
        self.log.borrow_mut().push((address, buf.to_vec()));
        Ok(())
    }
}

/// 只读取一次、不做一致性比对的内部结果。
struct Body {
    complete: bool,
    issues: Vec<String>,
    containers: Containers,
}

/// 不中止整个快照的问题。
enum Problem {
    /// 中止整个快照（类型核对失败）。
    Fatal(GameError),
    /// 记为问题。
    Issue(String),
}

impl From<GameError> for Problem {
    fn from(err: GameError) -> Self {
        match err {
            GameError::RuntimeTypeMismatch { .. } => Problem::Fatal(err),
            other => Problem::Issue(other.to_string()),
        }
    }
}

fn issue(text: impl Into<String>) -> Problem {
    Problem::Issue(text.into())
}

struct Reader<'a, M: MemoryReader + ?Sized> {
    mem: &'a M,
    rt: &'a RuntimeTypes,
    /// 物品定义对象地址 → 资源名。
    assets: Option<HashMap<u64, String>>,
}

impl<M: MemoryReader + ?Sized> Reader<'_, M> {
    fn class_of_object(&self, object: u64) -> Result<u64, GameError> {
        read_u64(self.mem, object + self.rt.offsets().object_class)
    }

    fn static_field(&self, key: LogicalKey, offset: u64) -> Result<u64, Problem> {
        let class = self.rt.class_of(key).ok_or_else(|| {
            Problem::Fatal(GameError::RuntimeTypeNotFound {
                key: key.as_str(),
                reason: "连接时未定位".to_owned(),
            })
        })?;
        let statics = read_u64(self.mem, class + self.rt.offsets().class_static_fields)?;
        if statics == 0 {
            return Err(issue(format!("{} 的静态区尚未初始化", key.as_str())));
        }
        Ok(read_u64(self.mem, statics + offset)?)
    }

    /// 数组的类与长度。
    fn array_header(&self, array: u64, max: u64) -> Result<(u64, u64), Problem> {
        let offsets = self.rt.offsets();
        let class = self.class_of_object(array)?;
        let len = read_u64(self.mem, array + offsets.array_length)?;
        if len > max {
            return Err(issue(format!(
                "数组 0x{array:X} 的长度 {len} 超过上限 {max}"
            )));
        }
        Ok((class, len))
    }

    fn array_element_class(&self, array_class: u64) -> Result<u64, GameError> {
        read_u64(
            self.mem,
            array_class + self.rt.offsets().class_element_class,
        )
    }

    fn string(&self, object: u64) -> Result<String, Problem> {
        Ok(self.rt.string(self.mem, object, MAX_STRING_CHARS)?)
    }

    fn registry(&self) -> Result<HashMap<String, u64>, Problem> {
        let plan = self.rt.plan();
        let dictionary = self.static_field(LogicalKey::ItemRegistry, plan.registry.dictionary)?;
        if dictionary == 0 {
            return Err(issue("物品注册表尚未创建"));
        }
        let mut map = HashMap::new();
        for (key, value) in
            self.rt
                .dictionary_entries(self.mem, dictionary, MAX_REGISTRY_ENTRIES)?
        {
            map.insert(self.string(key)?, value);
        }
        Ok(map)
    }

    fn container(
        &self,
        key: LogicalKey,
        registry: Option<&HashMap<String, u64>>,
    ) -> Result<ContainerSnapshot, Problem> {
        let plan = self
            .rt
            .plan()
            .container(key)
            .copied()
            .ok_or_else(|| issue(format!("{} 不是容器", key.as_str())))?;
        let object = self.static_field(key, plan.singleton)?;
        if object == 0 {
            return Err(issue(format!(
                "{} 单例为空（游戏可能尚未进入角色）",
                key.as_str()
            )));
        }
        if Some(self.class_of_object(object)?) != self.rt.class_of(key) {
            return Err(issue(format!("{} 单例对象的类型不符", key.as_str())));
        }
        let array = read_u64(self.mem, object + plan.slots)?;
        if array == 0 {
            return Err(issue(format!("{} 的格子数组为空", key.as_str())));
        }
        let (array_class, len) = self.array_header(array, MAX_SLOTS)?;
        let element = self.array_element_class(array_class)?;
        if !self.rt.is_class(self.mem, LogicalKey::Slot, element)? {
            return Err(issue(format!("{} 的格子数组元素类型不符", key.as_str())));
        }
        let pointers = read_bytes(self.mem, array + self.rt.offsets().array_data, len * 8)?;
        let mut slots = Vec::new();
        for (index, chunk) in pointers.as_chunks::<8>().0.iter().enumerate() {
            let slot = u64::from_le_bytes(*chunk);
            if slot == 0 {
                continue;
            }
            match self.slot(index as u64, slot, registry) {
                Ok(Some(s)) => slots.push(s),
                Ok(None) => {}
                Err(Problem::Fatal(err)) => return Err(Problem::Fatal(err)),
                Err(Problem::Issue(text)) => slots.push(SlotSnapshot {
                    index: index as u64,
                    count: 0,
                    uid: None,
                    slot_locked: false,
                    item: None,
                    instance: None,
                    issues: vec![text],
                }),
            }
        }
        Ok(ContainerSnapshot {
            available: true,
            slot_count: len,
            slots,
        })
    }

    fn slot(
        &self,
        index: u64,
        object: u64,
        registry: Option<&HashMap<String, u64>>,
    ) -> Result<Option<SlotSnapshot>, Problem> {
        let plan = &self.rt.plan().slot;
        let bytes = read_bytes(self.mem, object, plan.size)?;
        let word = |at: u64| -> Result<u64, Problem> {
            let at = at as usize;
            let raw = bytes
                .get(at..at + 8)
                .ok_or_else(|| issue("格子对象字节不足"))?;
            let mut b = [0u8; 8];
            b.copy_from_slice(raw);
            Ok(u64::from_le_bytes(b))
        };
        let class = word(self.rt.offsets().object_class)?;
        if !self.rt.is_class(self.mem, LogicalKey::Slot, class)? {
            return Err(issue("格子对象的类型不符"));
        }
        let item = word(plan.item)?;
        if item == 0 {
            return Ok(None);
        }
        let scalar =
            |s: crate::plan::Scalar| s.read(&bytes).ok_or_else(|| issue("格子对象字节不足"));
        let mut snapshot = SlotSnapshot {
            index,
            count: scalar(plan.count)?,
            uid: None,
            slot_locked: scalar(plan.locked)? != 0,
            item: None,
            instance: None,
            issues: Vec::new(),
        };
        // 游戏只在 uid 非空时查找装备实例，空字符串与 null 等价（`docs/write-spike.md` 第 2 节）。
        let uid = word(plan.uid)?;
        if uid != 0 {
            snapshot.uid = Some(self.string(uid)?).filter(|text| !text.is_empty());
        }
        match self.item(item) {
            Ok(item) => snapshot.item = Some(item),
            Err(Problem::Fatal(err)) => return Err(Problem::Fatal(err)),
            Err(Problem::Issue(text)) => snapshot.issues.push(format!("物品定义：{text}")),
        }
        if let Some(uid) = &snapshot.uid
            && let Some(registry) = registry
            && let Some(&instance) = registry.get(uid)
        {
            match self.instance(instance, &mut snapshot.issues) {
                Ok(instance) => snapshot.instance = Some(instance),
                Err(Problem::Fatal(err)) => return Err(Problem::Fatal(err)),
                Err(Problem::Issue(text)) => snapshot.issues.push(format!("装备实例：{text}")),
            }
        }
        Ok(Some(snapshot))
    }

    fn item(&self, object: u64) -> Result<ItemSnapshot, Problem> {
        let plan = &self.rt.plan().definition;
        let class = self.class_of_object(object)?;
        if !self
            .rt
            .is_class_or_derived(self.mem, LogicalKey::ItemDefinition, class)?
        {
            return Err(issue("对象的类型不是物品定义"));
        }
        let bytes = read_bytes(self.mem, object, plan.size)?;
        let scalar = |s: crate::plan::Scalar| s.read(&bytes).ok_or_else(|| issue("对象字节不足"));
        Ok(ItemSnapshot {
            asset: self.assets.as_ref().and_then(|a| a.get(&object)).cloned(),
            item_type: scalar(plan.item_type)?,
            equip_slot: scalar(plan.equip_slot)?,
            base_rarity: scalar(plan.base_rarity)?,
            class_mask: scalar(plan.class_mask)?,
            max_stack: scalar(plan.max_stack)?,
        })
    }

    fn instance(&self, object: u64, issues: &mut Vec<String>) -> Result<InstanceSnapshot, Problem> {
        let plan = &self.rt.plan().instance;
        let bytes = read_bytes(self.mem, object, plan.size)?;
        let word = |at: u64| -> Result<u64, Problem> {
            let at = at as usize;
            let raw = bytes.get(at..at + 8).ok_or_else(|| issue("对象字节不足"))?;
            let mut b = [0u8; 8];
            b.copy_from_slice(raw);
            Ok(u64::from_le_bytes(b))
        };
        let class = word(self.rt.offsets().object_class)?;
        if !self
            .rt
            .is_class(self.mem, LogicalKey::ItemInstance, class)?
        {
            return Err(issue("对象的类型不是装备实例"));
        }
        let scalar = |s: crate::plan::Scalar| s.read(&bytes).ok_or_else(|| issue("对象字节不足"));
        let mut affixes = Vec::new();
        let modifiers = word(plan.modifiers)?;
        if modifiers != 0 {
            affixes = self.affixes(modifiers, issues)?;
        }
        Ok(InstanceSnapshot {
            item_level: scalar(plan.item_level)?,
            rarity: scalar(plan.rarity)?,
            locked: scalar(plan.locked)? != 0,
            affixes,
            upgrade_level: plan.upgrade_level.map(scalar).transpose()?,
            is_ancient: plan.is_ancient.map(scalar).transpose()?.map(|v| v != 0),
            is_black_mist: plan.is_black_mist.map(scalar).transpose()?.map(|v| v != 0),
        })
    }

    fn affixes(&self, array: u64, issues: &mut Vec<String>) -> Result<Vec<AffixSnapshot>, Problem> {
        let plan = &self.rt.plan().affix;
        let (array_class, len) = self.array_header(array, MAX_AFFIXES)?;
        let element = self.array_element_class(array_class)?;
        if !self.rt.is_class(self.mem, LogicalKey::Affix, element)? {
            return Err(issue("词条数组的元素类型不符"));
        }
        let data = read_bytes(
            self.mem,
            array + self.rt.offsets().array_data,
            len * plan.stride,
        )?;
        let mut out = Vec::new();
        for (i, raw) in data.chunks_exact(plan.stride as usize).enumerate() {
            let value_raw = raw.get(plan.value as usize..).unwrap_or_default();
            let value = match obscured::decode_raw(value_raw, &plan.obscured) {
                Some(Ok(value)) => Some(f64::from(value)),
                Some(Err(err)) => {
                    issues.push(format!("第 {i} 条词条：{err}"));
                    None
                }
                None => return Err(issue("词条字节不足")),
            };
            out.push(AffixSnapshot {
                stat: plan.stat.read(raw).ok_or_else(|| issue("词条字节不足"))?,
                kind: plan.kind.read(raw).ok_or_else(|| issue("词条字节不足"))?,
                value,
            });
        }
        Ok(out)
    }
}

/// 快照中物品定义资源名的来源。
#[derive(Debug, Clone, Copy)]
pub enum AssetSource<'a> {
    /// 不读取资源名，也不记问题。
    Skip,
    /// 存档系统不可用（原因记为一条快照级问题）。
    Unavailable(&'a str),
    /// 从存档系统的物品字典读取（纳入一致性比对）。
    SaveSystem(&'a AuxiliaryRuntime),
}

/// 资源名表；不可用时返回快照级问题文本。资源名问题不影响 `complete`。
fn asset_names(
    mem: &(impl MemoryReader + ?Sized),
    rt: &RuntimeTypes,
    source: AssetSource<'_>,
) -> Result<HashMap<u64, String>, Option<String>> {
    let omitted = |reason: &str| Some(format!("资源名：{reason}；本次快照省略资源名"));
    match source {
        AssetSource::Skip => Err(None),
        AssetSource::Unavailable(reason) => Err(omitted(reason)),
        AssetSource::SaveSystem(save) => match save.read_item_assets(mem, rt) {
            Ok(map) if map.is_empty() => Err(omitted("存档系统的物品字典为空")),
            Ok(map) => Ok(map),
            Err(err) => Err(omitted(&err.to_string())),
        },
    }
}

fn read_once(
    mem: &(impl MemoryReader + ?Sized),
    rt: &RuntimeTypes,
    source: AssetSource<'_>,
) -> Result<Body, GameError> {
    let (assets, asset_issue) = match asset_names(mem, rt, source) {
        Ok(map) => (Some(map), None),
        Err(issue) => (None, issue),
    };
    let reader = Reader { mem, rt, assets };
    let mut issues = Vec::new();
    let registry = match reader.registry() {
        Ok(map) => Some(map),
        Err(Problem::Fatal(err)) => return Err(err),
        Err(Problem::Issue(text)) => {
            issues.push(format!("物品注册表：{text}"));
            None
        }
    };
    let mut read = |key: LogicalKey| -> Result<ContainerSnapshot, GameError> {
        match reader.container(key, registry.as_ref()) {
            Ok(container) => Ok(container),
            Err(Problem::Fatal(err)) => Err(err),
            Err(Problem::Issue(text)) => {
                issues.push(format!("{}：{text}", key.as_str()));
                Ok(ContainerSnapshot::unavailable())
            }
        }
    };
    let inventory = read(LogicalKey::Inventory)?;
    let storage = read(LogicalKey::Storage)?;
    let slot_issues = [&inventory, &storage]
        .iter()
        .flat_map(|c| &c.slots)
        .any(|s| !s.issues.is_empty());
    let complete = issues.is_empty() && !slot_issues;
    issues.extend(asset_issue);
    Ok(Body {
        complete,
        issues,
        containers: Containers { inventory, storage },
    })
}

/// 读取快照（不读资源名）：读完后重新比对读到的全部原始字节，变化时整体重试，
/// 最多重试 [`MAX_RETRIES`] 次。
pub fn capture(
    mem: &(impl MemoryReader + ?Sized),
    rt: &RuntimeTypes,
    pid: u32,
) -> Result<Snapshot, GameError> {
    capture_with_assets(mem, rt, AssetSource::Skip, pid)
}

/// 读取快照，并按 `assets` 填写物品定义的资源名；存档系统字典与其余数据一起参与一致性比对。
pub fn capture_with_assets(
    mem: &(impl MemoryReader + ?Sized),
    rt: &RuntimeTypes,
    assets: AssetSource<'_>,
    pid: u32,
) -> Result<Snapshot, GameError> {
    let attempts = MAX_RETRIES + 1;
    for _ in 0..attempts {
        let captured_at = format_utc(SystemTime::now());
        let recorder = Recorder::new(mem);
        let body = read_once(&recorder, rt, assets)?;
        if recorder.unchanged() {
            return Ok(Snapshot {
                schema: SNAPSHOT_SCHEMA,
                pid,
                captured_at,
                complete: body.complete,
                issues: body.issues,
                containers: body.containers,
            });
        }
    }
    Err(GameError::SnapshotChanged { attempts })
}

/// 锁定写入的目标（`docs/write-spec.md` 1.1）：uid 非空时为装备实例的 `Locked`，否则为格子的
/// `Locked`。地址只在本 crate 内使用，不进入回执或日志。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LockTarget {
    /// 锁定字节的地址。
    pub(crate) address: u64,
    /// 物品定义对象地址（核对格子内容未变）。
    pub(crate) definition: u64,
    /// 非空 uid。
    pub(crate) uid: Option<String>,
    /// 是否写装备实例（否则写格子）。
    pub(crate) instance: bool,
    /// 当前锁定值。
    pub(crate) locked: bool,
}

fn target_error(reason: impl Into<String>) -> GameError {
    GameError::WriteTarget {
        reason: reason.into(),
    }
}

/// 按游戏切换锁定的规则（`docs/write-spike.md` 3.2）定位一个格子的锁定字节：格子为空、
/// uid 非空却在注册表中找不到实例时报错（游戏在这两种情况下什么也不做）。
pub(crate) fn lock_target(
    mem: &(impl MemoryReader + ?Sized),
    rt: &RuntimeTypes,
    key: LogicalKey,
    index: u64,
) -> Result<LockTarget, GameError> {
    let plan = rt.plan();
    let offsets = rt.offsets();
    let container = plan
        .container(key)
        .copied()
        .ok_or_else(|| target_error(format!("{} 不是容器", key.as_str())))?;
    let class = rt
        .class_of(key)
        .ok_or_else(|| target_error(format!("{} 连接时未定位", key.as_str())))?;
    let statics = read_u64(mem, class + offsets.class_static_fields)?;
    if statics == 0 {
        return Err(target_error("容器的静态区尚未初始化"));
    }
    let object = read_u64(mem, statics + container.singleton)?;
    if object == 0 {
        return Err(target_error("容器单例为空（游戏可能尚未进入角色）"));
    }
    if read_u64(mem, object + offsets.object_class)? != class {
        return Err(target_error("容器单例对象的类型不符"));
    }
    let array = read_u64(mem, object + container.slots)?;
    if array == 0 {
        return Err(target_error("容器的格子数组为空"));
    }
    let len = read_u64(mem, array + offsets.array_length)?;
    if index >= len.min(MAX_SLOTS) {
        return Err(target_error(format!("格子序号 {index} 超出容器大小 {len}")));
    }
    let array_class = read_u64(mem, array + offsets.object_class)?;
    let element = read_u64(mem, array_class + offsets.class_element_class)?;
    if !rt.is_class(mem, LogicalKey::Slot, element)? {
        return Err(target_error("容器的格子数组元素类型不符"));
    }
    let slot = read_u64(mem, array + offsets.array_data + 8 * index)?;
    if slot == 0 {
        return Err(target_error("格子为空"));
    }
    let slot_plan = &plan.slot;
    let bytes = read_bytes(mem, slot, slot_plan.size)?;
    let word = |at: u64| -> Result<u64, GameError> {
        let at = at as usize;
        let raw = bytes
            .get(at..at + 8)
            .ok_or_else(|| target_error("格子对象字节不足"))?;
        let mut b = [0u8; 8];
        b.copy_from_slice(raw);
        Ok(u64::from_le_bytes(b))
    };
    let scalar = |s: crate::plan::Scalar, bytes: &[u8]| {
        s.read(bytes).ok_or_else(|| target_error("对象字节不足"))
    };
    if !rt.is_class(mem, LogicalKey::Slot, word(offsets.object_class)?)? {
        return Err(target_error("格子对象的类型不符"));
    }
    let definition = word(slot_plan.item)?;
    if definition == 0 || scalar(slot_plan.count, &bytes)? <= 0 {
        return Err(target_error("格子为空"));
    }
    let uid = match word(slot_plan.uid)? {
        0 => None,
        text => Some(rt.string(mem, text, MAX_STRING_CHARS)?).filter(|t| !t.is_empty()),
    };
    let (address, locked_scalar, raw) = match &uid {
        Some(uid) => {
            let instance = find_instance(mem, rt, uid)?;
            let instance_plan = &plan.instance;
            let bytes = read_bytes(mem, instance, instance_plan.size)?;
            let class = read_u64(mem, instance + offsets.object_class)?;
            if !rt.is_class(mem, LogicalKey::ItemInstance, class)? {
                return Err(target_error("装备实例的类型不符"));
            }
            (
                instance + instance_plan.locked.offset,
                instance_plan.locked,
                scalar(instance_plan.locked, &bytes)?,
            )
        }
        None => (
            slot + slot_plan.locked.offset,
            slot_plan.locked,
            scalar(slot_plan.locked, &bytes)?,
        ),
    };
    if locked_scalar.size != 1 {
        return Err(target_error("锁定字段不是单字节布尔值"));
    }
    if raw != 0 && raw != 1 {
        return Err(target_error(format!("锁定字节的值 {raw} 不是布尔值")));
    }
    Ok(LockTarget {
        address,
        definition,
        instance: uid.is_some(),
        uid,
        locked: raw == 1,
    })
}

fn find_instance(
    mem: &(impl MemoryReader + ?Sized),
    rt: &RuntimeTypes,
    uid: &str,
) -> Result<u64, GameError> {
    let class = rt
        .class_of(LogicalKey::ItemRegistry)
        .ok_or_else(|| target_error("物品注册表连接时未定位"))?;
    let statics = read_u64(mem, class + rt.offsets().class_static_fields)?;
    let dictionary = match statics {
        0 => 0,
        s => read_u64(mem, s + rt.plan().registry.dictionary)?,
    };
    if dictionary == 0 {
        return Err(target_error("物品注册表尚未创建"));
    }
    for (key, value) in rt.dictionary_entries(mem, dictionary, MAX_REGISTRY_ENTRIES)? {
        if rt.string(mem, key, MAX_STRING_CHARS)? == uid {
            return Ok(value);
        }
    }
    Err(target_error(
        "物品注册表中找不到该格子的装备实例（游戏也不会切换它的锁定）",
    ))
}

/// 格式化为 `YYYY-MM-DDTHH:MM:SS.mmmZ`（UTC）。
pub fn format_utc(time: SystemTime) -> String {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = since.as_secs();
    let millis = since.subsec_millis();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // 公历换算（Howard Hinnant 的 civil_from_days 算法）。
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
pub(crate) mod tests;
