//! M5b 物品目录预研探针（`docs/catalog-spike.md`）：在本机游戏上统计物品目录的覆盖情况。
//!
//! ```text
//! cargo run -p deskrawl-game --example catalog_probe -- [--game <游戏目录>] [--pid <PID>]
//!     [--no-live] [--samples <N>]
//! ```
//!
//! - 文件路线：解析资源文件，输出物品定义数、有显示名的数量、语言、属性名覆盖，并抽样打印。
//! - 内存路线（游戏运行且未给出 `--no-live` 时）：只读连接游戏，读取存档系统中
//!   `Dictionary<string, 物品定义>` 与本地化管理器中 `Dictionary<string, Dictionary<string, string>>`
//!   这两个托管字典，统计快照中的物品有多少能得到资源名与显示名，并与文件路线交叉核对。
//!
//! 输出中的游戏文本只打印到控制台，不写入任何文件。

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::process::ExitCode;

use deskrawl_core::ItemCatalog;
use deskrawl_game::assets::{CLASS_MONO_BEHAVIOUR, SerializedFile};
use deskrawl_game::il2cpp::{RuntimeOffsets, read_class, type_info_usage};
use deskrawl_game::item_catalog::{
    CatalogBuild, CatalogInputs, DATA_DIR, build_item_catalog, serialized_file_paths,
};
use deskrawl_game::model::FieldInfo;
use deskrawl_game::process::{find_game_process, read_bytes, read_u32, read_u64};
use deskrawl_game::script_layout::FieldShape;
use deskrawl_game::{
    GameConnection, GameInstall, GameModel, GameProcess, LogicalKey, LogicalTypes, enum_catalog,
    identify,
};

type Error = Box<dyn std::error::Error>;

const USAGE: &str =
    "用法：catalog_probe [--game <游戏目录>] [--pid <PID>] [--no-live] [--samples <N>]";
const CHINESE: &str = "Chinese (Simplified)";
const ENGLISH: &str = "English";
const FIELD_PUBLIC: u16 = 0x0006;
const FIELD_ACCESS_MASK: u16 = 0x0007;
const FIELD_INIT_ONLY: u16 = 0x0020;
const FIELD_NOT_SERIALIZED: u16 = 0x0080;
const TYPE_SERIALIZABLE: u32 = 0x2000;
const MAX_STRING_CHARS: u32 = 4096;
const MAX_ENTRIES: u64 = 1_000_000;

struct Args {
    game: Option<PathBuf>,
    pid: Option<u32>,
    live: bool,
    samples: usize,
}

fn parse_args() -> Result<Args, String> {
    let mut parsed = Args {
        game: None,
        pid: None,
        live: true,
        samples: 10,
    };
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--game") => {
                parsed.game = Some(PathBuf::from(args.next().ok_or("--game 缺少参数")?));
            }
            Some("--pid") => {
                let v = args.next().ok_or("--pid 缺少参数")?;
                parsed.pid = Some(
                    v.to_str()
                        .and_then(|v| v.parse().ok())
                        .ok_or("--pid 需要整数")?,
                );
            }
            Some("--samples") => {
                let v = args.next().ok_or("--samples 缺少参数")?;
                parsed.samples = v
                    .to_str()
                    .and_then(|v| v.parse().ok())
                    .ok_or("--samples 需要整数")?;
            }
            Some("--no-live") => parsed.live = false,
            _ => return Err(format!("无法识别的参数：{}", arg.to_string_lossy())),
        }
    }
    Ok(parsed)
}

fn name_in(catalog: &ItemCatalog, asset: &str, language: &str) -> String {
    catalog
        .definitions
        .get(asset)
        .and_then(|d| d.get(language))
        .cloned()
        .unwrap_or_else(|| "（无）".to_owned())
}

