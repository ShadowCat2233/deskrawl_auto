//! `actions.json` 模型与校验（`docs/executor-spec.md` 第 3.5 节），以及 `Arm` 载荷。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::layout::PAYLOAD_MAX_JSON;
use crate::m14::{M14Actions, M14MethodKey, validate_m14};
use crate::managed::{ManagedActions, ManagedKey, validate_managed};
use crate::{ActionsError, ProtoError};

/// 当前唯一支持的 `actions.json` 版本。
pub const ACTIONS_SCHEMA: u32 = 1;

/// 字符串字段的最大字节数。
pub const MAX_STRING_LEN: usize = 256;

// 类型全名约定（`docs/gap-spec.md` 第 8 节）：`method.params` 与 `method.returns` 必须与组件在
// 进程内用 `il2cpp_type_get_name` 得到的文本逐字相同，即 IL2CPP 的 IL 名称格式：
// `命名空间.类型名`；嵌套类型以 `.` 接在外层类型之后；泛型类型名去掉反引号与元数，
// 实参写成 `<实参1,实参2>`（逗号后没有空格）；数组 `T[]`、多维 `T[,]`、指针 `T*`、引用 `T&`。

/// 分解方法的返回类型全名（32 位整数）。
pub const TYPE_INT32: &str = "System.Int32";

/// 出售方法的返回类型全名（空类型）。
pub const TYPE_VOID: &str = "System.Void";

/// 存入方法的返回类型全名（两个 32 位整数的值元组，按 IL2CPP 写法逗号后无空格）。
pub const TYPE_INT32_PAIR: &str = "System.ValueTuple<System.Int32,System.Int32>";

/// 存档系统“忙”标志的字段类型全名。
pub const TYPE_BOOLEAN: &str = "System.Boolean";

/// 分解条目 `args` 的个数（分解面板四个按钮）。
pub const SALVAGE_ARG_COUNT: usize = 4;

/// 分解条目 `args` 的最大值。
pub const SALVAGE_ARG_MAX: u32 = 3;

/// 执行器条目的逻辑名。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActionKey {
    /// `salvage_all_by_rarity`：按品质全部分解。
    SalvageAllByRarity,
    /// `merchant_sell_all`：商人全部出售。
    MerchantSellAll,
    /// `storage_deposit_all`：仓库全部存入。
    StorageDepositAll,
}

impl ActionKey {
    /// 全部逻辑名。
    pub const ALL: [ActionKey; 3] = [
        Self::SalvageAllByRarity,
        Self::MerchantSellAll,
        Self::StorageDepositAll,
    ];

    /// JSON 中的文本。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SalvageAllByRarity => "salvage_all_by_rarity",
            Self::MerchantSellAll => "merchant_sell_all",
            Self::StorageDepositAll => "storage_deposit_all",
        }
    }

    /// 从 JSON 文本解析。
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// 搬运条目 `method.params` 的个数（`docs/m11b-spec.md` 第 4 节：源格、目标格、数量）。
pub const MOVE_ARG_COUNT: usize = 3;

/// 搬运条目的逻辑名（`actions.json` 的可选 `moves` 数组）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MoveKey {
    /// `move_inventory_to_storage`：背包格 → 仓库格，按数量搬运（游戏 `Storage.gku`）。
    InventoryToStorage,
    /// `move_storage_to_inventory`：仓库格 → 背包格，按数量搬运（游戏 `Storage.gkv`）。
    StorageToInventory,
    /// `move_storage_to_storage`：仓库格 → 仓库格，按数量搬运（游戏 `Storage.gkm`）。
    StorageToStorage,
}

impl MoveKey {
    /// 全部搬运逻辑名。
    pub const ALL: [MoveKey; 3] = [
        Self::InventoryToStorage,
        Self::StorageToInventory,
        Self::StorageToStorage,
    ];

    /// JSON 中的文本。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InventoryToStorage => "move_inventory_to_storage",
            Self::StorageToInventory => "move_storage_to_inventory",
            Self::StorageToStorage => "move_storage_to_storage",
        }
    }

    /// 从 JSON 文本解析。
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// 类型引用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassRef {
    /// 程序集映像名。
    pub image: String,
    /// 命名空间，可为空。
    pub namespace: String,
    /// 类型名。
    pub name: String,
}

