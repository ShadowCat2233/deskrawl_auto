//! 进程内执行器三个批量入口的结构识别（`docs/executor-spec.md` 第 5 节）。
//!
//! 规则来自 `docs/executor-spike.md` 第 1 节，按结构识别、不依赖混淆名：
//!
//! - **分解**：分解面板编译器生成的嵌套类型中，“清零方法信息参数、给第一个参数赋常量、尾调用”
//!   形状的 lambda，目标签名为 `static System.Int32 (ItemRarity)`，且全部 lambda 指向同一目标；
//! - **出售**：商人面板 `Awake` 中以方法引用形式出现的、商人面板自身的无参 `void` 实例方法；
//! - **存入**：仓库上无参、返回 `ValueTuple<int, int>`、并调用战斗自动化方法的实例方法
//!   （同签名的另一个方法是“全部取出”，它不读取战斗自动化）。
//!
//! 每条规则的候选必须恰好一个，否则返回带规则名的错误，不生成 `actions.json`。
//! 入口代码摘要取磁盘上 `GameAssembly.dll` 中方法入口处固定 [`CODE_DIGEST_LEN`] 字节，
//! 用 [`code_digest_hex`] 计算，与进程内组件读取内存时的算法相同。
//!
//! 只读取磁盘上的两个游戏文件，不打开游戏进程。

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use deskrawl_exec_proto::{
    ACTIONS_SCHEMA, ActionKey, ActionsError, ActionsFile, CODE_DIGEST_LEN, ClassRef, ExecutorEntry,
    MAX_FIELD_OFFSET, ManagedActions, MethodSig, MoveKey, Reads, ReceiverRef, SaveBusyRead,
    TYPE_INT32, TYPE_VOID, code_digest_hex, validate_moves,
};
use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};

use crate::auxiliary::identify_save_system;
use crate::code::method_addresses;
use crate::error::GameError;
use crate::identify::{LogicalTypes, identify};
use crate::model::GameModel;
use crate::pe::{RuntimeFunction, function_containing};
use crate::write::identify_save_fields;

/// 建立方法目录的镜像：调用目标可能落在这些镜像的方法上（与 `write_probe` 的索引范围相同）。
pub const IMAGES: [&str; 5] = [
    "Assembly-CSharp.dll",
    "Assembly-CSharp-firstpass.dll",
    "mscorlib.dll",
    "UnityEngine.CoreModule.dll",
    "ACTk.Runtime.dll",
];
/// 只分析这个镜像的方法体：三个入口与它们的调用者都在游戏脚本程序集中。
pub const SCANNED_IMAGE: &str = "Assembly-CSharp.dll";
/// 分解面板按钮 lambda 所在的编译器生成嵌套类型。
pub const SALVAGE_LAMBDAS: &str = "SalvagePanelUI+<>c";
/// 商人面板。
pub const SELL_PANEL: &str = "MerchantUI";
/// 仓库。
pub const STORAGE: &str = "Storage";
/// 仓库面板。
pub const STORAGE_PANEL: &str = "StorageUI";
/// 战斗自动化：存入会跳过分配给它的消耗品，“全部取出”不会读取它。
pub const COMBAT_AUTOMATION: &str = "CombatAutomationSystem";
/// 存档系统（只用于诊断：入口是否读取“忙”标志）。
pub const SAVE_SYSTEM: &str = "SaveSystem";
/// 分解参数的品质枚举。
pub const RARITY_TYPE: &str = "ItemRarity";
/// 格子类型（只用于诊断：三个入口共同调用的格子检查）。
pub const SLOT_TYPE: &str = "InventorySlot";
/// 存入方法的返回类型。
pub const DEPOSIT_RETURN: &str = "System.ValueTuple<System.Int32, System.Int32>";

const TYPE_BOOLEAN: &str = "System.Boolean";
const AWAKE: &str = "Awake";
/// 单个方法最少反汇编的字节数（`.pdata` 记录可能只覆盖函数的第一个展开块）。
const CODE_WINDOW: u64 = 0x800;
const MAX_INSTRUCTIONS: usize = 4000;
/// 叶 lambda 读取的字节数与最多解码的指令数：它们只设置参数后尾调用。
const FORWARDER_WINDOW: u64 = 0x40;
const FORWARDER_INSTRUCTIONS: usize = 6;
const USAGE_TYPE_INFO: u64 = 1;
const USAGE_IL2CPP_TYPE: u64 = 2;
const USAGE_METHOD_DEF: u64 = 3;

