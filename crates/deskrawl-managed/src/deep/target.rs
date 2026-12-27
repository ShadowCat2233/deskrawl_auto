//! 下一目标地图与优先策略纯函数（`docs/m13-spec.md` 7.4.C）。

use super::settings::{DeepSettings, FarmPriority, FarmStrategy};
use super::types::{DeepRuntime, MapCandidateLite, TargetDecision};
use crate::backend::Observation;

/// 优先玩法失败后回退冷却（10 分钟）。
pub const PRIORITY_RETRY_COOLDOWN_MS: u64 = 10 * 60 * 1000;
/// 跨难度入图失败后回退冷却（30 分钟）。
pub const DIFFICULTY_RETRY_COOLDOWN_MS: u64 = 30 * 60 * 1000;

fn mythic_tier_for_map(settings: &DeepSettings, m: Option<&MapCandidateLite>) -> u32 {
    let Some(m) = m else { return 0 };
    if m.map_type != "Mythic" {
        return 0;
    }
    let upper = m
        .mythic_max_unlocked_tier
        .map_or(100u32, |u| u32::try_from(u.clamp(1, 100)).unwrap_or(100));
    settings.mythic_start_tier.clamp(1, upper)
}

fn map_decision(
    _settings: &DeepSettings,
    map_id: String,
    mythic_tier: u32,
    is_mythic: bool,
    from_priority: Option<FarmPriority>,
) -> TargetDecision {
    TargetDecision::Target {
        is_world_boss: !is_mythic && from_priority == Some(FarmPriority::WorldBossFirst),
        map_id,
        mythic_tier,
        is_mythic,
        from_priority,
    }
}

fn base_strategy_target(
    settings: &DeepSettings,
    obs: &Observation,
    deep: &DeepRuntime,
    now_ms: u64,
) -> TargetDecision {
    match settings.strategy {
        FarmStrategy::SingleMap => {
            let m = obs
                .maps
                .iter()
                .find(|m| m.map_id == settings.primary_map_id);
            let is_mythic = m.is_some_and(|m| m.map_type == "Mythic");
            let tier = mythic_tier_for_map(settings, m);
            map_decision(
                settings,
                settings.primary_map_id.clone(),
                tier,
                is_mythic,
                None,
            )
        }
        FarmStrategy::DualMap => {
            let id = if deep.map_cursor.is_multiple_of(2) {
                settings.primary_map_id.clone()
            } else {
                settings.secondary_map_id.clone()
            };
            let m = obs.maps.iter().find(|m| m.map_id == id);
            let is_mythic = m.is_some_and(|m| m.map_type == "Mythic");
            let tier = mythic_tier_for_map(settings, m);
            map_decision(settings, id, tier, is_mythic, None)
        }
        FarmStrategy::PushMap => {
            // 有序候选：普通图、非不可用、非试玩锁定、当前难度前置完成，按敌人最低等级升序、原下标升序稳定排序。
            let mut seq: Vec<(usize, &MapCandidateLite)> = obs
                .maps
                .iter()
                .enumerate()
                .filter(|(_, m)| {
                    m.map_type == "Normal"
                        && !m.is_unavailable
                        && !m.is_locked_in_demo
                        && m.prereq_exact
                })
                .collect();
            seq.sort_by_key(|(idx, m)| (m.enemy_min_level, *idx));
            if seq.is_empty() {
                if valid_nonempty(&settings.primary_map_id) {
                    return map_decision(settings, settings.primary_map_id.clone(), 0, false, None);
                }
                return TargetDecision::NoTarget(
                    "自动推图：当前没有前置已完成且可用的普通地图".to_owned(),
                );
            }
            let chosen: &MapCandidateLite = match &deep.current_map_id {
                Some(cur) => match seq.iter().position(|(_, m)| &m.map_id == cur) {
                    Some(pos) => {
                        // 后面有前置已完成的下一关则选下一关；否则继续刷当前已解锁的最高可用图（最后一张）。
                        if pos + 1 < seq.len() {
                            seq[pos + 1].1
                        } else {
                            seq.last().map_or(seq[pos].1, |x| x.1)
                        }
                    }
                    None => {
                        if valid_nonempty(&settings.primary_map_id)
                            && let Some((_, m)) = seq
                                .iter()
                                .find(|(_, m)| m.map_id == settings.primary_map_id)
                        {
                            m
                        } else {
                            seq[0].1
                        }
                    }
                },
                None => {
                    if valid_nonempty(&settings.primary_map_id)
                        && let Some(m) = obs
                            .maps
                            .iter()
                            .find(|m| m.map_id == settings.primary_map_id)
                    {
                        m
                    } else {
                        seq[0].1
                    }
                }
            };
            map_decision(settings, chosen.map_id.clone(), 0, false, None)
        }
        FarmStrategy::CrossDifficulty => {
            let cur_diff = obs.status.selected_difficulty.as_ref().and_then(|name| {
                obs.world_difficulties
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, v)| *v)
            });
            let cap_diff = settings.target_difficulty.as_ref().and_then(|name| {
                obs.world_difficulties
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, v)| *v)
            });

            if deep.diff_stage_runs >= settings.runs_per_difficulty
                && now_ms >= deep.difficulty_cooldown_until_ms
                && let (Some(cur_v), Some(cap_v)) = (cur_diff, cap_diff)
            {
                let max_v = obs.status.max_difficulty.as_ref().and_then(|name| {
                    obs.world_difficulties
                        .iter()
                        .find(|(n, _)| n == name)
                        .map(|(_, v)| *v)
                });
                let upper = max_v.map_or(cap_v, |mv| mv.min(cap_v));
                let mut sorted = obs.world_difficulties.clone();
                sorted.sort_by_key(|(_, v)| *v);
                let next = sorted.iter().find(|(_, v)| *v > cur_v && *v <= upper);
                if let Some((label, val)) = next
                    && let Ok(d_u32) = u32::try_from(*val)
                {
                    return TargetDecision::DifficultyStep {
                        difficulty: d_u32,
                        label: label.clone(),
                    };
                }
            }
            let m = obs
                .maps
                .iter()
                .find(|m| m.map_id == settings.primary_map_id);
            let is_mythic = m.is_some_and(|m| m.map_type == "Mythic");
            map_decision(
                settings,
                settings.primary_map_id.clone(),
                0,
                is_mythic,
                None,
            )
        }
    }
}

