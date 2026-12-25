//! 规则文档（`docs/core-spec.md` 第 3、3.1 节）：解析与校验。
//!
//! 解析直接在 `serde_json::Value` 上逐字段进行，以便一次返回全部错误并给出 JSON 路径；
//! 未知字段一律拒绝。可达性（第 3.2 节）在结构校验之后对每条结构完整的规则执行。

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{Map, Value};

use crate::error::RuleError;
use crate::model::ContainerKind;
use crate::reach;

/// 规则文档当前 schema。
pub const RULES_SCHEMA: u32 = 1;
/// 规则条数上限。
pub const MAX_RULES: usize = 200;
/// 每条规则的条件数上限。
pub const MAX_STATS: usize = 16;
/// 规则名（去除首尾空白后）的字符数上限。
pub const MAX_NAME_CHARS: usize = 64;
/// 规则 ID 的长度上限。
pub const MAX_ID_LEN: usize = 64;
/// 品质词条容量的取值范围。
pub const CAPACITY_RANGE: std::ops::RangeInclusive<u32> = 1..=32;

/// 规则文档。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RuleSet {
    /// schema，固定为 [`RULES_SCHEMA`]。
    pub schema: u32,
    /// 品质名到词条容量。
    pub affix_capacity: BTreeMap<String, u32>,
    /// 规则，按文档顺序。
    pub rules: Vec<Rule>,
}

impl Default for RuleSet {
    fn default() -> Self {
        Self {
            schema: RULES_SCHEMA,
            affix_capacity: BTreeMap::new(),
            rules: Vec::new(),
        }
    }
}

/// 一条规则。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Rule {
    /// 规则 ID。
    pub id: String,
    /// 规则名。
    pub name: String,
    /// 是否启用。
    pub enabled: bool,
    /// 命中后的动作。
    pub action: Action,
    /// 过滤。
    pub filter: Filter,
    /// 词条条件。
    pub stats: Vec<StatCondition>,
    /// 至少命中的条件数。
    pub min_hits: u32,
}

/// 规则动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// 锁定。
    Lock,
    /// 移到仓库。
    MoveToStorage,
    /// 移到背包。
    MoveToInventory,
    /// 只在预览中标记，不产生写操作。
    Mark,
}

impl Action {
    /// 文档中的名称。
    pub fn as_str(self) -> &'static str {
        match self {
            Action::Lock => "lock",
            Action::MoveToStorage => "move_to_storage",
            Action::MoveToInventory => "move_to_inventory",
            Action::Mark => "mark",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "lock" => Some(Action::Lock),
            "move_to_storage" => Some(Action::MoveToStorage),
            "move_to_inventory" => Some(Action::MoveToInventory),
            "mark" => Some(Action::Mark),
            _ => None,
        }
    }
}

/// 装备归属（M11a）：装备部位为 `Minion` 的是仆从装备，其余为角色装备。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EquipOwner {
    /// 角色装备。
    Character,
    /// 仆从装备（部位 `EquipSlotType.Minion`）。
    Minion,
}

impl EquipOwner {
    /// 文档中的名称。
    pub fn as_str(self) -> &'static str {
        match self {
            EquipOwner::Character => "character",
            EquipOwner::Minion => "minion",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "character" => Some(EquipOwner::Character),
            "minion" => Some(EquipOwner::Minion),
            _ => None,
        }
    }
}

/// 过滤条件。列表为空表示不限。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Filter {
    /// 容器。
    pub containers: Vec<ContainerKind>,
    /// 物品类型名。
    pub item_types: Vec<String>,
    /// 装备部位名。
    pub equip_slots: Vec<String>,
    /// 品质名。
    pub rarities: Vec<String>,
    /// 职业名。
    pub classes: Vec<String>,
    /// 等级区间。
    pub level: LevelRange,
    /// 装备实例的锁定标志；`None` 不限。
    pub locked: Option<bool>,
    /// 远古标志；`None` 不限。
    pub ancient: Option<bool>,
    /// 装备归属（M11a）：`character` 只匹配角色装备，`minion` 只匹配仆从装备，`None` 不限。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub equip_owner: Option<EquipOwner>,
}

