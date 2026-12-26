//! M13 深度托管原生动作白名单（`ManagedActions`）的结构识别（`docs/m13-spec.md` 第 2、5 节）。
//!
//! 全部类、方法、字段偏移、单例字段与枚举常量都由模型结构规则与机器码特征识别，源码里不写死
//! 混淆名、metadata token、RVA/VA 或字段偏移数值。规则层只依赖 [`ManagedView`]，测试可用虚构视图
//! 覆盖候选为 0 或大于 1 的路径；生产视图读取磁盘上的 `GameAssembly.dll` 与 metadata，不打开游戏进程。
//!
//! `MethodSig.params`/`returns` 与 `ManagedFieldRead.value_type` 统一用运行时 IL2CPP 类型名写法
//! （`model.runtime_type_name_by_index`，与组件进程内 `il2cpp_type_get_name` 逐字一致）。

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use deskrawl_exec_proto::{
    CODE_DIGEST_LEN, ClassRef, ExecutorEntry, MAX_FIELD_OFFSET, MethodSig, Reads, ReceiverRef,
    code_digest_hex,
};
use deskrawl_exec_proto::{
    FieldKey, ManagedActions, ManagedConstants, ManagedFieldRead, ManagedKey, ManagedMethodMode,
    ManagedSingleton, SingletonKey,
};
use iced_x86::{Decoder, DecoderOptions, Instruction, MemorySize, Mnemonic, OpKind, Register};

use crate::code::method_addresses;
use crate::error::GameError;
use crate::executor_entries::{IMAGES, SCANNED_IMAGE, decode_usage, discover_save_busy_read};
use crate::identify::identify;
use crate::metadata::element;
use crate::model::{EnumConstant, GameModel};
use crate::pe::PeImage;

const TYPE_BOOLEAN: &str = "System.Boolean";
const TYPE_INT32: &str = "System.Int32";
const TYPE_STRING: &str = "System.String";
const TYPE_VOID: &str = "System.Void";
const WORLD_DIFFICULTY: &str = "WorldDifficulty";
const NULLABLE_WD: &str = "System.Nullable<WorldDifficulty>";
const PREDICATE_LOOT: &str = "System.Predicate<LootDrop>";
const IRO_LIST_LOOT: &str = "System.Collections.Generic.IReadOnlyList<LootDrop>";
const LIST_LOOT: &str = "System.Collections.Generic.List<LootDrop>";
const ARRAY_SLOTS: &str = "InventorySlot[]";

const CODE_WINDOW: u64 = 0x2000;
const MAX_INSTRUCTIONS: usize = 8000;
const USAGE_TYPE_INFO: u64 = 1;
const USAGE_IL2CPP_TYPE: u64 = 2;
const USAGE_METHOD_DEF: u64 = 3;
const USAGE_STRING_LITERAL: u64 = 5;
/// 简单 getter 过滤时的指令数上限（不含 prologue/类型初始化噪音的判定用内存与调用特征）。
const MAX_SIMPLE_GETTER_INSNS: usize = 12;

fn unique_one<T>(rule: &'static str, mut items: Vec<T>) -> Result<T, ManagedEntriesError> {
    match items.len() {
        1 => items.pop().ok_or(ManagedEntriesError::NotFound { rule }),
        0 => Err(ManagedEntriesError::NotFound { rule }),
        count => Err(ManagedEntriesError::NotUnique { rule, count }),
    }
}

/// 识别失败原因；消息只含中文规则名、逻辑键名与计数，不含地址、token 或混淆标识。
#[derive(Debug, thiserror::Error)]
pub enum ManagedEntriesError {
    /// 规则没有候选。
    #[error("{}：没有符合规则的候选（应恰好 1 个）", rule)]
    NotFound {
        /// 中文规则名。
        rule: &'static str,
    },
    /// 规则候选多于 1 个。
    #[error("{}：有 {count} 个符合规则的候选（应恰好 1 个）", rule)]
    NotUnique {
        /// 中文规则名。
        rule: &'static str,
        /// 候选数。
        count: usize,
    },
    /// 声明类不满足进程内按镜像/命名空间/名称解析的条件。
    #[error(
        "{}：声明类无法按程序集镜像、命名空间与类型名解析（或缺少有效偏移）",
        rule
    )]
    Class {
        /// 中文规则名。
        rule: &'static str,
    },
    /// 入口代码读取或摘要失败。
    #[error("{}：无法读取方法入口代码摘要窗口", rule)]
    Code {
        /// 中文规则名。
        rule: &'static str,
    },
    /// 入口摘要窗口内有基址重定位。
    #[error("{}：入口代码摘要窗口内有基址重定位", rule)]
    Relocated {
        /// 中文规则名。
        rule: &'static str,
    },
    /// 字段或偏移定位失败。
    #[error("{}：字段偏移定位失败（{}）", rule, reason)]
    Field {
        /// 中文规则名或逻辑字段键。
        rule: &'static str,
        /// 固定中文原因（不含模型字段名/地址/偏移数值）。
        reason: &'static str,
    },
    /// 枚举或常量定位失败。
    #[error("{}：枚举常量定位失败", rule)]
    Constant {
        /// 中文规则名。
        rule: &'static str,
    },
    /// 解析游戏文件失败。
    #[error("解析游戏文件失败：{0}")]
    Game(#[from] GameError),
    /// 识别结果不符合 `ManagedActions` 离线校验。
    #[error("托管白名单不符合 actions.json 离线校验：{0}")]
    Actions(#[from] deskrawl_exec_proto::ActionsError),
}

/// 入口代码窗口（RVA、摘要字节、是否含重定位）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EntryWindow {
    pub(crate) rva: u32,
    pub(crate) window: Vec<u8>,
    pub(crate) relocated: bool,
}

/// 一条指令的紧凑摘要，供规则层做数值/寄存器级结构判断（不做汇编字符串解析）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InsnSummary {
    pub(crate) mnemonic: Mnemonic,
    pub(crate) op0_kind: OpKind,
    pub(crate) op1_kind: OpKind,
    /// 非 RIP 相对内存操作数的基址寄存器（RIP 相对或无内存时为 `None`）。
    pub(crate) mem_base: Register,
    pub(crate) mem_has_index: bool,
    pub(crate) mem_disp: i64,
    pub(crate) mem_bytes: u8,
    pub(crate) op0_reg: Register,
    pub(crate) op1_reg: Register,
    pub(crate) op1_imm: Option<i64>,
    pub(crate) target: u64,
    /// 该指令 IP 相对内存引用若是 `MethodDef` 方法引用槽，解析出的目标代码 VA。
    pub(crate) mref_target: Option<u64>,
}

impl InsnSummary {
    fn non_stack_base(&self) -> Option<Register> {
        if self.mem_base == Register::None
            || self.mem_base == Register::RSP
            || self.mem_base == Register::RBP
            || self.mem_has_index
        {
            None
        } else {
            Some(self.mem_base)
        }
    }

    /// `cmp byte ptr [reg + disp], 0`（排除 RIP 相对与栈寻址）的位移。
    pub(crate) fn byte_cmp0(&self) -> Option<(Register, i64)> {
        if self.mnemonic == Mnemonic::Cmp
            && self.op0_kind == OpKind::Memory
            && self.mem_bytes == 1
            && self.op1_imm == Some(0)
        {
            self.non_stack_base().map(|b| (b, self.mem_disp))
        } else {
            None
        }
    }

    /// `cmp dword ptr [reg + disp], 0` 的位移。
    fn dword_cmp0(&self) -> Option<i64> {
        if self.mnemonic == Mnemonic::Cmp
            && self.op0_kind == OpKind::Memory
            && self.mem_bytes == 4
            && self.op1_imm == Some(0)
        {
            self.non_stack_base().map(|_| self.mem_disp)
        } else {
            None
        }
    }

    fn is_store_to_mem(&self) -> bool {
        self.mnemonic == Mnemonic::Mov
            && self.op0_kind == OpKind::Memory
            && self.non_stack_base().is_some()
    }

    fn is_load_from_mem(&self) -> bool {
        self.mnemonic == Mnemonic::Mov
            && self.op1_kind == OpKind::Memory
            && self.op0_kind == OpKind::Register
            && self.non_stack_base().is_some()
    }
}

/// 方法机器码窗口的结构特征。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MethodAnalysis {
    pub(crate) va: u64,
    pub(crate) instructions: Vec<InsnSummary>,
    /// 直接 `call` 目标。
    pub(crate) calls: BTreeSet<u64>,
    /// 直接 `jmp`（尾跳）目标。
    pub(crate) tail_jmps: BTreeSet<u64>,
    /// 所有直接 `call`/`jmp` 目标并集。
    pub(crate) targets: BTreeSet<u64>,
    pub(crate) indirect_call: bool,
    pub(crate) indirect_jmp: bool,
    /// 经类型信息引用槽引用的类型全名（显示写法）。
    pub(crate) types: BTreeSet<String>,
    /// 经 `MethodDef` 方法引用槽引用并已解析到代码 VA 的方法地址。
    pub(crate) method_refs: BTreeSet<u64>,
    /// 引用的字符串字面量索引。
    pub(crate) literals: BTreeSet<u32>,
}

impl MethodAnalysis {
    pub(crate) fn has_direct_call_to_known(&self, view: &dyn ManagedView) -> bool {
        self.calls.iter().any(|t| !view.methods_at(*t).is_empty())
    }
}

/// 一个有代码的托管方法描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MethodDesc {
    pub(crate) va: u64,
    pub(crate) name: String,
    pub(crate) token: u32,
    pub(crate) type_index: u32,
    pub(crate) type_name: String,
    pub(crate) class: ClassRef,
    pub(crate) is_static: bool,
    pub(crate) params: Vec<String>,
    pub(crate) returns: String,
    pub(crate) runtime_params: Vec<String>,
    pub(crate) runtime_returns: String,
    pub(crate) param_is_ref: Vec<bool>,
}

impl MethodDesc {
    fn sig_matches(&self, params: &[&str], returns: &str, is_static: bool) -> bool {
        self.is_static == is_static
            && self.returns == returns
            && self.params.len() == params.len()
            && self.params.iter().zip(params.iter()).all(|(a, b)| a == b)
    }

    fn simple_sig(&self, params: &[&str], returns: &str, is_static: bool) -> bool {
        self.sig_matches(params, returns, is_static)
    }
}

/// 字段描述（偏移只来自模型偏移表）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FieldDesc {
    pub(crate) name: String,
    pub(crate) type_name: String,
    pub(crate) value_type: String,
    pub(crate) type_index: u32,
    pub(crate) enum_type_index: Option<u32>,
    pub(crate) is_static: bool,
    pub(crate) is_const: bool,
    pub(crate) offset: Option<u32>,
}

/// 类型描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClassDesc {
    pub(crate) type_index: u32,
    pub(crate) class: ClassRef,
    pub(crate) full_name: String,
    pub(crate) is_enum: bool,
    pub(crate) is_value_type: bool,
    pub(crate) is_interface: bool,
    pub(crate) is_generic: bool,
    pub(crate) nested: bool,
}

/// 规则层需要的游戏模型视图。
pub(crate) trait ManagedView {
    fn methods(&self) -> &[MethodDesc];
    fn methods_at(&self, va: u64) -> Vec<&MethodDesc> {
        self.methods().iter().filter(|m| m.va == va).collect()
    }
    fn analysis(&self, va: u64) -> Option<Rc<MethodAnalysis>>;
    fn types(&self) -> &[ClassDesc];
    fn fields(&self, type_index: u32) -> Vec<FieldDesc>;
    fn enum_constants(&self, type_index: u32) -> Vec<EnumConstant>;
    fn entry_window(&self, va: u64) -> Result<EntryWindow, ManagedEntriesError>;
}

// ---- 指令流统计辅助（纯函数，供字段偏移与规则提取共用） ----

