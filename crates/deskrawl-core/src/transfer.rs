//! 背包 ↔ 仓库搬运计划（M11b，`docs/m11b-spec.md` 第 3 节）。
//!
//! 纯计算：给定源格子、目标容器（格数、每页格数、各页解锁状态、已有格子）、目标页分区配置，
//! 计算出一组按格子到格子的搬运步骤。只使用已解锁且已配置的目标页，目标页空间不足时把剩余
//! 留在源格子并如实回报；同一定义的可堆叠物品优先合并到目标页已有的堆叠，再放入目标页的空格。
//! 不接触游戏内存，也不假设任何具体的格子编号含义。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// 可配置目标页的物品类别（由游戏物品类型映射；不依赖任何物品名称）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotCategory {
    /// 材料（物品类型 1）。
    Material,
    /// 消耗品（物品类型 2）。
    Consumable,
    /// 装备（物品类型 3、4）。
    Equipment,
    /// 符文（物品类型 5）。
    Rune,
    /// 宝石（物品类型 6）。
    Gem,
    /// 商品（物品类型 7）。
    Commodity,
}

impl SlotCategory {
    /// 全部类别。
    pub const ALL: [SlotCategory; 6] = [
        Self::Material,
        Self::Consumable,
        Self::Equipment,
        Self::Rune,
        Self::Gem,
        Self::Commodity,
    ];

    /// 由游戏物品类型数值映射；未知类型返回 `None`。
    pub fn from_item_type(item_type: i32) -> Option<Self> {
        match item_type {
            1 => Some(Self::Material),
            2 => Some(Self::Consumable),
            3 | 4 => Some(Self::Equipment),
            5 => Some(Self::Rune),
            6 => Some(Self::Gem),
            7 => Some(Self::Commodity),
            _ => None,
        }
    }

    /// 由游戏 `ItemType` 枚举常量名映射（优先使用，避免游戏更新枚举序号时错配）。
    pub fn from_item_type_name(name: &str) -> Option<Self> {
        match name {
            "Material" => Some(Self::Material),
            "Consumable" => Some(Self::Consumable),
            "Equipment" | "RandomEquipment" => Some(Self::Equipment),
            "Rune" => Some(Self::Rune),
            "Gem" => Some(Self::Gem),
            "Commodity" => Some(Self::Commodity),
            _ => None,
        }
    }

    /// 配置文档与接口中的名称。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Material => "material",
            Self::Consumable => "consumable",
            Self::Equipment => "equipment",
            Self::Rune => "rune",
            Self::Gem => "gem",
            Self::Commodity => "commodity",
        }
    }

    /// 由名称解析。
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == name)
    }
}

/// 搬运方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// 背包 → 仓库（按类别分区到目标页）。
    Deposit,
    /// 仓库 → 背包（目标为整个背包）。
    Withdraw,
    /// 仓库 → 仓库（把已选格子搬到各自类别的目标页）。
    Reshelve,
}

/// 一个格子的内容摘要（只含计划需要的字段）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlotItem {
    /// 格子序号（0 起，小于所在容器的格数）。
    pub index: u32,
    /// 数量（必须大于 0）。
    pub count: u32,
    /// 堆叠上限（必须大于 0）。
    pub max_stack: u32,
    /// 是否可与同键物品合并（游戏口径：堆叠上限大于 1 且没有实例 uid）。
    pub stackable: bool,
    /// 堆叠匹配键：同一物品定义使用相同的键；不可堆叠物品必须唯一。
    pub key: String,
    /// 物品类别。
    pub category: SlotCategory,
}

/// 目标容器的一页。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageInfo {
    /// 页号（0 起，必须等于它在列表中的位置）。
    pub index: u32,
    /// 是否已解锁；未解锁的页不会被使用，也不能配置为分区目标。
    pub unlocked: bool,
}

/// 一次搬运计划请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanRequest {
    /// 方向。
    pub direction: Direction,
    /// 已选中的源格子（顺序即处理顺序）。
    pub source: Vec<SlotItem>,
    /// 目标容器的格位总数。
    pub destination_capacity: u32,
    /// 目标容器每页格数（背包方向取格位总数，即一页）。
    pub page_size: u32,
    /// 目标容器已有的非空格子。
    pub destination_slots: Vec<SlotItem>,
    /// 目标容器的各页（按页号升序，`index` 必须与位置一致）。
    pub pages: Vec<PageInfo>,
    /// 各类别的目标页（`Deposit` 与 `Reshelve` 必填；`Withdraw` 忽略）。
    pub zones: BTreeMap<SlotCategory, u32>,
}

