//! 托管脚本字段在资源文件中的序列化布局（`docs/game-types.md` M5b 一节）。
//!
//! 游戏的资源文件裁剪了类型树，字段布局只能按 Unity 的脚本序列化规则从 metadata 推导：
//!
//! - 只有公开、非静态、非常量、非只读、未标记 `NonSerialized` 的实例字段参与序列化，基类字段在前；
//!   非公开字段可能带 `SerializeField`，metadata 中看不到特性，因此视为未知形状；
//! - `bool`、`byte`、`short`、`char` 之后对齐到 4 字节；`int`、`float`、枚举为 4 字节，
//!   `long`、`double` 为 8 字节；
//! - `UnityEngine.Object` 派生类型的引用是 PPtr（4 字节文件序号 + 8 字节 path ID）；
//! - 数组与 `List<T>` 是 4 字节元素数加元素，之后对齐到 4 字节；
//! - 带 `[Serializable]` 的游戏自定义类与结构体按字段内联；不可序列化的类型不写入。
//!
//! 定位字段时先从前往后走：定长字段直接跳过，数组按存储的元素数跳过；元素形状未知的数组只在
//! 元素数为 0 时跳过。遇到形状未知的字段
//! （字符串、元素形状未知的数组等）时改为从对象末尾倒推：目标字段之后的字段都是定长、或只有
//! 一个定长元素的数组时，可以解出唯一偏移。

use crate::assets::PPtr;
use crate::error::GameError;
use crate::metadata::element;
use crate::model::GameModel;
use crate::registration::Il2CppType;

/// PPtr 的序列化大小。
pub const PPTR_SIZE: usize = 12;
/// `UnityEngine.Color` 的序列化大小（RGBA 4 个 `f32`）。
pub const COLOR_SIZE: usize = 16;
const FIELD_ACCESS_MASK: u16 = 0x0007;
const FIELD_PUBLIC: u16 = 0x0006;
const FIELD_INIT_ONLY: u16 = 0x0020;
const FIELD_NOT_SERIALIZED: u16 = 0x0080;
const TYPE_SERIALIZABLE: u32 = 0x2000;
const MAX_DEPTH: u32 = 8;
const UNITY_OBJECT: &str = "UnityEngine.Object";
const UNITY_COLOR: &str = "UnityEngine.Color";
const LIST: &str = "System.Collections.Generic.List`1";

/// 一个序列化字段的字节形状。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldShape {
    /// 定长（已含对齐）。
    Fixed(usize),
    /// 数组：4 字节元素数加定长元素，之后对齐到 4 字节。值为元素大小。
    Array(usize),
    /// 元素形状无法推导的数组：只有存储的元素数为 0 时才能跳过（4 字节）。
    OpaqueArray,
}

/// 一个类型的序列化字段，按序列化顺序；形状为 `None` 表示无法推导（变长或未知）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScriptLayout {
    /// 字段名与形状。
    pub fields: Vec<(String, Option<FieldShape>)>,
}

