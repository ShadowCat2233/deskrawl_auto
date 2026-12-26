//! 物品模型（`docs/core-spec.md` 第 1 节）：与游戏快照一一对应，但与读取实现解耦。

use serde::{Deserialize, Serialize};

/// 快照。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// 读取时间（UTC，RFC 3339）。
    pub captured_at: String,
    /// 是否所有容器与格子都读取成功。
    pub complete: bool,
    /// 快照级问题。
    pub issues: Vec<String>,
    /// 容器。
    pub containers: Vec<Container>,
}

/// 容器种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerKind {
    /// 背包。
    Inventory,
    /// 仓库。
    Storage,
}

impl ContainerKind {
    /// 规则文档中的名称。
    pub fn as_str(self) -> &'static str {
        match self {
            ContainerKind::Inventory => "inventory",
            ContainerKind::Storage => "storage",
        }
    }

    /// 由规则文档中的名称解析。
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "inventory" => Some(ContainerKind::Inventory),
            "storage" => Some(ContainerKind::Storage),
            _ => None,
        }
    }
}

/// 一个容器。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Container {
    /// 种类。
    pub kind: ContainerKind,
    /// 是否可读。
    pub available: bool,
    /// 格子总数（含空格子）。
    pub slot_count: u32,
    /// 非空格子。
    pub slots: Vec<Slot>,
}

/// 一个非空格子。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Slot {
    /// 格子序号。
    pub index: u32,
    /// 数量。
    pub count: i32,
    /// 物品唯一 ID。
    pub uid: Option<String>,
    /// 格子锁定标志。
    pub slot_locked: bool,
    /// 物品定义。
    pub item: Option<ItemDef>,
    /// 装备实例状态。
    pub instance: InstanceState,
    /// 该格子读取中遇到的问题。
    #[serde(default)]
    pub issues: Vec<String>,
}

impl Slot {
    /// 格子是否锁定：有装备实例时取实例的锁定标志，否则取格子的锁定标志。
    pub fn is_locked(&self) -> bool {
        match &self.instance {
            InstanceState::Present(instance) => instance.locked,
            _ => self.slot_locked,
        }
    }
}

/// 物品定义（枚举字段均为游戏枚举的数值）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemDef {
    /// 资源名（物品目录的键）；取不到时为 `None`。判定不读取该字段。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    /// 物品类型。
    pub item_type: i32,
    /// 装备部位。
    pub equip_slot: i32,
    /// 基础品质。
    pub base_rarity: i32,
    /// 可用职业位掩码。
    pub class_mask: i32,
    /// 最大堆叠数。
    pub max_stack: i32,
}

/// 装备实例状态。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum InstanceState {
    /// 没有 uid（可堆叠物品）。
    None,
    /// 有 uid，但注册表中查不到。
    Missing,
    /// 装备实例。
    Present(Instance),
}

impl InstanceState {
    /// 装备实例（若有）。
    pub fn instance(&self) -> Option<&Instance> {
        match self {
            InstanceState::Present(instance) => Some(instance),
            _ => None,
        }
    }
}

/// 装备实例。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Instance {
    /// 物品等级。
    pub item_level: i32,
    /// 品质。
    pub rarity: i32,
    /// 装备实例的锁定标志。
    pub locked: bool,
    /// 词条。
    pub affixes: Vec<Affix>,
    /// 强化等级。
    #[serde(default)]
    pub upgrade_level: Option<i32>,
    /// 是否远古物品。
    #[serde(default)]
    pub is_ancient: Option<bool>,
    /// 是否黑雾物品。
    #[serde(default)]
    pub is_black_mist: Option<bool>,
}

/// 一条词条。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Affix {
    /// 属性枚举值。
    pub stat: i32,
    /// 数值类型枚举值。
    pub kind: i32,
    /// 数值；`None` 表示完整性校验失败。
    pub value: Option<f32>,
}
