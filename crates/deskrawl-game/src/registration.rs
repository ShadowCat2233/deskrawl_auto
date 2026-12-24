//! 在 `GameAssembly.dll` 中定位 IL2CPP 元数据注册结构（`Il2CppMetadataRegistration`），
//! 读取类型表、每个类型的字段偏移表与类型大小表。
//!
//! 定位方法是公开资料（Il2CppDumper、Cpp2IL 等 MIT 许可工具的文档）中描述的数据段扫描：
//! 注册结构中 `fieldOffsetsCount` 与 `typeDefinitionsSizesCount` 都等于 metadata 的类型定义数，
//! 且两者之间、之后各有一个指向数据段的指针。本实现在所有已初始化数据节中按 8 字节对齐扫描
//! 这一特征，再对每个候选做全量校验（所有指针可解析、每个类型记录合法、字段偏移表长度与
//! metadata 字段数一致），只有恰好一个候选通过时才接受。

use crate::bytes::{i32_at, u32_at, u64_at};
use crate::error::GameError;
use crate::metadata::{Metadata, element};
use crate::pe::PeImage;

/// v39（Unity 6000.3）的注册结构：8 组 `(int32 计数，按 8 字节对齐; 指针)`。
const REGISTRATION_QWORDS: u64 = 16;
const FIELD_OFFSETS_COUNT_QWORD: u64 = 10;
const IL2CPP_TYPE_SIZE: u64 = 12;
const TYPE_SIZES_RECORD: u64 = 16;

/// GameAssembly.dll 类型表中的一项（`Il2CppType`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Il2CppType {
    /// 联合体数据：类型定义索引、泛型参数索引或指向其他结构的虚拟地址，取决于 `kind`。
    pub data: u64,
    /// 字段/参数属性（`FieldAttributes` 等）。
    pub attrs: u16,
    /// 元素种类，见 [`crate::metadata::element`]。
    pub kind: u8,
    /// 是否按引用传递。
    pub byref: bool,
}

/// 字段属性：静态。
pub const FIELD_ATTRIBUTE_STATIC: u16 = 0x0010;
/// 字段属性：编译期常量。
pub const FIELD_ATTRIBUTE_LITERAL: u16 = 0x0040;

impl Il2CppType {
    fn decode(raw: &[u8]) -> Result<Self, GameError> {
        let data = u64_at(raw, 0, "Il2CppType")?;
        let bits = u32_at(raw, 8, "Il2CppType")?;
        // 位域：attrs:16 | type:8 | num_mods:5 | byref:1 | pinned:1 | valuetype:1（Unity 2021.2 起）。
        Ok(Self {
            data,
            attrs: (bits & 0xFFFF) as u16,
            kind: ((bits >> 16) & 0xFF) as u8,
            byref: (bits >> 29) & 1 != 0,
        })
    }

    /// 字段是否为静态。
    pub fn is_static(&self) -> bool {
        self.attrs & FIELD_ATTRIBUTE_STATIC != 0
    }

    /// 字段是否为常量。
    pub fn is_literal(&self) -> bool {
        self.attrs & FIELD_ATTRIBUTE_LITERAL != 0
    }
}

/// 类型大小（`Il2CppTypeDefinitionSizes`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TypeSizes {
    /// 实例大小（引用类型含对象头）。
    pub instance_size: u32,
    /// 原生（封送）大小，-1 表示不可封送。
    pub native_size: i32,
    /// 静态字段区大小。
    pub static_fields_size: u32,
    /// 线程静态字段区大小。
    pub thread_static_fields_size: u32,
}

/// 已定位并校验的元数据注册结构及其表内容。
#[derive(Debug)]
pub struct MetadataRegistration {
    va: u64,
    types: Vec<Il2CppType>,
    field_offsets: Vec<Option<Vec<i32>>>,
    type_sizes: Vec<TypeSizes>,
}

