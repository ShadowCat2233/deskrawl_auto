//! 快照到 `deskrawl_core::Snapshot` 的转换（`docs/core-spec.md` 第 1、6 节）。
//!
//! 超出 32 位范围的整数记为格子问题；有问题的格子在判定中只会得到 `Unknown`，因此问题字段
//! 填入的占位值不会影响结果。

use deskrawl_core as engine;

use crate::snapshot::{ContainerSnapshot, InstanceSnapshot, ItemSnapshot, SlotSnapshot, Snapshot};

struct Narrow<'a> {
    issues: &'a mut Vec<String>,
}

impl Narrow<'_> {
    fn i32(&mut self, field: &str, value: i64) -> i32 {
        i32::try_from(value).unwrap_or_else(|_| {
            self.issues
                .push(format!("字段 {field} 的值 {value} 超出 32 位整数范围"));
            0
        })
    }

    fn u32(&mut self, field: &str, value: u64) -> u32 {
        u32::try_from(value).unwrap_or_else(|_| {
            self.issues
                .push(format!("字段 {field} 的值 {value} 超出 32 位整数范围"));
            u32::MAX
        })
    }
}

fn item(n: &mut Narrow<'_>, item: &ItemSnapshot) -> engine::ItemDef {
    engine::ItemDef {
        asset: item.asset.clone(),
        item_type: n.i32("item_type", item.item_type),
        equip_slot: n.i32("equip_slot", item.equip_slot),
        base_rarity: n.i32("base_rarity", item.base_rarity),
        class_mask: n.i32("class_mask", item.class_mask),
        max_stack: n.i32("max_stack", item.max_stack),
    }
}

fn instance(n: &mut Narrow<'_>, instance: &InstanceSnapshot) -> engine::Instance {
    engine::Instance {
        item_level: n.i32("item_level", instance.item_level),
        rarity: n.i32("rarity", instance.rarity),
        locked: instance.locked,
        affixes: instance
            .affixes
            .iter()
            .map(|a| engine::Affix {
                stat: n.i32("stat", a.stat),
                kind: n.i32("kind", a.kind),
                // 词条数值由游戏中的 f32 解码而来，转回 f32 没有精度损失。
                value: a.value.map(|v| v as f32),
            })
            .collect(),
        upgrade_level: instance.upgrade_level.map(|v| n.i32("upgrade_level", v)),
        is_ancient: instance.is_ancient,
        is_black_mist: instance.is_black_mist,
    }
}

fn slot(slot: &SlotSnapshot) -> engine::Slot {
    let mut issues = slot.issues.clone();
    let mut n = Narrow {
        issues: &mut issues,
    };
    let index = n.u32("index", slot.index);
    let count = n.i32("count", slot.count);
    let item = slot.item.as_ref().map(|i| item(&mut n, i));
    let uid = slot.uid.clone().filter(|u| !u.is_empty());
    let state = match (&uid, &slot.instance) {
        (_, Some(i)) => engine::InstanceState::Present(instance(&mut n, i)),
        (Some(_), None) => engine::InstanceState::Missing,
        (None, None) => engine::InstanceState::None,
    };
    engine::Slot {
        index,
        count,
        uid,
        slot_locked: slot.slot_locked,
        item,
        instance: state,
        issues,
    }
}

fn container(kind: engine::ContainerKind, container: &ContainerSnapshot) -> engine::Container {
    engine::Container {
        kind,
        available: container.available,
        slot_count: u32::try_from(container.slot_count).unwrap_or(u32::MAX),
        slots: container.slots.iter().map(slot).collect(),
    }
}

impl Snapshot {
    /// 转换为规则引擎的快照模型。
    pub fn to_core(&self) -> engine::Snapshot {
        engine::Snapshot {
            captured_at: self.captured_at.clone(),
            complete: self.complete,
            issues: self.issues.clone(),
            containers: vec![
                container(engine::ContainerKind::Inventory, &self.containers.inventory),
                container(engine::ContainerKind::Storage, &self.containers.storage),
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::{AffixSnapshot, Containers};

    fn sample_slot(index: u64) -> SlotSnapshot {
        SlotSnapshot {
            index,
            count: 1,
            uid: Some(format!("u{index}")),
            slot_locked: false,
            item: Some(ItemSnapshot {
                asset: (index == 0).then(|| "FixtureBlade".to_owned()),
                item_type: 1,
                equip_slot: 2,
                base_rarity: 3,
                class_mask: 4,
                max_stack: 1,
            }),
            instance: None,
            issues: Vec::new(),
        }
    }

    #[test]
    fn converts_instance_states_and_values() {
        let mut present = sample_slot(0);
        present.instance = Some(InstanceSnapshot {
            item_level: 841,
            rarity: 3,
            locked: true,
            affixes: vec![
                AffixSnapshot {
                    stat: 21,
                    kind: 0,
                    value: Some(f64::from(1.05f32)),
                },
                AffixSnapshot {
                    stat: 22,
                    kind: 1,
                    value: None,
                },
            ],
            upgrade_level: Some(2),
            is_ancient: Some(false),
            is_black_mist: None,
        });
        let missing = sample_slot(1);
        let mut stackable = sample_slot(2);
        stackable.uid = None;
        let mut huge = sample_slot(3);
        huge.count = i64::from(i32::MAX) + 1;
        let mut blank = sample_slot(4);
        blank.uid = Some(String::new());
        let snapshot = Snapshot {
            schema: 1,
            pid: 7,
            captured_at: "2026-12-24T00:00:00.000Z".to_owned(),
            complete: true,
            issues: Vec::new(),
            containers: Containers {
                inventory: ContainerSnapshot {
                    available: true,
                    slot_count: 60,
                    slots: vec![present, missing, stackable, huge, blank],
                },
                storage: ContainerSnapshot {
                    available: false,
                    slot_count: 0,
                    slots: Vec::new(),
                },
            },
        };
        let converted = snapshot.to_core();
        assert_eq!(converted.containers.len(), 2);
        let inventory = &converted.containers[0];
        assert_eq!(inventory.kind, engine::ContainerKind::Inventory);
        assert_eq!(inventory.slot_count, 60);
        let engine::InstanceState::Present(i) = &inventory.slots[0].instance else {
            panic!("应有装备实例");
        };
        assert_eq!(i.affixes[0].value, Some(1.05f32));
        assert_eq!(i.affixes[1].value, None);
        assert_eq!(i.upgrade_level, Some(2));
        assert_eq!(inventory.slots[1].instance, engine::InstanceState::Missing);
        assert_eq!(inventory.slots[2].instance, engine::InstanceState::None);
        assert_eq!(
            inventory.slots[2].item.as_ref().map(|d| d.base_rarity),
            Some(3)
        );
        let asset = |i: usize| {
            inventory.slots[i]
                .item
                .as_ref()
                .and_then(|d| d.asset.clone())
        };
        assert_eq!(asset(0).as_deref(), Some("FixtureBlade"));
        assert_eq!(asset(2), None);
        assert_eq!(inventory.slots[3].issues.len(), 1);
        assert!(inventory.slots[3].issues[0].contains("count"));
        assert_eq!(inventory.slots[4].uid, None, "空 uid 与没有 uid 等价");
        assert_eq!(inventory.slots[4].instance, engine::InstanceState::None);
        let storage = &converted.containers[1];
        assert_eq!(storage.kind, engine::ContainerKind::Storage);
        assert!(!storage.available);
    }
}
