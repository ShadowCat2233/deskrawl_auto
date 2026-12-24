//! IL2CPP 运行时结构（`docs/game-spec.md` 第 3.2 节）。
//!
//! - 运行时结构偏移不硬编码：IL2CPP 公开的嵌入 API（`il2cpp_class_get_name`、
//!   `il2cpp_field_get_offset` 等）由 `GameAssembly.dll` 导出，其中简单的取值函数只有一条
//!   “从第一个参数加位移处读取”的指令。这里用 iced-x86 反汇编这些导出函数取得位移。
//! - 逻辑类型的运行时类对象通过“类型信息元数据引用槽”定位：IL2CPP 生成代码为每个被引用的类
//!   保留一个全局槽，文件中保存编码值 `(1 << 29) | (类型表索引 << 1) | 1`，运行时首次使用后
//!   被替换为指向类对象的指针（最低位为 0）。
//! - 定位到的类对象必须与 metadata/M3a 布局逐项一致（类型名、命名空间、token、实例大小、
//!   字段名与偏移），否则报 [`GameError::RuntimeTypeMismatch`]。

use std::collections::BTreeMap;

use iced_x86::{Decoder, DecoderOptions, Instruction, MemorySize, Mnemonic, OpKind, Register};

use crate::error::GameError;
use crate::identify::{LogicalKey, LogicalTypes};
use crate::model::{GameModel, OBJECT_HEADER_SIZE};
use crate::pe::PeImage;
use crate::process::{MemoryReader, read_bytes, read_c_string, read_u16, read_u32, read_u64};

/// 类型信息引用槽编码中的种类值（`kIl2CppMetadataUsageTypeInfo`）。
const USAGE_TYPE_INFO: u64 = 1;
const MAX_THUNK_DEPTH: usize = 4;
const GETTER_WINDOW: u64 = 64;
const ITERATOR_WINDOW: u64 = 0x200;
const MAX_ITERATOR_INSTRUCTIONS: usize = 96;
const MAX_NAME: usize = 1024;
const MAX_FIELDS: u16 = 4096;
const MAX_PARENT_DEPTH: usize = 32;

/// 运行时结构中用到的偏移，全部由导出函数推导。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeOffsets {
    /// 对象头中类指针的偏移（`il2cpp_object_get_class`）。
    pub object_class: u64,
    /// 类名指针（`il2cpp_class_get_name`）。
    pub class_name: u64,
    /// 命名空间指针（`il2cpp_class_get_namespace`）。
    pub class_namespace: u64,
    /// 数组元素类（`il2cpp_class_get_element_class`）。
    pub class_element_class: u64,
    /// 父类（`il2cpp_class_get_parent`）。
    pub class_parent: u64,
    /// 字段数组指针（`il2cpp_class_get_fields`）。
    pub class_fields: u64,
    /// 字段数（`il2cpp_class_num_fields`，16 位）。
    pub class_field_count: u64,
    /// 静态字段区指针（`il2cpp_class_get_static_field_data`）。
    pub class_static_fields: u64,
    /// 类型 token（`il2cpp_class_get_type_token`）。
    pub class_token: u64,
    /// 实例大小（`il2cpp_class_instance_size`）。
    pub class_instance_size: u64,
    /// 数组类的元素大小（`il2cpp_array_element_size`）。
    pub class_element_size: u64,
    /// 字段记录的大小（`il2cpp_class_get_fields` 的迭代步长）。
    pub field_stride: u64,
    /// 字段名指针（`il2cpp_field_get_name`）。
    pub field_name: u64,
    /// 字段所属类（`il2cpp_field_get_parent`）。
    pub field_parent: u64,
    /// 字段偏移（`il2cpp_field_get_offset`，32 位有符号）。
    pub field_offset: u64,
    /// 数组长度（`il2cpp_array_length`）。
    pub array_length: u64,
    /// 数组数据起点（`il2cpp_array_object_header_size`）。
    pub array_data: u64,
    /// 字符串长度（`il2cpp_string_length`）。
    pub string_length: u64,
    /// 字符串 UTF-16 数据起点（`il2cpp_string_chars`）。
    pub string_chars: u64,
}

/// 简单导出函数的形式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Getter {
    /// `op reg, [rcx + disp]; ret`（mov/movzx/movsxd/lea）。
    Field(u64),
    /// `mov eax, imm; ret`。
    Constant(u64),
}

fn decode_all(code: &[u8], ip: u64, limit: usize) -> Vec<Instruction> {
    let mut decoder = Decoder::with_ip(64, code, ip, DecoderOptions::NONE);
    let mut out = Vec::new();
    while decoder.can_decode() && out.len() < limit {
        let instruction = decoder.decode();
        if instruction.is_invalid() {
            break;
        }
        out.push(instruction);
    }
    out
}