/// 识别失败的原因。消息中不含地址、token 或摘要。
#[derive(Debug, thiserror::Error)]
pub enum EntriesError {
    /// 规则没有任何候选。
    #[error("{}：没有符合规则的候选（应恰好 1 个）", rule_label(*.rule))]
    NotFound {
        /// 规则。
        rule: ActionKey,
    },
    /// 规则的候选不止一个。
    #[error("{}：有 {count} 个符合规则的候选（应恰好 1 个）", rule_label(*.rule))]
    NotUnique {
        /// 规则。
        rule: ActionKey,
        /// 候选数。
        count: usize,
    },
    /// 声明类型是嵌套类型：进程内按“镜像、命名空间、类型名”解析不到它。
    #[error("{}：声明类型是嵌套类型，进程内无法按命名空间与类型名解析", rule_label(*.rule))]
    NestedClass {
        /// 规则。
        rule: ActionKey,
    },
    /// 声明类型不属于任何镜像。
    #[error("{}：声明类型不属于任何程序集镜像", rule_label(*.rule))]
    NoImage {
        /// 规则。
        rule: ActionKey,
    },
    /// 接收对象（声明类型上类型为自身的静态字段）不是恰好一个。
    #[error(
        "{}：声明类型中类型为自身的静态字段有 {count} 个（应恰好 1 个）",
        rule_label(*.rule)
    )]
    Receiver {
        /// 规则。
        rule: ActionKey,
        /// 候选字段数。
        count: usize,
    },
    /// 入口代码读不满摘要窗口。
    #[error("{}：无法读取入口处 {CODE_DIGEST_LEN} 字节代码：{source}", rule_label(*.rule))]
    Code {
        /// 规则。
        rule: ActionKey,
        /// 底层错误。
        #[source]
        source: GameError,
    },
    /// 摘要窗口内有基址重定位，进程内外读到的字节不同。
    #[error(
        "{}：入口处 {CODE_DIGEST_LEN} 字节代码含基址重定位，进程内外的摘要不可比较",
        rule_label(*.rule)
    )]
    Relocated {
        /// 规则。
        rule: ActionKey,
    },
    /// 识别结果不符合 `actions.json` 规则（例如分解按钮的品质值不是 4 个互不相同的 0–3）。
    #[error("识别结果不符合 actions.json 规则：{0}")]
    Actions(#[from] ActionsError),
    /// 解析游戏文件失败。
    #[error("解析游戏文件失败：{0}")]
    Game(#[from] GameError),
    /// 搬运条目识别失败。
    #[error("搬运条目识别失败：{0}")]
    Move(#[from] MoveEntriesError),
}

impl EntriesError {
    /// 出错的规则；与单条规则无关的错误返回 `None`。
    pub fn rule(&self) -> Option<ActionKey> {
        match self {
            Self::NotFound { rule }
            | Self::NotUnique { rule, .. }
            | Self::NestedClass { rule }
            | Self::NoImage { rule }
            | Self::Receiver { rule, .. }
            | Self::Code { rule, .. }
            | Self::Relocated { rule } => Some(*rule),
            Self::Actions(_) | Self::Game(_) | Self::Move(_) => None,
        }
    }
}

/// 搬运条目（`docs/m11b-spec.md` 第 4 节）识别失败的原因。消息中不含地址、token 或摘要。
#[derive(Debug, thiserror::Error)]
pub enum MoveEntriesError {
    /// 规则没有任何候选。
    #[error("{}：没有符合规则的候选（应恰好 1 个）", move_label(*.rule))]
    NotFound {
        /// 规则。
        rule: MoveKey,
    },
    /// 规则的候选不止一个。
    #[error("{}：有 {count} 个符合规则的候选（应恰好 1 个）", move_label(*.rule))]
    NotUnique {
        /// 规则。
        rule: MoveKey,
        /// 候选数。
        count: usize,
    },
    /// 声明类型是嵌套类型，无法作为 `actions.json` 的条目。
    #[error("{}：声明类型是嵌套类型", move_label(*.rule))]
    NestedClass {
        /// 规则。
        rule: MoveKey,
    },
    /// 声明类型不属于任何被分析的映像。
    #[error("{}：声明类型不在分析的映像中", move_label(*.rule))]
    NoImage {
        /// 规则。
        rule: MoveKey,
    },
    /// 实例方法的接收对象（声明类型上的自身类型静态字段）不是恰好一个。
    #[error("{}：声明类型上的单例字段有 {count} 个（应恰好 1 个）", move_label(*.rule))]
    Receiver {
        /// 规则。
        rule: MoveKey,
        /// 单例字段个数。
        count: usize,
    },
    /// 读取入口代码失败。
    #[error("{}：读取入口代码失败：{source}", move_label(*.rule))]
    Code {
        /// 规则。
        rule: MoveKey,
        /// 底层错误。
        #[source]
        source: GameError,
    },
    /// 入口代码含基址重定位，无法用固定摘要核对。
    #[error("{}：入口代码含基址重定位", move_label(*.rule))]
    Relocated {
        /// 规则。
        rule: MoveKey,
    },
}

/// 搬运规则的中文名与 `actions.json` 中的 key。
pub fn move_label(rule: MoveKey) -> String {
    let role = match rule {
        MoveKey::InventoryToStorage => "背包格到仓库格",
        MoveKey::StorageToInventory => "仓库格到背包格",
        MoveKey::StorageToStorage => "仓库格到仓库格",
    };
    format!("{role}（{}）", rule.as_str())
}

/// 三个搬运入口与诊断信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveEntries {
    /// 背包格 → 仓库格。
    pub inventory_to_storage: DiscoveredEntry,
    /// 仓库格 → 背包格。
    pub storage_to_inventory: DiscoveredEntry,
    /// 仓库格 → 仓库格。
    pub storage_to_storage: DiscoveredEntry,
}

impl MoveEntries {
    /// 按 `actions.json` 的顺序列出三个搬运条目。
    pub fn entries(&self) -> [&DiscoveredEntry; 3] {
        [
            &self.inventory_to_storage,
            &self.storage_to_inventory,
            &self.storage_to_storage,
        ]
    }
}

/// 规则的中文名与 `actions.json` 中的 key。
pub fn rule_label(rule: ActionKey) -> String {
    let role = match rule {
        ActionKey::SalvageAllByRarity => "按品质全部分解",
        ActionKey::MerchantSellAll => "全部出售",
        ActionKey::StorageDepositAll => "全部存入",
    };
    format!("{role}（{}）", rule.as_str())
}

/// 识别出的一个入口。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredEntry {
    /// `actions.json` 条目。
    pub entry: ExecutorEntry,
    /// 方法签名文本，例如 `System.Void T::M()`（只用于显示）。
    pub label: String,
    /// 方法代码是否引用存档系统类型（诊断：是否自己检查“忙”标志）。
    pub reads_save_system: bool,
}

/// 三个入口与诊断信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutorEntries {
    /// 按品质全部分解。
    pub salvage: DiscoveredEntry,
    /// 商人全部出售。
    pub sell: DiscoveredEntry,
    /// 仓库全部存入。
    pub deposit: DiscoveredEntry,
    /// 三个搬运入口（`actions.json` 的可选 `moves`）。
    pub moves: MoveEntries,
    /// 仓库面板中调用存入方法的方法签名（诊断）。
    pub deposit_callers: Vec<String>,
    /// 三个入口共同调用的静态格子检查的签名（诊断）。
    pub common_slot_checks: Vec<String>,
    /// 组件自己读取的规则（`actions.json` 的 `reads`）；识别失败时为 `None`。
    pub reads: Option<Reads>,
    /// `reads` 没有生成的原因；生成了时为 `None`。
    pub reads_skipped: Option<String>,
    /// M13 托管原生动作白名单（`actions.json` 的可选 `managed` 段）；识别失败时为 `None`。
    pub managed: Option<ManagedActions>,
    /// M14 独立白名单（`actions.json` 的可选 `m14` 段）；识别失败时为 `None`。
    pub m14: Option<deskrawl_exec_proto::M14Actions>,
    /// M16 独立白名单（`actions.json` 的可选 `m16` 段）；识别失败时为 `None`。
    pub m16: Option<deskrawl_exec_proto::M16Actions>,
}