/// 一步搬运：从源格子的物品搬到目标格子的指定数量。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedMove {
    /// 源格子序号。
    pub from: u32,
    /// 目标格子序号。
    pub to: u32,
    /// 搬运数量（大于 0）。
    pub count: u32,
    /// 堆叠匹配键。
    pub key: String,
    /// 物品类别。
    pub category: SlotCategory,
    /// 目标页号。
    pub page: u32,
    /// 是否并入目标格子已有的同键堆叠。
    pub merge: bool,
}

/// 未能搬运的部分留在源格子的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeftoverReason {
    /// 目标页已满（未借用其它页）。
    TargetPageFull,
}

/// 未能搬运的剩余数量。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Leftover {
    /// 源格子序号。
    pub from: u32,
    /// 留在源格子的数量。
    pub count: u32,
    /// 原因。
    pub reason: LeftoverReason,
}

/// 搬运计划。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferPlan {
    /// 方向。
    pub direction: Direction,
    /// 搬运步骤（按顺序执行）。
    pub moves: Vec<PlannedMove>,
    /// 未能搬运的剩余。
    pub leftovers: Vec<Leftover>,
    /// 搬运的总件数（各步骤数量之和）。
    pub moved_count: u32,
}

/// 计划错误。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
pub enum TransferError {
    /// 请求本身不合法。
    #[error("{0}")]
    Invalid(String),
    /// 某个类别没有配置目标页。
    #[error("类别 {} 没有配置目标页", .0.as_str())]
    ZoneMissing(SlotCategory),
    /// 某个类别配置的目标页不存在。
    #[error("类别 {} 配置的目标页 {} 不存在", .category.as_str(), .page)]
    PageUnknown {
        /// 类别。
        category: SlotCategory,
        /// 页号。
        page: u32,
    },
    /// 某个类别配置的目标页未解锁。
    #[error("类别 {} 配置的目标页 {} 未解锁", .category.as_str(), .page)]
    PageLocked {
        /// 类别。
        category: SlotCategory,
        /// 页号。
        page: u32,
    },
}

fn invalid(message: impl Into<String>) -> TransferError {
    TransferError::Invalid(message.into())
}

/// 目标容器在计划过程中的模拟状态。
struct Grid {
    page_size: u32,
    count: Vec<u32>,
    max_stack: Vec<u32>,
    stackable: Vec<bool>,
    key: Vec<Option<String>>,
    /// 不参与合并与放置的格子（重分区时已选中的源格子）。
    blocked: Vec<bool>,
}

impl Grid {
    fn page_range(&self, page: u32) -> std::ops::Range<usize> {
        let size = self.page_size as usize;
        let start = page as usize * size;
        start..start + size
    }

    fn empty_in(&self, page: u32) -> Option<usize> {
        self.page_range(page)
            .find(|&i| self.count[i] == 0 && !self.blocked[i])
    }
}

fn check_slots(slots: &[SlotItem], capacity: u32, limit: &str) -> Result<(), TransferError> {
    let mut seen = BTreeSet::new();
    for slot in slots {
        if slot.index >= capacity {
            return Err(invalid(format!(
                "{limit} 的格子序号 {} 超出格数 {capacity}",
                slot.index
            )));
        }
        if slot.count == 0 {
            return Err(invalid(format!("{limit} 的格子 {} 数量为 0", slot.index)));
        }
        if slot.max_stack == 0 {
            return Err(invalid(format!(
                "{limit} 的格子 {} 堆叠上限为 0",
                slot.index
            )));
        }
        if !seen.insert(slot.index) {
            return Err(invalid(format!("{limit} 的格子序号 {} 重复", slot.index)));
        }
    }
    Ok(())
}

