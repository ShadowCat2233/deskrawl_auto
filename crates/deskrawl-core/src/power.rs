//! 换装参考战力估算（M11a，`docs/m11a-spec.md` 第 5 节）。
//!
//! 纯计算：固定单体目标场景下，对装备词条按属性常量名与数值类型折算为参考分，
//! 仅用于同一槽位换装前后的相对比较；**不是游戏的实际战力公式**，也不模拟特殊装备效果。
//!
//! - 权重按 `StatType` 常量名从固定表取得（进攻向、防御向各一个系数）；
//! - `Flat` 直接取数值；`PercentAdd` / `PercentMult` 取「百分点」（数值 × 100）；
//! - 属性名或数值类型不在目录/权重表中，或数值缺失的词条计入 `uncounted`，不贡献分值；
//! - 同一槽位换装的参考变化 = 候选装备词条总分 − 当前装备词条总分。

use serde::Serialize;

use crate::catalog::{EnumCatalog, EnumKind};
use crate::model::Affix;

/// 一件装备（或一组词条）的参考战力。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct PowerScore {
    /// 进攻向参考分。
    pub offense: f64,
    /// 防御向参考分。
    pub defense: f64,
    /// 参考总分（进攻 + 防御）。
    pub total: f64,
    /// 计入分值的词条数。
    pub counted: u32,
    /// 未计入分值的词条数（属性未知、数值类型未知或数值缺失）。
    pub uncounted: u32,
}

/// 同一槽位换装前后的参考战力对比。
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PowerComparison {
    /// 当前装备。
    pub current: PowerScore,
    /// 候选装备。
    pub candidate: PowerScore,
    /// 参考总分变化（候选 − 当前）。
    pub delta: f64,
}

/// 属性常量名对应的参考权重 `(进攻, 防御)`；不在表中时为 `None`。
///
/// 权重是项目自行设定的参考系数：Flat 词条按数值计，百分比词条按百分点计。
/// 未列出的属性（例如稀有/特殊词条）不计入参考分。
pub fn stat_weight(name: &str) -> Option<(f64, f64)> {
    let weight = match name {
        // 进攻向
        "WeaponDamage" | "Damage" => (1.0, 0.0),
        "Strength" | "Dexterity" | "Intelligence" => (1.0, 0.0),
        "DamagePercent" => (200.0, 0.0),
        "AttackSpeed" => (300.0, 0.0),
        "WeaponSpeed" => (200.0, 0.0),
        "CritChance" => (300.0, 0.0),
        "CritDamage" => (40.0, 0.0),
        "DamagePhysical" | "DamageFire" | "DamageCold" | "DamageLightning" | "DamagePoison"
        | "DamageArcane" | "DamageOverTime" => (25.0, 0.0),
        "DamageVsHealthy"
        | "DamageVsInjured"
        | "DamageVsElite"
        | "DamageVsDistant"
        | "DamageVsSlowed"
        | "DamageVsImmobilized"
        | "DamageVsBleeding"
        | "DamageVsPoisoned"
        | "DamageVsBurned"
        | "VulnerableDamage" => (20.0, 0.0),
        "BasicAttackDamage" => (40.0, 0.0),
        "StrongAttackDamage" | "SpecialAbilityDamage" => (20.0, 0.0),
        // 防御与功能向
        "MaxHealth" => (0.0, 0.2),
        "MaxHealthPercent" => (0.0, 60.0),
        "Armor" => (0.0, 1.0),
        "ArmorPercent" => (0.0, 50.0),
        "MagicResist" => (0.0, 0.6),
        "MagicResistPercent" => (0.0, 35.0),
        "Dodge" => (0.0, 200.0),
        "DamageReduction" => (0.0, 120.0),
        "FinalDamageReduction" => (0.0, 180.0),
        "CritDamageReduction" => (0.0, 80.0),
        "PhysicalDamageReduction"
        | "FireDamageReduction"
        | "ColdDamageReduction"
        | "LightningDamageReduction"
        | "PoisonDamageReduction"
        | "ArcaneDamageReduction" => (0.0, 60.0),
        "LifeOnHit" | "LifeOnKill" => (0.0, 1.5),
        "LifeRegen" => (0.0, 0.5),
        "HealingReceivedBonus" => (0.0, 30.0),
        "MaxMana" => (0.0, 0.05),
        "ManaRegen" | "ManaOnKill" => (0.0, 0.5),
        "ManaCostReduction" => (0.0, 40.0),
        "CooldownReduction" => (0.0, 80.0),
        "PotionCharges" => (0.0, 10.0),
        "Capacity" => (0.0, 0.2),
        "Thorns" => (0.0, 0.2),
        "ThornsDamagePercent" => (0.0, 20.0),
        "GoldFind" | "MagicFind" | "HpPotionFind" | "MaterialFind" | "XPGain" => (0.0, 2.0),
        "GemSlots" => (0.0, 5.0),
        _ => return None,
    };
    Some(weight)
}

