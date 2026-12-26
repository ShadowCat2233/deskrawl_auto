//! M13 地图候选只读结构与世界首领配额观测（`docs/m13-spec.md` 第 6.2 节）。
//!
//! 全部读取均为宿主外部只读内存（不调用游戏函数）。世界首领剩余次数不在宿主计算，
//! 宿主只提供 `used`、`day` 与常量 `DailyLimit`，精确入场门禁由原生 `map_entry_ok` 裁决。

use serde::Serialize;

use crate::auxiliary::{
    AuxiliaryRuntime, AuxiliaryType, NamedField, aux, instances, named, only, statics,
};
use crate::il2cpp::read_class;
use crate::metadata::ConstantValue;
use crate::model::GameModel;
use crate::process::{MemoryReader, read_u64};
use crate::runtime::RuntimeTypes;
use crate::write::read_int;

const WHAT: &str = "世界首领配额";
const BOOL_TRUE: &str = "WorldBoss";

/// 一张地图供深度托管选图决策的只读候选描述。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MapCandidate {
    /// Unity 资产名（非 `None` 的有效地图名）。
    pub map_id: String,
    /// `CombatMapType` 枚举常量名（解析失败回退数字字符串）。
    pub map_type: String,
    /// 当前难度前置完成。
    pub prereq_exact: bool,
    /// 地图不可用标志。
    pub is_unavailable: bool,
    /// 试玩版锁定。
    pub is_locked_in_demo: bool,
    /// 当前难度入场材料满足。
    pub material_ok: bool,
    /// 当前难度达到神话最低难度要求。
    pub mythic_min_diff_ok: bool,
    /// 神话解锁最高层数。
    pub mythic_max_unlocked_tier: Option<i32>,
    /// 敌人最低等级。
    pub enemy_min_level: i32,
    /// 敌人最高等级。
    pub enemy_max_level: i32,
    /// 世界首领已用次数（仅 WorldBoss 地图且配额可读时填充，其余为 `None`）。
    pub world_boss_used: Option<i32>,
    /// 世界首领每日次数上限常量 `DailyLimit`。
    pub world_boss_daily_limit: Option<i32>,
    /// `WorldBossEntryState.day`（配额所属日戳）。
    pub world_boss_day: Option<i64>,
}

/// 世界首领配额样本（一次读到的三元组）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WorldBossQuotaSample {
    pub(crate) used: i32,
    pub(crate) daily_limit: i32,
    pub(crate) day: i64,
}

/// 由刷图地图样本与可选首领配额组装地图候选列表（跳过没有有效 `map_key` 的地图）。
pub(crate) fn build_map_candidates(
    maps: &[crate::farm::FarmMapSample],
    boss: Option<WorldBossQuotaSample>,
) -> Vec<MapCandidate> {
    let mut out = Vec::new();
    for m in maps {
        let Some(map_id) = m.map_key.as_ref().filter(|s| !s.is_empty()) else {
            continue;
        };
        let map_type = m
            .map_type
            .clone()
            .unwrap_or_else(|| m.map_type_value.to_string());
        let is_world_boss = m.map_type.as_deref() == Some(BOOL_TRUE);
        let (used, limit, day) = if is_world_boss {
            match boss {
                Some(b) => (Some(b.used), Some(b.daily_limit), Some(b.day)),
                None => (None, None, None),
            }
        } else {
            (None, None, None)
        };
        out.push(MapCandidate {
            map_id: map_id.clone(),
            map_type,
            prereq_exact: m.prereq_exact,
            is_unavailable: m.is_unavailable,
            is_locked_in_demo: m.is_locked_in_demo,
            material_ok: m.material_ok,
            mythic_min_diff_ok: m.mythic_min_diff_ok,
            mythic_max_unlocked_tier: m.mythic_max_unlocked_tier,
            enemy_min_level: m.enemy_min_level,
            enemy_max_level: m.enemy_max_level,
            world_boss_used: used,
            world_boss_daily_limit: limit,
            world_boss_day: day,
        });
    }
    out
}

