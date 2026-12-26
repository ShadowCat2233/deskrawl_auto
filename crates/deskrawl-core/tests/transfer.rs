//! 搬运计划（`docs/m11b-spec.md` 第 3 节）的单元测试。

use std::collections::BTreeMap;

use deskrawl_core::{
    Direction, LeftoverReason, PageInfo, PlanRequest, SlotCategory, SlotItem, TransferError,
    plan_transfer,
};

fn slot(
    index: u32,
    count: u32,
    max_stack: u32,
    stackable: bool,
    key: &str,
    category: SlotCategory,
) -> SlotItem {
    SlotItem {
        index,
        count,
        max_stack,
        stackable,
        key: key.to_owned(),
        category,
    }
}

fn page(index: u32, unlocked: bool) -> PageInfo {
    PageInfo { index, unlocked }
}

fn pages(count: u32, unlocked: &[u32]) -> Vec<PageInfo> {
    (0..count)
        .map(|i| page(i, i == 0 || unlocked.contains(&i)))
        .collect()
}

fn zones(pairs: &[(SlotCategory, u32)]) -> BTreeMap<SlotCategory, u32> {
    pairs.iter().copied().collect()
}

fn gem(index: u32, count: u32) -> SlotItem {
    slot(index, count, 10, true, "GemA", SlotCategory::Gem)
}

#[test]
fn deposit_merges_then_fills_empty_slots_in_the_zone_page() {
    let request = PlanRequest {
        direction: Direction::Deposit,
        source: vec![gem(0, 15)],
        destination_capacity: 16,
        page_size: 4,
        destination_slots: vec![gem(4, 8)],
        pages: pages(4, &[1, 2, 3]),
        zones: zones(&[(SlotCategory::Gem, 1)]),
    };
    let plan = plan_transfer(&request).expect("计划应成功");
    assert_eq!(plan.moved_count, 15);
    assert!(plan.leftovers.is_empty());
    assert_eq!(plan.moves.len(), 3);
    // 先并入已有堆叠（8 → 10），再依次放入第 1 页的空格 5、6。
    assert_eq!(
        (plan.moves[0].to, plan.moves[0].count, plan.moves[0].merge),
        (4, 2, true)
    );
    assert_eq!(
        (plan.moves[1].to, plan.moves[1].count, plan.moves[1].merge),
        (5, 10, false)
    );
    assert_eq!(
        (plan.moves[2].to, plan.moves[2].count, plan.moves[2].merge),
        (6, 3, false)
    );
    assert!(plan.moves.iter().all(|m| m.page == 1));
}

#[test]
fn deposit_does_not_borrow_other_pages_when_zone_page_is_full() {
    let request = PlanRequest {
        direction: Direction::Deposit,
        source: vec![gem(0, 5)],
        destination_capacity: 16,
        page_size: 4,
        destination_slots: vec![gem(4, 10), gem(5, 10), gem(6, 10), gem(7, 10)],
        pages: pages(4, &[1, 2, 3]),
        zones: zones(&[(SlotCategory::Gem, 1)]),
    };
    let plan = plan_transfer(&request).expect("计划应成功");
    assert!(plan.moves.is_empty());
    assert_eq!(plan.moved_count, 0);
    assert_eq!(plan.leftovers.len(), 1);
    assert_eq!(plan.leftovers[0].from, 0);
    assert_eq!(plan.leftovers[0].count, 5);
    assert_eq!(plan.leftovers[0].reason, LeftoverReason::TargetPageFull);
}

#[test]
fn deposit_partial_merge_keeps_the_remainder_as_leftover() {
    let request = PlanRequest {
        direction: Direction::Deposit,
        source: vec![gem(0, 15)],
        destination_capacity: 16,
        page_size: 4,
        destination_slots: vec![
            slot(4, 8, 10, true, "GemA", SlotCategory::Gem),
            slot(5, 10, 10, true, "GemA", SlotCategory::Gem),
            slot(6, 1, 2, false, "Sword", SlotCategory::Equipment),
            slot(7, 1, 2, false, "Axe", SlotCategory::Equipment),
        ],
        pages: pages(4, &[1, 2, 3]),
        zones: zones(&[(SlotCategory::Gem, 1)]),
    };
    let plan = plan_transfer(&request).expect("计划应成功");
    assert_eq!(plan.moves.len(), 1);
    assert_eq!((plan.moves[0].to, plan.moves[0].count), (4, 2));
    assert_eq!(plan.moved_count, 2);
    assert_eq!(plan.leftovers.len(), 1);
    assert_eq!(plan.leftovers[0].count, 13);
}