fn memory_operand(instruction: &Instruction) -> Option<u32> {
    (0..instruction.op_count()).find(|&i| instruction.op_kind(i) == OpKind::Memory)
}

/// 识别“读取第一个参数（rcx）加位移处的值并返回”的取值函数。
fn analyze_getter(code: &[u8], ip: u64) -> Option<Getter> {
    let instructions = decode_all(code, ip, 2);
    let [first, second] = instructions.as_slice() else {
        return None;
    };
    if second.mnemonic() != Mnemonic::Ret {
        return None;
    }
    match first.mnemonic() {
        Mnemonic::Mov | Mnemonic::Movzx | Mnemonic::Movsxd | Mnemonic::Lea => {
            if first.op0_kind() != OpKind::Register {
                return None;
            }
            if first.op1_kind() == OpKind::Immediate32 && first.mnemonic() == Mnemonic::Mov {
                return Some(Getter::Constant(u64::from(first.immediate32())));
            }
            if memory_operand(first) != Some(1)
                || first.memory_base() != Register::RCX
                || first.memory_index() != Register::None
            {
                return None;
            }
            Some(Getter::Field(first.memory_displacement64()))
        }
        _ => None,
    }
}

/// 从映像中取 `rva` 起最多 `max` 字节的代码（不越过节末尾）。
fn code_at(pe: &PeImage, rva: u32, max: u64) -> Result<&[u8], GameError> {
    let section = pe
        .section_for_rva(rva)
        .ok_or_else(|| layout_error(format!("RVA 0x{rva:X} 不在任何节中")))?;
    let mapped = u64::from(section.raw_size.min(section.virtual_size));
    let available = (u64::from(section.virtual_address) + mapped).saturating_sub(u64::from(rva));
    pe.read_rva(rva, max.min(available), "导出函数代码")
}

/// 跟随开头的 `jmp rel` 跳板，返回函数真正的起点。
fn resolve_thunks(pe: &PeImage, mut rva: u32) -> Result<u32, GameError> {
    for _ in 0..MAX_THUNK_DEPTH {
        let ip = pe.image_base() + u64::from(rva);
        let code = code_at(pe, rva, 16)?;
        let first = decode_all(code, ip, 1);
        match first.first() {
            Some(i)
                if i.mnemonic() == Mnemonic::Jmp
                    && matches!(i.op0_kind(), OpKind::NearBranch64) =>
            {
                rva = pe.va_to_rva(i.near_branch_target())?;
            }
            _ => return Ok(rva),
        }
    }
    Err(layout_error(format!("RVA 0x{rva:X} 的跳板层数过多")))
}

struct Exports<'a> {
    pe: &'a PeImage,
    by_name: BTreeMap<String, u32>,
}

impl<'a> Exports<'a> {
    fn new(pe: &'a PeImage) -> Result<Self, GameError> {
        let by_name = pe
            .exports()?
            .into_iter()
            .filter(|e| e.forwarder.is_none())
            .filter_map(|e| e.name.map(|n| (n, e.rva)))
            .collect();
        Ok(Self { pe, by_name })
    }

    fn start(&self, name: &str) -> Result<(u32, &'a [u8]), GameError> {
        let rva = *self
            .by_name
            .get(name)
            .ok_or_else(|| layout_error(format!("GameAssembly.dll 没有导出 {name}")))?;
        let rva = resolve_thunks(self.pe, rva)?;
        Ok((rva, code_at(self.pe, rva, GETTER_WINDOW)?))
    }

    fn getter(&self, name: &str) -> Result<Getter, GameError> {
        let (rva, code) = self.start(name)?;
        analyze_getter(code, self.pe.image_base() + u64::from(rva))
            .ok_or_else(|| layout_error(format!("{name} 不是可识别的简单取值函数")))
    }

    fn field(&self, name: &str) -> Result<u64, GameError> {
        match self.getter(name)? {
            Getter::Field(disp) => Ok(disp),
            Getter::Constant(_) => Err(layout_error(format!("{name} 返回常量而不是字段"))),
        }
    }

    fn constant(&self, name: &str) -> Result<u64, GameError> {
        match self.getter(name)? {
            Getter::Constant(value) => Ok(value),
            Getter::Field(_) => Err(layout_error(format!("{name} 读取字段而不是返回常量"))),
        }
    }

