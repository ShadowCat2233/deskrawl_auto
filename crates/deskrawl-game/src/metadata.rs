//! IL2CPP `global-metadata.dat` 解析（只支持版本 39，即 Unity 6000.3 系列）。
//!
//! 结构依据公开资料整理：Unity IL2CPP 运行时的 metadata 头文件说明，以及 MIT 许可的
//! Cpp2IL（LibCpp2IL）文档与源码中对 v38/v39 的说明（只参考格式，未复制代码）。
//! v38 起头部每节为 `(offset, size, count)` 三元组，部分索引按元素数量使用 1/2/4 字节宽度；
//! v39 把参数索引也改为可变宽度。解析时用每节 `size == count × 记录大小` 校验推导出的宽度，
//! 任何不一致都报错而不是猜测。

use std::collections::HashMap;
use std::fs;
use std::ops::Range;
use std::path::Path;

use crate::bytes::{Cursor, cstr_at, slice, u32_at};
use crate::error::{GameError, io_error};

/// metadata 魔数。
pub const METADATA_MAGIC: u32 = 0xFAB1_1BAF;
/// 唯一经过验证的 metadata 版本。
pub const SUPPORTED_METADATA_VERSION: i32 = 39;

const SECTION_COUNT: usize = 31;
const HEADER_SIZE: u64 = 8 + 12 * SECTION_COUNT as u64;

mod section {
    pub const STRING_LITERALS: usize = 0;
    pub const STRING_LITERAL_DATA: usize = 1;
    pub const STRINGS: usize = 2;
    pub const EVENTS: usize = 3;
    pub const PROPERTIES: usize = 4;
    pub const METHODS: usize = 5;
    pub const PARAMETER_DEFAULT_VALUES: usize = 6;
    pub const FIELD_DEFAULT_VALUES: usize = 7;
    pub const DEFAULT_VALUE_DATA: usize = 8;
    pub const FIELD_MARSHALED_SIZES: usize = 9;
    pub const PARAMETERS: usize = 10;
    pub const FIELDS: usize = 11;
    pub const GENERIC_PARAMETERS: usize = 12;
    pub const GENERIC_PARAMETER_CONSTRAINTS: usize = 13;
    pub const GENERIC_CONTAINERS: usize = 14;
    pub const NESTED_TYPES: usize = 15;
    pub const INTERFACES: usize = 16;
    pub const VTABLE_METHODS: usize = 17;
    pub const INTERFACE_OFFSETS: usize = 18;
    pub const TYPE_DEFINITIONS: usize = 19;
    pub const IMAGES: usize = 20;
    pub const ASSEMBLIES: usize = 21;
    pub const FIELD_REFS: usize = 22;
    pub const REFERENCED_ASSEMBLIES: usize = 23;
    pub const ATTRIBUTE_DATA_RANGE: usize = 25;
    pub const UNRESOLVED_CALL_TYPES: usize = 26;
    pub const UNRESOLVED_CALL_RANGES: usize = 27;
    pub const EXPORTED_TYPES: usize = 30;
}

/// IL2CPP 类型元素种类（`Il2CppTypeEnum`），数值与 ECMA-335 一致。
pub mod element {
    /// `void`
    pub const VOID: u8 = 0x01;
    /// `bool`
    pub const BOOLEAN: u8 = 0x02;
    /// `char`
    pub const CHAR: u8 = 0x03;
    /// `sbyte`
    pub const I1: u8 = 0x04;
    /// `byte`
    pub const U1: u8 = 0x05;
    /// `short`
    pub const I2: u8 = 0x06;
    /// `ushort`
    pub const U2: u8 = 0x07;
    /// `int`
    pub const I4: u8 = 0x08;
    /// `uint`
    pub const U4: u8 = 0x09;
    /// `long`
    pub const I8: u8 = 0x0A;
    /// `ulong`
    pub const U8: u8 = 0x0B;
    /// `float`
    pub const R4: u8 = 0x0C;
    /// `double`
    pub const R8: u8 = 0x0D;
    /// `string`
    pub const STRING: u8 = 0x0E;
    /// 指针
    pub const PTR: u8 = 0x0F;
    /// 值类型
    pub const VALUETYPE: u8 = 0x11;
    /// 引用类型
    pub const CLASS: u8 = 0x12;
    /// 泛型类型参数
    pub const VAR: u8 = 0x13;
    /// 多维数组
    pub const ARRAY: u8 = 0x14;
    /// 泛型实例
    pub const GENERICINST: u8 = 0x15;
    /// `TypedReference`
    pub const TYPEDBYREF: u8 = 0x16;
    /// `nint`
    pub const I: u8 = 0x18;
    /// `nuint`
    pub const U: u8 = 0x19;
    /// 函数指针
    pub const FNPTR: u8 = 0x1B;
    /// `object`
    pub const OBJECT: u8 = 0x1C;
    /// 一维数组
    pub const SZARRAY: u8 = 0x1D;
    /// 泛型方法参数
    pub const MVAR: u8 = 0x1E;
}

#[derive(Debug, Clone, Copy, Default)]
struct SectionHeader {
    offset: u32,
    size: u32,
    count: u32,
}

/// 可变宽度索引的字节数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexWidths {
    /// `TypeIndex`（指向 GameAssembly.dll 中的类型表）。
    pub type_index: u8,
    /// `TypeDefinitionIndex`。
    pub type_definition: u8,
    /// `GenericContainerIndex`。
    pub generic_container: u8,
    /// `ParameterIndex`。
    pub parameter: u8,
}

fn width_for_count(count: u32) -> u8 {
    if count <= u32::from(u8::MAX) {
        1
    } else if count <= u32::from(u16::MAX) {
        2
    } else {
        4
    }
}

/// 类型定义（`Il2CppTypeDefinition`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeDefinition {
    /// 名称字符串索引。
    pub name_index: u32,
    /// 命名空间字符串索引。
    pub namespace_index: u32,
    /// 按值引用本类型的类型表索引。
    pub byval_type: Option<u32>,
    /// 外层类型的类型表索引。
    pub declaring_type: Option<u32>,
    /// 基类的类型表索引。
    pub parent: Option<u32>,
    /// 泛型容器索引。
    pub generic_container: Option<u32>,
    /// `TypeAttributes`。
    pub flags: u32,
    /// 第一个字段的全局索引。
    pub field_start: Option<u32>,
    /// 第一个方法的全局索引。
    pub method_start: Option<u32>,
    /// 第一个事件的全局索引。
    pub event_start: Option<u32>,
    /// 第一个属性的全局索引。
    pub property_start: Option<u32>,
    /// 嵌套类型列表起点。
    pub nested_types_start: Option<u32>,
    /// 接口列表起点。
    pub interfaces_start: Option<u32>,
    /// 虚表起点。
    pub vtable_start: Option<u32>,
    /// 接口偏移列表起点。
    pub interface_offsets_start: Option<u32>,
    /// 方法数。
    pub method_count: u16,
    /// 属性数。
    pub property_count: u16,
    /// 字段数。
    pub field_count: u16,
    /// 事件数。
    pub event_count: u16,
    /// 嵌套类型数。
    pub nested_type_count: u16,
    /// 虚表项数。
    pub vtable_count: u16,
    /// 接口数。
    pub interfaces_count: u16,
    /// 接口偏移数。
    pub interface_offsets_count: u16,
    /// 布尔属性位域（bit0 值类型，bit1 枚举）。
    pub bitfield: u32,
    /// 元数据 token。
    pub token: u32,
}