impl ExecutorEntries {
    /// 转换为 `actions.json`，并按 `executor-spec.md` 第 3.5 节与第 7 节完整校验。
    pub fn to_actions_file(&self) -> Result<ActionsFile, ActionsError> {
        let file = ActionsFile {
            schema: ACTIONS_SCHEMA,
            executor: vec![
                self.salvage.entry.clone(),
                self.sell.entry.clone(),
                self.deposit.entry.clone(),
            ],
            moves: Some(
                self.moves
                    .entries()
                    .iter()
                    .map(|e| e.entry.clone())
                    .collect(),
            ),
            reads: self.reads.clone(),
            managed: self.managed.clone(),
            m14: self.m14.clone(),
            m16: self.m16.clone(),
        };
        file.validate()?;
        Ok(file)
    }
}

impl TryFrom<&ExecutorEntries> for ActionsFile {
    type Error = ActionsError;

    fn try_from(entries: &ExecutorEntries) -> Result<Self, Self::Error> {
        entries.to_actions_file()
    }
}

/// 从已加载的游戏文件识别三个入口与 `reads`。任一入口规则的候选不是恰好一个就返回错误；
/// `reads` 识别失败只记录原因（`actions.json` 仍合法，但执行器会在 `Arm` 时拒绝）。
pub fn discover_executor_entries(model: &GameModel) -> Result<ExecutorEntries, EntriesError> {
    let logical = identify(model)?;
    discover_executor_entries_with(model, &logical)
}

/// 同 [`discover_executor_entries`]，复用调用方已有的逻辑类型识别结果。
pub fn discover_executor_entries_with(
    model: &GameModel,
    logical: &LogicalTypes,
) -> Result<ExecutorEntries, EntriesError> {
    let catalog = Catalog::build(model)?;
    let view = ModelView::new(model, &catalog)?;
    let mut entries = discover(&catalog, &view)?;
    match discover_save_busy_read(model, logical) {
        Ok(read) => {
            entries.reads = Some(Reads { save_busy: read });
        }
        Err(reason) => entries.reads_skipped = Some(reason),
    }
    // reads 本身也要能通过校验；不合格时宁可不写 reads，也不写出无法加载的 actions.json。
    let managed_reads = entries.reads.clone().or_else(|| {
        discover_save_busy_read(model, logical)
            .ok()
            .map(|r| Reads { save_busy: r })
    });
    entries.managed = match managed_reads {
        Some(ref reads) => {
            crate::managed_entries::discover_managed_actions_with_reads(model, reads.clone()).ok()
        }
        None => None,
    };
    entries.m14 = match (&managed_reads, &entries.managed) {
        (Some(reads), Some(managed)) => {
            crate::m14_entries::discover_m14_actions_with_parts(model, reads.clone(), managed).ok()
        }
        (Some(reads), None) => {
            crate::m14_entries::discover_m14_actions_with_reads(model, reads.clone()).ok()
        }
        (None, _) => None,
    };
    entries.m16 = match &managed_reads {
        Some(reads) => crate::managed_entries::ManagedModelView::new(model)
            .ok()
            .and_then(|view| crate::m16_entries::discover_m16_with(&view, reads.clone()).ok()),
        None => None,
    };
    if entries.to_actions_file().is_err() {
        entries.m16 = None;
        if entries.to_actions_file().is_err() {
            entries.m14 = None;
            if entries.to_actions_file().is_err() {
                entries.managed = None;
                if let Err(e) = entries.to_actions_file() {
                    entries.reads = None;
                    entries.reads_skipped = Some(format!("reads 不符合 actions.json 规则：{e}"));
                    entries.to_actions_file()?;
                }
            }
        }
    }
    Ok(entries)
}

/// 存档系统“忙”标志的读取规则：存档系统按 `auxiliary` 的结构规则唯一识别，“忙”字段与锁定写入
/// 的前置检查用同一条结构规则（`write::pick_busy`）。失败时返回人类可读的原因。
pub fn discover_save_busy_read(
    model: &GameModel,
    logical: &LogicalTypes,
) -> Result<SaveBusyRead, String> {
    let save = identify_save_system(model, logical).map_err(|e| e.to_string())?;
    let fields = identify_save_fields(model, logical, &save).map_err(|e| e.to_string())?;
    let md = model.metadata();
    let image = md
        .image_name_of(save.index)
        .map_err(|e| e.to_string())?
        .map(str::to_owned);
    save_busy_read(
        image,
        &save.namespace,
        &save.name,
        md.declaring_type_of(save.index).is_some(),
        &save.static_field.name,
        fields.busy.offset,
    )
}

/// 由识别结果组装读取规则，并做组件能否在进程内解析的检查。
pub(crate) fn save_busy_read(
    image: Option<String>,
    namespace: &str,
    name: &str,
    nested: bool,
    static_field: &str,
    busy_offset: u64,
) -> Result<SaveBusyRead, String> {
    // 组件按“镜像、命名空间、类型名”调用 il2cpp_class_from_name，嵌套类型解析不到。
    if nested {
        return Err("存档系统是嵌套类型，进程内无法按命名空间与类型名解析".to_owned());
    }
    let image = image.ok_or("存档系统不属于任何程序集镜像")?;
    let field_offset = u32::try_from(busy_offset)
        .ok()
        .filter(|o| *o != 0 && *o < MAX_FIELD_OFFSET)
        .ok_or("“忙”标志的偏移超出对象内偏移的合理范围")?;
    let read = SaveBusyRead {
        class: ClassRef {
            image,
            namespace: namespace.to_owned(),
            name: name.to_owned(),
        },
        static_field: static_field.to_owned(),
        field_offset,
    };
    Reads {
        save_busy: read.clone(),
    }
    .validate()
    .map_err(|e| e.to_string())?;
    Ok(read)
}

