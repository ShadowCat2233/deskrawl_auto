//! 物品目录（`docs/catalog-spec.md`）：在用户本机从游戏资源文件读取物品定义的资源名与显示名，
//! 以及属性的显示名，生成 `deskrawl_core::ItemCatalog`，并提供带来源指纹的缓存。
//!
//! - 物品定义是 `MonoBehaviour` 对象（`ScriptableObject`），其脚本引用指向的 `MonoScript` 的
//!   类名、命名空间与程序集与 metadata 中识别出的 `item_definition` 类型（或其子类）一致；
//!   资源名取自对象头中的 `m_Name`。
//! - 本地化表是首行首格为 `Key` 的 CSV `TextAsset`，其余列名为语言名。CSV 表缺失时可以改用
//!   调用方提供的备用表（内存中的本地化管理器字典）。
//! - 显示名按游戏的组合规则得到（规则与证据见 `docs/game-types.md`）：
//!   - 效果为“解锁随从”且引用了随从资源的定义：`L("Rein")` 中的 `{slave}` 替换为 `L(随从资源名)`；
//!   - 否则，引用了“远古原型”定义的：`原型显示名 + " (" + L("UI.Ancient") + ")"`；
//!   - 否则为 `L(资源名)`。
//!
//!   `L(键)` 取所选语言的非空文本，没有时取 `English` 列，键不存在时为键本身。
//!   组合所需的托管字段按 Unity 序列化规则从资源文件中定位（见 [`crate::script_layout`]），
//!   定位不了时回退为普通定义。
//! - 属性的本地化键形如“前缀 + 常量名”，前缀不写死，而是在全部键中选取能匹配最多常量名的前缀。
//!   品质、物品类型与装备部位按同样方法各自推导前缀；匹配不到一半常量的种类不生成显示名。
//!
//! - Steam 物品定义编号（`docs/steam-spike.md`）：物品定义的 `SteamItemDefId`、
//!   `BlackMistSteamItemDefId`（`int`）与 `SteamRetired`（`bool`）同样按序列化布局从资源文件读取；
//!   不大于 0 的编号视为没有。
//!
//! 目录在运行时构建，不入库；缓存只留在调用方指定的本机路径。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use deskrawl_core::{
    CatalogSource, EnumCatalog, EnumKind, FileStamp, ItemCatalog, ItemCategory, LocalizedText,
    SteamItemDefs,
};
use serde::Serialize;

use crate::assets::{
    CLASS_MONO_BEHAVIOUR, CLASS_MONO_SCRIPT, CLASS_TEXT_ASSET, PPtr, SerializedFile,
};
use crate::catalog::field_enum_constants;
use crate::error::{GameError, io_error};
use crate::identify::{LogicalKey, LogicalTypes};
use crate::install::{GameInstall, steam_build_id};
use crate::layouts::sha256_file;
use crate::model::GameModel;
use crate::script_layout::{ScriptLayout, derives_unity_object, script_layout};

/// 资源文件所在目录（相对游戏目录）。
pub const DATA_DIR: &str = "Deskrawl_Data";
/// 本地化表首行首格。
pub const KEY_HEADER: &str = "Key";
/// 缓存文件结构版本。
pub const CACHE_SCHEMA: u64 = 5;
/// 分解面板按品质“全部分解”按钮的文本键；文本中的 [`RARITY_PLACEHOLDER`] 由游戏替换为品质名
/// （由反汇编分解面板设置按钮文本的方法确认）。
pub const SALVAGE_ALL_KEY: &str = "UI.SalvageAll";
/// [`SALVAGE_ALL_KEY`] 文本中的品质占位符。
pub const RARITY_PLACEHOLDER: &str = "{rarity}";
/// 商人面板出售区按钮的文本键（场景中该按钮的本地化组件引用的键）。
pub const SELL_ALL_KEY: &str = "UI.Dialogue.Sell";
/// 仓库面板“全部存入”按钮的文本键（场景中该按钮的本地化组件引用的键）。
pub const STORE_ALL_KEY: &str = "UI.StoreAll";
/// 写入目录 `ui_texts` 的键。
pub const UI_TEXT_KEYS: [&str; 3] = [SALVAGE_ALL_KEY, SELL_ALL_KEY, STORE_ALL_KEY];
/// 回退语言列名。
pub const ENGLISH: &str = deskrawl_core::ENGLISH;
const MAX_SHEET_BYTES: usize = 64 * 1024 * 1024;
const MAX_CACHE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_TYPE_DEPTH: usize = 32;
const MAX_NAME_DEPTH: usize = 8;

// 显示名组合规则中的字段名、枚举常量名与本地化键（由反汇编物品定义的显示名方法确认）。
const EFFECT_FIELD: &str = "Effect";
const UNLOCK_EFFECT: &str = "UnlockSlave";
const SLAVE_FIELD: &str = "SlaveToUnlock";
const ANCIENT_FIELD: &str = "AncientOf";
const SLAVE_KEY: &str = "Rein";
const SLAVE_PLACEHOLDER: &str = "{slave}";
const ANCIENT_KEY: &str = "UI.Ancient";
const ANCIENT_OPEN: &str = " (";
const ANCIENT_CLOSE: &str = ")";
// 物品分类与图标/颜色相关字段名（均为游戏的公开字段名，不涉及本地化文本或偏移）。
const TYPE_FIELD: &str = "Type";
const ICON_FIELD: &str = "Icon";
const EFFECT_OPEN_CHEST: &str = "OpenChest";
const EFFECT_TEMP_BUFF: &str = "TempBuff";
const UNITY_COLOR_TYPE: &str = "UnityEngine.Color";
const BLACK_MIST_COLOR_FIELD: &str = "BlackMistColor";
const BLACK_MIST_COLOR_KEY: &str = "BlackMist";
const RARITY_FIELD_PREFIX: &str = "Rarity";
const FISH_CATCH_ENTRY_FIELD: &str = "Fish";

