//! 词条组合规则文档与三池三值判定（`docs/affix-combo-spec.md`）。
//!
//! 纯计算模块：结构校验复用 [`RuleSet::from_value`] 的条件与品质列表规则；
//! 判定复用 [`crate::eval::evaluate`] 对三个子池分别三值求值后按三值逻辑与合并。

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::{Value, json};

use crate::catalog::{EnumCatalog, EnumKind};
use crate::compile::CompiledRule;
use crate::error::RuleError;
use crate::eval::{Tri, Verdict, evaluate};
use crate::model::{ContainerKind, Slot};
use crate::rules::{
    Action, Filter, MAX_ID_LEN, MAX_NAME_CHARS, MAX_STATS, RULES_SCHEMA, Rule, RuleSet,
    StatCondition,
};

/// 文档当前 schema。
pub const AFFIX_COMBO_SCHEMA: u32 = 1;
/// 分组数上限。
pub const MAX_COMBO_GROUPS: usize = 200;
/// 每组命名组合数上限。
pub const MAX_COMBOS_PER_GROUP: usize = 50;
/// 全文档组合总数上限。
pub const MAX_COMBOS_TOTAL: usize = 1000;
/// 单池最多条件数（与通用规则一致）。
pub const MAX_POOL_STATS: usize = MAX_STATS;
/// 单个组合三池条件总数上限。
pub const MAX_TOTAL_POOL_STATS: usize = 32;
/// 装备资源名字符数上限。
pub const MAX_ASSET_CHARS: usize = 128;

/// 装备分组引用（文档操作与接口参数共用）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct GroupKey {
    /// 装备部位枚举常量名。
    pub equip_slot: String,
    /// 具体装备资源名；`None` 表示部位通用分组。
    pub asset: Option<String>,
}

impl GroupKey {
    /// 构造引用。
    pub fn new(equip_slot: impl Into<String>, asset: Option<String>) -> Self {
        Self {
            equip_slot: equip_slot.into(),
            asset,
        }
    }
}

/// 命名词条组合。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AffixCombo {
    /// 组合 ID。
    pub id: String,
    /// 组合名称（已去除首尾空白）。
    pub name: String,
    /// 是否启用。
    pub enabled: bool,
    /// 动作：`lock` 或 `mark`。
    pub action: Action,
    /// 品质过滤（空表示不限）。
    pub rarities: Vec<String>,
    /// 主词条条件（要求全部命中）。
    pub main: Vec<StatCondition>,
    /// 副词条条件。
    pub sub: Vec<StatCondition>,
    /// 副词条至少命中数。
    pub sub_min_hits: u32,
    /// 随机词条池条件。
    pub pool: Vec<StatCondition>,
    /// 随机词条池至少命中数（0 表示不约束）。
    pub pool_min_hits: u32,
}

/// 装备分组。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AffixComboGroup {
    /// 装备部位枚举常量名。
    pub equip_slot: String,
    /// 具体装备资源名；`None` 表示部位通用。
    pub asset: Option<String>,
    /// 组内命名组合。
    pub combos: Vec<AffixCombo>,
}

impl AffixComboGroup {
    /// 分组键。
    pub fn key(&self) -> GroupKey {
        GroupKey {
            equip_slot: self.equip_slot.clone(),
            asset: self.asset.clone(),
        }
    }
}

/// 词条组合文档。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AffixComboDoc {
    /// schema。
    pub schema: u32,
    /// 装备分组列表。
    pub groups: Vec<AffixComboGroup>,
}

impl Default for AffixComboDoc {
    fn default() -> Self {
        Self {
            schema: AFFIX_COMBO_SCHEMA,
            groups: Vec::new(),
        }
    }
}

impl AffixComboDoc {
    /// 全部组合总数。
    pub fn total_combos(&self) -> usize {
        self.groups.iter().map(|g| g.combos.len()).sum()
    }

    /// 按 id 查找组合与其所在分组（返回 `(group_index, combo_index)`）。
    pub fn find_combo(&self, id: &str) -> Option<(usize, usize)> {
        self.groups.iter().enumerate().find_map(|(gi, group)| {
            group
                .combos
                .iter()
                .position(|c| c.id == id)
                .map(|ci| (gi, ci))
        })
    }