impl MetadataRegistration {
    /// 扫描并唯一确认注册结构。
    pub fn locate(pe: &PeImage, metadata: &Metadata) -> Result<Self, GameError> {
        let type_count = metadata.type_definitions().len() as u64;
        if type_count == 0 {
            return Err(not_found("metadata 中没有类型定义"));
        }
        let mut accepted = Vec::new();
        let mut rejected = Vec::new();
        for section in pe.sections().iter().filter(|s| s.is_initialized_data()) {
            let start = u64::from(section.raw_offset);
            let len = u64::from(section.raw_size.min(if section.virtual_size == 0 {
                section.raw_size
            } else {
                section.virtual_size
            }));
            let bytes = pe.bytes();
            let mut at = start;
            while at + 24 <= start + len {
                if u64_at(bytes, at, "数据节")? == type_count
                    && u64_at(bytes, at + 16, "数据节")? == type_count
                    && at >= start + 8 * FIELD_OFFSETS_COUNT_QWORD
                {
                    let struct_offset = at - 8 * FIELD_OFFSETS_COUNT_QWORD;
                    let va = pe.image_base() + u64::from(pe.offset_to_rva(struct_offset)?);
                    match Self::read_candidate(pe, metadata, va) {
                        Ok(found) => accepted.push(found),
                        Err(err) => rejected.push(err.to_string()),
                    }
                }
                at += 8;
            }
        }
        match accepted.len() {
            1 => accepted.pop().ok_or_else(|| not_found("候选列表为空")),
            0 if rejected.is_empty() => Err(not_found(format!(
                "数据节中没有计数等于类型定义数 {type_count} 的候选"
            ))),
            0 => Err(not_found(format!(
                "{} 个候选都未通过校验，首个原因：{}",
                rejected.len(),
                rejected.first().map(String::as_str).unwrap_or_default()
            ))),
            count => Err(GameError::RegistrationAmbiguous { count }),
        }
    }

    fn read_candidate(pe: &PeImage, metadata: &Metadata, va: u64) -> Result<Self, GameError> {
        let raw = pe.read_va(va, 8 * REGISTRATION_QWORDS, "元数据注册结构")?;
        let q = |i: u64| u64_at(raw, 8 * i, "元数据注册结构");
        let count = |i: u64| -> Result<u64, GameError> {
            let value = q(i)?;
            if value > i32::MAX as u64 {
                return Err(invalid(format!("第 {i} 项计数 {value} 不是合法的 int32")));
            }
            Ok(value)
        };
        let pointer_array = |count_index: u64, element: u64| -> Result<(u64, u64), GameError> {
            let n = count(count_index)?;
            let ptr = q(count_index + 1)?;
            if n > 0 {
                if ptr % 8 != 0 {
                    return Err(invalid(format!(
                        "第 {} 项指针未按 8 字节对齐",
                        count_index + 1
                    )));
                }
                pe.read_va(ptr, n * element, "注册结构数组")?;
            } else if ptr != 0 {
                pe.va_to_rva(ptr)?;
            }
            Ok((n, ptr))
        };
        pointer_array(0, 8)?; // genericClasses
        pointer_array(2, 8)?; // genericInsts
        pointer_array(4, 12)?; // genericMethodTable
        let (type_table_len, types_ptr) = pointer_array(6, 8)?;
        pointer_array(8, 12)?; // methodSpecs
        let (field_offsets_len, field_offsets_ptr) = pointer_array(10, 8)?;
        let (sizes_len, sizes_ptr) = pointer_array(12, 8)?;
        let type_definitions = metadata.type_definitions();
        if field_offsets_len != type_definitions.len() as u64
            || sizes_len != type_definitions.len() as u64
        {
            return Err(invalid("字段偏移表或类型大小表长度与类型定义数不一致"));
        }
        if type_table_len == 0 || type_table_len > u64::from(u32::MAX) {
            return Err(invalid("类型表为空"));
        }
        let width = metadata.index_widths().type_index;
        let expected_width = match type_table_len {
            0..=0xFF => 1,
            0x100..=0xFFFF => 2,
            _ => 4,
        };
        if width != expected_width {
            return Err(invalid(format!(
                "类型表长度 {type_table_len} 与 metadata 中 {width} 字节的类型索引宽度不符"
            )));
        }

        let types_raw = pe.read_va(types_ptr, 8 * type_table_len, "类型表")?;
        let mut types = Vec::with_capacity(type_table_len as usize);
        for i in 0..type_table_len {
            let ptr = u64_at(types_raw, 8 * i, "类型表")?;
            let ty = Il2CppType::decode(pe.read_va(ptr, IL2CPP_TYPE_SIZE, "Il2CppType")?)?;
            validate_type(&ty, metadata)?;
            types.push(ty);
        }

        let offsets_raw = pe.read_va(field_offsets_ptr, 8 * field_offsets_len, "字段偏移表")?;
        let sizes_raw = pe.read_va(sizes_ptr, 8 * sizes_len, "类型大小表")?;
        let mut field_offsets = Vec::with_capacity(type_definitions.len());
        let mut type_sizes = Vec::with_capacity(type_definitions.len());
        for (i, td) in type_definitions.iter().enumerate() {
            let i = i as u64;
            let ptr = u64_at(offsets_raw, 8 * i, "字段偏移表")?;
            let field_count = if td.field_start.is_some() {
                u64::from(td.field_count)
            } else {
                0
            };
            if ptr == 0 || field_count == 0 {
                field_offsets.push(None);
            } else {
                let raw = pe.read_va(ptr, 4 * field_count, "字段偏移")?;
                let mut offsets = Vec::with_capacity(field_count as usize);
                for f in 0..field_count {
                    offsets.push(i32_at(raw, 4 * f, "字段偏移")?);
                }
                field_offsets.push(Some(offsets));
            }

            let sizes_ptr = u64_at(sizes_raw, 8 * i, "类型大小表")?;
            let raw = pe.read_va(sizes_ptr, TYPE_SIZES_RECORD, "类型大小")?;
            type_sizes.push(TypeSizes {
                instance_size: u32_at(raw, 0, "类型大小")?,
                native_size: i32_at(raw, 4, "类型大小")?,
                static_fields_size: u32_at(raw, 8, "类型大小")?,
                thread_static_fields_size: u32_at(raw, 12, "类型大小")?,
            });
        }
        Ok(Self {
            va,
            types,
            field_offsets,
            type_sizes,
        })
    }

