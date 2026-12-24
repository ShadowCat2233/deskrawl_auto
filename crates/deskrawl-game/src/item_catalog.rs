//! 物品目录（M5b 预研原型，见 `docs/catalog-spike.md`）：在用户本机从游戏资源文件读取
//! 物品定义的资源名，以及物品与属性的本地化文本。
//!
//! - 物品定义是 `MonoBehaviour` 对象（`ScriptableObject`），其脚本引用指向的 `MonoScript` 的
//!   类名、命名空间与程序集与 metadata 中识别出的 `item_definition` 类型（或其子类）一致；
//!   资源名取自对象头中的 `m_Name`，不解析托管字段。
//! - 本地化表是首行首格为 `Key` 的 CSV `TextAsset`，其余列名为语言名。
//! - 物品与属性的本地化键形如“前缀 + 名称”。前缀不写死，而是在全部键中选取能匹配最多名称的
//!   那个前缀（物品名称为资源名，属性名称为属性枚举的常量名）。
//!
//! 目录在运行时构建，不入库。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use deskrawl_core::{EnumCatalog, EnumKind};
use serde::Serialize;

use crate::assets::{CLASS_MONO_BEHAVIOUR, CLASS_MONO_SCRIPT, CLASS_TEXT_ASSET, SerializedFile};
use crate::error::{GameError, io_error};
use crate::identify::{LogicalKey, LogicalTypes};
use crate::install::GameInstall;
use crate::model::GameModel;

/// 资源文件所在目录（相对游戏目录）。
pub const DATA_DIR: &str = "Deskrawl_Data";
/// 本地化表首行首格。
pub const KEY_HEADER: &str = "Key";
const MAX_SHEET_BYTES: usize = 64 * 1024 * 1024;
const MAX_TYPE_DEPTH: usize = 32;

/// 各语言的文本：语言名（本地化表的列名）到文本；缺少或为空的语言不出现。
pub type LocalizedText = BTreeMap<String, String>;

/// 一个物品定义。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DefinitionEntry {
    /// 所在资源文件名。
    pub file: String,
    /// 对象在该文件中的 path ID。
    pub path_id: i64,
    /// 显示名。
    pub names: LocalizedText,
}

/// 物品目录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemCatalog {
    /// 本地化表中的语言名，按列顺序。
    pub languages: Vec<String>,
    /// 物品定义，以资源名为键。
    pub definitions: BTreeMap<String, DefinitionEntry>,
    /// 属性显示名，以属性枚举常量名为键；没有任何文本的常量不出现。
    pub stat_names: BTreeMap<String, LocalizedText>,
    /// 物品本地化键的前缀。
    pub item_key_prefix: Option<String>,
    /// 属性本地化键的前缀。
    pub stat_key_prefix: Option<String>,
    /// 构建统计。
    pub stats: CatalogStats,
}

/// 构建统计（用于诊断与探针输出）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CatalogStats {
    /// 读取的资源文件数。
    pub files: usize,
    /// 本地化表数。
    pub sheets: usize,
    /// 本地化键总数（去重后）。
    pub keys: usize,
    /// 多个表中重复出现的键数（取先读到的表）。
    pub duplicate_keys: usize,
    /// 资源名重复的物品定义数（只保留第一个）。
    pub duplicate_definitions: usize,
}

