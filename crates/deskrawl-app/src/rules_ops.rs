//! 规则文档的修改：新增或替换、删除、排序、导入、词条容量、草稿预览。纯函数，不读写磁盘。
//!
//! 每次修改都把结果当作整份文档重新校验（结构、字段约束与可达性），错误路径中
//! 被提交规则对应的 `rules[i]` 改写为 `rule`，被导入文档的路径加上 `document.` 前缀。

use std::collections::BTreeSet;

use deskrawl_core::{CompiledRuleSet, MAX_ID_LEN, RuleError, RuleSet, RuleStatus};
use serde_json::{Map, Value, json};

use crate::error::AppError;

/// 导入方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportMode {
    /// 追加到现有规则之后；id 冲突的规则改名。
    Append,
    /// 整份替换。
    Replace,
}

/// 导入结果。
#[derive(Debug, Clone, PartialEq)]
pub struct Imported {
    /// 新文档。
    pub rules: RuleSet,
    /// 导入的规则数。
    pub imported: usize,
    /// 改名的规则 `(原 id, 新 id)`。
    pub renamed: Vec<(String, String)>,
}

fn to_value(rules: &RuleSet) -> Result<Map<String, Value>, AppError> {
    match serde_json::to_value(rules) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err(AppError::Internal("规则文档序列化结果不是对象".to_owned())),
        Err(e) => Err(AppError::Internal(format!("规则文档序列化失败：{e}"))),
    }
}

fn rules_array(map: &mut Map<String, Value>) -> Result<&mut Vec<Value>, AppError> {
    match map.get_mut("rules") {
        Some(Value::Array(rules)) => Ok(rules),
        _ => Err(AppError::Internal("规则文档缺少 rules 数组".to_owned())),
    }
}

/// 把 `rules[index]` 开头的路径改写为 `prefix` 开头。
pub fn remap_rule_errors(errors: Vec<RuleError>, index: usize, prefix: &str) -> Vec<RuleError> {
    let head = format!("rules[{index}]");
    errors
        .into_iter()
        .map(|mut error| {
            if let Some(rest) = error.path.strip_prefix(&head)
                && (rest.is_empty() || rest.starts_with('.') || rest.starts_with('['))
            {
                error.path = format!("{prefix}{rest}");
            }
            error
        })
        .collect()
}

fn prefix_errors(errors: Vec<RuleError>, prefix: &str) -> Vec<RuleError> {
    errors
        .into_iter()
        .map(|mut error| {
            error.path = if error.path == "$" {
                prefix.to_owned()
            } else {
                format!("{prefix}.{}", error.path)
            };
            error
        })
        .collect()
}

/// 按装备复制规则（M11a，`docs/m11a-spec.md` 第 4 节）：复制 `source_id` 规则，生成新 id，
/// 把 `filter.equip_slots` 设为 `[equip_slot]`、`filter.equip_owner` 设为角色/仆从（`Minion` 为仆从），
/// 其余字段（容器、品质、职业、等级、词条条件、动作等）保留。返回新文档、新规则 id 与下标。
pub fn copy_for_equipment(
    rules: &RuleSet,
    source_id: &str,
    equip_slot: &str,
    name: Option<&str>,
) -> Result<(RuleSet, String, usize), AppError> {
    let Some(source) = rules.rules.iter().find(|r| r.id == source_id) else {
        return Err(AppError::InvalidRequest(format!(
            "找不到要复制的规则 {source_id}"
        )));
    };
    let mut document = to_value(rules)?;
    let existing: BTreeSet<String> = rules.rules.iter().map(|r| r.id.clone()).collect();
    let mut new_id = String::new();
    for suffix in 1..10_000u32 {
        let tail = if suffix == 1 {
            "-copy".to_owned()
        } else {
            format!("-copy{suffix}")
        };
        let room = MAX_ID_LEN.saturating_sub(tail.len());
        let base: String = source.id.chars().take(room).collect();
        let candidate = format!("{base}{tail}");
        if !existing.contains(&candidate) {
            new_id = candidate;
            break;
        }
    }
    if new_id.is_empty() {
        return Err(AppError::Conflict("无法生成新的规则 id".to_owned()));
    }
    let new_name = match name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => n.to_owned(),
        None => {
            let suffix = format!("（{equip_slot}）");
            let room = 64usize.saturating_sub(suffix.chars().count());
            format!(
                "{}{suffix}",
                source.name.chars().take(room).collect::<String>()
            )
        }
    };
    let mut rule_value = serde_json::to_value(source)
        .map_err(|e| AppError::Internal(format!("规则序列化失败：{e}")))?;
    if let Value::Object(map) = &mut rule_value {
        map.insert("id".to_owned(), Value::String(new_id.clone()));
        map.insert("name".to_owned(), Value::String(new_name));
        if let Some(Value::Object(filter)) = map.get_mut("filter") {
            filter.insert(
                "equip_slots".to_owned(),
                Value::Array(vec![Value::String(equip_slot.to_owned())]),
            );
            let owner = if equip_slot == "Minion" {
                "minion"
            } else {
                "character"
            };
            filter.insert("equip_owner".to_owned(), Value::String(owner.to_owned()));
        }
    }
    let list = rules_array(&mut document)?;
    list.push(rule_value);
    let index = list.len() - 1;
    let parsed = RuleSet::from_value(&Value::Object(document))
        .map_err(|errors| AppError::RuleInvalid(remap_rule_errors(errors, index, "rule")))?;
    Ok((parsed, new_id, index))
}