    /// 按分组键查找分组下标。
    pub fn find_group(&self, key: &GroupKey) -> Option<usize> {
        self.groups.iter().position(|g| g.key() == *key)
    }

    /// 从 JSON 值解析并做全量结构校验；`affix_capacity` 仅在组合指定了 `rarities` 时参与可达性检查。
    pub fn from_value(value: &Value) -> Result<Self, Vec<RuleError>> {
        Self::from_value_with_capacity(value, &BTreeMap::new())
    }

    /// 同 [`Self::from_value`]，可传入品质词条容量做可达性检查。
    pub fn from_value_with_capacity(
        value: &Value,
        affix_capacity: &BTreeMap<String, u32>,
    ) -> Result<Self, Vec<RuleError>> {
        let mut errors = Vec::new();
        let Value::Object(map) = value else {
            return Err(vec![RuleError::new("$", "顶层应为对象")]);
        };
        check_unknown_keys(map, &["schema", "groups"], "$", &mut errors);
        match map.get("schema") {
            Some(v) if v.as_u64() == Some(u64::from(AFFIX_COMBO_SCHEMA)) => {}
            _ => errors.push(RuleError::new("schema", "schema 必须为 1")),
        }
        let empty_groups = Vec::new();
        let raw_groups = match map.get("groups") {
            None => &empty_groups,
            Some(Value::Array(list)) => list,
            Some(other) => {
                errors.push(RuleError::new(
                    "groups",
                    format!("应为数组，实际为{}", type_name(other)),
                ));
                &empty_groups
            }
        };
        if raw_groups.len() > MAX_COMBO_GROUPS {
            errors.push(RuleError::new(
                "groups",
                format!(
                    "分组最多 {MAX_COMBO_GROUPS} 个，实际 {} 个",
                    raw_groups.len()
                ),
            ));
        }

        let mut groups = Vec::with_capacity(raw_groups.len());
        let mut seen_keys = BTreeSet::new();
        let mut seen_ids = BTreeSet::new();
        let mut total = 0usize;

        for (gi, raw_group) in raw_groups.iter().enumerate() {
            let gpath = format!("groups[{gi}]");
            let Value::Object(gmap) = raw_group else {
                errors.push(RuleError::new(
                    &gpath,
                    format!("应为对象，实际为{}", type_name(raw_group)),
                ));
                continue;
            };
            check_unknown_keys(
                gmap,
                &["equip_slot", "asset", "combos"],
                &gpath,
                &mut errors,
            );
            let equip_slot = parse_equip_slot(
                gmap.get("equip_slot"),
                &format!("{gpath}.equip_slot"),
                &mut errors,
            );
            let asset = match gmap.get("asset") {
                None | Some(Value::Null) => None,
                Some(Value::String(s))
                    if !s.trim().is_empty() && s.chars().count() <= MAX_ASSET_CHARS =>
                {
                    if s.chars().any(char::is_control) {
                        errors.push(RuleError::new(
                            format!("{gpath}.asset"),
                            "资源名不能包含控制字符",
                        ));
                    }
                    Some(s.clone())
                }
                Some(Value::String(_)) => {
                    errors.push(RuleError::new(
                        format!("{gpath}.asset"),
                        format!("资源名去空白后不能为空且字符数不能超过 {MAX_ASSET_CHARS}"),
                    ));
                    None
                }
                Some(other) => {
                    errors.push(RuleError::new(
                        format!("{gpath}.asset"),
                        format!("应为字符串或 null，实际为{}", type_name(other)),
                    ));
                    None
                }
            };

            let empty_combos = Vec::new();
            let raw_combos = match gmap.get("combos") {
                None => &empty_combos,
                Some(Value::Array(list)) => list,
                Some(other) => {
                    errors.push(RuleError::new(
                        format!("{gpath}.combos"),
                        format!("应为数组，实际为{}", type_name(other)),
                    ));
                    &empty_combos
                }
            };
            if raw_combos.len() > MAX_COMBOS_PER_GROUP {
                errors.push(RuleError::new(
                    format!("{gpath}.combos"),
                    format!(
                        "每组组合最多 {MAX_COMBOS_PER_GROUP} 个，实际 {} 个",
                        raw_combos.len()
                    ),
                ));
            }
            total = total.saturating_add(raw_combos.len());
            if total > MAX_COMBOS_TOTAL {
                errors.push(RuleError::new(
                    "groups",
                    format!("组合总数最多 {MAX_COMBOS_TOTAL} 个，已超过上限"),
                ));
            }

            let mut combos = Vec::with_capacity(raw_combos.len());
            for (ci, raw_combo) in raw_combos.iter().enumerate() {
                let cpath = format!("{gpath}.combos[{ci}]");
                if let Some(combo) = parse_combo(
                    raw_combo,
                    &cpath,
                    &mut seen_ids,
                    affix_capacity,
                    &mut errors,
                ) {
                    combos.push(combo);
                }
            }
            if let Some(slot) = &equip_slot {
                let key = GroupKey::new(slot.clone(), asset.clone());
                if !seen_keys.insert(key) {
                    errors.push(RuleError::new(
                        &gpath,
                        format!("装备分组 {slot}（asset={asset:?}）重复"),
                    ));
                }
            }
            if let Some(slot) = equip_slot {
                groups.push(AffixComboGroup {
                    equip_slot: slot,
                    asset,
                    combos,
                });
            }
        }

        if errors.is_empty() {
            Ok(Self {
                schema: AFFIX_COMBO_SCHEMA,
                groups,
            })
        } else {
            Err(errors)
        }
    }

