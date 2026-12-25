//! Unity 序列化资源文件（SerializedFile，`*.assets`、`level*`、`globalgamemanagers`）的只读解析。
//!
//! 只实现经本机游戏文件验证的格式版本 22（Unity 6000.3）、小端、类型树可有可无。
//! 解析对象表、脚本引用表与外部文件表，并能读取以下几类对象中格式固定、由引擎定义的部分：
//! - `TextAsset`（类 ID 49）：名称与内容；
//! - `MonoBehaviour`（类 ID 114）：对象头（所属 GameObject、启用标志、脚本引用、名称），其后的
//!   托管字段只以原始字节给出；
//! - `MonoScript`（类 ID 115）：脚本的类名、命名空间与程序集名；
//! - `ResourceManager`（类 ID 147）：`Resources` 路径到对象的映射。
//!
//! 文件头为大端，元数据与对象数据按文件头中的字节序（只接受小端）。对象数据按需从文件读取，
//! 不会把整个文件读入内存。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::error::{GameError, io_error};

/// 经验证的 SerializedFile 格式版本。
pub const SUPPORTED_VERSION: u32 = 22;
/// `Texture2D` 的类 ID。
pub const CLASS_TEXTURE_2D: i32 = 28;
/// `TextAsset` 的类 ID。
pub const CLASS_TEXT_ASSET: i32 = 49;
/// `MonoBehaviour` 的类 ID。
pub const CLASS_MONO_BEHAVIOUR: i32 = 114;
/// `MonoScript` 的类 ID。
pub const CLASS_MONO_SCRIPT: i32 = 115;
/// `ResourceManager` 的类 ID。
pub const CLASS_RESOURCE_MANAGER: i32 = 147;
/// `Sprite` 的类 ID。
pub const CLASS_SPRITE: i32 = 213;

const HEADER_SIZE: u64 = 48;
const MAX_METADATA_SIZE: u32 = 256 * 1024 * 1024;
const MAX_OBJECT_SIZE: u32 = 256 * 1024 * 1024;
const MAX_COUNT: i32 = 16 * 1024 * 1024;
const TYPE_TREE_NODE_SIZE: usize = 32;
const HASH_SIZE: usize = 16;

/// 对另一个对象的引用（`PPtr`）：`file_id` 为 0 表示本文件，否则为外部文件表下标加 1。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PPtr {
    /// 文件序号。
    pub file_id: i32,
    /// 对象在该文件中的 path ID。
    pub path_id: i64,
}

impl PPtr {
    /// 是否为空引用。
    pub fn is_null(&self) -> bool {
        self.file_id == 0 && self.path_id == 0
    }
}

/// 类型表中的一项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerializedType {
    /// Unity 类 ID。
    pub class_id: i32,
    /// 是否为裁剪后的类型。
    pub stripped: bool,
    /// 脚本引用表下标（仅 `MonoBehaviour` 等脚本类型）。
    pub script_index: Option<u16>,
}

/// 对象表中的一项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectInfo {
    /// path ID（文件内唯一）。
    pub path_id: i64,
    /// 数据相对数据区起点的偏移。
    pub byte_start: u64,
    /// 数据长度。
    pub byte_size: u32,
    /// 类型表下标。
    pub type_index: u32,
    /// Unity 类 ID（取自类型表）。
    pub class_id: i32,
}

/// 外部文件表中的一项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct External {
    /// 引用的文件路径（Unity 记录的原样路径）。
    pub path: String,
}

impl External {
    /// 路径的最后一段（不区分目录分隔符）。
    pub fn file_name(&self) -> &str {
        self.path.rsplit(['/', '\\']).next().unwrap_or(&self.path)
    }
}

/// `MonoScript` 对象。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonoScript {
    /// 资源名。
    pub name: String,
    /// 类名。
    pub class_name: String,
    /// 命名空间。
    pub namespace: String,
    /// 程序集名（如 `Assembly-CSharp.dll`）。
    pub assembly: String,
}

/// `MonoBehaviour` 对象：引擎定义的对象头与托管字段的原始字节。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonoBehaviour {
    /// 所属 GameObject（`ScriptableObject` 为空引用）。
    pub game_object: PPtr,
    /// 启用标志。
    pub enabled: bool,
    /// 脚本引用。
    pub script: PPtr,
    /// 资源名（`UnityEngine.Object.name`）。
    pub name: String,
    /// 托管字段的序列化字节（对象头之后的全部数据）。
    pub fields: Vec<u8>,
}

