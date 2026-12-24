//! 逻辑类型识别（`docs/game-spec.md` 第 2.5 节）。
//!
//! 识别只依据字段结构与类型之间的引用关系，不依赖游戏类型的名称（游戏中部分类型名已混淆）。
//! 只使用 .NET 与 Unity 引擎中固定不变的类型名（`System.Object`、`Dictionary`2`、
//! `UnityEngine.ScriptableObject`）。每一步都要求恰好一个候选，否则报错。规则与依据的说明见
//! `docs/game-types.md`。

use std::collections::{BTreeMap, BTreeSet};

use crate::error::GameError;
use crate::metadata::element;
use crate::model::GameModel;
use crate::registration::Il2CppType;

const SYSTEM_OBJECT: &str = "System.Object";
const DICTIONARY: &str = "System.Collections.Generic.Dictionary`2";
const SCRIPTABLE_OBJECT: &str = "UnityEngine.ScriptableObject";
const MAX_SLOT_FIELDS: usize = 8;
const MAX_PARENT_DEPTH: u32 = 64;

/// 逻辑键。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LogicalKey {
    /// 角色背包容器。
    Inventory,
    /// 仓库容器。
    Storage,
    /// 容器中的一个格子。
    Slot,
    /// 物品静态定义。
    ItemDefinition,
    /// 掉落时生成的装备实例。
    ItemInstance,
    /// 单条词条。
    Affix,
    /// 物品唯一 ID 到装备实例的全局表。
    ItemRegistry,
    /// 词条属性枚举。
    StatType,
}

impl LogicalKey {
    /// 全部逻辑键，按规范表格顺序。
    pub const ALL: [LogicalKey; 8] = [
        LogicalKey::Inventory,
        LogicalKey::Storage,
        LogicalKey::Slot,
        LogicalKey::ItemDefinition,
        LogicalKey::ItemInstance,
        LogicalKey::Affix,
        LogicalKey::ItemRegistry,
        LogicalKey::StatType,
    ];

    /// 规范中的键名。
    pub fn as_str(self) -> &'static str {
        match self {
            LogicalKey::Inventory => "inventory",
            LogicalKey::Storage => "storage",
            LogicalKey::Slot => "slot",
            LogicalKey::ItemDefinition => "item_definition",
            LogicalKey::ItemInstance => "item_instance",
            LogicalKey::Affix => "affix",
            LogicalKey::ItemRegistry => "item_registry",
            LogicalKey::StatType => "stat_type",
        }
    }
}

/// 每个逻辑键对应的类型定义索引。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogicalTypes {
    types: BTreeMap<LogicalKey, u32>,
}

impl LogicalTypes {
    /// 逻辑键对应的类型定义索引。
    pub fn get(&self, key: LogicalKey) -> Option<u32> {
        self.types.get(&key).copied()
    }

    /// 按规范顺序列出 `(逻辑键, 类型定义索引)`。
    pub fn iter(&self) -> impl Iterator<Item = (LogicalKey, u32)> + '_ {
        LogicalKey::ALL
            .into_iter()
            .filter_map(|key| self.get(key).map(|index| (key, index)))
    }
}

#[derive(Debug, Clone, Copy)]
struct Field {
    ty: Il2CppType,
    is_static: bool,
}

struct Scan<'a> {
    model: &'a GameModel,
}