const TYPE_ATTRIBUTE_INTERFACE: u32 = 0x20;
const TYPE_ATTRIBUTE_LAYOUT_MASK: u32 = 0x18;
const TYPE_ATTRIBUTE_EXPLICIT_LAYOUT: u32 = 0x10;

impl TypeDefinition {
    /// 是否为值类型。
    pub fn is_value_type(&self) -> bool {
        self.bitfield & 1 != 0
    }

    /// 是否为枚举。
    pub fn is_enum(&self) -> bool {
        self.bitfield & 2 != 0
    }

    /// 是否为接口。
    pub fn is_interface(&self) -> bool {
        self.flags & TYPE_ATTRIBUTE_INTERFACE != 0
    }

    /// 是否为显式布局（字段可重叠）。
    pub fn is_explicit_layout(&self) -> bool {
        self.flags & TYPE_ATTRIBUTE_LAYOUT_MASK == TYPE_ATTRIBUTE_EXPLICIT_LAYOUT
    }

    /// 是否指定了非默认的打包大小或类大小。
    pub fn has_custom_packing(&self) -> bool {
        // bit10：PackingSize 为默认值；bit11：ClassSize 为默认值。
        self.bitfield & (1 << 10) == 0 || self.bitfield & (1 << 11) == 0
    }

    /// 是否为泛型类型定义。
    pub fn is_generic(&self) -> bool {
        self.generic_container.is_some()
    }
}

/// 字段定义（`Il2CppFieldDefinition`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldDefinition {
    /// 名称字符串索引。
    pub name_index: u32,
    /// 字段类型的类型表索引。
    pub type_index: u32,
    /// 元数据 token。
    pub token: u32,
}

/// 方法定义（`Il2CppMethodDefinition`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MethodDefinition {
    /// 名称字符串索引。
    pub name_index: u32,
    /// 声明类型（类型定义索引）。
    pub declaring_type: Option<u32>,
    /// 返回类型的类型表索引。
    pub return_type: Option<u32>,
    /// 返回参数 token。
    pub return_parameter_token: u32,
    /// 第一个参数的全局索引。
    pub parameter_start: Option<u32>,
    /// 泛型容器索引。
    pub generic_container: Option<u32>,
    /// 元数据 token。
    pub token: u32,
    /// `MethodAttributes`。
    pub flags: u16,
    /// `MethodImplAttributes`。
    pub iflags: u16,
    /// 虚表槽位。
    pub slot: u16,
    /// 参数数量。
    pub parameter_count: u16,
}

const METHOD_ATTRIBUTE_STATIC: u16 = 0x10;

impl MethodDefinition {
    /// 是否为静态方法。
    pub fn is_static(&self) -> bool {
        self.flags & METHOD_ATTRIBUTE_STATIC != 0
    }
}

/// 参数定义（`Il2CppParameterDefinition`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParameterDefinition {
    /// 名称字符串索引。
    pub name_index: u32,
    /// 元数据 token。
    pub token: u32,
    /// 参数类型的类型表索引。
    pub type_index: u32,
}

/// 字段默认值（`Il2CppFieldDefaultValue`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldDefaultValue {
    /// 字段全局索引。
    pub field_index: u32,
    /// 常量值的类型表索引。
    pub type_index: u32,
    /// 默认值数据区偏移；`None` 表示 null。
    pub data_index: Option<u32>,
}

/// 程序集镜像（`Il2CppImageDefinition`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageDefinition {
    /// 名称字符串索引。
    pub name_index: u32,
    /// 程序集索引。
    pub assembly_index: u32,
    /// 第一个类型定义索引。
    pub type_start: Option<u32>,
    /// 类型数量。
    pub type_count: u32,
    /// 元数据 token。
    pub token: u32,
}

/// 泛型容器（`Il2CppGenericContainer`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GenericContainer {
    /// 所属类型或方法的索引。
    pub owner_index: u32,
    /// 泛型参数数量。
    pub type_argc: u32,
    /// 是否属于方法。
    pub is_method: bool,
    /// 第一个泛型参数的全局索引。
    pub generic_parameter_start: Option<u32>,
}

/// 泛型参数（`Il2CppGenericParameter`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GenericParameter {
    /// 所属泛型容器。
    pub owner_index: Option<u32>,
    /// 名称字符串索引。
    pub name_index: u32,
    /// 在容器中的序号。
    pub num: u16,
    /// `GenericParameterAttributes`。
    pub flags: u16,
}

/// 字段或参数的常量值。
#[derive(Debug, Clone, PartialEq)]
pub enum ConstantValue {
    /// 布尔值。
    Bool(bool),
    /// 有符号或无符号整数（含 `char`）。
    Integer(i128),
    /// 浮点数。
    Float(f64),
    /// 字符串；`None` 表示 null。
    String(Option<String>),
}

/// 解析后的 `global-metadata.dat`，持有整个文件内容。
#[derive(Debug)]
pub struct Metadata {
    data: Vec<u8>,
    version: i32,
    widths: IndexWidths,
    strings: SectionHeader,
    string_literals: SectionHeader,
    string_literal_data: SectionHeader,
    default_value_data: SectionHeader,
    type_definitions: Vec<TypeDefinition>,
    fields: Vec<FieldDefinition>,
    methods: Vec<MethodDefinition>,
    parameters: Vec<ParameterDefinition>,
    images: Vec<ImageDefinition>,
    generic_containers: Vec<GenericContainer>,
    generic_parameters: Vec<GenericParameter>,
    nested_types: Vec<u32>,
    field_defaults: HashMap<u32, FieldDefaultValue>,
    declaring_type: Vec<Option<u32>>,
    image_of_type: Vec<Option<u32>>,
}

impl Metadata {
    /// 读取并解析文件。
    pub fn open(path: &Path) -> Result<Self, GameError> {
        let data = fs::read(path).map_err(io_error(path))?;
        Self::parse(data)
    }