/// 方法签名。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MethodSig {
    /// metadata token。
    pub token: u32,
    /// 是否静态方法。
    #[serde(rename = "static")]
    pub is_static: bool,
    /// 参数类型全名。
    pub params: Vec<String>,
    /// 返回类型全名。
    pub returns: String,
}

/// 接收对象：声明类型上类型为自身的静态字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiverRef {
    /// 单例所在类型。
    pub class: ClassRef,
    /// 静态字段名。
    pub static_field: String,
}

/// 一个执行器条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutorEntry {
    /// 逻辑名原文；校验通过后一定能由 [`ActionKey::parse`] 解析。
    pub key: String,
    /// 声明类型。
    pub class: ClassRef,
    /// 方法签名。
    pub method: MethodSig,
    /// 方法代码相对 `GameAssembly.dll` 基址的 RVA。
    pub rva: u32,
    /// 入口代码 SHA-256 的前 16 字节，32 个小写十六进制字符。
    pub code_sha256_16: String,
    /// 接收对象；静态方法为 `null`。
    pub receiver: Option<ReceiverRef>,
    /// 分解按钮的品质值；其他条目为空。
    pub args: Vec<u32>,
}

impl ExecutorEntry {
    /// 逻辑名；未知时为 `None`。
    pub fn action(&self) -> Option<ActionKey> {
        ActionKey::parse(&self.key)
    }

    /// 搬运逻辑名；未知时为 `None`。
    pub fn move_action(&self) -> Option<MoveKey> {
        MoveKey::parse(&self.key)
    }
}

/// 存档系统“忙”标志的读取规则（`docs/executor-spec.md` 第 7 节）。
///
/// `class` 的静态字段 `static_field` 是存档系统单例，`field_offset` 是该对象上“忙”布尔字段的
/// 偏移（引用类型对象内偏移，含对象头，与 IL2CPP 运行时报告的字段偏移同一口径）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveBusyRead {
    /// 存档系统类型。
    pub class: ClassRef,
    /// 单例静态字段名。
    pub static_field: String,
    /// “忙”布尔字段在对象内的偏移。
    pub field_offset: u32,
}

/// 组件在主线程自己读取的游戏状态规则（`actions.json` 顶层 `reads`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reads {
    /// 存档系统“忙”标志。
    pub save_busy: SaveBusyRead,
}

/// `field_offset` 的上限（不含）：对象内偏移不会大到这个程度，超出说明数据有误。
pub const MAX_FIELD_OFFSET: u32 = 65_536;

impl Reads {
    /// 按第 7 节校验：字符串非空、长度、无 NUL，`field_offset` 非 0 且小于 65536。
    pub fn validate(&self) -> Result<(), ActionsError> {
        let r = &self.save_busy;
        check_read_str("reads.save_busy.class.image", &r.class.image, true)?;
        check_read_str("reads.save_busy.class.namespace", &r.class.namespace, false)?;
        check_read_str("reads.save_busy.class.name", &r.class.name, true)?;
        check_read_str("reads.save_busy.static_field", &r.static_field, true)?;
        // 偏移 0 是对象头（类指针），不可能是布尔字段；过大的偏移说明数据被篡改或识别错误。
        if r.field_offset == 0 || r.field_offset >= MAX_FIELD_OFFSET {
            return Err(ActionsError::Reads {
                field: "reads.save_busy.field_offset",
                message: "必须非 0 且小于 65536".to_owned(),
            });
        }
        Ok(())
    }
}

fn check_read_str(field: &'static str, value: &str, required: bool) -> Result<(), ActionsError> {
    let message = str_problem(value, required);
    match message {
        Some(m) => Err(ActionsError::Reads {
            field,
            message: m.to_owned(),
        }),
        None => Ok(()),
    }
}

/// 字符串通用约束的违反说明；合格时为 `None`。
pub(crate) fn str_problem(value: &str, required: bool) -> Option<&'static str> {
    if required && value.is_empty() {
        Some("不能为空")
    } else if value.len() > MAX_STRING_LEN {
        Some("超过 256 字节")
    } else if value.contains('\0') {
        // 组件会把这些名称作为 C 字符串交给 IL2CPP 导出，NUL 会截断名称。
        Some("不能含 NUL 字符")
    } else {
        None
    }
}

