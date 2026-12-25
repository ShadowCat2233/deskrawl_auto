//! 布局生成（`docs/game-spec.md` 第 2.6 节）：为每个逻辑键输出 `docs/gap-spec.md` 第 8 节
//! `layouts.json` 与 `enums.json` 所需的数据，并计算两个游戏文件的 SHA-256。

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::error::{GameError, io_error};
use crate::executor_entries::{EntriesError, ExecutorEntries, discover_executor_entries_with};
use crate::identify::{LogicalKey, LogicalTypes, identify};
use crate::install::{GAME_ASSEMBLY, GLOBAL_METADATA, GameInstall};
use crate::model::GameModel;

const HASH_BUFFER: usize = 1024 * 1024;

/// `layouts.json` 中的一个字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldLayout {
    /// 字段名。
    pub name: String,
    /// 偏移：实例字段为对象内偏移（引用类型从对象起点计、含对象头；值类型为未装箱偏移），
    /// 静态字段为该类型静态区内偏移。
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

/// `layouts.json` 中的一个类型。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TypeLayout {
    /// 逻辑键。
    pub key: String,
    /// 命名空间。
    pub namespace: String,
    /// metadata 中的类型名（嵌套类型为 `外层+内层`）。
    pub name: String,
    /// 全部有偏移的字段（实例与静态；常量不含在内）。
    pub fields: Vec<FieldLayout>,
}

/// `layouts.json`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LayoutsFile {
    /// 类型布局。
    pub types: Vec<TypeLayout>,
}

/// `enums.json` 中的一个枚举。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnumLayout {
    /// 逻辑键。
    pub key: String,
    /// metadata 中的枚举类型名。
    pub name: String,
    /// `[成员名, 数值]` 列表。
    pub values: Vec<(String, i64)>,
}

/// `enums.json`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnumsFile {
    /// 枚举。
    pub enums: Vec<EnumLayout>,
}

/// 布局生成结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Layouts {
    /// metadata 版本。
    pub metadata_version: i32,
    /// 游戏文件 SHA-256（小写十六进制），键与 GAP manifest 的 `game.files` 一致。
    pub game_files: BTreeMap<String, String>,
    /// `layouts.json` 内容。
    pub layouts: LayoutsFile,
    /// `enums.json` 内容。
    pub enums: EnumsFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: SystemTime,
}

fn stamp(path: &Path) -> Result<FileStamp, GameError> {
    let meta = fs::metadata(path).map_err(io_error(path))?;
    Ok(FileStamp {
        len: meta.len(),
        modified: meta.modified().map_err(io_error(path))?,
    })
}

/// 流式计算文件的 SHA-256；计算前后大小或修改时间不同则报错。
pub fn sha256_file(path: &Path) -> Result<String, GameError> {
    let before = stamp(path)?;
    let digest = hash_stream(path)?;
    if stamp(path)? != before {
        return Err(GameError::FileChanged {
            path: path.to_path_buf(),
        });
    }
    Ok(digest)
}