    /// 校验并编译所有组合；名称解析失败的组合状态为 `Invalid`，不影响其它组合。
    pub fn compile(&self, catalog: &EnumCatalog) -> Vec<CompiledComboEntry> {
        let mut out = Vec::new();
        for (gi, group) in self.groups.iter().enumerate() {
            for (ci, combo) in group.combos.iter().enumerate() {
                let cpath = format!("groups[{gi}].combos[{ci}]");
                let gpath = format!("groups[{gi}].equip_slot");
                out.push(compile_combo(combo, group, catalog, &gpath, &cpath));
            }
        }
        out
    }
}

/// 编译后的组合。
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledCombo {
    /// 装备部位枚举值。
    pub equip_slot: i64,
    /// 主词条子规则（空池为 `None`）。
    pub main: Option<CompiledRule>,
    /// 副词条子规则（`sub_min_hits == 0` 为 `None`）。
    pub sub: Option<CompiledRule>,
    /// 随机词条池子规则（`pool_min_hits == 0` 为 `None`）。
    pub pool: Option<CompiledRule>,
}

/// 组合编译状态（名称解析失败不影响其它组合）。
#[derive(Debug, Clone, PartialEq)]
pub enum ComboStatus {
    /// 编译成功。
    Valid(Box<CompiledCombo>),
    /// 常量名无法解析等编译错误。
    Invalid(Vec<RuleError>),
}

/// 单个组合的编译条目。
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledComboEntry {
    /// 组合 ID。
    pub id: String,
    /// 名称。
    pub name: String,
    /// 是否启用。
    pub enabled: bool,
    /// 动作。
    pub action: Action,
    /// 编译状态。
    pub status: ComboStatus,
}

/// 单格组合判定结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComboEvaluation {
    /// 三值判定结果。
    pub verdict: Verdict,
    /// 为真条件命中的词条下标（去重升序）。
    pub matched_affixes: Vec<u32>,
}