/// `data/actions.json`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionsFile {
    /// 版本，必须为 1。
    pub schema: u32,
    /// 三个执行器条目。
    pub executor: Vec<ExecutorEntry>,
    /// 三个搬运条目（`docs/m11b-spec.md` 第 4 节）；缺失时搬运命令不可用，批量动作不受影响。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moves: Option<Vec<ExecutorEntry>>,
    /// 组件自己读取的规则；缺失时文件仍合法，但执行器不可用（`Arm` 拒绝）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reads: Option<Reads>,
    /// M13 深度托管原生动作白名单与只读字段表（可选；存在时随 `ActionsFile::validate` 一起校验）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed: Option<ManagedActions>,
    /// M14 独立白名单段（可选；存在时随 `ActionsFile::validate` 一起校验）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub m14: Option<M14Actions>,
    /// M16 独立白名单段（可选；存在时随 `ActionsFile::validate` 一起校验）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub m16: Option<crate::M16Actions>,
}

impl ActionsFile {
    /// 解析并校验。
    pub fn parse(bytes: &[u8]) -> Result<Self, ActionsError> {
        let file: Self =
            serde_json::from_slice(bytes).map_err(|e| ActionsError::Json(e.to_string()))?;
        file.validate()?;
        Ok(file)
    }

    /// 按第 3.5 节与第 7 节校验。
    pub fn validate(&self) -> Result<(), ActionsError> {
        if self.schema != ACTIONS_SCHEMA {
            return Err(ActionsError::Schema(self.schema));
        }
        validate_entries(&self.executor)?;
        if let Some(moves) = &self.moves {
            validate_moves(moves)?;
        }
        if let Some(reads) = &self.reads {
            reads.validate()?;
        }
        if let Some(managed) = &self.managed {
            validate_managed(managed)?;
        }
        if let Some(m14) = &self.m14 {
            validate_m14(m14)?;
        }
        if let Some(m16) = &self.m16 {
            crate::validate_m16(m16)?;
        }
        Ok(())
    }

    /// 按逻辑键取托管白名单方法条目。
    pub fn managed_entry(&self, key: ManagedKey) -> Option<&ExecutorEntry> {
        self.managed.as_ref()?.method_entry(key)
    }

    /// 按逻辑键取 M14 白名单方法条目。
    pub fn m14_entry(&self, key: M14MethodKey) -> Option<&ExecutorEntry> {
        self.m14.as_ref()?.method_entry(key)
    }

    /// 按逻辑名取条目。
    pub fn entry(&self, key: ActionKey) -> Option<&ExecutorEntry> {
        self.executor.iter().find(|e| e.action() == Some(key))
    }

    /// 按搬运逻辑名取条目；没有 `moves` 或缺少该条目时为 `None`。
    pub fn move_entry(&self, key: MoveKey) -> Option<&ExecutorEntry> {
        self.moves
            .as_ref()?
            .iter()
            .find(|e| e.move_action() == Some(key))
    }

    /// 序列化为带缩进的 JSON（先校验，不输出不合格的文件）。
    pub fn to_json_pretty(&self) -> Result<String, ActionsError> {
        self.validate()?;
        serde_json::to_string_pretty(self).map_err(|e| ActionsError::Json(e.to_string()))
    }
}

/// 校验执行器条目数组：恰好三个、key 各一次、每个条目按其 key 的规则合格。
pub fn validate_entries(entries: &[ExecutorEntry]) -> Result<(), ActionsError> {
    if entries.len() != ActionKey::ALL.len() {
        return Err(ActionsError::EntryCount(entries.len()));
    }
    let mut seen = HashSet::new();
    for (i, entry) in entries.iter().enumerate() {
        let Some(key) = entry.action() else {
            return Err(field_err(i, entry, "key", "不是已知的执行器逻辑名"));
        };
        if !seen.insert(key) {
            return Err(ActionsError::DuplicateKey {
                entry: i,
                key: entry.key.clone(),
            });
        }
        validate_entry(i, entry, key)?;
    }
    // 条目数等于 3 且 key 不重复时三者必然齐全；这里仍逐一核对，防止 ActionKey 以后增加成员时漏检。
    for key in ActionKey::ALL {
        if !seen.contains(&key) {
            return Err(ActionsError::MissingKey(key.as_str()));
        }
    }
    Ok(())
}