fn report_files(install: &GameInstall) -> Result<(), Error> {
    println!("== 资源文件 ==");
    for path in serialized_file_paths(&install.root.join(DATA_DIR))? {
        let file = SerializedFile::open(&path)?;
        let behaviours = file
            .objects
            .iter()
            .filter(|o| o.class_id == CLASS_MONO_BEHAVIOUR)
            .count();
        println!(
            "{}：格式版本 {}，Unity {}，平台 {}，类型树 {}，对象 {}（MonoBehaviour {}），外部文件 {}",
            path.file_name().and_then(|n| n.to_str()).unwrap_or("?"),
            file.version,
            file.unity_version,
            file.target_platform,
            if file.has_type_tree {
                "有"
            } else {
                "无（已裁剪）"
            },
            file.objects.len(),
            behaviours,
            file.externals.len()
        );
    }
    Ok(())
}

fn report_catalog(build: &CatalogBuild, stat_constants: &[(String, i64)], samples: usize) {
    let catalog = &build.catalog;
    let enums_stat = stat_constants.len();
    println!("\n== 文件路线：物品目录 ==");
    let s = &build.stats;
    println!(
        "资源文件 {}，本地化表 {}，键 {}（跨表重复 {}）",
        s.files, s.sheets, s.keys, s.duplicate_keys
    );
    println!(
        "语言 {} 种：{}",
        catalog.languages.len(),
        catalog.languages.join("、")
    );
    println!(
        "默认语言 {:?}；组合显示名：解锁 {}，远古 {}；组合字段未解析 {}；备用表 {}",
        catalog.default_language(),
        s.composed_unlock,
        s.composed_ancient,
        s.unresolved_links,
        s.fallback_table
    );
    let total = catalog.definitions.len();
    let named = |language: &str| {
        catalog
            .definitions
            .values()
            .filter(|d| d.contains_key(language))
            .count()
    };
    let mut per_file: BTreeMap<&str, usize> = BTreeMap::new();
    for (file, _) in build.locations.values() {
        *per_file.entry(file.as_str()).or_default() += 1;
    }
    println!(
        "物品定义 {total}（资源名重复 {}），分布 {:?}",
        s.duplicate_definitions, per_file
    );
    println!(
        "有显示名：任一语言 {}，简体中文 {}，英文 {}",
        catalog
            .definitions
            .values()
            .filter(|d| !d.is_empty())
            .count(),
        named(CHINESE),
        named(ENGLISH)
    );
    println!(
        "属性枚举常量 {enums_stat}，有显示名 {}（简体中文 {}）",
        catalog.stat_names.len(),
        catalog
            .stat_names
            .values()
            .filter(|t| t.contains_key(CHINESE))
            .count()
    );
    let unnamed_stats: Vec<&str> = stat_constants
        .iter()
        .map(|(n, _)| n.as_str())
        .filter(|n| !catalog.stat_names.contains_key(*n))
        .collect();
    println!("无显示名的属性常量：{}", unnamed_stats.join("、"));
    let missing: Vec<&str> = catalog
        .definitions
        .iter()
        .filter(|(_, d)| d.is_empty())
        .map(|(k, _)| k.as_str())
        .take(samples)
        .collect();
    println!(
        "无显示名的物品（前 {}）：{}",
        missing.len(),
        missing.join("、")
    );
    for (asset, d) in catalog.definitions.iter().take(samples) {
        let (file, path_id) = build.locations.get(asset).cloned().unwrap_or_default();
        println!(
            "  {asset}（{file}:{path_id}）→ {} / {}",
            d.get(CHINESE).map_or("（无）", String::as_str),
            d.get(ENGLISH).map_or("（无）", String::as_str)
        );
    }
    for (stat, t) in catalog.stat_names.iter().take(samples) {
        println!(
            "  属性 {stat} → {} / {}",
            t.get(CHINESE).map_or("（无）", String::as_str),
            t.get(ENGLISH).map_or("（无）", String::as_str)
        );
    }
}