/// 新增或按 `id` 替换一条规则，返回新文档与该规则的下标。
pub fn upsert(rules: &RuleSet, rule: &Value) -> Result<(RuleSet, usize), AppError> {
    let mut document = to_value(rules)?;
    let list = rules_array(&mut document)?;
    let id = rule.get("id").and_then(Value::as_str);
    let index = match id.and_then(|id| rules.rules.iter().position(|r| r.id == id)) {
        Some(index) => {
            if let Some(slot) = list.get_mut(index) {
                *slot = rule.clone();
            }
            index
        }
        None => {
            list.push(rule.clone());
            list.len() - 1
        }
    };
    let parsed = RuleSet::from_value(&Value::Object(document))
        .map_err(|errors| AppError::RuleInvalid(remap_rule_errors(errors, index, "rule")))?;
    Ok((parsed, index))
}

/// 名称无法经枚举目录解析时拒绝（只检查下标为 `index` 的规则）。
pub fn require_resolved(
    compiled: &CompiledRuleSet,
    index: usize,
    prefix: &str,
) -> Result<(), AppError> {
    match compiled.rules.get(index).map(|entry| &entry.status) {
        Some(RuleStatus::Invalid(errors)) => Err(AppError::RuleInvalid(remap_rule_errors(
            errors.clone(),
            index,
            prefix,
        ))),
        _ => Ok(()),
    }
}

/// 读取 `ids` 字段：非空字符串数组，不得重复。
pub fn parse_ids(value: Option<&Value>) -> Result<Vec<String>, AppError> {
    let items = value
        .and_then(Value::as_array)
        .ok_or_else(|| AppError::InvalidRequest("ids 应为字符串数组".to_owned()))?;
    let mut ids = Vec::with_capacity(items.len());
    let mut seen = BTreeSet::new();
    for item in items {
        let id = item
            .as_str()
            .ok_or_else(|| AppError::InvalidRequest("ids 应为字符串数组".to_owned()))?;
        if !seen.insert(id) {
            return Err(AppError::InvalidRequest(format!("ids 中 {id} 重复")));
        }
        ids.push(id.to_owned());
    }
    Ok(ids)
}

/// 删除全部 `ids`；任一不存在时不改动并返回 404。
pub fn delete(rules: &RuleSet, ids: &[String]) -> Result<RuleSet, AppError> {
    if ids.is_empty() {
        return Err(AppError::InvalidRequest("ids 不能为空".to_owned()));
    }
    let missing: Vec<&str> = ids
        .iter()
        .filter(|id| !rules.rules.iter().any(|r| &r.id == *id))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(AppError::NotFound(format!(
            "规则不存在：{}",
            missing.join("、")
        )));
    }
    let mut next = rules.clone();
    next.rules.retain(|r| !ids.contains(&r.id));
    Ok(next)
}

/// 按 `ids` 重新排序；`ids` 必须是现有全部规则 id 的一个排列。
pub fn reorder(rules: &RuleSet, ids: &[String]) -> Result<RuleSet, AppError> {
    let current: BTreeSet<&str> = rules.rules.iter().map(|r| r.id.as_str()).collect();
    let wanted: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
    if ids.len() != rules.rules.len() || current != wanted {
        return Err(AppError::InvalidRequest(
            "ids 必须是现有全部规则 id 的一个排列".to_owned(),
        ));
    }
    let mut next = rules.clone();
    next.rules = ids
        .iter()
        .filter_map(|id| rules.rules.iter().find(|r| &r.id == id).cloned())
        .collect();
    Ok(next)
}