fn compile_combo(
    combo: &AffixCombo,
    group: &AffixComboGroup,
    catalog: &EnumCatalog,
    group_slot_path: &str,
    combo_path: &str,
) -> CompiledComboEntry {
    let build = |stats: &[StatCondition],
                 min_hits: u32,
                 pool_name: &str|
     -> Result<Option<CompiledRule>, Vec<RuleError>> {
        if stats.is_empty() {
            return Ok(None);
        }
        // min_hits == 0 的池不参与判定，但条件中的常量名仍需编译校验；
        // 借用 min_hits = 1 通过 RuleSet 校验后，仅在 min_hits > 0 时返回可执行子规则。
        let effective_hits = if min_hits == 0 { 1 } else { min_hits };
        let rule = Rule {
            id: "pool".to_owned(),
            name: "pool".to_owned(),
            enabled: true,
            action: Action::Mark,
            filter: Filter {
                equip_slots: vec![group.equip_slot.clone()],
                rarities: combo.rarities.clone(),
                ..Filter::default()
            },
            stats: stats.to_vec(),
            min_hits: effective_hits,
        };
        let set = RuleSet {
            schema: RULES_SCHEMA,
            affix_capacity: BTreeMap::new(),
            rules: vec![rule],
        };
        let remap = |errors: Vec<RuleError>| {
            remap_errors(
                errors,
                &format!("{combo_path}.{pool_name}"),
                group_slot_path,
                &format!("{combo_path}.rarities"),
            )
        };
        match set.compile(catalog) {
            Ok(compiled) => match &compiled.rules[0].status {
                crate::compile::RuleStatus::Valid(r) => {
                    Ok(if min_hits == 0 { None } else { Some(r.clone()) })
                }
                crate::compile::RuleStatus::Invalid(errors) => Err(remap(errors.clone())),
            },
            Err(errors) => Err(remap(errors)),
        }
    };

    let main_r = build(&combo.main, u32_len(combo.main.len()), "main");
    let sub_r = build(&combo.sub, combo.sub_min_hits, "sub");
    let pool_r = build(&combo.pool, combo.pool_min_hits, "pool");
    let mut errors = Vec::new();
    for r in [&main_r, &sub_r, &pool_r] {
        if let Err(errs) = r {
            errors.extend(errs.clone());
        }
    }
    for (i, rarity) in combo.rarities.iter().enumerate() {
        if catalog.value_of(EnumKind::Rarity, rarity).is_none() {
            errors.push(RuleError::new(
                format!("{combo_path}.rarities[{i}]"),
                format!("品质 {rarity} 不在枚举目录中"),
            ));
        }
    }
    errors.sort_by(|a, b| a.path.cmp(&b.path));
    errors.dedup();

    let equip_slot = catalog.value_of(EnumKind::EquipSlot, &group.equip_slot);
    let status = if !errors.is_empty() {
        ComboStatus::Invalid(errors)
    } else if let Some(equip_slot) = equip_slot {
        if let (Ok(main), Ok(sub), Ok(pool)) = (main_r, sub_r, pool_r) {
            ComboStatus::Valid(Box::new(CompiledCombo {
                equip_slot,
                main,
                sub,
                pool,
            }))
        } else {
            ComboStatus::Invalid(vec![RuleError::new(combo_path, "组合编译失败")])
        }
    } else {
        ComboStatus::Invalid(vec![RuleError::new(
            group_slot_path,
            format!("装备部位 {} 不在枚举目录中", group.equip_slot),
        )])
    };

    CompiledComboEntry {
        id: combo.id.clone(),
        name: combo.name.clone(),
        enabled: combo.enabled,
        action: combo.action,
        status,
    }
}

