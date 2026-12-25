//! data 文件结构（`docs/gap-spec.md` 第 8 节）。

use std::collections::{BTreeMap, BTreeSet};

use deskrawl_exec_proto::ActionsFile;
use serde::{Deserialize, Serialize};

use crate::container::{ACTIONS, ENUMS, LAYOUTS, STATICS};
use crate::json::parse_strict;

const MAX_KEY_LEN: usize = 64;
const DICTIONARY_PREFIX: &str = "System.Collections.Generic.Dictionary<";

/// `layouts.json`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayoutsData {
    /// 逻辑类型的布局。
    pub types: Vec<TypeLayout>,
}

/// 一个逻辑类型的布局。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypeLayout {
    /// 逻辑键（见 `docs/game-spec.md` 第 2.5 节）。
    pub key: String,
    /// 命名空间。
    pub namespace: String,
    /// metadata 中的类型名。
    pub name: String,
    /// 字段。
    pub fields: Vec<FieldLayout>,
}

/// 一个字段的布局。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldLayout {
    /// 字段名。
    pub name: String,
    /// 偏移（约定见 `deskrawl_game::layouts::FieldLayout`）。
    pub offset: i32,
    /// 字段类型全名。
    #[serde(rename = "type")]
    pub type_name: String,
    /// 元数据 token。
    pub token: u32,
    /// 是否静态。
    #[serde(rename = "static")]
    pub is_static: bool,
}

/// `statics.json`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StaticsData {
    /// 静态入口。
    pub entries: Vec<StaticEntry>,
}

/// 访问单例或全局表所用的静态字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StaticEntry {
    /// 入口名，例如 `inventory_instance`。
    pub key: String,
    /// 所属逻辑类型。
    pub type_key: String,
    /// 静态字段名。
    pub field: String,
}

/// `enums.json`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnumsData {
    /// 枚举。
    pub enums: Vec<EnumData>,
}

/// 一个枚举。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnumData {
    /// 逻辑键。
    pub key: String,
    /// metadata 中的枚举类型名。
    pub name: String,
    /// `[成员名, 数值]`。
    pub values: Vec<(String, i64)>,
}

/// 解码后的全部 data 内容，只保存在内存中。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdaptationData {
    /// `layouts.json`。
    pub layouts: LayoutsData,
    /// `statics.json`。
    pub statics: StaticsData,
    /// `enums.json`。
    pub enums: EnumsData,
    /// `actions.json`（结构与校验见 `docs/executor-spec.md` 第 3.5 节）；缺失时执行器不可用，
    /// 只读与锁定功能不受影响。
    pub actions: Option<ActionsFile>,
}

fn is_valid_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    match bytes.split_first() {
        Some((first, rest)) => {
            bytes.len() <= MAX_KEY_LEN
                && first.is_ascii_lowercase()
                && rest
                    .iter()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
        }
        None => false,
    }
}

fn check_key(what: &str, key: &str) -> Result<(), String> {
    if is_valid_key(key) {
        Ok(())
    } else {
        Err(format!("{what} {key:?} 不符合 ^[a-z][a-z0-9_]{{0,63}}$"))
    }
}

fn decode<T: for<'de> Deserialize<'de>>(name: &str, bytes: &[u8]) -> Result<T, String> {
    let value = parse_strict(bytes).map_err(|e| format!("{name}：{e}"))?;
    T::deserialize(&value).map_err(|e| format!("{name} 字段不符合要求：{e}"))
}

fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, String> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    Ok(bytes)
}

impl TypeLayout {
    /// `命名空间.类型名`；命名空间为空时只有类型名。
    pub fn full_name(&self) -> String {
        if self.namespace.is_empty() {
            self.name.clone()
        } else {
            format!("{}.{}", self.namespace, self.name)
        }
    }
}

impl AdaptationData {
    /// 严格解析 data 条目（条目名到字节）并校验内容结构。
    pub fn parse(data: &BTreeMap<String, Vec<u8>>) -> Result<Self, String> {
        let get = |name: &str| data.get(name).ok_or_else(|| format!("缺少 {name}"));
        let parsed = Self {
            layouts: decode(LAYOUTS, get(LAYOUTS)?)?,
            statics: decode(STATICS, get(STATICS)?)?,
            enums: decode(ENUMS, get(ENUMS)?)?,
            // 先按第 2 节严格解析（重复键、NaN 等），再按执行器规范解码；字段校验在 validate 中。
            actions: match data.get(ACTIONS) {
                Some(bytes) => Some(decode(ACTIONS, bytes)?),
                None => None,
            },
        };
        parsed.validate()?;
        Ok(parsed)
    }