fn unique_id(base: &str, taken: &BTreeSet<String>) -> Option<String> {
    (2..=10_000u32).find_map(|n| {
        let suffix = format!("-{n}");
        let keep = MAX_ID_LEN.saturating_sub(suffix.len()).min(base.len());
        // id 只含 ASCII，按字节截断不会切断字符。
        let candidate = format!("{}{suffix}", base.get(..keep).unwrap_or(base));
        (!taken.contains(&candidate)).then_some(candidate)
    })
}

/// 导入整份文档：先单独完整校验，`append` 时再校验合并结果。
pub fn import(rules: &RuleSet, document: &Value, mode: ImportMode) -> Result<Imported, AppError> {
    let incoming = RuleSet::from_value(document)
        .map_err(|errors| AppError::RuleInvalid(prefix_errors(errors, "document")))?;
    let imported = incoming.rules.len();
    if mode == ImportMode::Replace {
        return Ok(Imported {
            rules: incoming,
            imported,
            renamed: Vec::new(),
        });
    }
    let mut taken: BTreeSet<String> = rules
        .rules
        .iter()
        .chain(&incoming.rules)
        .map(|r| r.id.clone())
        .collect();
    let mut next = rules.clone();
    let mut renamed = Vec::new();
    for mut rule in incoming.rules {
        if rules.rules.iter().any(|r| r.id == rule.id) {
            let new_id = unique_id(&rule.id, &taken).ok_or_else(|| {
                AppError::InvalidRequest(format!("无法为规则 {} 生成不冲突的新 id", rule.id))
            })?;
            taken.insert(new_id.clone());
            renamed.push((rule.id.clone(), new_id.clone()));
            rule.id = new_id;
        }
        next.rules.push(rule);
    }
    for (stat, capacity) in incoming.affix_capacity {
        next.affix_capacity.entry(stat).or_insert(capacity);
    }
    next.validate().map_err(AppError::RuleInvalid)?;
    Ok(Imported {
        rules: next,
        imported,
        renamed,
    })
}

/// 整体替换词条容量；现有规则随之重新校验可达性，错误路径相对整份文档。
pub fn set_capacity(rules: &RuleSet, capacity: &Value) -> Result<RuleSet, AppError> {
    let mut document = to_value(rules)?;
    document.insert("affix_capacity".to_owned(), capacity.clone());
    RuleSet::from_value(&Value::Object(document)).map_err(AppError::RuleInvalid)
}