/// 解析 CSV：逗号分隔，双引号包围的字段可含逗号、换行与成对的双引号；
/// 接受 `\n` 与 `\r\n` 换行，去掉开头的 UTF-8 BOM，忽略空行。
///
/// 游戏的表并不严格符合 RFC 4180，因此按以下宽松规则处理：开引号之前的空白被丢弃；
/// 未加引号的字段中的双引号、闭引号之后的字符都按原样保留。
pub fn parse_csv(text: &str) -> Result<Vec<Vec<String>>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut chars = text.chars().peekable();
    let mut line = 1usize;
    let mut quoted = false;
    let mut field_started = false;
    let mut open_line = 0usize;
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    field.push('"');
                }
                '"' => quoted = false,
                '\n' => {
                    line += 1;
                    field.push(c);
                }
                _ => field.push(c),
            }
            continue;
        }
        match c {
            '"' if !field_started => {
                field.clear();
                quoted = true;
                field_started = true;
                open_line = line;
            }
            ' ' | '\t' if !field_started => field.push(c),
            ',' => {
                row.push(std::mem::take(&mut field));
                field_started = false;
            }
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
                field_started = false;
                line += 1;
            }
            _ => {
                field.push(c);
                field_started = true;
            }
        }
    }
    if quoted {
        return Err(format!("第 {open_line} 行：引号没有闭合"));
    }
    if field_started || !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows.retain(|r| !(r.len() == 1 && r[0].is_empty()));
    Ok(rows)
}

/// 合并后的本地化表。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalizationTable {
    languages: Vec<String>,
    rows: BTreeMap<String, Vec<String>>,
    sheets: usize,
    duplicates: usize,
}

impl LocalizationTable {
    /// 空表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 内容是否像本地化表：首行首格为 [`KEY_HEADER`] 且至少还有一列。
    pub fn looks_like_sheet(bytes: &[u8]) -> bool {
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(256)]);
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let first = text.lines().next().unwrap_or("");
        let mut cells = first.split(',');
        cells.next().map(str::trim) == Some(KEY_HEADER) && cells.next().is_some()
    }

    /// 加入一张表。语言列按列名对齐；先加入的表中的键优先。
    pub fn add_sheet(&mut self, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() > MAX_SHEET_BYTES {
            return Err(format!("表过大（{} 字节）", bytes.len()));
        }
        let text = std::str::from_utf8(bytes).map_err(|_| "不是 UTF-8 文本".to_owned())?;
        let rows = parse_csv(text)?;
        let Some((header, body)) = rows.split_first() else {
            return Err("表为空".to_owned());
        };
        if header.first().map(|h| h.trim()) != Some(KEY_HEADER) || header.len() < 2 {
            return Err(format!("首行首格不是 {KEY_HEADER}，或没有语言列"));
        }
        let mut columns = Vec::with_capacity(header.len() - 1);
        for language in &header[1..] {
            let language = language.trim();
            let index = match self.languages.iter().position(|l| l == language) {
                Some(i) => i,
                None => {
                    self.languages.push(language.to_owned());
                    for texts in self.rows.values_mut() {
                        texts.push(String::new());
                    }
                    self.languages.len() - 1
                }
            };
            columns.push(index);
        }
        for row in body {
            let Some(key) = row.first().map(|k| k.trim()).filter(|k| !k.is_empty()) else {
                continue;
            };
            if self.rows.contains_key(key) {
                self.duplicates += 1;
                continue;
            }
            let mut texts = vec![String::new(); self.languages.len()];
            for (cell, &column) in row.iter().skip(1).zip(&columns) {
                texts[column] = cell.trim().to_owned();
            }
            self.rows.insert(key.to_owned(), texts);
        }
        self.sheets += 1;
        Ok(())
    }

    /// 语言名，按首次出现的列顺序。
    pub fn languages(&self) -> &[String] {
        &self.languages
    }

    /// 全部键。
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.rows.keys().map(String::as_str)
    }

    /// 键的各语言文本；键不存在时为 `None`。
    pub fn text(&self, key: &str) -> Option<LocalizedText> {
        let texts = self.rows.get(key)?;
        Some(
            self.languages
                .iter()
                .zip(texts)
                .filter(|(_, t)| !t.is_empty())
                .map(|(l, t)| (l.clone(), t.clone()))
                .collect(),
        )
    }
}