impl Scan<'_> {
    fn fields(&self, index: u32) -> Result<Vec<Field>, GameError> {
        let md = self.model.metadata();
        let mut out = Vec::new();
        for global in md.field_range(index)? {
            let ty = self.model.il2cpp_type(md.field(global)?.type_index)?;
            if ty.is_literal() {
                continue;
            }
            out.push(Field {
                ty,
                is_static: ty.is_static(),
            });
        }
        Ok(out)
    }

    fn instance_fields(&self, index: u32) -> Result<Vec<Il2CppType>, GameError> {
        Ok(self
            .fields(index)?
            .into_iter()
            .filter(|f| !f.is_static)
            .map(|f| f.ty)
            .collect())
    }

    fn is_plain_class(&self, index: u32) -> Result<bool, GameError> {
        let td = self.model.metadata().type_definition(index)?;
        Ok(!td.is_value_type() && !td.is_interface() && !td.is_generic())
    }

    fn is_enum(&self, index: u32) -> Result<bool, GameError> {
        Ok(self.model.metadata().type_definition(index)?.is_enum())
    }

    fn is_struct(&self, index: u32) -> Result<bool, GameError> {
        let td = self.model.metadata().type_definition(index)?;
        Ok(td.is_value_type() && !td.is_enum() && !td.is_generic())
    }

    fn class_of(ty: &Il2CppType) -> Option<u32> {
        (ty.kind == element::CLASS && !ty.byref)
            .then(|| u32::try_from(ty.data).ok())
            .flatten()
    }

    fn value_type_of(ty: &Il2CppType) -> Option<u32> {
        (ty.kind == element::VALUETYPE && !ty.byref)
            .then(|| u32::try_from(ty.data).ok())
            .flatten()
    }

    fn enum_of(&self, ty: &Il2CppType) -> Result<Option<u32>, GameError> {
        match Self::value_type_of(ty) {
            Some(index) if self.is_enum(index)? => Ok(Some(index)),
            _ => Ok(None),
        }
    }

    fn array_element(&self, ty: &Il2CppType) -> Result<Option<Il2CppType>, GameError> {
        if ty.kind != element::SZARRAY || ty.byref {
            return Ok(None);
        }
        self.model.element_type(ty)
    }

    fn dictionary_args(
        &self,
        ty: &Il2CppType,
    ) -> Result<Option<(Il2CppType, Il2CppType)>, GameError> {
        if ty.kind != element::GENERICINST || ty.byref {
            return Ok(None);
        }
        let (base, args) = self.model.generic_instance(ty)?;
        let Some(base) = Self::class_of(&base) else {
            return Ok(None);
        };
        if args.len() != 2 || self.model.metadata().type_full_name(base)? != DICTIONARY {
            return Ok(None);
        }
        Ok(Some((args[0], args[1])))
    }

    /// 父类型的类型定义索引。`System.Object` 作为父类时以内建元素类型 OBJECT 编码，
    /// 其 data 同样是类型定义索引，须核对名称后才接受。
    fn parent_of(&self, index: u32) -> Result<Option<u32>, GameError> {
        let Some(parent) = self.model.metadata().type_definition(index)?.parent else {
            return Ok(None);
        };
        let ty = self.model.il2cpp_type(parent)?;
        if ty.kind == element::OBJECT && !ty.byref {
            let Ok(object) = u32::try_from(ty.data) else {
                return Ok(None);
            };
            let named = self
                .model
                .metadata()
                .type_full_name(object)
                .is_ok_and(|name| name == SYSTEM_OBJECT);
            return Ok(named.then_some(object));
        }
        Ok(Self::class_of(&ty))
    }

    fn derives_from(&self, index: u32, full_name: &str) -> Result<bool, GameError> {
        let mut current = self.parent_of(index)?;
        for _ in 0..MAX_PARENT_DEPTH {
            let Some(parent) = current else {
                return Ok(false);
            };
            if self.model.metadata().type_full_name(parent)? == full_name {
                return Ok(true);
            }
            current = self.parent_of(parent)?;
        }
        Ok(false)
    }

    fn literal_count(&self, index: u32) -> Result<usize, GameError> {
        let md = self.model.metadata();
        let mut count = 0;
        for global in md.field_range(index)? {
            if self
                .model
                .il2cpp_type(md.field(global)?.type_index)?
                .is_literal()
            {
                count += 1;
            }
        }
        Ok(count)
    }

    fn names(&self, indices: impl IntoIterator<Item = u32>) -> Vec<String> {
        indices
            .into_iter()
            .map(|i| {
                self.model
                    .metadata()
                    .type_full_name(i)
                    .unwrap_or_else(|_| format!("#{i}"))
            })
            .collect()
    }

    /// 格子形状：直接继承 `System.Object`；实例字段只有一个指向 ScriptableObject 派生类
    /// （物品定义）的引用、恰好一个字符串（唯一 ID）、至少一个 int（数量）与至少一个 bool（锁定）。
    /// 返回物品定义类型。
    fn slot_shape(&self, index: u32) -> Result<Option<u32>, GameError> {
        let Some(parent) = self.parent_of(index)? else {
            return Ok(None);
        };
        if self.model.metadata().type_full_name(parent)? != SYSTEM_OBJECT {
            return Ok(None);
        }
        let fields = self.instance_fields(index)?;
        if fields.len() > MAX_SLOT_FIELDS {
            return Ok(None);
        }
        let (mut definitions, mut ints, mut strings, mut bools) = (Vec::new(), 0, 0, 0);
        for ty in &fields {
            if ty.byref {
                return Ok(None);
            }
            match ty.kind {
                element::I4 => ints += 1,
                element::STRING => strings += 1,
                element::BOOLEAN => bools += 1,
                element::CLASS => match Self::class_of(ty) {
                    Some(class) if self.derives_from(class, SCRIPTABLE_OBJECT)? => {
                        definitions.push(class);
                    }
                    _ => return Ok(None),
                },
                _ => return Ok(None),
            }
        }
        Ok(
            (definitions.len() == 1 && strings == 1 && ints >= 1 && bools >= 1)
                .then(|| definitions[0]),
        )
    }

    /// 词条形状：非枚举值类型，恰好三个实例字段：属性枚举、数值类型枚举、数值
    /// （数值类型的基础类型或包装结构）。属性枚举的常量数须多于数值类型枚举。返回属性枚举。
    fn affix_shape(&self, index: u32) -> Result<Option<u32>, GameError> {
        if !self.is_struct(index)? {
            return Ok(None);
        }
        let fields = self.instance_fields(index)?;
        let [stat, kind, value] = fields.as_slice() else {
            return Ok(None);
        };
        let (Some(stat), Some(kind)) = (self.enum_of(stat)?, self.enum_of(kind)?) else {
            return Ok(None);
        };
        let numeric = matches!(
            value.kind,
            element::R4 | element::R8 | element::I4 | element::I8
        ) || Self::value_type_of(value)
            .is_some_and(|v| self.is_struct(v).unwrap_or(false));
        if !numeric || value.byref || self.literal_count(stat)? <= self.literal_count(kind)? {
            return Ok(None);
        }
        Ok(Some(stat))
    }

    /// 装备实例形状：普通类，至少各有一个 int（等级等）、枚举（品质）、bool（锁定）与字符串
    /// （实例 ID）实例字段。
    fn instance_shape(&self, index: u32) -> Result<bool, GameError> {
        if !self.is_plain_class(index)? {
            return Ok(false);
        }
        let (mut ints, mut enums, mut bools, mut strings) = (0, 0, 0, 0);
        for ty in self.instance_fields(index)? {
            match ty.kind {
                element::I4 => ints += 1,
                element::BOOLEAN => bools += 1,
                element::STRING => strings += 1,
                _ if self.enum_of(&ty)?.is_some() => enums += 1,
                _ => {}
            }
        }
        Ok(ints >= 1 && enums >= 1 && bools >= 1 && strings >= 1)
    }

    fn struct_arrays(&self, index: u32) -> Result<BTreeSet<u32>, GameError> {
        let mut out = BTreeSet::new();
        for ty in self.instance_fields(index)? {
            if let Some(element) = self.array_element(&ty)?
                && let Some(value) = Self::value_type_of(&element)
                && self.is_struct(value)?
            {
                out.insert(value);
            }
        }
        Ok(out)
    }
}

