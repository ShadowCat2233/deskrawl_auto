//! 测试共用：带种子的伪随机数与虚构的枚举目录。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, dead_code)]

use deskrawl_core::{EnumCatalog, EnumKind};

/// SplitMix64：结果只取决于种子，便于复现。
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// `0..n` 中的均匀整数（`n > 0`）。
    pub fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }

    pub fn range(&mut self, lo: i64, hi_inclusive: i64) -> i64 {
        lo + self.below((hi_inclusive - lo + 1) as u64) as i64
    }

    pub fn chance(&mut self, numerator: u64, denominator: u64) -> bool {
        self.below(denominator) < numerator
    }

    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len() as u64) as usize]
    }
}

/// 虚构的枚举目录（不含任何游戏常量名）。
pub fn catalog() -> EnumCatalog {
    let mut c = EnumCatalog::new();
    let list = |names: &[(&str, i64)]| -> Vec<(String, i64)> {
        names.iter().map(|(n, v)| ((*n).to_owned(), *v)).collect()
    };
    c.insert(
        EnumKind::ItemType,
        list(&[("TypeWeapon", 0), ("TypeArmor", 1), ("TypeGem", 2)]),
    );
    c.insert(
        EnumKind::EquipSlot,
        list(&[("SlotNone", 0), ("SlotHand", 1), ("SlotBody", 2)]),
    );
    c.insert(
        EnumKind::Rarity,
        list(&[
            ("RarityCommon", 0),
            ("RarityRare", 1),
            ("RarityEpic", 2),
            ("RarityLegend", 3),
        ]),
    );
    c.insert(
        EnumKind::HeroClass,
        list(&[
            ("ClassNone", 0),
            ("ClassA", 1),
            ("ClassB", 2),
            ("ClassC", 4),
        ]),
    );
    c.insert(
        EnumKind::Stat,
        list(&[("StatA", 10), ("StatB", 11), ("StatC", 12), ("StatD", 13)]),
    );
    c.insert(
        EnumKind::ModifierKind,
        list(&[("KindFlat", 0), ("KindPercent", 1), ("KindMult", 2)]),
    );
    c
}