fn field_err(i: usize, entry: &ExecutorEntry, field: &'static str, msg: &str) -> ActionsError {
    ActionsError::Field {
        entry: i,
        key: entry.key.clone(),
        field,
        message: msg.to_owned(),
    }
}

/// 字符串的通用约束：长度上限，且不含 NUL（组件会把这些名称作为 C 字符串交给 IL2CPP 导出）。
fn check_str(
    i: usize,
    entry: &ExecutorEntry,
    field: &'static str,
    value: &str,
    required: bool,
) -> Result<(), ActionsError> {
    match str_problem(value, required) {
        Some(m) => Err(field_err(i, entry, field, m)),
        None => Ok(()),
    }
}

fn check_class(
    i: usize,
    entry: &ExecutorEntry,
    class: &ClassRef,
    fields: [&'static str; 3],
) -> Result<(), ActionsError> {
    check_str(i, entry, fields[0], &class.image, true)?;
    check_str(i, entry, fields[1], &class.namespace, false)?;
    check_str(i, entry, fields[2], &class.name, true)
}

fn validate_entry(i: usize, entry: &ExecutorEntry, key: ActionKey) -> Result<(), ActionsError> {
    check_class(
        i,
        entry,
        &entry.class,
        ["class.image", "class.namespace", "class.name"],
    )?;
    if entry.method.token == 0 {
        return Err(field_err(i, entry, "method.token", "不能为 0"));
    }
    for p in &entry.method.params {
        check_str(i, entry, "method.params", p, true)?;
    }
    check_str(i, entry, "method.returns", &entry.method.returns, true)?;
    if entry.rva == 0 {
        return Err(field_err(i, entry, "rva", "不能为 0"));
    }
    let digest = &entry.code_sha256_16;
    if digest.len() != 32
        || !digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(field_err(
            i,
            entry,
            "code_sha256_16",
            "必须是 32 个小写十六进制字符",
        ));
    }
    if let Some(r) = &entry.receiver {
        check_class(
            i,
            entry,
            &r.class,
            [
                "receiver.class.image",
                "receiver.class.namespace",
                "receiver.class.name",
            ],
        )?;
        check_str(i, entry, "receiver.static_field", &r.static_field, true)?;
    }

    let m = &entry.method;
    match key {
        ActionKey::SalvageAllByRarity => {
            if !m.is_static {
                return Err(field_err(
                    i,
                    entry,
                    "method.static",
                    "分解方法必须是静态方法",
                ));
            }
            if entry.receiver.is_some() {
                return Err(field_err(i, entry, "receiver", "静态方法不能有接收对象"));
            }
            // 参数必须恰好是一个品质枚举；枚举类型本身由组件在进程内按 metadata 核对。
            if m.params.len() != 1 {
                return Err(field_err(
                    i,
                    entry,
                    "method.params",
                    "分解方法必须恰好有 1 个品质枚举参数",
                ));
            }
            if m.returns != TYPE_INT32 {
                return Err(field_err(
                    i,
                    entry,
                    "method.returns",
                    "分解方法必须返回 System.Int32",
                ));
            }
            if entry.args.len() != SALVAGE_ARG_COUNT {
                return Err(field_err(i, entry, "args", "分解条目必须恰好有 4 个品质值"));
            }
            if entry.args.iter().any(|&a| a > SALVAGE_ARG_MAX) {
                return Err(field_err(i, entry, "args", "品质值不得大于 3"));
            }
            let distinct: HashSet<u32> = entry.args.iter().copied().collect();
            if distinct.len() != entry.args.len() {
                return Err(field_err(i, entry, "args", "品质值不得重复"));
            }
        }
        ActionKey::MerchantSellAll | ActionKey::StorageDepositAll => {
            if m.is_static {
                return Err(field_err(i, entry, "method.static", "必须是实例方法"));
            }
            if !m.params.is_empty() {
                return Err(field_err(i, entry, "method.params", "必须没有参数"));
            }
            if key == ActionKey::MerchantSellAll && m.returns != TYPE_VOID {
                return Err(field_err(
                    i,
                    entry,
                    "method.returns",
                    "出售方法必须返回 System.Void",
                ));
            }
            if key == ActionKey::StorageDepositAll && m.returns != TYPE_INT32_PAIR {
                return Err(field_err(
                    i,
                    entry,
                    "method.returns",
                    "存入方法必须返回 System.ValueTuple<System.Int32,System.Int32>",
                ));
            }
            if entry.receiver.is_none() {
                return Err(field_err(i, entry, "receiver", "实例方法必须有接收对象"));
            }
            if !entry.args.is_empty() {
                return Err(field_err(i, entry, "args", "必须为空"));
            }
        }
    }
    Ok(())
}