// Steam 物品定义编号字段名（游戏的公开字段名）与各自的类型。
const STEAM_ITEM_DEF_FIELD: &str = "SteamItemDefId";
const BLACK_MIST_STEAM_ITEM_DEF_FIELD: &str = "BlackMistSteamItemDefId";
const STEAM_RETIRED_FIELD: &str = "SteamRetired";
const INT32: &str = "System.Int32";
const BOOLEAN: &str = "System.Boolean";

/// 构建统计（用于诊断与探针输出，不含游戏文本）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CatalogStats {
    /// 读取的资源文件数。
    pub files: usize,
    /// 本地化表数（使用备用表时为 0）。
    pub sheets: usize,
    /// 是否使用了备用表。
    pub fallback_table: bool,
    /// 本地化键总数（去重后）。
    pub keys: usize,
    /// 多个表中重复出现的键数（取先读到的表）。
    pub duplicate_keys: usize,
    /// 物品定义数。
    pub definitions: usize,
    /// 资源名重复的物品定义数（只保留第一个）。
    pub duplicate_definitions: usize,
    /// 有显示名的物品定义数。
    pub named: usize,
    /// 按“解锁随从”规则组合显示名的定义数。
    pub composed_unlock: usize,
    /// 按“远古版本”规则组合显示名的定义数。
    pub composed_ancient: usize,
    /// 组合所需字段无法定位的定义数。
    pub unresolved_links: usize,
    /// 有 Steam 物品定义编号（普通或黑雾版本）的定义数。
    pub steam_ids: usize,
    /// Steam 编号字段存在于布局中、但无法定位的定义数。
    pub unresolved_steam_ids: usize,
}

/// 构建结果：目录与统计。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogBuild {
    /// 物品目录（`source` 为空，由 [`load_or_build`] 填写）。
    pub catalog: ItemCatalog,
    /// 统计。
    pub stats: CatalogStats,
    /// 物品定义所在的资源文件名与 path ID，以资源名为键。
    pub locations: BTreeMap<String, (String, i64)>,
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

    fn column(&mut self, language: &str) -> usize {
        match self.languages.iter().position(|l| l == language) {
            Some(i) => i,
            None => {
                self.languages.push(language.to_owned());
                for texts in self.rows.values_mut() {
                    texts.push(String::new());
                }
                self.languages.len() - 1
            }
        }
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
        let columns: Vec<usize> = header[1..].iter().map(|l| self.column(l.trim())).collect();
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

    /// 由“语言名 → (键, 文本)”的列表建表（备用来源，例如内存中的本地化管理器字典）。
    /// 语言按给出的顺序成为列；同一语言中重复的键取第一个。
    pub fn from_languages(languages: Vec<(String, Vec<(String, String)>)>) -> Self {
        let mut table = Self::new();
        for (language, entries) in languages {
            let column = table.column(&language);
            for (key, text) in entries {
                let width = table.languages.len();
                let texts = table
                    .rows
                    .entry(key)
                    .or_insert_with(|| vec![String::new(); width]);
                if texts[column].is_empty() {
                    texts[column] = text;
                }
            }
        }
        table
    }

    /// 语言名，按首次出现的列顺序。
    pub fn languages(&self) -> &[String] {
        &self.languages
    }

    /// 读入的 CSV 表数。
    pub fn sheets(&self) -> usize {
        self.sheets
    }

    /// 是否没有任何键。
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// 是否有键 `key`。
    pub fn contains(&self, key: &str) -> bool {
        self.rows.contains_key(key)
    }

    /// 全部键。
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.rows.keys().map(String::as_str)
    }

    /// 键在某种语言中的原始文本（可能为空）；键或语言不存在时为 `None`。
    pub fn get(&self, key: &str, language: &str) -> Option<&str> {
        let column = self.languages.iter().position(|l| l == language)?;
        self.rows.get(key)?.get(column).map(String::as_str)
    }

    /// 键的各语言文本（只含非空文本）；键不存在时为 `None`。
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

    /// 游戏的取文本规则：所选语言的非空文本 → `English` 列 → 键本身。
    pub fn localize(&self, key: &str, language: &str) -> String {
        match self.get(key, language).filter(|t| !t.is_empty()) {
            Some(text) => text.to_owned(),
            None => self.get(key, ENGLISH).unwrap_or(key).to_owned(),
        }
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

/// 脚本的（类名、命名空间、程序集名）；程序集名不含 `.dll`。
pub type ScriptKey = (String, String, String);

/// 显示名组合规则用到的物品定义字段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayFields {
    /// 效果枚举字段名。
    pub effect: String,
    /// “解锁随从”效果的枚举值。
    pub unlock_value: i32,
    /// 随从资源引用字段名。
    pub unlock_target: String,
    /// 远古原型引用字段名。
    pub ancient_of: String,
}

