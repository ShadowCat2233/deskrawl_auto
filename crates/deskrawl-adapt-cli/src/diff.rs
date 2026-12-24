//! `diff`：比较两个包的 manifest 与 data，按逻辑类型列出新增、删除与改变的字段。

use std::collections::BTreeMap;
use std::fmt::Write as _;

use deskrawl_adapt::AdaptationData;
use deskrawl_adapt::Manifest;
use deskrawl_adapt::data::{EnumData, FieldLayout, StaticEntry, TypeLayout};
use serde::Serialize;
use serde_json::Value;

/// 一个值的变化。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Change {
    /// 路径或属性名。
    pub field: String,
    /// 旧值；新增时为 `null`。
    pub old: Value,
    /// 新值；删除时为 `null`。
    pub new: Value,
}

/// 一个字段的变化。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FieldChange {
    /// 字段名。
    pub name: String,
    /// 改变的属性。
    pub changes: Vec<Change>,
}

/// 一个逻辑类型的变化。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TypeChange {
    /// 逻辑键。
    pub key: String,
    /// 命名空间或类型名的变化。
    pub changes: Vec<Change>,
    /// 新增字段。
    pub added_fields: Vec<FieldLayout>,
    /// 删除字段。
    pub removed_fields: Vec<FieldLayout>,
    /// 改变的字段。
    pub changed_fields: Vec<FieldChange>,
}

/// 一个带键条目的变化（statics、enums）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EntryChange {
    /// 逻辑键。
    pub key: String,
    /// 改变的属性。
    pub changes: Vec<Change>,
}

/// 新增、删除与改变。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Section<T, C> {
    /// 新增。
    pub added: Vec<T>,
    /// 删除。
    pub removed: Vec<T>,
    /// 改变。
    pub changed: Vec<C>,
}

impl<T, C> Section<T, C> {
    fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }
}

/// 两个包的差异。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PackageDiff {
    /// manifest 中改变的值（路径以 `.` 连接）。
    pub manifest: Vec<Change>,
    /// layouts 中的逻辑类型。
    pub types: Section<TypeLayout, TypeChange>,
    /// statics 条目。
    pub statics: Section<StaticEntry, EntryChange>,
    /// enums 条目。
    pub enums: Section<EnumData, EntryChange>,
    /// actions.json 是否不同。
    pub actions_changed: bool,
}

impl PackageDiff {
    /// 是否没有任何差异。
    pub fn is_empty(&self) -> bool {
        self.manifest.is_empty()
            && self.types.is_empty()
            && self.statics.is_empty()
            && self.enums.is_empty()
            && !self.actions_changed
    }
}

/// 计算差异。
pub fn diff(
    old_manifest: &Manifest,
    old: &AdaptationData,
    new_manifest: &Manifest,
    new: &AdaptationData,
) -> PackageDiff {
    let mut manifest = Vec::new();
    diff_values(
        "",
        &serde_json::to_value(old_manifest).unwrap_or(Value::Null),
        &serde_json::to_value(new_manifest).unwrap_or(Value::Null),
        &mut manifest,
    );
    PackageDiff {
        manifest,
        types: keyed(
            &old.layouts.types,
            &new.layouts.types,
            |t| &t.key,
            diff_type,
        ),
        statics: keyed(
            &old.statics.entries,
            &new.statics.entries,
            |s| &s.key,
            |a, b| entry_change(&a.key, a, b),
        ),
        enums: keyed(&old.enums.enums, &new.enums.enums, |e| &e.key, diff_enum),
        actions_changed: old.actions != new.actions,
    }
}

fn keyed<T: Clone, C>(
    old: &[T],
    new: &[T],
    key: impl Fn(&T) -> &String,
    compare: impl Fn(&T, &T) -> Option<C>,
) -> Section<T, C> {
    let old_map: BTreeMap<&String, &T> = old.iter().map(|t| (key(t), t)).collect();
    let new_map: BTreeMap<&String, &T> = new.iter().map(|t| (key(t), t)).collect();
    let mut section = Section {
        added: Vec::new(),
        removed: Vec::new(),
        changed: Vec::new(),
    };
    for (k, item) in &new_map {
        match old_map.get(k) {
            None => section.added.push((*item).clone()),
            Some(before) => section.changed.extend(compare(before, item)),
        }
    }
    for (k, item) in &old_map {
        if !new_map.contains_key(k) {
            section.removed.push((*item).clone());
        }
    }
    section
}