/// 草稿预览用的文档：现有的词条容量加上这一条规则。
pub fn draft(rules: &RuleSet, rule: &Value) -> Result<RuleSet, AppError> {
    let document = json!({
        "schema": rules.schema,
        "affix_capacity": rules.affix_capacity,
        "rules": [rule],
    });
    RuleSet::from_value(&document)
        .map_err(|errors| AppError::RuleInvalid(remap_rule_errors(errors, 0, "rule")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(id: &str) -> Value {
        json!({
            "id": id,
            "name": format!("规则 {id}"),
            "enabled": true,
            "action": "lock",
            "filter": {
                "containers": [],
                "item_types": [],
                "equip_slots": [],
                "rarities": [],
                "classes": [],
                "level": {"min": null, "max": null},
                "locked": null,
                "ancient": null
            },
            "stats": [],
            "min_hits": 0
        })
    }

    fn set(ids: &[&str]) -> RuleSet {
        let rules: Vec<Value> = ids.iter().map(|id| rule(id)).collect();
        RuleSet::from_value(&json!({"schema": 1, "affix_capacity": {}, "rules": rules})).unwrap()
    }

    fn ids(rules: &RuleSet) -> Vec<&str> {
        rules.rules.iter().map(|r| r.id.as_str()).collect()
    }

    #[test]
    fn upsert_appends_or_replaces() {
        let base = set(&["a", "b"]);
        let (added, index) = upsert(&base, &rule("c")).unwrap();
        assert_eq!((ids(&added), index), (vec!["a", "b", "c"], 2));
        let mut renamed = rule("a");
        renamed["name"] = json!("新名字");
        let (replaced, index) = upsert(&base, &renamed).unwrap();
        assert_eq!(index, 0);
        assert_eq!(replaced.rules[0].name, "新名字");
    }

    #[test]
    fn upsert_errors_point_at_rule() {
        let mut bad = rule("c");
        bad["min_hits"] = json!(-1);
        let Err(AppError::RuleInvalid(errors)) = upsert(&set(&["a"]), &bad) else {
            panic!("应当校验失败");
        };
        assert!(
            errors.iter().all(|e| e.path.starts_with("rule")),
            "{errors:?}"
        );
        assert!(
            errors.iter().any(|e| e.path == "rule.min_hits"),
            "{errors:?}"
        );
    }

    #[test]
    fn delete_is_all_or_nothing() {
        let base = set(&["a", "b", "c"]);
        let next = delete(&base, &["a".to_owned(), "c".to_owned()]).unwrap();
        assert_eq!(ids(&next), vec!["b"]);
        assert!(matches!(
            delete(&base, &["a".to_owned(), "zz".to_owned()]),
            Err(AppError::NotFound(_))
        ));
    }

    #[test]
    fn reorder_requires_permutation() {
        let base = set(&["a", "b", "c"]);
        let order = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let next = reorder(&base, &order(&["c", "a", "b"])).unwrap();
        assert_eq!(ids(&next), vec!["c", "a", "b"]);
        assert!(reorder(&base, &order(&["a", "b"])).is_err());
        assert!(reorder(&base, &order(&["a", "b", "x"])).is_err());
    }

    #[test]
    fn parse_ids_rejects_duplicates_and_non_strings() {
        assert!(parse_ids(Some(&json!(["a", "a"]))).is_err());
        assert!(parse_ids(Some(&json!([1]))).is_err());
        assert!(parse_ids(None).is_err());
        assert_eq!(parse_ids(Some(&json!(["a"]))).unwrap(), vec!["a"]);
    }

    #[test]
    fn append_import_renames_clashes() {
        let base = set(&["a", "a-2"]);
        let document = json!({
            "schema": 1,
            "affix_capacity": {"RarityEpic": 4},
            "rules": [rule("a"), rule("n")]
        });
        let result = import(&base, &document, ImportMode::Append).unwrap();
        assert_eq!(result.imported, 2);
        assert_eq!(result.renamed, vec![("a".to_owned(), "a-3".to_owned())]);
        assert_eq!(ids(&result.rules), vec!["a", "a-2", "a-3", "n"]);
        assert_eq!(result.rules.affix_capacity.get("RarityEpic"), Some(&4));

        let replaced = import(&base, &document, ImportMode::Replace).unwrap();
        assert_eq!(ids(&replaced.rules), vec!["a", "n"]);
    }

    #[test]
    fn import_errors_are_prefixed() {
        let Err(AppError::RuleInvalid(errors)) =
            import(&set(&[]), &json!({"schema": 1}), ImportMode::Replace)
        else {
            panic!("应当校验失败");
        };
        assert!(
            errors.iter().all(|e| e.path.starts_with("document")),
            "{errors:?}"
        );
    }

    #[test]
    fn long_ids_are_truncated_before_suffix() {
        let base = "a".repeat(MAX_ID_LEN);
        let taken = BTreeSet::from([base.clone()]);
        let id = unique_id(&base, &taken).unwrap();
        assert_eq!(id.len(), MAX_ID_LEN);
        assert!(id.ends_with("-2"));
    }

    #[test]
    fn set_capacity_revalidates_rules() {
        let mut two = rule("two");
        two["stats"] = json!([
            {"stat": "StatA", "kind": null, "op": "gte", "value": 1},
            {"stat": "StatB", "kind": null, "op": "gte", "value": 1}
        ]);
        two["min_hits"] = json!(2);
        two["filter"]["rarities"] = json!(["RarityEpic"]);
        let base = RuleSet::from_value(&json!({"schema": 1, "affix_capacity": {}, "rules": [two]}))
            .unwrap();
        let next = set_capacity(&base, &json!({"RarityEpic": 3})).unwrap();
        assert_eq!(next.affix_capacity.get("RarityEpic"), Some(&3));
        assert_eq!(ids(&next), vec!["two"]);

        let Err(AppError::RuleInvalid(errors)) = set_capacity(&base, &json!({"RarityEpic": 1}))
        else {
            panic!("应当校验失败");
        };
        assert!(
            errors.iter().any(|e| e.path == "rules[0].min_hits"),
            "{errors:?}"
        );
    }

    #[test]
    fn draft_keeps_capacity() {
        let mut base = set(&["a"]);
        base.affix_capacity.insert("RarityEpic".to_owned(), 3);
        let draft = draft(&base, &rule("x")).unwrap();
        assert_eq!(ids(&draft), vec!["x"]);
        assert_eq!(draft.affix_capacity.get("RarityEpic"), Some(&3));
    }
}