fn unique_named_index(model: &GameModel, name: &str) -> Result<u32, crate::error::GameError> {
    match model.metadata().find_types("", name)?.as_slice() {
        [one] => Ok(*one),
        other => Err(aux(
            WHAT,
            format!("名为 {name} 的类型有 {} 个（应恰好 1 个）", other.len()),
        )),
    }
}

fn named_field_named(
    fields: &[crate::model::FieldInfo],
    field_name: &str,
    type_name: Option<&str>,
) -> Result<NamedField, crate::error::GameError> {
    let one = only(
        instances(fields)
            .filter(|f| f.name == field_name && type_name.is_none_or(|t| f.type_name == t)),
    )
    .ok_or_else(|| aux(WHAT, "指定字段不存在或不唯一"))?;
    named(WHAT, one)
}

/// 离线识别的世界首领配额结构（挂在 `SaveSystem` → `SaveContainer` → `WorldBossEntries` 链上）。
#[derive(Debug)]
pub(crate) struct WorldBossTypes {
    save_ty: Result<AuxiliaryType, String>,
    save_fields: Vec<NamedField>,
    container_field: NamedField,
    entries_field: NamedField,
    day_field: NamedField,
    used_field: NamedField,
    daily_limit: i32,
}

impl WorldBossTypes {
    pub(crate) fn identify(model: &GameModel) -> Self {
        Self::identify_inner(model).unwrap_or_else(|e| Self::failed(e.to_string()))
    }

    fn failed(reason: String) -> Self {
        let bad = || NamedField {
            name: String::new(),
            offset: 0,
        };
        Self {
            save_ty: Err(reason),
            save_fields: Vec::new(),
            container_field: bad(),
            entries_field: bad(),
            day_field: bad(),
            used_field: bad(),
            daily_limit: 0,
        }
    }

    fn identify_inner(model: &GameModel) -> Result<Self, crate::error::GameError> {
        // SaveSystem 单例类型。
        let save_idx = unique_named_index(model, "SaveSystem")?;
        let si = model.type_info(save_idx)?;
        let s_fields = model.fields(save_idx)?;
        let full_self = si.full_name.clone();
        let single = only(statics(&s_fields).filter(|f| {
            !f.is_const && f.type_name == full_self && f.offset.is_some_and(|o| o >= 0)
        }))
        .ok_or_else(|| aux(WHAT, "SaveSystem 缺少唯一自类型静态单例字段"))?;
        let save_ty = AuxiliaryType {
            what: WHAT,
            index: save_idx,
            namespace: si.namespace.clone(),
            name: si.name.clone(),
            token: si.token,
            static_field: named(WHAT, single)?,
            instance_field: None,
            language_field: None,
        };
        let container_field = {
            let f = only(instances(&s_fields).filter(|f| f.type_name == "SaveContainer"))
                .ok_or_else(|| aux(WHAT, "SaveSystem 上 SaveContainer 类型实例字段不唯一"))?;
            named(WHAT, f)?
        };
        let save_fields: Vec<NamedField> = instances(&s_fields)
            .filter(|f| f.type_name == "SaveContainer")
            .map(|f| named(WHAT, f))
            .collect::<Result<Vec<_>, _>>()?;

        let cont_idx = unique_named_index(model, "SaveContainer")?;
        let cont_fields = model.fields(cont_idx)?;
        let entries_field = named_field_named(
            &cont_fields,
            "WorldBossEntries",
            Some("WorldBossEntryState"),
        )?;

        let wb_idx = unique_named_index(model, "WorldBossEntryState")?;
        let wb_fields = model.fields(wb_idx)?;
        let day_field = named_field_named(&wb_fields, "day", Some("System.Int64"))?;
        let used_field = named_field_named(&wb_fields, "used", Some("System.Int32"))?;

        // 常量 DailyLimit：通过字段默认值解码。
        let md = model.metadata();
        let wb_info = model.fields(wb_idx)?;
        let dl_fi = wb_info
            .iter()
            .find(|f| f.is_const && f.name == "DailyLimit" && f.type_name == "System.Int32")
            .ok_or_else(|| aux(WHAT, "WorldBossEntryState 缺少 DailyLimit 常量字段"))?;
        let mut dl_val = None;
        for global in md.field_range(wb_idx)? {
            let fd = md.field(global)?;
            if md.string(fd.name_index)? != "DailyLimit" {
                continue;
            }
            let def = md
                .field_default(global)
                .ok_or_else(|| aux(WHAT, "DailyLimit 缺少默认值"))?;
            let kind = model.scalar_kind(dl_fi.type_index)?.unwrap_or(8);
            match md.decode_constant(def.data_index, kind)? {
                ConstantValue::Integer(v) => {
                    dl_val = Some(i32::try_from(v).map_err(|_| aux(WHAT, "DailyLimit 超出 i32"))?);
                }
                other => return Err(aux(WHAT, format!("DailyLimit 不是整数常量：{other:?}"))),
            }
            break;
        }
        let daily_limit = dl_val.ok_or_else(|| aux(WHAT, "未解码到 DailyLimit 常量"))?;
        Ok(Self {
            save_ty: Ok(save_ty),
            save_fields,
            container_field,
            entries_field,
            day_field,
            used_field,
            daily_limit,
        })
    }