/// 物品定义各实例字段是否满足 Unity 序列化条件（公开、非只读、非 NonSerialized），
/// 以及字段类型是否为 `[Serializable]`，作为“能否由 metadata 推导序列化布局”的证据。
fn report_layout(model: &GameModel, definition: u32) -> Result<(), Error> {
    println!("\n== 物品定义字段的序列化条件（metadata） ==");
    let mut public = 0;
    let mut other = Vec::new();
    let mut custom_types = Vec::new();
    for field in model.fields(definition)? {
        if field.is_static || field.is_const {
            continue;
        }
        let ty = model.il2cpp_type(field.type_index)?;
        let access = ty.attrs & FIELD_ACCESS_MASK;
        if access == FIELD_PUBLIC && ty.attrs & (FIELD_INIT_ONLY | FIELD_NOT_SERIALIZED) == 0 {
            public += 1;
        } else {
            other.push(format!("{}(attrs=0x{:X})", field.name, ty.attrs));
        }
        let element = model.element_type(&ty)?.unwrap_or(ty);
        if let Some(def) = model.type_definition_of(&element)? {
            let td = model.metadata().type_definition(def)?;
            let info = model.type_info(def)?;
            if !td.is_enum() && info.image.as_deref() == Some("Assembly-CSharp.dll") {
                custom_types.push(format!(
                    "{}{}",
                    info.full_name,
                    if td.flags & TYPE_SERIALIZABLE != 0 {
                        "[Serializable]"
                    } else {
                        ""
                    }
                ));
            }
        }
    }
    println!(
        "公开且可序列化的实例字段 {public}，其他 {}：{}",
        other.len(),
        other.join("、")
    );
    custom_types.sort();
    custom_types.dedup();
    println!("引用的游戏自定义类型：{}", custom_types.join("、"));
    Ok(())
}

/// 由 metadata 推导的各物品定义脚本的序列化布局（`?` 表示形状无法推导）。
fn report_script_layouts(inputs: &CatalogInputs) {
    println!("\n== 物品定义脚本的序列化布局（metadata 推导） ==");
    println!("显示名组合字段：{:?}", inputs.display);
    for ((class, _, _), layout) in &inputs.scripts {
        let fields: Vec<String> = layout
            .fields
            .iter()
            .map(|(name, shape)| match shape {
                Some(FieldShape::Fixed(n)) => format!("{name}:{n}"),
                Some(FieldShape::Array(n)) => format!("{name}:[{n}]"),
                None => format!("{name}:?"),
            })
            .collect();
        println!("{class}：{}", fields.join(" "));
    }
}

/// 资源文件中物品定义托管字段开头的“图标引用、类型、品质”（按 Unity 序列化规则：PPtr 为
/// 4 字节文件序号加 8 字节 path ID，枚举为 4 字节整数）。
fn file_leading_fields(
    install: &GameInstall,
    build: &CatalogBuild,
) -> Result<HashMap<String, (i32, i32)>, Error> {
    let mut files = HashMap::new();
    let mut out = HashMap::new();
    for (asset, (file_name, path_id)) in &build.locations {
        if !files.contains_key(file_name) {
            let path = install.root.join(DATA_DIR).join(file_name);
            files.insert(file_name.clone(), SerializedFile::open(&path)?);
        }
        let Some(file) = files.get(file_name) else {
            continue;
        };
        let Some(object) = file.object(*path_id) else {
            continue;
        };
        let behaviour = file.mono_behaviour(object)?;
        let int = |at: usize| -> Option<i32> {
            let b = behaviour.fields.get(at..at + 4)?;
            Some(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        };
        if let (Some(item_type), Some(rarity)) = (int(12), int(16)) {
            out.insert(asset.clone(), (item_type, rarity));
        }
    }
    Ok(out)
}

struct Live<'a> {
    process: &'a GameProcess,
    offsets: RuntimeOffsets,
}