fn u32_len(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn remap_errors(
    errors: Vec<RuleError>,
    pool_path: &str,
    slot_path: &str,
    rarity_path: &str,
) -> Vec<RuleError> {
    errors
        .into_iter()
        .map(|mut e| {
            let mapped = if let Some(rest) = e.path.strip_prefix("rules[0].stats") {
                format!("{pool_path}{rest}")
            } else if e.path == "rules[0].min_hits" {
                // 池内可达性或门槛问题归到池路径。
                format!("{pool_path}.min_hits")
            } else if let Some(rest) = e.path.strip_prefix("rules[0].filter.equip_slots") {
                format!("{slot_path}{rest}")
            } else if let Some(rest) = e.path.strip_prefix("rules[0].filter.rarities") {
                format!("{rarity_path}{rest}")
            } else {
                e.path.clone()
            };
            e.path = mapped;
            e
        })
        .collect()
}

fn combine_all(verdicts: Vec<Verdict>) -> Verdict {
    let mut reasons = Vec::new();
    let mut has_unknown = false;
    for v in &verdicts {
        match v {
            Verdict::NoMatch => return Verdict::NoMatch,
            Verdict::Unknown(r) => {
                has_unknown = true;
                reasons.extend(r.iter().cloned());
            }
            Verdict::Match => {}
        }
    }
    if has_unknown {
        Verdict::Unknown(reasons)
    } else {
        Verdict::Match
    }
}

fn merge_pool_result(
    container: ContainerKind,
    slot: &Slot,
    rule: Option<&CompiledRule>,
    verdicts: &mut Vec<Verdict>,
    matched: &mut Vec<u32>,
) {
    let Some(rule) = rule else {
        return;
    };
    let evaluation = evaluate(rule, container, slot);
    for check in &evaluation.checks {
        if check.result == Tri::True {
            matched.extend(check.affixes.iter().copied());
        }
    }
    verdicts.push(evaluation.verdict);
}

/// 对单个格子判定已编译组合（`group` 提供资源名过滤）。
pub fn evaluate_combo(
    compiled: &CompiledCombo,
    group: &AffixComboGroup,
    container: ContainerKind,
    slot: &Slot,
) -> ComboEvaluation {
    let mut matched = Vec::new();
    if let Some(item) = &slot.item
        && item.equip_slot != i32::try_from(compiled.equip_slot).unwrap_or(i32::MIN)
    {
        return ComboEvaluation {
            verdict: Verdict::NoMatch,
            matched_affixes: matched,
        };
    }
    if !slot.issues.is_empty() || slot.item.is_none() {
        return ComboEvaluation {
            verdict: Verdict::Unknown(vec!["格子数据不完整".to_owned()]),
            matched_affixes: matched,
        };
    }
    let mut verdicts = Vec::new();
    if let Some(want) = &group.asset {
        match slot.item.as_ref().and_then(|d| d.asset.as_deref()) {
            None => verdicts.push(Verdict::Unknown(vec!["物品资源名未解析".to_owned()])),
            Some(actual) if actual == want => {}
            Some(_) => verdicts.push(Verdict::NoMatch),
        }
    }
    merge_pool_result(
        container,
        slot,
        compiled.main.as_ref(),
        &mut verdicts,
        &mut matched,
    );
    merge_pool_result(
        container,
        slot,
        compiled.sub.as_ref(),
        &mut verdicts,
        &mut matched,
    );
    merge_pool_result(
        container,
        slot,
        compiled.pool.as_ref(),
        &mut verdicts,
        &mut matched,
    );
    matched.sort_unstable();
    matched.dedup();
    ComboEvaluation {
        verdict: combine_all(verdicts),
        matched_affixes: matched,
    }
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "布尔",
        Value::Number(_) => "数字",
        Value::String(_) => "字符串",
        Value::Array(_) => "数组",
        Value::Object(_) => "对象",
    }
}

fn valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    let Some(first) = bytes.first() else {
        return false;
    };
    bytes.len() <= MAX_ID_LEN
        && (first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn check_unknown_keys(
    map: &serde_json::Map<String, Value>,
    allowed: &[&str],
    path: &str,
    errors: &mut Vec<RuleError>,
) {
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            let full = if path == "$" {
                key.clone()
            } else {
                format!("{path}.{key}")
            };
            errors.push(RuleError::new(full, "未知字段"));
        }
    }
}

fn parse_equip_slot(
    value: Option<&Value>,
    path: &str,
    errors: &mut Vec<RuleError>,
) -> Option<String> {
    match value {
        Some(Value::String(s)) if !s.trim().is_empty() && s.chars().count() <= MAX_ASSET_CHARS => {
            if s.chars().any(char::is_control) {
                errors.push(RuleError::new(path, "装备部位名不能包含控制字符"));
            }
            Some(s.clone())
        }
        Some(Value::String(_)) => {
            errors.push(RuleError::new(path, "装备部位名不能为空且长度不能超过 128"));
            None
        }
        Some(other) => {
            errors.push(RuleError::new(
                path,
                format!("应为非空字符串，实际为{}", type_name(other)),
            ));
            None
        }
        None => {
            errors.push(RuleError::new(path, "缺少字段"));
            None
        }
    }
}

fn parse_u32_field(
    value: Option<&Value>,
    default: usize,
    max: usize,
    path: &str,
    errors: &mut Vec<RuleError>,
) -> u32 {
    let n = match value {
        None => return u32::try_from(default).unwrap_or(u32::MAX),
        Some(v) => match v.as_u64() {
            Some(n) => n,
            None => {
                errors.push(RuleError::new(
                    path,
                    format!("应为非负整数，实际为{}", type_name(v)),
                ));
                return 0;
            }
        },
    };
    if n > u64::try_from(max).unwrap_or(u64::MAX) {
        errors.push(RuleError::new(
            path,
            format!("取值范围为 0..={max}，实际为 {n}"),
        ));
        return 0;
    }
    u32::try_from(n).unwrap_or(0)
}

