//! 把 metadata 与 GameAssembly.dll 中的注册结构合并成可查询的类型视图：
//! 类型名、字段（类型、静态/常量、token、偏移）、方法、枚举常量，以及字段偏移自检。

use std::path::Path;

use serde::Serialize;

use crate::error::GameError;
use crate::install::GameInstall;
use crate::metadata::{ConstantValue, Metadata, element};
use crate::pe::PeImage;
use crate::registration::{Il2CppType, MetadataRegistration, read_type_at_va};

/// 引用类型对象头（`Il2CppObject`：klass 与 monitor 两个指针）的大小。
pub const OBJECT_HEADER_SIZE: i32 = 16;
const MAX_TYPE_NAME_DEPTH: u32 = 16;

/// 类型全名的写法。两种写法只在嵌套类型、泛型与反引号元数上不同，基础类型都写成 `System.Int32` 等。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeNameFormat {
    /// 本项目的显示写法（`layouts.json`、识别规则与诊断输出）：嵌套类型 `外层+内层`，
    /// 泛型实参以 `, ` 分隔，泛型类型定义保留反引号元数（例如 ``List`1``）。
    Display,
    /// 进程内 `il2cpp_type_get_name` 的写法（IL2CPP 的 IL 名称格式，`docs/gap-spec.md` 第 8 节）：
    /// 嵌套类型以 `.` 接在外层之后，每段名称去掉反引号与元数，泛型实参写成 `<A,B>`（逗号后无空格），
    /// 泛型类型定义本身写出形参名 `<T>`。`actions.json` 的参数与返回类型必须用这种写法，
    /// 组件逐字比较。
    Il2cpp,
}

/// 按 [`TypeNameFormat::Il2cpp`] 写类名：`命名空间.外层.内层`，每段去掉反引号及其后的元数；
/// `generic_params` 非空时接 `<T,U>`。
pub fn il2cpp_class_name(namespace: &str, chain: &[&str], generic_params: &[&str]) -> String {
    let mut out = String::new();
    if !namespace.is_empty() {
        out.push_str(namespace);
        out.push('.');
    }
    let names: Vec<&str> = chain
        .iter()
        .map(|n| n.split_once('`').map_or(*n, |(head, _)| head))
        .collect();
    out.push_str(&names.join("."));
    if !generic_params.is_empty() {
        out.push('<');
        out.push_str(&generic_params.join(","));
        out.push('>');
    }
    out
}

/// 泛型实例的全名：`base` 是定义部分已按 `format` 写好的名称。
pub fn generic_instance_name(base: &str, args: &[String], format: TypeNameFormat) -> String {
    match format {
        TypeNameFormat::Display => {
            // 显示写法的定义名带 `` `N ``，实例名去掉它（与旧输出保持一致）。
            let base = base.rfind('`').map_or(base, |tick| &base[..tick]);
            format!("{base}<{}>", args.join(", "))
        }
        TypeNameFormat::Il2cpp => format!("{base}<{}>", args.join(",")),
    }
}

/// 字段视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldInfo {
    /// 字段名。
    pub name: String,
    /// 字段类型全名。
    #[serde(rename = "type")]
    pub type_name: String,
    /// 字段类型在类型表中的索引。
    #[serde(skip)]
    pub type_index: u32,
    /// 元数据 token。
    pub token: u32,
    /// 是否静态。
    #[serde(rename = "static")]
    pub is_static: bool,
    /// 是否常量。
    #[serde(rename = "const")]
    pub is_const: bool,
    /// 偏移：实例字段为对象内偏移（引用类型自对象起点计、含对象头；值类型为未装箱时的偏移），
    /// 静态字段为静态区内偏移；常量与没有偏移表的字段为 `None`。
    pub offset: Option<i32>,
}

/// 参数视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ParameterInfo {
    /// 参数名。
    pub name: String,
    /// 参数类型全名。
    #[serde(rename = "type")]
    pub type_name: String,
}