    /// `il2cpp_class_get_fields(klass, iter)`：取得字段数组指针位移、字段数位移与迭代步长。
    fn field_iterator(&self) -> Result<(u64, u64, u64), GameError> {
        let name = "il2cpp_class_get_fields";
        let rva = *self
            .by_name
            .get(name)
            .ok_or_else(|| layout_error(format!("GameAssembly.dll 没有导出 {name}")))?;
        let rva = resolve_thunks(self.pe, rva)?;
        let code = code_at(self.pe, rva, ITERATOR_WINDOW)?;
        analyze_field_iterator(code, self.pe.image_base() + u64::from(rva))
            .ok_or_else(|| layout_error(format!("无法从 {name} 识别字段数组的位移与步长")))
    }
}

/// 在字段迭代函数中收集：非栈基址、非零位移的 64 位内存读取（字段数组指针）、16 位零扩展读取
/// （字段数）与左移立即数（步长的对数）。三者都必须唯一。
fn analyze_field_iterator(code: &[u8], ip: u64) -> Option<(u64, u64, u64)> {
    let mut pointers = std::collections::BTreeSet::new();
    let mut counts = std::collections::BTreeSet::new();
    let mut shifts = std::collections::BTreeSet::new();
    let mut seen_ret = false;
    for instruction in decode_all(code, ip, MAX_ITERATOR_INSTRUCTIONS) {
        match instruction.mnemonic() {
            Mnemonic::Ret => seen_ret = true,
            Mnemonic::Int3 if seen_ret => break,
            Mnemonic::Shl if instruction.op1_kind() == OpKind::Immediate8 => {
                shifts.insert(u64::from(instruction.immediate8()));
            }
            _ => {}
        }
        let Some(_) = memory_operand(&instruction) else {
            continue;
        };
        let base = instruction.memory_base();
        if matches!(
            base,
            Register::RSP | Register::RBP | Register::RIP | Register::None
        ) || instruction.memory_index() != Register::None
        {
            continue;
        }
        let disp = instruction.memory_displacement64();
        match (instruction.mnemonic(), instruction.memory_size()) {
            (Mnemonic::Movzx, MemorySize::UInt16) => {
                counts.insert(disp);
            }
            (Mnemonic::Mov | Mnemonic::Add, MemorySize::UInt64) if disp != 0 => {
                pointers.insert(disp);
            }
            _ => {}
        }
    }
    match (pointers.len(), counts.len(), shifts.len()) {
        (1, 1, 1) => {
            let shift = *shifts.first()?;
            let pointer = *pointers.first()?;
            let count = *counts.first()?;
            (shift < 8).then_some((pointer, count, 1u64 << shift))
        }
        _ => None,
    }
}

impl RuntimeOffsets {
    /// 反汇编 `GameAssembly.dll` 的导出函数推导全部偏移，并做一致性检查。
    pub fn derive(pe: &PeImage) -> Result<Self, GameError> {
        let exports = Exports::new(pe)?;
        let (class_fields, class_field_count, field_stride) = exports.field_iterator()?;
        let offsets = Self {
            object_class: exports.field("il2cpp_object_get_class")?,
            class_name: exports.field("il2cpp_class_get_name")?,
            class_namespace: exports.field("il2cpp_class_get_namespace")?,
            class_element_class: exports.field("il2cpp_class_get_element_class")?,
            class_parent: exports.field("il2cpp_class_get_parent")?,
            class_fields,
            class_field_count,
            class_static_fields: exports.field("il2cpp_class_get_static_field_data")?,
            class_token: exports.field("il2cpp_class_get_type_token")?,
            class_instance_size: exports.field("il2cpp_class_instance_size")?,
            class_element_size: exports.field("il2cpp_array_element_size")?,
            field_stride,
            field_name: exports.field("il2cpp_field_get_name")?,
            field_parent: exports.field("il2cpp_field_get_parent")?,
            field_offset: exports.field("il2cpp_field_get_offset")?,
            array_length: exports.field("il2cpp_array_length")?,
            array_data: exports.constant("il2cpp_array_object_header_size")?,
            string_length: exports.field("il2cpp_string_length")?,
            string_chars: exports.field("il2cpp_string_chars")?,
        };
        let num_fields = exports.field("il2cpp_class_num_fields")?;
        if num_fields != offsets.class_field_count {
            return Err(layout_error(format!(
                "il2cpp_class_num_fields 的位移 0x{num_fields:X} 与字段迭代函数中的 0x{:X} 不一致",
                offsets.class_field_count
            )));
        }
        offsets.check()?;
        Ok(offsets)
    }