fn norm64(r: Register) -> Register {
    use Register as R;
    match r {
        R::AL | R::AX | R::EAX | R::RAX => R::RAX,
        R::BL | R::BX | R::EBX | R::RBX => R::RBX,
        R::CL | R::CX | R::ECX | R::RCX => R::RCX,
        R::DL | R::DX | R::EDX | R::RDX => R::RDX,
        R::SIL | R::SI | R::ESI | R::RSI => R::RSI,
        R::DIL | R::DI | R::EDI | R::RDI => R::RDI,
        R::BPL | R::BP | R::EBP | R::RBP => R::RBP,
        R::SPL | R::SP | R::ESP | R::RSP => R::RSP,
        R::R8L | R::R8W | R::R8D | R::R8 => R::R8,
        R::R9L | R::R9W | R::R9D | R::R9 => R::R9,
        R::R10L | R::R10W | R::R10D | R::R10 => R::R10,
        R::R11L | R::R11W | R::R11D | R::R11 => R::R11,
        R::R12L | R::R12W | R::R12D | R::R12 => R::R12,
        R::R13L | R::R13W | R::R13D | R::R13 => R::R13,
        R::R14L | R::R14W | R::R14D | R::R14 => R::R14,
        R::R15L | R::R15W | R::R15D | R::R15 => R::R15,
        other => other,
    }
}

fn mem_size_bytes(ms: MemorySize) -> u8 {
    match ms {
        MemorySize::UInt8 | MemorySize::Int8 => 1,
        MemorySize::UInt16 | MemorySize::Int16 => 2,
        MemorySize::UInt32 | MemorySize::Int32 => 4,
        MemorySize::UInt64 | MemorySize::Int64 => 8,
        _ => 0,
    }
}

/// 模拟常量寄存器：识别 `xor r,r`、`mov r, imm` 传播，产出 `(byte_stores, wide_stores)` 两张位移→常量值集合表。
fn store_constants(
    ins: &[InsnSummary],
) -> (BTreeMap<i64, BTreeSet<i64>>, BTreeMap<i64, BTreeSet<i64>>) {
    let mut regs: HashMap<Register, i64> = HashMap::new();
    let mut byte_stores: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
    let mut wide_stores: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
    for i in ins {
        if i.mnemonic == Mnemonic::Mov && i.op0_kind == OpKind::Register {
            let dst = norm64(i.op0_reg);
            if let Some(v) = i.op1_imm {
                regs.insert(dst, v);
            } else if i.op1_kind == OpKind::Register {
                if let Some(v) = regs.get(&norm64(i.op1_reg)).copied() {
                    regs.insert(dst, v);
                } else {
                    regs.remove(&dst);
                }
            } else {
                regs.remove(&dst);
            }
            continue;
        }
        if i.mnemonic == Mnemonic::Xor
            && i.op0_kind == OpKind::Register
            && i.op1_kind == OpKind::Register
            && norm64(i.op0_reg) == norm64(i.op1_reg)
        {
            regs.insert(norm64(i.op0_reg), 0);
            continue;
        }
        if i.is_store_to_mem() {
            let val = i.op1_imm.or_else(|| regs.get(&norm64(i.op1_reg)).copied());
            if let Some(v) = val {
                if i.mem_bytes == 1 {
                    byte_stores.entry(i.mem_disp).or_default().insert(v);
                } else if i.mem_bytes == 4 || i.mem_bytes == 8 {
                    wide_stores.entry(i.mem_disp).or_default().insert(v);
                }
            }
            continue;
        }
        // 其他会写第一个寄存器操作数的指令清除其已知常量。
        if i.op0_kind == OpKind::Register && !matches!(i.mnemonic, Mnemonic::Cmp | Mnemonic::Test) {
            regs.remove(&norm64(i.op0_reg));
        }
    }
    (byte_stores, wide_stores)
}

/// `this` 可能保存到的寄存器集合（入口 `rcx` 以及 `mov reg, rcx` 链）。
fn this_registers(a: &MethodAnalysis) -> BTreeSet<Register> {
    let mut set = BTreeSet::from([Register::RCX]);
    for i in &a.instructions {
        if i.mnemonic == Mnemonic::Mov
            && i.op0_kind == OpKind::Register
            && i.op1_kind == OpKind::Register
            && set.contains(&norm64(i.op1_reg))
        {
            set.insert(norm64(i.op0_reg));
        }
    }
    set
}

// ---- 类与字段基础查询 ----

fn find_class(
    view: &dyn ManagedView,
    rule: &'static str,
    simple_name: &str,
) -> Result<u32, ManagedEntriesError> {
    let found: Vec<&ClassDesc> = view
        .types()
        .iter()
        .filter(|c| c.class.name == simple_name && !c.nested && !c.is_generic)
        .collect();
    let c = unique_one(rule, found)?;
    Ok(c.type_index)
}

fn methods_of_class(view: &dyn ManagedView, type_index: u32) -> Vec<&MethodDesc> {
    view.methods()
        .iter()
        .filter(|m| m.type_index == type_index)
        .collect()
}

fn find_method_in<'v>(
    view: &'v dyn ManagedView,
    rule: &'static str,
    cls_idx: u32,
    params: &[&str],
    returns: &str,
    is_static: bool,
) -> Result<&'v MethodDesc, ManagedEntriesError> {
    let found: Vec<&MethodDesc> = methods_of_class(view, cls_idx)
        .into_iter()
        .filter(|m| m.simple_sig(params, returns, is_static))
        .collect();
    unique_one(rule, found)
}

fn field_offset(u: &FieldDesc, rule: &'static str) -> Result<u32, ManagedEntriesError> {
    u.offset
        .filter(|o| (*o as u64) < u64::from(MAX_FIELD_OFFSET))
        .ok_or(ManagedEntriesError::Field {
            rule,
            reason: "字段缺少合理非负偏移",
        })
}

fn fields_in_class(view: &dyn ManagedView, cls_idx: u32, is_static: bool) -> Vec<FieldDesc> {
    view.fields(cls_idx)
        .into_iter()
        .filter(|f| f.is_static == is_static && !f.is_const)
        .collect()
}

fn unique_field_named(
    view: &dyn ManagedView,
    rule: &'static str,
    cls_idx: u32,
    field_name: &str,
    type_name: Option<&str>,
) -> Result<FieldDesc, ManagedEntriesError> {
    let found: Vec<FieldDesc> = fields_in_class(view, cls_idx, false)
        .into_iter()
        .filter(|f| f.name == field_name && type_name.is_none_or(|t| f.type_name == t))
        .collect();
    unique_one(rule, found)
}

fn unique_field_typed(
    view: &dyn ManagedView,
    rule: &'static str,
    cls_idx: u32,
    type_name: &str,
) -> Result<FieldDesc, ManagedEntriesError> {
    let found: Vec<FieldDesc> = fields_in_class(view, cls_idx, false)
        .into_iter()
        .filter(|f| f.type_name == type_name)
        .collect();
    unique_one(rule, found)
}

fn instance_field_at_offset(
    view: &dyn ManagedView,
    rule: &'static str,
    cls_idx: u32,
    off: u32,
    type_name: Option<&str>,
) -> Result<FieldDesc, ManagedEntriesError> {
    let found: Vec<FieldDesc> = fields_in_class(view, cls_idx, false)
        .into_iter()
        .filter(|f| f.offset == Some(off) && type_name.is_none_or(|t| f.type_name == t))
        .collect();
    unique_one(rule, found)
}

fn class_ref_of(
    view: &dyn ManagedView,
    rule: &'static str,
    cls_idx: u32,
) -> Result<ClassRef, ManagedEntriesError> {
    let found: Vec<&ClassDesc> = view
        .types()
        .iter()
        .filter(|c| c.type_index == cls_idx)
        .collect();
    let c = unique_one(rule, found)?;
    if c.nested || c.class.image.is_empty() || c.class.name.is_empty() {
        return Err(ManagedEntriesError::Class { rule });
    }
    Ok(c.class.clone())
}

/// 单例：类上唯一的非 const 自类型静态字段（偏移非负）。
fn singleton_field(
    view: &dyn ManagedView,
    rule: &'static str,
    cls_idx: u32,
    class_full_name: &str,
) -> Result<FieldDesc, ManagedEntriesError> {
    let found: Vec<FieldDesc> = fields_in_class(view, cls_idx, true)
        .into_iter()
        .filter(|f| f.type_name == class_full_name && f.offset.is_some())
        .collect();
    unique_one(rule, found)
}

fn enum_const_value(
    view: &dyn ManagedView,
    rule: &'static str,
    enum_type_index: u32,
    const_name: &str,
) -> Result<i32, ManagedEntriesError> {
    let consts = view.enum_constants(enum_type_index);
    let found: Vec<i64> = consts
        .iter()
        .filter(|c| c.name == const_name)
        .map(|c| c.value)
        .collect();
    let v = unique_one(rule, found).map_err(|e| match e {
        ManagedEntriesError::NotFound { .. } => ManagedEntriesError::Constant { rule },
        ManagedEntriesError::NotUnique { count, .. } => {
            ManagedEntriesError::Constant { rule }.with_count_note(count)
        }
        other => other,
    })?;
    i32::try_from(v)
        .ok()
        .filter(|x| (0..1_000_000).contains(x))
        .ok_or(ManagedEntriesError::Constant { rule })
}

impl ManagedEntriesError {
    fn with_count_note(self, count: usize) -> Self {
        match self {
            Self::Constant { rule } if count != 1 => Self::NotUnique { rule, count },
            other => other,
        }
    }
}

fn enum_class_index(
    view: &dyn ManagedView,
    rule: &'static str,
    full_name: &str,
) -> Result<u32, ManagedEntriesError> {
    let found: Vec<&ClassDesc> = view
        .types()
        .iter()
        .filter(|c| c.is_enum && c.full_name == full_name)
        .collect();
    let c = unique_one(rule, found).map_err(|e| match e {
        ManagedEntriesError::NotFound { .. } => ManagedEntriesError::Constant { rule },
        other => other,
    })?;
    Ok(c.type_index)
}

// ---- 共享机器码结构定位器（生成器与宿主只读 game_state 共用，避免规则漂移） ----

fn calls_toast_target(a: &MethodAnalysis, toast_targets: &BTreeSet<u64>) -> bool {
    !a.targets.is_disjoint(toast_targets)
}

fn toast_helper_targets(view: &dyn ManagedView, gm_idx: u32) -> BTreeSet<u64> {
    let mut out = BTreeSet::new();
    for m in methods_of_class(view, gm_idx) {
        if m.simple_sig(&[], TYPE_VOID, true)
            && let Some(a) = view.analysis(m.va)
            && !a.literals.is_empty()
        {
            out.insert(m.va);
        }
    }
    out
}

fn byte_cmp0_offsets_in_fields(a: &MethodAnalysis, valid_offs: &BTreeSet<i64>) -> BTreeSet<i64> {
    a.instructions
        .iter()
        .filter_map(InsnSummary::byte_cmp0)
        .map(|(_, off)| off)
        .filter(|off| valid_offs.contains(off))
        .collect()
}

fn instance_bool_field_offsets(view: &dyn ManagedView, cls_idx: u32) -> BTreeSet<i64> {
    fields_in_class(view, cls_idx, false)
        .into_iter()
        .filter(|f| f.type_name == TYPE_BOOLEAN)
        .filter_map(|f| f.offset.map(i64::from))
        .collect()
}

fn instance_int_field_offsets(view: &dyn ManagedView, cls_idx: u32) -> BTreeSet<i64> {
    fields_in_class(view, cls_idx, false)
        .into_iter()
        .filter(|f| f.type_name == TYPE_INT32)
        .filter_map(|f| f.offset.map(i64::from))
        .collect()
}