fn valid_nonempty(id: &str) -> bool {
    !id.is_empty()
}

/// 纯函数 `choose_next_target`：世界首领优先 / 神话优先（冷却外）→ 基础策略。
pub fn choose_next_target(
    settings: &DeepSettings,
    obs: &Observation,
    deep: &DeepRuntime,
    now_ms: u64,
) -> TargetDecision {
    // 1. 世界首领优先。
    if settings.priority == FarmPriority::WorldBossFirst
        && now_ms >= deep.priority_cooldown_until_ms
    {
        let cand = if !settings.world_boss_map_id.is_empty() {
            obs.maps
                .iter()
                .find(|m| m.map_id == settings.world_boss_map_id)
        } else {
            obs.maps.iter().find(|m| m.map_type == "WorldBoss")
        };
        if let Some(m) = cand
            && !m.is_unavailable
            && !m.is_locked_in_demo
            && m.prereq_exact
            && m.material_ok
        {
            // 世界首领指定难度：当前难度不符时先切难度（切换确认后重新选目标）。
            if let Some(want) = settings
                .world_boss_difficulty
                .as_deref()
                .filter(|s| !s.is_empty())
                && obs.status.selected_difficulty.as_deref() != Some(want)
                && let Some((_, v)) = obs.world_difficulties.iter().find(|(n, _)| n == want)
                && let Ok(diff) = u32::try_from(*v)
            {
                return TargetDecision::DifficultyStep {
                    difficulty: diff,
                    label: want.to_owned(),
                };
            }
            return map_decision(
                settings,
                m.map_id.clone(),
                0,
                false,
                Some(FarmPriority::WorldBossFirst),
            );
        }
        // 不可用：本次回退基础策略（状态机在拿到非优先决策时按规则写入 priority_cooldown_until_ms）。
    }

    // 2. 神话裂隙优先。
    if settings.priority == FarmPriority::MythicFirst && now_ms >= deep.priority_cooldown_until_ms {
        let cand = if !settings.mythic_map_id.is_empty() {
            obs.maps.iter().find(|m| m.map_id == settings.mythic_map_id)
        } else {
            obs.maps.iter().find(|m| m.map_type == "Mythic")
        };
        if let Some(m) = cand
            && m.mythic_min_diff_ok
            && !m.is_unavailable
            && m.material_ok
        {
            let unlocked_cap = m.mythic_max_unlocked_tier.unwrap_or(1);
            if unlocked_cap >= 1 {
                let upper = u32::try_from(unlocked_cap.min(100)).unwrap_or(1);
                let start = settings.mythic_start_tier.min(settings.mythic_max_tier);
                let tier = start.clamp(1, upper);
                return map_decision(
                    settings,
                    m.map_id.clone(),
                    tier,
                    true,
                    Some(FarmPriority::MythicFirst),
                );
            }
        }
    }

    // 3. 基础策略。
    base_strategy_target(settings, obs, deep, now_ms)
}