/// 物品细分类识别字段（M10a）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CategoryFields {
    /// 物品类型枚举字段名（如 `Type`）。
    pub item_type: Option<String>,
    /// `ItemType` 枚举值 → 常量名。
    pub item_type_names: BTreeMap<i32, String>,
    /// 效果枚举字段名（如 `Effect`）。
    pub effect: Option<String>,
    /// `ItemEffect` 枚举值 → 常量名。
    pub effect_names: BTreeMap<i32, String>,
}

/// 品质颜色配置脚本（如 `GraphicsConfig`）的结构化描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RarityColorConfig {
    /// 脚本键。
    pub script: ScriptKey,
    /// 脚本序列化布局。
    pub layout: ScriptLayout,
    /// `(品质常量名或 "BlackMist", 字段名)`。
    pub fields: Vec<(String, String)>,
}

/// 从 metadata 得到的建表输入，与资源文件无关。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CatalogInputs {
    /// 物品定义类型及其子类的脚本，以及各自的序列化布局。
    pub scripts: BTreeMap<ScriptKey, ScriptLayout>,
    /// 显示名组合字段；metadata 中找不到时为 `None`（全部按资源名取文本）。
    pub display: Option<DisplayFields>,
    /// 属性枚举常量名。
    pub stat_constants: Vec<String>,
    /// [`LABELLED_KINDS`] 中各枚举的常量名。
    pub enum_constants: BTreeMap<EnumKind, Vec<String>>,
    /// Steam 物品定义编号字段。
    pub steam: SteamFields,
    /// 图标引用字段名（如 `Icon`）。
    pub icon_field: Option<String>,
    /// 细分类识别字段。
    pub category: CategoryFields,
    /// 品质颜色配置脚本（结构化匹配 `ScriptableObject` 子类）。
    pub rarity_colors: Option<RarityColorConfig>,
    /// `FishCatchEntry` 等带 `Fish` 字段的引用类，用于标记鱼类（仅保留脚本键与字段名）。
    pub fish_refs: Vec<(ScriptKey, ScriptLayout, String)>,
}

/// 物品定义上的 Steam 字段名；metadata 中没有或类型不符的字段为 `None`。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SteamFields {
    /// 普通版本的编号（`int`）。
    pub item_def: Option<String>,
    /// 黑雾版本的编号（`int`）。
    pub black_mist: Option<String>,
    /// 停用标志（`bool`）。
    pub retired: Option<String>,
}

impl SteamFields {
    fn from_fields(fields: &[crate::FieldInfo]) -> Self {
        let find = |name: &str, type_name: &str| {
            fields
                .iter()
                .find(|f| f.name == name && f.type_name == type_name && !f.is_static && !f.is_const)
                .map(|f| f.name.clone())
        };
        Self {
            item_def: find(STEAM_ITEM_DEF_FIELD, INT32),
            black_mist: find(BLACK_MIST_STEAM_ITEM_DEF_FIELD, INT32),
            retired: find(STEAM_RETIRED_FIELD, BOOLEAN),
        }
    }

    /// 从一个定义的托管字段数据读取编号。布局中有字段却无法定位时返回 `Err(())`。
    fn read(&self, layout: &ScriptLayout, data: &[u8]) -> Result<SteamItemDefs, ()> {
        fn present<'a>(layout: &ScriptLayout, field: &'a Option<String>) -> Option<&'a str> {
            field.as_deref().filter(|f| layout.has_field(f))
        }
        let id = |field: &Option<String>| match present(layout, field) {
            Some(name) => layout
                .read_i32(name, data)
                .map(|v| u32::try_from(v).ok().filter(|&v| v > 0))
                .ok_or(()),
            None => Ok(None),
        };
        let retired = match present(layout, &self.retired) {
            Some(name) => layout.read_bool(name, data).ok_or(())?,
            None => false,
        };
        Ok(SteamItemDefs {
            normal: id(&self.item_def)?,
            black_mist: id(&self.black_mist)?,
            retired,
        })
    }
}

/// 除属性外需要显示名的枚举种类。
pub const LABELLED_KINDS: [EnumKind; 3] =
    [EnumKind::Rarity, EnumKind::ItemType, EnumKind::EquipSlot];