/// `portal_casting` 布尔字段偏移：无参实例 `() -> Boolean` 极简 getter 返回的字节字段，且被三参传送发起方法写 1。
pub(crate) fn portal_casting_offset(view: &dyn ManagedView) -> Result<u32, ManagedEntriesError> {
    const RULE: &str = "传送读条标志字段";
    let tp = find_class(view, RULE, "TownPortalSystem")?;
    let start = find_method_in(
        view,
        RULE,
        tp,
        &["TownData", "MapData", "FishingMapData"],
        TYPE_BOOLEAN,
        false,
    )?;
    let start_a = view
        .analysis(start.va)
        .ok_or(ManagedEntriesError::NotFound { rule: RULE })?;
    let (start_b, _) = store_constants(&start_a.instructions);
    let one_offs: BTreeSet<i64> = start_b
        .into_iter()
        .filter(|(_, vals)| vals.contains(&1))
        .map(|(k, _)| k)
        .collect();

    let mut offsets = BTreeSet::new();
    for m in methods_of_class(view, tp)
        .into_iter()
        .filter(|m| m.simple_sig(&[], TYPE_BOOLEAN, false))
    {
        let Some(a) = view.analysis(m.va) else {
            continue;
        };
        // 极简 getter：无直接跳到/调用已知托管方法（忽略运行时初始化辅助），无间接分支。
        if a.indirect_call || a.indirect_jmp || a.has_direct_call_to_known(view) {
            continue;
        }
        for i in &a.instructions {
            if (i.mnemonic == Mnemonic::Movzx || i.mnemonic == Mnemonic::Mov)
                && i.op0_kind == OpKind::Register
                && i.op1_kind == OpKind::Memory
                && i.mem_bytes == 1
                && i.non_stack_base().is_some()
                && one_offs.contains(&i.mem_disp)
            {
                offsets.insert(i.mem_disp);
            }
        }
    }
    let _ = MAX_SIMPLE_GETTER_INSNS;
    let off = unique_one(RULE, offsets.into_iter().collect())?;
    u32::try_from(off).map_err(|_| ManagedEntriesError::Field {
        rule: RULE,
        reason: "偏移越界",
    })
}

/// 三参统一传送发起方法 `(TownData, MapData, FishingMapData) -> Boolean`。
pub(crate) fn find_portal_start(
    view: &dyn ManagedView,
) -> Result<&MethodDesc, ManagedEntriesError> {
    let tp = find_class(view, "三参传送发起方法", "TownPortalSystem")?;
    find_method_in(
        view,
        "三参传送发起方法",
        tp,
        &["TownData", "MapData", "FishingMapData"],
        TYPE_BOOLEAN,
        false,
    )
}

/// 难度静态持有类：返回 `(type_index, selected_static_off, max_static_off)`。
pub(crate) fn difficulty_static_layout(
    view: &dyn ManagedView,
) -> Result<(u32, u32, u32), ManagedEntriesError> {
    const RULE: &str = "静态难度持有类";
    let mut candidates = Vec::new();
    for c in view.types() {
        if c.class.image != SCANNED_IMAGE
            || c.nested
            || c.is_generic
            || c.is_enum
            || c.is_interface
            || c.is_value_type
        {
            continue;
        }
        let non_const_statics: Vec<FieldDesc> = view
            .fields(c.type_index)
            .into_iter()
            .filter(|f| f.is_static && !f.is_const)
            .collect();
        if non_const_statics.len() != 3 {
            continue;
        }
        if non_const_statics[0].type_name != WORLD_DIFFICULTY
            || non_const_statics[1].type_name != WORLD_DIFFICULTY
            || non_const_statics[2].type_name != NULLABLE_WD
        {
            continue;
        }
        let (Some(o0), Some(o1), Some(o2)) = (
            non_const_statics[0].offset,
            non_const_statics[1].offset,
            non_const_statics[2].offset,
        ) else {
            continue;
        };
        if !(o0 < o1 && o1 < o2) {
            continue;
        }
        candidates.push((c.type_index, o0, o1));
    }
    unique_one(RULE, candidates)
}

/// `gm_scene_busy` 字段偏移：调用“带字符串字面量的静态无参 Void 忙提示方法”且恰好读一个比较 `GameManager`
/// 布尔实例字段的静态 `() -> Boolean` 方法。
pub(crate) fn gm_scene_busy_offset(view: &dyn ManagedView) -> Result<u32, ManagedEntriesError> {
    const RULE: &str = "切图忙标志静态方法";
    let gm = find_class(view, RULE, "GameManager")?;
    let toast = toast_helper_targets(view, gm);
    let valid = instance_bool_field_offsets(view, gm);
    let mut hits = Vec::new();
    for m in methods_of_class(view, gm)
        .into_iter()
        .filter(|m| m.simple_sig(&[], TYPE_BOOLEAN, true))
    {
        let Some(a) = view.analysis(m.va) else {
            continue;
        };
        if !calls_toast_target(&a, &toast) {
            continue;
        }
        let offs = byte_cmp0_offsets_in_fields(&a, &valid);
        if offs.len() == 1
            && let Some(off) = offs.into_iter().next()
        {
            hits.push(off);
        }
    }
    let off = unique_one(RULE, hits)?;
    u32::try_from(off).map_err(|_| ManagedEntriesError::Field {
        rule: RULE,
        reason: "偏移越界",
    })
}

/// `cloud_requests_pending` 方法候选（云请求未决纯只读静态判定）。
pub(crate) fn find_cloud_requests_pending(
    view: &dyn ManagedView,
) -> Result<&MethodDesc, ManagedEntriesError> {
    const RULE: &str = "云请求未决纯检查方法";
    let gm = find_class(view, RULE, "GameManager")?;
    let toast = toast_helper_targets(view, gm);
    let mut found = Vec::new();
    for m in methods_of_class(view, gm)
        .into_iter()
        .filter(|m| m.simple_sig(&[], TYPE_BOOLEAN, true))
    {
        let Some(a) = view.analysis(m.va) else {
            continue;
        };
        if !a.types.contains("CloudClient") {
            continue;
        }
        if !a.instructions.iter().any(|i| i.mnemonic == Mnemonic::Setg) {
            continue;
        }
        if calls_toast_target(&a, &toast) {
            continue;
        }
        found.push(m);
    }
    unique_one(RULE, found)
}

/// `cloud_pending` 宿主只读计数偏移：`cloud_requests_pending` 内 `cmp dword [reg+disp], 0` 后接 `setg`
/// 且 `disp` 对应 `CloudClient` 的 `Int32` 实例字段。
pub(crate) fn cloud_pending_count_offset(
    view: &dyn ManagedView,
) -> Result<u32, ManagedEntriesError> {
    const RULE: &str = "云请求待处理计数字段";
    let cc = find_class(view, RULE, "CloudClient")?;
    let valid = instance_int_field_offsets(view, cc);
    let m = find_cloud_requests_pending(view)?;
    let a = view
        .analysis(m.va)
        .ok_or(ManagedEntriesError::NotFound { rule: RULE })?;
    let mut hits = BTreeSet::new();
    for (idx, i) in a.instructions.iter().enumerate() {
        let Some(off) = i.dword_cmp0() else { continue };
        if !valid.contains(&off) {
            continue;
        }
        let tail_end = (idx + 6).min(a.instructions.len());
        if a.instructions[idx + 1..tail_end]
            .iter()
            .any(|next| next.mnemonic == Mnemonic::Setg)
        {
            hits.insert(off);
        }
    }
    let off = unique_one(RULE, hits.into_iter().collect())?;
    u32::try_from(off).map_err(|_| ManagedEntriesError::Field {
        rule: RULE,
        reason: "偏移越界",
    })
}

/// `cloud_session_ready` 方法候选（`MainMenuUI` 静态 `() -> Boolean` 对 `CloudClient` 三个布尔字段做逻辑或）。
pub(crate) fn find_cloud_session_ready(
    view: &dyn ManagedView,
) -> Result<&MethodDesc, ManagedEntriesError> {
    const RULE: &str = "在线会话就绪纯检查方法";
    let mm = find_class(view, RULE, "MainMenuUI")?;
    let cc = find_class(view, RULE, "CloudClient")?;
    let valid = instance_bool_field_offsets(view, cc);
    let mut found = Vec::new();
    for m in methods_of_class(view, mm)
        .into_iter()
        .filter(|m| m.simple_sig(&[], TYPE_BOOLEAN, true))
    {
        let Some(a) = view.analysis(m.va) else {
            continue;
        };
        if !a.types.contains("CloudClient") {
            continue;
        }
        let mut offs = BTreeSet::new();
        for i in &a.instructions {
            let byte_read =
                (i.mnemonic == Mnemonic::Cmp && i.op0_kind == OpKind::Memory && i.mem_bytes == 1)
                    || (i.mnemonic == Mnemonic::Movzx
                        && i.op1_kind == OpKind::Memory
                        && i.mem_bytes == 1);
            if byte_read && i.non_stack_base().is_some() && valid.contains(&i.mem_disp) {
                offs.insert(i.mem_disp);
            }
        }
        if offs.len() == 3 {
            found.push(m);
        }
    }
    unique_one(RULE, found)
}

/// `cloud_session_ready` 对应的 3 个 `CloudClient` 布尔实例字段偏移（升序）。
pub(crate) fn cloud_session_flag_offsets(
    view: &dyn ManagedView,
) -> Result<Vec<u32>, ManagedEntriesError> {
    const RULE: &str = "在线会话就绪三布尔字段";
    let cc = find_class(view, RULE, "CloudClient")?;
    let valid = instance_bool_field_offsets(view, cc);
    let m = find_cloud_session_ready(view)?;
    let a = view
        .analysis(m.va)
        .ok_or(ManagedEntriesError::NotFound { rule: RULE })?;
    let mut offs = BTreeSet::new();
    for i in &a.instructions {
        let byte_read = (i.mnemonic == Mnemonic::Cmp
            && i.op0_kind == OpKind::Memory
            && i.mem_bytes == 1)
            || (i.mnemonic == Mnemonic::Movzx && i.op1_kind == OpKind::Memory && i.mem_bytes == 1);
        if byte_read && i.non_stack_base().is_some() && valid.contains(&i.mem_disp) {
            offs.insert(i.mem_disp);
        }
    }
    if offs.len() != 3 {
        return Err(ManagedEntriesError::Field {
            rule: RULE,
            reason: "会话布尔字段数不为 3",
        });
    }
    offs.into_iter()
        .map(|o| {
            u32::try_from(o).map_err(|_| ManagedEntriesError::Field {
                rule: RULE,
                reason: "偏移越界",
            })
        })
        .collect()
}

/// `carriage_cargo_list` 偏移：`HorseCarriage` 唯一 `() -> IReadOnlyList<LootDrop>` 方法直接返回的 `List<LootDrop>` 字段。
pub(crate) fn carriage_cargo_offset(view: &dyn ManagedView) -> Result<u32, ManagedEntriesError> {
    const RULE: &str = "马车真实载货列表字段";
    let hc = find_class(view, RULE, "HorseCarriage")?;
    let getters: Vec<&MethodDesc> = methods_of_class(view, hc)
        .into_iter()
        .filter(|m| !m.is_static && m.returns == IRO_LIST_LOOT && m.params.is_empty())
        .collect();
    let getter = unique_one(RULE, getters)?;
    let a = view
        .analysis(getter.va)
        .ok_or(ManagedEntriesError::NotFound { rule: RULE })?;
    let this_regs = this_registers(&a);
    let mut offsets = Vec::new();
    for i in &a.instructions {
        if i.is_load_from_mem()
            && i.mem_bytes == 8
            && i.non_stack_base().is_some_and(|b| this_regs.contains(&b))
        {
            offsets.push(i.mem_disp);
        }
    }
    // 核对每个候选偏移都是 List<LootDrop> 字段，且唯一。
    let mut valid_offs = Vec::new();
    for off in offsets {
        let Ok(o32) = u32::try_from(off) else {
            continue;
        };
        if off <= 0 {
            continue;
        }
        let is_list = fields_in_class(view, hc, false)
            .into_iter()
            .any(|f| f.offset == Some(o32) && f.type_name == LIST_LOOT);
        if is_list {
            valid_offs.push(o32);
        }
    }
    unique_one(RULE, valid_offs)
}