    /// 注册结构的虚拟地址（以首选基址计）。
    pub fn va(&self) -> u64 {
        self.va
    }

    /// 类型表长度。
    pub fn type_count(&self) -> usize {
        self.types.len()
    }

    /// 按类型表索引取类型。
    pub fn type_at(&self, index: u32) -> Result<&Il2CppType, GameError> {
        self.types
            .get(index as usize)
            .ok_or_else(|| invalid(format!("类型表索引 {index} 越界")))
    }

    /// 类型定义的字段偏移表（按类型内字段序号）；泛型类型定义等没有静态偏移表时为 `None`。
    pub fn field_offsets(&self, type_definition: u32) -> Option<&[i32]> {
        self.field_offsets
            .get(type_definition as usize)
            .and_then(|o| o.as_deref())
    }

    /// 类型定义的大小信息。
    pub fn type_sizes(&self, type_definition: u32) -> Option<TypeSizes> {
        self.type_sizes.get(type_definition as usize).copied()
    }
}

/// 读取虚拟地址处的 `Il2CppType`（用于数组元素、指针目标等嵌套类型）。
pub fn read_type_at_va(pe: &PeImage, va: u64) -> Result<Il2CppType, GameError> {
    Il2CppType::decode(pe.read_va(va, IL2CPP_TYPE_SIZE, "Il2CppType")?)
}

fn validate_type(ty: &Il2CppType, metadata: &Metadata) -> Result<(), GameError> {
    match ty.kind {
        element::VOID..=element::PTR
        | element::TYPEDBYREF
        | element::I
        | element::U
        | element::FNPTR
        | element::OBJECT
        | element::SZARRAY
        | element::ARRAY
        | element::GENERICINST => Ok(()),
        element::CLASS | element::VALUETYPE => {
            if ty.data < metadata.type_definitions().len() as u64 {
                Ok(())
            } else {
                Err(invalid(format!("类型记录指向不存在的类型定义 {}", ty.data)))
            }
        }
        element::VAR | element::MVAR => {
            if u32::try_from(ty.data)
                .ok()
                .and_then(|i| metadata.generic_parameter(i))
                .is_some()
            {
                Ok(())
            } else {
                Err(invalid(format!("类型记录指向不存在的泛型参数 {}", ty.data)))
            }
        }
        other => Err(invalid(format!("未知的类型种类 0x{other:02X}"))),
    }
}

fn not_found(reason: impl Into<String>) -> GameError {
    GameError::RegistrationNotFound {
        reason: reason.into(),
    }
}

