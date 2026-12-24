//! 快照读取计划：把 M3a 布局中的字段对应到快照字段（`docs/game-spec.md` 第 3.3 节）。
//!
//! 偏移全部来自 M3a 布局（运行时已逐项核对）。字段的职责按以下规则确定：
//! - 容器：类型为自身的静态字段是单例，元素为格子类型的一维数组实例字段是格子集合；
//! - 格子：按类型唯一确定（物品定义引用、字符串 ID）；数量与锁定标志在同类型字段多于一个时
//!   按字段名 `Count`、`Locked` 选择；
//! - 词条：三个实例字段依次为属性、数值类型与数值包装；
//! - 物品定义、装备实例与数值包装：按字段名选择（这些名称在当前版本未被混淆，名称变化时报错
//!   而不是猜测）。

use crate::error::GameError;
use crate::identify::{LogicalKey, LogicalTypes};
use crate::metadata::element;
use crate::model::{FieldInfo, GameModel, OBJECT_HEADER_SIZE};
use crate::obscured::ObscuredFloatLayout;

/// 整数类字段（含 bool 与枚举）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scalar {
    /// 字段偏移（引用类型对象内偏移含对象头；值类型为未装箱偏移）。
    pub offset: u64,
    /// 字节数：1、2、4 或 8。
    pub size: u8,
    /// 是否有符号。
    pub signed: bool,
}

impl Scalar {
    /// 从对象字节中读取并扩展为 `i64`。字节不足时返回 `None`。
    pub fn read(&self, bytes: &[u8]) -> Option<i64> {
        let at = usize::try_from(self.offset).ok()?;
        let raw = bytes.get(at..at + usize::from(self.size))?;
        let mut buf = [0u8; 8];
        buf[..raw.len()].copy_from_slice(raw);
        let unsigned = u64::from_le_bytes(buf);
        Some(match (self.size, self.signed) {
            (1, true) => i64::from(raw[0] as i8),
            (2, true) => i64::from(i16::from_le_bytes([raw[0], raw[1]])),
            (4, true) => i64::from(i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]])),
            _ => unsigned as i64,
        })
    }
}

/// 背包或仓库容器。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContainerPlan {
    /// 单例静态字段在静态区内的偏移。
    pub singleton: u64,
    /// 格子数组字段偏移。
    pub slots: u64,
}

/// 格子。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotPlan {
    /// 读取的对象字节数。
    pub size: u64,
    /// 物品定义引用。
    pub item: u64,
    /// 数量。
    pub count: Scalar,
    /// 唯一 ID 字符串引用。
    pub uid: u64,
    /// 锁定标志。
    pub locked: Scalar,
}

/// 物品定义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefinitionPlan {
    /// 读取的对象字节数。
    pub size: u64,
    /// 物品类型（`Type`）。
    pub item_type: Scalar,
    /// 装备部位（`EquipSlot`）。
    pub equip_slot: Scalar,
    /// 基础品质（`Rarity`）。
    pub base_rarity: Scalar,
    /// 可用职业位掩码（`UsableClasses`）。
    pub class_mask: Scalar,
    /// 最大堆叠数（`MaxStackSize`）。
    pub max_stack: Scalar,
}

/// 装备实例。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstancePlan {
    /// 读取的对象字节数。
    pub size: u64,
    /// 物品等级（`ItemLevel`）。
    pub item_level: Scalar,
    /// 品质（`Rarity`）。
    pub rarity: Scalar,
    /// 锁定（`Locked`）。
    pub locked: Scalar,
    /// 词条数组引用（`Modifiers`）。
    pub modifiers: u64,
    /// 强化等级（`UpgradeLevel`）。
    pub upgrade_level: Option<Scalar>,
    /// 远古标志（`IsAncient`）。
    pub is_ancient: Option<Scalar>,
    /// 黑雾标志（`IsBlackMist`）。
    pub is_black_mist: Option<Scalar>,
}