/// `wm_mythic_target_tier` 字段偏移：`enter_mythic_map` 内获取 `WaveManager` 引用之后、调用底层 `(MapData) -> Void` 之前
/// 写入的 `WaveManager` `Int32` 实例字段偏移。
pub(crate) fn wm_mythic_target_tier_offset(
    view: &dyn ManagedView,
) -> Result<u32, ManagedEntriesError> {
    const RULE: &str = "神话目标层数字段偏移";
    let gm = find_class(view, RULE, "GameManager")?;
    let wm = find_class(view, RULE, "WaveManager")?;
    let mtu = find_method_in(
        view,
        RULE,
        find_class(view, RULE, "SaveSystem")?,
        &["MapData", TYPE_INT32],
        TYPE_BOOLEAN,
        true,
    )?;
    let enter = find_enter_mythic(view, gm, mtu)?;
    let a = view
        .analysis(enter.va)
        .ok_or(ManagedEntriesError::NotFound { rule: RULE })?;
    let wm_field_off = unique_field_typed(view, RULE, gm, "WaveManager")?
        .offset
        .ok_or(ManagedEntriesError::Field {
            rule: RULE,
            reason: "WaveManager 引用字段缺偏移",
        })?;
    let wm_int_offs = instance_int_field_offsets(view, wm);
    // 底层 GameManager 实例 (MapData) -> Void 方法调用 VA。
    let low_calls: BTreeSet<u64> = view
        .methods()
        .iter()
        .filter(|m| m.type_index == gm && m.simple_sig(&["MapData"], TYPE_VOID, false))
        .map(|m| m.va)
        .collect();

    let mut saw_load = false;
    let mut stores = Vec::new();
    for i in &a.instructions {
        if !saw_load
            && i.is_load_from_mem()
            && i.mem_bytes == 8
            && i.mem_disp == i64::from(wm_field_off)
        {
            saw_load = true;
            continue;
        }
        if !saw_load {
            continue;
        }
        if i.mnemonic == Mnemonic::Call
            && i.op0_kind == OpKind::NearBranch64
            && low_calls.contains(&i.target)
        {
            break;
        }
        if i.is_store_to_mem() && i.mem_bytes == 4 {
            let o64 = i.mem_disp;
            if o64 > 0 && wm_int_offs.contains(&o64) {
                stores.push(o64 as u32);
            }
        }
    }
    let uniq: BTreeSet<u32> = stores.into_iter().collect();
    unique_one(RULE, uniq.into_iter().collect())
}

fn find_enter_mythic<'a>(
    view: &'a dyn ManagedView,
    gm_idx: u32,
    mtu: &MethodDesc,
) -> Result<&'a MethodDesc, ManagedEntriesError> {
    const RULE: &str = "神话图入图方法";
    let mtu_va = mtu.va;
    let found: Vec<&MethodDesc> = methods_of_class(view, gm_idx)
        .into_iter()
        .filter(|m| {
            m.simple_sig(&["MapData", TYPE_INT32], TYPE_VOID, false)
                && view
                    .analysis(m.va)
                    .is_some_and(|a| a.targets.contains(&mtu_va))
        })
        .collect();
    unique_one(RULE, found)
}

// ---- 31 个托管方法定位规则 ----

const TYPE_OBJ_STR: &str = "UnityEngine.Object";

fn mref<'a>(list: &[(ManagedKey, &'a MethodDesc)], key: ManagedKey) -> Option<&'a MethodDesc> {
    list.iter().find(|(k, _)| *k == key).map(|(_, m)| *m)
}