/// 校验搬运条目数组：恰好三个、key 各一次、每个条目是返回 `System.Boolean` 的三参数实例方法。
pub fn validate_moves(entries: &[ExecutorEntry]) -> Result<(), ActionsError> {
    if entries.len() != MoveKey::ALL.len() {
        return Err(ActionsError::MoveCount(entries.len()));
    }
    let mut seen = HashSet::new();
    for (i, entry) in entries.iter().enumerate() {
        let Some(key) = entry.move_action() else {
            return Err(move_field_err(i, entry, "key", "不是已知的搬运逻辑名"));
        };
        if !seen.insert(key) {
            return Err(ActionsError::MoveDuplicateKey {
                entry: i,
                key: entry.key.clone(),
            });
        }
        validate_move_entry(i, entry, key)?;
    }
    for key in MoveKey::ALL {
        if !seen.contains(&key) {
            return Err(ActionsError::MoveMissingKey(key.as_str()));
        }
    }
    Ok(())
}

fn move_field_err(i: usize, entry: &ExecutorEntry, field: &'static str, msg: &str) -> ActionsError {
    ActionsError::MoveField {
        entry: i,
        key: entry.key.clone(),
        field,
        message: msg.to_owned(),
    }
}

fn validate_move_entry(i: usize, entry: &ExecutorEntry, key: MoveKey) -> Result<(), ActionsError> {
    for (field, value, required) in [
        ("class.image", entry.class.image.as_str(), true),
        ("class.namespace", entry.class.namespace.as_str(), false),
        ("class.name", entry.class.name.as_str(), true),
    ] {
        if let Some(m) = str_problem(value, required) {
            return Err(move_field_err(i, entry, field, m));
        }
    }
    if entry.method.token == 0 {
        return Err(move_field_err(i, entry, "method.token", "不能为 0"));
    }
    if entry.method.is_static {
        return Err(move_field_err(
            i,
            entry,
            "method.static",
            "搬运方法必须是实例方法",
        ));
    }
    if entry.method.params.len() != MOVE_ARG_COUNT {
        return Err(move_field_err(
            i,
            entry,
            "method.params",
            "搬运方法必须恰好有 3 个参数",
        ));
    }
    if entry.method.params.iter().any(|p| p != TYPE_INT32) {
        return Err(move_field_err(
            i,
            entry,
            "method.params",
            "搬运方法的三个参数都必须是 System.Int32",
        ));
    }
    // 背包 ↔ 仓库的搬运返回是否成功（布尔），仓库内搬运无返回值。
    let expected = if key == MoveKey::StorageToStorage {
        TYPE_VOID
    } else {
        TYPE_BOOLEAN
    };
    if entry.method.returns != expected {
        return Err(move_field_err(
            i,
            entry,
            "method.returns",
            if key == MoveKey::StorageToStorage {
                "仓库内搬运方法必须返回 System.Void"
            } else {
                "搬运方法必须返回 System.Boolean"
            },
        ));
    }
    if entry.rva == 0 {
        return Err(move_field_err(i, entry, "rva", "不能为 0"));
    }
    let digest = &entry.code_sha256_16;
    if digest.len() != 32
        || !digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(move_field_err(
            i,
            entry,
            "code_sha256_16",
            "必须是 32 个小写十六进制字符",
        ));
    }
    let Some(r) = &entry.receiver else {
        return Err(move_field_err(
            i,
            entry,
            "receiver",
            "实例方法必须有接收对象",
        ));
    };
    for (field, value, required) in [
        ("receiver.class.image", r.class.image.as_str(), true),
        (
            "receiver.class.namespace",
            r.class.namespace.as_str(),
            false,
        ),
        ("receiver.class.name", r.class.name.as_str(), true),
        ("receiver.static_field", r.static_field.as_str(), true),
    ] {
        if let Some(m) = str_problem(value, required) {
            return Err(move_field_err(i, entry, field, m));
        }
    }
    if !entry.args.is_empty() {
        return Err(move_field_err(i, entry, "args", "必须为空"));
    }
    Ok(())
}