    /// 基本合理性：位移在合理范围内、字段记录能容纳名称/所属类/偏移、对象头不小于两个指针。
    pub fn check(&self) -> Result<(), GameError> {
        const MAX_CLASS: u64 = 0x400;
        let class = [
            self.class_name,
            self.class_namespace,
            self.class_element_class,
            self.class_parent,
            self.class_fields,
            self.class_field_count,
            self.class_static_fields,
            self.class_token,
            self.class_instance_size,
            self.class_element_size,
        ];
        if class.iter().any(|&o| o >= MAX_CLASS) {
            return Err(layout_error("类结构位移超出合理范围".to_owned()));
        }
        if self.field_name + 8 > self.field_stride
            || self.field_parent + 8 > self.field_stride
            || self.field_offset + 4 > self.field_stride
        {
            return Err(layout_error(format!(
                "字段记录步长 {} 容纳不下名称、所属类与偏移",
                self.field_stride
            )));
        }
        if self.array_data < OBJECT_HEADER_SIZE as u64 + 8
            || self.array_length + 4 > self.array_data
            || self.string_chars < self.string_length + 4
        {
            return Err(layout_error("数组或字符串头部位移不合理".to_owned()));
        }
        Ok(())
    }
}

/// 运行时字段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeField {
    /// 字段名。
    pub name: String,
    /// 所属类地址。
    pub parent: u64,
    /// 偏移：实例字段为装箱对象内偏移，静态字段为静态区内偏移。
    pub offset: i32,
}

/// 运行时类对象中读取到的信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeClass {
    /// 类对象地址。
    pub address: u64,
    /// 类名。
    pub name: String,
    /// 命名空间。
    pub namespace: String,
    /// 类型 token。
    pub token: u32,
    /// 父类地址（0 表示没有）。
    pub parent: u64,
    /// 数组元素类地址（非数组类指向自身或为 0）。
    pub element_class: u64,
    /// 静态字段区地址（0 表示没有或尚未初始化）。
    pub static_fields: u64,
    /// 实例大小（引用类型含对象头，值类型为装箱大小）。
    pub instance_size: u32,
    /// 数组类的元素大小。
    pub element_size: u32,
    /// 字段表。
    pub fields: Vec<RuntimeField>,
}

impl RuntimeClass {
    /// 按名称查找字段。
    pub fn field(&self, name: &str) -> Option<&RuntimeField> {
        self.fields.iter().find(|f| f.name == name)
    }
}

fn utf8(bytes: Vec<u8>, what: &str) -> Result<String, GameError> {
    String::from_utf8(bytes).map_err(|_| GameError::InvalidObject {
        reason: format!("{what}不是有效的 UTF-8"),
    })
}

/// 读取一个运行时类对象（名称、命名空间、token、父类、静态区与字段表）。
pub fn read_class(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    address: u64,
) -> Result<RuntimeClass, GameError> {
    let name_ptr = read_u64(mem, address + offsets.class_name)?;
    let namespace_ptr = read_u64(mem, address + offsets.class_namespace)?;
    let name = utf8(read_c_string(mem, name_ptr, MAX_NAME)?, "类名")?;
    let namespace = utf8(read_c_string(mem, namespace_ptr, MAX_NAME)?, "命名空间")?;
    let field_count = read_u16(mem, address + offsets.class_field_count)?;
    if field_count > MAX_FIELDS {
        return Err(GameError::InvalidObject {
            reason: format!("类 {name} 的字段数 {field_count} 不合理"),
        });
    }
    let fields_ptr = read_u64(mem, address + offsets.class_fields)?;
    let mut fields = Vec::with_capacity(usize::from(field_count));
    if field_count > 0 {
        if fields_ptr == 0 {
            return Err(GameError::InvalidObject {
                reason: format!("类 {name} 的字段表尚未初始化"),
            });
        }
        let raw = read_bytes(
            mem,
            fields_ptr,
            u64::from(field_count) * offsets.field_stride,
        )?;
        for i in 0..u64::from(field_count) {
            let at = (i * offsets.field_stride) as usize;
            let qword = |off: u64| {
                let start = at + off as usize;
                let mut b = [0u8; 8];
                b.copy_from_slice(&raw[start..start + 8]);
                u64::from_le_bytes(b)
            };
            let offset_at = at + offsets.field_offset as usize;
            let mut b = [0u8; 4];
            b.copy_from_slice(&raw[offset_at..offset_at + 4]);
            fields.push(RuntimeField {
                name: utf8(
                    read_c_string(mem, qword(offsets.field_name), MAX_NAME)?,
                    "字段名",
                )?,
                parent: qword(offsets.field_parent),
                offset: i32::from_le_bytes(b),
            });
        }
    }
    Ok(RuntimeClass {
        address,
        name,
        namespace,
        token: read_u32(mem, address + offsets.class_token)?,
        parent: read_u64(mem, address + offsets.class_parent)?,
        element_class: read_u64(mem, address + offsets.class_element_class)?,
        static_fields: read_u64(mem, address + offsets.class_static_fields)?,
        instance_size: read_u32(mem, address + offsets.class_instance_size)?,
        element_size: read_u32(mem, address + offsets.class_element_size)?,
        fields,
    })
}