#[test]
fn deposit_equipment_reports_leftover_when_zone_page_is_full() {
    let request = PlanRequest {
        direction: Direction::Deposit,
        source: vec![
            slot(0, 1, 1, false, "uid-1", SlotCategory::Equipment),
            slot(1, 1, 1, false, "uid-2", SlotCategory::Equipment),
            slot(2, 1, 1, false, "uid-3", SlotCategory::Equipment),
        ],
        destination_capacity: 16,
        page_size: 4,
        destination_slots: vec![
            slot(8, 1, 1, false, "uid-9", SlotCategory::Equipment),
            slot(9, 1, 1, false, "uid-10", SlotCategory::Equipment),
            slot(10, 1, 1, false, "uid-11", SlotCategory::Equipment),
            slot(11, 1, 1, false, "uid-12", SlotCategory::Equipment),
        ],
        pages: pages(4, &[1, 2, 3]),
        zones: zones(&[(SlotCategory::Equipment, 2)]),
    };
    let plan = plan_transfer(&request).expect("计划应成功");
    assert!(plan.moves.is_empty());
    assert_eq!(plan.leftovers.len(), 3);
    assert!(plan.leftovers.iter().all(|l| l.count == 1));
}

#[test]
fn deposit_requires_unlocked_and_known_zone_pages() {
    let base = PlanRequest {
        direction: Direction::Deposit,
        source: vec![gem(0, 1)],
        destination_capacity: 16,
        page_size: 4,
        destination_slots: Vec::new(),
        pages: pages(4, &[]),
        zones: zones(&[(SlotCategory::Gem, 2)]),
    };
    assert_eq!(
        plan_transfer(&base),
        Err(TransferError::PageLocked {
            category: SlotCategory::Gem,
            page: 2,
        })
    );
    let missing = PlanRequest {
        zones: BTreeMap::new(),
        ..base.clone()
    };
    assert_eq!(
        plan_transfer(&missing),
        Err(TransferError::ZoneMissing(SlotCategory::Gem))
    );
    let unknown = PlanRequest {
        zones: zones(&[(SlotCategory::Gem, 9)]),
        ..base
    };
    assert_eq!(
        plan_transfer(&unknown),
        Err(TransferError::PageUnknown {
            category: SlotCategory::Gem,
            page: 9,
        })
    );
}

#[test]
fn withdraw_merges_into_inventory_and_uses_first_empty_slot() {
    let request = PlanRequest {
        direction: Direction::Withdraw,
        source: vec![
            gem(0, 8),
            slot(1, 1, 1, false, "uid-1", SlotCategory::Equipment),
        ],
        destination_capacity: 8,
        page_size: 8,
        destination_slots: vec![gem(2, 5), slot(3, 1, 1, false, "uid-9", SlotCategory::Rune)],
        pages: vec![page(0, true)],
        zones: BTreeMap::new(),
    };
    let plan = plan_transfer(&request).expect("计划应成功");
    assert_eq!(plan.moved_count, 9);
    assert!(plan.leftovers.is_empty());
    assert_eq!(
        (plan.moves[0].to, plan.moves[0].count, plan.moves[0].merge),
        (2, 5, true)
    );
    assert_eq!(
        (plan.moves[1].to, plan.moves[1].count, plan.moves[1].merge),
        (0, 3, false)
    );
    assert_eq!(
        (plan.moves[2].to, plan.moves[2].count, plan.moves[2].merge),
        (1, 1, false)
    );
}