fn diff_values(path: &str, old: &Value, new: &Value, out: &mut Vec<Change>) {
    match (old, new) {
        (Value::Object(a), Value::Object(b)) => {
            let keys: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
            for key in keys {
                let child = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                diff_values(
                    &child,
                    a.get(key).unwrap_or(&Value::Null),
                    b.get(key).unwrap_or(&Value::Null),
                    out,
                );
            }
        }
        _ if old != new => out.push(Change {
            field: path.to_owned(),
            old: old.clone(),
            new: new.clone(),
        }),
        _ => {}
    }
}

fn entry_change<T: Serialize>(key: &str, old: &T, new: &T) -> Option<EntryChange> {
    let mut changes = Vec::new();
    diff_values(
        "",
        &serde_json::to_value(old).unwrap_or(Value::Null),
        &serde_json::to_value(new).unwrap_or(Value::Null),
        &mut changes,
    );
    (!changes.is_empty()).then(|| EntryChange {
        key: key.to_owned(),
        changes,
    })
}

fn diff_type(old: &TypeLayout, new: &TypeLayout) -> Option<TypeChange> {
    let mut changes = Vec::new();
    for (field, a, b) in [
        ("namespace", &old.namespace, &new.namespace),
        ("name", &old.name, &new.name),
    ] {
        if a != b {
            changes.push(Change {
                field: field.to_owned(),
                old: Value::from(a.as_str()),
                new: Value::from(b.as_str()),
            });
        }
    }
    let fields = keyed(
        &old.fields,
        &new.fields,
        |f| &f.name,
        |a, b| {
            entry_change(&a.name, a, b).map(|c| FieldChange {
                name: c.key,
                changes: c.changes,
            })
        },
    );
    let change = TypeChange {
        key: new.key.clone(),
        changes,
        added_fields: fields.added,
        removed_fields: fields.removed,
        changed_fields: fields.changed,
    };
    let unchanged = change.changes.is_empty()
        && change.added_fields.is_empty()
        && change.removed_fields.is_empty()
        && change.changed_fields.is_empty();
    (!unchanged).then_some(change)
}

fn diff_enum(old: &EnumData, new: &EnumData) -> Option<EntryChange> {
    let mut changes = Vec::new();
    if old.name != new.name {
        changes.push(Change {
            field: "name".to_owned(),
            old: Value::from(old.name.as_str()),
            new: Value::from(new.name.as_str()),
        });
    }
    let a: BTreeMap<&String, i64> = old.values.iter().map(|(n, v)| (n, *v)).collect();
    let b: BTreeMap<&String, i64> = new.values.iter().map(|(n, v)| (n, *v)).collect();
    let names: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).copied().collect();
    for name in names {
        let (before, after) = (a.get(name), b.get(name));
        if before != after {
            changes.push(Change {
                field: format!("values.{name}"),
                old: before.map_or(Value::Null, |v| Value::from(*v)),
                new: after.map_or(Value::Null, |v| Value::from(*v)),
            });
        }
    }
    (!changes.is_empty()).then(|| EntryChange {
        key: new.key.clone(),
        changes,
    })
}

fn show(value: &Value) -> String {
    match value {
        Value::Null => "（无）".to_owned(),
        Value::String(s) => format!("{s:?}"),
        other => other.to_string(),
    }
}

fn describe_field(field: &FieldLayout) -> String {
    format!(
        "{}（偏移 {}，类型 {}，token 0x{:08X}{}）",
        field.name,
        field.offset,
        field.type_name,
        field.token,
        if field.is_static { "，静态" } else { "" }
    )
}

fn write_changes(out: &mut String, indent: &str, changes: &[Change]) {
    for change in changes {
        let _ = writeln!(
            out,
            "{indent}~ {}：{} → {}",
            change.field,
            show(&change.old),
            show(&change.new)
        );
    }
}