/// 计算一组词条的参考战力。规则见模块文档。
pub fn score_affixes(affixes: &[Affix], catalog: &EnumCatalog) -> PowerScore {
    let mut score = PowerScore::default();
    for affix in affixes {
        let Some(value) = affix.value else {
            score.uncounted += 1;
            continue;
        };
        if !value.is_finite() {
            score.uncounted += 1;
            continue;
        }
        let (Some(stat), Some(kind)) = (
            catalog.name_of(EnumKind::Stat, i64::from(affix.stat)),
            catalog.name_of(EnumKind::ModifierKind, i64::from(affix.kind)),
        ) else {
            score.uncounted += 1;
            continue;
        };
        let normalized = match kind {
            "Flat" => f64::from(value),
            "PercentAdd" | "PercentMult" => f64::from(value) * 100.0,
            _ => {
                score.uncounted += 1;
                continue;
            }
        };
        let Some((offense, defense)) = stat_weight(stat) else {
            score.uncounted += 1;
            continue;
        };
        score.offense += offense * normalized;
        score.defense += defense * normalized;
        score.counted += 1;
    }
    score.total = score.offense + score.defense;
    score
}

/// 同一槽位换装的参考战力对比：`current` 为当前装备词条，`candidate` 为候选装备词条。
pub fn compare_affixes(
    current: &[Affix],
    candidate: &[Affix],
    catalog: &EnumCatalog,
) -> PowerComparison {
    let current = score_affixes(current, catalog);
    let candidate = score_affixes(candidate, catalog);
    PowerComparison {
        current,
        candidate,
        delta: candidate.total - current.total,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> EnumCatalog {
        let mut c = EnumCatalog::new();
        c.insert(
            EnumKind::Stat,
            vec![
                ("WeaponDamage".to_owned(), 1),
                ("AttackSpeed".to_owned(), 2),
                ("MaxHealth".to_owned(), 3),
                ("UnknownStat".to_owned(), 4),
            ],
        );
        c.insert(
            EnumKind::ModifierKind,
            vec![
                ("Flat".to_owned(), 0),
                ("PercentAdd".to_owned(), 1),
                ("PercentMult".to_owned(), 2),
                ("WeirdKind".to_owned(), 3),
            ],
        );
        c
    }

    fn affix(stat: i32, kind: i32, value: Option<f32>) -> Affix {
        Affix { stat, kind, value }
    }

    #[test]
    fn flat_percent_and_unknown_stats() {
        let c = catalog();
        let affixes = [
            affix(1, 0, Some(10.0)),     // WeaponDamage Flat 10 → 10
            affix(2, 0, Some(0.015625)), // AttackSpeed Flat 0.015625 → 4.6875
            affix(1, 1, Some(0.125)),    // WeaponDamage PercentAdd 12.5 → 12.5
            affix(3, 0, Some(100.0)),    // MaxHealth Flat 100 → 20
            affix(4, 0, Some(5.0)),      // unknown stat
            affix(1, 3, Some(1.0)),      // unknown kind
            affix(1, 0, None),           // missing value
        ];
        let score = score_affixes(&affixes, &c);
        assert!((score.offense - 27.1875).abs() < 1e-9);
        assert!((score.defense - 20.0).abs() < 1e-9);
        assert!((score.total - 47.1875).abs() < 1e-9);
        assert_eq!(score.counted, 4);
        assert_eq!(score.uncounted, 3);
    }

    #[test]
    fn percent_kinds_are_scaled_to_points() {
        let c = catalog();
        let add = score_affixes(&[affix(1, 1, Some(0.125))], &c);
        let mult = score_affixes(&[affix(1, 2, Some(0.125))], &c);
        assert!((add.offense - 12.5).abs() < 1e-9);
        assert!((mult.offense - 12.5).abs() < 1e-9);
    }

    #[test]
    fn comparison_is_candidate_minus_current() {
        let c = catalog();
        let current = [affix(1, 0, Some(10.0))];
        let candidate = [affix(1, 0, Some(15.0)), affix(3, 0, Some(50.0))];
        let cmp = compare_affixes(&current, &candidate, &c);
        assert!((cmp.current.total - 10.0).abs() < 1e-9);
        assert!((cmp.candidate.total - 25.0).abs() < 1e-9);
        assert!((cmp.delta - 15.0).abs() < 1e-9);
    }

    #[test]
    fn empty_affixes_score_zero() {
        let score = score_affixes(&[], &catalog());
        assert_eq!(score, PowerScore::default());
    }
}