impl Live<'_> {
    fn string(&self, object: u64) -> Result<String, Error> {
        let len = read_u32(self.process, object + self.offsets.string_length)?;
        if len > MAX_STRING_CHARS {
            return Err(format!("字符串长度 {len} 不合理").into());
        }
        let raw = read_bytes(
            self.process,
            object + self.offsets.string_chars,
            u64::from(len) * 2,
        )?;
        let wide: Vec<u16> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        Ok(String::from_utf16(&wide)?)
    }

    fn instance_offset(
        class: &deskrawl_game::il2cpp::RuntimeClass,
        names: &[&str],
    ) -> Result<u64, Error> {
        let field = names
            .iter()
            .find_map(|n| class.field(n))
            .ok_or_else(|| format!("{} 没有字段 {}", class.name, names.join("/")))?;
        Ok(u64::try_from(field.offset)?)
    }

    /// 读取 `Dictionary<K, V>`（K、V 为引用类型）的全部条目；布局取自运行时类的字段表。
    fn dictionary(&self, dict: u64) -> Result<Vec<(u64, u64)>, Error> {
        let o = &self.offsets;
        let class = read_class(
            self.process,
            o,
            read_u64(self.process, dict + o.object_class)?,
        )?;
        let entries_at = Self::instance_offset(&class, &["_entries", "entries"])?;
        let count_at = Self::instance_offset(&class, &["_count", "count"])?;
        let entries = read_u64(self.process, dict + entries_at)?;
        let count = u64::from(read_u32(self.process, dict + count_at)?);
        if entries == 0 || count == 0 {
            return Ok(Vec::new());
        }
        let array_class = read_class(
            self.process,
            o,
            read_u64(self.process, entries + o.object_class)?,
        )?;
        let entry = read_class(self.process, o, array_class.element_class)?;
        let key = Self::instance_offset(&entry, &["key"])? - 16;
        let value = Self::instance_offset(&entry, &["value"])? - 16;
        let stride = u64::from(array_class.element_size);
        let len = read_u64(self.process, entries + o.array_length)?;
        if count > len || len > MAX_ENTRIES || stride < key.max(value) + 8 {
            return Err("字典状态不合理".into());
        }
        let data = read_bytes(self.process, entries + o.array_data, count * stride)?;
        let word = |chunk: &[u8], at: u64| -> u64 {
            let at = at as usize;
            chunk
                .get(at..at + 8)
                .map(|b| u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
                .unwrap_or(0)
        };
        Ok(data
            .chunks_exact(stride as usize)
            .map(|c| (word(c, key), word(c, value)))
            .filter(|&(k, v)| k != 0 && v != 0)
            .collect())
    }
}

fn instance_fields(model: &GameModel, index: u32) -> Result<Vec<FieldInfo>, Error> {
    Ok(model
        .fields(index)?
        .into_iter()
        .filter(|f| !f.is_static && !f.is_const)
        .collect())
}

fn offset_of(
    fields: &[FieldInfo],
    pred: impl Fn(&FieldInfo) -> bool,
    what: &str,
) -> Result<u64, Error> {
    let found: Vec<&FieldInfo> = fields.iter().filter(|f| pred(f)).collect();
    match found.as_slice() {
        [f] => Ok(u64::try_from(f.offset.ok_or("字段没有偏移")?)?),
        _ => Err(format!("{what}：找到 {} 个候选字段", found.len()).into()),
    }
}

/// 按结构找出唯一的类型：`pred` 对类型的全部字段判断。
fn unique_type(
    model: &GameModel,
    what: &str,
    pred: impl Fn(&str, &[FieldInfo]) -> bool,
) -> Result<u32, Error> {
    let mut found = Vec::new();
    for index in 0..model.type_count() {
        let info = model.type_info(index)?;
        if info.is_generic || info.is_interface {
            continue;
        }
        let fields = model.fields(index)?;
        if pred(&info.full_name, &fields) {
            found.push((index, info.full_name));
        }
    }
    match found.as_slice() {
        [(index, name)] => {
            println!("{what}：{name}");
            Ok(*index)
        }
        _ => Err(format!(
            "{what}：找到 {} 个候选 {:?}",
            found.len(),
            found.iter().map(|(_, n)| n).collect::<Vec<_>>()
        )
        .into()),
    }
}