/// 物品定义类型及其全部子类的类型索引，以脚本键索引。
fn definition_scripts(
    model: &GameModel,
    definition: u32,
) -> Result<BTreeMap<ScriptKey, u32>, GameError> {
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
    let mut out = BTreeMap::new();
    for info in &infos {
        let mut current = Some(info);
        for _ in 0..MAX_TYPE_DEPTH {
            let Some(t) = current else { break };
            if t.full_name == root.full_name {
                let image = info.image.clone().unwrap_or_default();
                let assembly = image.strip_suffix(".dll").unwrap_or(&image).to_owned();
                out.insert(
                    (info.name.clone(), info.namespace.clone(), assembly),
                    info.index,
                );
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

/// 在物品定义类型上找显示名组合字段：效果枚举（含“解锁随从”常量）、引用 `UnityEngine.Object`
/// 派生类型的随从字段、类型为物品定义自身的远古原型字段。缺任何一个时为 `None`。
fn display_fields(model: &GameModel, definition: u32) -> Result<Option<DisplayFields>, GameError> {
    let fields = model.fields(definition)?;
    let field = |name: &str| {
        fields
            .iter()
            .find(|f| f.name == name && !f.is_static && !f.is_const)
    };
    let (Some(effect), Some(target), Some(ancient)) = (
        field(EFFECT_FIELD),
        field(SLAVE_FIELD),
        field(ANCIENT_FIELD),
    ) else {
        return Ok(None);
    };
    let Ok(constants) = field_enum_constants(model, LogicalKey::ItemDefinition, effect) else {
        return Ok(None);
    };
    let Some(unlock_value) = constants
        .iter()
        .find(|(n, _)| n == UNLOCK_EFFECT)
        .and_then(|(_, v)| i32::try_from(*v).ok())
    else {
        return Ok(None);
    };
    let target_def = model.type_definition_of(&model.il2cpp_type(target.type_index)?)?;
    let ancient_def = model.type_definition_of(&model.il2cpp_type(ancient.type_index)?)?;
    let target_ok = match target_def {
        Some(def) => derives_unity_object(model, def)?,
        None => false,
    };
    if !target_ok || ancient_def != Some(definition) {
        return Ok(None);
    }
    Ok(Some(DisplayFields {
        effect: effect.name.clone(),
        unlock_value,
        unlock_target: target.name.clone(),
        ancient_of: ancient.name.clone(),
    }))
}

/// 结构化识别品质颜色配置 `ScriptableObject`：同时拥有全部 `Rarity<常量名>`
/// 的 `UnityEngine.Color` 实例字段（可选含 `BlackMistColor`），不写死类名或偏移。
fn find_rarity_color_config(
    model: &GameModel,
    rarity_constants: &[String],
) -> Result<Option<RarityColorConfig>, GameError> {
    if rarity_constants.len() < 3 {
        return Ok(None);
    }
    for index in 0..model.type_count() {
        let Ok(info) = model.type_info(index) else {
            continue;
        };
        if info.is_enum || info.is_value_type || info.is_interface || info.is_generic {
            continue;
        }
        let Ok(fields) = model.fields(index) else {
            continue;
        };
        let mut color_fields: Vec<(String, String)> = Vec::new();
        let mut matched_all = true;
        for constant in rarity_constants {
            let expected = format!("{RARITY_FIELD_PREFIX}{constant}");
            if fields.iter().any(|f| {
                !f.is_static && !f.is_const && f.name == expected && f.type_name == UNITY_COLOR_TYPE
            }) {
                color_fields.push((constant.clone(), expected));
            } else {
                matched_all = false;
                break;
            }
        }
        if !matched_all {
            continue;
        }
        if fields.iter().any(|f| {
            !f.is_static
                && !f.is_const
                && f.name == BLACK_MIST_COLOR_FIELD
                && f.type_name == UNITY_COLOR_TYPE
        }) {
            color_fields.push((
                BLACK_MIST_COLOR_KEY.to_owned(),
                BLACK_MIST_COLOR_FIELD.to_owned(),
            ));
        }
        let image = info.image.unwrap_or_default();
        let assembly = image.strip_suffix(".dll").unwrap_or(&image).to_owned();
        let script = (info.name, info.namespace, assembly);
        let layout = script_layout(model, index)?;
        return Ok(Some(RarityColorConfig {
            script,
            layout,
            fields: color_fields,
        }));
    }
    Ok(None)
}

/// 将 `UnityEngine.Color`（RGBA 浮点）转为 `#rrggbb`；任一分量非有限或越出 `[0.0, 1.0]` 返回 `None`。
pub fn color_to_hex(rgba: [f32; 4]) -> Option<String> {
    if !rgba
        .iter()
        .all(|c| c.is_finite() && (0.0..=1.0).contains(c))
    {
        return None;
    }
    let byte = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
    Some(format!(
        "#{:02x}{:02x}{:02x}",
        byte(rgba[0]),
        byte(rgba[1]),
        byte(rgba[2])
    ))
}

impl CatalogInputs {
    /// 从 metadata 与识别结果推导。
    pub fn from_model(
        model: &GameModel,
        logical: &LogicalTypes,
        enums: &EnumCatalog,
    ) -> Result<Self, GameError> {
        let definition = logical
            .get(LogicalKey::ItemDefinition)
            .ok_or_else(|| catalog_error("识别结果中缺少物品定义类型"))?;
        let mut scripts = BTreeMap::new();
        for (key, index) in definition_scripts(model, definition)? {
            scripts.insert(key, script_layout(model, index)?);
        }
        let stat_constants: Vec<String> = enums
            .constants(EnumKind::Stat)
            .iter()
            .map(|(n, _)| n.clone())
            .collect();
        if stat_constants.is_empty() {
            return Err(catalog_error("枚举目录中缺少属性枚举"));
        }
        let enum_constants: BTreeMap<EnumKind, Vec<String>> = LABELLED_KINDS
            .iter()
            .map(|&kind| {
                let names = enums.constants(kind).iter().map(|(n, _)| n.clone());
                (kind, names.collect())
            })
            .collect();
        let def_fields = model.fields(definition)?;
        let item_type_field = def_fields
            .iter()
            .find(|f| f.name == TYPE_FIELD && !f.is_static && !f.is_const)
            .map(|f| f.name.clone());
        let item_type_names = enums
            .constants(EnumKind::ItemType)
            .iter()
            .filter_map(|(name, value)| i32::try_from(*value).ok().map(|v| (v, name.clone())))
            .collect();
        let (effect, effect_names) = def_fields
            .iter()
            .find(|f| f.name == EFFECT_FIELD && !f.is_static && !f.is_const)
            .and_then(|f| {
                let constants = field_enum_constants(model, LogicalKey::ItemDefinition, f).ok()?;
                let map = constants
                    .into_iter()
                    .filter_map(|(n, v)| i32::try_from(v).ok().map(|i| (i, n)))
                    .collect();
                Some((Some(f.name.clone()), map))
            })
            .unwrap_or((None, BTreeMap::new()));
        let icon_field = def_fields
            .iter()
            .find(|f| {
                f.name == ICON_FIELD
                    && !f.is_static
                    && !f.is_const
                    && f.type_name == "UnityEngine.Sprite"
            })
            .map(|f| f.name.clone());
        let rarity_colors = enum_constants
            .get(&EnumKind::Rarity)
            .map(|names| find_rarity_color_config(model, names))
            .transpose()?
            .flatten();
        Ok(Self {
            scripts,
            display: display_fields(model, definition)?,
            stat_constants,
            enum_constants,
            steam: SteamFields::from_fields(&def_fields),
            icon_field,
            category: CategoryFields {
                item_type: item_type_field,
                item_type_names,
                effect,
                effect_names,
            },
            rarity_colors,
            fish_refs: Vec::new(),
        })
    }
}

fn file_key(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// 物品定义的显示名来源。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Link {
    /// 普通定义：按资源名取文本。
    Plain,
    /// 解锁随从：随从资源名。
    Unlock(String),
    /// 远古版本：原型的资源名。
    Ancient(String),
}

struct FoundDefinition {
    asset: String,
    file: String,
    path_id: i64,
    script: ScriptKey,
    fields: Vec<u8>,
}

/// 引用所在的（文件名、path ID）；空引用或外部文件不存在时为 `None`。
fn resolve(
    files: &BTreeMap<String, SerializedFile>,
    file: &str,
    pptr: PPtr,
) -> Option<(String, i64)> {
    if pptr.path_id == 0 {
        return None;
    }
    let target = if pptr.file_id == 0 {
        file.to_owned()
    } else {
        files
            .get(file)?
            .external(pptr.file_id)?
            .file_name()
            .to_ascii_lowercase()
    };
    files.get(&target)?.object(pptr.path_id)?;
    Some((target, pptr.path_id))
}

fn link_of(
    files: &BTreeMap<String, SerializedFile>,
    by_location: &HashMap<(String, i64), String>,
    layout: &ScriptLayout,
    display: &DisplayFields,
    found: &FoundDefinition,
) -> Option<Link> {
    let data = &found.fields;
    let effect = layout.read_i32(&display.effect, data)?;
    if effect == display.unlock_value {
        let pptr = layout.read_pptr(&display.unlock_target, data)?;
        if let Some((file, path_id)) = resolve(files, &found.file, pptr) {
            let target = files.get(&file)?;
            let object = target.object(path_id)?;
            if object.class_id != CLASS_MONO_BEHAVIOUR {
                return None;
            }
            let name = target.mono_behaviour(object).ok()?.name;
            return Some(Link::Unlock(name));
        }
    }
    let pptr = layout.read_pptr(&display.ancient_of, data)?;
    Some(match resolve(files, &found.file, pptr) {
        Some(location) => Link::Ancient(by_location.get(&location)?.clone()),
        None => Link::Plain,
    })
}

struct Namer<'a> {
    table: &'a LocalizationTable,
    links: &'a BTreeMap<String, Link>,
}

impl Namer<'_> {
    /// 按游戏规则得到某种语言的显示名。
    fn display(&self, asset: &str, language: &str, depth: usize) -> String {
        match self.links.get(asset) {
            Some(Link::Unlock(target)) if self.table.contains(SLAVE_KEY) => self
                .table
                .localize(SLAVE_KEY, language)
                .replace(SLAVE_PLACEHOLDER, &self.table.localize(target, language)),
            Some(Link::Ancient(base)) if depth < MAX_NAME_DEPTH && base != asset => format!(
                "{}{ANCIENT_OPEN}{}{ANCIENT_CLOSE}",
                self.display(base, language, depth + 1),
                self.table.localize(ANCIENT_KEY, language)
            ),
            _ => self.table.localize(asset, language),
        }
    }

    /// 组合规则适用时各语言的显示名；不适用时为 `None`。
    fn composed(&self, asset: &str) -> Option<LocalizedText> {
        let key = match self.links.get(asset)? {
            Link::Plain => return None,
            Link::Unlock(_) => SLAVE_KEY,
            Link::Ancient(_) => ANCIENT_KEY,
        };
        if !self.table.contains(key) {
            return None;
        }
        Some(
            self.table
                .languages()
                .iter()
                .map(|l| (l.clone(), self.display(asset, l, 0)))
                .filter(|(_, t)| !t.is_empty())
                .collect(),
        )
    }
}

/// 枚举常量的显示名：键形如“前缀 + 常量名”，前缀由 [`derive_prefix`] 选取；
/// 匹配的常量少于 `min_hits` 个时视为没有对应的键。
fn constant_labels(
    table: &LocalizationTable,
    constants: &[String],
    min_hits: usize,
) -> BTreeMap<String, LocalizedText> {
    let set: BTreeSet<&str> = constants.iter().map(String::as_str).collect();
    let mut out = BTreeMap::new();
    let Some((prefix, hits)) = derive_prefix(table.keys(), &set) else {
        return out;
    };
    if hits < min_hits {
        return out;
    }
    for name in set {
        if let Some(text) = table
            .text(&format!("{prefix}{name}"))
            .filter(|t| !t.is_empty())
        {
            out.insert(name.to_owned(), text);
        }
    }
    out
}

/// 从资源目录建立物品目录。CSV 本地化表缺失且给出了 `fallback` 时，用它提供的表。
pub fn build_from_files(
    data_dir: &Path,
    inputs: &CatalogInputs,
    fallback: Option<&dyn Fn() -> Result<LocalizationTable, GameError>>,
) -> Result<CatalogBuild, GameError> {
    let mut files = BTreeMap::new();
    for path in serialized_file_paths(data_dir)? {
        files.insert(file_key(&path), SerializedFile::open(&path)?);
    }
    if files.is_empty() {
        return Err(catalog_error(format!(
            "{} 中没有资源文件",
            data_dir.display()
        )));
    }

    let mut scripts: HashMap<(String, i64), ScriptKey> = HashMap::new();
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
                    let key = (script.class_name, script.namespace, assembly);
                    if inputs.scripts.contains_key(&key) {
                        scripts.insert((name.clone(), object.path_id), key);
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
    let mut fallback_table = false;
    if table.sheets() == 0 {
        match fallback {
            Some(read) => {
                table = read()?;
                fallback_table = true;
            }
            None => return Err(catalog_error("资源文件中没有本地化表")),
        }
    }
    if table.is_empty() {
        return Err(catalog_error("本地化表没有任何键"));
    }

    let mut found = Vec::new();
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
            if let Some(key) = scripts.get(&(target, script.path_id)) {
                let behaviour = file.mono_behaviour(object)?;
                found.push(FoundDefinition {
                    asset: behaviour.name,
                    file: name.clone(),
                    path_id: object.path_id,
                    script: key.clone(),
                    fields: behaviour.fields,
                });
            }
        }
    }
    if found.is_empty() {
        return Err(catalog_error("资源文件中没有物品定义对象"));
    }

    let mut stats = CatalogStats {
        files: files.len(),
        sheets: table.sheets(),
        fallback_table,
        keys: table.rows.len(),
        duplicate_keys: table.duplicates,
        ..CatalogStats::default()
    };
    let mut locations = BTreeMap::new();
    let mut unique = Vec::new();
    for definition in &found {
        if locations.contains_key(&definition.asset) {
            stats.duplicate_definitions += 1;
            continue;
        }
        locations.insert(
            definition.asset.clone(),
            (definition.file.clone(), definition.path_id),
        );
        unique.push(definition);
    }
    let by_location: HashMap<(String, i64), String> = found
        .iter()
        .map(|d| ((d.file.clone(), d.path_id), d.asset.clone()))
        .collect();

    let mut links = BTreeMap::new();
    for definition in &unique {
        let link = match (&inputs.display, inputs.scripts.get(&definition.script)) {
            (Some(display), Some(layout)) => {
                match link_of(&files, &by_location, layout, display, definition) {
                    Some(link) => link,
                    None => {
                        stats.unresolved_links += 1;
                        Link::Plain
                    }
                }
            }
            _ => Link::Plain,
        };
        links.insert(definition.asset.clone(), link);
    }

    let namer = Namer {
        table: &table,
        links: &links,
    };
    let mut definitions = BTreeMap::new();
    for definition in &unique {
        let asset = &definition.asset;
        let names = match namer.composed(asset) {
            Some(names) => {
                match links.get(asset) {
                    Some(Link::Unlock(_)) => stats.composed_unlock += 1,
                    _ => stats.composed_ancient += 1,
                }
                names
            }
            None => table.text(asset).unwrap_or_default(),
        };
        if !names.is_empty() {
            stats.named += 1;
        }
        definitions.insert(asset.clone(), names);
    }
    stats.definitions = definitions.len();

    let mut steam_item_defs = BTreeMap::new();
    for definition in &unique {
        let Some(layout) = inputs.scripts.get(&definition.script) else {
            continue;
        };
        match inputs.steam.read(layout, &definition.fields) {
            Ok(ids) if ids.normal.is_some() || ids.black_mist.is_some() => {
                stats.steam_ids += 1;
                steam_item_defs.insert(definition.asset.clone(), ids);
            }
            Ok(_) => {}
            Err(()) => stats.unresolved_steam_ids += 1,
        }
    }

    let stat_names = constant_labels(&table, &inputs.stat_constants, 1);
    let mut enum_labels = BTreeMap::new();
    for (kind, constants) in &inputs.enum_constants {
        // 常量少的枚举容易被巧合的键匹配，因此要求至少一半常量有键。
        let labels = constant_labels(&table, constants, constants.len().div_ceil(2).max(1));
        if !labels.is_empty() {
            enum_labels.insert(*kind, labels);
        }
    }

    let mut item_categories = BTreeMap::new();
    let mut fish_assets: BTreeSet<String> = BTreeSet::new();
    for (script_key, layout, field_name) in &inputs.fish_refs {
        let Some((sf_name, pid)) = scripts
            .iter()
            .find(|(_, k)| *k == script_key)
            .map(|(loc, _)| loc.clone())
        else {
            continue;
        };
        let _ = (sf_name, pid, layout, field_name, &mut fish_assets);
    }
    let _ = FISH_CATCH_ENTRY_FIELD;

    for definition in &unique {
        let Some(layout) = inputs.scripts.get(&definition.script) else {
            continue;
        };
        let item_type_name = inputs
            .category
            .item_type
            .as_deref()
            .and_then(|field| layout.read_i32(field, &definition.fields))
            .and_then(|v| inputs.category.item_type_names.get(&v))
            .map(String::as_str);
        let effect_name = inputs
            .category
            .effect
            .as_deref()
            .and_then(|field| layout.read_i32(field, &definition.fields))
            .and_then(|v| inputs.category.effect_names.get(&v))
            .map(String::as_str);
        let category = classify_item(
            item_type_name,
            effect_name,
            fish_assets.contains(&definition.asset),
        );
        if category != ItemCategory::Other {
            item_categories.insert(definition.asset.clone(), category);
        }
    }

    let mut rarity_colors = BTreeMap::new();
    if let Some(config) = &inputs.rarity_colors {
        let mut color_script_locs = HashMap::new();
        for (name, file) in &files {
            for object in file
                .objects
                .iter()
                .filter(|o| o.class_id == CLASS_MONO_SCRIPT)
            {
                if let Ok(script) = file.mono_script(object) {
                    let assembly = script
                        .assembly
                        .strip_suffix(".dll")
                        .unwrap_or(&script.assembly)
                        .to_owned();
                    let key = (script.class_name, script.namespace, assembly);
                    if key == config.script {
                        color_script_locs.insert((name.clone(), object.path_id), key);
                    }
                }
            }
        }
        'colors: for (name, file) in &files {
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
                if !color_script_locs.contains_key(&(target, script.path_id)) {
                    continue;
                }
                if let Ok(behaviour) = file.mono_behaviour(object) {
                    for (key, field_name) in &config.fields {
                        if let Some(hex) = config
                            .layout
                            .read_color(field_name, &behaviour.fields)
                            .and_then(color_to_hex)
                        {
                            rarity_colors.insert(key.clone(), hex);
                        }
                    }
                    if !rarity_colors.is_empty() {
                        break 'colors;
                    }
                }
            }
        }
    }

    let ui_texts = UI_TEXT_KEYS
        .iter()
        .filter_map(|key| {
            let text = table.text(key)?;
            (!text.is_empty()).then(|| ((*key).to_owned(), text))
        })
        .collect();

    Ok(CatalogBuild {
        catalog: ItemCatalog {
            languages: table.languages().to_vec(),
            definitions,
            stat_names,
            enum_labels,
            steam_item_defs,
            ui_texts,
            rarity_colors,
            item_categories,
            source: CatalogSource::default(),
        },
        stats,
        locations,
    })
}