/// 识别第 2.5 节的全部逻辑类型。
pub fn identify(model: &GameModel) -> Result<LogicalTypes, GameError> {
    let scan = Scan { model };
    let mut types = BTreeMap::new();

    // 第一步：单例容器。普通类 C 带一个类型为 C 自身的静态字段（单例实例），并有一个
    // 元素为普通类 X 的一维数组实例字段；按 X 分组。
    let mut containers: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    for index in 0..model.type_count() {
        if !scan.is_plain_class(index)? {
            continue;
        }
        let fields = scan.fields(index)?;
        let singleton = fields
            .iter()
            .any(|f| f.is_static && Scan::class_of(&f.ty) == Some(index));
        if !singleton {
            continue;
        }
        for field in fields.iter().filter(|f| !f.is_static) {
            if let Some(element) = scan.array_element(&field.ty)?
                && let Some(slot) = Scan::class_of(&element)
                && slot != index
            {
                containers.entry(slot).or_default().insert(index);
            }
        }
    }

    // 第二步：格子。被恰好两个单例容器以数组持有、且符合格子形状的类型必须唯一。
    let mut slots = Vec::new();
    for (&slot, owners) in &containers {
        if owners.len() != 2 {
            continue;
        }
        if let Some(definition) = scan.slot_shape(slot)? {
            slots.push((slot, definition, owners.clone()));
        }
    }
    let (slot, definition, owners) = match slots.len() {
        1 => slots.remove(0),
        0 => {
            return Err(GameError::TypeNotFound {
                key: LogicalKey::Slot.as_str(),
                reason: "没有被恰好两个单例容器以数组持有、且字段构成符合格子的类型".to_owned(),
            });
        }
        _ => {
            return Err(GameError::TypeAmbiguous {
                key: LogicalKey::Slot.as_str(),
                candidates: scan.names(slots.iter().map(|s| s.0)),
            });
        }
    };
    types.insert(LogicalKey::Slot, slot);
    types.insert(LogicalKey::ItemDefinition, definition);

    // 第三步：两个容器中，持有 Dictionary<物品定义, int>（材料计数）实例字段的是背包，另一个是仓库。
    let mut inventory = Vec::new();
    let mut storage = Vec::new();
    for &owner in &owners {
        let mut counts_definitions = false;
        for ty in scan.instance_fields(owner)? {
            if let Some((key, value)) = scan.dictionary_args(&ty)?
                && Scan::class_of(&key) == Some(definition)
                && value.kind == element::I4
            {
                counts_definitions = true;
            }
        }
        if counts_definitions {
            inventory.push(owner);
        } else {
            storage.push(owner);
        }
    }
    let (inventory, storage) = match (inventory.as_slice(), storage.as_slice()) {
        ([inventory], [storage]) => (*inventory, *storage),
        _ => {
            return Err(GameError::TypeAmbiguous {
                key: LogicalKey::Inventory.as_str(),
                candidates: scan.names(owners.iter().copied()),
            });
        }
    };
    types.insert(LogicalKey::Inventory, inventory);
    types.insert(LogicalKey::Storage, storage);

    // 第四步：全局表、装备实例与词条。某个类型的静态字段为 Dictionary<string, C>，C 符合装备
    // 实例形状，并且 C 与物品定义都持有同一种结构体 A 的数组，A 符合词条形状。三元组必须唯一。
    let definition_affixes = scan.struct_arrays(definition)?;
    let mut triples = BTreeSet::new();
    for owner in 0..model.type_count() {
        for field in scan.fields(owner)?.iter().filter(|f| f.is_static) {
            let Some((key, value)) = scan.dictionary_args(&field.ty)? else {
                continue;
            };
            let Some(instance) = Scan::class_of(&value) else {
                continue;
            };
            if key.kind != element::STRING || !scan.instance_shape(instance)? {
                continue;
            }
            for affix in scan.struct_arrays(instance)? {
                if !definition_affixes.contains(&affix) {
                    continue;
                }
                if let Some(stat) = scan.affix_shape(affix)? {
                    triples.insert((owner, instance, affix, stat));
                }
            }
        }
    }
    let (registry, instance, affix, stat) = match triples.len() {
        1 => triples.pop_first().ok_or_else(|| GameError::TypeNotFound {
            key: LogicalKey::ItemRegistry.as_str(),
            reason: "候选集合为空".to_owned(),
        })?,
        0 => {
            return Err(GameError::TypeNotFound {
                key: LogicalKey::ItemRegistry.as_str(),
                reason:
                    "没有以字符串为键、以装备实例为值的静态字典，或实例与物品定义没有共同的词条数组"
                        .to_owned(),
            });
        }
        _ => {
            return Err(GameError::TypeAmbiguous {
                key: LogicalKey::ItemRegistry.as_str(),
                candidates: scan.names(triples.iter().map(|t| t.0)),
            });
        }
    };
    types.insert(LogicalKey::ItemRegistry, registry);
    types.insert(LogicalKey::ItemInstance, instance);
    types.insert(LogicalKey::Affix, affix);
    types.insert(LogicalKey::StatType, stat);
    Ok(LogicalTypes { types })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registration::tests::sample;

    fn model() -> GameModel {
        let (pe, md) = sample();
        GameModel::from_parts(pe, md).unwrap()
    }

    #[test]
    fn keys_follow_spec_names() {
        let names: Vec<&str> = LogicalKey::ALL.iter().map(|k| k.as_str()).collect();
        assert_eq!(
            names,
            [
                "inventory",
                "storage",
                "slot",
                "item_definition",
                "item_instance",
                "affix",
                "item_registry",
                "stat_type"
            ]
        );
    }

    #[test]
    fn sample_without_containers_reports_missing_slot() {
        let err = identify(&model()).unwrap_err();
        assert!(matches!(err, GameError::TypeNotFound { key: "slot", .. }));
        assert!(err.to_string().contains("slot"));
    }

    #[test]
    fn shape_checks_reject_sample_types() {
        let model = model();
        let scan = Scan { model: &model };
        for index in 0..model.type_count() {
            assert_eq!(scan.slot_shape(index).unwrap(), None);
            assert_eq!(scan.affix_shape(index).unwrap(), None);
            assert!(!scan.instance_shape(index).unwrap());
        }
        assert!(scan.is_enum(0).unwrap());
        assert!(scan.is_plain_class(1).unwrap());
        assert_eq!(scan.literal_count(0).unwrap(), 2);
    }

    #[test]
    fn logical_types_iterate_in_spec_order() {
        let types = LogicalTypes {
            types: [(LogicalKey::StatType, 9), (LogicalKey::Inventory, 1)]
                .into_iter()
                .collect(),
        };
        let listed: Vec<(LogicalKey, u32)> = types.iter().collect();
        assert_eq!(
            listed,
            [(LogicalKey::Inventory, 1), (LogicalKey::StatType, 9)]
        );
        assert_eq!(types.get(LogicalKey::Slot), None);
    }
}