/// `TextAsset` 对象。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextAsset {
    /// 资源名。
    pub name: String,
    /// 内容（原始字节，通常为 UTF-8 文本）。
    pub bytes: Vec<u8>,
}

#[derive(Debug)]
enum Source {
    File(File),
    Memory(Vec<u8>),
}

/// 已解析元数据的 SerializedFile。
#[derive(Debug)]
pub struct SerializedFile {
    path: PathBuf,
    source: Source,
    file_size: u64,
    data_offset: u64,
    /// 格式版本。
    pub version: u32,
    /// 生成该文件的 Unity 版本。
    pub unity_version: String,
    /// 目标平台编号。
    pub target_platform: i32,
    /// 是否包含类型树。
    pub has_type_tree: bool,
    /// 类型表。
    pub types: Vec<SerializedType>,
    /// 对象表。
    pub objects: Vec<ObjectInfo>,
    /// 脚本引用表。
    pub scripts: Vec<PPtr>,
    /// 外部文件表。
    pub externals: Vec<External>,
}

/// 带边界检查的小端读取器，对齐以缓冲区起点为基准。
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(len)
            .filter(|&e| e <= self.data.len())
            .ok_or_else(|| {
                format!(
                    "在偏移 {} 处读取 {len} 字节越界（数据共 {} 字节）",
                    self.pos,
                    self.data.len()
                )
            })?;
        let out = &self.data[self.pos..end];
        self.pos = end;
        Ok(out)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn i16(&mut self) -> Result<i16, String> {
        self.array().map(i16::from_le_bytes)
    }

    fn i32(&mut self) -> Result<i32, String> {
        self.array().map(i32::from_le_bytes)
    }

    fn u32(&mut self) -> Result<u32, String> {
        self.array().map(u32::from_le_bytes)
    }

    fn i64(&mut self) -> Result<i64, String> {
        self.array().map(i64::from_le_bytes)
    }

    fn count(&mut self, what: &str) -> Result<usize, String> {
        let n = self.i32()?;
        if !(0..=MAX_COUNT).contains(&n) {
            return Err(format!("{what}数量 {n} 不合理"));
        }
        usize::try_from(n).map_err(|_| format!("{what}数量 {n} 不合理"))
    }

    fn align4(&mut self) -> Result<(), String> {
        let pad = (4 - self.pos % 4) % 4;
        self.take(pad).map(|_| ())
    }

    fn cstr(&mut self) -> Result<String, String> {
        let tail = &self.data[self.pos.min(self.data.len())..];
        let end = tail
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| format!("偏移 {} 处的字符串没有结束符", self.pos))?;
        let text = String::from_utf8(tail[..end].to_vec())
            .map_err(|_| format!("偏移 {} 处的字符串不是 UTF-8", self.pos))?;
        self.pos += end + 1;
        Ok(text)
    }

    /// 带 4 字节长度前缀、之后按 4 字节对齐的字节串（Unity 的 `string` 与 `vector<char>`）。
    fn prefixed_bytes(&mut self) -> Result<&'a [u8], String> {
        let len = self.i32()?;
        let len = usize::try_from(len).map_err(|_| format!("字节串长度 {len} 为负"))?;
        let bytes = self.take(len)?;
        self.align4()?;
        Ok(bytes)
    }

    fn string(&mut self) -> Result<String, String> {
        let at = self.pos;
        let bytes = self.prefixed_bytes()?;
        String::from_utf8(bytes.to_vec()).map_err(|_| format!("偏移 {at} 处的字符串不是 UTF-8"))
    }

    fn pptr(&mut self) -> Result<PPtr, String> {
        Ok(PPtr {
            file_id: self.i32()?,
            path_id: self.i64()?,
        })
    }
}

fn be_u32(header: &[u8; HEADER_SIZE as usize], at: usize) -> u32 {
    let mut b = [0u8; 4];
    b.copy_from_slice(&header[at..at + 4]);
    u32::from_be_bytes(b)
}

fn be_u64(header: &[u8; HEADER_SIZE as usize], at: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&header[at..at + 8]);
    u64::from_be_bytes(b)
}