/// 校验适配包标识：与 `gap-spec.md` 第 3 节 `id` 相同的 `^[a-z0-9][a-z0-9.-]{0,79}$`。
pub fn validate_adapter_id(id: &str) -> Result<(), ProtoError> {
    let bytes = id.as_bytes();
    let ok = match bytes.split_first() {
        Some((first, rest)) => {
            matches!(first, b'a'..=b'z' | b'0'..=b'9')
                && rest.len() <= 79
                && rest
                    .iter()
                    .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-'))
        }
        None => false,
    };
    if ok {
        Ok(())
    } else {
        Err(ProtoError::InvalidAdapterId(id.chars().take(96).collect()))
    }
}

/// `Arm` 命令的载荷：组件启用时核对用的适配包标识、`GameAssembly.dll` 指纹与三个条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArmPayload {
    /// 适配包标识（manifest 的 `id`）。
    pub adapter_id: String,
    /// `GameAssembly.dll` 的字节数。
    pub assembly_size: u64,
    /// `GameAssembly.dll` 的修改时间（Unix 秒）。
    pub assembly_mtime_unix: i64,
    /// `actions.json` 的三个执行器条目。
    pub entries: Vec<ExecutorEntry>,
    /// `actions.json` 的可选搬运条目（`docs/m11b-spec.md` 第 4 节）；缺失时搬运命令不可用。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moves: Option<Vec<ExecutorEntry>>,
    /// `actions.json` 的 `reads`；缺失时组件拒绝启用（无法自己确认存档系统不忙）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reads: Option<Reads>,
}

impl ArmPayload {
    /// 由已解析的 `actions.json` 构造；先完整校验，不合格的文件不能用于启用。
    pub fn from_actions(
        adapter_id: &str,
        assembly_size: u64,
        assembly_mtime_unix: i64,
        actions: &ActionsFile,
    ) -> Result<Self, ProtoError> {
        actions.validate()?;
        let payload = Self {
            adapter_id: adapter_id.to_owned(),
            assembly_size,
            assembly_mtime_unix,
            entries: actions.executor.clone(),
            moves: actions.moves.clone(),
            reads: actions.reads.clone(),
        };
        payload.validate()?;
        Ok(payload)
    }

    /// 校验标识、大小、条目与读取规则。
    pub fn validate(&self) -> Result<(), ProtoError> {
        validate_adapter_id(&self.adapter_id)?;
        if self.assembly_size == 0 {
            return Err(ProtoError::InvalidAssemblySize);
        }
        validate_entries(&self.entries)?;
        if let Some(moves) = &self.moves {
            validate_moves(moves)?;
        }
        if let Some(reads) = &self.reads {
            reads.validate()?;
        }
        Ok(())
    }

    /// 编码为紧凑 JSON；超过载荷区容量返回 `PayloadTooLarge`。
    pub fn encode(&self) -> Result<Vec<u8>, ProtoError> {
        self.validate()?;
        let json = serde_json::to_vec(self).map_err(|e| ProtoError::PayloadJson(e.to_string()))?;
        if json.len() > PAYLOAD_MAX_JSON {
            return Err(ProtoError::PayloadTooLarge {
                len: json.len(),
                max: PAYLOAD_MAX_JSON,
            });
        }
        Ok(json)
    }

    /// 从 JSON 解码并校验。
    pub fn decode(bytes: &[u8]) -> Result<Self, ProtoError> {
        if bytes.len() > PAYLOAD_MAX_JSON {
            return Err(ProtoError::PayloadTooLarge {
                len: bytes.len(),
                max: PAYLOAD_MAX_JSON,
            });
        }
        let payload: Self =
            serde_json::from_slice(bytes).map_err(|e| ProtoError::PayloadJson(e.to_string()))?;
        payload.validate()?;
        Ok(payload)
    }
}