/// 类型信息引用槽的当前值（已被游戏初始化的类指针）。
fn class_from_slots(
    model: &GameModel,
    process: &GameProcess,
    base: u64,
    index: u32,
) -> Result<u64, Error> {
    let byval = model
        .metadata()
        .type_definition(index)?
        .byval_type
        .ok_or("类型没有 byval 类型")?;
    let wanted = type_info_usage(byval);
    let mut classes = Vec::new();
    for section in model
        .pe()
        .sections()
        .iter()
        .filter(|s| s.is_writable() && s.is_initialized_data())
    {
        let len = u64::from(section.raw_size.min(section.virtual_size));
        let data = model
            .pe()
            .read_rva(section.virtual_address, len, "数据节")?;
        for (i, chunk) in data.as_chunks::<8>().0.iter().enumerate() {
            if u64::from_le_bytes(*chunk) == wanted {
                let slot = base + u64::from(section.virtual_address) + 8 * i as u64;
                let value = read_u64(process, slot)?;
                if value != 0 && value & 1 == 0 && !classes.contains(&value) {
                    classes.push(value);
                }
            }
        }
    }
    match classes.as_slice() {
        [class] => Ok(*class),
        _ => Err(format!("类型信息引用槽给出 {} 个类指针", classes.len()).into()),
    }
}

fn static_singleton(
    model: &GameModel,
    live: &Live<'_>,
    base: u64,
    index: u32,
) -> Result<(u64, deskrawl_game::il2cpp::RuntimeClass), Error> {
    let info = model.type_info(index)?;
    let class = read_class(
        live.process,
        &live.offsets,
        class_from_slots(model, live.process, base, index)?,
    )?;
    if class.name != info.name || class.namespace != info.namespace {
        return Err(format!(
            "运行时类 {} 与 metadata {} 不一致",
            class.name, info.full_name
        )
        .into());
    }
    let singleton = model
        .fields(index)?
        .into_iter()
        .find(|f| f.is_static && !f.is_const && f.type_name == info.full_name)
        .ok_or("没有单例静态字段")?;
    let at = u64::try_from(singleton.offset.ok_or("单例字段没有偏移")?)?;
    if class.static_fields == 0 {
        return Err("静态区尚未初始化".into());
    }
    Ok((read_u64(live.process, class.static_fields + at)?, class))
}