fn read_type(
    r: &mut Reader<'_>,
    ref_type: bool,
    type_tree: bool,
) -> Result<SerializedType, String> {
    let class_id = r.i32()?;
    let stripped = r.u8()? != 0;
    let script_index = r.i16()?;
    let has_script_id = if ref_type {
        script_index >= 0
    } else {
        class_id == CLASS_MONO_BEHAVIOUR
    };
    if has_script_id {
        r.take(HASH_SIZE)?;
    }
    r.take(HASH_SIZE)?;
    if type_tree {
        let nodes = r.count("类型树节点")?;
        let strings = r.count("类型树字符串区字节")?;
        let node_bytes = nodes.checked_mul(TYPE_TREE_NODE_SIZE).ok_or("类型树过大")?;
        r.take(node_bytes)?;
        r.take(strings)?;
        if ref_type {
            r.cstr()?;
            r.cstr()?;
            r.cstr()?;
        } else {
            let dependencies = r.count("类型依赖")?;
            r.take(dependencies.checked_mul(4).ok_or("类型依赖过多")?)?;
        }
    }
    Ok(SerializedType {
        class_id,
        stripped,
        script_index: u16::try_from(script_index).ok(),
    })
}

impl SerializedFile {
    /// 打开并解析文件元数据。
    pub fn open(path: &Path) -> Result<Self, GameError> {
        let mut file = File::open(path).map_err(io_error(path))?;
        let file_size = file.metadata().map_err(io_error(path))?.len();
        let mut header = [0u8; HEADER_SIZE as usize];
        file.read_exact(&mut header).map_err(io_error(path))?;
        let (metadata_size, data_offset) = Self::check_header(path, &header, file_size)?;
        let mut metadata = vec![0u8; metadata_size as usize];
        file.read_exact(&mut metadata).map_err(io_error(path))?;
        Self::parse(
            path,
            Source::File(file),
            &header,
            &metadata,
            file_size,
            data_offset,
        )
    }

    /// 从内存中的完整文件内容解析（用于测试与已读入的数据）。
    pub fn from_bytes(label: &Path, bytes: Vec<u8>) -> Result<Self, GameError> {
        let file_size = bytes.len() as u64;
        let invalid = |reason: &str| GameError::InvalidAssetFile {
            path: label.to_path_buf(),
            reason: reason.to_owned(),
        };
        let mut header = [0u8; HEADER_SIZE as usize];
        header.copy_from_slice(
            bytes
                .get(..HEADER_SIZE as usize)
                .ok_or_else(|| invalid("文件短于文件头"))?,
        );
        let (metadata_size, data_offset) = Self::check_header(label, &header, file_size)?;
        let metadata = bytes
            .get(HEADER_SIZE as usize..HEADER_SIZE as usize + metadata_size as usize)
            .ok_or_else(|| invalid("元数据超出文件"))?
            .to_vec();
        Self::parse(
            label,
            Source::Memory(bytes),
            &header,
            &metadata,
            file_size,
            data_offset,
        )
    }

    fn check_header(
        path: &Path,
        header: &[u8; HEADER_SIZE as usize],
        file_size: u64,
    ) -> Result<(u32, u64), GameError> {
        let invalid = |reason: String| GameError::InvalidAssetFile {
            path: path.to_path_buf(),
            reason,
        };
        let version = be_u32(header, 8);
        if version != SUPPORTED_VERSION {
            return Err(GameError::UnsupportedAssetVersion {
                path: path.to_path_buf(),
                found: version,
                supported: SUPPORTED_VERSION,
            });
        }
        if header[16] != 0 {
            return Err(invalid("只支持小端数据".to_owned()));
        }
        let metadata_size = be_u32(header, 20);
        let declared_size = be_u64(header, 24);
        let data_offset = be_u64(header, 32);
        if declared_size != file_size {
            return Err(invalid(format!(
                "文件头记录的大小 {declared_size} 与实际大小 {file_size} 不同"
            )));
        }
        if metadata_size > MAX_METADATA_SIZE
            || HEADER_SIZE + u64::from(metadata_size) > data_offset
            || data_offset > file_size
        {
            return Err(invalid(format!(
                "元数据大小 {metadata_size} 或数据区偏移 {data_offset} 不合理"
            )));
        }
        Ok((metadata_size, data_offset))
    }