/// 方法视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MethodInfo {
    /// 方法名。
    pub name: String,
    /// 返回类型全名。
    pub return_type: String,
    /// 参数。
    pub parameters: Vec<ParameterInfo>,
    /// 元数据 token。
    pub token: u32,
    /// 是否静态。
    #[serde(rename = "static")]
    pub is_static: bool,
}

/// 枚举常量。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnumConstant {
    /// 成员名。
    pub name: String,
    /// 数值。
    pub value: i64,
}

/// 类型视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TypeInfo {
    /// 类型定义索引。
    pub index: u32,
    /// 命名空间（嵌套类型取最外层）。
    pub namespace: String,
    /// 类型名。
    pub name: String,
    /// 全名。
    pub full_name: String,
    /// 所在镜像。
    pub image: Option<String>,
    /// 基类全名。
    pub parent: Option<String>,
    /// 元数据 token。
    pub token: u32,
    /// 是否值类型。
    pub is_value_type: bool,
    /// 是否枚举。
    pub is_enum: bool,
    /// 是否接口。
    pub is_interface: bool,
    /// 是否泛型类型定义。
    pub is_generic: bool,
    /// 实例大小（引用类型含对象头）。
    pub instance_size: Option<u32>,
}

/// 合并后的游戏类型模型。
#[derive(Debug)]
pub struct GameModel {
    pe: PeImage,
    metadata: Metadata,
    registration: MetadataRegistration,
}

impl GameModel {
    /// 从已确认的游戏安装加载。
    pub fn load(install: &GameInstall) -> Result<Self, GameError> {
        Self::open(&install.game_assembly, &install.global_metadata)
    }

    /// 读取两个文件并定位注册结构。
    pub fn open(game_assembly: &Path, global_metadata: &Path) -> Result<Self, GameError> {
        let metadata = Metadata::open(global_metadata)?;
        let pe = PeImage::open(game_assembly)?;
        Self::from_parts(pe, metadata)
    }

    /// 由已解析的文件构建。
    pub fn from_parts(pe: PeImage, metadata: Metadata) -> Result<Self, GameError> {
        let registration = MetadataRegistration::locate(&pe, &metadata)?;
        Ok(Self {
            pe,
            metadata,
            registration,
        })
    }

    /// metadata。
    pub fn metadata(&self) -> &Metadata {
        &self.metadata
    }

    /// PE 映像。
    pub fn pe(&self) -> &PeImage {
        &self.pe
    }

    /// 注册结构。
    pub fn registration(&self) -> &MetadataRegistration {
        &self.registration
    }

    /// 类型定义总数。
    pub fn type_count(&self) -> u32 {
        self.metadata.type_definitions().len() as u32
    }

    /// 类型视图。
    pub fn type_info(&self, index: u32) -> Result<TypeInfo, GameError> {
        let md = &self.metadata;
        let td = md.type_definition(index)?;
        let parent = match td.parent {
            Some(p) => Some(self.type_name_by_index(p)?),
            None => None,
        };
        Ok(TypeInfo {
            index,
            namespace: md.type_namespace(index)?.to_owned(),
            name: md.type_name(index)?.to_owned(),
            full_name: md.type_full_name(index)?,
            image: md.image_name_of(index)?.map(str::to_owned),
            parent,
            token: td.token,
            is_value_type: td.is_value_type(),
            is_enum: td.is_enum(),
            is_interface: td.is_interface(),
            is_generic: td.is_generic(),
            instance_size: self.registration.type_sizes(index).map(|s| s.instance_size),
        })
    }

    /// 类型表索引对应的类型全名（本项目的显示写法，见 [`TypeNameFormat::Display`]）。
    pub fn type_name_by_index(&self, type_index: u32) -> Result<String, GameError> {
        self.type_name(
            self.registration.type_at(type_index)?,
            0,
            TypeNameFormat::Display,
        )
    }

    /// 类型表索引对应的类型全名，写法与进程内 `il2cpp_type_get_name` 相同
    /// （[`TypeNameFormat::Il2cpp`]）；`actions.json` 的参数与返回类型用这种写法。
    pub fn runtime_type_name_by_index(&self, type_index: u32) -> Result<String, GameError> {
        self.type_name(
            self.registration.type_at(type_index)?,
            0,
            TypeNameFormat::Il2cpp,
        )
    }