/// 依据 `ItemType` 常量名、`ItemEffect` 常量名与是否为鱼类判定物品细分类。
pub fn classify_item(item_type: Option<&str>, effect: Option<&str>, is_fish: bool) -> ItemCategory {
    if is_fish {
        return ItemCategory::Fish;
    }
    match item_type {
        Some("Equipment") => return ItemCategory::Equipment,
        Some("RandomEquipment") => return ItemCategory::RandomEquipment,
        Some("Gem") => return ItemCategory::Gem,
        Some("Rune") => return ItemCategory::Rune,
        _ => {}
    }
    match effect {
        Some(EFFECT_OPEN_CHEST) => return ItemCategory::Chest,
        Some(UNLOCK_EFFECT) => return ItemCategory::Rein,
        Some(EFFECT_TEMP_BUFF) => return ItemCategory::Consumable,
        _ => {}
    }
    match item_type {
        Some("Consumable") => ItemCategory::Consumable,
        Some("Commodity") => ItemCategory::GoldBar,
        Some("Material") => ItemCategory::Material,
        _ => ItemCategory::Other,
    }
}

/// 从资源目录提取所有物品定义的图标到 `icon_cache_dir`（当来源指纹一致时跳过）。
pub fn extract_icons_from_files(
    data_dir: &Path,
    inputs: &CatalogInputs,
    source: &CatalogSource,
    icon_cache_dir: &Path,
) -> Result<crate::icons::IconExtractStats, GameError> {
    if crate::icons::read_icon_index(icon_cache_dir, source).is_some() {
        return Ok(crate::icons::IconExtractStats::default());
    }
    let mut files = BTreeMap::new();
    for path in serialized_file_paths(data_dir)? {
        files.insert(file_key(&path), SerializedFile::open(&path)?);
    }
    let icon_field = inputs.icon_field.as_deref().unwrap_or(ICON_FIELD);
    let mut scripts: HashMap<(String, i64), ScriptKey> = HashMap::new();
    for (name, file) in &files {
        for object in file
            .objects
            .iter()
            .filter(|o| o.class_id == CLASS_MONO_SCRIPT)
        {
            let script = file.mono_script(object)?;
            let assembly = script
                .assembly
                .strip_suffix(".dll")
                .unwrap_or(&script.assembly)
                .to_owned();
            let key = (script.class_name, script.namespace, assembly);
            if inputs.scripts.contains_key(&key) {
                scripts.insert((name.clone(), object.path_id), key);
            }
        }
    }
    let mut icon_refs: BTreeMap<String, (String, PPtr)> = BTreeMap::new();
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
            let Some(key) = scripts.get(&(target, script.path_id)) else {
                continue;
            };
            let Some(layout) = inputs.scripts.get(key) else {
                continue;
            };
            let Ok(behaviour) = file.mono_behaviour(object) else {
                continue;
            };
            if icon_refs.contains_key(&behaviour.name) {
                continue;
            }
            if let Some(pptr) = layout.read_pptr(icon_field, &behaviour.fields)
                && !pptr.is_null()
            {
                icon_refs.insert(behaviour.name, (name.clone(), pptr));
            }
        }
    }
    crate::icons::extract_item_icons(data_dir, &files, &icon_refs, source, icon_cache_dir)
}