fn invalid(reason: impl Into<String>) -> GameError {
    GameError::InvalidIl2Cpp {
        reason: reason.into(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::metadata::tests::MetadataBuilder;
    use crate::pe::tests::{DATA_RVA, PeBuilder};

    /// 与 [`MetadataBuilder`] 配套的 `.data` 内容：256 项类型表（满足 2 字节类型索引宽度）、
    /// 字段偏移表与类型大小表，以及位于 `registration_at` 的注册结构。
    pub(crate) struct RegistrationBuilder {
        pub copies: usize,
        pub corrupt_type_kind: bool,
        pub box_count_offset: i32,
    }

    const BASE: u64 = 0x1_8000_0000;

    fn va(off: usize) -> u64 {
        BASE + u64::from(DATA_RVA) + off as u64
    }

    impl RegistrationBuilder {
        pub(crate) fn new() -> Self {
            Self {
                copies: 1,
                corrupt_type_kind: false,
                box_count_offset: 16,
            }
        }

        pub(crate) fn build_pe(&self) -> Vec<u8> {
            let mut d = vec![0u8; 0x100];
            let put64 = |d: &mut Vec<u8>, at: usize, v: u64| {
                if d.len() < at + 8 {
                    d.resize(at + 8, 0);
                }
                d[at..at + 8].copy_from_slice(&v.to_le_bytes());
            };
            let put32 = |d: &mut Vec<u8>, at: usize, v: u32| {
                if d.len() < at + 4 {
                    d.resize(at + 4, 0);
                }
                d[at..at + 4].copy_from_slice(&v.to_le_bytes());
            };
            // Il2CppType 记录：int32、Color（值类型）、Box（类），其余指向 int32。
            let int32_kind = if self.corrupt_type_kind {
                0x7Fu32
            } else {
                u32::from(element::I4)
            };
            let types_at = 0x100;
            let records = [
                (0u64, (int32_kind << 16) | 0x0006),
                (0, (u32::from(element::VALUETYPE) << 16) | 0x8056),
                (1, u32::from(element::CLASS) << 16),
            ];
            for (i, (data, bits)) in records.iter().enumerate() {
                put64(&mut d, types_at + 16 * i, *data);
                put32(&mut d, types_at + 16 * i + 8, *bits);
            }
            let table_at = 0x200;
            for i in 0..256usize {
                let record = i.min(2);
                put64(&mut d, table_at + 8 * i, va(types_at + 16 * record));
            }
            // 字段偏移：Color 的 value__ 为 16（装箱后），常量为 0；Box.count 为 16。
            let offsets_at = 0xA00;
            for (i, v) in [16i32, 0, 0, self.box_count_offset].iter().enumerate() {
                put32(&mut d, offsets_at + 4 * i, *v as u32);
            }
            let offset_ptrs_at = 0xA20;
            put64(&mut d, offset_ptrs_at, va(offsets_at));
            put64(&mut d, offset_ptrs_at + 8, va(offsets_at + 12));
            put64(&mut d, offset_ptrs_at + 16, 0);
            let sizes_at = 0xA40;
            for (i, size) in [20u32, 24, 16].iter().enumerate() {
                put32(&mut d, sizes_at + 16 * i, *size);
                put32(&mut d, sizes_at + 16 * i + 4, *size);
            }
            let size_ptrs_at = 0xA80;
            for i in 0..3 {
                put64(&mut d, size_ptrs_at + 8 * i, va(sizes_at + 16 * i));
            }
            for copy in 0..self.copies {
                let reg = 0xB00 + 0x100 * copy;
                put64(&mut d, reg + 6 * 8, 256);
                put64(&mut d, reg + 7 * 8, va(table_at));
                put64(&mut d, reg + 10 * 8, 3);
                put64(&mut d, reg + 11 * 8, va(offset_ptrs_at));
                put64(&mut d, reg + 12 * 8, 3);
                put64(&mut d, reg + 13 * 8, va(size_ptrs_at));
            }
            let mut builder = PeBuilder::new();
            builder.data = d;
            builder.build()
        }
    }

    pub(crate) fn sample() -> (PeImage, Metadata) {
        let pe = PeImage::parse(RegistrationBuilder::new().build_pe()).unwrap();
        let md = Metadata::parse(MetadataBuilder::new().build()).unwrap();
        (pe, md)
    }

    #[test]
    fn locates_unique_registration() {
        let (pe, md) = sample();
        let reg = MetadataRegistration::locate(&pe, &md).unwrap();
        assert_eq!(reg.va(), va(0xB00));
        assert_eq!(reg.type_count(), 256);
        assert_eq!(reg.type_at(1).unwrap().kind, element::VALUETYPE);
        assert!(reg.type_at(1).unwrap().is_literal());
        assert!(reg.type_at(1).unwrap().is_static());
        assert_eq!(reg.field_offsets(0), Some(&[16, 0, 0][..]));
        assert_eq!(reg.field_offsets(1), Some(&[16][..]));
        assert_eq!(reg.field_offsets(2), None);
        assert_eq!(reg.type_sizes(1).unwrap().instance_size, 24);
        assert!(reg.type_at(256).is_err());
    }

    #[test]
    fn rejects_missing_ambiguous_and_invalid_candidates() {
        let md = Metadata::parse(MetadataBuilder::new().build()).unwrap();

        let empty = PeImage::parse(PeBuilder::new().build()).unwrap();
        assert!(matches!(
            MetadataRegistration::locate(&empty, &md),
            Err(GameError::RegistrationNotFound { .. })
        ));

        let mut two = RegistrationBuilder::new();
        two.copies = 2;
        let pe = PeImage::parse(two.build_pe()).unwrap();
        assert!(matches!(
            MetadataRegistration::locate(&pe, &md),
            Err(GameError::RegistrationAmbiguous { count: 2 })
        ));

        let mut corrupt = RegistrationBuilder::new();
        corrupt.corrupt_type_kind = true;
        let pe = PeImage::parse(corrupt.build_pe()).unwrap();
        assert!(matches!(
            MetadataRegistration::locate(&pe, &md),
            Err(GameError::RegistrationNotFound { .. })
        ));
    }
}