    /// 类型定义的类名部分（不含泛型实参）。
    fn class_name(
        &self,
        index: u32,
        format: TypeNameFormat,
        with_generic_params: bool,
    ) -> Result<String, GameError> {
        match format {
            TypeNameFormat::Display => self.metadata.type_full_name(index),
            TypeNameFormat::Il2cpp => {
                let md = &self.metadata;
                let mut chain = vec![md.type_name(index)?];
                let mut current = index;
                while let Some(outer) = md.declaring_type_of(current) {
                    chain.push(md.type_name(outer)?);
                    current = outer;
                }
                chain.reverse();
                let namespace = md.string(md.type_definition(current)?.namespace_index)?;
                // 运行时对泛型类型定义本身（不是实例）会在名称后写出形参名。
                let mut params = Vec::new();
                if with_generic_params
                    && let Some(container) = md.type_definition(index)?.generic_container
                {
                    let c = md
                        .generic_container(container)
                        .ok_or_else(|| invalid("泛型容器索引越界"))?;
                    if let Some(start) = c.generic_parameter_start {
                        for i in start..start.saturating_add(c.type_argc) {
                            let p = md
                                .generic_parameter(i)
                                .ok_or_else(|| invalid("泛型参数索引越界"))?;
                            params.push(md.string(p.name_index)?);
                        }
                    }
                }
                Ok(il2cpp_class_name(namespace, &chain, &params))
            }
        }
    }

    /// 类型表索引对应的类型记录。
    pub fn il2cpp_type(&self, type_index: u32) -> Result<Il2CppType, GameError> {
        self.registration.type_at(type_index).copied()
    }

    /// 若类型记录直接指向类型定义（类、值类型或泛型实例的定义），返回该定义索引。
    pub fn type_definition_of(&self, ty: &Il2CppType) -> Result<Option<u32>, GameError> {
        match ty.kind {
            element::CLASS | element::VALUETYPE => Ok(Some(index_u32(ty.data)?)),
            element::GENERICINST => {
                let (base, _) = self.generic_instance(ty)?;
                self.type_definition_of(&base)
            }
            _ => Ok(None),
        }
    }

    /// 泛型实例的定义类型与类型实参。
    pub fn generic_instance(
        &self,
        ty: &Il2CppType,
    ) -> Result<(Il2CppType, Vec<Il2CppType>), GameError> {
        if ty.kind != element::GENERICINST {
            return Err(invalid("不是泛型实例类型"));
        }
        let class = ty.data;
        let base = read_type_at_va(&self.pe, self.pe.u64_at_va(class, "Il2CppGenericClass")?)?;
        let inst = self.pe.u64_at_va(class + 8, "Il2CppGenericClass")?;
        let argc = self.pe.u32_at_va(inst, "Il2CppGenericInst")?;
        if argc > 64 {
            return Err(invalid(format!("泛型实参数量 {argc} 不合理")));
        }
        let argv = self.pe.u64_at_va(inst + 8, "Il2CppGenericInst")?;
        let mut args = Vec::with_capacity(argc as usize);
        for i in 0..u64::from(argc) {
            let ptr = self.pe.u64_at_va(argv + 8 * i, "泛型实参")?;
            args.push(read_type_at_va(&self.pe, ptr)?);
        }
        Ok((base, args))
    }

    /// 数组或指针的元素类型。
    pub fn element_type(&self, ty: &Il2CppType) -> Result<Option<Il2CppType>, GameError> {
        match ty.kind {
            element::SZARRAY | element::PTR => read_type_at_va(&self.pe, ty.data).map(Some),
            element::ARRAY => {
                let etype = self.pe.u64_at_va(ty.data, "Il2CppArrayType")?;
                read_type_at_va(&self.pe, etype).map(Some)
            }
            _ => Ok(None),
        }
    }