/// 词条（数组中内联的结构体）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AffixPlan {
    /// 数组元素大小（未装箱结构大小）。
    pub stride: u64,
    /// 属性枚举。
    pub stat: Scalar,
    /// 数值类型枚举。
    pub kind: Scalar,
    /// 数值包装结构在词条中的偏移。
    pub value: u64,
    /// 数值包装结构内的字段。
    pub obscured: ObscuredFloatLayout,
}

/// 物品注册表。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegistryPlan {
    /// 字典静态字段在静态区内的偏移。
    pub dictionary: u64,
}

/// 完整的读取计划。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadPlan {
    /// 背包。
    pub inventory: ContainerPlan,
    /// 仓库。
    pub storage: ContainerPlan,
    /// 格子。
    pub slot: SlotPlan,
    /// 物品定义。
    pub definition: DefinitionPlan,
    /// 装备实例。
    pub instance: InstancePlan,
    /// 词条。
    pub affix: AffixPlan,
    /// 物品注册表。
    pub registry: RegistryPlan,
}

struct TypeView<'a> {
    model: &'a GameModel,
    key: LogicalKey,
    fields: Vec<FieldInfo>,
}

impl<'a> TypeView<'a> {
    fn new(model: &'a GameModel, key: LogicalKey, index: u32) -> Result<Self, GameError> {
        Ok(Self {
            model,
            key,
            fields: model.fields(index)?,
        })
    }

    fn missing(&self, what: String) -> GameError {
        GameError::TypeNotFound {
            key: self.key.as_str(),
            reason: what,
        }
    }

    fn instance(&self) -> impl Iterator<Item = &FieldInfo> {
        self.fields.iter().filter(|f| !f.is_static && !f.is_const)
    }

    fn offset(&self, field: &FieldInfo) -> Result<u64, GameError> {
        field
            .offset
            .and_then(|o| u64::try_from(o).ok())
            .ok_or_else(|| self.missing(format!("字段 {} 没有有效偏移", field.name)))
    }

    fn scalar_of(&self, field: &FieldInfo) -> Result<Scalar, GameError> {
        let kind = self.model.scalar_kind(field.type_index)?;
        let (size, signed) = match kind {
            Some(element::BOOLEAN | element::U1) => (1, false),
            Some(element::I1) => (1, true),
            Some(element::CHAR | element::U2) => (2, false),
            Some(element::I2) => (2, true),
            Some(element::I4) => (4, true),
            Some(element::U4) => (4, false),
            Some(element::I8) => (8, true),
            Some(element::U8) => (8, false),
            _ => {
                return Err(self.missing(format!(
                    "字段 {} 的类型 {} 不是整数、布尔或枚举",
                    field.name, field.type_name
                )));
            }
        };
        Ok(Scalar {
            offset: self.offset(field)?,
            size,
            signed,
        })
    }

    fn named(&self, name: &str) -> Result<&FieldInfo, GameError> {
        self.instance()
            .find(|f| f.name == name)
            .ok_or_else(|| self.missing(format!("缺少实例字段 {name}")))
    }

    fn scalar(&self, name: &str) -> Result<Scalar, GameError> {
        self.scalar_of(self.named(name)?)
    }

    fn optional_scalar(&self, name: &str) -> Result<Option<Scalar>, GameError> {
        match self.instance().find(|f| f.name == name) {
            Some(field) => self.scalar_of(field).map(Some),
            None => Ok(None),
        }
    }

    fn reference(&self, name: &str, type_name: &str) -> Result<u64, GameError> {
        let field = self.named(name)?;
        if field.type_name != type_name {
            return Err(self.missing(format!(
                "字段 {name} 的类型为 {}，应为 {type_name}",
                field.type_name
            )));
        }
        self.offset(field)
    }

    /// 按类型唯一选择；同类型字段多于一个时按名称选择。
    fn by_type(&self, type_name: &str, fallback: &str) -> Result<&FieldInfo, GameError> {
        let matches: Vec<&FieldInfo> = self
            .instance()
            .filter(|f| f.type_name == type_name)
            .collect();
        match matches.as_slice() {
            [one] => Ok(one),
            [] => Err(self.missing(format!("没有类型为 {type_name} 的实例字段"))),
            many => many
                .iter()
                .find(|f| f.name == fallback)
                .copied()
                .ok_or_else(|| {
                    self.missing(format!(
                        "有多个类型为 {type_name} 的实例字段且没有名为 {fallback} 的字段"
                    ))
                }),
        }
    }