fn resolve_all_methods(
    view: &dyn ManagedView,
) -> Result<Vec<(ManagedKey, &MethodDesc)>, ManagedEntriesError> {
    let mut out: Vec<(ManagedKey, &MethodDesc)> = Vec::with_capacity(ManagedKey::ALL.len());

    // #24 inventory_add 先识别（供 pickup_drop 精确锚定）。
    let inv_idx = find_class(view, "背包方法声明类", "Inventory")?;
    let inv_add = find_method_in(
        view,
        "背包添加物品方法",
        inv_idx,
        &["ItemData", TYPE_INT32, TYPE_STRING],
        TYPE_BOOLEAN,
        false,
    )?;
    out.push((ManagedKey::InventoryAdd, inv_add));
    let inv_add_va = inv_add.va;

    // #1 pickup_drop：调用 inventory_add 与 UnityEngine.Object.Destroy(Object) 的 LootDrop 无参实例方法。
    let ld_idx = find_class(view, "地面掉落单件拾取方法", "LootDrop")?;
    let pk_cands: Vec<&MethodDesc> = methods_of_class(view, ld_idx)
        .into_iter()
        .filter(|m| m.simple_sig(&[], TYPE_VOID, false))
        .filter(|m| {
            view.analysis(m.va).is_some_and(|a| {
                a.targets.contains(&inv_add_va)
                    && a.targets.iter().any(|t| {
                        view.methods_at(*t).iter().any(|dst| {
                            dst.type_name == TYPE_OBJ_STR
                                && dst.is_static
                                && dst.name == "Destroy"
                                && dst.params.as_slice() == [TYPE_OBJ_STR]
                        })
                    })
            })
        })
        .collect();
    out.push((
        ManagedKey::PickupDrop,
        unique_one("地面掉落单件拾取方法", pk_cands)?,
    ));

    // #2 carriage_prune：引用 Predicate<LootDrop> 类型、含闭包方法引用与尾跳，且无 Array.Clear / Object.Destroy 调用。
    let hc_idx = find_class(view, "马车剪枝方法", "HorseCarriage")?;
    let cp_cands: Vec<&MethodDesc> = methods_of_class(view, hc_idx)
        .into_iter()
        .filter(|m| m.simple_sig(&[], TYPE_VOID, false))
        .filter(|m| {
            view.analysis(m.va).is_some_and(|a| {
                if !a.types.contains(PREDICATE_LOOT)
                    || a.method_refs.is_empty()
                    || a.tail_jmps.is_empty()
                {
                    return false;
                }
                let has_bad_call = a.targets.iter().any(|t| {
                    view.methods_at(*t).iter().any(|dst| {
                        (dst.type_name == "System.Array" && dst.name == "Clear")
                            || (dst.type_name == TYPE_OBJ_STR && dst.name == "Destroy")
                    })
                });
                !has_bad_call
            })
        })
        .collect();
    out.push((
        ManagedKey::CarriagePrune,
        unique_one("马车剪枝方法", cp_cands)?,
    ));

    // #3 open_chest：ConsumableItemSystem 实例 3 参 (Int32, Boolean, 引用类型) -> Boolean。
    let cis = find_class(view, "开箱消耗品方法", "ConsumableItemSystem")?;
    let oc_cands: Vec<&MethodDesc> = methods_of_class(view, cis)
        .into_iter()
        .filter(|m| {
            !m.is_static
                && m.returns == TYPE_BOOLEAN
                && m.params.len() == 3
                && m.params[0] == TYPE_INT32
                && m.params[1] == TYPE_BOOLEAN
                && m.param_is_ref.get(2).copied() == Some(true)
        })
        .collect();
    out.push((
        ManagedKey::OpenChest,
        unique_one("开箱消耗品方法", oc_cands)?,
    ));

    // #4/#5 return_town / cancel_portal 与 portal_casting。
    let tp = find_class(view, "传送系统方法", "TownPortalSystem")?;
    let portal_start = find_portal_start(view)?;
    let town_wraps: Vec<&MethodDesc> = methods_of_class(view, tp)
        .into_iter()
        .filter(|m| m.simple_sig(&["TownData"], TYPE_BOOLEAN, false))
        .filter(|m| {
            view.analysis(m.va)
                .is_some_and(|a| a.targets.contains(&portal_start.va))
        })
        .collect();
    let town_wrap = unique_one("单参城镇传送包装方法", town_wraps)?;
    let ret_cands: Vec<&MethodDesc> = methods_of_class(view, tp)
        .into_iter()
        .filter(|m| m.simple_sig(&[], TYPE_BOOLEAN, false))
        .filter(|m| {
            view.analysis(m.va)
                .is_some_and(|a| a.targets.contains(&town_wrap.va))
        })
        .collect();
    out.push((
        ManagedKey::ReturnTown,
        unique_one("走读条回城方法", ret_cands)?,
    ));

    let pc_off = portal_casting_offset(view)?;
    let mut target_offs: Vec<u32> = Vec::with_capacity(3);
    for tname in ["TownData", "MapData", "FishingMapData"] {
        let f = unique_field_typed(view, "传送目标引用字段", tp, tname)?;
        target_offs.push(field_offset(&f, "传送目标引用字段")?);
    }
    let canc_cands: Vec<&MethodDesc> = methods_of_class(view, tp)
        .into_iter()
        .filter(|m| m.simple_sig(&[], TYPE_VOID, false))
        .filter(|m| {
            view.analysis(m.va).is_some_and(|a| {
                let (b_st, w_st) = store_constants(&a.instructions);
                let b0 = b_st.get(&i64::from(pc_off)).is_some_and(|s| s.contains(&0));
                let q0 = target_offs
                    .iter()
                    .all(|off| w_st.get(&i64::from(*off)).is_some_and(|s| s.contains(&0)));
                // 纯取消清理不调用 GameManager 的 Void 方法（落地进图/忙提示），也不启动协程；
                // 多分支落地方法（内部某分支也做字段清理）会被这两条排除。
                let calls_gm_void = a.targets.iter().any(|t| {
                    view.methods_at(*t)
                        .iter()
                        .any(|dst| dst.type_name == "GameManager" && dst.returns == TYPE_VOID)
                });
                let calls_coroutine = a.targets.iter().any(|t| {
                    view.methods_at(*t)
                        .iter()
                        .any(|dst| dst.name == "StartCoroutine")
                });
                b0 && q0 && !calls_gm_void && !calls_coroutine
            })
        })
        .collect();
    out.push((
        ManagedKey::CancelPortal,
        unique_one("取消传送读条方法", canc_cands)?,
    ));

    // #6 travel_to_map
    let tm_cands: Vec<&MethodDesc> = methods_of_class(view, tp)
        .into_iter()
        .filter(|m| m.simple_sig(&["MapData"], TYPE_BOOLEAN, false))
        .filter(|m| {
            view.analysis(m.va)
                .is_some_and(|a| a.targets.contains(&portal_start.va))
        })
        .collect();
    out.push((
        ManagedKey::TravelToMap,
        unique_one("普通图传送发起方法", tm_cands)?,
    ));

    // #7 map_entry_ok：静态 (MapData)->Boolean，调 MapData 无参 Boolean 可用性方法与 Inventory (ItemData)->Int32 方法，且无字符串字面量。
    let meo_cands: Vec<&MethodDesc> = methods_of_class(view, tp)
        .into_iter()
        .filter(|m| m.simple_sig(&["MapData"], TYPE_BOOLEAN, true))
        .filter(|m| {
            view.analysis(m.va).is_some_and(|a| {
                let has_map_avail = a.targets.iter().any(|t| {
                    view.methods_at(*t).iter().any(|dst| {
                        dst.type_name == "MapData" && dst.simple_sig(&[], TYPE_BOOLEAN, false)
                    })
                });
                let has_inv_count = a.targets.iter().any(|t| {
                    view.methods_at(*t).iter().any(|dst| {
                        dst.type_name == "Inventory"
                            && dst.simple_sig(&["ItemData"], TYPE_INT32, false)
                    })
                });
                has_map_avail && has_inv_count && a.literals.is_empty()
            })
        })
        .collect();
    out.push((
        ManagedKey::MapEntryOk,
        unique_one("地图入场资格纯检查方法", meo_cands)?,
    ));

    // #9 mythic_tier_unlocked 与 #8 enter_mythic_map。
    let ss_idx = find_class(view, "存档系统声明类", "SaveSystem")?;
    let mtu = find_method_in(
        view,
        "神话层数解锁判定方法",
        ss_idx,
        &["MapData", TYPE_INT32],
        TYPE_BOOLEAN,
        true,
    )?;
    out.push((ManagedKey::MythicTierUnlocked, mtu));
    let gm_idx = find_class(view, "游戏管理器声明类", "GameManager")?;
    let enter_mythic = find_enter_mythic(view, gm_idx, mtu)?;
    out.push((ManagedKey::EnterMythicMap, enter_mythic));

    // #10 set_difficulty 与难度静态类。
    let (diff_idx, sel_off, max_off) = difficulty_static_layout(view)?;
    let sd_cands: Vec<&MethodDesc> = methods_of_class(view, diff_idx)
        .into_iter()
        .filter(|m| m.simple_sig(&[WORLD_DIFFICULTY], TYPE_VOID, true))
        .filter(|m| {
            view.analysis(m.va).is_some_and(|a| {
                let reads_max = a.instructions.iter().any(|i| {
                    i.mnemonic == Mnemonic::Cmp
                        && i.op1_kind == OpKind::Memory
                        && i.mem_bytes == 4
                        && i.mem_disp == i64::from(max_off)
                });
                let reads_sel = a.instructions.iter().any(|i| {
                    i.mnemonic == Mnemonic::Cmp
                        && i.op1_kind == OpKind::Memory
                        && i.mem_bytes == 4
                        && i.mem_disp == i64::from(sel_off)
                });
                if !(reads_max && reads_sel && a.indirect_jmp) {
                    return false;
                }
                let diff_full = view
                    .types()
                    .iter()
                    .find(|c| c.type_index == diff_idx)
                    .map(|c| c.full_name.clone())
                    .unwrap_or_default();
                a.calls.iter().any(|t| {
                    view.analysis(*t).is_some_and(|ta| {
                        let upto_ret = ta
                            .instructions
                            .iter()
                            .position(|ti| ti.mnemonic == Mnemonic::Ret)
                            .map_or(ta.instructions.len(), |pos| pos + 1);
                        ta.types.contains(&diff_full)
                            && ta.instructions[..upto_ret].iter().any(|ti| {
                                ti.is_store_to_mem()
                                    && ti.mem_bytes == 4
                                    && ti.mem_disp == i64::from(sel_off)
                            })
                    })
                })
            })
        })
        .collect();
    out.push((
        ManagedKey::SetDifficulty,
        unique_one("切换难度静态方法", sd_cands)?,
    ));

    // #11 load_map_data
    let lmd = find_method_in(
        view,
        "按名称加载地图数据方法",
        ss_idx,
        &[TYPE_STRING],
        "MapData",
        false,
    )?;
    out.push((ManagedKey::LoadMapData, lmd));

    // #12 item_by_uid：Assembly-CSharp.dll 全局唯一静态 (String)->GeneratedItemData。
    let ib_cands: Vec<&MethodDesc> = view
        .methods()
        .iter()
        .filter(|m| {
            m.class.image == SCANNED_IMAGE
                && m.simple_sig(&[TYPE_STRING], "GeneratedItemData", true)
        })
        .collect();
    out.push((
        ManagedKey::ItemByUid,
        unique_one("按实例标识查物品实例方法", ib_cands)?,
    ));

    // #13-#22 EquipmentManager 方法。
    let em_idx = find_class(view, "装备管理器声明类", "EquipmentManager")?;
    let equip_specs: [(ManagedKey, &[&str], &str, bool, &str); 7] = [
        (
            ManagedKey::EquipWrite,
            &["ItemData", "EquipSlotId", TYPE_STRING],
            "ItemData",
            false,
            "写装备字典方法",
        ),
        (
            ManagedKey::EquipSlotUid,
            &["EquipSlotId"],
            TYPE_STRING,
            false,
            "读装备槽 uid 方法",
        ),
        (
            ManagedKey::EquipSlotToType,
            &["EquipSlotId"],
            "EquipSlotType",
            true,
            "装备槽转部位类型方法",
        ),
        (
            ManagedKey::EquipFit,
            &["ItemData", "EquipSlotId"],
            TYPE_BOOLEAN,
            true,
            "装备部位适配检查方法",
        ),
        (
            ManagedKey::EquipLevelOk,
            &["ItemData", TYPE_STRING],
            TYPE_BOOLEAN,
            true,
            "装备等级适配检查方法",
        ),
        (
            ManagedKey::EquipClassOk,
            &["ItemData"],
            TYPE_BOOLEAN,
            true,
            "装备职业适配检查方法",
        ),
        (
            ManagedKey::EquipRingConflict,
            &["ItemData", TYPE_STRING, "EquipSlotId"],
            TYPE_BOOLEAN,
            false,
            "戒指冲突检查方法",
        ),
    ];
    for (key, params, ret, st, rule) in equip_specs {
        let m = find_method_in(view, rule, em_idx, params, ret, st)?;
        out.push((key, m));
    }

    // equip_slot_item：实例 (EquipSlotId)->ItemData、无间接调用、且读取与装备字典对应的 Dictionary<EquipSlotId, ItemData> 字段。
    let dict_field = {
        let found: Vec<FieldDesc> = fields_in_class(view, em_idx, false)
            .into_iter()
            .filter(|f| {
                f.type_name
                    .starts_with("System.Collections.Generic.Dictionary<EquipSlotId, ItemData")
            })
            .collect();
        unique_one("装备字典字段", found)?
    };
    let dict_off = field_offset(&dict_field, "装备字典字段")?;
    let esi_cands: Vec<&MethodDesc> = methods_of_class(view, em_idx)
        .into_iter()
        .filter(|m| m.simple_sig(&["EquipSlotId"], "ItemData", false))
        .filter(|m| {
            view.analysis(m.va).is_some_and(|a| {
                if a.indirect_call || a.indirect_jmp {
                    return false;
                }
                let this_regs = this_registers(&a);
                a.instructions.iter().any(|i| {
                    i.is_load_from_mem()
                        && i.mem_disp == i64::from(dict_off)
                        && i.non_stack_base().is_some_and(|b| this_regs.contains(&b))
                })
            })
        })
        .collect();
    out.push((
        ManagedKey::EquipSlotItem,
        unique_one("读装备槽物品方法", esi_cands)?,
    ));

    // equip_slot_unlocked：静态 (EquipSlotId)->Boolean，排除调用了 SlaveManager 带参数方法的候选。
    let esu_cands: Vec<&MethodDesc> = methods_of_class(view, em_idx)
        .into_iter()
        .filter(|m| m.simple_sig(&["EquipSlotId"], TYPE_BOOLEAN, true))
        .filter(|m| {
            view.analysis(m.va).is_some_and(|a| {
                let calls_slave_param = a.targets.iter().any(|t| {
                    view.methods_at(*t)
                        .iter()
                        .any(|dst| dst.type_name == "SlaveManager" && !dst.params.is_empty())
                });
                !calls_slave_param
            })
        })
        .collect();
    out.push((
        ManagedKey::EquipSlotUnlocked,
        unique_one("装备槽解锁判定方法", esu_cands)?,
    ));

    // equip_black_mist_hidden：静态 (String)->Boolean 且调用 item_by_uid。
    let ib_va = mref(&out, ManagedKey::ItemByUid).map_or(0, |m| m.va);
    let ebm_cands: Vec<&MethodDesc> = methods_of_class(view, em_idx)
        .into_iter()
        .filter(|m| m.simple_sig(&[TYPE_STRING], TYPE_BOOLEAN, true))
        .filter(|m| {
            view.analysis(m.va)
                .is_some_and(|a| a.targets.contains(&ib_va))
        })
        .collect();
    out.push((
        ManagedKey::EquipBlackMistHidden,
        unique_one("黑雾未揭示判定方法", ebm_cands)?,
    ));

    // #23 inventory_clear
    let ic = find_method_in(
        view,
        "清指定背包格方法",
        inv_idx,
        &[TYPE_INT32],
        TYPE_VOID,
        false,
    )?;
    out.push((ManagedKey::InventoryClear, ic));

    // #25 revive_restart / #26 death_return_town：经 DeathUI 未混淆按钮字段与绑定回调尾跳定位。
    let (revive, death_rt) = find_death_recovery_methods(view, gm_idx)?;
    out.push((ManagedKey::ReviveRestart, revive));
    out.push((ManagedKey::DeathReturnTown, death_rt));

    // #27 mythic_result_action：MythicCompletionUI 实例 (Boolean)->Void 且调用 WaveManager (Boolean)->Boolean。
    let mc_idx = find_class(view, "神话结算界面声明类", "MythicCompletionUI")?;
    let mra_cands: Vec<&MethodDesc> = methods_of_class(view, mc_idx)
        .into_iter()
        .filter(|m| m.simple_sig(&[TYPE_BOOLEAN], TYPE_VOID, false))
        .filter(|m| {
            view.analysis(m.va).is_some_and(|a| {
                a.targets.iter().any(|t| {
                    view.methods_at(*t).iter().any(|dst| {
                        dst.type_name == "WaveManager"
                            && dst.simple_sig(&[TYPE_BOOLEAN], TYPE_BOOLEAN, false)
                    })
                })
            })
        })
        .collect();
    out.push((
        ManagedKey::MythicResultAction,
        unique_one("神话结算重刷/下一层方法", mra_cands)?,
    ));

    // #28 save_slot_record
    let ssr = find_method_in(
        view,
        "按模式与槽位读槽位记录方法",
        ss_idx,
        &["CharacterMode", TYPE_INT32],
        "SaveSlotRecord",
        false,
    )?;
    out.push((ManagedKey::SaveSlotRecord, ssr));

    // #29 reconnect_load_slot
    let rec = find_method_in(
        view,
        "进游戏三参方法",
        gm_idx,
        &[TYPE_BOOLEAN, "CharacterMode", TYPE_INT32],
        TYPE_VOID,
        false,
    )?;
    out.push((ManagedKey::ReconnectLoadSlot, rec));

    // #30 cloud_requests_pending
    let crp = find_cloud_requests_pending(view)?;
    out.push((ManagedKey::CloudRequestsPending, crp));

    // #31 cloud_session_ready
    let csr = find_cloud_session_ready(view)?;
    out.push((ManagedKey::CloudSessionReady, csr));

    // #32 get_auto_run / #33 set_auto_run：原生自动推进模式（Off=0、Rerun=1、NextStage=2）。
    let ar_enum_cands: Vec<&ClassDesc> = view
        .types()
        .iter()
        .filter(|c| c.is_enum && !c.nested && c.class.name == "AutoRunMode")
        .collect();
    let ar_enum = unique_one("自动推进模式枚举类型", ar_enum_cands)?;
    let ar_consts = view.enum_constants(ar_enum.type_index);
    for (cname, cval) in [("Off", 0i64), ("Rerun", 1i64), ("NextStage", 2i64)] {
        if !ar_consts.iter().any(|c| c.name == cname && c.value == cval) {
            return Err(ManagedEntriesError::Constant {
                rule: "自动推进模式枚举常量",
            });
        }
    }
    let ar_sm_idx = find_class(view, "自动推进设置单例类", "SettingsManager")?;
    let gar = find_method_in(
        view,
        "读取自动推进模式方法",
        ar_sm_idx,
        &[],
        "AutoRunMode",
        false,
    )?;
    out.push((ManagedKey::GetAutoRun, gar));
    let sar = find_method_in(
        view,
        "设置自动推进模式方法",
        ar_sm_idx,
        &["AutoRunMode"],
        TYPE_VOID,
        false,
    )?;
    out.push((ManagedKey::SetAutoRun, sar));

    Ok(out)
}

/// 通过 `DeathUI` 的未混淆按钮字段定位绑定方法，再找 `mref` 回调方法，最后跟到回调尾跳的 `GameManager` 无参 Void 方法。
fn find_death_recovery_methods(
    view: &dyn ManagedView,
    gm_idx: u32,
) -> Result<(&MethodDesc, &MethodDesc), ManagedEntriesError> {
    const RULE: &str = "死亡恢复按钮入口方法";
    let dui = find_class(view, RULE, "DeathUI")?;
    let revive_off = field_offset(
        &unique_field_named(view, RULE, dui, "ReviveButton", None)?,
        RULE,
    )?;
    let town_off = field_offset(
        &unique_field_named(view, RULE, dui, "BackToTownButton", None)?,
        RULE,
    )?;
    if revive_off == town_off {
        return Err(ManagedEntriesError::Field {
            rule: RULE,
            reason: "两个按钮字段偏移相同",
        });
    }
    let binders: Vec<&MethodDesc> = methods_of_class(view, dui)
        .into_iter()
        .filter(|m| {
            view.analysis(m.va).is_some_and(|a| {
                let cb_refs = a.method_refs.iter().filter(|va| {
                    view.methods_at(**va)
                        .iter()
                        .any(|cm| cm.type_index == dui && cm.simple_sig(&[], TYPE_VOID, false))
                });
                cb_refs.count() >= 2
            })
        })
        .collect();
    let binder = unique_one(RULE, binders)?;
    let ba = view
        .analysis(binder.va)
        .ok_or(ManagedEntriesError::NotFound { rule: RULE })?;
    let revive = resolve_death_button(view, &ba, dui, gm_idx, revive_off)?;
    let death_rt = resolve_death_button(view, &ba, dui, gm_idx, town_off)?;
    if revive.va == death_rt.va && revive.type_index == death_rt.type_index {
        return Err(ManagedEntriesError::NotUnique {
            rule: RULE,
            count: 1,
        });
    }
    Ok((revive, death_rt))
}