fn i32_at(data: &[u8], at: usize) -> Option<i32> {
    let b = data.get(at..at.checked_add(4)?)?;
    Some(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

impl ScriptLayout {
    /// 字段 `name` 在托管字段数据 `data` 中的偏移；无法唯一确定时为 `None`。
    pub fn locate(&self, name: &str, data: &[u8]) -> Option<usize> {
        let index = self.fields.iter().position(|(n, _)| n == name)?;
        let Some(FieldShape::Fixed(size)) = self.fields[index].1 else {
            return None;
        };
        match self.locate_from_start(index, data) {
            Some(Some(offset)) => (offset.checked_add(size)? <= data.len()).then_some(offset),
            Some(None) => None,
            None => self.locate_from_end(index, size, data),
        }
    }

    /// 从前往后走；遇到形状未知的字段时为 `None`，数据不足时为 `Some(None)`。
    fn locate_from_start(&self, index: usize, data: &[u8]) -> Option<Option<usize>> {
        let mut at = 0usize;
        for (_, shape) in &self.fields[..index] {
            let step = match (*shape)? {
                FieldShape::Fixed(n) => Some(n),
                FieldShape::Array(element) => i32_at(data, at)
                    .and_then(|count| usize::try_from(count).ok())
                    .and_then(|count| count.checked_mul(element))
                    .map(|body| 4 + body.next_multiple_of(4)),
                FieldShape::OpaqueArray => match i32_at(data, at) {
                    Some(0) => Some(4),
                    Some(_) => return None,
                    None => None,
                },
            };
            match step
                .and_then(|s| at.checked_add(s))
                .filter(|&a| a <= data.len())
            {
                Some(next) => at = next,
                None => return Some(None),
            }
        }
        Some(Some(at))
    }

    fn locate_from_end(&self, index: usize, size: usize, data: &[u8]) -> Option<usize> {
        let after = &self.fields[index + 1..];
        let mut before_array = 0usize;
        let mut after_array = 0usize;
        let mut array = None;
        for (_, shape) in after {
            match (shape, array) {
                (Some(FieldShape::Fixed(n)), None) => before_array += n,
                (Some(FieldShape::Fixed(n)), Some(_)) => after_array += n,
                (Some(FieldShape::Array(e)), None) => array = Some(*e),
                _ => return None,
            }
        }
        let len = data.len();
        let Some(element) = array else {
            return len.checked_sub(size + before_array);
        };
        if element == 0 {
            return None;
        }
        let mut found = None;
        let mut count = 0usize;
        loop {
            let body = (count * element).next_multiple_of(4);
            let Some(start) = len.checked_sub(size + before_array + 4 + body + after_array) else {
                break;
            };
            let stored = i32_at(data, start + size + before_array)?;
            if usize::try_from(stored).ok() == Some(count) {
                if found.is_some() {
                    return None;
                }
                found = Some(start);
            }
            count += 1;
        }
        found
    }

    /// 读取 4 字节整数字段（含枚举）。
    pub fn read_i32(&self, name: &str, data: &[u8]) -> Option<i32> {
        i32_at(data, self.locate(name, data)?)
    }

    /// 读取布尔字段（1 字节，0 为假）。
    pub fn read_bool(&self, name: &str, data: &[u8]) -> Option<bool> {
        data.get(self.locate(name, data)?).map(|&b| b != 0)
    }

    /// 是否有名为 `name` 的序列化字段（不论形状）。
    pub fn has_field(&self, name: &str) -> bool {
        self.fields.iter().any(|(n, _)| n == name)
    }

    /// 读取对象引用字段。
    pub fn read_pptr(&self, name: &str, data: &[u8]) -> Option<PPtr> {
        let at = self.locate(name, data)?;
        let b = data.get(at..at + PPTR_SIZE)?;
        Some(PPtr {
            file_id: i32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            path_id: i64::from_le_bytes([b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11]]),
        })
    }

    /// 读取 `UnityEngine.Color` 字段（RGBA 4 个小端 `f32`）。
    pub fn read_color(&self, name: &str, data: &[u8]) -> Option<[f32; 4]> {
        let at = self.locate(name, data)?;
        let b = data.get(at..at + COLOR_SIZE)?;
        let ch = |i: usize| {
            let s = &b[i * 4..i * 4 + 4];
            f32::from_le_bytes([s[0], s[1], s[2], s[3]])
        };
        Some([ch(0), ch(1), ch(2), ch(3)])
    }
}

/// 字段或类型的序列化结果。
enum Ser {
    /// 不写入资源文件。
    Skip,
    /// 无法推导。
    Unknown,
    /// 形状已知。
    Shape(FieldShape),
}

fn parent_of(model: &GameModel, index: u32) -> Result<Option<u32>, GameError> {
    let Some(parent) = model.metadata().type_definition(index)?.parent else {
        return Ok(None);
    };
    model.type_definition_of(&model.il2cpp_type(parent)?)
}

fn image_of(model: &GameModel, index: u32) -> Result<String, GameError> {
    Ok(model
        .metadata()
        .image_name_of(index)?
        .unwrap_or_default()
        .to_owned())
}

fn is_engine_or_runtime(image: &str) -> bool {
    image.starts_with("UnityEngine") || image.starts_with("Unity.") || image == "mscorlib.dll"
}

/// 类型 `index` 是否为 `UnityEngine.Object` 或其派生类。
pub fn derives_unity_object(model: &GameModel, index: u32) -> Result<bool, GameError> {
    let mut current = Some(index);
    for _ in 0..32 {
        let Some(index) = current else {
            return Ok(false);
        };
        if model.metadata().type_full_name(index)? == UNITY_OBJECT {
            return Ok(true);
        }
        current = parent_of(model, index)?;
    }
    Ok(false)
}

fn is_small_primitive(kind: u8) -> bool {
    matches!(
        kind,
        element::BOOLEAN | element::I1 | element::U1 | element::I2 | element::U2 | element::CHAR
    )
}

fn type_ser(model: &GameModel, ty: &Il2CppType, depth: u32) -> Result<Ser, GameError> {
    if depth > MAX_DEPTH {
        return Ok(Ser::Unknown);
    }
    Ok(match ty.kind {
        k if is_small_primitive(k) => Ser::Shape(FieldShape::Fixed(4)),
        element::I4 | element::U4 | element::R4 => Ser::Shape(FieldShape::Fixed(4)),
        element::I8 | element::U8 | element::R8 => Ser::Shape(FieldShape::Fixed(8)),
        element::VALUETYPE | element::CLASS => {
            let Some(def) = model.type_definition_of(ty)? else {
                return Ok(Ser::Unknown);
            };
            let td = model.metadata().type_definition(def)?;
            if td.is_enum() {
                let underlying = model
                    .fields(def)?
                    .into_iter()
                    .find(|f| !f.is_static && !f.is_const);
                return match underlying {
                    Some(f) => type_ser(model, &model.il2cpp_type(f.type_index)?, depth + 1),
                    None => Ok(Ser::Unknown),
                };
            }
            if ty.kind == element::VALUETYPE && model.metadata().type_full_name(def)? == UNITY_COLOR
            {
                return Ok(Ser::Shape(FieldShape::Fixed(COLOR_SIZE)));
            }
            if ty.kind == element::CLASS && derives_unity_object(model, def)? {
                return Ok(Ser::Shape(FieldShape::Fixed(PPTR_SIZE)));
            }
            if is_engine_or_runtime(&image_of(model, def)?) || td.is_interface() {
                return Ok(Ser::Unknown);
            }
            if td.flags & TYPE_SERIALIZABLE == 0 {
                return Ok(Ser::Skip);
            }
            inline_ser(model, def, depth + 1)?
        }
        element::SZARRAY => match model.element_type(ty)? {
            Some(item) => array_ser(model, &item, depth)?,
            None => Ser::Unknown,
        },
        element::GENERICINST => {
            let (base, args) = model.generic_instance(ty)?;
            let is_list = match model.type_definition_of(&base)? {
                Some(def) => model.metadata().type_full_name(def)? == LIST,
                None => false,
            };
            match args.as_slice() {
                [item] if is_list => array_ser(model, item, depth)?,
                _ => Ser::Unknown,
            }
        }
        _ => Ser::Unknown,
    })
}

fn array_ser(model: &GameModel, item: &Il2CppType, depth: u32) -> Result<Ser, GameError> {
    if is_small_primitive(item.kind) {
        return Ok(Ser::Unknown);
    }
    Ok(match type_ser(model, item, depth + 1)? {
        Ser::Shape(FieldShape::Fixed(n)) => Ser::Shape(FieldShape::Array(n)),
        Ser::Skip => Ser::Skip,
        _ => Ser::Shape(FieldShape::OpaqueArray),
    })
}

/// 可序列化的自定义类或结构体按字段内联（可序列化基类的字段在前）；只有全部字段定长时
/// 形状已知。
fn inline_ser(model: &GameModel, def: u32, depth: u32) -> Result<Ser, GameError> {
    let mut chain = vec![def];
    while let Some(parent) = parent_of(model, chain[chain.len() - 1])? {
        let name = model.metadata().type_full_name(parent)?;
        if name == "System.Object" || name == "System.ValueType" {
            break;
        }
        let td = model.metadata().type_definition(parent)?;
        if chain.len() > MAX_DEPTH as usize
            || td.flags & TYPE_SERIALIZABLE == 0
            || is_engine_or_runtime(&image_of(model, parent)?)
        {
            return Ok(Ser::Unknown);
        }
        chain.push(parent);
    }
    let mut size = 0;
    for &def in chain.iter().rev() {
        for f in model.fields(def)? {
            match field_ser(model, f.type_index, f.is_static || f.is_const, depth)? {
                Ser::Skip => {}
                Ser::Shape(FieldShape::Fixed(n)) => size += n,
                _ => return Ok(Ser::Unknown),
            }
        }
    }
    Ok(Ser::Shape(FieldShape::Fixed(size)))
}

fn field_ser(
    model: &GameModel,
    type_index: u32,
    is_static: bool,
    depth: u32,
) -> Result<Ser, GameError> {
    let ty = model.il2cpp_type(type_index)?;
    if is_static || ty.attrs & (FIELD_INIT_ONLY | FIELD_NOT_SERIALIZED) != 0 {
        return Ok(Ser::Skip);
    }
    if ty.attrs & FIELD_ACCESS_MASK != FIELD_PUBLIC {
        return Ok(Ser::Unknown);
    }
    type_ser(model, &ty, depth)
}

/// 推导脚本类型 `index` 的序列化字段（含游戏自定义基类的字段，基类在前；引擎基类没有
/// 托管序列化字段）。
pub fn script_layout(model: &GameModel, index: u32) -> Result<ScriptLayout, GameError> {
    let mut chain = Vec::new();
    let mut current = Some(index);
    while let Some(def) = current {
        if chain.len() > 32 || is_engine_or_runtime(&image_of(model, def)?) {
            break;
        }
        chain.push(def);
        current = parent_of(model, def)?;
    }
    let mut layout = ScriptLayout::default();
    for &def in chain.iter().rev() {
        for f in model.fields(def)? {
            let shape = match field_ser(model, f.type_index, f.is_static || f.is_const, 0)? {
                Ser::Skip => continue,
                Ser::Unknown => None,
                Ser::Shape(shape) => Some(shape),
            };
            layout.fields.push((f.name, shape));
        }
    }
    Ok(layout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registration::tests::sample;

    fn layout(fields: &[(&str, Option<FieldShape>)]) -> ScriptLayout {
        ScriptLayout {
            fields: fields.iter().map(|(n, s)| ((*n).to_owned(), *s)).collect(),
        }
    }

    fn put_i32(data: &mut Vec<u8>, v: i32) {
        data.extend_from_slice(&v.to_le_bytes());
    }

    fn put_pptr(data: &mut Vec<u8>, file_id: i32, path_id: i64) {
        put_i32(data, file_id);
        data.extend_from_slice(&path_id.to_le_bytes());
    }

    #[test]
    fn locates_fields_from_the_start() {
        use FieldShape::Fixed;
        let l = layout(&[
            ("Icon", Some(Fixed(12))),
            ("Kind", Some(Fixed(4))),
            ("Flag", Some(Fixed(4))),
            ("Target", Some(Fixed(12))),
            ("Label", None),
        ]);
        let mut data = Vec::new();
        put_pptr(&mut data, 0, 0);
        put_i32(&mut data, 7);
        put_i32(&mut data, 1);
        put_pptr(&mut data, 1, 42);
        put_i32(&mut data, 3);
        data.extend_from_slice(b"abc\0");
        assert_eq!(l.read_i32("Kind", &data), Some(7));
        assert_eq!(
            l.read_pptr("Target", &data),
            Some(PPtr {
                file_id: 1,
                path_id: 42
            })
        );
        assert_eq!(l.locate("Label", &data), None);
        assert_eq!(l.locate("Missing", &data), None);
        assert_eq!(l.read_pptr("Target", &data[..30]), None);
    }

    #[test]
    fn walks_over_arrays_from_the_start() {
        use FieldShape::{Array, Fixed};
        let l = layout(&[
            ("Kind", Some(Fixed(4))),
            ("Drops", Some(Array(24))),
            ("Bytes", Some(Array(2))),
            ("Target", Some(Fixed(12))),
            ("Tail", None),
        ]);
        for (drops, bytes) in [(0usize, 0usize), (2, 3)] {
            let mut data = Vec::new();
            put_i32(&mut data, 1);
            put_i32(&mut data, drops as i32);
            data.extend(std::iter::repeat_n(0xEE, drops * 24));
            put_i32(&mut data, bytes as i32);
            data.extend(std::iter::repeat_n(0xDD, bytes * 2));
            while !data.len().is_multiple_of(4) {
                data.push(0);
            }
            put_pptr(&mut data, 0, 8);
            data.extend_from_slice(b"tail");
            assert_eq!(l.read_pptr("Target", &data).map(|p| p.path_id), Some(8));
        }
        let mut bad = Vec::new();
        put_i32(&mut bad, 1);
        put_i32(&mut bad, -1);
        bad.extend_from_slice(&[0; 32]);
        assert_eq!(l.locate("Target", &bad), None);
        let mut short = Vec::new();
        put_i32(&mut short, 1);
        put_i32(&mut short, 1000);
        assert_eq!(l.locate("Target", &short), None);
    }

    #[test]
    fn locates_fields_from_the_end() {
        use FieldShape::{Array, Fixed};
        let l = layout(&[
            ("Label", None),
            ("Base", Some(Fixed(12))),
            ("Stats", Some(Array(12))),
            ("Id", Some(Fixed(4))),
            ("Retired", Some(Fixed(4))),
        ]);
        for count in [0usize, 1, 3] {
            for label in [&b"x\0\0\0"[..], &b"longer label\0\0\0\0"[..]] {
                let mut data = Vec::new();
                put_i32(&mut data, label.len() as i32);
                data.extend_from_slice(label);
                put_pptr(&mut data, 0, 99);
                put_i32(&mut data, count as i32);
                for i in 0..count {
                    put_i32(&mut data, i as i32);
                    put_i32(&mut data, 2);
                    put_i32(&mut data, 5);
                }
                put_i32(&mut data, 1234);
                put_i32(&mut data, 0);
                assert_eq!(
                    l.read_pptr("Base", &data),
                    Some(PPtr {
                        file_id: 0,
                        path_id: 99
                    }),
                    "{count} 条，标签 {} 字节",
                    label.len()
                );
            }
        }

        let no_array = layout(&[
            ("Label", None),
            ("Base", Some(Fixed(12))),
            ("Id", Some(Fixed(4))),
        ]);
        let mut data = vec![9u8; 7];
        put_pptr(&mut data, 2, 5);
        put_i32(&mut data, 1);
        assert_eq!(
            no_array.read_pptr("Base", &data).map(|p| p.path_id),
            Some(5)
        );

        let two_arrays = layout(&[
            ("Label", None),
            ("Base", Some(Fixed(12))),
            ("A", Some(Array(4))),
            ("B", Some(Array(4))),
        ]);
        assert_eq!(two_arrays.locate("Base", &[0u8; 64]), None);
        let unknown_after = layout(&[("Label", None), ("Base", Some(Fixed(12))), ("Tail", None)]);
        assert_eq!(unknown_after.locate("Base", &[0u8; 64]), None);
    }

    #[test]
    fn skips_opaque_arrays_only_when_empty() {
        use FieldShape::{Fixed, OpaqueArray};
        let l = layout(&[
            ("Kind", Some(Fixed(4))),
            ("Stats", Some(OpaqueArray)),
            ("Id", Some(Fixed(4))),
            ("Tail", Some(OpaqueArray)),
            ("Extra", Some(Fixed(4))),
        ]);
        let mut data = Vec::new();
        put_i32(&mut data, 1);
        put_i32(&mut data, 0);
        put_i32(&mut data, 77);
        put_i32(&mut data, 0);
        put_i32(&mut data, 5);
        assert_eq!(l.read_i32("Id", &data), Some(77));
        assert_eq!(l.read_i32("Extra", &data), Some(5));
        let mut filled = Vec::new();
        put_i32(&mut filled, 1);
        put_i32(&mut filled, 2);
        filled.extend_from_slice(&[0xEE; 10]);
        put_i32(&mut filled, 77);
        put_i32(&mut filled, 0);
        put_i32(&mut filled, 5);
        assert_eq!(
            l.read_i32("Id", &filled),
            None,
            "非空且形状未知，从末尾也无法越过"
        );
        let end = layout(&[("Stats", Some(OpaqueArray)), ("Id", Some(Fixed(4)))]);
        assert_eq!(end.read_i32("Id", &filled[4..]), Some(5), "从末尾倒推");
    }

    #[test]
    fn ambiguous_array_counts_are_rejected() {
        use FieldShape::{Array, Fixed};
        let l = layout(&[
            ("Label", None),
            ("Base", Some(Fixed(4))),
            ("Values", Some(Array(4))),
        ]);
        // 末尾依次为 1、0、1、0：既可解释为 0 个元素，也可解释为 1 个元素。
        let mut data = vec![0u8; 8];
        put_i32(&mut data, 1);
        put_i32(&mut data, 0);
        put_i32(&mut data, 1);
        put_i32(&mut data, 0);
        assert_eq!(l.locate("Base", &data), None);
    }

    #[test]
    fn derives_layout_from_metadata() {
        let (pe, md) = sample();
        let model = GameModel::from_parts(pe, md).unwrap();
        assert_eq!(
            script_layout(&model, 1).unwrap(),
            layout(&[("count", Some(FieldShape::Fixed(4)))])
        );
        assert!(!derives_unity_object(&model, 1).unwrap());
        assert!(matches!(
            type_ser(&model, &model.il2cpp_type(1).unwrap(), 0).unwrap(),
            Ser::Shape(FieldShape::Fixed(4))
        ));
    }
}