fn parse_pool(
    value: Option<&Value>,
    path: &str,
    equip_slot: &str,
    errors: &mut Vec<RuleError>,
) -> Vec<StatCondition> {
    let Some(value) = value else {
        return Vec::new();
    };
    if !value.is_array() {
        errors.push(RuleError::new(
            path,
            format!("应为数组，实际为{}", type_name(value)),
        ));
        return Vec::new();
    }
    if value
        .as_array()
        .is_some_and(|arr| arr.len() > MAX_POOL_STATS)
    {
        errors.push(RuleError::new(
            path,
            format!("最多 {MAX_POOL_STATS} 条条件"),
        ));
    }
    // 借 RuleSet 的解析器校验条件格式、数值区间与重复条件。
    // 注意 RuleSet 要求非空条件时 min_hits >= 1，因此合成规则的 min_hits 取 1（空池取 0）。
    let synthetic_min_hits = if value.as_array().is_some_and(|arr| arr.is_empty()) {
        0
    } else {
        1
    };
    let synthetic = json!({
        "schema": RULES_SCHEMA,
        "affix_capacity": {},
        "rules": [{
            "id": "pool-check",
            "name": "pool",
            "enabled": true,
            "action": "mark",
            "filter": serde_json::to_value(Filter { equip_slots: vec![equip_slot.to_owned()], ..Filter::default() }).unwrap_or(Value::Null),
            "stats": value.clone(),
            "min_hits": synthetic_min_hits
        }]
    });
    match RuleSet::from_value(&synthetic) {
        Ok(set) => set
            .rules
            .into_iter()
            .next()
            .map(|r| r.stats)
            .unwrap_or_default(),
        Err(errs) => {
            for e in errs {
                errors.extend(remap_errors(vec![e], path, path, path));
            }
            Vec::new()
        }
    }
}