    fn type_name(
        &self,
        ty: &Il2CppType,
        depth: u32,
        format: TypeNameFormat,
    ) -> Result<String, GameError> {
        if depth > MAX_TYPE_NAME_DEPTH {
            return Err(invalid("类型嵌套过深"));
        }
        let mut name = match ty.kind {
            element::VOID => "System.Void".to_owned(),
            element::BOOLEAN => "System.Boolean".to_owned(),
            element::CHAR => "System.Char".to_owned(),
            element::I1 => "System.SByte".to_owned(),
            element::U1 => "System.Byte".to_owned(),
            element::I2 => "System.Int16".to_owned(),
            element::U2 => "System.UInt16".to_owned(),
            element::I4 => "System.Int32".to_owned(),
            element::U4 => "System.UInt32".to_owned(),
            element::I8 => "System.Int64".to_owned(),
            element::U8 => "System.UInt64".to_owned(),
            element::R4 => "System.Single".to_owned(),
            element::R8 => "System.Double".to_owned(),
            element::STRING => "System.String".to_owned(),
            element::OBJECT => "System.Object".to_owned(),
            element::I => "System.IntPtr".to_owned(),
            element::U => "System.UIntPtr".to_owned(),
            element::TYPEDBYREF => "System.TypedReference".to_owned(),
            element::FNPTR => "System.IntPtr".to_owned(),
            element::CLASS | element::VALUETYPE => {
                self.class_name(index_u32(ty.data)?, format, true)?
            }
            element::VAR | element::MVAR => {
                let param = self
                    .metadata
                    .generic_parameter(index_u32(ty.data)?)
                    .ok_or_else(|| invalid("泛型参数索引越界"))?;
                self.metadata.string(param.name_index)?.to_owned()
            }
            element::SZARRAY | element::PTR | element::ARRAY => {
                let inner = self
                    .element_type(ty)?
                    .ok_or_else(|| invalid("数组缺少元素类型"))?;
                let inner = self.type_name(&inner, depth + 1, format)?;
                match ty.kind {
                    element::SZARRAY => format!("{inner}[]"),
                    element::PTR => format!("{inner}*"),
                    _ => {
                        let rank = self
                            .pe
                            .read_va(ty.data + 8, 1, "Il2CppArrayType")?
                            .first()
                            .copied()
                            .unwrap_or(1);
                        format!("{inner}[{}]", ",".repeat(usize::from(rank.max(1)) - 1))
                    }
                }
            }
            element::GENERICINST => {
                let (base, args) = self.generic_instance(ty)?;
                // 运行时写泛型实例时，定义部分只写类名（不带形参），再接实参。
                let base = match (format, base.kind) {
                    (TypeNameFormat::Il2cpp, element::CLASS | element::VALUETYPE) => {
                        self.class_name(index_u32(base.data)?, format, false)?
                    }
                    _ => self.type_name(&base, depth + 1, format)?,
                };
                let args = args
                    .iter()
                    .map(|a| self.type_name(a, depth + 1, format))
                    .collect::<Result<Vec<_>, _>>()?;
                generic_instance_name(&base, &args, format)
            }
            other => return Err(invalid(format!("无法命名类型种类 0x{other:02X}"))),
        };
        if ty.byref {
            name.push('&');
        }
        Ok(name)
    }

    /// 类型的静态字段偏移表。泛型类型定义（含嵌套在泛型类型中的类型）的表只是占位，
    /// 真实偏移由运行时按实例化类型计算，因此视为没有偏移表。
    fn static_offsets(&self, index: u32) -> Result<Option<&[i32]>, GameError> {
        if self.metadata.type_definition(index)?.is_generic() {
            return Ok(None);
        }
        Ok(self.registration.field_offsets(index))
    }