    /// 解析内存中的文件内容。
    pub fn parse(data: Vec<u8>) -> Result<Self, GameError> {
        let d = data.as_slice();
        let magic = u32_at(d, 0, "metadata 头")?;
        if magic != METADATA_MAGIC {
            return Err(GameError::BadMetadataMagic { found: magic });
        }
        let version = u32_at(d, 4, "metadata 头")? as i32;
        if version != SUPPORTED_METADATA_VERSION {
            return Err(GameError::UnsupportedMetadataVersion {
                found: version,
                supported: SUPPORTED_METADATA_VERSION,
            });
        }
        let mut sections = [SectionHeader::default(); SECTION_COUNT];
        for (i, s) in sections.iter_mut().enumerate() {
            let at = 8 + 12 * i as u64;
            *s = SectionHeader {
                offset: u32_at(d, at, "metadata 头")?,
                size: u32_at(d, at + 4, "metadata 头")?,
                count: u32_at(d, at + 8, "metadata 头")?,
            };
            if s.size > 0 && u64::from(s.offset) < HEADER_SIZE {
                return Err(invalid(format!("第 {i} 节与文件头重叠")));
            }
            slice(d, u64::from(s.offset), u64::from(s.size), "metadata 节")?;
        }

        let widths = derive_widths(&sections)?;
        check_record_sizes(&sections, widths)?;

        let w = widths;
        let type_definitions = read_records(d, sections[section::TYPE_DEFINITIONS], |c| {
            Ok(TypeDefinition {
                name_index: c.u32()?,
                namespace_index: c.u32()?,
                byval_type: c.index(w.type_index)?,
                declaring_type: c.index(w.type_index)?,
                parent: c.index(w.type_index)?,
                generic_container: c.index(w.generic_container)?,
                flags: c.u32()?,
                field_start: c.index(4)?,
                method_start: c.index(4)?,
                event_start: c.index(4)?,
                property_start: c.index(4)?,
                nested_types_start: c.index(4)?,
                interfaces_start: c.index(4)?,
                vtable_start: c.index(4)?,
                interface_offsets_start: c.index(4)?,
                method_count: c.u16()?,
                property_count: c.u16()?,
                field_count: c.u16()?,
                event_count: c.u16()?,
                nested_type_count: c.u16()?,
                vtable_count: c.u16()?,
                interfaces_count: c.u16()?,
                interface_offsets_count: c.u16()?,
                bitfield: c.u32()?,
                token: c.u32()?,
            })
        })?;
        let fields = read_records(d, sections[section::FIELDS], |c| {
            Ok(FieldDefinition {
                name_index: c.u32()?,
                type_index: required(c.index(w.type_index)?, "字段类型索引")?,
                token: c.u32()?,
            })
        })?;
        let methods = read_records(d, sections[section::METHODS], |c| {
            Ok(MethodDefinition {
                name_index: c.u32()?,
                declaring_type: c.index(w.type_definition)?,
                return_type: c.index(w.type_index)?,
                return_parameter_token: c.u32()?,
                parameter_start: c.index(w.parameter)?,
                generic_container: c.index(w.generic_container)?,
                token: c.u32()?,
                flags: c.u16()?,
                iflags: c.u16()?,
                slot: c.u16()?,
                parameter_count: c.u16()?,
            })
        })?;
        let parameters = read_records(d, sections[section::PARAMETERS], |c| {
            Ok(ParameterDefinition {
                name_index: c.u32()?,
                token: c.u32()?,
                type_index: required(c.index(w.type_index)?, "参数类型索引")?,
            })
        })?;
        let field_default_list = read_records(d, sections[section::FIELD_DEFAULT_VALUES], |c| {
            Ok(FieldDefaultValue {
                field_index: required(c.index(4)?, "默认值字段索引")?,
                type_index: required(c.index(w.type_index)?, "默认值类型索引")?,
                data_index: c.index(4)?,
            })
        })?;
        let images = read_records(d, sections[section::IMAGES], |c| {
            let name_index = c.u32()?;
            let assembly_index = c.u32()?;
            let type_start = c.index(w.type_definition)?;
            let type_count = c.u32()?;
            let _exported_type_start = c.index(w.type_definition)?;
            let _exported_type_count = c.u32()?;
            let _entry_point = c.index(4)?;
            let token = c.u32()?;
            let _custom_attribute_start = c.u32()?;
            let _custom_attribute_count = c.u32()?;
            Ok(ImageDefinition {
                name_index,
                assembly_index,
                type_start,
                type_count,
                token,
            })
        })?;
        let generic_containers = read_records(d, sections[section::GENERIC_CONTAINERS], |c| {
            Ok(GenericContainer {
                owner_index: c.u32()?,
                type_argc: c.u32()?,
                is_method: c.u32()? != 0,
                generic_parameter_start: c.index(4)?,
            })
        })?;
        let generic_parameters = read_records(d, sections[section::GENERIC_PARAMETERS], |c| {
            let owner_index = c.index(w.generic_container)?;
            let name_index = c.u32()?;
            let _constraints_start = c.u16()?;
            let _constraints_count = c.u16()?;
            Ok(GenericParameter {
                owner_index,
                name_index,
                num: c.u16()?,
                flags: c.u16()?,
            })
        })?;
        let nested_types = read_records(d, sections[section::NESTED_TYPES], |c| c.u32())?;

        let mut metadata = Self {
            data,
            version,
            widths,
            strings: sections[section::STRINGS],
            string_literals: sections[section::STRING_LITERALS],
            string_literal_data: sections[section::STRING_LITERAL_DATA],
            default_value_data: sections[section::DEFAULT_VALUE_DATA],
            field_defaults: field_default_list
                .iter()
                .map(|v| (v.field_index, *v))
                .collect(),
            declaring_type: vec![None; type_definitions.len()],
            image_of_type: vec![None; type_definitions.len()],
            type_definitions,
            fields,
            methods,
            parameters,
            images,
            generic_containers,
            generic_parameters,
            nested_types,
        };
        metadata.validate_and_link()?;
        Ok(metadata)
    }