fn resolve_death_button<'a>(
    view: &'a dyn ManagedView,
    ba: &MethodAnalysis,
    dui: u32,
    gm_idx: u32,
    btn_off: u32,
) -> Result<&'a MethodDesc, ManagedEntriesError> {
    const RULE: &str = "死亡恢复按钮入口方法";
    let this_regs = this_registers(ba);
    let first_load = ba
        .instructions
        .iter()
        .position(|i| {
            i.is_load_from_mem()
                && i.mem_disp == i64::from(btn_off)
                && i.non_stack_base().is_some_and(|b| this_regs.contains(&b))
        })
        .ok_or(ManagedEntriesError::NotFound { rule: RULE })?;
    let end = ba.instructions[first_load..]
        .iter()
        .position(|i| {
            i.mnemonic == Mnemonic::Call
                && i.op0_kind == OpKind::NearBranch64
                && view
                    .methods_at(i.target)
                    .iter()
                    .any(|tm| tm.name == "AddListener")
        })
        .map_or_else(
            || (first_load + 160).min(ba.instructions.len()),
            |rel| first_load + rel,
        );
    let slice_end = end.max(first_load + 1).min(ba.instructions.len());
    let mref_va = ba.instructions[first_load..slice_end]
        .iter()
        .rfind(|i| {
            i.mref_target.is_some_and(|va| {
                view.methods_at(va)
                    .iter()
                    .any(|cm| cm.type_index == dui && cm.simple_sig(&[], TYPE_VOID, false))
            })
        })
        .and_then(|i| i.mref_target)
        .ok_or(ManagedEntriesError::NotFound { rule: RULE })?;

    let cands: Vec<&MethodDesc> = view
        .methods_at(mref_va)
        .into_iter()
        .filter(|cm| cm.type_index == dui)
        .collect();
    let cb = unique_one(RULE, cands)?;
    let ca = view
        .analysis(cb.va)
        .ok_or(ManagedEntriesError::NotFound { rule: RULE })?;
    let mut gms = Vec::new();
    for t in &ca.tail_jmps {
        for gm in view.methods_at(*t) {
            if gm.type_index == gm_idx && gm.simple_sig(&[], TYPE_VOID, false) {
                gms.push(gm);
            }
        }
    }
    unique_one(RULE, gms)
}

// ---- 29 字段、8 单例、13 常量与整体组装 ----

fn build_singletons(view: &dyn ManagedView) -> Result<Vec<ManagedSingleton>, ManagedEntriesError> {
    let mut out = Vec::with_capacity(SingletonKey::ALL.len());
    for sk in SingletonKey::ALL {
        let cname = sk.class_name();
        let cls_idx = find_class(view, "单例声明类", cname)?;
        let class = class_ref_of(view, "单例声明类", cls_idx)?;
        let full_name = view
            .types()
            .iter()
            .find(|c| c.type_index == cls_idx)
            .map(|c| c.full_name.clone())
            .ok_or(ManagedEntriesError::NotFound {
                rule: "单例声明类"
            })?;
        let f = singleton_field(view, "单例自类型静态字段", cls_idx, &full_name)?;
        out.push(ManagedSingleton {
            key: sk.as_str().to_owned(),
            class,
            static_field: f.name,
        });
    }
    Ok(out)
}

fn field_offset_checked(
    key: FieldKey,
    f: &FieldDesc,
    rule: &'static str,
) -> Result<u32, ManagedEntriesError> {
    if f.is_static != key.is_static_key() {
        return Err(ManagedEntriesError::Field {
            rule,
            reason: "字段静态属性与键要求不符",
        });
    }
    let off = f.offset.ok_or(ManagedEntriesError::Field {
        rule,
        reason: "字段缺少偏移",
    })?;
    if (!f.is_static && off == 0) || u64::from(off) >= u64::from(MAX_FIELD_OFFSET) {
        return Err(ManagedEntriesError::Field {
            rule,
            reason: "字段偏移不在允许范围",
        });
    }
    Ok(off)
}

fn insert_field(
    view: &dyn ManagedView,
    map: &mut BTreeMap<FieldKey, ManagedFieldRead>,
    key: FieldKey,
    owner_cls: u32,
    f: &FieldDesc,
) -> Result<(), ManagedEntriesError> {
    let rule = key.as_str();
    let off = field_offset_checked(key, f, rule)?;
    let class = class_ref_of(view, rule, owner_cls)?;
    map.insert(
        key,
        ManagedFieldRead {
            key: key.as_str().to_owned(),
            class,
            field_offset: off,
            value_type: f.value_type.clone(),
            is_static: f.is_static,
        },
    );
    Ok(())
}

/// 返回按 `FieldKey::ALL` 排序的 29 字段，以及 `pc_state` 字段枚举的定义索引。
fn build_fields(
    view: &dyn ManagedView,
    resolved: &[(ManagedKey, &MethodDesc)],
) -> Result<(Vec<ManagedFieldRead>, u32), ManagedEntriesError> {
    use FieldKey as FK;
    let mut map: BTreeMap<FieldKey, ManagedFieldRead> = BTreeMap::new();

    let gm = find_class(view, "游戏管理器字段声明类", "GameManager")?;
    let gm_state = unique_field_typed(view, FK::GmGameState.as_str(), gm, "GameState")?;
    insert_field(view, &mut map, FK::GmGameState, gm, &gm_state)?;
    let active_map = unique_field_named(
        view,
        FK::GmActiveMap.as_str(),
        gm,
        "ActiveMap",
        Some("MapData"),
    )?;
    insert_field(view, &mut map, FK::GmActiveMap, gm, &active_map)?;
    let ground = unique_field_typed(view, FK::GmGroundDrops.as_str(), gm, LIST_LOOT)?;
    insert_field(view, &mut map, FK::GmGroundDrops, gm, &ground)?;
    let carriage_ref = unique_field_named(
        view,
        FK::GmHorseCarriage.as_str(),
        gm,
        "HorseCarriage",
        Some("HorseCarriage"),
    )?;
    insert_field(view, &mut map, FK::GmHorseCarriage, gm, &carriage_ref)?;
    let wm_ref = unique_field_typed(view, FK::GmWaveManager.as_str(), gm, "WaveManager")?;
    insert_field(view, &mut map, FK::GmWaveManager, gm, &wm_ref)?;
    let pc_ref = unique_field_typed(
        view,
        FK::GmPlayerController.as_str(),
        gm,
        "PlayerCombatController",
    )?;
    insert_field(view, &mut map, FK::GmPlayerController, gm, &pc_ref)?;

    let scene_off = gm_scene_busy_offset(view)?;
    let scene_field = instance_field_at_offset(
        view,
        FK::GmSceneBusy.as_str(),
        gm,
        scene_off,
        Some(TYPE_BOOLEAN),
    )?;
    insert_field(view, &mut map, FK::GmSceneBusy, gm, &scene_field)?;

    let recon =
        mref(resolved, ManagedKey::ReconnectLoadSlot).ok_or(ManagedEntriesError::NotFound {
            rule: FK::GmEnterGameBusy.as_str(),
        })?;
    let ra = view
        .analysis(recon.va)
        .ok_or(ManagedEntriesError::NotFound {
            rule: FK::GmEnterGameBusy.as_str(),
        })?;
    let gm_bool_offs = instance_bool_field_offsets(view, gm);
    let enter_busy_off = ra
        .instructions
        .iter()
        .filter_map(InsnSummary::byte_cmp0)
        .map(|(_, off)| off)
        .find(|off| gm_bool_offs.contains(off))
        .ok_or(ManagedEntriesError::Field {
            rule: FK::GmEnterGameBusy.as_str(),
            reason: "进游戏方法开头未找到布尔检查",
        })?;
    let enter_busy_field = instance_field_at_offset(
        view,
        FK::GmEnterGameBusy.as_str(),
        gm,
        u32::try_from(enter_busy_off).map_err(|_| ManagedEntriesError::Field {
            rule: FK::GmEnterGameBusy.as_str(),
            reason: "偏移越界",
        })?,
        Some(TYPE_BOOLEAN),
    )?;
    insert_field(view, &mut map, FK::GmEnterGameBusy, gm, &enter_busy_field)?;

    let area_idx = find_class(view, "区域管理器声明类", "GameAreaManager")?;
    let area_field = unique_field_typed(view, FK::AreaGameArea.as_str(), area_idx, "GameArea")?;
    insert_field(view, &mut map, FK::AreaGameArea, area_idx, &area_field)?;

    let pc_cls = find_class(view, "玩家战斗控制器声明类", "PlayerCombatController")?;
    let mut pc_enum_cands = Vec::new();
    for f in fields_in_class(view, pc_cls, false) {
        let Some(eidx) = f.enum_type_index else {
            continue;
        };
        let names: Vec<String> = view
            .enum_constants(eidx)
            .into_iter()
            .map(|c| c.name)
            .collect();
        if ["Running", "Attacking", "Dead"]
            .iter()
            .all(|n| names.iter().any(|x| x == n))
        {
            pc_enum_cands.push((f, eidx));
        }
    }
    let (pc_state_f, pc_enum_idx) = unique_one(FK::PcState.as_str(), pc_enum_cands)?;
    insert_field(view, &mut map, FK::PcState, pc_cls, &pc_state_f)?;

    let hc = find_class(view, "马车字段声明类", "HorseCarriage")?;
    let cap = unique_field_named(
        view,
        FK::CarriageCapacity.as_str(),
        hc,
        "Capacity",
        Some(TYPE_INT32),
    )?;
    insert_field(view, &mut map, FK::CarriageCapacity, hc, &cap)?;
    let cargo_off = carriage_cargo_offset(view)?;
    let cargo_f = instance_field_at_offset(
        view,
        FK::CarriageCargoList.as_str(),
        hc,
        cargo_off,
        Some(LIST_LOOT),
    )?;
    insert_field(view, &mut map, FK::CarriageCargoList, hc, &cargo_f)?;

    let ld_cls = find_class(view, "地面掉落字段声明类", "LootDrop")?;
    let pk_method =
        mref(resolved, ManagedKey::PickupDrop).ok_or(ManagedEntriesError::NotFound {
            rule: FK::LootDropPicked.as_str(),
        })?;
    let pk_a = view
        .analysis(pk_method.va)
        .ok_or(ManagedEntriesError::NotFound {
            rule: FK::LootDropPicked.as_str(),
        })?;
    let pk_this = this_registers(&pk_a);
    let ld_bool_offs = instance_bool_field_offsets(view, ld_cls);
    let (b_stores, _) = store_constants(&pk_a.instructions);
    let picked_off = pk_a
        .instructions
        .iter()
        .filter_map(InsnSummary::byte_cmp0)
        .filter(|(base, _)| pk_this.contains(base))
        .map(|(_, off)| off)
        .find(|off| ld_bool_offs.contains(off) && b_stores.get(off).is_some_and(|s| s.contains(&1)))
        .ok_or(ManagedEntriesError::Field {
            rule: FK::LootDropPicked.as_str(),
            reason: "拾取标记字段定位失败",
        })?;
    let picked_field = instance_field_at_offset(
        view,
        FK::LootDropPicked.as_str(),
        ld_cls,
        u32::try_from(picked_off).map_err(|_| ManagedEntriesError::Field {
            rule: FK::LootDropPicked.as_str(),
            reason: "偏移越界",
        })?,
        Some(TYPE_BOOLEAN),
    )?;
    insert_field(view, &mut map, FK::LootDropPicked, ld_cls, &picked_field)?;

    let inv_cls = find_class(view, "背包字段声明类", "Inventory")?;
    let inv_slots = unique_field_typed(view, FK::InventorySlots.as_str(), inv_cls, ARRAY_SLOTS)?;
    insert_field(view, &mut map, FK::InventorySlots, inv_cls, &inv_slots)?;

    let slot_cls = find_class(view, "背包格字段声明类", "InventorySlot")?;
    let slot_specs: [(FK, &str); 4] = [
        (FK::InvSlotItem, "Item"),
        (FK::InvSlotCount, "Count"),
        (FK::InvSlotUid, "ItemUid"),
        (FK::InvSlotLocked, "Locked"),
    ];
    for (key, fname) in slot_specs {
        let f = unique_field_named(view, key.as_str(), slot_cls, fname, None)?;
        insert_field(view, &mut map, key, slot_cls, &f)?;
    }

    let item_cls = find_class(view, "物品定义字段声明类", "ItemData")?;
    for (key, fname) in [
        (FK::ItemType, "Type"),
        (FK::ItemRarity, "Rarity"),
        (FK::ItemEffect, "Effect"),
    ] {
        let f = unique_field_named(view, key.as_str(), item_cls, fname, None)?;
        insert_field(view, &mut map, key, item_cls, &f)?;
    }

    let map_cls = find_class(view, "地图定义字段声明类", "MapData")?;
    let map_type = unique_field_named(view, FK::MapType.as_str(), map_cls, "MapType", None)?;
    insert_field(view, &mut map, FK::MapType, map_cls, &map_type)?;

    let gen_cls = find_class(view, "物品实例字段声明类", "GeneratedItemData")?;
    let gen_locked = unique_field_named(
        view,
        FK::GenLocked.as_str(),
        gen_cls,
        "Locked",
        Some(TYPE_BOOLEAN),
    )?;
    insert_field(view, &mut map, FK::GenLocked, gen_cls, &gen_locked)?;

    let tp_cls = find_class(view, "传送读条字段声明类", "TownPortalSystem")?;
    let pc_off = portal_casting_offset(view)?;
    let pc_field = instance_field_at_offset(
        view,
        FK::PortalCasting.as_str(),
        tp_cls,
        pc_off,
        Some(TYPE_BOOLEAN),
    )?;
    insert_field(view, &mut map, FK::PortalCasting, tp_cls, &pc_field)?;

    let wm_cls = find_class(view, "波次管理器字段声明类", "WaveManager")?;
    let tier_off = wm_mythic_target_tier_offset(view)?;
    let tier_field = instance_field_at_offset(
        view,
        FK::WmMythicTargetTier.as_str(),
        wm_cls,
        tier_off,
        Some(TYPE_INT32),
    )?;
    insert_field(view, &mut map, FK::WmMythicTargetTier, wm_cls, &tier_field)?;

    let ss_cls = find_class(view, "存档角色模式字段声明类", "SaveSystem")?;
    let mode_field = unique_field_typed(
        view,
        FK::SaveCharacterMode.as_str(),
        ss_cls,
        "CharacterMode",
    )?;
    insert_field(view, &mut map, FK::SaveCharacterMode, ss_cls, &mode_field)?;

    let (diff_cls, sel_off, max_off) = difficulty_static_layout(view)?;
    let sel_list: Vec<FieldDesc> = fields_in_class(view, diff_cls, true)
        .into_iter()
        .filter(|f| f.type_name == WORLD_DIFFICULTY && f.offset == Some(sel_off))
        .collect();
    let max_list: Vec<FieldDesc> = fields_in_class(view, diff_cls, true)
        .into_iter()
        .filter(|f| f.type_name == WORLD_DIFFICULTY && f.offset == Some(max_off))
        .collect();
    let sel_f = unique_one(FK::SelectedDifficulty.as_str(), sel_list)?;
    let max_f = unique_one(FK::MaxDifficulty.as_str(), max_list)?;
    insert_field(view, &mut map, FK::SelectedDifficulty, diff_cls, &sel_f)?;
    insert_field(view, &mut map, FK::MaxDifficulty, diff_cls, &max_f)?;

    let mc_cls = find_class(view, "神话结算守卫字段声明类", "MythicCompletionUI")?;
    let mra_method =
        mref(resolved, ManagedKey::MythicResultAction).ok_or(ManagedEntriesError::NotFound {
            rule: FK::MythicPanelGuard.as_str(),
        })?;
    let mra_a = view
        .analysis(mra_method.va)
        .ok_or(ManagedEntriesError::NotFound {
            rule: FK::MythicPanelGuard.as_str(),
        })?;
    let mra_this = this_registers(&mra_a);
    let mc_bool_offs = instance_bool_field_offsets(view, mc_cls);
    let guard_off = mra_a
        .instructions
        .iter()
        .filter_map(InsnSummary::byte_cmp0)
        .filter(|(base, _)| mra_this.contains(base))
        .map(|(_, off)| off)
        .find(|off| mc_bool_offs.contains(off))
        .ok_or(ManagedEntriesError::Field {
            rule: FK::MythicPanelGuard.as_str(),
            reason: "防重入守卫字节比较未找到",
        })?;
    let guard_field = instance_field_at_offset(
        view,
        FK::MythicPanelGuard.as_str(),
        mc_cls,
        u32::try_from(guard_off).map_err(|_| ManagedEntriesError::Field {
            rule: FK::MythicPanelGuard.as_str(),
            reason: "偏移越界",
        })?,
        Some(TYPE_BOOLEAN),
    )?;
    insert_field(view, &mut map, FK::MythicPanelGuard, mc_cls, &guard_field)?;

    let mut out = Vec::with_capacity(FK::ALL.len());
    for key in FK::ALL {
        let f = map.remove(&key).ok_or(ManagedEntriesError::Field {
            rule: key.as_str(),
            reason: "缺少字段",
        })?;
        out.push(f);
    }
    Ok((out, pc_enum_idx))
}