    fn parse(
        path: &Path,
        source: Source,
        header: &[u8; HEADER_SIZE as usize],
        metadata: &[u8],
        file_size: u64,
        data_offset: u64,
    ) -> Result<Self, GameError> {
        let invalid = |reason: String| GameError::InvalidAssetFile {
            path: path.to_path_buf(),
            reason,
        };
        let mut r = Reader::new(metadata);
        let mut file = Self {
            path: path.to_path_buf(),
            source,
            file_size,
            data_offset,
            version: be_u32(header, 8),
            unity_version: String::new(),
            target_platform: 0,
            has_type_tree: false,
            types: Vec::new(),
            objects: Vec::new(),
            scripts: Vec::new(),
            externals: Vec::new(),
        };
        file.parse_metadata(&mut r).map_err(invalid)?;
        if r.pos != metadata.len() {
            return Err(invalid(format!(
                "元数据解析结束于 {}，与文件头记录的大小 {} 不一致",
                r.pos,
                metadata.len()
            )));
        }
        Ok(file)
    }

    fn parse_metadata(&mut self, r: &mut Reader<'_>) -> Result<(), String> {
        self.unity_version = r.cstr()?;
        self.target_platform = r.i32()?;
        self.has_type_tree = r.u8()? != 0;
        let type_count = r.count("类型")?;
        for _ in 0..type_count {
            self.types.push(read_type(r, false, self.has_type_tree)?);
        }
        let object_count = r.count("对象")?;
        for _ in 0..object_count {
            r.align4()?;
            let path_id = r.i64()?;
            let byte_start = u64::try_from(r.i64()?).map_err(|_| "对象数据偏移为负")?;
            let byte_size = r.u32()?;
            let type_index = r.u32()?;
            let class_id = self
                .types
                .get(type_index as usize)
                .map(|t| t.class_id)
                .ok_or_else(|| format!("对象 {path_id} 的类型下标 {type_index} 越界"))?;
            let end = self
                .data_offset
                .checked_add(byte_start)
                .and_then(|s| s.checked_add(u64::from(byte_size)));
            if end.is_none_or(|e| e > self.file_size) || byte_size > MAX_OBJECT_SIZE {
                return Err(format!("对象 {path_id} 的数据范围超出文件"));
            }
            self.objects.push(ObjectInfo {
                path_id,
                byte_start,
                byte_size,
                type_index,
                class_id,
            });
        }
        let script_count = r.count("脚本引用")?;
        for _ in 0..script_count {
            let file_id = r.i32()?;
            r.align4()?;
            let path_id = r.i64()?;
            self.scripts.push(PPtr { file_id, path_id });
        }
        let external_count = r.count("外部文件")?;
        for _ in 0..external_count {
            r.cstr()?;
            r.take(HASH_SIZE)?;
            r.i32()?;
            let path = r.cstr()?;
            self.externals.push(External { path });
        }
        let ref_type_count = r.count("引用类型")?;
        for _ in 0..ref_type_count {
            read_type(r, true, self.has_type_tree)?;
        }
        r.cstr()?;
        Ok(())
    }

    /// 文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 按 path ID 查找对象。
    pub fn object(&self, path_id: i64) -> Option<&ObjectInfo> {
        self.objects.iter().find(|o| o.path_id == path_id)
    }

    /// 对象的脚本引用（只对带脚本的类型有值）。
    pub fn script_of(&self, object: &ObjectInfo) -> Option<PPtr> {
        let ty = self.types.get(object.type_index as usize)?;
        self.scripts.get(usize::from(ty.script_index?)).copied()
    }

    /// `file_id` 对应的外部文件；0 表示本文件，返回 `None`。
    pub fn external(&self, file_id: i32) -> Option<&External> {
        let index = usize::try_from(file_id.checked_sub(1)?).ok()?;
        self.externals.get(index)
    }

    fn invalid(&self, object: &ObjectInfo, reason: String) -> GameError {
        GameError::InvalidAssetFile {
            path: self.path.clone(),
            reason: format!("对象 {}：{reason}", object.path_id),
        }
    }