/// metadata/M3a 中的一个字段（用于核对）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedField {
    /// 字段名。
    pub name: String,
    /// M3a 偏移（值类型实例字段为未装箱偏移）。
    pub offset: Option<i32>,
    /// 是否静态。
    pub is_static: bool,
    /// 是否常量。
    pub is_const: bool,
}

/// metadata/M3a 中的一个逻辑类型（用于核对运行时类）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedClass {
    /// 逻辑键。
    pub key: LogicalKey,
    /// 命名空间。
    pub namespace: String,
    /// 类型名。
    pub name: String,
    /// 类型 token。
    pub token: u32,
    /// 是否值类型。
    pub is_value_type: bool,
    /// M3a 实例大小（引用类型含对象头，值类型为装箱大小）。
    pub instance_size: Option<u32>,
    /// 按声明顺序的全部字段（含常量）。
    pub fields: Vec<ExpectedField>,
}

impl ExpectedClass {
    /// 从 M3a 模型取得逻辑类型的期望值。
    pub fn from_model(model: &GameModel, key: LogicalKey, index: u32) -> Result<Self, GameError> {
        let info = model.type_info(index)?;
        let fields = model
            .fields(index)?
            .into_iter()
            .map(|f| ExpectedField {
                name: f.name,
                offset: f.offset,
                is_static: f.is_static,
                is_const: f.is_const,
            })
            .collect();
        Ok(Self {
            key,
            namespace: info.namespace,
            name: info.name,
            token: info.token,
            is_value_type: info.is_value_type,
            instance_size: info.instance_size,
            fields,
        })
    }

    /// 全名。
    pub fn full_name(&self) -> String {
        if self.namespace.is_empty() {
            self.name.clone()
        } else {
            format!("{}.{}", self.namespace, self.name)
        }
    }

    /// 名称、命名空间与 token 是否相同（用于在父类链中寻找该类型）。
    pub fn names(&self, class: &RuntimeClass) -> bool {
        class.name == self.name && class.namespace == self.namespace && class.token == self.token
    }

    /// 按名称取得实例字段的 M3a 偏移。
    pub fn instance_offset(&self, name: &str) -> Option<i32> {
        self.fields
            .iter()
            .find(|f| f.name == name && !f.is_static && !f.is_const)
            .and_then(|f| f.offset)
    }

    /// 逐项核对运行时类：类型名、命名空间、token、实例大小、字段数，以及每个字段的名称、
    /// 所属类与偏移（值类型实例字段的运行时偏移含对象头；常量与线程静态字段不比较偏移）。
    pub fn verify(&self, class: &RuntimeClass) -> Result<(), GameError> {
        let fail = |reason: String| GameError::RuntimeTypeMismatch {
            key: self.key.as_str(),
            type_name: self.full_name(),
            reason,
        };
        if class.name != self.name || class.namespace != self.namespace {
            let actual = if class.namespace.is_empty() {
                class.name.clone()
            } else {
                format!("{}.{}", class.namespace, class.name)
            };
            return Err(fail(format!("运行时类名为 {actual}")));
        }
        if class.token != self.token {
            return Err(fail(format!(
                "token 为 0x{:08X}，应为 0x{:08X}",
                class.token, self.token
            )));
        }
        if let Some(size) = self.instance_size
            && class.instance_size != size
        {
            return Err(fail(format!(
                "实例大小为 {}，应为 {size}",
                class.instance_size
            )));
        }
        if class.fields.len() != self.fields.len() {
            return Err(fail(format!(
                "运行时有 {} 个字段，metadata 有 {} 个",
                class.fields.len(),
                self.fields.len()
            )));
        }
        for (i, (actual, expected)) in class.fields.iter().zip(&self.fields).enumerate() {
            if actual.name != expected.name {
                return Err(fail(format!(
                    "第 {i} 个字段名为 {}，应为 {}",
                    actual.name, expected.name
                )));
            }
            if actual.parent != class.address {
                return Err(fail(format!("字段 {} 的所属类指针不指向该类", actual.name)));
            }
            if expected.is_const {
                continue;
            }
            let Some(offset) = expected.offset else {
                return Err(fail(format!(
                    "字段 {} 在 M3a 布局中没有偏移",
                    expected.name
                )));
            };
            if expected.is_static && offset < 0 {
                continue;
            }
            let runtime = if !expected.is_static && self.is_value_type {
                offset + OBJECT_HEADER_SIZE
            } else {
                offset
            };
            if actual.offset != runtime {
                return Err(fail(format!(
                    "字段 {} 的运行时偏移为 {}，按 M3a 布局应为 {runtime}",
                    actual.name, actual.offset
                )));
            }
        }
        Ok(())
    }
}