// ---- 规则层：只依赖方法目录与 [`GameView`]，测试用虚构数据驱动 ----

/// 一个有代码的托管方法。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MethodRecord {
    /// 所在镜像。
    pub(crate) image: String,
    /// 声明类型的定义索引。
    pub(crate) type_index: u32,
    /// 声明类型全名。
    pub(crate) type_name: String,
    /// 方法名。
    pub(crate) name: String,
    /// metadata token。
    pub(crate) token: u32,
    /// 是否静态。
    pub(crate) is_static: bool,
    /// 参数类型全名（显示写法，识别规则按它匹配）。
    pub(crate) params: Vec<String>,
    /// 返回类型全名（显示写法）。
    pub(crate) returns: String,
    /// 参数类型全名（`il2cpp_type_get_name` 写法，写入 `actions.json`）。
    pub(crate) runtime_params: Vec<String>,
    /// 返回类型全名（`il2cpp_type_get_name` 写法，写入 `actions.json`）。
    pub(crate) runtime_returns: String,
}

impl MethodRecord {
    /// `[static ]返回类型 声明类型::方法名(参数, …)`，与 `write_probe` 的打印格式一致。
    pub(crate) fn label(&self) -> String {
        format!(
            "{}{} {}::{}({})",
            if self.is_static { "static " } else { "" },
            self.returns,
            self.type_name,
            self.name,
            self.params.join(", ")
        )
    }

    fn is_salvage_target(&self) -> bool {
        self.is_static && self.returns == TYPE_INT32 && self.params == [RARITY_TYPE]
    }

    fn is_deposit_candidate(&self) -> bool {
        !self.is_static && self.returns == DEPOSIT_RETURN && self.params.is_empty()
    }

    fn is_slot_check(&self) -> bool {
        self.is_static && self.returns == TYPE_BOOLEAN && self.params == [SLOT_TYPE]
    }

    /// 搬运候选：仓库上的三参数实例方法，返回布尔值（背包 ↔ 仓库）或无返回值（仓库内搬运）。
    fn is_move_candidate(&self) -> bool {
        !self.is_static
            && self.type_name == STORAGE
            && (self.returns == TYPE_BOOLEAN || self.returns == TYPE_VOID)
            && self.params == [TYPE_INT32, TYPE_INT32, TYPE_INT32]
    }

    /// 格子间的按数量搬运（`InventorySlot.fts`）：静态、两个格子参数加一个整数、返回布尔值。
    fn is_slot_fts(&self) -> bool {
        self.is_static
            && self.type_name == SLOT_TYPE
            && self.returns == TYPE_BOOLEAN
            && self.params == [SLOT_TYPE, SLOT_TYPE, TYPE_INT32]
    }

    /// 仓库的页解锁判定：一个整数参数、返回布尔值的实例方法（`Storage.gkc`）。
    fn is_storage_page_check(&self) -> bool {
        !self.is_static
            && self.type_name == STORAGE
            && self.returns == TYPE_BOOLEAN
            && self.params == [TYPE_INT32]
    }

    /// 仓库的无参无返回实例方法（变化通知：`gki` / `gkh`）。
    fn is_storage_void(&self) -> bool {
        !self.is_static
            && self.type_name == STORAGE
            && self.returns == TYPE_VOID
            && self.params.is_empty()
    }
}

/// 代码地址 → 该地址上的方法（相同代码可能被多个方法共用），按镜像、类型、方法顺序。
#[derive(Debug, Default, Clone)]
pub(crate) struct Catalog {
    pub(crate) methods: BTreeMap<u64, Vec<MethodRecord>>,
}

impl Catalog {
    pub(crate) fn insert(&mut self, va: u64, record: MethodRecord) {
        self.methods.entry(va).or_default().push(record);
    }

    /// 声明类型为 `type_name` 的方法：每个地址取该类型的第一个方法。
    fn of_type(&self, type_name: &str) -> BTreeMap<u64, &MethodRecord> {
        self.methods
            .iter()
            .filter_map(|(va, list)| {
                list.iter()
                    .find(|m| m.type_name == type_name)
                    .map(|m| (*va, m))
            })
            .collect()
    }

    fn has(&self, va: u64, pred: impl Fn(&MethodRecord) -> bool) -> bool {
        self.methods
            .get(&va)
            .is_some_and(|list| list.iter().any(pred))
    }

    fn calls_into(&self, features: &CodeFeatures, type_name: &str) -> bool {
        features
            .calls
            .iter()
            .any(|c| self.has(*c, |m| m.type_name == type_name))
    }

    fn label_of(&self, va: u64) -> Option<String> {
        self.methods
            .get(&va)
            .and_then(|list| list.first())
            .map(MethodRecord::label)
    }
}

/// 方法代码中观察到的结构特征。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct CodeFeatures {
    /// 直接调用或跳转的目标地址。
    pub(crate) calls: BTreeSet<u64>,
    /// 经类型信息引用槽引用的类型全名。
    pub(crate) types: BTreeSet<String>,
    /// 经方法引用槽引用的方法签名文本（[`MethodRecord::label`] 格式）。
    pub(crate) method_refs: BTreeSet<String>,
}

/// 引用槽指向的元数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SlotRef {
    Type(String),
    Method(String),
}

/// 声明类型的事实。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClassFacts {
    /// 所在镜像；不属于任何镜像时为 `None`。
    pub(crate) image: Option<String>,
    /// 命名空间。
    pub(crate) namespace: String,
    /// 类型名。
    pub(crate) name: String,
    /// 是否嵌套类型。
    pub(crate) nested: bool,
    /// 类型为自身、有静态区偏移的静态字段名（单例候选）。
    pub(crate) singletons: Vec<String>,
}