/// 计算搬运计划。
pub fn plan_transfer(request: &PlanRequest) -> Result<TransferPlan, TransferError> {
    let page_size = request.page_size;
    let capacity = request.destination_capacity;
    if page_size == 0 || capacity == 0 || !capacity.is_multiple_of(page_size) {
        return Err(invalid("目标容器的格数、每页格数不合法"));
    }
    if request.pages.len() as u64 * u64::from(page_size) != u64::from(capacity) {
        return Err(invalid("目标页数与格数、每页格数不一致"));
    }
    for (position, page) in request.pages.iter().enumerate() {
        if page.index as usize != position {
            return Err(invalid("目标页的页号必须与列表位置一致"));
        }
    }
    let source_limit = if request.direction == Direction::Reshelve {
        capacity
    } else {
        u32::MAX
    };
    check_slots(&request.source, source_limit, "源")?;
    check_slots(&request.destination_slots, capacity, "目标")?;

    let mut grid = Grid {
        page_size,
        count: vec![0; capacity as usize],
        max_stack: vec![1; capacity as usize],
        stackable: vec![false; capacity as usize],
        key: vec![None; capacity as usize],
        blocked: vec![false; capacity as usize],
    };
    for slot in &request.destination_slots {
        let i = slot.index as usize;
        grid.count[i] = slot.count;
        grid.max_stack[i] = slot.max_stack;
        grid.stackable[i] = slot.stackable;
        grid.key[i] = Some(slot.key.clone());
    }
    let zone_page = |category: SlotCategory| -> Result<u32, TransferError> {
        let page = request
            .zones
            .get(&category)
            .copied()
            .ok_or(TransferError::ZoneMissing(category))?;
        let info = request
            .pages
            .get(page as usize)
            .ok_or(TransferError::PageUnknown { category, page })?;
        if info.index != page {
            return Err(TransferError::PageUnknown { category, page });
        }
        if !info.unlocked {
            return Err(TransferError::PageLocked { category, page });
        }
        Ok(page)
    };
    let uses_zones = request.direction != Direction::Withdraw;
    if uses_zones {
        for category in request.source.iter().map(|s| s.category) {
            let _ = zone_page(category)?;
        }
    } else if request.pages.len() != 1 || !request.pages[0].unlocked {
        return Err(invalid("取出方向的目标背包必须恰好有一页且已解锁"));
    }

    if request.direction == Direction::Reshelve {
        // 校验重分区源格与目标容器内容一致；仅把需要迁出的源格标为不可合并/放置，
        // 已经在目标页上的源格保持可合并，避免同页其他待整理堆叠无法并入。
        for slot in &request.source {
            let i = slot.index as usize;
            let same =
                grid.key[i].as_deref() == Some(slot.key.as_str()) && grid.count[i] == slot.count;
            if !same {
                return Err(invalid(format!(
                    "重分区的源格子 {} 与目标容器中的内容不一致",
                    slot.index
                )));
            }
            let target_page = zone_page(slot.category)?;
            let current_page = slot.index / page_size;
            if current_page != target_page {
                grid.blocked[i] = true;
            }
        }
    }

    let mut plan = TransferPlan {
        direction: request.direction,
        moves: Vec::new(),
        leftovers: Vec::new(),
        moved_count: 0,
    };

    for slot in &request.source {
        let page = if uses_zones {
            zone_page(slot.category)?
        } else {
            0
        };
        if request.direction == Direction::Reshelve {
            let current = slot.index / page_size;
            if current == page {
                continue;
            }
        }
        let mut remaining = slot.count;
        let range = grid.page_range(page);

        if slot.stackable {
            // 先把剩余数量并入目标页已有的同键堆叠。
            for i in range.clone() {
                if remaining == 0 {
                    break;
                }
                if grid.blocked[i] || !grid.stackable[i] || grid.count[i] == 0 {
                    continue;
                }
                if grid.key[i].as_deref() != Some(slot.key.as_str()) {
                    continue;
                }
                let room = grid.max_stack[i].saturating_sub(grid.count[i]);
                if room == 0 {
                    continue;
                }
                let take = room.min(remaining);
                grid.count[i] += take;
                remaining -= take;
                plan.push_move(slot, i as u32, take, page, true)?;
            }
            // 再把剩余数量放入目标页的空格（每个空格的容量为堆叠上限）。
            while remaining > 0 {
                let Some(empty) = grid.empty_in(page) else {
                    break;
                };
                let place = remaining.min(slot.max_stack);
                grid.count[empty] = place;
                grid.max_stack[empty] = slot.max_stack;
                grid.stackable[empty] = true;
                grid.key[empty] = Some(slot.key.clone());
                remaining -= place;
                plan.push_move(slot, empty as u32, place, page, false)?;
            }
        } else {
            // 不可堆叠物品只放入目标页的空格，整格搬运。
            if let Some(empty) = grid.empty_in(page) {
                grid.count[empty] = slot.count;
                grid.max_stack[empty] = slot.max_stack;
                grid.stackable[empty] = false;
                grid.key[empty] = Some(slot.key.clone());
                plan.push_move(slot, empty as u32, slot.count, page, false)?;
                remaining = 0;
            }
        }

        if remaining > 0 {
            plan.leftovers.push(Leftover {
                from: slot.index,
                count: remaining,
                reason: LeftoverReason::TargetPageFull,
            });
        }
    }
    Ok(plan)
}

impl TransferPlan {
    fn push_move(
        &mut self,
        slot: &SlotItem,
        to: u32,
        count: u32,
        page: u32,
        merge: bool,
    ) -> Result<(), TransferError> {
        self.moved_count = self
            .moved_count
            .checked_add(count)
            .ok_or_else(|| invalid("搬运总件数超出上限"))?;
        self.moves.push(PlannedMove {
            from: slot.index,
            to,
            count,
            key: slot.key.clone(),
            category: slot.category,
            page,
            merge,
        });
        Ok(())
    }
}