    pub(crate) fn indices(&self) -> Vec<u32> {
        self.save_ty.iter().map(|t| t.index).collect()
    }

    pub(crate) fn into_runtime(self, slots: impl Fn(u32) -> Option<Vec<u64>>) -> WorldBossRuntime {
        match self.save_ty {
            Ok(ty) => {
                let rt = match slots(ty.index) {
                    Some(addrs) => Ok(AuxiliaryRuntime::new(ty, addrs)),
                    None => Err("GameAssembly.dll 中没有 SaveSystem 的类型信息引用槽".to_owned()),
                };
                WorldBossRuntime {
                    save: rt,
                    save_fields: self.save_fields,
                    container_field: self.container_field,
                    entries_field: self.entries_field,
                    day_field: self.day_field,
                    used_field: self.used_field,
                    daily_limit: self.daily_limit,
                }
            }
            Err(reason) => WorldBossRuntime {
                save: Err(reason),
                save_fields: Vec::new(),
                container_field: self.container_field,
                entries_field: self.entries_field,
                day_field: self.day_field,
                used_field: self.used_field,
                daily_limit: self.daily_limit,
            },
        }
    }
}

/// 绑定后的世界首领配额只读采集器。
#[derive(Debug)]
pub(crate) struct WorldBossRuntime {
    save: Result<AuxiliaryRuntime, String>,
    save_fields: Vec<NamedField>,
    container_field: NamedField,
    entries_field: NamedField,
    day_field: NamedField,
    used_field: NamedField,
    daily_limit: i32,
}

fn check_class_and_fields(
    mem: &(impl MemoryReader + ?Sized),
    offsets: &crate::il2cpp::RuntimeOffsets,
    obj: u64,
    expect_class: &str,
    fields: &[NamedField],
) -> Result<(), crate::error::GameError> {
    if obj == 0 {
        return Err(aux(WHAT, "链路上的对象引用为空"));
    }
    let class = read_class(mem, offsets, read_u64(mem, obj + offsets.object_class)?)?;
    if class.name != expect_class {
        return Err(aux(WHAT, "链路上的对象类名与预期不符"));
    }
    for f in fields {
        if class.field(&f.name).map(|cf| i64::from(cf.offset)) != i64::try_from(f.offset).ok() {
            return Err(aux(WHAT, "链路上的运行时字段偏移与 metadata 不一致"));
        }
    }
    Ok(())
}