/// 入口代码。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EntryCode {
    /// 相对映像基址的 RVA。
    pub(crate) rva: u32,
    /// 入口处的字节（应为 [`CODE_DIGEST_LEN`] 字节）。
    pub(crate) window: Vec<u8>,
    /// 窗口内是否有基址重定位。
    pub(crate) relocated: bool,
}

/// 规则需要的游戏文件视图。生产实现读取 [`GameModel`]，测试用虚构数据。
pub(crate) trait GameView {
    /// 方法代码的结构特征；不在分析范围或无法分析时为 `None`。
    fn features(&self, va: u64) -> Option<CodeFeatures>;
    /// 叶 lambda 入口处的代码字节。
    fn forwarder_code(&self, va: u64) -> Result<Vec<u8>, GameError>;
    /// 声明类型的事实。
    fn class_facts(&self, type_index: u32) -> Result<ClassFacts, GameError>;
    /// 入口代码。
    fn entry_code(&self, va: u64) -> Result<EntryCode, GameError>;
}

fn unique<T>(rule: ActionKey, mut candidates: Vec<T>) -> Result<T, EntriesError> {
    match candidates.len() {
        0 => Err(EntriesError::NotFound { rule }),
        1 => candidates.pop().ok_or(EntriesError::NotFound { rule }),
        count => Err(EntriesError::NotUnique { rule, count }),
    }
}

/// 执行三条规则并生成条目；结果必须通过 `actions.json` 校验。
pub(crate) fn discover(
    catalog: &Catalog,
    view: &dyn GameView,
) -> Result<ExecutorEntries, EntriesError> {
    let (salvage_va, salvage_method, rarities) = find_salvage(catalog, view)?;
    let (sell_va, sell_method) = find_sell(catalog, view)?;
    let (deposit_va, deposit_method) = find_deposit(catalog, view)?;
    let moves = find_moves(catalog, view)?;

    let deposit_callers: Vec<String> = catalog
        .of_type(STORAGE_PANEL)
        .into_iter()
        .filter(|(va, _)| {
            view.features(*va)
                .is_some_and(|f| f.calls.contains(&deposit_va))
        })
        .map(|(_, m)| m.label())
        .collect();

    let slot_checks = |va: u64| -> BTreeSet<u64> {
        view.features(va)
            .map(|f| {
                f.calls
                    .into_iter()
                    .filter(|c| catalog.has(*c, MethodRecord::is_slot_check))
                    .collect()
            })
            .unwrap_or_default()
    };
    let common_slot_checks: Vec<String> = slot_checks(salvage_va)
        .intersection(&slot_checks(sell_va))
        .copied()
        .collect::<BTreeSet<u64>>()
        .intersection(&slot_checks(deposit_va))
        .filter_map(|va| catalog.label_of(*va))
        .collect();

    let entries = ExecutorEntries {
        salvage: build_entry(
            view,
            ActionKey::SalvageAllByRarity,
            salvage_va,
            &salvage_method,
            rarities.into_iter().collect(),
        )?,
        sell: build_entry(
            view,
            ActionKey::MerchantSellAll,
            sell_va,
            &sell_method,
            Vec::new(),
        )?,
        deposit: build_entry(
            view,
            ActionKey::StorageDepositAll,
            deposit_va,
            &deposit_method,
            Vec::new(),
        )?,
        moves,
        deposit_callers,
        common_slot_checks,
        reads: None,
        reads_skipped: None,
        managed: None,
        m14: None,
        m16: None,
    };
    // 不合格的识别结果不能写成 actions.json，这里就拒绝，调用方拿到的总是可用结果。
    validate_moves(
        &entries
            .moves
            .entries()
            .iter()
            .map(|e| e.entry.clone())
            .collect::<Vec<_>>(),
    )?;
    entries.to_actions_file()?;
    Ok(entries)
}