    /// 读取对象的原始数据。
    pub fn read_object(&self, object: &ObjectInfo) -> Result<Vec<u8>, GameError> {
        let start = self.data_offset + object.byte_start;
        let len = object.byte_size as usize;
        match &self.source {
            Source::File(file) => {
                let mut handle = file;
                let mut out = vec![0u8; len];
                handle
                    .seek(SeekFrom::Start(start))
                    .map_err(io_error(&self.path))?;
                handle.read_exact(&mut out).map_err(io_error(&self.path))?;
                Ok(out)
            }
            Source::Memory(bytes) => usize::try_from(start)
                .ok()
                .and_then(|s| bytes.get(s..s.checked_add(len)?))
                .map(<[u8]>::to_vec)
                .ok_or_else(|| self.invalid(object, "数据超出文件".to_owned())),
        }
    }

    fn expect_class(&self, object: &ObjectInfo, class_id: i32) -> Result<(), GameError> {
        if object.class_id == class_id {
            Ok(())
        } else {
            Err(self.invalid(
                object,
                format!("类 ID 为 {}，应为 {class_id}", object.class_id),
            ))
        }
    }

    /// 读取 `TextAsset`。
    pub fn text_asset(&self, object: &ObjectInfo) -> Result<TextAsset, GameError> {
        self.expect_class(object, CLASS_TEXT_ASSET)?;
        let data = self.read_object(object)?;
        let mut r = Reader::new(&data);
        let parsed = (|| {
            let name = r.string()?;
            let bytes = r.prefixed_bytes()?.to_vec();
            Ok::<_, String>(TextAsset { name, bytes })
        })();
        parsed.map_err(|reason| self.invalid(object, reason))
    }

    /// 读取 `MonoScript`。
    pub fn mono_script(&self, object: &ObjectInfo) -> Result<MonoScript, GameError> {
        self.expect_class(object, CLASS_MONO_SCRIPT)?;
        let data = self.read_object(object)?;
        let mut r = Reader::new(&data);
        let parsed = (|| {
            let name = r.string()?;
            r.i32()?;
            r.take(HASH_SIZE)?;
            let class_name = r.string()?;
            let namespace = r.string()?;
            let assembly = r.string()?;
            Ok::<_, String>(MonoScript {
                name,
                class_name,
                namespace,
                assembly,
            })
        })();
        parsed.map_err(|reason| self.invalid(object, reason))
    }

    /// 读取 `MonoBehaviour` 的对象头与托管字段字节。
    pub fn mono_behaviour(&self, object: &ObjectInfo) -> Result<MonoBehaviour, GameError> {
        self.expect_class(object, CLASS_MONO_BEHAVIOUR)?;
        let data = self.read_object(object)?;
        let mut r = Reader::new(&data);
        let parsed = (|| {
            let game_object = r.pptr()?;
            let enabled = r.u8()? != 0;
            r.align4()?;
            let script = r.pptr()?;
            let name = r.string()?;
            let fields = data[r.pos..].to_vec();
            Ok::<_, String>(MonoBehaviour {
                game_object,
                enabled,
                script,
                name,
                fields,
            })
        })();
        parsed.map_err(|reason| self.invalid(object, reason))
    }