fn report_live(
    args: &Args,
    install: &GameInstall,
    model: &GameModel,
    logical: &LogicalTypes,
    build: &CatalogBuild,
) -> Result<(), Error> {
    let catalog = &build.catalog;
    println!("\n== 内存路线（只读） ==");
    let pid = find_game_process(args.pid)?;
    let process = GameProcess::open(pid)?;
    let module = process.verify_paths(&install.root)?;
    let live = Live {
        process: &process,
        offsets: RuntimeOffsets::derive(model.pe())?,
    };
    let definition = logical
        .get(LogicalKey::ItemDefinition)
        .ok_or("缺少物品定义")?;
    let def_name = model.type_info(definition)?.full_name;
    let def_fields = instance_fields(model, definition)?;

    // 存档系统：唯一一个“有自身类型的静态字段，并有 Dictionary<string, 物品定义> 实例字段”的类。
    let dict_type = format!("System.Collections.Generic.Dictionary<System.String, {def_name}>");
    let save = unique_type(model, "存档系统类型", |name, fields| {
        fields.iter().any(|f| f.is_static && f.type_name == name)
            && fields
                .iter()
                .any(|f| !f.is_static && !f.is_const && f.type_name == dict_type)
    })?;
    let (save_object, _) = static_singleton(model, &live, module.base, save)?;
    if save_object == 0 {
        return Err("存档系统单例为空（请进入角色）".into());
    }
    let dict_at = offset_of(
        &instance_fields(model, save)?,
        |f| f.type_name == dict_type,
        "物品字典",
    )?;
    let dict = read_u64(&process, save_object + dict_at)?;
    let mut by_pointer: HashMap<u64, String> = HashMap::new();
    let mut keys_in_catalog = 0;
    let entries = live.dictionary(dict)?;
    for &(key, value) in &entries {
        let key = live.string(key)?;
        if catalog.definitions.contains_key(&key) {
            keys_in_catalog += 1;
        }
        by_pointer.insert(value, key);
    }
    println!(
        "存档系统物品字典：{} 条，键与资源名一致 {}，不同的物品定义对象 {}",
        entries.len(),
        keys_in_catalog,
        by_pointer.len()
    );

    // 用内存中的托管字段核对文件中解析出的开头字段，验证“键 = 资源名”与文件布局。
    let type_at = offset_of(&def_fields, |f| f.name == "Type", "Type")?;
    let rarity_at = offset_of(&def_fields, |f| f.name == "Rarity", "Rarity")?;
    let file_fields = file_leading_fields(install, build)?;
    let (mut same, mut differ) = (0, 0);
    for (&pointer, key) in &by_pointer {
        let Some(&(file_type, file_rarity)) = file_fields.get(key) else {
            continue;
        };
        let mem_type = read_u32(&process, pointer + type_at)? as i32;
        let mem_rarity = read_u32(&process, pointer + rarity_at)? as i32;
        if (mem_type, mem_rarity) == (file_type, file_rarity) {
            same += 1;
        } else {
            differ += 1;
        }
    }
    println!("内存与文件中的“类型、品质”字段：一致 {same}，不一致 {differ}");

    // 只凭快照已有的 5 个物品定义字段能否区分物品定义。
    let snapshot_fields = [
        "Type",
        "EquipSlot",
        "Rarity",
        "UsableClasses",
        "MaxStackSize",
    ];
    let mut offsets = Vec::new();
    for name in snapshot_fields {
        offsets.push(offset_of(&def_fields, |f| f.name == name, name)?);
    }
    let mut groups: HashMap<Vec<u32>, usize> = HashMap::new();
    for &pointer in by_pointer.keys() {
        let mut tuple = Vec::new();
        for &at in &offsets {
            tuple.push(read_u32(&process, pointer + at)?);
        }
        *groups.entry(tuple).or_default() += 1;
    }
    let unique = groups.values().filter(|&&n| n == 1).count();
    println!(
        "只用快照的 5 个定义字段：{} 个物品定义分成 {} 组，能唯一确定的 {unique} 个，最大的一组 {} 个",
        by_pointer.len(),
        groups.len(),
        groups.values().max().copied().unwrap_or(0)
    );

    // 本地化管理器：唯一一个有 Dictionary<string, Dictionary<string, string>> 静态字段的类。
    let loc_type = "System.Collections.Generic.Dictionary<System.String, System.Collections.Generic.Dictionary<System.String, System.String>>";
    let loc = unique_type(model, "本地化管理器类型", |_, fields| {
        fields
            .iter()
            .any(|f| f.is_static && f.type_name == loc_type)
    })?;
    match read_localization(model, &live, module.base, loc, catalog) {
        Ok(()) => {}
        Err(err) => println!("本地化管理器读取失败：{err}"),
    }

    // 快照：每个格子的物品定义对象由容器单例 → 格子数组 → 格子的物品引用取得。
    let mut connection = GameConnection::connect(Some(&install.root), Some(pid))?;
    let snapshot = connection.snapshot()?;
    let slot_type = logical.get(LogicalKey::Slot).ok_or("缺少格子类型")?;
    let slot_name = model.type_info(slot_type)?.full_name;
    let item_at = offset_of(
        &instance_fields(model, slot_type)?,
        |f| f.type_name == def_name,
        "格子物品引用",
    )?;
    let mut total = 0;
    let mut with_key = 0;
    let mut with_zh = 0;
    let mut listed = 0;
    for (key, container, label) in [
        (
            LogicalKey::Inventory,
            &snapshot.containers.inventory,
            "背包",
        ),
        (LogicalKey::Storage, &snapshot.containers.storage, "仓库"),
    ] {
        let index = logical.get(key).ok_or("缺少容器类型")?;
        let (object, _) = static_singleton(model, &live, module.base, index)?;
        let array_at = offset_of(
            &instance_fields(model, index)?,
            |f| f.type_name == format!("{slot_name}[]"),
            "格子数组",
        )?;
        let array = read_u64(&process, object + array_at)?;
        let len = read_u64(&process, array + live.offsets.array_length)?;
        let pointers = read_bytes(&process, array + live.offsets.array_data, len * 8)?;
        for slot in &container.slots {
            if slot.item.is_none() {
                continue;
            }
            total += 1;
            let at = slot.index as usize * 8;
            let Some(raw) = pointers.get(at..at + 8) else {
                continue;
            };
            let slot_object = u64::from_le_bytes([
                raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
            ]);
            if slot_object == 0 {
                continue;
            }
            let definition_object = read_u64(&process, slot_object + item_at)?;
            let Some(asset) = by_pointer.get(&definition_object) else {
                continue;
            };
            with_key += 1;
            let zh = name_in(catalog, asset, CHINESE);
            if catalog
                .definitions
                .get(asset)
                .is_some_and(|d| d.contains_key(CHINESE))
            {
                with_zh += 1;
            }
            if listed < args.samples {
                listed += 1;
                println!(
                    "  {label} #{}：{asset} → {zh} / {}",
                    slot.index,
                    name_in(catalog, asset, ENGLISH)
                );
            }
        }
    }
    println!("快照中有物品的格子 {total}：得到资源名 {with_key}，得到简体中文显示名 {with_zh}");
    Ok(())
}