/// 在类及其父类链中寻找名称与 token 符合 `expected` 的类。
pub fn find_in_hierarchy(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &RuntimeOffsets,
    class: u64,
    expected: &ExpectedClass,
) -> Result<Option<RuntimeClass>, GameError> {
    let mut current = class;
    for _ in 0..MAX_PARENT_DEPTH {
        if current == 0 {
            return Ok(None);
        }
        let runtime = read_class(mem, offsets, current)?;
        if expected.names(&runtime) {
            return Ok(Some(runtime));
        }
        current = runtime.parent;
    }
    Ok(None)
}

/// 类型信息引用槽的编码值。
pub fn type_info_usage(type_index: u32) -> u64 {
    (USAGE_TYPE_INFO << 29) | (u64::from(type_index) << 1) | 1
}

/// 在可写数据节中找出每个逻辑类型的类型信息引用槽（RVA）。
pub fn type_info_slots(
    pe: &PeImage,
    model: &GameModel,
    logical: &LogicalTypes,
) -> Result<BTreeMap<LogicalKey, Vec<u32>>, GameError> {
    let indices: Vec<u32> = logical.iter().map(|(_, index)| index).collect();
    let mut by_index = type_info_slots_for(pe, model, &indices)?;
    Ok(logical
        .iter()
        .filter_map(|(key, index)| by_index.remove(&index).map(|rvas| (key, rvas)))
        .collect())
}

/// 在可写数据节中找出每个类型定义的类型信息引用槽（RVA），以类型定义索引为键。
pub fn type_info_slots_for(
    pe: &PeImage,
    model: &GameModel,
    indices: &[u32],
) -> Result<BTreeMap<u32, Vec<u32>>, GameError> {
    let mut wanted = BTreeMap::new();
    for &index in indices {
        if let Some(byval) = model.metadata().type_definition(index)?.byval_type {
            wanted.insert(type_info_usage(byval), index);
        }
    }
    let mut out: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for section in pe
        .sections()
        .iter()
        .filter(|s| s.is_writable() && s.is_initialized_data())
    {
        let len = u64::from(section.raw_size.min(section.virtual_size));
        let data = pe.read_rva(section.virtual_address, len, "数据节")?;
        for (i, chunk) in data.as_chunks::<8>().0.iter().enumerate() {
            if let Some(&index) = wanted.get(&u64::from_le_bytes(*chunk)) {
                out.entry(index)
                    .or_default()
                    .push(section.virtual_address + 8 * i as u32);
            }
        }
    }
    Ok(out)
}