fn build_constants(
    view: &dyn ManagedView,
    pc_enum_idx: u32,
) -> Result<ManagedConstants, ManagedEntriesError> {
    let gs = enum_class_index(view, "游戏状态枚举", "GameState")?;
    let ga = enum_class_index(view, "区域枚举", "GameArea")?;
    let it = enum_class_index(view, "物品类型枚举", "ItemType")?;
    let ie = enum_class_index(view, "物品效果枚举", "ItemEffect")?;
    let ir = enum_class_index(view, "物品品质枚举", "ItemRarity")?;
    let est = enum_class_index(view, "装备部位类型枚举", "EquipSlotType")?;
    let cm = enum_class_index(view, "角色模式枚举", "CharacterMode")?;
    let cmt = enum_class_index(view, "战斗地图类型枚举", "CombatMapType")?;

    Ok(ManagedConstants {
        game_state_main_menu: enum_const_value(view, "游戏状态枚举", gs, "MainMenu")?,
        game_state_playing: enum_const_value(view, "游戏状态枚举", gs, "Playing")?,
        game_area_town: enum_const_value(view, "区域枚举", ga, "Town")?,
        game_area_combat: enum_const_value(view, "区域枚举", ga, "Combat")?,
        item_type_consumable: enum_const_value(view, "物品类型枚举", it, "Consumable")?,
        item_type_equipment: enum_const_value(view, "物品类型枚举", it, "Equipment")?,
        item_effect_open_chest: enum_const_value(view, "物品效果枚举", ie, "OpenChest")?,
        item_rarity_divine: enum_const_value(view, "物品品质枚举", ir, "Divine")?,
        equip_slot_type_none: enum_const_value(view, "装备部位类型枚举", est, "None")?,
        character_mode_local: enum_const_value(view, "角色模式枚举", cm, "Local")?,
        character_mode_online: enum_const_value(view, "角色模式枚举", cm, "Online")?,
        player_state_dead: enum_const_value(view, "玩家状态枚举", pc_enum_idx, "Dead")?,
        combat_map_type_mythic: enum_const_value(view, "战斗地图类型枚举", cmt, "Mythic")?,
    })
}

/// 在任意 `ManagedView` 上执行 31/8/29/13 结构识别并做离线完整校验。
pub(crate) fn discover_managed_with(
    view: &dyn ManagedView,
    reads: Reads,
) -> Result<ManagedActions, ManagedEntriesError> {
    let resolved = resolve_all_methods(view)?;
    let singletons = build_singletons(view)?;
    let mut methods = Vec::with_capacity(ManagedKey::ALL.len());
    for key in ManagedKey::ALL {
        let m = mref(&resolved, key).ok_or(ManagedEntriesError::NotFound { rule: key.as_str() })?;
        // 声明类必须非嵌套，否则组件按命名空间与类名无法解析。
        let cls_desc = view
            .types()
            .iter()
            .find(|c| c.type_index == m.type_index)
            .ok_or(ManagedEntriesError::Class { rule: key.as_str() })?;
        if cls_desc.nested || m.class.image.is_empty() || m.class.name.is_empty() {
            return Err(ManagedEntriesError::Class { rule: key.as_str() });
        }
        let receiver = match key.mode() {
            ManagedMethodMode::Dynamic | ManagedMethodMode::Static => None,
            ManagedMethodMode::Singleton => {
                let sk = key
                    .singleton_key()
                    .ok_or(ManagedEntriesError::Class { rule: key.as_str() })?;
                let s = singletons
                    .iter()
                    .find(|s| s.key == sk.as_str())
                    .ok_or(ManagedEntriesError::NotFound { rule: key.as_str() })?;
                if s.class != m.class {
                    return Err(ManagedEntriesError::Class { rule: key.as_str() });
                }
                Some(ReceiverRef {
                    class: m.class.clone(),
                    static_field: s.static_field.clone(),
                })
            }
        };
        let w = view.entry_window(m.va).map_err(|e| match e {
            ManagedEntriesError::Game(g) => ManagedEntriesError::Game(g),
            _ => ManagedEntriesError::Code { rule: key.as_str() },
        })?;
        if w.relocated {
            return Err(ManagedEntriesError::Relocated { rule: key.as_str() });
        }
        if w.rva == 0 || w.window.len() != CODE_DIGEST_LEN {
            return Err(ManagedEntriesError::Code { rule: key.as_str() });
        }
        let code_sha256_16 =
            code_digest_hex(&w.window).ok_or(ManagedEntriesError::Code { rule: key.as_str() })?;
        methods.push(ExecutorEntry {
            key: key.as_str().to_owned(),
            class: m.class.clone(),
            method: MethodSig {
                token: m.token,
                is_static: m.is_static,
                params: m.runtime_params.clone(),
                returns: m.runtime_returns.clone(),
            },
            rva: w.rva,
            code_sha256_16,
            receiver,
            args: Vec::new(),
        });
    }

    let (fields, pc_enum_idx) = build_fields(view, &resolved)?;
    let constants = build_constants(view, pc_enum_idx)?;
    let managed = ManagedActions {
        methods,
        singletons,
        fields,
        constants,
        reads,
    };
    managed.validate()?;
    Ok(managed)
}

/// 从磁盘上的游戏模型识别 M13 托管动作白名单（含 `reads.save_busy`），不打开游戏进程。
///
/// 结果已通过 [`ManagedActions::validate`] 离线完整校验；失败返回 [`ManagedEntriesError`]
/// （只含中文规则名，不暴露混淆名、token 或偏移）。
pub fn discover_managed_actions(model: &GameModel) -> Result<ManagedActions, ManagedEntriesError> {
    let logical = identify(model)?;
    let save_busy =
        discover_save_busy_read(model, &logical).map_err(|_| ManagedEntriesError::Field {
            rule: "存档忙标志只读规则",
            reason: "存档忙标志识别失败",
        })?;
    discover_managed_actions_with_reads(model, Reads { save_busy })
}

/// 复用调用方已有的 `Reads`（例如执行器批量条目已解析好的 `reads`）识别托管白名单。
pub(crate) fn discover_managed_actions_with_reads(
    model: &GameModel,
    reads: Reads,
) -> Result<ManagedActions, ManagedEntriesError> {
    let view = ManagedModelView::new(model)?;
    discover_managed_with(&view, reads)
}

// ---- 生产视图：读取 GameModel 与磁盘 PE ----

fn param_is_reference_type(model: &GameModel, type_index: u32) -> Result<bool, GameError> {
    let ty = model.il2cpp_type(type_index)?;
    if let Some(def) = model.type_definition_of(&ty)? {
        return Ok(!model.metadata().type_definition(def)?.is_value_type());
    }
    Ok(matches!(
        ty.kind,
        element::STRING | element::CLASS | element::ARRAY | element::SZARRAY | element::OBJECT
    ))
}