#[test]
fn withdraw_reports_leftovers_when_inventory_is_full() {
    let request = PlanRequest {
        direction: Direction::Withdraw,
        source: vec![gem(0, 3), gem(1, 4)],
        destination_capacity: 2,
        page_size: 2,
        destination_slots: vec![
            slot(0, 1, 1, false, "uid-1", SlotCategory::Equipment),
            slot(1, 1, 1, false, "uid-2", SlotCategory::Equipment),
        ],
        pages: vec![page(0, true)],
        zones: BTreeMap::new(),
    };
    let plan = plan_transfer(&request).expect("计划应成功");
    assert!(plan.moves.is_empty());
    assert_eq!(plan.leftovers.len(), 2);
    assert_eq!((plan.leftovers[0].from, plan.leftovers[0].count), (0, 3));
    assert_eq!((plan.leftovers[1].from, plan.leftovers[1].count), (1, 4));
}

#[test]
fn reshelve_moves_only_items_outside_their_zone_page() {
    let request = PlanRequest {
        direction: Direction::Reshelve,
        source: vec![gem(0, 5), gem(8, 4)],
        destination_capacity: 16,
        page_size: 4,
        destination_slots: vec![gem(0, 5), gem(8, 4)],
        pages: pages(4, &[1, 2, 3]),
        zones: zones(&[(SlotCategory::Gem, 2)]),
    };
    let plan = plan_transfer(&request).expect("计划应成功");
    assert_eq!(plan.moves.len(), 1);
    assert_eq!((plan.moves[0].from, plan.moves[0].to), (0, 8));
    assert!(plan.moves[0].merge);
    assert_eq!(plan.moves[0].page, 2);
    assert_eq!(plan.moved_count, 5);
    assert!(plan.leftovers.is_empty());
}

#[test]
fn reshelve_does_not_reuse_selected_source_slots_as_destinations() {
    // 第 2 页的四个格子都是已选中的装备源格子（要搬到第 3 页）；宝石不能占用这些尚未搬走的格子。
    let equipment = |index: u32, key: &str| slot(index, 1, 1, false, key, SlotCategory::Equipment);
    let request = PlanRequest {
        direction: Direction::Reshelve,
        source: vec![
            gem(0, 5),
            equipment(8, "uid-8"),
            equipment(9, "uid-9"),
            equipment(10, "uid-10"),
            equipment(11, "uid-11"),
        ],
        destination_capacity: 16,
        page_size: 4,
        destination_slots: vec![
            gem(0, 5),
            equipment(8, "uid-8"),
            equipment(9, "uid-9"),
            equipment(10, "uid-10"),
            equipment(11, "uid-11"),
        ],
        pages: pages(4, &[1, 2, 3]),
        zones: zones(&[(SlotCategory::Gem, 2), (SlotCategory::Equipment, 3)]),
    };
    let plan = plan_transfer(&request).expect("计划应成功");
    assert_eq!(
        plan.moves
            .iter()
            .map(|m| (m.from, m.to, m.page))
            .collect::<Vec<_>>(),
        vec![(8, 12, 3), (9, 13, 3), (10, 14, 3), (11, 15, 3)]
    );
    assert_eq!(plan.leftovers.len(), 1);
    assert_eq!(plan.leftovers[0].from, 0);
    assert_eq!(plan.leftovers[0].count, 5);
}

#[test]
fn reshelve_rejects_source_that_differs_from_destination_grid() {
    let request = PlanRequest {
        direction: Direction::Reshelve,
        source: vec![gem(0, 6)],
        destination_capacity: 16,
        page_size: 4,
        destination_slots: vec![gem(0, 5)],
        pages: pages(4, &[1, 2, 3]),
        zones: zones(&[(SlotCategory::Gem, 2)]),
    };
    assert!(matches!(
        plan_transfer(&request),
        Err(TransferError::Invalid(_))
    ));
}

#[test]
fn stackable_item_splits_across_several_empty_slots() {
    let request = PlanRequest {
        direction: Direction::Deposit,
        source: vec![gem(0, 25)],
        destination_capacity: 16,
        page_size: 4,
        destination_slots: vec![
            slot(8, 1, 1, false, "uid-1", SlotCategory::Equipment),
            slot(9, 1, 1, false, "uid-2", SlotCategory::Equipment),
        ],
        pages: pages(4, &[1, 2, 3]),
        zones: zones(&[(SlotCategory::Gem, 2)]),
    };
    let plan = plan_transfer(&request).expect("计划应成功");
    assert_eq!(
        plan.moves
            .iter()
            .map(|m| (m.to, m.count))
            .collect::<Vec<_>>(),
        vec![(10, 10), (11, 10)]
    );
    assert_eq!(plan.moved_count, 20);
    assert_eq!(plan.leftovers.len(), 1);
    assert_eq!(plan.leftovers[0].count, 5);
}