    fn instance_size(&self, index: u32) -> Result<u64, GameError> {
        let size = self
            .model
            .type_info(index)?
            .instance_size
            .ok_or_else(|| self.missing("缺少实例大小".to_owned()))?;
        Ok(u64::from(size))
    }
}

fn logical(logical: &LogicalTypes, key: LogicalKey) -> Result<u32, GameError> {
    logical.get(key).ok_or_else(|| GameError::TypeNotFound {
        key: key.as_str(),
        reason: "识别结果中缺少该逻辑键".to_owned(),
    })
}

fn container(
    model: &GameModel,
    key: LogicalKey,
    index: u32,
    slot_name: &str,
) -> Result<ContainerPlan, GameError> {
    let view = TypeView::new(model, key, index)?;
    let own = model.metadata().type_full_name(index)?;
    let singleton = view
        .fields
        .iter()
        .find(|f| f.is_static && !f.is_const && f.type_name == own)
        .ok_or_else(|| view.missing("没有类型为自身的静态字段".to_owned()))?;
    let slots = view.by_type(&format!("{slot_name}[]"), "")?;
    Ok(ContainerPlan {
        singleton: view.offset(singleton)?,
        slots: view.offset(slots)?,
    })
}

impl ReadPlan {
    /// 由 M3a 模型与识别结果生成读取计划。
    pub fn build(model: &GameModel, types: &LogicalTypes) -> Result<Self, GameError> {
        let md = model.metadata();
        let slot_index = logical(types, LogicalKey::Slot)?;
        let definition_index = logical(types, LogicalKey::ItemDefinition)?;
        let instance_index = logical(types, LogicalKey::ItemInstance)?;
        let affix_index = logical(types, LogicalKey::Affix)?;
        let registry_index = logical(types, LogicalKey::ItemRegistry)?;
        let slot_name = md.type_full_name(slot_index)?;
        let definition_name = md.type_full_name(definition_index)?;
        let affix_name = md.type_full_name(affix_index)?;

        let slot = TypeView::new(model, LogicalKey::Slot, slot_index)?;
        let slot_plan = SlotPlan {
            size: slot.instance_size(slot_index)?,
            item: slot.offset(slot.by_type(&definition_name, "")?)?,
            count: slot.scalar_of(slot.by_type("System.Int32", "Count")?)?,
            uid: slot.offset(slot.by_type("System.String", "")?)?,
            locked: slot.scalar_of(slot.by_type("System.Boolean", "Locked")?)?,
        };

        let definition = TypeView::new(model, LogicalKey::ItemDefinition, definition_index)?;
        let definition_plan = DefinitionPlan {
            size: definition.instance_size(definition_index)?,
            item_type: definition.scalar("Type")?,
            equip_slot: definition.scalar("EquipSlot")?,
            base_rarity: definition.scalar("Rarity")?,
            class_mask: definition.scalar("UsableClasses")?,
            max_stack: definition.scalar("MaxStackSize")?,
        };

        let instance = TypeView::new(model, LogicalKey::ItemInstance, instance_index)?;
        let instance_plan = InstancePlan {
            size: instance.instance_size(instance_index)?,
            item_level: instance.scalar("ItemLevel")?,
            rarity: instance.scalar("Rarity")?,
            locked: instance.scalar("Locked")?,
            modifiers: instance.reference("Modifiers", &format!("{affix_name}[]"))?,
            upgrade_level: instance.optional_scalar("UpgradeLevel")?,
            is_ancient: instance.optional_scalar("IsAncient")?,
            is_black_mist: instance.optional_scalar("IsBlackMist")?,
        };

        let affix = TypeView::new(model, LogicalKey::Affix, affix_index)?;
        let affix_fields: Vec<&FieldInfo> = affix.instance().collect();
        let [stat, kind, value] = affix_fields.as_slice() else {
            return Err(affix.missing("词条结构应恰好有三个实例字段".to_owned()));
        };
        let wrapper = model
            .il2cpp_type(value.type_index)
            .ok()
            .filter(|t| t.kind == element::VALUETYPE)
            .and_then(|t| u32::try_from(t.data).ok())
            .ok_or_else(|| affix.missing("数值字段不是值类型包装".to_owned()))?;
        let wrapper_view = TypeView::new(model, LogicalKey::Affix, wrapper)?;
        let word = |name: &str| -> Result<usize, GameError> {
            let field = wrapper_view.named(name)?;
            let offset = usize::try_from(wrapper_view.offset(field)?)
                .map_err(|_| wrapper_view.missing(format!("字段 {name} 偏移过大")))?;
            Ok(offset)
        };
        let stride = affix
            .instance_size(affix_index)?
            .checked_sub(OBJECT_HEADER_SIZE as u64)
            .ok_or_else(|| affix.missing("词条结构大小无效".to_owned()))?;
        let affix_plan = AffixPlan {
            stride,
            stat: affix.scalar_of(stat)?,
            kind: affix.scalar_of(kind)?,
            value: affix.offset(value)?,
            obscured: ObscuredFloatLayout {
                hash: word("hash")?,
                hidden: word("hiddenValue")?,
                key: word("currentCryptoKey")?,
                fake: word("fakeValue")?,
            },
        };
        let wrapper_end =
            affix_plan.value + wrapper_view.instance_size(wrapper)? - OBJECT_HEADER_SIZE as u64;
        if wrapper_end > stride {
            return Err(affix.missing("数值包装超出词条结构".to_owned()));
        }

        let registry = TypeView::new(model, LogicalKey::ItemRegistry, registry_index)?;
        let dictionary = registry
            .fields
            .iter()
            .find(|f| {
                f.is_static
                    && !f.is_const
                    && f.type_name
                        .starts_with("System.Collections.Generic.Dictionary<System.String, ")
            })
            .ok_or_else(|| registry.missing("没有以字符串为键的静态字典字段".to_owned()))?;

        Ok(Self {
            inventory: container(
                model,
                LogicalKey::Inventory,
                logical(types, LogicalKey::Inventory)?,
                &slot_name,
            )?,
            storage: container(
                model,
                LogicalKey::Storage,
                logical(types, LogicalKey::Storage)?,
                &slot_name,
            )?,
            slot: slot_plan,
            definition: definition_plan,
            instance: instance_plan,
            affix: affix_plan,
            registry: RegistryPlan {
                dictionary: registry.offset(dictionary)?,
            },
        })
    }

    /// 容器的计划。
    pub fn container(&self, key: LogicalKey) -> Option<&ContainerPlan> {
        match key {
            LogicalKey::Inventory => Some(&self.inventory),
            LogicalKey::Storage => Some(&self.storage),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalar_reads_with_sign_and_size() {
        let bytes = [0xFF, 0xFF, 0xFF, 0xFF, 0x01, 0x00, 0x00, 0x80];
        let s = |offset, size, signed| Scalar {
            offset,
            size,
            signed,
        };
        assert_eq!(s(0, 1, true).read(&bytes), Some(-1));
        assert_eq!(s(0, 1, false).read(&bytes), Some(255));
        assert_eq!(s(0, 2, true).read(&bytes), Some(-1));
        assert_eq!(s(0, 4, true).read(&bytes), Some(-1));
        assert_eq!(s(0, 4, false).read(&bytes), Some(0xFFFF_FFFF));
        assert_eq!(
            s(4, 4, true).read(&bytes),
            Some(i64::from(0x8000_0001u32 as i32))
        );
        assert_eq!(
            s(0, 8, true).read(&bytes),
            Some(0x8000_0001_FFFF_FFFFu64 as i64)
        );
        assert_eq!(s(6, 4, true).read(&bytes), None);
    }
}