/// 分解：按“转调形状 + 目标签名”识别，所有 lambda 必须指向同一个目标。
fn find_salvage(
    catalog: &Catalog,
    view: &dyn GameView,
) -> Result<(u64, MethodRecord, BTreeSet<u32>), EntriesError> {
    let rule = ActionKey::SalvageAllByRarity;
    let mut targets: BTreeMap<u64, BTreeSet<u32>> = BTreeMap::new();
    for va in catalog.of_type(SALVAGE_LAMBDAS).keys() {
        let code = view.forwarder_code(*va)?;
        let Some((arg, target)) = forwarding_call(&code, *va) else {
            continue;
        };
        if catalog.has(target, MethodRecord::is_salvage_target) {
            targets.entry(target).or_default().insert(arg);
        }
    }
    let (va, rarities) = unique(rule, targets.into_iter().collect())?;
    // 同一段代码可能被多个方法共用；条目必须指向唯一一个符合签名的方法。
    let methods: Vec<MethodRecord> = catalog
        .methods
        .get(&va)
        .map(|list| {
            list.iter()
                .filter(|m| m.is_salvage_target())
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    Ok((va, unique(rule, methods)?, rarities))
}

/// 出售：商人面板 `Awake` 中以方法引用出现的、面板自身的无参 `void` 实例方法。
fn find_sell(catalog: &Catalog, view: &dyn GameView) -> Result<(u64, MethodRecord), EntriesError> {
    // 方法引用以签名文本表示；实例方法的文本不以 `static ` 开头，所以前缀同时排除了静态方法。
    let prefix = format!("{TYPE_VOID} {SELL_PANEL}::");
    let panel = catalog.of_type(SELL_PANEL);
    let refs: BTreeSet<String> = panel
        .iter()
        .filter(|(_, m)| m.name == AWAKE)
        .filter_map(|(va, _)| view.features(*va))
        .flat_map(|f| f.method_refs.into_iter())
        .filter(|r| r.starts_with(&prefix) && r.ends_with("()"))
        .collect();
    let candidates: Vec<(u64, MethodRecord)> = panel
        .iter()
        .filter(|(_, m)| refs.contains(&m.label()))
        .map(|(va, m)| (*va, (*m).clone()))
        .collect();
    unique(ActionKey::MerchantSellAll, candidates)
}

/// 存入：仓库上无参、返回两个整数、并调用战斗自动化方法的实例方法。
fn find_deposit(
    catalog: &Catalog,
    view: &dyn GameView,
) -> Result<(u64, MethodRecord), EntriesError> {
    let candidates: Vec<(u64, MethodRecord)> = catalog
        .of_type(STORAGE)
        .into_iter()
        .filter(|(va, m)| {
            m.is_deposit_candidate()
                && view
                    .features(*va)
                    .is_some_and(|f| catalog.calls_into(&f, COMBAT_AUTOMATION))
        })
        .map(|(va, m)| (va, m.clone()))
        .collect();
    unique(ActionKey::StorageDepositAll, candidates)
}

/// 搬运入口（`docs/m11b-spike.md` 第 3.1 节）：仓库上签名为 `bool (int, int, int)` 的实例方法，
/// 且调用格子间的按数量搬运（`InventorySlot.fts`）与仓库的变化通知（无参无返回的仓库方法）。
/// 两类变化通知靠是否再调用另一个同类方法区分（背包+仓库通知的 `gki` 会调用只通知仓库的 `gkh`）：
///
/// - 只调用“不转调同类方法”的通知：仓库格 → 仓库格（`gkm`，只通知仓库）；
/// - 调用“转调同类方法”的通知，且直接调用页解锁判定（`Storage.gkc`）：背包格 → 仓库格（`gku`）；
/// - 调用同一通知但不调用页解锁判定：仓库格 → 背包格（`gkv`）。
fn find_moves(catalog: &Catalog, view: &dyn GameView) -> Result<MoveEntries, MoveEntriesError> {
    let calls_storage_void = |va: u64| catalog.has(va, MethodRecord::is_storage_void);
    let nested_notify = |va: u64| -> bool {
        view.features(va)
            .is_some_and(|f| f.calls.iter().any(|c| calls_storage_void(*c)))
    };
    let mut found: BTreeMap<MoveKey, Vec<(u64, MethodRecord)>> = BTreeMap::new();
    for (va, record) in catalog.of_type(STORAGE) {
        if !record.is_move_candidate() {
            continue;
        }
        let Some(features) = view.features(va) else {
            continue;
        };
        let calls_fts = features
            .calls
            .iter()
            .any(|c| catalog.has(*c, MethodRecord::is_slot_fts));
        if !calls_fts {
            continue;
        }
        let notify_targets: Vec<u64> = features
            .calls
            .iter()
            .copied()
            .filter(|c| calls_storage_void(*c))
            .collect();
        if notify_targets.is_empty() {
            continue;
        }
        // 背包+仓库通知（gki）会调用只通知仓库的 gkh；只通知仓库的那一个不再转调同类方法。
        let inventory_and_storage_notify = notify_targets.iter().any(|c| nested_notify(*c));
        let key = if !inventory_and_storage_notify {
            MoveKey::StorageToStorage
        } else {
            let page_checks = features
                .calls
                .iter()
                .filter(|c| catalog.has(**c, MethodRecord::is_storage_page_check))
                .count();
            if page_checks >= 1 {
                MoveKey::InventoryToStorage
            } else {
                MoveKey::StorageToInventory
            }
        };
        found.entry(key).or_default().push((va, record.clone()));
    }
    let mut take = |key: MoveKey| -> Result<(u64, MethodRecord), MoveEntriesError> {
        let mut candidates = found.remove(&key).unwrap_or_default();
        unique_move(key, std::mem::take(&mut candidates))
    };
    let (from_inventory_va, from_inventory) = take(MoveKey::InventoryToStorage)?;
    let (to_inventory_va, to_inventory) = take(MoveKey::StorageToInventory)?;
    let (storage_va, storage_method) = take(MoveKey::StorageToStorage)?;
    Ok(MoveEntries {
        inventory_to_storage: build_move_entry(
            view,
            MoveKey::InventoryToStorage,
            from_inventory_va,
            &from_inventory,
        )?,
        storage_to_inventory: build_move_entry(
            view,
            MoveKey::StorageToInventory,
            to_inventory_va,
            &to_inventory,
        )?,
        storage_to_storage: build_move_entry(
            view,
            MoveKey::StorageToStorage,
            storage_va,
            &storage_method,
        )?,
    })
}

fn unique_move<T>(rule: MoveKey, mut candidates: Vec<T>) -> Result<T, MoveEntriesError> {
    match candidates.len() {
        0 => Err(MoveEntriesError::NotFound { rule }),
        1 => candidates.pop().ok_or(MoveEntriesError::NotFound { rule }),
        count => Err(MoveEntriesError::NotUnique { rule, count }),
    }
}

fn build_move_entry(
    view: &dyn GameView,
    rule: MoveKey,
    va: u64,
    method: &MethodRecord,
) -> Result<DiscoveredEntry, MoveEntriesError> {
    let facts = view
        .class_facts(method.type_index)
        .map_err(|source| MoveEntriesError::Code { rule, source })?;
    if facts.nested {
        return Err(MoveEntriesError::NestedClass { rule });
    }
    let class = ClassRef {
        image: facts.image.ok_or(MoveEntriesError::NoImage { rule })?,
        namespace: facts.namespace,
        name: facts.name,
    };
    let receiver = match facts.singletons.as_slice() {
        [field] => Some(ReceiverRef {
            class: class.clone(),
            static_field: field.clone(),
        }),
        other => {
            return Err(MoveEntriesError::Receiver {
                rule,
                count: other.len(),
            });
        }
    };
    let code = view
        .entry_code(va)
        .map_err(|source| MoveEntriesError::Code { rule, source })?;
    if code.relocated {
        return Err(MoveEntriesError::Relocated { rule });
    }
    let digest = code_digest_hex(&code.window).ok_or_else(|| MoveEntriesError::Code {
        rule,
        source: GameError::OutOfBounds {
            context: "入口代码",
            offset: u64::from(code.rva),
            len: CODE_DIGEST_LEN as u64,
            size: code.window.len() as u64,
        },
    })?;
    Ok(DiscoveredEntry {
        entry: ExecutorEntry {
            key: rule.as_str().to_owned(),
            class,
            method: MethodSig {
                token: method.token,
                is_static: method.is_static,
                params: method.runtime_params.clone(),
                returns: method.runtime_returns.clone(),
            },
            rva: code.rva,
            code_sha256_16: digest,
            receiver,
            args: Vec::new(),
        },
        label: method.label(),
        reads_save_system: view
            .features(va)
            .is_some_and(|f| f.types.contains(SAVE_SYSTEM)),
    })
}

fn build_entry(
    view: &dyn GameView,
    rule: ActionKey,
    va: u64,
    method: &MethodRecord,
    args: Vec<u32>,
) -> Result<DiscoveredEntry, EntriesError> {
    let facts = view.class_facts(method.type_index)?;
    if facts.nested {
        return Err(EntriesError::NestedClass { rule });
    }
    let class = ClassRef {
        image: facts.image.ok_or(EntriesError::NoImage { rule })?,
        namespace: facts.namespace,
        name: facts.name,
    };
    // 静态方法（分解）没有接收对象；实例方法的接收对象是声明类型的单例字段，必须唯一。
    let receiver = if method.is_static {
        None
    } else {
        match facts.singletons.as_slice() {
            [field] => Some(ReceiverRef {
                class: class.clone(),
                static_field: field.clone(),
            }),
            other => {
                return Err(EntriesError::Receiver {
                    rule,
                    count: other.len(),
                });
            }
        }
    };
    let code = view
        .entry_code(va)
        .map_err(|source| EntriesError::Code { rule, source })?;
    if code.relocated {
        return Err(EntriesError::Relocated { rule });
    }
    let digest = code_digest_hex(&code.window).ok_or_else(|| EntriesError::Code {
        rule,
        source: GameError::OutOfBounds {
            context: "入口代码",
            offset: u64::from(code.rva),
            len: CODE_DIGEST_LEN as u64,
            size: code.window.len() as u64,
        },
    })?;
    Ok(DiscoveredEntry {
        entry: ExecutorEntry {
            key: rule.as_str().to_owned(),
            class,
            // 组件用 il2cpp_type_get_name 逐字比较，这里必须写运行时写法而不是显示写法。
            method: MethodSig {
                token: method.token,
                is_static: method.is_static,
                params: method.runtime_params.clone(),
                returns: method.runtime_returns.clone(),
            },
            rva: code.rva,
            code_sha256_16: digest,
            receiver,
            args,
        },
        label: method.label(),
        reads_save_system: view
            .features(va)
            .is_some_and(|f| f.types.contains(SAVE_SYSTEM)),
    })
}

/// 叶 lambda 的转调形状：只允许清零 `edx`（方法信息参数）与给 `ecx` 赋常量，随后 `jmp`/`call`
/// 到目标。返回 `ecx` 的常量与目标地址；不是这种形状时返回 `None`。
pub(crate) fn forwarding_call(code: &[u8], va: u64) -> Option<(u32, u64)> {
    let mut decoder = Decoder::with_ip(64, code, va, DecoderOptions::NONE);
    let mut instruction = Instruction::default();
    let mut ecx = None;
    for _ in 0..FORWARDER_INSTRUCTIONS {
        if !decoder.can_decode() {
            break;
        }
        decoder.decode_out(&mut instruction);
        let reg_reg = instruction.op0_kind() == OpKind::Register
            && instruction.op1_kind() == OpKind::Register;
        match instruction.mnemonic() {
            Mnemonic::Xor
                if reg_reg && instruction.op0_register() == instruction.op1_register() =>
            {
                match instruction.op0_register() {
                    Register::ECX => ecx = Some(0),
                    Register::EDX => {}
                    _ => return None,
                }
            }
            Mnemonic::Mov
                if instruction.op0_kind() == OpKind::Register
                    && instruction.op0_register() == Register::ECX
                    && instruction.op1_kind() == OpKind::Immediate32 =>
            {
                ecx = Some(instruction.immediate32());
            }
            Mnemonic::Jmp | Mnemonic::Call if instruction.op0_kind() == OpKind::NearBranch64 => {
                return ecx.map(|v| (v, instruction.near_branch_target()));
            }
            _ => return None,
        }
    }
    None
}

/// 反汇编一段方法代码并提取特征；连续两个 `int3` 视为函数结束。`resolve` 把 RIP 相对引用的
/// 地址解释为元数据引用槽。
pub(crate) fn extract_features(
    code: &[u8],
    start_va: u64,
    resolve: &dyn Fn(u64) -> Option<SlotRef>,
) -> CodeFeatures {
    let mut decoder = Decoder::with_ip(64, code, start_va, DecoderOptions::NONE);
    let mut instruction = Instruction::default();
    let mut out = CodeFeatures::default();
    let mut int3_run = 0;
    for _ in 0..MAX_INSTRUCTIONS {
        if !decoder.can_decode() {
            break;
        }
        decoder.decode_out(&mut instruction);
        if instruction.mnemonic() == Mnemonic::Int3 {
            int3_run += 1;
            if int3_run >= 2 {
                break;
            }
            continue;
        }
        int3_run = 0;
        if instruction.is_ip_rel_memory_operand()
            && let Some(slot) = resolve(instruction.ip_rel_memory_address())
        {
            match slot {
                SlotRef::Type(name) => out.types.insert(name),
                SlotRef::Method(label) => out.method_refs.insert(label),
            };
        }
        if matches!(instruction.mnemonic(), Mnemonic::Call | Mnemonic::Jmp)
            && instruction.op0_kind() == OpKind::NearBranch64
        {
            out.calls.insert(instruction.near_branch_target());
        }
    }
    out
}

/// IL2CPP 未初始化的元数据引用槽保存编码值：最低位为 1、高 32 位为 0、第 29–31 位为用途，
/// 其余位右移一位为索引。返回 `(用途, 索引)`。
pub(crate) fn decode_usage(value: u64) -> Option<(u64, u32)> {
    if value & 1 == 0 || value >> 32 != 0 {
        return None;
    }
    let index = u32::try_from((value & 0x1FFF_FFFF) >> 1).ok()?;
    Some((value >> 29, index))
}

// ---- 生产实现：读取 GameModel ----

fn method_record(model: &GameModel, global: u32, image: &str) -> Result<MethodRecord, GameError> {
    let md = model.metadata();
    let method = md.method(global)?;
    let type_index = method
        .declaring_type
        .ok_or_else(|| GameError::InvalidMetadata {
            reason: format!("方法 {global} 没有声明类型"),
        })?;
    let parameters = md.method_parameters(method);
    let params = parameters
        .iter()
        .map(|p| model.type_name_by_index(p.type_index))
        .collect::<Result<Vec<_>, _>>()?;
    let runtime_params = parameters
        .iter()
        .map(|p| model.runtime_type_name_by_index(p.type_index))
        .collect::<Result<Vec<_>, _>>()?;
    let (returns, runtime_returns) = match method.return_type {
        Some(t) => (
            model.type_name_by_index(t)?,
            model.runtime_type_name_by_index(t)?,
        ),
        None => (TYPE_VOID.to_owned(), TYPE_VOID.to_owned()),
    };
    Ok(MethodRecord {
        image: image.to_owned(),
        type_index,
        type_name: md.type_full_name(type_index)?,
        name: md.string(method.name_index)?.to_owned(),
        token: method.token,
        is_static: method.is_static(),
        params,
        returns,
        runtime_params,
        runtime_returns,
    })
}

impl Catalog {
    /// 为 [`IMAGES`] 中存在的镜像建立方法目录（只收录有代码的方法）。
    pub(crate) fn build(model: &GameModel) -> Result<Self, GameError> {
        let md = model.metadata();
        let mut catalog = Self::default();
        for image_name in IMAGES {
            let Some(image) = md
                .images()
                .iter()
                .find(|i| md.string(i.name_index).ok() == Some(image_name))
            else {
                continue;
            };
            let Some(start) = image.type_start else {
                continue;
            };
            let addresses = method_addresses(model, image_name)?;
            for t in start..start + image.type_count {
                for global in md.method_range(t)? {
                    if let Some(va) = addresses.get(&global) {
                        catalog.insert(*va, method_record(model, global, image_name)?);
                    }
                }
            }
        }
        Ok(catalog)
    }
}

struct ModelView<'a> {
    model: &'a GameModel,
    functions: Vec<RuntimeFunction>,
    /// 有 [`SCANNED_IMAGE`] 方法的代码地址：只分析这些方法体。
    scanned: BTreeSet<u64>,
    cache: RefCell<HashMap<u64, Option<CodeFeatures>>>,
}

impl<'a> ModelView<'a> {
    fn new(model: &'a GameModel, catalog: &Catalog) -> Result<Self, GameError> {
        let scanned = catalog
            .methods
            .iter()
            .filter(|(_, list)| list.iter().any(|m| m.image == SCANNED_IMAGE))
            .map(|(va, _)| *va)
            .collect();
        Ok(Self {
            model,
            functions: model.pe().runtime_functions()?,
            scanned,
            cache: RefCell::new(HashMap::new()),
        })
    }

    fn resolve_slot(&self, address: u64) -> Option<SlotRef> {
        let value = self.model.pe().u64_at_va(address, "引用槽").ok()?;
        let (usage, index) = decode_usage(value)?;
        match usage {
            USAGE_TYPE_INFO | USAGE_IL2CPP_TYPE => {
                self.model.type_name_by_index(index).ok().map(SlotRef::Type)
            }
            USAGE_METHOD_DEF => method_record(self.model, index, "")
                .ok()
                .map(|m| SlotRef::Method(m.label())),
            _ => None,
        }
    }

    fn analyze(&self, va: u64) -> Option<CodeFeatures> {
        let pe = self.model.pe();
        let rva = pe.va_to_rva(va).ok()?;
        let range = function_containing(&self.functions, rva)?;
        let len = u64::from(range.end - range.begin).max(CODE_WINDOW);
        let code = pe.read_rva(range.begin, len, "代码").ok()?;
        let start_va = pe.image_base() + u64::from(range.begin);
        Some(extract_features(code, start_va, &|address| {
            self.resolve_slot(address)
        }))
    }
}

impl GameView for ModelView<'_> {
    fn features(&self, va: u64) -> Option<CodeFeatures> {
        if !self.scanned.contains(&va) {
            return None;
        }
        if let Some(cached) = self.cache.borrow().get(&va) {
            return cached.clone();
        }
        let features = self.analyze(va);
        self.cache.borrow_mut().insert(va, features.clone());
        features
    }

    fn forwarder_code(&self, va: u64) -> Result<Vec<u8>, GameError> {
        let pe = self.model.pe();
        Ok(pe
            .read_rva(pe.va_to_rva(va)?, FORWARDER_WINDOW, "代码")?
            .to_vec())
    }

    fn class_facts(&self, type_index: u32) -> Result<ClassFacts, GameError> {
        let md = self.model.metadata();
        let full_name = md.type_full_name(type_index)?;
        let singletons = self
            .model
            .fields(type_index)?
            .into_iter()
            .filter(|f| {
                f.is_static
                    && !f.is_const
                    && f.type_name == full_name
                    // 线程静态字段的偏移为负，不是进程内可读的单例。
                    && f.offset.is_some_and(|o| o >= 0)
            })
            .map(|f| f.name)
            .collect();
        Ok(ClassFacts {
            image: md.image_name_of(type_index)?.map(str::to_owned),
            namespace: md.type_namespace(type_index)?.to_owned(),
            name: md.type_name(type_index)?.to_owned(),
            nested: md.declaring_type_of(type_index).is_some(),
            singletons,
        })
    }

    fn entry_code(&self, va: u64) -> Result<EntryCode, GameError> {
        let pe = self.model.pe();
        let rva = pe.va_to_rva(va)?;
        let window = pe
            .read_rva(rva, CODE_DIGEST_LEN as u64, "入口代码")?
            .to_vec();
        let relocated = pe.relocation_overlaps(rva, CODE_DIGEST_LEN as u32)?;
        Ok(EntryCode {
            rva,
            window,
            relocated,
        })
    }
}

#[cfg(test)]
mod tests;