/// 人类可读的文本。
pub fn render(diff: &PackageDiff) -> String {
    if diff.is_empty() {
        return "两个包的 manifest 与 data 内容相同。\n".to_owned();
    }
    let mut out = String::new();
    if !diff.manifest.is_empty() {
        out.push_str("manifest：\n");
        write_changes(&mut out, "  ", &diff.manifest);
    }
    if !diff.types.is_empty() {
        out.push_str("逻辑类型（layouts.json）：\n");
        for added in &diff.types.added {
            let _ = writeln!(out, "  + {}（{} 个字段）", added.key, added.fields.len());
        }
        for removed in &diff.types.removed {
            let _ = writeln!(out, "  - {}", removed.key);
        }
        for changed in &diff.types.changed {
            let _ = writeln!(out, "  ~ {}：", changed.key);
            write_changes(&mut out, "      ", &changed.changes);
            for field in &changed.added_fields {
                let _ = writeln!(out, "      + 字段 {}", describe_field(field));
            }
            for field in &changed.removed_fields {
                let _ = writeln!(out, "      - 字段 {}", describe_field(field));
            }
            for field in &changed.changed_fields {
                let _ = writeln!(out, "      ~ 字段 {}：", field.name);
                write_changes(&mut out, "          ", &field.changes);
            }
        }
    }
    if !diff.statics.is_empty() {
        out.push_str("静态入口（statics.json）：\n");
        for added in &diff.statics.added {
            let _ = writeln!(
                out,
                "  + {}（{}.{}）",
                added.key, added.type_key, added.field
            );
        }
        for removed in &diff.statics.removed {
            let _ = writeln!(out, "  - {}", removed.key);
        }
        for changed in &diff.statics.changed {
            let _ = writeln!(out, "  ~ {}：", changed.key);
            write_changes(&mut out, "      ", &changed.changes);
        }
    }
    if !diff.enums.is_empty() {
        out.push_str("枚举（enums.json）：\n");
        for added in &diff.enums.added {
            let _ = writeln!(out, "  + {}（{} 个成员）", added.key, added.values.len());
        }
        for removed in &diff.enums.removed {
            let _ = writeln!(out, "  - {}", removed.key);
        }
        for changed in &diff.enums.changed {
            let _ = writeln!(out, "  ~ {}：", changed.key);
            write_changes(&mut out, "      ", &changed.changes);
        }
    }
    if diff.actions_changed {
        out.push_str("actions.json 不同。\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskrawl_adapt::data::{EnumsData, LayoutsData, StaticsData};
    use deskrawl_adapt::manifest::{GameFingerprint, Generator, ToolRange};

    fn field(name: &str, offset: i32) -> FieldLayout {
        FieldLayout {
            name: name.to_owned(),
            offset,
            type_name: "System.Int32".to_owned(),
            token: 0x0400_0001,
            is_static: false,
        }
    }

    fn data(fields: Vec<FieldLayout>, extra_type: bool, value: i64) -> AdaptationData {
        let mut types = vec![TypeLayout {
            key: "inventory".to_owned(),
            namespace: String::new(),
            name: "Bag".to_owned(),
            fields,
        }];
        if extra_type {
            types.push(TypeLayout {
                key: "slot".to_owned(),
                namespace: String::new(),
                name: "Slot".to_owned(),
                fields: vec![field("Index", 16)],
            });
        }
        AdaptationData {
            layouts: LayoutsData { types },
            statics: StaticsData {
                entries: Vec::new(),
            },
            enums: EnumsData {
                enums: vec![EnumData {
                    key: "rarity".to_owned(),
                    name: "Rarity".to_owned(),
                    values: vec![("Common".to_owned(), 0), ("Rare".to_owned(), value)],
                }],
            },
            actions: None,
        }
    }

    fn manifest(revision: u64) -> Manifest {
        Manifest {
            schema: 1,
            id: "deskrawl-local-000000000000".to_owned(),
            revision,
            origin: "signed".to_owned(),
            game: GameFingerprint {
                build: String::new(),
                files: BTreeMap::new(),
            },
            tool: ToolRange {
                min: "0.1.0".to_owned(),
                max: None,
            },
            files: BTreeMap::new(),
            generator: Generator {
                name: "deskrawl-adapt".to_owned(),
                version: "0.1.0".to_owned(),
            },
            created_at: "2026-12-24T00:00:00Z".to_owned(),
        }
    }

    #[test]
    fn identical_packages_have_no_diff() {
        let a = data(vec![field("Count", 16)], false, 1);
        let result = diff(&manifest(1), &a, &manifest(1), &a);
        assert!(result.is_empty());
        assert!(render(&result).contains("相同"));
    }

    #[test]
    fn lists_type_field_enum_and_manifest_changes() {
        let a = data(vec![field("Count", 16), field("Gone", 20)], false, 1);
        let b = data(vec![field("Count", 24), field("New", 28)], true, 2);
        let result = diff(&manifest(1), &a, &manifest(2), &b);
        assert_eq!(result.manifest.len(), 1);
        assert_eq!(result.manifest[0].field, "revision");
        assert_eq!(result.types.added.len(), 1);
        let changed = &result.types.changed[0];
        assert_eq!(changed.added_fields[0].name, "New");
        assert_eq!(changed.removed_fields[0].name, "Gone");
        assert_eq!(changed.changed_fields[0].changes[0].field, "offset");
        assert_eq!(result.enums.changed[0].changes[0].field, "values.Rare");
        let text = render(&result);
        for expected in [
            "~ revision：1 → 2",
            "+ slot",
            "+ 字段 New",
            "- 字段 Gone",
            "offset：16 → 24",
        ] {
            assert!(text.contains(expected), "缺少 {expected}：\n{text}");
        }
    }
}