    fn validate_and_link(&mut self) -> Result<(), GameError> {
        let type_count = self.type_definitions.len();
        for (index, td) in self.type_definitions.iter().enumerate() {
            self.string_checked(td.name_index)?;
            self.string_checked(td.namespace_index)?;
            check_range(
                td.field_start,
                td.field_count,
                self.fields.len(),
                "字段",
                index,
            )?;
            check_range(
                td.method_start,
                td.method_count,
                self.methods.len(),
                "方法",
                index,
            )?;
            check_range(
                td.nested_types_start,
                td.nested_type_count,
                self.nested_types.len(),
                "嵌套类型",
                index,
            )?;
            if td
                .generic_container
                .is_some_and(|gc| gc as usize >= self.generic_containers.len())
            {
                return Err(invalid(format!("类型 {index} 的泛型容器索引越界")));
            }
        }
        for (index, m) in self.methods.iter().enumerate() {
            check_range(
                m.parameter_start,
                m.parameter_count,
                self.parameters.len(),
                "参数",
                index,
            )?;
            if m.declaring_type.is_some_and(|t| t as usize >= type_count) {
                return Err(invalid(format!("方法 {index} 的声明类型越界")));
            }
        }
        for (index, image) in self.images.iter().enumerate() {
            let start = image.type_start.unwrap_or(0) as usize;
            let end = start
                .checked_add(image.type_count as usize)
                .filter(|end| *end <= type_count)
                .ok_or_else(|| {
                    invalid(format!(
                        "镜像 {index} 的类型范围 {start}+{} 超出类型总数 {type_count}",
                        image.type_count
                    ))
                })?;
            for slot in &mut self.image_of_type[start..end] {
                *slot = Some(index as u32);
            }
        }
        let mut declaring = vec![None; type_count];
        for (index, td) in self.type_definitions.iter().enumerate() {
            let Some(start) = td.nested_types_start else {
                continue;
            };
            let start = start as usize;
            for &child in &self.nested_types[start..start + usize::from(td.nested_type_count)] {
                let slot = declaring
                    .get_mut(child as usize)
                    .ok_or_else(|| invalid(format!("类型 {index} 的嵌套类型索引越界")))?;
                *slot = Some(index as u32);
            }
        }
        self.declaring_type = declaring;
        for value in self.field_defaults.values() {
            if value.field_index as usize >= self.fields.len() {
                return Err(invalid("字段默认值指向不存在的字段"));
            }
        }
        Ok(())
    }

    /// 文件中的版本号。
    pub fn version(&self) -> i32 {
        self.version
    }

    /// 由各节记录大小推导并校验过的索引宽度。
    pub fn index_widths(&self) -> IndexWidths {
        self.widths
    }

    /// 全部类型定义。
    pub fn type_definitions(&self) -> &[TypeDefinition] {
        &self.type_definitions
    }

    /// 全部字段定义。
    pub fn fields(&self) -> &[FieldDefinition] {
        &self.fields
    }

    /// 全部方法定义。
    pub fn methods(&self) -> &[MethodDefinition] {
        &self.methods
    }

    /// 全部镜像。
    pub fn images(&self) -> &[ImageDefinition] {
        &self.images
    }

    /// 泛型参数。
    pub fn generic_parameter(&self, index: u32) -> Option<&GenericParameter> {
        self.generic_parameters.get(index as usize)
    }

    /// 泛型容器。
    pub fn generic_container(&self, index: u32) -> Option<&GenericContainer> {
        self.generic_containers.get(index as usize)
    }

    /// 按索引取类型定义。
    pub fn type_definition(&self, index: u32) -> Result<&TypeDefinition, GameError> {
        self.type_definitions
            .get(index as usize)
            .ok_or_else(|| invalid(format!("类型定义索引 {index} 越界")))
    }

    /// 读取字符串表中的字符串。
    pub fn string(&self, index: u32) -> Result<&str, GameError> {
        self.string_checked(index)
    }

    fn string_checked(&self, index: u32) -> Result<&str, GameError> {
        if index >= self.strings.size {
            return Err(invalid(format!("字符串索引 {index} 越界")));
        }
        let section = slice(
            &self.data,
            u64::from(self.strings.offset),
            u64::from(self.strings.size),
            "字符串表",
        )?;
        let raw = cstr_at(section, u64::from(index), "字符串表")?;
        std::str::from_utf8(raw).map_err(|_| invalid(format!("字符串 {index} 不是有效的 UTF-8")))
    }