fn hash_stream(path: &Path) -> Result<String, GameError> {
    let mut file = File::open(path).map_err(io_error(path))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; HASH_BUFFER];
    loop {
        let read = file.read(&mut buffer).map_err(io_error(path))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// 从游戏目录生成布局。文件哈希、解析与识别都在同一时间窗口内完成：开始前与结束后两个文件的
/// 大小与修改时间必须一致，否则报错，避免哈希与解析的内容不是同一版本。
pub fn generate_layouts(game_dir: &Path) -> Result<Layouts, GameError> {
    generate_with(game_dir, |_, _| ()).map(|(layouts, ())| layouts)
}

/// 同 [`generate_layouts`]，并在同一时间窗口内用同一份解析结果识别执行器入口
/// （`docs/executor-spec.md` 第 5 节）。入口识别失败不影响布局：它作为内层结果返回，
/// 由调用方决定是否输出 `actions.json`。
pub fn generate_layouts_and_entries(
    game_dir: &Path,
) -> Result<(Layouts, Result<ExecutorEntries, EntriesError>), GameError> {
    generate_with(game_dir, discover_executor_entries_with)
}

fn generate_with<T>(
    game_dir: &Path,
    extra: impl FnOnce(&GameModel, &LogicalTypes) -> T,
) -> Result<(Layouts, T), GameError> {
    let install = GameInstall::from_dir(game_dir)?;
    let files: [(&str, &PathBuf); 2] = [
        (GAME_ASSEMBLY, &install.game_assembly),
        (GLOBAL_METADATA, &install.global_metadata),
    ];
    let mut stamps = Vec::with_capacity(files.len());
    for (_, path) in files {
        stamps.push(stamp(path)?);
    }
    let mut game_files = BTreeMap::new();
    for (name, path) in files {
        game_files.insert(name.to_owned(), hash_stream(path)?);
    }
    let model = GameModel::load(&install)?;
    let logical = identify(&model)?;
    let layouts = build_layouts(&model, &logical)?;
    let extra = extra(&model, &logical);
    for ((_, path), before) in files.iter().zip(stamps) {
        if stamp(path)? != before {
            return Err(GameError::FileChanged {
                path: path.to_path_buf(),
            });
        }
    }
    Ok((
        Layouts {
            game_files,
            ..layouts
        },
        extra,
    ))
}

/// 由已加载的模型与识别结果生成布局（不含文件哈希）。每个类型的字段偏移都必须通过自检。
pub fn build_layouts(model: &GameModel, logical: &LogicalTypes) -> Result<Layouts, GameError> {
    let md = model.metadata();
    let mut types = Vec::new();
    let mut enums = Vec::new();
    for (key, index) in logical.iter() {
        if key == LogicalKey::StatType {
            let values: Vec<(String, i64)> = model
                .enum_constants(index)?
                .into_iter()
                .map(|c| (c.name, c.value))
                .collect();
            if values.is_empty() {
                return Err(GameError::TypeNotFound {
                    key: key.as_str(),
                    reason: "枚举没有任何常量".to_owned(),
                });
            }
            enums.push(EnumLayout {
                key: key.as_str().to_owned(),
                name: md.type_name(index)?.to_owned(),
                values,
            });
            continue;
        }
        model.check_offsets(index)?;
        let full_name = md.type_full_name(index)?;
        let namespace = md.type_namespace(index)?.to_owned();
        let name = if namespace.is_empty() {
            full_name
        } else {
            full_name
                .strip_prefix(&format!("{namespace}."))
                .map(str::to_owned)
                .unwrap_or(full_name)
        };
        let mut fields = Vec::new();
        for field in model.fields(index)? {
            if field.is_const {
                continue;
            }
            let offset = field.offset.ok_or_else(|| GameError::OffsetCheck {
                type_name: name.clone(),
                field: field.name.clone(),
                reason: "缺少偏移".to_owned(),
            })?;
            fields.push(FieldLayout {
                name: field.name,
                offset,
                type_name: field.type_name,
                token: field.token,
                is_static: field.is_static,
            });
        }
        types.push(TypeLayout {
            key: key.as_str().to_owned(),
            namespace,
            name,
            fields,
        });
    }
    Ok(Layouts {
        metadata_version: md.version(),
        game_files: BTreeMap::new(),
        layouts: LayoutsFile { types },
        enums: EnumsFile { enums },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp_file(contents: &[u8]) -> PathBuf {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("deskrawl-game-hash-{}-{n}.bin", std::process::id()));
        fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn hashes_known_vectors() {
        let empty = temp_file(b"");
        assert_eq!(
            sha256_file(&empty).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let abc = temp_file(b"abc");
        assert_eq!(
            sha256_file(&abc).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let big = temp_file(&vec![b'a'; HASH_BUFFER * 2 + 7]);
        assert_eq!(sha256_file(&big).unwrap().len(), 64);
        for path in [empty, abc, big] {
            let _ = fs::remove_file(path);
        }
        assert!(matches!(
            sha256_file(Path::new("Z:\\deskrawl-missing\\nope.bin")),
            Err(GameError::Io { .. })
        ));
    }

    #[test]
    fn stamp_detects_rewrite() {
        let path = temp_file(b"before");
        let before = stamp(&path).unwrap();
        fs::write(&path, b"after, longer").unwrap();
        assert_ne!(stamp(&path).unwrap(), before);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn generate_rejects_non_game_directory() {
        let dir = std::env::temp_dir();
        assert!(matches!(
            generate_layouts(&dir),
            Err(GameError::InvalidGameDir { .. })
        ));
        assert!(matches!(
            generate_layouts_and_entries(&dir),
            Err(GameError::InvalidGameDir { .. })
        ));
    }

    #[test]
    fn layouts_serialize_to_gap_shapes() {
        let layouts = Layouts {
            metadata_version: 39,
            game_files: BTreeMap::new(),
            layouts: LayoutsFile {
                types: vec![TypeLayout {
                    key: "slot".to_owned(),
                    namespace: String::new(),
                    name: "S".to_owned(),
                    fields: vec![FieldLayout {
                        name: "f".to_owned(),
                        offset: 16,
                        type_name: "System.Int32".to_owned(),
                        token: 0x0400_0001,
                        is_static: false,
                    }],
                }],
            },
            enums: EnumsFile {
                enums: vec![EnumLayout {
                    key: "stat_type".to_owned(),
                    name: "E".to_owned(),
                    values: vec![("A".to_owned(), 0)],
                }],
            },
        };
        let json = serde_json::to_value(&layouts).unwrap();
        assert_eq!(
            json["layouts"]["types"][0]["fields"][0],
            serde_json::json!({"name": "f", "offset": 16, "type": "System.Int32", "token": 67108865, "static": false})
        );
        assert_eq!(
            json["enums"]["enums"][0]["values"],
            serde_json::json!([["A", 0]])
        );
    }
}