    /// 类型的全部字段。
    pub fn fields(&self, index: u32) -> Result<Vec<FieldInfo>, GameError> {
        let md = &self.metadata;
        let td = md.type_definition(index)?;
        let offsets = self.static_offsets(index)?;
        let mut out = Vec::new();
        for (local, global) in md.field_range(index)?.enumerate() {
            let field = md.field(global)?;
            let ty = self.registration.type_at(field.type_index)?;
            let is_const = ty.is_literal();
            let is_static = ty.is_static() || is_const;
            let raw = offsets.and_then(|o| o.get(local)).copied();
            let offset = if is_const {
                None
            } else if !is_static && td.is_value_type() {
                raw.map(|o| o - OBJECT_HEADER_SIZE)
            } else {
                raw
            };
            out.push(FieldInfo {
                name: md.string(field.name_index)?.to_owned(),
                type_name: self.type_name(ty, 0, TypeNameFormat::Display)?,
                type_index: field.type_index,
                token: field.token,
                is_static,
                is_const,
                offset,
            });
        }
        Ok(out)
    }

    /// 类型的全部方法。
    pub fn methods(&self, index: u32) -> Result<Vec<MethodInfo>, GameError> {
        let md = &self.metadata;
        let mut out = Vec::new();
        for global in md.method_range(index)? {
            let method = md.method(global)?;
            let return_type = match method.return_type {
                Some(t) => self.type_name_by_index(t)?,
                None => "System.Void".to_owned(),
            };
            let parameters = md
                .method_parameters(method)
                .iter()
                .map(|p| {
                    Ok(ParameterInfo {
                        name: md.string(p.name_index)?.to_owned(),
                        type_name: self.type_name_by_index(p.type_index)?,
                    })
                })
                .collect::<Result<Vec<_>, GameError>>()?;
            out.push(MethodInfo {
                name: md.string(method.name_index)?.to_owned(),
                return_type,
                parameters,
                token: method.token,
                is_static: method.is_static(),
            });
        }
        Ok(out)
    }

    /// 枚举类型的全部常量；非枚举类型返回空列表。
    pub fn enum_constants(&self, index: u32) -> Result<Vec<EnumConstant>, GameError> {
        let md = &self.metadata;
        if !md.type_definition(index)?.is_enum() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for global in md.field_range(index)? {
            let field = md.field(global)?;
            if !self.registration.type_at(field.type_index)?.is_literal() {
                continue;
            }
            let name = md.string(field.name_index)?;
            let default = md
                .field_default(global)
                .ok_or_else(|| invalid(format!("枚举常量 {name} 缺少默认值")))?;
            let kind = self.constant_kind(default.type_index)?;
            let value = match md.decode_constant(default.data_index, kind)? {
                ConstantValue::Integer(v) => i64::try_from(v)
                    .map_err(|_| invalid(format!("枚举常量 {name} 的值超出 i64 范围")))?,
                ConstantValue::Bool(b) => i64::from(b),
                other => {
                    return Err(invalid(format!("枚举常量 {name} 不是整数：{other:?}")));
                }
            };
            out.push(EnumConstant {
                name: name.to_owned(),
                value,
            });
        }
        Ok(out)
    }

    /// 默认值记录的类型种类；若为枚举则取其 `value__` 的基础类型。
    fn constant_kind(&self, type_index: u32) -> Result<u8, GameError> {
        let ty = self.registration.type_at(type_index)?;
        if ty.kind != element::VALUETYPE {
            return Ok(ty.kind);
        }
        let enum_index = index_u32(ty.data)?;
        let underlying = self
            .underlying_enum_type(enum_index)?
            .ok_or_else(|| invalid("常量的值类型不是枚举"))?;
        Ok(underlying.kind)
    }

    /// 字段类型的标量元素种类：基础数值类型（含 bool、char）返回自身种类，枚举返回其基础类型的
    /// 种类，其他类型返回 `None`。
    pub fn scalar_kind(&self, type_index: u32) -> Result<Option<u8>, GameError> {
        let ty = self.registration.type_at(type_index)?;
        if ty.byref {
            return Ok(None);
        }
        match ty.kind {
            element::BOOLEAN..=element::R8 => Ok(Some(ty.kind)),
            element::VALUETYPE => Ok(self
                .underlying_enum_type(index_u32(ty.data)?)?
                .map(|underlying| underlying.kind)),
            _ => Ok(None),
        }
    }