fn read_localization(
    model: &GameModel,
    live: &Live<'_>,
    base: u64,
    loc: u32,
    catalog: &ItemCatalog,
) -> Result<(), Error> {
    let class = read_class(
        live.process,
        &live.offsets,
        class_from_slots(model, live.process, base, loc)?,
    )?;
    if class.static_fields == 0 {
        return Err("静态区尚未初始化".into());
    }
    let statics: Vec<FieldInfo> = model
        .fields(loc)?
        .into_iter()
        .filter(|f| f.is_static && !f.is_const)
        .collect();
    let dict_at = offset_of(
        &statics,
        |f| {
            f.type_name
                .starts_with("System.Collections.Generic.Dictionary")
        },
        "语言字典",
    )?;
    let dict = read_u64(live.process, class.static_fields + dict_at)?;
    if let Ok(lang_at) = offset_of(&statics, |f| f.type_name == "System.String", "当前语言") {
        let lang = read_u64(live.process, class.static_fields + lang_at)?;
        if lang != 0 {
            println!("本地化管理器当前语言：{}", live.string(lang)?);
        }
    }
    for (language, table) in live.dictionary(dict)? {
        let language = live.string(language)?;
        let entries = live.dictionary(table)?;
        let mut texts = HashMap::new();
        for (k, v) in entries {
            texts.insert(live.string(k)?, live.string(v)?);
        }
        let (mut same, mut differ, mut absent) = (0, 0, 0);
        for (asset, d) in &catalog.definitions {
            match (texts.get(asset), d.get(&language)) {
                (Some(m), Some(f)) if m == f => same += 1,
                (Some(_), Some(_)) => differ += 1,
                _ => absent += 1,
            }
        }
        println!(
            "内存本地化表 {language}：{} 条；物品名与文件路线一致 {same}，不一致 {differ}，任一侧缺失 {absent}",
            texts.len()
        );
    }
    Ok(())
}

fn run(args: &Args) -> Result<(), Error> {
    let install = GameInstall::locate(args.game.as_deref())?;
    report_files(&install)?;
    let model = GameModel::load(&install)?;
    let logical = identify(&model)?;
    let enums = enum_catalog(&model, &logical)?;
    let build = build_item_catalog(&install, &model, &logical, &enums)?;
    report_catalog(
        &build,
        enums.constants(deskrawl_core::EnumKind::Stat),
        args.samples,
    );
    let definition = logical
        .get(LogicalKey::ItemDefinition)
        .ok_or("缺少物品定义")?;
    report_layout(&model, definition)?;
    report_script_layouts(&CatalogInputs::from_model(&model, &logical, &enums)?);
    if args.live {
        if let Err(err) = report_live(args, &install, &model, &logical, &build) {
            println!("内存路线未完成：{err}");
        }
    } else {
        println!("\n已跳过内存路线（--no-live）");
    }
    Ok(())
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("{err}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("错误：{err}");
            ExitCode::FAILURE
        }
    }
}