#[test]
fn merge_skips_blocked_or_non_matching_stacks() {
    let request = PlanRequest {
        direction: Direction::Deposit,
        source: vec![gem(0, 4)],
        destination_capacity: 16,
        page_size: 4,
        destination_slots: vec![
            slot(4, 9, 10, true, "GemB", SlotCategory::Gem),
            slot(5, 5, 10, false, "GemA", SlotCategory::Gem),
            slot(6, 1, 1, false, "X", SlotCategory::Equipment),
            slot(7, 0, 10, true, "GemA", SlotCategory::Gem),
        ],
        pages: pages(4, &[1, 2, 3]),
        zones: zones(&[(SlotCategory::Gem, 1)]),
    };
    // 7 号格子数量为 0 在目标格子里不合法。
    assert!(matches!(
        plan_transfer(&request),
        Err(TransferError::Invalid(_))
    ));
    let fixed = PlanRequest {
        destination_slots: vec![
            slot(4, 9, 10, true, "GemB", SlotCategory::Gem),
            slot(5, 5, 10, false, "GemA", SlotCategory::Gem),
            slot(6, 1, 1, false, "X", SlotCategory::Equipment),
        ],
        ..request
    };
    let plan = plan_transfer(&fixed).expect("计划应成功");
    assert_eq!(plan.moves.len(), 1);
    assert_eq!((plan.moves[0].to, plan.moves[0].count), (7, 4));
    assert!(!plan.moves[0].merge);
}

#[test]
fn rejects_invalid_requests() {
    let base = PlanRequest {
        direction: Direction::Deposit,
        source: vec![gem(0, 1)],
        destination_capacity: 16,
        page_size: 4,
        destination_slots: Vec::new(),
        pages: pages(4, &[1, 2, 3]),
        zones: zones(&[(SlotCategory::Gem, 1)]),
    };
    let cases = [
        PlanRequest {
            source: vec![gem(0, 1), gem(0, 2)],
            ..base.clone()
        },
        PlanRequest {
            page_size: 3,
            ..base.clone()
        },
        PlanRequest {
            pages: vec![page(0, true), page(2, true)],
            ..base.clone()
        },
        PlanRequest {
            destination_slots: vec![gem(16, 1)],
            ..base.clone()
        },
        PlanRequest {
            source: vec![gem(0, 0)],
            ..base.clone()
        },
        PlanRequest {
            destination_capacity: 0,
            page_size: 0,
            pages: Vec::new(),
            ..base
        },
    ];
    for request in cases {
        assert!(
            matches!(plan_transfer(&request), Err(TransferError::Invalid(_))),
            "{request:?}"
        );
    }
}

#[test]
fn categories_map_from_item_types() {
    assert_eq!(
        SlotCategory::from_item_type(1),
        Some(SlotCategory::Material)
    );
    assert_eq!(
        SlotCategory::from_item_type(2),
        Some(SlotCategory::Consumable)
    );
    assert_eq!(
        SlotCategory::from_item_type(3),
        Some(SlotCategory::Equipment)
    );
    assert_eq!(
        SlotCategory::from_item_type(4),
        Some(SlotCategory::Equipment)
    );
    assert_eq!(SlotCategory::from_item_type(5), Some(SlotCategory::Rune));
    assert_eq!(SlotCategory::from_item_type(6), Some(SlotCategory::Gem));
    assert_eq!(
        SlotCategory::from_item_type(7),
        Some(SlotCategory::Commodity)
    );
    assert_eq!(SlotCategory::from_item_type(0), None);
    assert_eq!(SlotCategory::from_item_type(8), None);
    for category in SlotCategory::ALL {
        assert_eq!(SlotCategory::parse(category.as_str()), Some(category));
    }
}