    fn underlying_enum_type(&self, index: u32) -> Result<Option<Il2CppType>, GameError> {
        let md = &self.metadata;
        if !md.type_definition(index)?.is_enum() {
            return Ok(None);
        }
        for global in md.field_range(index)? {
            let field = md.field(global)?;
            let ty = self.registration.type_at(field.type_index)?;
            if !ty.is_static() && !ty.is_literal() {
                return Ok(Some(*ty));
            }
        }
        Ok(None)
    }

    /// 已知大小的类型返回 `(大小, 对齐要求)`；泛型参数、值类型泛型实例等返回 `None`。
    fn storage(&self, ty: &Il2CppType) -> Result<Option<(i32, i32)>, GameError> {
        if ty.byref {
            return Ok(Some((8, 8)));
        }
        Ok(match ty.kind {
            element::BOOLEAN | element::I1 | element::U1 => Some((1, 1)),
            element::CHAR | element::I2 | element::U2 => Some((2, 2)),
            element::I4 | element::U4 | element::R4 => Some((4, 4)),
            element::I8 | element::U8 | element::R8 => Some((8, 8)),
            element::I
            | element::U
            | element::PTR
            | element::FNPTR
            | element::STRING
            | element::CLASS
            | element::OBJECT
            | element::SZARRAY
            | element::ARRAY => Some((8, 8)),
            element::VALUETYPE => {
                let index = index_u32(ty.data)?;
                if let Some(underlying) = self.underlying_enum_type(index)? {
                    return self.storage(&underlying);
                }
                self.registration.type_sizes(index).and_then(|s| {
                    i32::try_from(s.instance_size)
                        .ok()
                        .map(|size| (size - OBJECT_HEADER_SIZE, 1))
                })
            }
            element::GENERICINST => {
                let (base, _) = self.generic_instance(ty)?;
                if base.kind == element::CLASS {
                    Some((8, 8))
                } else {
                    None
                }
            }
            _ => None,
        })
    }

    /// 对一个类型的全部字段偏移做自检：实例字段必须有偏移，位于对象范围内、不落入对象头或
    /// 基类区域、按声明顺序单调且互不重叠（显式布局除外）、按自然对齐（自定义打包除外）；
    /// 静态字段必须位于静态区内。
    pub fn check_offsets(&self, index: u32) -> Result<(), GameError> {
        let md = &self.metadata;
        let td = md.type_definition(index)?;
        let type_name = md.type_full_name(index)?;
        let fail = |field: &str, reason: String| GameError::OffsetCheck {
            type_name: type_name.clone(),
            field: field.to_owned(),
            reason,
        };
        let sizes = self
            .registration
            .type_sizes(index)
            .ok_or_else(|| fail("-", "缺少类型大小".to_owned()))?;
        let instance_size = i32::try_from(sizes.instance_size)
            .map_err(|_| fail("-", "实例大小超出范围".to_owned()))?;
        let (region_start, region_end) = if td.is_value_type() {
            (0, instance_size - OBJECT_HEADER_SIZE)
        } else {
            (self.parent_instance_size(index)?, instance_size)
        };
        let fields = self.fields(index)?;
        let mut previous_end: Option<i32> = None;
        for field in &fields {
            if field.is_const {
                continue;
            }
            let ty = self.registration.type_at(field.type_index)?;
            let storage = self.storage(ty)?;
            let offset = field
                .offset
                .ok_or_else(|| fail(&field.name, "缺少偏移".to_owned()))?;
            if field.is_static {
                if offset < 0 {
                    // 线程静态字段的偏移带最高位标记，存放在独立的线程静态区。
                    continue;
                }
                let end = offset + storage.map_or(0, |(size, _)| size);
                if end > sizes.static_fields_size as i32 {
                    return Err(fail(
                        &field.name,
                        format!(
                            "静态偏移 {offset} 超出静态区大小 {}",
                            sizes.static_fields_size
                        ),
                    ));
                }
                continue;
            }
            if offset < region_start {
                return Err(fail(
                    &field.name,
                    format!("偏移 {offset} 落入对象头或基类区域（应不小于 {region_start}）"),
                ));
            }
            let end = offset + storage.map_or(1, |(size, _)| size.max(0));
            if end > region_end {
                return Err(fail(
                    &field.name,
                    format!("偏移 {offset} 加字段大小超出实例范围 {region_end}"),
                ));
            }
            if !td.is_explicit_layout() {
                if let Some(prev) = previous_end
                    && offset < prev
                {
                    return Err(fail(
                        &field.name,
                        format!("偏移 {offset} 与前一个字段（结束于 {prev}）重叠或顺序倒退"),
                    ));
                }
                previous_end = Some(if storage.is_some() { end } else { offset + 1 });
            }
            if let Some((_, align)) = storage
                && !td.is_explicit_layout()
                && !td.has_custom_packing()
                && offset % align != 0
            {
                return Err(fail(
                    &field.name,
                    format!("偏移 {offset} 未按 {align} 字节对齐"),
                ));
            }
        }
        Ok(())
    }

