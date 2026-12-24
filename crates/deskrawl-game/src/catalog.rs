//! 枚举目录构建（`docs/core-spec.md` 第 2、6 节）。
//!
//! 枚举类型取自快照字段的声明类型：物品定义的 `Type`、`EquipSlot`、`Rarity`、`UsableClasses`
//! （与读取计划按同样的字段名选择），以及词条结构按声明顺序的前两个实例字段（属性、数值类型）。
//! 不使用任何枚举类型名。

use deskrawl_core::{EnumCatalog, EnumKind};

use crate::error::GameError;
use crate::identify::{LogicalKey, LogicalTypes};
use crate::metadata::element;
use crate::model::{FieldInfo, GameModel};

fn missing(key: LogicalKey, reason: String) -> GameError {
    GameError::TypeNotFound {
        key: key.as_str(),
        reason,
    }
}

fn instance_fields(model: &GameModel, index: u32) -> Result<Vec<FieldInfo>, GameError> {
    Ok(model
        .fields(index)?
        .into_iter()
        .filter(|f| !f.is_static && !f.is_const)
        .collect())
}

/// 字段声明类型的枚举常量 `(常量名, 数值)`。声明类型不是枚举或枚举没有常量时报错。
pub fn field_enum_constants(
    model: &GameModel,
    key: LogicalKey,
    field: &FieldInfo,
) -> Result<Vec<(String, i64)>, GameError> {
    let ty = model.il2cpp_type(field.type_index)?;
    let definition = if ty.kind == element::VALUETYPE && !ty.byref {
        model.type_definition_of(&ty)?
    } else {
        None
    };
    let Some(definition) = definition.filter(|&d| {
        model
            .metadata()
            .type_definition(d)
            .is_ok_and(|td| td.is_enum())
    }) else {
        return Err(missing(
            key,
            format!("字段 {} 的类型 {} 不是枚举", field.name, field.type_name),
        ));
    };
    let constants: Vec<(String, i64)> = model
        .enum_constants(definition)?
        .into_iter()
        .map(|c| (c.name, c.value))
        .collect();
    if constants.is_empty() {
        return Err(missing(
            key,
            format!(
                "字段 {} 的枚举类型 {} 没有常量",
                field.name, field.type_name
            ),
        ));
    }
    Ok(constants)
}

fn logical(types: &LogicalTypes, key: LogicalKey) -> Result<u32, GameError> {
    types
        .get(key)
        .ok_or_else(|| missing(key, "识别结果中缺少该逻辑键".to_owned()))
}

/// 从 metadata 读取第 2 节所列 6 个枚举的常量名与数值。
pub fn enum_catalog(model: &GameModel, types: &LogicalTypes) -> Result<EnumCatalog, GameError> {
    let mut catalog = EnumCatalog::new();

    let key = LogicalKey::ItemDefinition;
    let fields = instance_fields(model, logical(types, key)?)?;
    for (kind, name) in [
        (EnumKind::ItemType, "Type"),
        (EnumKind::EquipSlot, "EquipSlot"),
        (EnumKind::Rarity, "Rarity"),
        (EnumKind::HeroClass, "UsableClasses"),
    ] {
        let field = fields
            .iter()
            .find(|f| f.name == name)
            .ok_or_else(|| missing(key, format!("缺少实例字段 {name}")))?;
        catalog.insert(kind, field_enum_constants(model, key, field)?);
    }

    let key = LogicalKey::Affix;
    let fields = instance_fields(model, logical(types, key)?)?;
    let [stat, modifier, ..] = fields.as_slice() else {
        return Err(missing(key, "词条结构的实例字段少于两个".to_owned()));
    };
    catalog.insert(EnumKind::Stat, field_enum_constants(model, key, stat)?);
    catalog.insert(
        EnumKind::ModifierKind,
        field_enum_constants(model, key, modifier)?,
    );
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registration::tests::sample;

    #[test]
    fn resolves_enum_constants_from_field_type() {
        let (pe, md) = sample();
        let model = GameModel::from_parts(pe, md).unwrap();
        let fields = model.fields(0).unwrap();
        let constant = fields.iter().find(|f| f.name == "Red").unwrap();
        assert_eq!(
            field_enum_constants(&model, LogicalKey::Affix, constant).unwrap(),
            vec![("Red".to_owned(), 0), ("Blue".to_owned(), -3)]
        );
        let underlying = fields.iter().find(|f| f.name == "value__").unwrap();
        let err = field_enum_constants(&model, LogicalKey::Affix, underlying).unwrap_err();
        assert!(
            matches!(err, GameError::TypeNotFound { key: "affix", .. }),
            "{err}"
        );
    }
}