fn layout_error(reason: String) -> GameError {
    GameError::RuntimeLayout { reason }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::process::tests::FakeMemory;

    #[test]
    fn recognizes_simple_getters() {
        let ip = 0x1_8000_1000;
        // mov rax,[rcx+10h]; ret
        assert_eq!(
            analyze_getter(&[0x48, 0x8B, 0x41, 0x10, 0xC3], ip),
            Some(Getter::Field(0x10))
        );
        // mov rax,[rcx]; ret
        assert_eq!(
            analyze_getter(&[0x48, 0x8B, 0x01, 0xC3], ip),
            Some(Getter::Field(0))
        );
        // movzx eax,word ptr [rcx+124h]; ret
        assert_eq!(
            analyze_getter(&[0x0F, 0xB7, 0x81, 0x24, 0x01, 0, 0, 0xC3], ip),
            Some(Getter::Field(0x124))
        );
        // movsxd rax,dword ptr [rcx+18h]; ret
        assert_eq!(
            analyze_getter(&[0x48, 0x63, 0x41, 0x18, 0xC3], ip),
            Some(Getter::Field(0x18))
        );
        // lea rax,[rcx+14h]; ret
        assert_eq!(
            analyze_getter(&[0x48, 0x8D, 0x41, 0x14, 0xC3], ip),
            Some(Getter::Field(0x14))
        );
        // mov eax,20h; ret
        assert_eq!(
            analyze_getter(&[0xB8, 0x20, 0, 0, 0, 0xC3], ip),
            Some(Getter::Constant(0x20))
        );
        // mov rax,[rdx+10h]; ret —— 不是第一个参数
        assert_eq!(analyze_getter(&[0x48, 0x8B, 0x42, 0x10, 0xC3], ip), None);
        // 没有紧跟 ret
        assert_eq!(
            analyze_getter(&[0x48, 0x8B, 0x41, 0x10, 0x90, 0xC3], ip),
            None
        );
    }

    /// 字段迭代函数的典型实现：首次返回 klass->fields，之后按 32 字节步长前进，
    /// 越过 klass->fields + field_count 时返回空。
    pub(crate) const FIELD_ITERATOR: &[u8] = &[
        0x48, 0x89, 0x5C, 0x24, 0x08, // mov [rsp+8],rbx
        0x57, // push rdi
        0x48, 0x83, 0xEC, 0x20, // sub rsp,20h
        0x48, 0x8B, 0xFA, // mov rdi,rdx
        0x48, 0x8B, 0xD9, // mov rbx,rcx
        0x48, 0x83, 0x3A, 0x00, // cmp qword ptr [rdx],0
        0x75, 0x15, // jne next
        0x66, 0x83, 0xBB, 0x24, 0x01, 0x00, 0x00, 0x00, // cmp word ptr [rbx+124h],0
        0x48, 0x8B, 0x83, 0x80, 0x00, 0x00, 0x00, // mov rax,[rbx+80h]
        0x48, 0x89, 0x07, // mov [rdi],rax
        0x48, 0x83, 0xC4, 0x20, // add rsp,20h
        0x5F, // pop rdi
        0xC3, // ret
        0x0F, 0xB7, 0x89, 0x24, 0x01, 0x00, 0x00, // next: movzx ecx,word ptr [rcx+124h]
        0x48, 0x8B, 0x02, // mov rax,[rdx]
        0x48, 0xC1, 0xE1, 0x05, // shl rcx,5
        0x48, 0x83, 0xC0, 0x20, // add rax,20h
        0x48, 0x03, 0x8B, 0x80, 0x00, 0x00, 0x00, // add rcx,[rbx+80h]
        0x48, 0x8B, 0x5C, 0x24, 0x30, // mov rbx,[rsp+30h]
        0xC3, // ret
        0xCC, 0xCC, 0x48, 0x8B, 0x81, 0x99, 0x09, 0, 0, // 填充之后的无关代码
    ];

    #[test]
    fn recognizes_field_iterator() {
        assert_eq!(
            analyze_field_iterator(FIELD_ITERATOR, 0x1_8000_2000),
            Some((0x80, 0x124, 32))
        );
        let mut two_pointers = FIELD_ITERATOR.to_vec();
        // 把第二次读取 [rbx+80h] 改成 [rbx+88h]，字段数组位移不再唯一。
        let at = two_pointers
            .windows(7)
            .rposition(|w| w == [0x48, 0x03, 0x8B, 0x80, 0x00, 0x00, 0x00])
            .unwrap();
        two_pointers[at + 3] = 0x88;
        assert_eq!(analyze_field_iterator(&two_pointers, 0x1_8000_2000), None);
    }

    pub(crate) fn offsets() -> RuntimeOffsets {
        RuntimeOffsets {
            object_class: 0,
            class_name: 0x10,
            class_namespace: 0x18,
            class_element_class: 0x40,
            class_parent: 0x58,
            class_fields: 0x80,
            class_field_count: 0x124,
            class_static_fields: 0xB8,
            class_token: 0x11C,
            class_instance_size: 0xF8,
            class_element_size: 0x104,
            field_stride: 32,
            field_name: 0,
            field_parent: 0x10,
            field_offset: 0x18,
            array_length: 0x18,
            array_data: 0x20,
            string_length: 0x10,
            string_chars: 0x14,
        }
    }

    #[test]
    fn offsets_sanity_check() {
        assert!(offsets().check().is_ok());
        let mut bad = offsets();
        bad.field_stride = 16;
        assert!(matches!(bad.check(), Err(GameError::RuntimeLayout { .. })));
        let mut bad = offsets();
        bad.class_fields = 0x1000;
        assert!(bad.check().is_err());
    }

    /// 在模拟内存中构造一个运行时类对象，返回其地址。字段为 `(名称, 偏移)`。
    #[derive(Default)]
    pub(crate) struct ClassSpec<'a> {
        pub name: &'a str,
        pub namespace: &'a str,
        pub token: u32,
        pub instance_size: u32,
        pub parent: u64,
        pub element_class: u64,
        pub element_size: u32,
        pub static_fields: u64,
        pub fields: &'a [(&'a str, i32)],
    }

    pub(crate) fn build_class(mem: &FakeMemory, address: u64, spec: &ClassSpec<'_>) {
        let o = offsets();
        let strings = address + 0x1000;
        let fields_at = address + 0x2000;
        let mut class = vec![0u8; 0x200];
        let mut text = Vec::new();
        let put_string = |text: &mut Vec<u8>, s: &str| -> u64 {
            let at = strings + text.len() as u64;
            text.extend_from_slice(s.as_bytes());
            text.push(0);
            at
        };
        let name = put_string(&mut text, spec.name);
        let namespace = put_string(&mut text, spec.namespace);
        let put = |buf: &mut Vec<u8>, at: u64, bytes: &[u8]| {
            let at = at as usize;
            buf[at..at + bytes.len()].copy_from_slice(bytes);
        };
        put(&mut class, o.class_name, &name.to_le_bytes());
        put(&mut class, o.class_namespace, &namespace.to_le_bytes());
        put(&mut class, o.class_parent, &spec.parent.to_le_bytes());
        put(
            &mut class,
            o.class_element_class,
            &spec.element_class.to_le_bytes(),
        );
        put(
            &mut class,
            o.class_static_fields,
            &spec.static_fields.to_le_bytes(),
        );
        put(&mut class, o.class_token, &spec.token.to_le_bytes());
        put(
            &mut class,
            o.class_instance_size,
            &spec.instance_size.to_le_bytes(),
        );
        put(
            &mut class,
            o.class_element_size,
            &spec.element_size.to_le_bytes(),
        );
        put(&mut class, o.class_fields, &fields_at.to_le_bytes());
        put(
            &mut class,
            o.class_field_count,
            &(spec.fields.len() as u16).to_le_bytes(),
        );
        let mut fields = vec![0u8; spec.fields.len() * o.field_stride as usize + 8];
        for (i, (field, offset)) in spec.fields.iter().enumerate() {
            let at = i as u64 * o.field_stride;
            let name = put_string(&mut text, field);
            put(&mut fields, at + o.field_name, &name.to_le_bytes());
            put(&mut fields, at + o.field_parent, &address.to_le_bytes());
            put(&mut fields, at + o.field_offset, &offset.to_le_bytes());
        }
        text.resize(text.len() + 64, 0);
        mem.map(address, class);
        mem.map(strings, text);
        mem.map(fields_at, fields);
    }

    pub(crate) fn expected(key: LogicalKey, name: &str, fields: &[(&str, i32)]) -> ExpectedClass {
        ExpectedClass {
            key,
            namespace: String::new(),
            name: name.to_owned(),
            token: 0x0200_0001,
            is_value_type: false,
            instance_size: None,
            fields: fields
                .iter()
                .map(|(n, o)| ExpectedField {
                    name: (*n).to_owned(),
                    offset: Some(*o),
                    is_static: false,
                    is_const: false,
                })
                .collect(),
        }
    }

    #[test]
    fn reads_and_verifies_class() {
        let mem = FakeMemory::default();
        let address = 0x50_0000;
        build_class(
            &mem,
            address,
            &ClassSpec {
                name: "InventorySlot",
                token: 0x0200_0001,
                instance_size: 48,
                fields: &[("Item", 16), ("Count", 24)],
                ..ClassSpec::default()
            },
        );
        let class = read_class(&mem, &offsets(), address).unwrap();
        assert_eq!(class.name, "InventorySlot");
        assert_eq!(class.fields.len(), 2);
        assert_eq!(class.field("Count").unwrap().offset, 24);

        let good = expected(
            LogicalKey::Slot,
            "InventorySlot",
            &[("Item", 16), ("Count", 24)],
        );
        good.verify(&class).unwrap();

        let renamed = expected(
            LogicalKey::Slot,
            "OtherSlot",
            &[("Item", 16), ("Count", 24)],
        );
        assert!(matches!(
            renamed.verify(&class),
            Err(GameError::RuntimeTypeMismatch { key: "slot", .. })
        ));
        let moved = expected(
            LogicalKey::Slot,
            "InventorySlot",
            &[("Item", 16), ("Count", 28)],
        );
        let err = moved.verify(&class).unwrap_err();
        assert!(err.to_string().contains("Count"), "{err}");
        let missing = expected(LogicalKey::Slot, "InventorySlot", &[("Item", 16)]);
        assert!(missing.verify(&class).is_err());
        let mut value_type = good.clone();
        value_type.is_value_type = true;
        assert!(value_type.verify(&class).is_err());
        let mut sized = good.clone();
        sized.instance_size = Some(56);
        assert!(sized.verify(&class).is_err());
    }

    #[test]
    fn usage_encoding_matches_runtime_convention() {
        let encoded = type_info_usage(0x5FCA);
        assert_eq!(encoded & 1, 1);
        assert_eq!(encoded >> 29, USAGE_TYPE_INFO);
        assert_eq!((encoded & 0x1FFF_FFFE) >> 1, 0x5FCA);
    }
}