    fn parent_instance_size(&self, index: u32) -> Result<i32, GameError> {
        let Some(parent) = self.metadata.type_definition(index)?.parent else {
            return Ok(OBJECT_HEADER_SIZE);
        };
        let parent = self.registration.type_at(parent)?;
        if parent.kind != element::CLASS {
            return Ok(OBJECT_HEADER_SIZE);
        }
        Ok(self
            .registration
            .type_sizes(index_u32(parent.data)?)
            .and_then(|s| i32::try_from(s.instance_size).ok())
            .unwrap_or(OBJECT_HEADER_SIZE)
            .max(OBJECT_HEADER_SIZE))
    }

    /// 对全部有偏移表的非泛型类型做自检，返回 `(检查的类型数, 失败列表)`。
    pub fn check_all_offsets(&self) -> (usize, Vec<GameError>) {
        let mut checked = 0;
        let mut failures = Vec::new();
        for index in 0..self.type_count() {
            if !matches!(self.static_offsets(index), Ok(Some(_))) {
                continue;
            }
            checked += 1;
            if let Err(err) = self.check_offsets(index) {
                failures.push(err);
            }
        }
        (checked, failures)
    }
}

fn index_u32(value: u64) -> Result<u32, GameError> {
    u32::try_from(value).map_err(|_| invalid(format!("索引 {value} 超出范围")))
}