fn parse_combo(
    value: &Value,
    path: &str,
    seen_ids: &mut BTreeSet<String>,
    affix_capacity: &BTreeMap<String, u32>,
    errors: &mut Vec<RuleError>,
) -> Option<AffixCombo> {
    let Value::Object(map) = value else {
        errors.push(RuleError::new(
            path,
            format!("应为对象，实际为{}", type_name(value)),
        ));
        return None;
    };
    check_unknown_keys(
        map,
        &[
            "id",
            "name",
            "enabled",
            "action",
            "rarities",
            "main",
            "sub",
            "sub_min_hits",
            "pool",
            "pool_min_hits",
        ],
        path,
        errors,
    );
    let before = errors.len();

    let id = match map.get("id") {
        Some(Value::String(s)) if valid_id(s) => s.clone(),
        Some(Value::String(_)) => {
            errors.push(RuleError::new(
                format!("{path}.id"),
                "id 只能包含小写字母、数字与连字符，以小写字母或数字开头，长度 1–64",
            ));
            String::new()
        }
        _ => {
            errors.push(RuleError::new(format!("{path}.id"), "id 应为非空字符串"));
            String::new()
        }
    };
    if !id.is_empty() && !seen_ids.insert(id.clone()) {
        errors.push(RuleError::new(
            format!("{path}.id"),
            format!("id {id} 在文档中重复"),
        ));
    }

    let name = match map.get("name") {
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() || trimmed.chars().count() > MAX_NAME_CHARS {
                errors.push(RuleError::new(
                    format!("{path}.name"),
                    format!("名称去除首尾空白后长度应为 1–{MAX_NAME_CHARS} 个字符"),
                ));
            }
            if s.chars().any(char::is_control) {
                errors.push(RuleError::new(
                    format!("{path}.name"),
                    "名称不能包含控制字符",
                ));
            }
            trimmed.to_owned()
        }
        _ => {
            errors.push(RuleError::new(format!("{path}.name"), "name 应为字符串"));
            String::new()
        }
    };

    let enabled = match map.get("enabled") {
        None => true,
        Some(Value::Bool(b)) => *b,
        Some(other) => {
            errors.push(RuleError::new(
                format!("{path}.enabled"),
                format!("应为布尔值，实际为{}", type_name(other)),
            ));
            true
        }
    };

    let action = match map.get("action") {
        None => Action::Lock,
        Some(Value::String(s)) if s == "lock" => Action::Lock,
        Some(Value::String(s)) if s == "mark" => Action::Mark,
        _ => {
            errors.push(RuleError::new(
                format!("{path}.action"),
                "action 应为 lock 或 mark",
            ));
            Action::Lock
        }
    };

    // rarities 单独做结构校验（重复元素与非空字符串）。

    // 先解析池长度以便确定默认门槛。
    let raw_len = |key: &str| -> usize {
        map.get(key)
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0)
    };
    let main_len = raw_len("main");
    let sub_len = raw_len("sub");
    let pool_len = raw_len("pool");
    if main_len.saturating_add(sub_len).saturating_add(pool_len) > MAX_TOTAL_POOL_STATS {
        errors.push(RuleError::new(
            path,
            format!(
                "三个条件池合计最多 {MAX_TOTAL_POOL_STATS} 条，实际 {} 条",
                main_len + sub_len + pool_len
            ),
        ));
    }

    // 校验 rarities（借用一次 RuleSet 解析以复用重复元素/类型错误格式），错误路径映射到 rarities。
    let empty_arr = json!([]);
    let rarities_val = map.get("rarities").unwrap_or(&empty_arr);
    if !rarities_val.is_array() {
        errors.push(RuleError::new(
            format!("{path}.rarities"),
            format!("应为数组，实际为{}", type_name(rarities_val)),
        ));
    }
    let rarities = match &rarities_val {
        Value::Array(arr) => {
            let mut out = Vec::new();
            for (i, item) in arr.iter().enumerate() {
                match item {
                    Value::String(s) if !s.trim().is_empty() => {
                        if out.contains(s) {
                            errors.push(RuleError::new(
                                format!("{path}.rarities[{i}]"),
                                format!("与前面的品质 {s} 重复"),
                            ));
                        } else {
                            out.push(s.clone());
                        }
                    }
                    other => errors.push(RuleError::new(
                        format!("{path}.rarities[{i}]"),
                        format!("应为非空字符串，实际为{}", type_name(other)),
                    )),
                }
            }
            out
        }
        _ => Vec::new(),
    };

    // 池条件解析（equip_slot 由外层分组过滤，合成 filter 用占位合法字符串即可）。
    let slot_name = "AnySlot";
    let main = parse_pool(map.get("main"), &format!("{path}.main"), slot_name, errors);
    let sub = parse_pool(map.get("sub"), &format!("{path}.sub"), slot_name, errors);
    let pool = parse_pool(map.get("pool"), &format!("{path}.pool"), slot_name, errors);

    let sub_min_hits = parse_u32_field(
        map.get("sub_min_hits"),
        sub_len,
        sub_len,
        &format!("{path}.sub_min_hits"),
        errors,
    );
    let pool_min_hits = parse_u32_field(
        map.get("pool_min_hits"),
        0,
        pool_len,
        &format!("{path}.pool_min_hits"),
        errors,
    );

    // 可达性检查：仅当调用方提供了容量表且本组合限定了具体品质时，按“全部必需项至少同时命中数”做保守上界检查。
    if !affix_capacity.is_empty() && !rarities.is_empty() {
        let required_hits = main_len
            .saturating_add(
                usize::try_from(sub_min_hits)
                    .unwrap_or(usize::MAX)
                    .min(sub_len),
            )
            .saturating_add(
                usize::try_from(pool_min_hits)
                    .unwrap_or(usize::MAX)
                    .min(pool_len),
            );
        // 若 main 全中与 sub/pool 门槛相加超过该品质下池条件最大可同时命中数，则不可达。
        let all_stats: Vec<StatCondition> = main
            .iter()
            .chain(sub.iter())
            .chain(pool.iter())
            .cloned()
            .collect();
        let cap = rarities
            .iter()
            .filter_map(|r| affix_capacity.get(r).copied())
            .min()
            .unwrap_or(32);
        let max_hits = crate::reach::max_hits(&all_stats, cap);
        if required_hits > u32::min(max_hits, cap) as usize {
            errors.push(RuleError::new(
                format!("{path}.min_hits"),
                format!(
                    "品质最多 {cap} 条词条，当前三池合计至少要求命中 {required_hits} 条无法达成"
                ),
            ));
        }
    }

    if errors.len() > before {
        return None;
    }
    Some(AffixCombo {
        id,
        name,
        enabled,
        action,
        rarities,
        main,
        sub,
        sub_min_hits,
        pool,
        pool_min_hits,
    })
}