    /// 读取 `ResourceManager` 的容器表：`Resources` 下的小写路径到对象引用。
    pub fn resource_container(
        &self,
        object: &ObjectInfo,
    ) -> Result<Vec<(String, PPtr)>, GameError> {
        self.expect_class(object, CLASS_RESOURCE_MANAGER)?;
        let data = self.read_object(object)?;
        let mut r = Reader::new(&data);
        let parsed = (|| {
            let count = r.count("资源路径")?;
            let mut out = Vec::with_capacity(count.min(1 << 16));
            for _ in 0..count {
                let path = r.string()?;
                out.push((path, r.pptr()?));
            }
            Ok::<_, String>(out)
        })();
        parsed.map_err(|reason| self.invalid(object, reason))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 构造最小 SerializedFile 的辅助器：按格式版本 22 写出文件头、元数据与数据区。
    #[derive(Default)]
    pub(crate) struct Builder {
        pub types: Vec<(i32, i16)>,
        pub objects: Vec<(i64, usize, Vec<u8>)>,
        pub scripts: Vec<(i32, i64)>,
        pub externals: Vec<String>,
    }

    pub(crate) fn put_string(out: &mut Vec<u8>, s: &[u8]) {
        out.extend_from_slice(&(s.len() as i32).to_le_bytes());
        out.extend_from_slice(s);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
    }

    pub(crate) fn put_pptr(out: &mut Vec<u8>, file_id: i32, path_id: i64) {
        out.extend_from_slice(&file_id.to_le_bytes());
        out.extend_from_slice(&path_id.to_le_bytes());
    }

    impl Builder {
        pub(crate) fn build(&self) -> Vec<u8> {
            let mut m = Vec::new();
            m.extend_from_slice(b"6000.0.0f1\0");
            m.extend_from_slice(&19i32.to_le_bytes());
            m.push(0);
            m.extend_from_slice(&(self.types.len() as i32).to_le_bytes());
            for &(class_id, script) in &self.types {
                m.extend_from_slice(&class_id.to_le_bytes());
                m.push(0);
                m.extend_from_slice(&script.to_le_bytes());
                if class_id == CLASS_MONO_BEHAVIOUR {
                    m.extend_from_slice(&[0xAA; HASH_SIZE]);
                }
                m.extend_from_slice(&[0xBB; HASH_SIZE]);
            }
            m.extend_from_slice(&(self.objects.len() as i32).to_le_bytes());
            let mut data = Vec::new();
            for (path_id, type_index, bytes) in &self.objects {
                while !m.len().is_multiple_of(4) {
                    m.push(0);
                }
                while !data.len().is_multiple_of(8) {
                    data.push(0);
                }
                m.extend_from_slice(&path_id.to_le_bytes());
                m.extend_from_slice(&(data.len() as i64).to_le_bytes());
                m.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                m.extend_from_slice(&(*type_index as u32).to_le_bytes());
                data.extend_from_slice(bytes);
            }
            m.extend_from_slice(&(self.scripts.len() as i32).to_le_bytes());
            for &(file_id, path_id) in &self.scripts {
                m.extend_from_slice(&file_id.to_le_bytes());
                while !m.len().is_multiple_of(4) {
                    m.push(0);
                }
                m.extend_from_slice(&path_id.to_le_bytes());
            }
            m.extend_from_slice(&(self.externals.len() as i32).to_le_bytes());
            for path in &self.externals {
                m.push(0);
                m.extend_from_slice(&[0; HASH_SIZE]);
                m.extend_from_slice(&0i32.to_le_bytes());
                m.extend_from_slice(path.as_bytes());
                m.push(0);
            }
            m.extend_from_slice(&0i32.to_le_bytes());
            m.push(0);

            let data_offset = (HEADER_SIZE as usize + m.len()).div_ceil(16) * 16;
            let total = data_offset + data.len();
            let mut out = vec![0u8; 8];
            out.extend_from_slice(&SUPPORTED_VERSION.to_be_bytes());
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&(m.len() as u32).to_be_bytes());
            out.extend_from_slice(&(total as u64).to_be_bytes());
            out.extend_from_slice(&(data_offset as u64).to_be_bytes());
            out.extend_from_slice(&[0; 8]);
            out.extend_from_slice(&m);
            out.resize(data_offset, 0);
            out.extend_from_slice(&data);
            out
        }
    }

    pub(crate) fn mono_behaviour_bytes(script_path_id: i64, name: &str, fields: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        put_pptr(&mut out, 0, 0);
        out.extend_from_slice(&[1, 0, 0, 0]);
        put_pptr(&mut out, 1, script_path_id);
        put_string(&mut out, name.as_bytes());
        out.extend_from_slice(fields);
        out
    }

    fn sample() -> Builder {
        let mut text = Vec::new();
        put_string(&mut text, b"Sheet");
        put_string(&mut text, b"Key,English\nA,Apple\n");
        let mut script = Vec::new();
        put_string(&mut script, b"Thing");
        script.extend_from_slice(&0i32.to_le_bytes());
        script.extend_from_slice(&[0; HASH_SIZE]);
        put_string(&mut script, b"Thing");
        put_string(&mut script, b"");
        put_string(&mut script, b"Assembly-CSharp.dll");
        let mut container = Vec::new();
        container.extend_from_slice(&1i32.to_le_bytes());
        put_string(&mut container, b"localization/sheet");
        put_pptr(&mut container, 0, 7);
        Builder {
            types: vec![
                (CLASS_TEXT_ASSET, -1),
                (CLASS_MONO_BEHAVIOUR, 0),
                (CLASS_MONO_SCRIPT, -1),
                (CLASS_RESOURCE_MANAGER, -1),
            ],
            objects: vec![
                (7, 0, text),
                (9, 1, mono_behaviour_bytes(3, "Sword", &[5, 0, 0, 0])),
                (3, 2, script),
                (1, 3, container),
            ],
            scripts: vec![(1, 3)],
            externals: vec!["globalgamemanagers.assets".to_owned()],
        }
    }