/// 从游戏资源文件建立物品目录（不读缓存、不填来源指纹）。
pub fn build_item_catalog(
    install: &GameInstall,
    model: &GameModel,
    logical: &LogicalTypes,
    enums: &EnumCatalog,
) -> Result<CatalogBuild, GameError> {
    let inputs = CatalogInputs::from_model(model, logical, enums)?;
    build_from_files(&install.root.join(DATA_DIR), &inputs, None)
}

fn stamp(root: &Path, path: &Path) -> Result<FileStamp, GameError> {
    let meta = std::fs::metadata(path).map_err(io_error(path))?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
    let relative = path.strip_prefix(root).unwrap_or(path);
    let path = relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    Ok(FileStamp {
        path,
        size: meta.len(),
        modified,
    })
}

/// 构建来源指纹：资源文件、`GameAssembly.dll` 与 `global-metadata.dat` 的相对路径、大小、
/// 修改时间，`global-metadata.dat` 的 SHA-256，以及 Steam 构建号（若有）。
pub fn catalog_source(install: &GameInstall) -> Result<CatalogSource, GameError> {
    let mut paths = serialized_file_paths(&install.root.join(DATA_DIR))?;
    paths.push(install.game_assembly.clone());
    paths.push(install.global_metadata.clone());
    let mut files = paths
        .iter()
        .map(|p| stamp(&install.root, p))
        .collect::<Result<Vec<_>, _>>()?;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(CatalogSource {
        game_build: steam_build_id(&install.root),
        metadata_sha256: sha256_file(&install.global_metadata)?,
        files,
    })
}