/// 等级区间（闭区间，`None` 表示该侧不限）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct LevelRange {
    /// 下限。
    pub min: Option<i64>,
    /// 上限。
    pub max: Option<i64>,
}

/// 比较运算。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    /// `v >= value`。
    Gte,
    /// `v <= value`。
    Lte,
    /// `value <= v <= value2`。
    Between,
}

impl Op {
    /// 文档中的名称。
    pub fn as_str(self) -> &'static str {
        match self {
            Op::Gte => "gte",
            Op::Lte => "lte",
            Op::Between => "between",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "gte" => Some(Op::Gte),
            "lte" => Some(Op::Lte),
            "between" => Some(Op::Between),
            _ => None,
        }
    }
}

/// 一条词条条件。数值按 `f32` 保存与比较。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StatCondition {
    /// 属性名。
    pub stat: String,
    /// 数值类型名；`None` 不限。
    pub kind: Option<String>,
    /// 运算。
    pub op: Op,
    /// 比较值（`between` 时为下限）。
    pub value: f32,
    /// `between` 的上限。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value2: Option<f32>,
}

impl StatCondition {
    /// 满足条件的取值闭区间 `(下限, 上限)`。
    pub fn interval(&self) -> (f32, f32) {
        match self.op {
            Op::Gte => (self.value, f32::INFINITY),
            Op::Lte => (f32::NEG_INFINITY, self.value),
            Op::Between => (self.value, self.value2.unwrap_or(self.value)),
        }
    }

    /// 数值是否满足运算。
    pub fn accepts(&self, v: f32) -> bool {
        let (lo, hi) = self.interval();
        lo <= v && v <= hi
    }
}

impl RuleSet {
    /// 从 JSON 文本解析并校验（结构、字段约束与可达性）。
    pub fn from_json_str(text: &str) -> Result<Self, Vec<RuleError>> {
        let value: Value = serde_json::from_str(text)
            .map_err(|e| vec![RuleError::new(ROOT, format!("不是有效的 JSON：{e}"))])?;
        Self::from_value(&value)
    }

    /// 从 JSON 值解析并校验（结构、字段约束与可达性），一次返回全部错误。
    pub fn from_value(value: &Value) -> Result<Self, Vec<RuleError>> {
        let mut parser = Parser::default();
        let parsed = parser.document(value);
        match parsed {
            Some(set) if parser.errors.is_empty() => Ok(set),
            _ => Err(parser.errors),
        }
    }

    /// 校验以代码构造的文档，规则与 [`RuleSet::from_value`] 相同。
    pub fn validate(&self) -> Result<(), Vec<RuleError>> {
        let text = serde_json::to_string(self)
            .map_err(|e| vec![RuleError::new(ROOT, format!("无法序列化：{e}"))])?;
        Self::from_json_str(&text).map(|_| ())
    }
}

const ROOT: &str = "$";