    fn parse(bytes: Vec<u8>) -> Result<SerializedFile, GameError> {
        SerializedFile::from_bytes(Path::new("synthetic.assets"), bytes)
    }

    #[test]
    fn parses_tables_and_objects() {
        let file = parse(sample().build()).unwrap();
        assert_eq!(file.version, SUPPORTED_VERSION);
        assert_eq!(file.unity_version, "6000.0.0f1");
        assert!(!file.has_type_tree);
        assert_eq!(file.objects.len(), 4);
        assert_eq!(file.externals[0].file_name(), "globalgamemanagers.assets");
        assert_eq!(
            file.external(1).map(External::file_name),
            Some("globalgamemanagers.assets")
        );
        assert!(file.external(0).is_none());

        let text = file.text_asset(file.object(7).unwrap()).unwrap();
        assert_eq!(text.name, "Sheet");
        assert_eq!(text.bytes, b"Key,English\nA,Apple\n");

        let behaviour_info = *file.object(9).unwrap();
        assert_eq!(
            file.script_of(&behaviour_info),
            Some(PPtr {
                file_id: 1,
                path_id: 3
            })
        );
        let behaviour = file.mono_behaviour(&behaviour_info).unwrap();
        assert_eq!(behaviour.name, "Sword");
        assert!(behaviour.game_object.is_null());
        assert_eq!(behaviour.script.path_id, 3);
        assert_eq!(behaviour.fields, vec![5, 0, 0, 0]);

        let script = file.mono_script(file.object(3).unwrap()).unwrap();
        assert_eq!(script.class_name, "Thing");
        assert_eq!(script.assembly, "Assembly-CSharp.dll");

        let container = file.resource_container(file.object(1).unwrap()).unwrap();
        assert_eq!(container[0].0, "localization/sheet");
        assert_eq!(container[0].1.path_id, 7);
    }

    #[test]
    fn rejects_wrong_class_and_truncated_object() {
        let file = parse(sample().build()).unwrap();
        let err = file.text_asset(file.object(9).unwrap()).unwrap_err();
        assert!(matches!(err, GameError::InvalidAssetFile { .. }), "{err}");

        let mut builder = sample();
        builder.objects[0].2 = vec![100, 0, 0, 0, b'x'];
        let file = parse(builder.build()).unwrap();
        let err = file.text_asset(file.object(7).unwrap()).unwrap_err();
        assert!(err.to_string().contains("越界"), "{err}");
    }

    #[test]
    fn rejects_bad_headers() {
        let good = sample().build();

        let mut version = good.clone();
        version[11] = 21;
        assert!(matches!(
            parse(version),
            Err(GameError::UnsupportedAssetVersion { found: 21, .. })
        ));

        let mut endian = good.clone();
        endian[16] = 1;
        assert!(matches!(
            parse(endian),
            Err(GameError::InvalidAssetFile { .. })
        ));

        let mut truncated = good.clone();
        truncated.pop();
        assert!(matches!(
            parse(truncated),
            Err(GameError::InvalidAssetFile { .. })
        ));

        assert!(parse(good[..20].to_vec()).is_err());
    }

    #[test]
    fn rejects_object_outside_file_and_bad_type_index() {
        let mut builder = sample();
        builder.objects[0].1 = 99;
        let err = parse(builder.build()).unwrap_err();
        assert!(err.to_string().contains("类型下标"), "{err}");

        let mut bytes = sample().build();
        let metadata_size = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        bytes.truncate(HEADER_SIZE as usize + metadata_size as usize + 1);
        let total = bytes.len() as u64;
        bytes[24..32].copy_from_slice(&total.to_be_bytes());
        assert!(parse(bytes).is_err());
    }
}