    /// 字符串字面量（代码中的 `"..."` 常量）；记录为 8 字节 `{长度, 数据偏移}`。
    pub fn string_literal(&self, index: u32) -> Result<String, GameError> {
        let table = self.string_literals;
        if table.count == 0 || index >= table.count {
            return Err(invalid(format!("字符串字面量索引 {index} 越界")));
        }
        let (start, len) = match table.size / table.count {
            8 => {
                let at = u64::from(table.offset) + u64::from(index) * 8;
                let len = u32_at(&self.data, at, "字符串字面量表")?;
                (u32_at(&self.data, at + 4, "字符串字面量表")?, len)
            }
            4 => {
                let at = u64::from(table.offset) + u64::from(index) * 4;
                let start = u32_at(&self.data, at, "字符串字面量表")?;
                let end = if index + 1 < table.count {
                    u32_at(&self.data, at + 4, "字符串字面量表")?
                } else {
                    self.string_literal_data.size
                };
                let len = end
                    .checked_sub(start)
                    .ok_or_else(|| invalid(format!("字符串字面量 {index} 的范围无效")))?;
                (start, len)
            }
            other => return Err(invalid(format!("字符串字面量记录长度 {other} 未知"))),
        };
        let blob = slice(
            &self.data,
            u64::from(self.string_literal_data.offset),
            u64::from(self.string_literal_data.size),
            "字符串字面量数据",
        )?;
        let bytes = slice(blob, u64::from(start), u64::from(len), "字符串字面量数据")?;
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| invalid(format!("字符串字面量 {index} 不是有效的 UTF-8")))
    }

    /// 类型名（不含命名空间与外层类型）。
    pub fn type_name(&self, index: u32) -> Result<&str, GameError> {
        self.string(self.type_definition(index)?.name_index)
    }

    /// 类型命名空间；嵌套类型取最外层类型的命名空间。
    pub fn type_namespace(&self, index: u32) -> Result<&str, GameError> {
        let mut current = index;
        while let Some(outer) = self.declaring_type_of(current) {
            current = outer;
        }
        self.string(self.type_definition(current)?.namespace_index)
    }

    /// 外层类型（类型定义索引）。
    pub fn declaring_type_of(&self, index: u32) -> Option<u32> {
        self.declaring_type.get(index as usize).copied().flatten()
    }

    /// 类型所在镜像的名称，例如 `Assembly-CSharp.dll`。
    pub fn image_name_of(&self, index: u32) -> Result<Option<&str>, GameError> {
        match self.image_of_type.get(index as usize).copied().flatten() {
            Some(image) => match self.images.get(image as usize) {
                Some(def) => self.string(def.name_index).map(Some),
                None => Ok(None),
            },
            None => Ok(None),
        }
    }

    /// 全名：`命名空间.外层+内层`。
    pub fn type_full_name(&self, index: u32) -> Result<String, GameError> {
        let mut chain = vec![self.type_name(index)?.to_owned()];
        let mut current = index;
        while let Some(outer) = self.declaring_type_of(current) {
            chain.push(self.type_name(outer)?.to_owned());
            current = outer;
        }
        chain.reverse();
        let namespace = self.string(self.type_definition(current)?.namespace_index)?;
        let joined = chain.join("+");
        Ok(if namespace.is_empty() {
            joined
        } else {
            format!("{namespace}.{joined}")
        })
    }

    /// 按命名空间与名称查找类型定义索引（嵌套类型按外层命名空间与自身名称匹配）。
    pub fn find_types(&self, namespace: &str, name: &str) -> Result<Vec<u32>, GameError> {
        let mut found = Vec::new();
        for index in 0..self.type_definitions.len() as u32 {
            if self.type_name(index)? == name && self.type_namespace(index)? == namespace {
                found.push(index);
            }
        }
        Ok(found)
    }

    /// 类型字段的全局索引范围。
    pub fn field_range(&self, index: u32) -> Result<Range<u32>, GameError> {
        let td = self.type_definition(index)?;
        let start = td.field_start.unwrap_or(0);
        let count = if td.field_start.is_some() {
            u32::from(td.field_count)
        } else {
            0
        };
        Ok(start..start + count)
    }

    /// 类型方法的全局索引范围。
    pub fn method_range(&self, index: u32) -> Result<Range<u32>, GameError> {
        let td = self.type_definition(index)?;
        let start = td.method_start.unwrap_or(0);
        let count = if td.method_start.is_some() {
            u32::from(td.method_count)
        } else {
            0
        };
        Ok(start..start + count)
    }

    /// 按全局索引取字段。
    pub fn field(&self, index: u32) -> Result<&FieldDefinition, GameError> {
        self.fields
            .get(index as usize)
            .ok_or_else(|| invalid(format!("字段索引 {index} 越界")))
    }

    /// 按全局索引取方法。
    pub fn method(&self, index: u32) -> Result<&MethodDefinition, GameError> {
        self.methods
            .get(index as usize)
            .ok_or_else(|| invalid(format!("方法索引 {index} 越界")))
    }

    /// 方法的参数定义。
    pub fn method_parameters(&self, method: &MethodDefinition) -> &[ParameterDefinition] {
        match method.parameter_start {
            Some(start) => {
                let start = start as usize;
                self.parameters
                    .get(start..start + usize::from(method.parameter_count))
                    .unwrap_or(&[])
            }
            None => &[],
        }
    }

    /// 字段的默认值记录。
    pub fn field_default(&self, field_index: u32) -> Option<&FieldDefaultValue> {
        self.field_defaults.get(&field_index)
    }

    /// 按类型元素种类解码默认值数据区中的常量。
    pub fn decode_constant(
        &self,
        data_index: Option<u32>,
        element_type: u8,
    ) -> Result<ConstantValue, GameError> {
        let Some(data_index) = data_index else {
            return Ok(ConstantValue::String(None));
        };
        if data_index >= self.default_value_data.size {
            return Err(invalid(format!("默认值数据偏移 {data_index} 越界")));
        }
        let blob = slice(
            &self.data,
            u64::from(self.default_value_data.offset),
            u64::from(self.default_value_data.size),
            "默认值数据",
        )?;
        let blob = &blob[data_index as usize..];
        decode_constant_blob(blob, element_type)
    }
}

/// 按 v29 起的编码规则解码常量：`int`/`uint` 使用 Unity 压缩整数，其余为定长小端。
pub(crate) fn decode_constant_blob(
    blob: &[u8],
    element_type: u8,
) -> Result<ConstantValue, GameError> {
    let fixed = |len: u64| slice(blob, 0, len, "常量值");
    let le = |len: u64| -> Result<u64, GameError> {
        let bytes = fixed(len)?;
        let mut buf = [0u8; 8];
        buf[..bytes.len()].copy_from_slice(bytes);
        Ok(u64::from_le_bytes(buf))
    };
    Ok(match element_type {
        element::BOOLEAN => ConstantValue::Bool(le(1)? != 0),
        element::U1 => ConstantValue::Integer(i128::from(le(1)? as u8)),
        element::I1 => ConstantValue::Integer(i128::from(le(1)? as u8 as i8)),
        element::CHAR | element::U2 => ConstantValue::Integer(i128::from(le(2)? as u16)),
        element::I2 => ConstantValue::Integer(i128::from(le(2)? as u16 as i16)),
        element::I4 => ConstantValue::Integer(i128::from(read_compressed_i32(blob)?.0)),
        element::U4 => ConstantValue::Integer(i128::from(read_compressed_u32(blob)?.0)),
        element::I8 => ConstantValue::Integer(i128::from(le(8)? as i64)),
        element::U8 => ConstantValue::Integer(i128::from(le(8)?)),
        element::R4 => ConstantValue::Float(f64::from(f32::from_bits(le(4)? as u32))),
        element::R8 => ConstantValue::Float(f64::from_bits(le(8)?)),
        element::STRING => {
            let (len, used) = read_compressed_i32(blob)?;
            if len < 0 {
                ConstantValue::String(None)
            } else {
                let raw = slice(blob, used as u64, len as u64, "字符串常量")?;
                let text =
                    std::str::from_utf8(raw).map_err(|_| invalid("字符串常量不是有效的 UTF-8"))?;
                ConstantValue::String(Some(text.to_owned()))
            }
        }
        other => {
            return Err(invalid(format!("不支持的常量类型 0x{other:02X}")));
        }
    })
}

/// Unity 压缩无符号整数：返回值与占用字节数。
pub(crate) fn read_compressed_u32(blob: &[u8]) -> Result<(u32, usize), GameError> {
    let byte = |i: u64| slice(blob, i, 1, "压缩整数").map(|b| u32::from(b[0]));
    let first = byte(0)?;
    Ok(if first & 0x80 == 0 {
        (first, 1)
    } else if first & 0xC0 == 0x80 {
        (((first & 0x3F) << 8) | byte(1)?, 2)
    } else if first & 0xE0 == 0xC0 {
        (
            ((first & 0x1F) << 24) | (byte(1)? << 16) | (byte(2)? << 8) | byte(3)?,
            4,
        )
    } else if first == 0xF0 {
        (u32_at(blob, 1, "压缩整数")?, 5)
    } else if first == 0xFE {
        (u32::MAX - 1, 1)
    } else if first == 0xFF {
        (u32::MAX, 1)
    } else {
        return Err(invalid(format!("压缩整数首字节 0x{first:02X} 无效")));
    })
}