/// 读取缓存。文件不存在、损坏、schema 不符或来源指纹与 `source` 不同时返回 `None`。
pub fn read_cache(path: &Path, source: &CatalogSource) -> Option<ItemCatalog> {
    let size = std::fs::metadata(path).ok()?.len();
    if size > MAX_CACHE_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    if value.get("schema").and_then(serde_json::Value::as_u64) != Some(CACHE_SCHEMA) {
        return None;
    }
    let catalog: ItemCatalog = serde_json::from_value(value).ok()?;
    (catalog.source == *source).then_some(catalog)
}

/// 写入缓存：先写同目录的临时文件，再替换目标文件。
pub fn write_cache(path: &Path, catalog: &ItemCatalog) -> Result<(), GameError> {
    let fail = |source| GameError::CacheWrite {
        path: path.to_path_buf(),
        source,
    };
    let mut value = serde_json::to_value(catalog)
        .map_err(|e| fail(std::io::Error::new(std::io::ErrorKind::InvalidData, e)))?;
    if let Some(object) = value.as_object_mut() {
        object.insert("schema".to_owned(), CACHE_SCHEMA.into());
    }
    let bytes = serde_json::to_vec(&value)
        .map_err(|e| fail(std::io::Error::new(std::io::ErrorKind::InvalidData, e)))?;
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let mut temp = path.as_os_str().to_owned();
    temp.push(format!(".tmp-{}", std::process::id()));
    let temp = PathBuf::from(temp);
    std::fs::write(&temp, bytes).map_err(fail)?;
    if let Err(err) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(fail(err));
    }
    Ok(())
}

/// [`load_or_build`] 的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogLoad {
    /// 物品目录（含来源指纹）。
    pub catalog: ItemCatalog,
    /// 是否来自缓存。
    pub from_cache: bool,
    /// 重建后写缓存失败的原因（不影响目录本身）。
    pub cache_error: Option<String>,
}

/// 来源指纹与缓存一致时直接使用缓存；否则调用 `build` 重建、填写指纹并写回缓存。
pub fn load_or_build(
    install: &GameInstall,
    cache: Option<&Path>,
    build: impl FnOnce() -> Result<ItemCatalog, GameError>,
) -> Result<CatalogLoad, GameError> {
    let source = catalog_source(install)?;
    if let Some(catalog) = cache.and_then(|p| read_cache(p, &source)) {
        return Ok(CatalogLoad {
            catalog,
            from_cache: true,
            cache_error: None,
        });
    }
    let mut catalog = build()?;
    catalog.source = source;
    let cache_error = cache
        .and_then(|p| write_cache(p, &catalog).err())
        .map(|e| e.to_string());
    Ok(CatalogLoad {
        catalog,
        from_cache: false,
        cache_error,
    })
}

#[cfg(test)]
mod tests;