fn invalid(reason: impl Into<String>) -> GameError {
    GameError::InvalidIl2Cpp {
        reason: reason.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::tests::MetadataBuilder;
    use crate::registration::tests::{RegistrationBuilder, sample};

    fn model() -> GameModel {
        let (pe, md) = sample();
        GameModel::from_parts(pe, md).unwrap()
    }

    #[test]
    fn resolves_fields_enums_and_methods() {
        let model = model();
        let color = model.type_info(0).unwrap();
        assert_eq!(color.full_name, "Demo.Color");
        assert!(color.is_enum && color.is_value_type);
        assert_eq!(color.instance_size, Some(20));

        let fields = model.fields(0).unwrap();
        assert_eq!(fields[0].name, "value__");
        assert_eq!(fields[0].type_name, "System.Int32");
        assert_eq!(fields[0].offset, Some(0));
        assert!(fields[1].is_const && fields[1].is_static);
        assert_eq!(fields[1].offset, None);
        assert_eq!(fields[1].type_name, "Demo.Color");

        let constants = model.enum_constants(0).unwrap();
        assert_eq!(
            constants,
            vec![
                EnumConstant {
                    name: "Red".to_owned(),
                    value: 0
                },
                EnumConstant {
                    name: "Blue".to_owned(),
                    value: -3
                },
            ]
        );
        assert!(model.enum_constants(1).unwrap().is_empty());

        let boxed = model.fields(1).unwrap();
        assert_eq!(boxed[0].offset, Some(16));
        let methods = model.methods(1).unwrap();
        assert_eq!(methods[0].name, "Get");
        assert_eq!(methods[0].return_type, "System.Int32");
        assert_eq!(methods[0].parameters[0].name, "index");
        assert!(methods[0].is_static);
    }

    #[test]
    fn offset_checks_pass_and_detect_violations() {
        let model = model();
        model.check_offsets(0).unwrap();
        model.check_offsets(1).unwrap();
        model.check_offsets(2).unwrap();
        let (checked, failures) = model.check_all_offsets();
        assert_eq!(checked, 2);
        assert!(failures.is_empty());

        for (bad, reason) in [(8, "对象头"), (22, "实例范围"), (18, "对齐")] {
            let mut builder = RegistrationBuilder::new();
            builder.box_count_offset = bad;
            let pe = PeImage::parse(builder.build_pe()).unwrap();
            let md = Metadata::parse(MetadataBuilder::new().build()).unwrap();
            let model = GameModel::from_parts(pe, md).unwrap();
            let err = model.check_offsets(1).unwrap_err();
            assert!(
                matches!(&err, GameError::OffsetCheck { field, reason: r, .. } if field == "count" && r.contains(reason)),
                "偏移 {bad} 应因{reason}失败，实际：{err}"
            );
        }
    }

    /// 类型全名约定的夹具（虚构名称）：同一个类型在两种写法下的文本。生成器写 `actions.json`
    /// 用右列，组件经 `il2cpp_type_get_name` 读到的也是右列，两端逐字比较。
    #[test]
    fn type_name_conventions_fixture() {
        let pair = vec!["System.Int32".to_owned(), "System.Int32".to_owned()];
        assert_eq!(
            generic_instance_name("System.ValueTuple`2", &pair, TypeNameFormat::Display),
            "System.ValueTuple<System.Int32, System.Int32>"
        );
        assert_eq!(
            generic_instance_name(
                &il2cpp_class_name("System", &["ValueTuple`2"], &[]),
                &pair,
                TypeNameFormat::Il2cpp
            ),
            "System.ValueTuple<System.Int32,System.Int32>"
        );
        // 嵌套类型：显示写法 `Fixture.Outer+Inner`，运行时写法 `Fixture.Outer.Inner`。
        assert_eq!(
            il2cpp_class_name("Fixture", &["Outer", "Inner"], &[]),
            "Fixture.Outer.Inner"
        );
        // 没有命名空间的类型只写类名；编译器生成的嵌套类型名原样保留。
        assert_eq!(il2cpp_class_name("", &["Tier"], &[]), "Tier");
        assert_eq!(il2cpp_class_name("", &["Panel", "<>c"], &[]), "Panel.<>c");
        // 泛型类型定义本身：去掉每段的反引号元数，写出形参名。
        assert_eq!(
            il2cpp_class_name("Fixture", &["Box`1", "Slot`2"], &["T", "U"]),
            "Fixture.Box.Slot<T,U>"
        );
        // 嵌套的泛型实例实参也逐层用同一写法。
        let inner = generic_instance_name(
            &il2cpp_class_name("Fixture", &["Bag`1"], &[]),
            &["Fixture.Outer.Inner".to_owned()],
            TypeNameFormat::Il2cpp,
        );
        assert_eq!(inner, "Fixture.Bag<Fixture.Outer.Inner>");
        assert_eq!(
            generic_instance_name(
                &il2cpp_class_name("Fixture", &["Map`2"], &[]),
                &["System.String".to_owned(), inner],
                TypeNameFormat::Il2cpp
            ),
            "Fixture.Map<System.String,Fixture.Bag<Fixture.Outer.Inner>>"
        );
    }

    #[test]
    fn runtime_names_match_display_for_plain_types() {
        let model = model();
        let fields = model.fields(0).unwrap();
        for f in &fields {
            assert_eq!(
                model.runtime_type_name_by_index(f.type_index).unwrap(),
                f.type_name,
                "非嵌套、非泛型类型两种写法相同"
            );
        }
    }
}