/// 在 `keys` 中为 `names` 选取前缀：对每个前缀统计“前缀 + 名称”是键的名称个数，取个数最多者；
/// 个数相同时取较短的前缀。没有任何名称能匹配时为 `None`。
pub fn derive_prefix<'a>(
    keys: impl IntoIterator<Item = &'a str>,
    names: &BTreeSet<&str>,
) -> Option<(String, usize)> {
    let mut counts: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    for key in keys {
        for split in key.char_indices().map(|(i, _)| i).chain([key.len()]) {
            let (prefix, rest) = key.split_at(split);
            if let Some(&name) = names.get(rest) {
                counts.entry(prefix).or_default().insert(name);
            }
        }
    }
    counts
        .into_iter()
        .map(|(prefix, hits)| (prefix, hits.len()))
        .max_by(|a, b| {
            a.1.cmp(&b.1)
                .then(b.0.len().cmp(&a.0.len()))
                .then(b.0.cmp(a.0))
        })
        .map(|(prefix, n)| (prefix.to_owned(), n))
}

fn catalog_error(reason: impl Into<String>) -> GameError {
    GameError::CatalogData {
        reason: reason.into(),
    }
}

/// 资源目录中可能是 SerializedFile 的文件：`globalgamemanagers`、`*.assets`、`level<数字>`。
pub fn serialized_file_paths(data_dir: &Path) -> Result<Vec<PathBuf>, GameError> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(data_dir).map_err(io_error(data_dir))? {
        let entry = entry.map_err(io_error(data_dir))?;
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        let is_level = lower
            .strip_prefix("level")
            .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()));
        if (lower == "globalgamemanagers" || lower.ends_with(".assets") || is_level)
            && path.is_file()
        {
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

/// 物品定义类型及其全部子类的（类名、命名空间、程序集名）。程序集名不含 `.dll`。
fn definition_script_names(
    model: &GameModel,
    definition: u32,
) -> Result<BTreeSet<(String, String, String)>, GameError> {
    let root = model.type_info(definition)?;
    let mut infos = Vec::with_capacity(model.type_count() as usize);
    for index in 0..model.type_count() {
        infos.push(model.type_info(index)?);
    }
    let by_name: HashMap<&str, usize> = infos
        .iter()
        .enumerate()
        .map(|(i, t)| (t.full_name.as_str(), i))
        .collect();
    let mut out = BTreeSet::new();
    for info in &infos {
        let mut current = Some(info);
        for _ in 0..MAX_TYPE_DEPTH {
            let Some(t) = current else { break };
            if t.full_name == root.full_name {
                let image = info.image.clone().unwrap_or_default();
                let assembly = image.strip_suffix(".dll").unwrap_or(&image).to_owned();
                out.insert((info.name.clone(), info.namespace.clone(), assembly));
                break;
            }
            current = t
                .parent
                .as_deref()
                .and_then(|p| by_name.get(p))
                .map(|&i| &infos[i]);
        }
    }
    Ok(out)
}

fn file_key(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// 从游戏资源文件构建物品目录。
pub fn build_item_catalog(
    install: &GameInstall,
    model: &GameModel,
    logical: &LogicalTypes,
    enums: &EnumCatalog,
) -> Result<ItemCatalog, GameError> {
    let definition = logical
        .get(LogicalKey::ItemDefinition)
        .ok_or_else(|| catalog_error("识别结果中缺少物品定义类型"))?;
    let wanted = definition_script_names(model, definition)?;

    let data_dir = install.root.join(DATA_DIR);
    let mut files = BTreeMap::new();
    for path in serialized_file_paths(&data_dir)? {
        files.insert(file_key(&path), SerializedFile::open(&path)?);
    }
    if files.is_empty() {
        return Err(catalog_error(format!(
            "{} 中没有资源文件",
            data_dir.display()
        )));
    }

    let mut scripts = BTreeSet::new();
    let mut table = LocalizationTable::new();
    for (name, file) in &files {
        for object in &file.objects {
            match object.class_id {
                CLASS_MONO_SCRIPT => {
                    let script = file.mono_script(object)?;
                    let assembly = script
                        .assembly
                        .strip_suffix(".dll")
                        .unwrap_or(&script.assembly)
                        .to_owned();
                    if wanted.contains(&(script.class_name, script.namespace, assembly)) {
                        scripts.insert((name.clone(), object.path_id));
                    }
                }
                CLASS_TEXT_ASSET => {
                    let text = file.text_asset(object)?;
                    if LocalizationTable::looks_like_sheet(&text.bytes) {
                        table.add_sheet(&text.bytes).map_err(|reason| {
                            GameError::InvalidAssetFile {
                                path: file.path().to_path_buf(),
                                reason: format!("本地化表 {}：{reason}", text.name),
                            }
                        })?;
                    }
                }
                _ => {}
            }
        }
    }
    if scripts.is_empty() {
        return Err(catalog_error("资源文件中没有物品定义类型的脚本"));
    }
    if table.sheets == 0 {
        return Err(catalog_error("资源文件中没有本地化表"));
    }

    let mut stats = CatalogStats {
        files: files.len(),
        sheets: table.sheets,
        keys: table.rows.len(),
        duplicate_keys: table.duplicates,
        duplicate_definitions: 0,
    };
    let mut found: Vec<(String, String, i64)> = Vec::new();
    for (name, file) in &files {
        for object in file
            .objects
            .iter()
            .filter(|o| o.class_id == CLASS_MONO_BEHAVIOUR)
        {
            let Some(script) = file.script_of(object) else {
                continue;
            };
            let target = match file.external(script.file_id) {
                Some(external) => external.file_name().to_ascii_lowercase(),
                None if script.file_id == 0 => name.clone(),
                None => continue,
            };
            if scripts.contains(&(target, script.path_id)) {
                let behaviour = file.mono_behaviour(object)?;
                found.push((behaviour.name, name.clone(), object.path_id));
            }
        }
    }
    if found.is_empty() {
        return Err(catalog_error("资源文件中没有物品定义对象"));
    }

    let asset_names: BTreeSet<&str> = found.iter().map(|(n, _, _)| n.as_str()).collect();
    let item_prefix = derive_prefix(table.keys(), &asset_names).map(|(p, _)| p);
    let mut definitions = BTreeMap::new();
    for (asset, file, path_id) in &found {
        if definitions.contains_key(asset) {
            stats.duplicate_definitions += 1;
            continue;
        }
        let names = item_prefix
            .as_ref()
            .and_then(|p| table.text(&format!("{p}{asset}")))
            .unwrap_or_default();
        definitions.insert(
            asset.clone(),
            DefinitionEntry {
                file: file.clone(),
                path_id: *path_id,
                names,
            },
        );
    }

    let stat_constants = enums.constants(EnumKind::Stat);
    if stat_constants.is_empty() {
        return Err(catalog_error("枚举目录中缺少属性枚举"));
    }
    let stat_set: BTreeSet<&str> = stat_constants.iter().map(|(n, _)| n.as_str()).collect();
    let stat_prefix = derive_prefix(table.keys(), &stat_set).map(|(p, _)| p);
    let mut stat_names = BTreeMap::new();
    if let Some(prefix) = &stat_prefix {
        for name in stat_set {
            if let Some(text) = table
                .text(&format!("{prefix}{name}"))
                .filter(|t| !t.is_empty())
            {
                stat_names.insert(name.to_owned(), text);
            }
        }
    }

    Ok(ItemCatalog {
        languages: table.languages.clone(),
        definitions,
        stat_names,
        item_key_prefix: item_prefix,
        stat_key_prefix: stat_prefix,
        stats,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quoted_fields_and_line_endings() {
        let rows =
            parse_csv("\u{feff}Key,English\r\nA,\"x, \"\"y\"\"\nz\"\r\nB,plain\n\n").unwrap();
        assert_eq!(
            rows,
            vec![
                vec!["Key".to_owned(), "English".to_owned()],
                vec!["A".to_owned(), "x, \"y\"\nz".to_owned()],
                vec!["B".to_owned(), "plain".to_owned()],
            ]
        );
        assert_eq!(parse_csv("a,b").unwrap(), vec![vec!["a", "b"]]);
        assert_eq!(parse_csv("a,").unwrap(), vec![vec!["a", ""]]);
        assert!(
            parse_csv("a\n\nb,\"c")
                .unwrap_err()
                .contains("第 3 行：引号没有闭合")
        );
    }

    #[test]
    fn tolerates_loose_quoting() {
        assert_eq!(
            parse_csv("K, \"a, b\", c\nL,say \"hi\",\"x\"y\n").unwrap(),
            vec![vec!["K", "a, b", " c"], vec!["L", "say \"hi\"", "xy"]]
        );
    }

    #[test]
    fn merges_sheets_by_language_name() {
        let mut table = LocalizationTable::new();
        assert!(LocalizationTable::looks_like_sheet(
            b"\xEF\xBB\xBFKey,LangA,LangB\n"
        ));
        assert!(!LocalizationTable::looks_like_sheet(b"{\"Key\":1}"));
        table
            .add_sheet(b"Key,LangA,LangB\nThingOne,One A,One B\nThingTwo,Two A,\n")
            .unwrap();
        table
            .add_sheet(b"Key,LangB,LangC\nThingOne,dup,dup\nThingThree,Three B,Three C\n")
            .unwrap();
        assert_eq!(table.languages(), ["LangA", "LangB", "LangC"]);
        assert_eq!(table.duplicates, 1);
        let one = table.text("ThingOne").unwrap();
        assert_eq!(one.get("LangB").map(String::as_str), Some("One B"));
        assert!(!one.contains_key("LangC"));
        let two = table.text("ThingTwo").unwrap();
        assert_eq!(two.len(), 1);
        let three = table.text("ThingThree").unwrap();
        assert_eq!(three.get("LangC").map(String::as_str), Some("Three C"));
        assert!(!three.contains_key("LangA"));
        assert!(table.text("Missing").is_none());

        assert!(table.add_sheet(b"Name,LangA\n").is_err());
        assert!(table.add_sheet(b"Key\n").is_err());
        assert!(table.add_sheet(b"").is_err());
        assert!(table.add_sheet(&[0xFF, 0xFE]).is_err());
    }

    #[test]
    fn derives_the_most_common_prefix() {
        let keys = [
            "Group.StatA",
            "Group.StatB",
            "Other.StatA",
            "StatA.Desc",
            "Unrelated",
        ];
        let names: BTreeSet<&str> = ["StatA", "StatB", "StatC"].into_iter().collect();
        assert_eq!(derive_prefix(keys, &names), Some(("Group.".to_owned(), 2)));
        let assets: BTreeSet<&str> = ["SwordOne", "Shield"].into_iter().collect();
        assert_eq!(
            derive_prefix(["SwordOne", "SwordOne.Desc", "Shield"], &assets),
            Some((String::new(), 2))
        );
        assert_eq!(derive_prefix(["Nothing"], &assets), None);
    }

    #[test]
    fn selects_serialized_file_names() {
        let dir =
            std::env::temp_dir().join(format!("deskrawl-catalog-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "globalgamemanagers",
            "resources.assets",
            "resources.assets.resS",
            "level0",
            "levelX",
            "boot.config",
        ] {
            std::fs::write(dir.join(name), b"").unwrap();
        }
        let names: Vec<String> = serialized_file_paths(&dir)
            .unwrap()
            .iter()
            .map(|p| file_key(p))
            .collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(names, ["globalgamemanagers", "level0", "resources.assets"]);
    }
}