/// Unity 压缩有符号整数：最低位为符号位。
pub(crate) fn read_compressed_i32(blob: &[u8]) -> Result<(i32, usize), GameError> {
    let (raw, used) = read_compressed_u32(blob)?;
    if raw == u32::MAX {
        return Ok((i32::MIN, used));
    }
    let magnitude = (raw >> 1) as i32;
    Ok((
        if raw & 1 != 0 {
            -magnitude - 1
        } else {
            magnitude
        },
        used,
    ))
}

fn derive_widths(sections: &[SectionHeader; SECTION_COUNT]) -> Result<IndexWidths, GameError> {
    let type_definition = width_for_count(sections[section::TYPE_DEFINITIONS].count);
    let generic_container = width_for_count(sections[section::GENERIC_CONTAINERS].count);
    let parameter = width_for_count(sections[section::PARAMETERS].count);
    let types = sections[section::TYPE_DEFINITIONS];
    if types.count == 0 || !types.size.is_multiple_of(types.count) {
        return Err(invalid("类型定义节为空或大小不是记录数的整数倍"));
    }
    // 类型定义记录 = 68 字节定长部分 + 3 个 TypeIndex + 1 个 GenericContainerIndex。
    let record = types.size / types.count;
    let variable = record
        .checked_sub(68 + u32::from(generic_container))
        .ok_or_else(|| invalid("类型定义记录过短"))?;
    let type_index = match variable {
        3 => 1,
        6 => 2,
        12 => 4,
        _ => {
            return Err(invalid(format!(
                "类型定义记录大小 {record} 无法对应已知的索引宽度"
            )));
        }
    };
    Ok(IndexWidths {
        type_index,
        type_definition,
        generic_container,
        parameter,
    })
}

fn check_record_sizes(
    sections: &[SectionHeader; SECTION_COUNT],
    w: IndexWidths,
) -> Result<(), GameError> {
    let t = u32::from(w.type_index);
    let td = u32::from(w.type_definition);
    let gc = u32::from(w.generic_container);
    let p = u32::from(w.parameter);
    let expected = [
        (section::EVENTS, 20 + t),
        (section::PROPERTIES, 20),
        (section::METHODS, 20 + td + t + p + gc),
        (section::PARAMETER_DEFAULT_VALUES, p + t + 4),
        (section::FIELD_DEFAULT_VALUES, 8 + t),
        (section::DEFAULT_VALUE_DATA, 1),
        (section::FIELD_MARSHALED_SIZES, 8 + t),
        (section::PARAMETERS, 8 + t),
        (section::FIELDS, 8 + t),
        (section::GENERIC_PARAMETERS, gc + 12),
        (section::GENERIC_PARAMETER_CONSTRAINTS, t),
        (section::GENERIC_CONTAINERS, 16),
        (section::NESTED_TYPES, 4),
        (section::INTERFACES, t),
        (section::VTABLE_METHODS, 4),
        (section::INTERFACE_OFFSETS, t + 4),
        (section::TYPE_DEFINITIONS, 68 + 3 * t + gc),
        (section::IMAGES, 32 + 2 * td),
        (section::ASSEMBLIES, 68),
        (section::FIELD_REFS, t + 4),
        (section::REFERENCED_ASSEMBLIES, 4),
        (section::ATTRIBUTE_DATA_RANGE, 8),
        (section::UNRESOLVED_CALL_TYPES, t),
        (section::UNRESOLVED_CALL_RANGES, 8),
        (section::EXPORTED_TYPES, 4),
    ];
    for (index, record) in expected {
        let s = sections[index];
        if u64::from(s.size) != u64::from(s.count) * u64::from(record) {
            return Err(invalid(format!(
                "第 {index} 节大小 {} 与记录数 {} × 记录大小 {record} 不符",
                s.size, s.count
            )));
        }
    }
    Ok(())
}