    /// 校验键格式、唯一性以及 `statics` 对布局的引用。
    pub fn validate(&self) -> Result<(), String> {
        let mut type_keys = BTreeSet::new();
        for ty in &self.layouts.types {
            check_key("layouts 的 key", &ty.key)?;
            if !type_keys.insert(ty.key.as_str()) {
                return Err(format!("layouts 的 key {} 重复", ty.key));
            }
            if ty.name.is_empty() {
                return Err(format!("layouts 中 {} 的 name 为空", ty.key));
            }
            let mut names = BTreeSet::new();
            for field in &ty.fields {
                if field.name.is_empty() || !names.insert(field.name.as_str()) {
                    return Err(format!(
                        "layouts 中 {} 的字段名 {:?} 为空或重复",
                        ty.key, field.name
                    ));
                }
            }
        }
        let mut static_keys = BTreeSet::new();
        for entry in &self.statics.entries {
            check_key("statics 的 key", &entry.key)?;
            if !static_keys.insert(entry.key.as_str()) {
                return Err(format!("statics 的 key {} 重复", entry.key));
            }
            let ty = self
                .layouts
                .types
                .iter()
                .find(|t| t.key == entry.type_key)
                .ok_or_else(|| {
                    format!(
                        "statics 中 {} 引用的 type_key {:?} 不在 layouts 中",
                        entry.key, entry.type_key
                    )
                })?;
            if !ty
                .fields
                .iter()
                .any(|f| f.is_static && f.name == entry.field)
            {
                return Err(format!(
                    "statics 中 {} 的 field {:?} 不是 {} 的静态字段",
                    entry.key, entry.field, ty.key
                ));
            }
        }
        let mut enum_keys = BTreeSet::new();
        for item in &self.enums.enums {
            check_key("enums 的 key", &item.key)?;
            if !enum_keys.insert(item.key.as_str()) {
                return Err(format!("enums 的 key {} 重复", item.key));
            }
            if item.name.is_empty() || item.values.iter().any(|(name, _)| name.is_empty()) {
                return Err(format!("enums 中 {} 的类型名或成员名为空", item.key));
            }
        }
        // 存在的 actions.json 必须完整通过执行器条目校验，错误中带条目与字段名。
        if let Some(actions) = &self.actions {
            actions
                .validate()
                .map_err(|e| format!("{ACTIONS} 不合格：{e}"))?;
        }
        Ok(())
    }

    /// 序列化为 data 条目（两空格缩进、末尾换行）。
    pub fn to_files(&self) -> Result<BTreeMap<String, Vec<u8>>, String> {
        let mut files = BTreeMap::new();
        files.insert(LAYOUTS.to_owned(), encode(&self.layouts)?);
        files.insert(STATICS.to_owned(), encode(&self.statics)?);
        files.insert(ENUMS.to_owned(), encode(&self.enums)?);
        if let Some(actions) = &self.actions {
            files.insert(ACTIONS.to_owned(), encode(actions)?);
        }
        Ok(files)
    }

    /// 由 `deskrawl-game` 的布局生成结果构造（`statics` 按 [`derive_statics`] 推导）。
    pub fn from_game(source: &deskrawl_game::Layouts) -> Result<Self, String> {
        let layouts = LayoutsData {
            types: source
                .layouts
                .types
                .iter()
                .map(|ty| TypeLayout {
                    key: ty.key.clone(),
                    namespace: ty.namespace.clone(),
                    name: ty.name.clone(),
                    fields: ty
                        .fields
                        .iter()
                        .map(|f| FieldLayout {
                            name: f.name.clone(),
                            offset: f.offset,
                            type_name: f.type_name.clone(),
                            token: f.token,
                            is_static: f.is_static,
                        })
                        .collect(),
                })
                .collect(),
        };
        let enums = EnumsData {
            enums: source
                .enums
                .enums
                .iter()
                .map(|e| EnumData {
                    key: e.key.clone(),
                    name: e.name.clone(),
                    values: e.values.clone(),
                })
                .collect(),
        };
        let statics = derive_statics(&layouts)?;
        let data = Self {
            layouts,
            statics,
            enums,
            actions: None,
        };
        data.validate()?;
        Ok(data)
    }
}

/// 推导 `statics.json`：每个持有单例或全局表的逻辑类型一条。
///
/// - 单例：类型为自身的静态字段，入口名 `<key>_instance`；
/// - 全局表：没有单例时，类型为 `Dictionary<…>` 的静态字段，入口名 `<key>_table`。
///
/// 线程静态字段（偏移为负）不计入。同类候选多于一个时报错，不猜测。
pub fn derive_statics(layouts: &LayoutsData) -> Result<StaticsData, String> {
    let mut entries = Vec::new();
    for ty in &layouts.types {
        let full_name = ty.full_name();
        let statics: Vec<&FieldLayout> = ty
            .fields
            .iter()
            .filter(|f| f.is_static && f.offset >= 0)
            .collect();
        let singletons: Vec<&&FieldLayout> = statics
            .iter()
            .filter(|f| f.type_name == full_name)
            .collect();
        let tables: Vec<&&FieldLayout> = statics
            .iter()
            .filter(|f| f.type_name.starts_with(DICTIONARY_PREFIX))
            .collect();
        let (suffix, candidates) = if singletons.is_empty() {
            ("table", tables)
        } else {
            ("instance", singletons)
        };
        match candidates.as_slice() {
            [] => {}
            [field] => entries.push(StaticEntry {
                key: format!("{}_{suffix}", ty.key),
                type_key: ty.key.clone(),
                field: field.name.clone(),
            }),
            many => {
                let names: Vec<&str> = many.iter().map(|f| f.name.as_str()).collect();
                return Err(format!(
                    "{} 有多个静态入口候选：{}",
                    ty.key,
                    names.join("、")
                ));
            }
        }
    }
    Ok(StaticsData { entries })
}

#[cfg(test)]
pub(crate) mod tests;