fn method_desc_of(
    model: &GameModel,
    global: u32,
    va: u64,
    image: &str,
) -> Result<MethodDesc, GameError> {
    let md = model.metadata();
    let m = md.method(global)?;
    let type_index = m.declaring_type.ok_or_else(|| GameError::InvalidMetadata {
        reason: format!("方法全局索引 {global} 缺少声明类型"),
    })?;
    let parameters = md.method_parameters(m);
    let mut params = Vec::with_capacity(parameters.len());
    let mut runtime_params = Vec::with_capacity(parameters.len());
    let mut param_is_ref = Vec::with_capacity(parameters.len());
    for p in parameters {
        params.push(model.type_name_by_index(p.type_index)?);
        runtime_params.push(model.runtime_type_name_by_index(p.type_index)?);
        param_is_ref.push(param_is_reference_type(model, p.type_index)?);
    }
    let (returns, runtime_returns) = match m.return_type {
        Some(t) => (
            model.type_name_by_index(t)?,
            model.runtime_type_name_by_index(t)?,
        ),
        None => (TYPE_VOID.to_owned(), TYPE_VOID.to_owned()),
    };
    let namespace = md.type_namespace(type_index)?.to_owned();
    let name = md.type_name(type_index)?.to_owned();
    Ok(MethodDesc {
        va,
        name: md.string(m.name_index)?.to_owned(),
        token: m.token,
        type_index,
        type_name: md.type_full_name(type_index)?,
        class: ClassRef {
            image: image.to_owned(),
            namespace,
            name,
        },
        is_static: m.is_static(),
        params,
        returns,
        runtime_params,
        runtime_returns,
        param_is_ref,
    })
}

fn field_desc_of(model: &GameModel, f: &crate::model::FieldInfo) -> Result<FieldDesc, GameError> {
    let ty = model.il2cpp_type(f.type_index)?;
    let def = model.type_definition_of(&ty)?;
    let enum_type_index = match def {
        Some(d) if model.metadata().type_definition(d)?.is_enum() => Some(d),
        _ => None,
    };
    let value_type = model
        .runtime_type_name_by_index(f.type_index)
        .unwrap_or_else(|_| f.type_name.clone());
    Ok(FieldDesc {
        name: f.name.clone(),
        type_name: f.type_name.clone(),
        value_type,
        type_index: f.type_index,
        enum_type_index,
        is_static: f.is_static,
        is_const: f.is_const,
        offset: f.offset.and_then(|o| u32::try_from(o).ok()),
    })
}

fn is_stack_reg(r: Register) -> bool {
    matches!(r, Register::RSP | Register::RBP)
}

fn extract_analysis(
    pe: &PeImage,
    model: &GameModel,
    global_to_va: &HashMap<u32, u64>,
    va: u64,
    window_len: u64,
) -> Option<MethodAnalysis> {
    let rva = pe.va_to_rva(va).ok()?;
    let section = pe.section_for_rva(rva)?;
    let sec_len = if section.virtual_size == 0 {
        u64::from(section.raw_size)
    } else {
        u64::from(section.raw_size.min(section.virtual_size))
    };
    let avail = sec_len.checked_sub(u64::from(rva - section.virtual_address))?;
    let len = avail.min(window_len).min(CODE_WINDOW);
    if len == 0 {
        return None;
    }
    let code = pe.read_rva(rva, len, "方法代码").ok()?;
    let mut decoder = Decoder::with_ip(64, code, va, DecoderOptions::NONE);
    let mut insn = Instruction::default();
    let mut instructions = Vec::new();
    let mut calls = BTreeSet::new();
    let mut tail_jmps = BTreeSet::new();
    let mut targets = BTreeSet::new();
    let mut types = BTreeSet::new();
    let mut method_refs = BTreeSet::new();
    let mut literals = BTreeSet::new();
    let mut indirect_call = false;
    let mut indirect_jmp = false;
    let mut int3_run = 0usize;

    for _ in 0..MAX_INSTRUCTIONS {
        if !decoder.can_decode() {
            break;
        }
        decoder.decode_out(&mut insn);
        if insn.mnemonic() == Mnemonic::Int3 {
            int3_run += 1;
            if int3_run >= 4 {
                break;
            }
            continue;
        }
        int3_run = 0;
        let ip_rel = insn.is_ip_rel_memory_operand();
        let has_mem = insn.op0_kind() == OpKind::Memory || insn.op1_kind() == OpKind::Memory;
        let mem_base = if ip_rel || !has_mem {
            Register::None
        } else {
            insn.memory_base()
        };
        let mem_has_index = !ip_rel && has_mem && insn.memory_index() != Register::None;
        let mem_disp = if has_mem {
            insn.memory_displacement64() as i64
        } else {
            0
        };
        let mem_bytes = if has_mem {
            mem_size_bytes(insn.memory_size())
        } else {
            0
        };
        let op1_imm = insn.try_immediate(1).ok().map(|v| v as i64);
        let is_direct_branch = matches!(insn.mnemonic(), Mnemonic::Call | Mnemonic::Jmp)
            && insn.op0_kind() == OpKind::NearBranch64;
        let target = if is_direct_branch {
            insn.near_branch_target()
        } else {
            0
        };
        if is_direct_branch {
            targets.insert(target);
            if insn.mnemonic() == Mnemonic::Call {
                calls.insert(target);
            } else {
                tail_jmps.insert(target);
            }
        } else if insn.mnemonic() == Mnemonic::Call && insn.op0_kind() != OpKind::NearBranch64 {
            indirect_call = true;
        } else if insn.mnemonic() == Mnemonic::Jmp && insn.op0_kind() != OpKind::NearBranch64 {
            indirect_jmp = true;
        }

        let mut mref_target = None;
        if ip_rel {
            let addr = insn.ip_rel_memory_address();
            if let Ok(value) = pe.u64_at_va(addr, "引用槽")
                && let Some((usage, index)) = decode_usage(value)
            {
                match usage {
                    USAGE_TYPE_INFO | USAGE_IL2CPP_TYPE => {
                        if let Ok(tn) = model.type_name_by_index(index) {
                            types.insert(tn);
                        }
                    }
                    USAGE_METHOD_DEF => {
                        if let Some(mva) = global_to_va.get(&index) {
                            method_refs.insert(*mva);
                            mref_target = Some(*mva);
                        }
                    }
                    USAGE_STRING_LITERAL => {
                        literals.insert(index);
                    }
                    _ => {}
                }
            }
        }

        instructions.push(InsnSummary {
            mnemonic: insn.mnemonic(),
            op0_kind: insn.op0_kind(),
            op1_kind: insn.op1_kind(),
            mem_base,
            mem_has_index,
            mem_disp,
            mem_bytes,
            op0_reg: insn.op0_register(),
            op1_reg: insn.op1_register(),
            op1_imm,
            target,
            mref_target,
        });
        let _ = is_stack_reg;
    }

    Some(MethodAnalysis {
        va,
        instructions,
        calls,
        tail_jmps,
        targets,
        indirect_call,
        indirect_jmp,
        types,
        method_refs,
        literals,
    })
}

pub(crate) struct ManagedModelView<'a> {
    model: &'a GameModel,
    methods: Vec<MethodDesc>,
    by_va: HashMap<u64, Vec<usize>>,
    types: Vec<ClassDesc>,
    global_to_va: HashMap<u32, u64>,
    sorted_vas: Vec<u64>,
    fields_cache: RefCell<HashMap<u32, Vec<FieldDesc>>>,
    enum_cache: RefCell<HashMap<u32, Vec<EnumConstant>>>,
    analysis_cache: RefCell<HashMap<u64, Option<Rc<MethodAnalysis>>>>,
}

impl<'a> ManagedModelView<'a> {
    pub(crate) fn new(model: &'a GameModel) -> Result<Self, ManagedEntriesError> {
        let md = model.metadata();
        let mut methods = Vec::new();
        let mut global_to_va: HashMap<u32, u64> = HashMap::new();
        for image_name in IMAGES {
            let addresses = method_addresses(model, image_name)?;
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
            for t in start..start + image.type_count {
                for global in md.method_range(t)? {
                    let Some(&va) = addresses.get(&global) else {
                        continue;
                    };
                    global_to_va.entry(global).or_insert(va);
                    methods.push(method_desc_of(model, global, va, image_name)?);
                }
            }
        }
        let mut by_va: HashMap<u64, Vec<usize>> = HashMap::new();
        for (i, m) in methods.iter().enumerate() {
            by_va.entry(m.va).or_default().push(i);
        }
        let mut sorted_vas: Vec<u64> = by_va.keys().copied().collect();
        sorted_vas.sort_unstable();

        let mut types = Vec::new();
        for idx in 0..model.type_count() {
            let Ok(ti) = model.type_info(idx) else {
                continue;
            };
            let nested = md.declaring_type_of(idx).is_some();
            types.push(ClassDesc {
                type_index: idx,
                class: ClassRef {
                    image: ti.image.unwrap_or_default(),
                    namespace: ti.namespace,
                    name: ti.name,
                },
                full_name: ti.full_name,
                is_enum: ti.is_enum,
                is_value_type: ti.is_value_type,
                is_interface: ti.is_interface,
                is_generic: ti.is_generic,
                nested,
            });
        }
        Ok(Self {
            model,
            methods,
            by_va,
            types,
            global_to_va,
            sorted_vas,
            fields_cache: RefCell::new(HashMap::new()),
            enum_cache: RefCell::new(HashMap::new()),
            analysis_cache: RefCell::new(HashMap::new()),
        })
    }

    fn window_len(&self, va: u64) -> u64 {
        let mut len = CODE_WINDOW;
        let pos = self.sorted_vas.partition_point(|v| *v <= va);
        if let Some(&next) = self.sorted_vas.get(pos)
            && next > va
            && next - va <= CODE_WINDOW
        {
            len = next - va;
        }
        len
    }
}

impl ManagedView for ManagedModelView<'_> {
    fn methods(&self) -> &[MethodDesc] {
        &self.methods
    }

    fn methods_at(&self, va: u64) -> Vec<&MethodDesc> {
        self.by_va
            .get(&va)
            .into_iter()
            .flatten()
            .map(|&i| &self.methods[i])
            .collect()
    }

    fn analysis(&self, va: u64) -> Option<Rc<MethodAnalysis>> {
        let cached = { self.analysis_cache.borrow().get(&va).cloned() };
        if let Some(v) = cached {
            return v;
        }
        let len = self.window_len(va);
        let built =
            extract_analysis(self.model.pe(), self.model, &self.global_to_va, va, len).map(Rc::new);
        self.analysis_cache.borrow_mut().insert(va, built.clone());
        built
    }

    fn types(&self) -> &[ClassDesc] {
        &self.types
    }

    fn fields(&self, type_index: u32) -> Vec<FieldDesc> {
        if let Some(c) = { self.fields_cache.borrow().get(&type_index).cloned() } {
            return c;
        }
        let out: Vec<FieldDesc> = self
            .model
            .fields(type_index)
            .map(|fs| {
                fs.iter()
                    .filter_map(|f| field_desc_of(self.model, f).ok())
                    .collect()
            })
            .unwrap_or_default();
        self.fields_cache
            .borrow_mut()
            .insert(type_index, out.clone());
        out
    }

    fn enum_constants(&self, type_index: u32) -> Vec<EnumConstant> {
        if let Some(c) = { self.enum_cache.borrow().get(&type_index).cloned() } {
            return c;
        }
        let out = self.model.enum_constants(type_index).unwrap_or_default();
        self.enum_cache.borrow_mut().insert(type_index, out.clone());
        out
    }

    fn entry_window(&self, va: u64) -> Result<EntryWindow, ManagedEntriesError> {
        let pe = self.model.pe();
        let rva = pe.va_to_rva(va)?;
        let window = pe
            .read_rva(rva, CODE_DIGEST_LEN as u64, "入口代码")?
            .to_vec();
        let relocated = pe.relocation_overlaps(rva, CODE_DIGEST_LEN as u32)?;
        Ok(EntryWindow {
            rva,
            window,
            relocated,
        })
    }
}

#[cfg(test)]
mod tests;