fn read_records<T>(
    data: &[u8],
    section: SectionHeader,
    mut read: impl FnMut(&mut Cursor<'_>) -> Result<T, GameError>,
) -> Result<Vec<T>, GameError> {
    let bytes = slice(
        data,
        u64::from(section.offset),
        u64::from(section.size),
        "metadata 记录",
    )?;
    if section.count == 0 {
        return Ok(Vec::new());
    }
    let record = u64::from(section.size / section.count);
    let mut out = Vec::with_capacity(section.count as usize);
    for i in 0..u64::from(section.count) {
        let mut cursor = Cursor::new(bytes, i * record, "metadata 记录");
        out.push(read(&mut cursor)?);
        if cursor.position() != (i + 1) * record {
            return Err(invalid(format!("记录读取长度与记录大小 {record} 不一致")));
        }
    }
    Ok(out)
}

fn required(value: Option<u32>, what: &str) -> Result<u32, GameError> {
    value.ok_or_else(|| invalid(format!("{what}为空")))
}

fn check_range(
    start: Option<u32>,
    count: u16,
    len: usize,
    what: &str,
    owner: usize,
) -> Result<(), GameError> {
    match start {
        Some(start) if count > 0 => {
            if start as usize + usize::from(count) > len {
                return Err(invalid(format!("第 {owner} 项的{what}范围越界")));
            }
            Ok(())
        }
        None if count > 0 => Err(invalid(format!("第 {owner} 项有{what}但起点为空"))),
        _ => Ok(()),
    }
}

fn invalid(reason: impl Into<String>) -> GameError {
    GameError::InvalidMetadata {
        reason: reason.into(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 构造最小 v39 metadata 样本：一个镜像、一个枚举 `Demo.Color`（`value__`、`Red`=0、
    /// `Blue`=-3）与一个类 `Demo.Box`（字段 `count`、嵌套类型 `Inner`，方法 `Get(int)`）。
    /// 类型索引宽度固定为 2 字节，其余索引按元素数量为 1 字节。
    pub(crate) struct MetadataBuilder {
        pub version: i32,
        pub magic: u32,
        /// 字符串字面量记录的字节数：4（只有起点）或 8（长度与起点）。
        pub literal_record: u32,
    }

    /// 样本中的字符串字面量。
    pub(crate) const LITERALS: [&str; 2] = ["Saves", "备份"];

    pub(crate) const TYPE_INT32: u16 = 0;
    pub(crate) const TYPE_COLOR: u16 = 1;
    pub(crate) const TYPE_BOX: u16 = 2;

    impl MetadataBuilder {
        pub(crate) fn new() -> Self {
            Self {
                version: SUPPORTED_METADATA_VERSION,
                magic: METADATA_MAGIC,
                literal_record: 4,
            }
        }

        pub(crate) fn build(&self) -> Vec<u8> {
            let mut strings = Vec::new();
            let mut s = |text: &str| {
                let at = strings.len() as u32;
                strings.extend_from_slice(text.as_bytes());
                strings.push(0);
                at
            };
            let empty = s("");
            let demo = s("Demo");
            let color = s("Color");
            let boxed = s("Box");
            let inner = s("Inner");
            let value = s("value__");
            let red = s("Red");
            let blue = s("Blue");
            let count = s("count");
            let get = s("Get");
            let arg = s("index");
            let image = s("Demo.dll");

            let mut sections: Vec<(Vec<u8>, u32)> = vec![(Vec::new(), 0); SECTION_COUNT];
            sections[section::STRINGS] = (strings, 12);

            let (mut table, mut data) = (Vec::new(), Vec::new());
            for text in LITERALS {
                let start = data.len() as u32;
                data.extend_from_slice(text.as_bytes());
                if self.literal_record == 8 {
                    table.extend_from_slice(&(text.len() as u32).to_le_bytes());
                }
                table.extend_from_slice(&start.to_le_bytes());
            }
            sections[section::STRING_LITERALS] = (table, LITERALS.len() as u32);
            sections[section::STRING_LITERAL_DATA] = (data, 0);

            let mut fields = Vec::new();
            for (name, ty, token) in [
                (value, TYPE_INT32, 0x0400_0001u32),
                (red, TYPE_COLOR, 0x0400_0002),
                (blue, TYPE_COLOR, 0x0400_0003),
                (count, TYPE_INT32, 0x0400_0004),
            ] {
                fields.extend_from_slice(&name.to_le_bytes());
                fields.extend_from_slice(&ty.to_le_bytes());
                fields.extend_from_slice(&token.to_le_bytes());
            }
            sections[section::FIELDS] = (fields, 4);

            // 默认值数据：Red = 压缩 0，Blue = 压缩 -3（编码 5）。
            sections[section::DEFAULT_VALUE_DATA] = (vec![0x00, 0x05], 2);
            let mut defaults = Vec::new();
            for (field, data) in [(1u32, 0u32), (2, 1)] {
                defaults.extend_from_slice(&field.to_le_bytes());
                defaults.extend_from_slice(&TYPE_INT32.to_le_bytes());
                defaults.extend_from_slice(&data.to_le_bytes());
            }
            sections[section::FIELD_DEFAULT_VALUES] = (defaults, 2);

            let mut params = Vec::new();
            params.extend_from_slice(&arg.to_le_bytes());
            params.extend_from_slice(&0x0800_0001u32.to_le_bytes());
            params.extend_from_slice(&TYPE_INT32.to_le_bytes());
            sections[section::PARAMETERS] = (params, 1);

            let mut methods = Vec::new();
            methods.extend_from_slice(&get.to_le_bytes());
            methods.push(1); // declaring type (1 字节)
            methods.extend_from_slice(&TYPE_INT32.to_le_bytes());
            methods.extend_from_slice(&0x0800_0000u32.to_le_bytes());
            methods.push(0); // parameter start (1 字节)
            methods.push(0xFF); // generic container (1 字节，空)
            methods.extend_from_slice(&0x0600_0001u32.to_le_bytes());
            methods.extend_from_slice(&0x0096u16.to_le_bytes());
            methods.extend_from_slice(&0u16.to_le_bytes());
            methods.extend_from_slice(&0xFFFFu16.to_le_bytes());
            methods.extend_from_slice(&1u16.to_le_bytes());
            sections[section::METHODS] = (methods, 1);

            sections[section::NESTED_TYPES] = (2u32.to_le_bytes().to_vec(), 1);

            let mut types = Vec::new();
            let none4 = u32::MAX;
            let mut typedef = |name: u32,
                               ns: u32,
                               byval: u16,
                               field: (u32, u16),
                               method: (u32, u16),
                               nested: (u32, u16),
                               bitfield: u32,
                               token: u32| {
                types.extend_from_slice(&name.to_le_bytes());
                types.extend_from_slice(&ns.to_le_bytes());
                types.extend_from_slice(&byval.to_le_bytes());
                types.extend_from_slice(&u16::MAX.to_le_bytes());
                types.extend_from_slice(&u16::MAX.to_le_bytes());
                types.push(0xFF);
                types.extend_from_slice(&0x0010_0001u32.to_le_bytes());
                for v in [
                    field.0, method.0, none4, none4, nested.0, none4, none4, none4,
                ] {
                    types.extend_from_slice(&v.to_le_bytes());
                }
                for v in [method.1, 0, field.1, 0, nested.1, 0, 0, 0] {
                    types.extend_from_slice(&v.to_le_bytes());
                }
                types.extend_from_slice(&bitfield.to_le_bytes());
                types.extend_from_slice(&token.to_le_bytes());
            };
            typedef(
                color,
                demo,
                TYPE_COLOR,
                (0, 3),
                (none4, 0),
                (none4, 0),
                0b11 | 0xC00,
                0x0200_0002,
            );
            typedef(
                boxed,
                demo,
                TYPE_BOX,
                (3, 1),
                (0, 1),
                (0, 1),
                0xC00,
                0x0200_0003,
            );
            typedef(
                inner,
                empty,
                3,
                (none4, 0),
                (none4, 0),
                (none4, 0),
                0xC00,
                0x0200_0004,
            );
            sections[section::TYPE_DEFINITIONS] = (types, 3);

            let mut images = Vec::new();
            images.extend_from_slice(&image.to_le_bytes());
            images.extend_from_slice(&0u32.to_le_bytes());
            images.push(0);
            images.extend_from_slice(&3u32.to_le_bytes());
            images.push(0xFF);
            images.extend_from_slice(&0u32.to_le_bytes());
            images.extend_from_slice(&none4.to_le_bytes());
            images.extend_from_slice(&1u32.to_le_bytes());
            images.extend_from_slice(&0u32.to_le_bytes());
            images.extend_from_slice(&0u32.to_le_bytes());
            sections[section::IMAGES] = (images, 1);

            let mut out = vec![0u8; HEADER_SIZE as usize];
            out[0..4].copy_from_slice(&self.magic.to_le_bytes());
            out[4..8].copy_from_slice(&self.version.to_le_bytes());
            for (i, (bytes, count)) in sections.iter().enumerate() {
                let offset = out.len() as u32;
                out.extend_from_slice(bytes);
                let at = 8 + 12 * i;
                out[at..at + 4].copy_from_slice(&offset.to_le_bytes());
                out[at + 4..at + 8].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
                out[at + 8..at + 12].copy_from_slice(&count.to_le_bytes());
            }
            out
        }
    }

    #[test]
    fn parses_minimal_sample() {
        let md = Metadata::parse(MetadataBuilder::new().build()).unwrap();
        assert_eq!(md.version(), 39);
        assert_eq!(
            md.index_widths(),
            IndexWidths {
                type_index: 2,
                type_definition: 1,
                generic_container: 1,
                parameter: 1
            }
        );
        assert_eq!(md.type_definitions().len(), 3);
        assert_eq!(md.find_types("Demo", "Color").unwrap(), vec![0]);
        assert_eq!(md.find_types("Demo", "Inner").unwrap(), vec![2]);
        assert_eq!(md.type_full_name(2).unwrap(), "Demo.Box+Inner");
        assert_eq!(md.image_name_of(1).unwrap(), Some("Demo.dll"));
        assert!(md.type_definition(0).unwrap().is_enum());

        let fields = md.field_range(0).unwrap();
        assert_eq!(fields, 0..3);
        let blue = md.field(2).unwrap();
        assert_eq!(md.string(blue.name_index).unwrap(), "Blue");
        let default = md.field_default(2).unwrap();
        assert_eq!(
            md.decode_constant(default.data_index, element::I4).unwrap(),
            ConstantValue::Integer(-3)
        );
        assert!(md.field_default(3).is_none());

        let methods = md.method_range(1).unwrap();
        let get = md.method(methods.start).unwrap();
        assert_eq!(md.string(get.name_index).unwrap(), "Get");
        let params = md.method_parameters(get);
        assert_eq!(params.len(), 1);
        assert_eq!(md.string(params[0].name_index).unwrap(), "index");
    }

    #[test]
    fn reads_string_literals_in_both_record_formats() {
        for record in [4, 8] {
            let mut builder = MetadataBuilder::new();
            builder.literal_record = record;
            let md = Metadata::parse(builder.build()).unwrap();
            for (index, text) in LITERALS.iter().enumerate() {
                assert_eq!(md.string_literal(index as u32).unwrap(), *text, "{record}");
            }
            assert!(md.string_literal(LITERALS.len() as u32).is_err());
        }
    }

    #[test]
    fn rejects_bad_magic_and_unknown_versions() {
        let mut builder = MetadataBuilder::new();
        builder.magic = 0x1234_5678;
        assert!(matches!(
            Metadata::parse(builder.build()),
            Err(GameError::BadMetadataMagic { found: 0x1234_5678 })
        ));
        for version in [24, 29, 31, 38, 104] {
            let mut builder = MetadataBuilder::new();
            builder.version = version;
            assert!(matches!(
                Metadata::parse(builder.build()),
                Err(GameError::UnsupportedMetadataVersion { found, supported: 39 }) if found == version
            ));
        }
    }

    #[test]
    fn rejects_truncated_files() {
        let good = MetadataBuilder::new().build();
        for len in [
            0,
            3,
            7,
            100,
            HEADER_SIZE as usize - 1,
            HEADER_SIZE as usize + 10,
            good.len() - 1,
        ] {
            assert!(
                Metadata::parse(good[..len].to_vec()).is_err(),
                "截断到 {len} 字节应失败"
            );
        }
    }

    #[test]
    fn rejects_out_of_bounds_offsets_and_inconsistent_sizes() {
        let good = MetadataBuilder::new().build();
        let header = |i: usize| 8 + 12 * i;

        let mut oob = good.clone();
        let at = header(section::FIELDS);
        oob[at..at + 4].copy_from_slice(&0x7FFF_0000u32.to_le_bytes());
        assert!(matches!(
            Metadata::parse(oob),
            Err(GameError::OutOfBounds { .. })
        ));

        let mut overlap = good.clone();
        let at = header(section::FIELDS);
        overlap[at..at + 4].copy_from_slice(&16u32.to_le_bytes());
        assert!(matches!(
            Metadata::parse(overlap),
            Err(GameError::InvalidMetadata { .. })
        ));

        let mut wrong_count = good.clone();
        let at = header(section::FIELDS) + 8;
        wrong_count[at..at + 4].copy_from_slice(&5u32.to_le_bytes());
        assert!(matches!(
            Metadata::parse(wrong_count),
            Err(GameError::InvalidMetadata { .. })
        ));

        // 把 Box 的字段数改大，使字段范围越界。类型定义记录为 68 + 3×2 + 1 = 75 字节，
        // 字段数位于记录内偏移 55。
        let types_offset = u32::from_le_bytes(
            good[header(section::TYPE_DEFINITIONS)..header(section::TYPE_DEFINITIONS) + 4]
                .try_into()
                .unwrap(),
        ) as usize;
        let record = 75;
        let mut bad_range = good.clone();
        let field_count_at = types_offset + record + 55;
        bad_range[field_count_at..field_count_at + 2].copy_from_slice(&9u16.to_le_bytes());
        assert!(matches!(
            Metadata::parse(bad_range),
            Err(GameError::InvalidMetadata { .. })
        ));

        let mut bad_string = good;
        let name_at = types_offset;
        bad_string[name_at..name_at + 4].copy_from_slice(&0xFFFFu32.to_le_bytes());
        assert!(matches!(
            Metadata::parse(bad_string),
            Err(GameError::InvalidMetadata { .. })
        ));
    }

    #[test]
    fn decodes_compressed_integers_and_constants() {
        assert_eq!(read_compressed_u32(&[0x7F]).unwrap(), (0x7F, 1));
        assert_eq!(read_compressed_u32(&[0x81, 0x02]).unwrap(), (0x102, 2));
        assert_eq!(
            read_compressed_u32(&[0xC1, 0x02, 0x03, 0x04]).unwrap(),
            (0x0102_0304, 4)
        );
        assert_eq!(
            read_compressed_u32(&[0xF0, 0x78, 0x56, 0x34, 0x12]).unwrap(),
            (0x1234_5678, 5)
        );
        assert_eq!(read_compressed_u32(&[0xFE]).unwrap(), (u32::MAX - 1, 1));
        assert!(read_compressed_u32(&[0xF5]).is_err());
        assert!(read_compressed_u32(&[0x81]).is_err());
        assert_eq!(read_compressed_i32(&[0x04]).unwrap(), (2, 1));
        assert_eq!(read_compressed_i32(&[0x05]).unwrap(), (-3, 1));
        assert_eq!(read_compressed_i32(&[0xFF]).unwrap(), (i32::MIN, 1));

        assert_eq!(
            decode_constant_blob(&[0xFE, 0xFF], element::I2).unwrap(),
            ConstantValue::Integer(-2)
        );
        assert_eq!(
            decode_constant_blob(&[1], element::BOOLEAN).unwrap(),
            ConstantValue::Bool(true)
        );
        assert_eq!(
            decode_constant_blob(&[0x04, b'h', b'i'], element::STRING).unwrap(),
            ConstantValue::String(Some("hi".to_owned()))
        );
        assert!(decode_constant_blob(&[0x08, b'h'], element::STRING).is_err());
        assert!(decode_constant_blob(&[1, 2, 3], element::I8).is_err());
        assert!(decode_constant_blob(&[0], element::CLASS).is_err());
    }
}
