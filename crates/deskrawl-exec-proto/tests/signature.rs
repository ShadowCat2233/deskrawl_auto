//! 背包摘要：空背包常量、与各字段相关、与枚举顺序无关。

use deskrawl_exec_proto::{
    CONTAINER_INVENTORY, CONTAINER_STORAGE, EMPTY_INVENTORY_SIGNATURE, SlotDigest,
    inventory_signature,
};

fn slot(slot: u32, item_def: i32) -> SlotDigest {
    SlotDigest {
        slot,
        container: CONTAINER_INVENTORY,
        item_def,
        count: 1,
        locked: false,
        rarity: 2,
    }
}

fn base() -> Vec<SlotDigest> {
    vec![slot(0, 501), slot(1, 502), slot(4, 503)]
}

fn sig_with(f: impl FnOnce(&mut Vec<SlotDigest>)) -> u64 {
    let mut slots = base();
    f(&mut slots);
    inventory_signature(slots)
}

#[test]
fn empty_inventory_signature_is_fixed() {
    assert_eq!(inventory_signature(Vec::new()), EMPTY_INVENTORY_SIGNATURE);
    // SHA-256(b"deskrawl-exec/inventory-signature/v1\n") 的前 8 字节按小端解释。
    assert_eq!(EMPTY_INVENTORY_SIGNATURE, 0x82e6_7916_3e41_f99a);
}

#[test]
fn single_slot_test_vector() {
    // 由独立实现（.NET SHA-256）对“域前缀 + 21 字节格子编码”计算得到，固定编码格式。
    assert_eq!(inventory_signature([slot(0, 501)]), 0x7d02_d1d5_bf9a_bf01);
}

#[test]
fn empty_slots_are_ignored() {
    let mut empty = slot(3, 0);
    empty.count = 0;
    let mut negative = slot(9, 7);
    negative.count = -1;
    assert_eq!(
        inventory_signature([empty, negative]),
        EMPTY_INVENTORY_SIGNATURE
    );
    assert_eq!(sig_with(|s| s.push(empty)), inventory_signature(base()));
}

#[test]
fn enumeration_order_does_not_matter() {
    let forward = inventory_signature(base());
    let mut reversed = base();
    reversed.reverse();
    assert_eq!(inventory_signature(reversed), forward);
}

#[test]
fn depends_on_slot_position() {
    let original = inventory_signature(base());
    // 物品换到另一个格子。
    assert_ne!(sig_with(|s| s[2].slot = 5), original);
    // 两件物品互换格子。
    assert_ne!(
        sig_with(|s| {
            s[0].slot = 1;
            s[1].slot = 0;
        }),
        original
    );
}

#[test]
fn depends_on_container() {
    assert_ne!(
        sig_with(|s| s[1].container = CONTAINER_STORAGE),
        inventory_signature(base())
    );
}

#[test]
fn depends_on_count() {
    assert_ne!(sig_with(|s| s[0].count = 2), inventory_signature(base()));
}

#[test]
fn depends_on_lock_bit() {
    assert_ne!(
        sig_with(|s| s[0].locked = true),
        inventory_signature(base())
    );
}

#[test]
fn depends_on_rarity() {
    assert_ne!(sig_with(|s| s[2].rarity = 3), inventory_signature(base()));
}

#[test]
fn depends_on_item_definition() {
    assert_ne!(
        sig_with(|s| s[1].item_def = 999),
        inventory_signature(base())
    );
}

#[test]
fn removing_an_item_changes_signature() {
    assert_ne!(
        sig_with(|s| {
            s.pop();
        }),
        inventory_signature(base())
    );
}