impl WorldBossRuntime {
    pub(crate) fn read(
        &self,
        mem: &(impl MemoryReader + ?Sized),
        rt: &RuntimeTypes,
    ) -> Result<Option<WorldBossQuotaSample>, crate::error::GameError> {
        let save_rt = self.save.as_ref().map_err(|r| aux(WHAT, r.clone()))?;
        let save_obj = match save_rt.singleton_opt(mem, rt)? {
            Some(obj) => obj,
            None => return Ok(None),
        };
        check_class_and_fields(mem, rt.offsets(), save_obj, "SaveSystem", &self.save_fields)?;
        let container = read_u64(mem, save_obj + self.container_field.offset)?;
        check_class_and_fields(
            mem,
            rt.offsets(),
            container,
            "SaveContainer",
            std::slice::from_ref(&self.entries_field),
        )?;
        let wb = read_u64(mem, container + self.entries_field.offset)?;
        check_class_and_fields(
            mem,
            rt.offsets(),
            wb,
            "WorldBossEntryState",
            &[self.day_field.clone(), self.used_field.clone()],
        )?;
        let day = read_int(mem, wb + self.day_field.offset, 8)?;
        let used = i32::try_from(read_int(mem, wb + self.used_field.offset, 4)?)
            .map_err(|_| aux(WHAT, "首领已用次数超出 i32"))?;
        Ok(Some(WorldBossQuotaSample {
            used,
            daily_limit: self.daily_limit,
            day,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_map(
        key: Option<&str>,
        map_type: Option<&str>,
        map_type_value: i32,
    ) -> crate::farm::FarmMapSample {
        crate::farm::FarmMapSample {
            map_key: key.map(str::to_owned),
            name_key: String::new(),
            map_type: map_type.map(str::to_owned),
            map_type_value,
            is_mythic_map: false,
            mythic_tier: 0,
            mythic_max_unlocked_tier: None,
            enemy_min_level: 1,
            enemy_max_level: 5,
            max_encounters: 10,
            prereq_exact: true,
            prereq_any: true,
            is_unavailable: false,
            is_locked_in_demo: false,
            time_gate_unknown: false,
            mythic_min_diff_ok: true,
            material_ok: true,
            eligible: true,
            requirements: Vec::new(),
            exp_multiplier_at_default_tier: 1.0,
            xp_basis: String::new(),
            xp_estimate_without_bonus: 0,
            pool_mobs_per_run: 0.0,
        }
    }

    #[test]
    fn map_candidates_map_type_fallback_and_boss_fields_only_for_world_boss() {
        let maps = vec![
            sample_map(Some("Cave1"), Some("Normal"), 0),
            sample_map(None, Some("Normal"), 0),
            sample_map(Some("BossArena"), Some("WorldBoss"), 4),
            sample_map(Some("MythA"), None, 1),
        ];
        let boss = WorldBossQuotaSample {
            used: 7,
            daily_limit: 30,
            day: 19999,
        };
        let out = build_map_candidates(&maps, Some(boss));
        assert_eq!(out.len(), 3, "map_key 为 None 的地图被跳过");
        assert_eq!(out[0].map_type, "Normal");
        assert_eq!(out[0].world_boss_used, None);
        assert_eq!(out[1].map_id, "BossArena");
        assert_eq!(out[1].world_boss_used, Some(7));
        assert_eq!(out[1].world_boss_daily_limit, Some(30));
        assert_eq!(out[1].world_boss_day, Some(19999));
        assert_eq!(out[2].map_type, "1", "枚举名解析失败回退数字字符串");

        // 首领配额不可读时 WorldBoss 地图的配额字段为 None 而不影响其他字段。
        let no_boss = build_map_candidates(&maps, None);
        assert_eq!(no_boss[1].world_boss_used, None);
        assert_eq!(no_boss[1].world_boss_daily_limit, None);
        assert_eq!(no_boss[1].world_boss_day, None);
    }
}