fn join(path: &str, key: &str) -> String {
    if path.is_empty() || path == ROOT {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

fn at(path: &str, index: usize) -> String {
    format!("{path}[{index}]")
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

#[derive(Default)]
struct Parser {
    errors: Vec<RuleError>,
}

impl Parser {
    fn err(&mut self, path: &str, message: impl Into<String>) {
        self.errors.push(RuleError::new(path, message));
    }

    fn expected(&mut self, path: &str, what: &str, found: &Value) {
        self.err(path, format!("应为{what}，实际为{}", type_name(found)));
    }

    /// 检查对象类型、未知字段与必需字段。
    fn object<'a>(
        &mut self,
        value: &'a Value,
        path: &str,
        required: &[&str],
        optional: &[&str],
    ) -> Option<&'a Map<String, Value>> {
        let Value::Object(map) = value else {
            self.expected(path, "对象", value);
            return None;
        };
        for key in map.keys() {
            if !required.contains(&key.as_str()) && !optional.contains(&key.as_str()) {
                self.err(&join(path, key), "未知字段");
            }
        }
        for key in required {
            if !map.contains_key(*key) {
                self.err(&join(path, key), "缺少字段");
            }
        }
        Some(map)
    }

    fn string<'a>(&mut self, value: Option<&'a Value>, path: &str) -> Option<&'a str> {
        match value? {
            Value::String(s) => Some(s),
            other => {
                self.expected(path, "字符串", other);
                None
            }
        }
    }

    fn boolean(&mut self, value: Option<&Value>, path: &str) -> Option<bool> {
        match value? {
            Value::Bool(b) => Some(*b),
            other => {
                self.expected(path, "布尔值", other);
                None
            }
        }
    }

    /// 布尔或 `null`。外层 `None` 表示字段缺失或类型错误。
    fn optional_bool(&mut self, value: Option<&Value>, path: &str) -> Option<Option<bool>> {
        match value? {
            Value::Null => Some(None),
            Value::Bool(b) => Some(Some(*b)),
            other => {
                self.expected(path, "布尔值或 null", other);
                None
            }
        }
    }

    fn integer(&mut self, value: &Value, path: &str) -> Option<i64> {
        match value {
            Value::Number(n) => match n.as_i64() {
                Some(v) => Some(v),
                None if n.is_u64() => {
                    self.err(path, "整数超出范围");
                    None
                }
                None => {
                    self.err(path, "应为整数");
                    None
                }
            },
            other => {
                self.expected(path, "整数", other);
                None
            }
        }
    }

    fn optional_integer(&mut self, value: Option<&Value>, path: &str) -> Option<Option<i64>> {
        match value? {
            Value::Null => Some(None),
            other => self.integer(other, path).map(Some),
        }
    }

    /// 有限数，按 `f32` 舍入。
    fn finite_f32(&mut self, value: &Value, path: &str) -> Option<f32> {
        let Value::Number(n) = value else {
            self.expected(path, "有限数", value);
            return None;
        };
        let rounded = n.as_f64().map(|v| v as f32);
        match rounded {
            Some(v) if v.is_finite() => Some(v),
            _ => {
                self.err(path, "应为有限数（按 f32 舍入后溢出）");
                None
            }
        }
    }

    fn document(&mut self, value: &Value) -> Option<RuleSet> {
        let map = self.object(value, ROOT, &["schema", "affix_capacity", "rules"], &[])?;
        let schema = map.get("schema").and_then(|v| self.integer(v, "schema"));
        let schema = match schema {
            Some(1) => Some(RULES_SCHEMA),
            Some(other) => {
                self.err(
                    "schema",
                    format!("不支持 schema {other}，只支持 {RULES_SCHEMA}"),
                );
                None
            }
            None => None,
        };
        let capacity = map
            .get("affix_capacity")
            .and_then(|v| self.capacity(v, "affix_capacity"));
        let rules = map.get("rules").and_then(|v| self.rules(v, "rules"));

        if let (Some(capacity), Some(rules)) = (&capacity, &rules) {
            for (index, rule) in rules.iter().enumerate() {
                if let Some(rule) = rule {
                    self.reachability(rule, capacity, &at("rules", index));
                }
            }
        }
        let rules = rules?.into_iter().collect::<Option<Vec<_>>>()?;
        Some(RuleSet {
            schema: schema?,
            affix_capacity: capacity?,
            rules,
        })
    }

    fn capacity(&mut self, value: &Value, path: &str) -> Option<BTreeMap<String, u32>> {
        let map = self.object_any(value, path)?;
        let mut out = BTreeMap::new();
        let mut ok = true;
        for (name, v) in map {
            let p = join(path, name);
            match self.integer(v, &p) {
                Some(n) if u32::try_from(n).is_ok_and(|n| CAPACITY_RANGE.contains(&n)) => {
                    out.insert(name.clone(), n as u32);
                }
                Some(_) => {
                    self.err(&p, "词条容量应为 1–32 的整数");
                    ok = false;
                }
                None => ok = false,
            }
        }
        ok.then_some(out)
    }

    fn object_any<'a>(&mut self, value: &'a Value, path: &str) -> Option<&'a Map<String, Value>> {
        match value {
            Value::Object(map) => Some(map),
            other => {
                self.expected(path, "对象", other);
                None
            }
        }
    }

    /// 每条规则单独解析；结构有误的规则为 `None`，其余规则照常校验以便报告全部错误。
    fn rules(&mut self, value: &Value, path: &str) -> Option<Vec<Option<Rule>>> {
        let Value::Array(items) = value else {
            self.expected(path, "数组", value);
            return None;
        };
        if items.len() > MAX_RULES {
            self.err(
                path,
                format!("最多 {MAX_RULES} 条规则，实际 {} 条", items.len()),
            );
        }
        let mut ids: Vec<(usize, &str)> = Vec::new();
        let mut out = Vec::with_capacity(items.len());
        for (index, item) in items.iter().enumerate() {
            let p = at(path, index);
            let id = item.get("id").and_then(Value::as_str);
            if let Some(id) = id {
                if let Some((first, _)) = ids.iter().find(|(_, other)| *other == id) {
                    self.err(&join(&p, "id"), format!("与 rules[{first}] 的 id 重复"));
                } else {
                    ids.push((index, id));
                }
            }
            out.push(self.rule(item, &p));
        }
        Some(out)
    }

    fn rule(&mut self, value: &Value, path: &str) -> Option<Rule> {
        let before = self.errors.len();
        let map = self.object(
            value,
            path,
            &[
                "id", "name", "enabled", "action", "filter", "stats", "min_hits",
            ],
            &[],
        )?;
        let id_path = join(path, "id");
        let id = self.string(map.get("id"), &id_path);
        if let Some(id) = id
            && !valid_id(id)
        {
            self.err(
                &id_path,
                "id 只能包含小写字母、数字与连字符，以小写字母或数字开头，长度 1–64",
            );
        }
        let name_path = join(path, "name");
        let name = self.string(map.get("name"), &name_path);
        if let Some(name) = name {
            let chars = name.trim().chars().count();
            if chars == 0 {
                self.err(&name_path, "名称去除首尾空白后不能为空");
            } else if chars > MAX_NAME_CHARS {
                self.err(
                    &name_path,
                    format!("名称去除首尾空白后不能超过 {MAX_NAME_CHARS} 个字符"),
                );
            }
            if name.chars().any(char::is_control) {
                self.err(&name_path, "名称不能包含控制字符");
            }
        }
        let enabled = self.boolean(map.get("enabled"), &join(path, "enabled"));
        let action_path = join(path, "action");
        let action =
            self.string(map.get("action"), &action_path)
                .and_then(|a| match Action::from_name(a) {
                    Some(action) => Some(action),
                    None => {
                        self.err(
                        &action_path,
                        format!(
                            "未知动作 {a}，应为 lock、move_to_storage、move_to_inventory 或 mark"
                        ),
                    );
                        None
                    }
                });
        let filter = map
            .get("filter")
            .and_then(|v| self.filter(v, &join(path, "filter")));
        let stats_path = join(path, "stats");
        let stats = map.get("stats").and_then(|v| self.stats(v, &stats_path));
        let stat_count = map.get("stats").and_then(Value::as_array).map(Vec::len);
        let hits_path = join(path, "min_hits");
        let min_hits = map
            .get("min_hits")
            .and_then(|v| self.integer(v, &hits_path))
            .and_then(|n| match u32::try_from(n) {
                Ok(n) => Some(n),
                Err(_) => {
                    self.err(&hits_path, "命中数量不能为负数");
                    None
                }
            });
        if let (Some(hits), Some(count)) = (min_hits, stat_count) {
            if hits as usize > count {
                self.err(
                    &hits_path,
                    format!("命中数量 {hits} 不能大于条件数 {count}"),
                );
            } else if count > 0 && hits == 0 {
                self.err(&hits_path, "有条件时命中数量至少为 1");
            }
        }
        if self.errors.len() != before {
            return None;
        }
        Some(Rule {
            id: id?.to_owned(),
            name: name?.to_owned(),
            enabled: enabled?,
            action: action?,
            filter: filter?,
            stats: stats?,
            min_hits: min_hits?,
        })
    }

    fn name_list(&mut self, value: Option<&Value>, path: &str) -> Option<Vec<String>> {
        let value = value?;
        let Value::Array(items) = value else {
            self.expected(path, "数组", value);
            return None;
        };
        let mut out: Vec<String> = Vec::with_capacity(items.len());
        let mut ok = true;
        for (index, item) in items.iter().enumerate() {
            let p = at(path, index);
            match self.string(Some(item), &p) {
                Some(s) => {
                    if let Some(first) = out.iter().position(|o| o == s) {
                        self.err(&p, format!("与第 {first} 个元素重复"));
                        ok = false;
                    }
                    out.push(s.to_owned());
                }
                None => ok = false,
            }
        }
        ok.then_some(out)
    }

    fn filter(&mut self, value: &Value, path: &str) -> Option<Filter> {
        let map = self.object(
            value,
            path,
            &[
                "containers",
                "item_types",
                "equip_slots",
                "rarities",
                "classes",
                "level",
                "locked",
                "ancient",
            ],
            &["equip_owner"],
        )?;
        let containers_path = join(path, "containers");
        let containers = self
            .name_list(map.get("containers"), &containers_path)
            .and_then(|names| {
                let mut out = Vec::with_capacity(names.len());
                let mut ok = true;
                for (index, name) in names.iter().enumerate() {
                    match ContainerKind::from_name(name) {
                        Some(kind) => out.push(kind),
                        None => {
                            self.err(
                                &at(&containers_path, index),
                                format!("未知容器 {name}，应为 inventory 或 storage"),
                            );
                            ok = false;
                        }
                    }
                }
                ok.then_some(out)
            });
        let item_types = self.name_list(map.get("item_types"), &join(path, "item_types"));
        let equip_slots = self.name_list(map.get("equip_slots"), &join(path, "equip_slots"));
        let rarities = self.name_list(map.get("rarities"), &join(path, "rarities"));
        let classes = self.name_list(map.get("classes"), &join(path, "classes"));
        let level = map
            .get("level")
            .and_then(|v| self.level(v, &join(path, "level")));
        let locked = self.optional_bool(map.get("locked"), &join(path, "locked"));
        let ancient = self.optional_bool(map.get("ancient"), &join(path, "ancient"));
        let owner_path = join(path, "equip_owner");
        let equip_owner = match map.get("equip_owner") {
            None | Some(Value::Null) => Some(None),
            Some(Value::String(name)) => match EquipOwner::from_name(name) {
                Some(owner) => Some(Some(owner)),
                None => {
                    self.err(
                        &owner_path,
                        format!("未知装备归属 {name}，应为 character 或 minion"),
                    );
                    None
                }
            },
            Some(other) => {
                self.expected(&owner_path, "字符串或 null", other);
                None
            }
        };
        Some(Filter {
            containers: containers?,
            item_types: item_types?,
            equip_slots: equip_slots?,
            rarities: rarities?,
            classes: classes?,
            level: level?,
            locked: locked?,
            ancient: ancient?,
            equip_owner: equip_owner?,
        })
    }

    fn level(&mut self, value: &Value, path: &str) -> Option<LevelRange> {
        let map = self.object(value, path, &["min", "max"], &[])?;
        let min = self.optional_integer(map.get("min"), &join(path, "min"));
        let max = self.optional_integer(map.get("max"), &join(path, "max"));
        let (min, max) = (min?, max?);
        if let (Some(lo), Some(hi)) = (min, max)
            && lo > hi
        {
            self.err(path, format!("min {lo} 不能大于 max {hi}"));
            return None;
        }
        Some(LevelRange { min, max })
    }

    fn stats(&mut self, value: &Value, path: &str) -> Option<Vec<StatCondition>> {
        let Value::Array(items) = value else {
            self.expected(path, "数组", value);
            return None;
        };
        let mut ok = true;
        if items.len() > MAX_STATS {
            self.err(
                path,
                format!("最多 {MAX_STATS} 条条件，实际 {} 条", items.len()),
            );
            ok = false;
        }
        let mut out: Vec<StatCondition> = Vec::with_capacity(items.len());
        for (index, item) in items.iter().enumerate() {
            let p = at(path, index);
            match self.condition(item, &p) {
                Some(condition) => {
                    if let Some(first) = out.iter().position(|c| *c == condition) {
                        self.err(&p, format!("与第 {first} 条条件完全相同"));
                        ok = false;
                    }
                    out.push(condition);
                }
                None => ok = false,
            }
        }
        ok.then_some(out)
    }

    fn condition(&mut self, value: &Value, path: &str) -> Option<StatCondition> {
        let map = self.object(value, path, &["stat", "kind", "op", "value"], &["value2"])?;
        let stat = self.string(map.get("stat"), &join(path, "stat"));
        let kind_path = join(path, "kind");
        let kind = match map.get("kind") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(Value::String(s)) => Some(Some(s.clone())),
            Some(other) => {
                self.expected(&kind_path, "字符串或 null", other);
                None
            }
        };
        let op_path = join(path, "op");
        let op = self
            .string(map.get("op"), &op_path)
            .and_then(|o| match Op::from_name(o) {
                Some(op) => Some(op),
                None => {
                    self.err(&op_path, format!("未知运算 {o}，应为 gte、lte 或 between"));
                    None
                }
            });
        let value = map
            .get("value")
            .and_then(|v| self.finite_f32(v, &join(path, "value")));
        let value2_path = join(path, "value2");
        let value2 = match map.get("value2") {
            None | Some(Value::Null) => Some(None),
            Some(v) => self.finite_f32(v, &value2_path).map(Some),
        };
        let (op, value, value2) = (op?, value?, value2?);
        match (op, value2) {
            (Op::Between, None) => {
                self.err(&value2_path, "between 必须提供上限");
                return None;
            }
            (Op::Between, Some(hi)) if value > hi => {
                self.err(&value2_path, "between 的上限不能小于下限");
                return None;
            }
            (Op::Gte | Op::Lte, Some(_)) => {
                self.err(&value2_path, format!("{} 不能提供上限", op.as_str()));
                return None;
            }
            _ => {}
        }
        Some(StatCondition {
            stat: stat?.to_owned(),
            kind: kind?,
            op,
            value,
            value2,
        })
    }

    fn reachability(&mut self, rule: &Rule, capacity: &BTreeMap<String, u32>, path: &str) {
        let Some((rarity, cap)) = reach::rule_capacity(&rule.filter.rarities, capacity) else {
            return;
        };
        let max = reach::max_hits(&rule.stats, cap);
        if rule.min_hits > max {
            self.err(
                &join(path, "min_hits"),
                format!(
                    "品质 {rarity} 最多 {cap} 条词条，这些条件最多同时命中 {max} 条，命中数量至少为 {} 无法达成。",
                    rule.min_hits
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_pattern() {
        for ok in ["a", "0", "r-7f3a9c", "a-", &"a".repeat(64)] {
            assert!(valid_id(ok), "{ok}");
        }
        for bad in ["", "-a", "A", "a_b", "a b", "é", &"a".repeat(65)] {
            assert!(!valid_id(bad), "{bad}");
        }
    }

    #[test]
    fn interval_and_accepts() {
        let c = StatCondition {
            stat: "StatA".to_owned(),
            kind: None,
            op: Op::Between,
            value: 1.0,
            value2: Some(2.0),
        };
        assert!(c.accepts(1.0) && c.accepts(2.0) && !c.accepts(2.000_001));
        assert_eq!(c.interval(), (1.0, 2.0));
    }
}
