//! PE32+（x64）文件解析：DOS/NT 头、节表、RVA 与文件偏移互转、导出表、导入表与 `.pdata`。
//!
//! 结构定义依据 Microsoft 公开的 PE/COFF 规范。

use std::fs;
use std::path::Path;

use crate::bytes::{cstr_at, slice, u16_at, u32_at, u64_at};
use crate::error::{GameError, io_error};

const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const PE32_PLUS_MAGIC: u16 = 0x20B;
const SECTION_HEADER_SIZE: u64 = 40;
const OPTIONAL_HEADER_FIXED_SIZE: u64 = 112;
const MAX_DATA_DIRECTORIES: u32 = 16;
const MAX_SECTIONS: u16 = 96;
const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const IMAGE_SCN_MEM_WRITE: u32 = 0x8000_0000;
const IMAGE_SCN_CNT_UNINITIALIZED_DATA: u32 = 0x0000_0080;
const IMPORT_BY_ORDINAL: u64 = 1 << 63;

/// 导出目录索引。
pub const DIRECTORY_EXPORT: usize = 0;
/// 导入目录索引。
pub const DIRECTORY_IMPORT: usize = 1;
/// 异常目录（`.pdata`）索引。
pub const DIRECTORY_EXCEPTION: usize = 3;
/// 基址重定位目录（`.reloc`）索引。
pub const DIRECTORY_BASERELOC: usize = 5;

const RELOC_BLOCK_HEADER: u64 = 8;
const RELOC_PAGE: u64 = 0x1000;
const IMAGE_REL_BASED_ABSOLUTE: u16 = 0;
const IMAGE_REL_BASED_HIGHLOW: u16 = 3;

/// 一个节。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// 节名（去掉结尾的 NUL）。
    pub name: String,
    /// 节的 RVA。
    pub virtual_address: u32,
    /// 节在内存中的大小。
    pub virtual_size: u32,
    /// 节在文件中的偏移。
    pub raw_offset: u32,
    /// 节在文件中的大小。
    pub raw_size: u32,
    /// 节属性标志。
    pub characteristics: u32,
}

impl Section {
    /// 节是否可执行。
    pub fn is_executable(&self) -> bool {
        self.characteristics & IMAGE_SCN_MEM_EXECUTE != 0
    }

    /// 节是否可写。
    pub fn is_writable(&self) -> bool {
        self.characteristics & IMAGE_SCN_MEM_WRITE != 0
    }

    /// 节是否为文件中有内容的数据节（非代码、非未初始化数据）。
    pub fn is_initialized_data(&self) -> bool {
        !self.is_executable()
            && self.characteristics & IMAGE_SCN_CNT_UNINITIALIZED_DATA == 0
            && self.raw_size > 0
    }

    /// 文件中实际存在的字节对应的 RVA 区间长度。
    fn mapped_len(&self) -> u32 {
        if self.virtual_size == 0 {
            self.raw_size
        } else {
            self.raw_size.min(self.virtual_size)
        }
    }

    fn contains_mapped_rva(&self, rva: u32) -> bool {
        rva >= self.virtual_address
            && u64::from(rva - self.virtual_address) < self.mapped_len() as u64
    }
}

/// 数据目录项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataDirectory {
    /// 目录 RVA。
    pub rva: u32,
    /// 目录大小。
    pub size: u32,
}

/// 导出项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    /// 导出名；按序号导出时为 `None`。
    pub name: Option<String>,
    /// 导出序号（已加上 Base）。
    pub ordinal: u32,
    /// 函数 RVA；转发导出时指向转发字符串。
    pub rva: u32,
    /// 转发目标，例如 `NTDLL.RtlAllocateHeap`。
    pub forwarder: Option<String>,
}

/// 导入的一个符号。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportSymbol {
    /// 按名称导入。
    Name {
        /// 提示序号。
        hint: u16,
        /// 符号名。
        name: String,
    },
    /// 按序号导入。
    Ordinal(u16),
}

/// 从一个 DLL 导入的全部符号。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    /// DLL 名。
    pub dll: String,
    /// 导入符号。
    pub symbols: Vec<ImportSymbol>,
}

/// `.pdata` 中的一个函数范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeFunction {
    /// 起始 RVA（含）。
    pub begin: u32,
    /// 结束 RVA（不含）。
    pub end: u32,
    /// 展开信息 RVA。
    pub unwind_info: u32,
}

/// 解析后的 PE32+ 映像，持有整个文件内容。
#[derive(Debug)]
pub struct PeImage {
    data: Vec<u8>,
    image_base: u64,
    size_of_image: u32,
    size_of_headers: u32,
    sections: Vec<Section>,
    directories: Vec<DataDirectory>,
}

impl PeImage {
    /// 读取并解析文件。
    pub fn open(path: &Path) -> Result<Self, GameError> {
        let data = fs::read(path).map_err(io_error(path))?;
        Self::parse(data)
    }

    /// 解析内存中的文件内容。
    pub fn parse(data: Vec<u8>) -> Result<Self, GameError> {
        let d = data.as_slice();
        if u16_at(d, 0, "DOS 头")? != 0x5A4D {
            return Err(invalid("缺少 MZ 签名"));
        }
        let nt = u64::from(u32_at(d, 0x3C, "DOS 头")?);
        if u32_at(d, nt, "NT 头")? != 0x0000_4550 {
            return Err(invalid("缺少 PE 签名"));
        }
        let file_header = nt + 4;
        let machine = u16_at(d, file_header, "COFF 文件头")?;
        if machine != IMAGE_FILE_MACHINE_AMD64 {
            return Err(invalid(format!("机器类型 0x{machine:04X} 不是 x64")));
        }
        let section_count = u16_at(d, file_header + 2, "COFF 文件头")?;
        if section_count == 0 || section_count > MAX_SECTIONS {
            return Err(invalid(format!("节数量 {section_count} 不合理")));
        }
        let optional_size = u64::from(u16_at(d, file_header + 16, "COFF 文件头")?);
        let optional = file_header + 20;
        if u16_at(d, optional, "可选头")? != PE32_PLUS_MAGIC {
            return Err(invalid("可选头不是 PE32+"));
        }
        let image_base = u64_at(d, optional + 24, "可选头")?;
        let size_of_image = u32_at(d, optional + 56, "可选头")?;
        let size_of_headers = u32_at(d, optional + 60, "可选头")?;
        let directory_count = u32_at(d, optional + 108, "可选头")?;
        if directory_count > MAX_DATA_DIRECTORIES
            || optional_size < OPTIONAL_HEADER_FIXED_SIZE + 8 * u64::from(directory_count)
        {
            return Err(invalid(format!(
                "数据目录数量 {directory_count} 与可选头大小 {optional_size} 不符"
            )));
        }
        let mut directories = Vec::with_capacity(directory_count as usize);
        for i in 0..u64::from(directory_count) {
            let at = optional + OPTIONAL_HEADER_FIXED_SIZE + 8 * i;
            directories.push(DataDirectory {
                rva: u32_at(d, at, "数据目录")?,
                size: u32_at(d, at + 4, "数据目录")?,
            });
        }

        let table = optional + optional_size;
        let mut sections = Vec::with_capacity(usize::from(section_count));
        for i in 0..u64::from(section_count) {
            let at = table + i * SECTION_HEADER_SIZE;
            let raw_name = slice(d, at, 8, "节表")?;
            let name_len = raw_name.iter().position(|&b| b == 0).unwrap_or(8);
            let section = Section {
                name: String::from_utf8_lossy(&raw_name[..name_len]).into_owned(),
                virtual_size: u32_at(d, at + 8, "节表")?,
                virtual_address: u32_at(d, at + 12, "节表")?,
                raw_size: u32_at(d, at + 16, "节表")?,
                raw_offset: u32_at(d, at + 20, "节表")?,
                characteristics: u32_at(d, at + 36, "节表")?,
            };
            if section.raw_size > 0 {
                slice(
                    d,
                    u64::from(section.raw_offset),
                    u64::from(section.raw_size),
                    "节数据",
                )?;
            }
            sections.push(section);
        }

        Ok(Self {
            data,
            image_base,
            size_of_image,
            size_of_headers,
            sections,
            directories,
        })
    }

    /// 文件全部字节。
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    /// 首选加载基址。
    pub fn image_base(&self) -> u64 {
        self.image_base
    }

    /// 映像大小。
    pub fn size_of_image(&self) -> u32 {
        self.size_of_image
    }

    /// 节表。
    pub fn sections(&self) -> &[Section] {
        &self.sections
    }

    /// 指定数据目录；不存在或为空时返回 `None`。
    pub fn data_directory(&self, index: usize) -> Option<DataDirectory> {
        self.directories
            .get(index)
            .copied()
            .filter(|dir| dir.rva != 0 && dir.size != 0)
    }

    /// RVA 所在的节（只考虑文件中有内容的部分）。
    pub fn section_for_rva(&self, rva: u32) -> Option<&Section> {
        self.sections.iter().find(|s| s.contains_mapped_rva(rva))
    }

    /// RVA 转文件偏移；落在未映射到文件内容的区域时报错。
    pub fn rva_to_offset(&self, rva: u32) -> Result<u64, GameError> {
        if rva < self.size_of_headers && u64::from(rva) < self.data.len() as u64 {
            return Ok(u64::from(rva));
        }
        self.section_for_rva(rva)
            .map(|s| u64::from(s.raw_offset) + u64::from(rva - s.virtual_address))
            .ok_or_else(|| invalid(format!("RVA 0x{rva:08X} 不在任何节的文件内容中")))
    }

    /// 文件偏移转 RVA。
    pub fn offset_to_rva(&self, offset: u64) -> Result<u32, GameError> {
        if offset < u64::from(self.size_of_headers) && offset < self.data.len() as u64 {
            return u32::try_from(offset).map_err(|_| invalid("文件偏移超出范围"));
        }
        self.sections
            .iter()
            .find(|s| {
                offset >= u64::from(s.raw_offset)
                    && offset - u64::from(s.raw_offset) < u64::from(s.mapped_len())
            })
            .and_then(|s| {
                u32::try_from(offset - u64::from(s.raw_offset))
                    .ok()
                    .and_then(|delta| s.virtual_address.checked_add(delta))
            })
            .ok_or_else(|| invalid(format!("文件偏移 0x{offset:X} 不属于任何节")))
    }

    /// 以首选基址计算的虚拟地址转 RVA。
    pub fn va_to_rva(&self, va: u64) -> Result<u32, GameError> {
        va.checked_sub(self.image_base)
            .filter(|rva| *rva < u64::from(self.size_of_image))
            .and_then(|rva| u32::try_from(rva).ok())
            .ok_or_else(|| invalid(format!("虚拟地址 0x{va:X} 不在映像范围内")))
    }

    /// 虚拟地址转文件偏移。
    pub fn va_to_offset(&self, va: u64) -> Result<u64, GameError> {
        self.rva_to_offset(self.va_to_rva(va)?)
    }

    /// 读取 RVA 处的 `len` 字节；整个范围必须位于同一节的文件内容中。
    pub fn read_rva(&self, rva: u32, len: u64, context: &'static str) -> Result<&[u8], GameError> {
        let offset = self.rva_to_offset(rva)?;
        if let Some(section) = self.section_for_rva(rva) {
            let end = u64::from(rva) + len;
            let section_end = u64::from(section.virtual_address) + u64::from(section.mapped_len());
            if end > section_end {
                return Err(GameError::OutOfBounds {
                    context,
                    offset,
                    len,
                    size: section_end - u64::from(rva),
                });
            }
        }
        slice(&self.data, offset, len, context)
    }

    /// 读取虚拟地址处的 `len` 字节。
    pub fn read_va(&self, va: u64, len: u64, context: &'static str) -> Result<&[u8], GameError> {
        self.read_rva(self.va_to_rva(va)?, len, context)
    }

    /// 读取虚拟地址处的 u64。
    pub fn u64_at_va(&self, va: u64, context: &'static str) -> Result<u64, GameError> {
        u64_at(self.read_va(va, 8, context)?, 0, context)
    }

    /// 读取虚拟地址处的 u32。
    pub fn u32_at_va(&self, va: u64, context: &'static str) -> Result<u32, GameError> {
        u32_at(self.read_va(va, 4, context)?, 0, context)
    }

    fn cstr_at_rva(&self, rva: u32, context: &'static str) -> Result<String, GameError> {
        let raw = cstr_at(&self.data, self.rva_to_offset(rva)?, context)?;
        Ok(String::from_utf8_lossy(raw).into_owned())
    }

    /// 解析导出表；没有导出目录时返回空列表。
    pub fn exports(&self) -> Result<Vec<Export>, GameError> {
        let Some(dir) = self.data_directory(DIRECTORY_EXPORT) else {
            return Ok(Vec::new());
        };
        let header = self.read_rva(dir.rva, 40, "导出目录")?;
        let base = u32_at(header, 16, "导出目录")?;
        let function_count = u32_at(header, 20, "导出目录")?;
        let name_count = u32_at(header, 24, "导出目录")?;
        let functions_rva = u32_at(header, 28, "导出目录")?;
        let names_rva = u32_at(header, 32, "导出目录")?;
        let ordinals_rva = u32_at(header, 36, "导出目录")?;

        let functions =
            self.read_rva(functions_rva, 4 * u64::from(function_count), "导出地址表")?;
        let (names, ordinals) = if name_count == 0 {
            (&[][..], &[][..])
        } else {
            (
                self.read_rva(names_rva, 4 * u64::from(name_count), "导出名称表")?,
                self.read_rva(ordinals_rva, 2 * u64::from(name_count), "导出序号表")?,
            )
        };
        let mut export_names: Vec<Option<String>> = vec![None; function_count as usize];
        for i in 0..u64::from(name_count) {
            let index = u16_at(ordinals, 2 * i, "导出序号表")?;
            let name = self.cstr_at_rva(u32_at(names, 4 * i, "导出名称表")?, "导出名称")?;
            let slot = export_names
                .get_mut(usize::from(index))
                .ok_or_else(|| invalid(format!("导出序号 {index} 超出地址表")))?;
            *slot = Some(name);
        }

        let dir_end = u64::from(dir.rva) + u64::from(dir.size);
        let mut exports = Vec::new();
        for (i, name) in export_names.into_iter().enumerate() {
            let rva = u32_at(functions, 4 * i as u64, "导出地址表")?;
            if rva == 0 {
                continue;
            }
            let forwarder = if rva >= dir.rva && u64::from(rva) < dir_end {
                Some(self.cstr_at_rva(rva, "导出转发名")?)
            } else {
                None
            };
            exports.push(Export {
                name,
                ordinal: base.wrapping_add(i as u32),
                rva,
                forwarder,
            });
        }
        Ok(exports)
    }

    /// 按名称查找导出函数的 RVA。
    pub fn export_rva(&self, name: &str) -> Result<Option<u32>, GameError> {
        Ok(self
            .exports()?
            .into_iter()
            .find(|e| e.name.as_deref() == Some(name) && e.forwarder.is_none())
            .map(|e| e.rva))
    }

    /// 解析导入表；没有导入目录时返回空列表。
    pub fn imports(&self) -> Result<Vec<Import>, GameError> {
        let Some(dir) = self.data_directory(DIRECTORY_IMPORT) else {
            return Ok(Vec::new());
        };
        let max_descriptors = u64::from(dir.size) / 20;
        let mut imports = Vec::new();
        for i in 0..max_descriptors {
            let desc = self.read_rva(dir.rva.wrapping_add((20 * i) as u32), 20, "导入描述符")?;
            let original_thunk = u32_at(desc, 0, "导入描述符")?;
            let name_rva = u32_at(desc, 12, "导入描述符")?;
            let first_thunk = u32_at(desc, 16, "导入描述符")?;
            if original_thunk == 0 && name_rva == 0 && first_thunk == 0 {
                break;
            }
            let dll = self.cstr_at_rva(name_rva, "导入 DLL 名")?;
            let thunk_rva = if original_thunk != 0 {
                original_thunk
            } else {
                first_thunk
            };
            let mut symbols = Vec::new();
            let mut at = self.rva_to_offset(thunk_rva)?;
            loop {
                let thunk = u64_at(&self.data, at, "导入名称表")?;
                if thunk == 0 {
                    break;
                }
                if thunk & IMPORT_BY_ORDINAL != 0 {
                    symbols.push(ImportSymbol::Ordinal((thunk & 0xFFFF) as u16));
                } else {
                    let hint_rva = u32::try_from(thunk & 0x7FFF_FFFF)
                        .map_err(|_| invalid("导入名称 RVA 无效"))?;
                    let hint = u16_at(&self.data, self.rva_to_offset(hint_rva)?, "导入提示")?;
                    let name = self.cstr_at_rva(hint_rva.wrapping_add(2), "导入名称")?;
                    symbols.push(ImportSymbol::Name { hint, name });
                }
                at += 8;
            }
            imports.push(Import { dll, symbols });
        }
        Ok(imports)
    }

    /// 解析 `.pdata` 异常目录，按起始地址排序返回。
    pub fn runtime_functions(&self) -> Result<Vec<RuntimeFunction>, GameError> {
        let Some(dir) = self.data_directory(DIRECTORY_EXCEPTION) else {
            return Ok(Vec::new());
        };
        if dir.size % 12 != 0 {
            return Err(invalid(format!("异常目录大小 {} 不是 12 的倍数", dir.size)));
        }
        let raw = self.read_rva(dir.rva, u64::from(dir.size), "异常目录")?;
        let mut functions = Vec::with_capacity(raw.len() / 12);
        for i in 0..(raw.len() / 12) as u64 {
            let begin = u32_at(raw, 12 * i, "异常目录")?;
            let end = u32_at(raw, 12 * i + 4, "异常目录")?;
            let unwind_info = u32_at(raw, 12 * i + 8, "异常目录")?;
            if end < begin {
                return Err(invalid(format!(
                    "函数范围 0x{begin:08X}..0x{end:08X} 结束早于开始"
                )));
            }
            functions.push(RuntimeFunction {
                begin,
                end,
                unwind_info,
            });
        }
        functions.sort_by_key(|f| f.begin);
        Ok(functions)
    }

    /// `[rva, rva + len)` 中是否有字节会被基址重定位改写。加载器按实际基址修补这些字节，
    /// 进程内读到的内容与磁盘文件不同，按固定窗口计算的代码摘要在两端就不可比较。
    pub fn relocation_overlaps(&self, rva: u32, len: u32) -> Result<bool, GameError> {
        let Some(dir) = self.data_directory(DIRECTORY_BASERELOC) else {
            return Ok(false);
        };
        let raw = self.read_rva(dir.rva, u64::from(dir.size), "重定位目录")?;
        let start = u64::from(rva);
        let end = start + u64::from(len);
        let total = raw.len() as u64;
        let mut at = 0u64;
        while at + RELOC_BLOCK_HEADER <= total {
            let page = u64::from(u32_at(raw, at, "重定位块")?);
            let size = u64::from(u32_at(raw, at + 4, "重定位块")?);
            if page == 0 && size == 0 {
                // 有的链接器用全 0 块结束目录。
                break;
            }
            if size < RELOC_BLOCK_HEADER || size % 2 != 0 || at + size > total {
                return Err(invalid(format!("重定位块大小 {size} 无效")));
            }
            // 一个块只描述一页；页内最后一项最多再跨出 8 字节，先按页范围粗筛。
            if page < end && page + RELOC_PAGE + 8 > start {
                let mut entry_at = at + RELOC_BLOCK_HEADER;
                while entry_at < at + size {
                    let entry = u16_at(raw, entry_at, "重定位项")?;
                    entry_at += 2;
                    let width = match entry >> 12 {
                        IMAGE_REL_BASED_ABSOLUTE => continue,
                        IMAGE_REL_BASED_HIGHLOW => 4,
                        // DIR64 与未知类型都按 8 字节计：宁可多报，也不漏掉被改写的字节。
                        _ => 8,
                    };
                    let spot = page + u64::from(entry & 0x0FFF);
                    if spot < end && spot + width > start {
                        return Ok(true);
                    }
                }
            }
            at += size;
        }
        Ok(false)
    }
}

/// 在已排序的函数表中查找包含 `rva` 的函数。
pub fn function_containing(functions: &[RuntimeFunction], rva: u32) -> Option<RuntimeFunction> {
    let index = functions.partition_point(|f| f.begin <= rva);
    index
        .checked_sub(1)
        .and_then(|i| functions.get(i))
        .filter(|f| rva < f.end)
        .copied()
}

fn invalid(reason: impl Into<String>) -> GameError {
    GameError::InvalidPe {
        reason: reason.into(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 构造最小 PE32+ 样本的工具：一个 `.text` 与一个 `.data` 节，可选导出、导入与 `.pdata`。
    pub(crate) struct PeBuilder {
        pub image_base: u64,
        /// `.data` 节内容（RVA 0x2000，文件偏移 0x400）。
        pub data: Vec<u8>,
        pub directories: Vec<(usize, u32, u32)>,
    }

    pub(crate) const DATA_RVA: u32 = 0x2000;
    const DATA_RAW: u32 = 0x400;

    impl PeBuilder {
        pub(crate) fn new() -> Self {
            Self {
                image_base: 0x1_8000_0000,
                data: Vec::new(),
                directories: Vec::new(),
            }
        }

        pub(crate) fn build(&self) -> Vec<u8> {
            let data_len = (self.data.len() as u32).div_ceil(0x200).max(1) * 0x200;
            let mut out = vec![0u8; (DATA_RAW + data_len) as usize];
            out[0..2].copy_from_slice(b"MZ");
            out[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
            out[0x80..0x84].copy_from_slice(b"PE\0\0");
            let fh = 0x84;
            out[fh..fh + 2].copy_from_slice(&IMAGE_FILE_MACHINE_AMD64.to_le_bytes());
            out[fh + 2..fh + 4].copy_from_slice(&2u16.to_le_bytes());
            out[fh + 16..fh + 18].copy_from_slice(&240u16.to_le_bytes());
            let opt = fh + 20;
            out[opt..opt + 2].copy_from_slice(&PE32_PLUS_MAGIC.to_le_bytes());
            out[opt + 24..opt + 32].copy_from_slice(&self.image_base.to_le_bytes());
            let size_of_image = DATA_RVA + data_len.max(0x1000);
            out[opt + 56..opt + 60].copy_from_slice(&size_of_image.to_le_bytes());
            out[opt + 60..opt + 64].copy_from_slice(&0x200u32.to_le_bytes());
            out[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());
            for &(index, rva, size) in &self.directories {
                let at = opt + 112 + 8 * index;
                out[at..at + 4].copy_from_slice(&rva.to_le_bytes());
                out[at + 4..at + 8].copy_from_slice(&size.to_le_bytes());
            }
            let table = opt + 240;
            let mut section =
                |i: usize, name: &[u8], vsize: u32, va: u32, rsize: u32, raw: u32, ch: u32| {
                    let at = table + 40 * i;
                    out[at..at + name.len()].copy_from_slice(name);
                    out[at + 8..at + 12].copy_from_slice(&vsize.to_le_bytes());
                    out[at + 12..at + 16].copy_from_slice(&va.to_le_bytes());
                    out[at + 16..at + 20].copy_from_slice(&rsize.to_le_bytes());
                    out[at + 20..at + 24].copy_from_slice(&raw.to_le_bytes());
                    out[at + 36..at + 40].copy_from_slice(&ch.to_le_bytes());
                };
            section(0, b".text", 0x100, 0x1000, 0x200, 0x200, 0x6000_0020);
            section(
                1,
                b".data",
                data_len,
                DATA_RVA,
                data_len,
                DATA_RAW,
                0xC000_0040,
            );
            out[DATA_RAW as usize..DATA_RAW as usize + self.data.len()].copy_from_slice(&self.data);
            out
        }
    }

    fn put_u32(buf: &mut Vec<u8>, at: usize, value: u32) {
        if buf.len() < at + 4 {
            buf.resize(at + 4, 0);
        }
        buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u64(buf: &mut Vec<u8>, at: usize, value: u64) {
        if buf.len() < at + 8 {
            buf.resize(at + 8, 0);
        }
        buf[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn put_bytes(buf: &mut Vec<u8>, at: usize, bytes: &[u8]) {
        if buf.len() < at + bytes.len() {
            buf.resize(at + bytes.len(), 0);
        }
        buf[at..at + bytes.len()].copy_from_slice(bytes);
    }

    #[test]
    fn parses_minimal_image_and_converts_addresses() {
        let mut builder = PeBuilder::new();
        builder.data = vec![0xAB; 16];
        let pe = PeImage::parse(builder.build()).unwrap();
        assert_eq!(pe.image_base(), 0x1_8000_0000);
        assert_eq!(pe.sections().len(), 2);
        assert_eq!(pe.sections()[1].name, ".data");
        assert!(pe.sections()[0].is_executable());
        assert!(pe.sections()[1].is_initialized_data());
        assert_eq!(pe.rva_to_offset(DATA_RVA + 4).unwrap(), 0x404);
        assert_eq!(pe.offset_to_rva(0x404).unwrap(), DATA_RVA + 4);
        assert_eq!(pe.va_to_offset(0x1_8000_0000 + 0x2001).unwrap(), 0x401);
        assert_eq!(pe.u32_at_va(0x1_8000_2000, "t").unwrap(), 0xABAB_ABAB);
        assert!(pe.rva_to_offset(0x9000).is_err());
        assert!(pe.va_to_offset(0x10).is_err());
        assert!(pe.read_rva(DATA_RVA + 0x1F0, 0x20, "t").is_err());
    }

    #[test]
    fn parses_exports_imports_and_pdata() {
        let mut d = Vec::new();
        // 导出目录位于 .data + 0x00，名称、地址表随后。
        put_u32(&mut d, 16, 1); // Base
        put_u32(&mut d, 20, 2); // NumberOfFunctions
        put_u32(&mut d, 24, 1); // NumberOfNames
        put_u32(&mut d, 28, DATA_RVA + 0x40);
        put_u32(&mut d, 32, DATA_RVA + 0x50);
        put_u32(&mut d, 36, DATA_RVA + 0x58);
        put_u32(&mut d, 0x40, 0x1010);
        put_u32(&mut d, 0x44, 0x1020);
        put_u32(&mut d, 0x50, DATA_RVA + 0x60);
        put_bytes(&mut d, 0x58, &1u16.to_le_bytes());
        put_bytes(&mut d, 0x60, b"il2cpp_init\0");
        // 导入描述符位于 .data + 0x80。
        put_u32(&mut d, 0x80, DATA_RVA + 0xC0);
        put_u32(&mut d, 0x80 + 12, DATA_RVA + 0xE0);
        put_u32(&mut d, 0x80 + 16, DATA_RVA + 0xC0);
        put_u64(&mut d, 0xC0, u64::from(DATA_RVA + 0xF0));
        put_u64(&mut d, 0xC8, IMPORT_BY_ORDINAL | 7);
        put_u64(&mut d, 0xD0, 0);
        put_bytes(&mut d, 0xE0, b"KERNEL32.dll\0");
        put_bytes(&mut d, 0xF0, &3u16.to_le_bytes());
        put_bytes(&mut d, 0xF2, b"ReadFile\0");
        // .pdata 位于 .data + 0x100，故意乱序。
        for (i, (b, e)) in [(0x1040u32, 0x1050u32), (0x1000, 0x1030)]
            .iter()
            .enumerate()
        {
            put_u32(&mut d, 0x100 + 12 * i, *b);
            put_u32(&mut d, 0x104 + 12 * i, *e);
            put_u32(&mut d, 0x108 + 12 * i, DATA_RVA);
        }
        let mut builder = PeBuilder::new();
        builder.data = d;
        builder.directories = vec![
            (DIRECTORY_EXPORT, DATA_RVA, 0x40),
            (DIRECTORY_IMPORT, DATA_RVA + 0x80, 40),
            (DIRECTORY_EXCEPTION, DATA_RVA + 0x100, 24),
        ];
        let pe = PeImage::parse(builder.build()).unwrap();

        let exports = pe.exports().unwrap();
        assert_eq!(exports.len(), 2);
        assert_eq!(exports[0].name, None);
        assert_eq!(exports[0].ordinal, 1);
        assert_eq!(exports[1].name.as_deref(), Some("il2cpp_init"));
        assert_eq!(pe.export_rva("il2cpp_init").unwrap(), Some(0x1020));
        assert_eq!(pe.export_rva("missing").unwrap(), None);

        let imports = pe.imports().unwrap();
        assert_eq!(imports.len(), 1);
        assert_eq!(imports[0].dll, "KERNEL32.dll");
        assert_eq!(
            imports[0].symbols,
            vec![
                ImportSymbol::Name {
                    hint: 3,
                    name: "ReadFile".to_owned()
                },
                ImportSymbol::Ordinal(7)
            ]
        );

        let functions = pe.runtime_functions().unwrap();
        assert_eq!(functions[0].begin, 0x1000);
        assert_eq!(function_containing(&functions, 0x1010).unwrap().end, 0x1030);
        assert!(function_containing(&functions, 0x1035).is_none());
        assert_eq!(function_containing(&functions, 0x1040).unwrap().end, 0x1050);
        assert!(function_containing(&functions, 0x0FFF).is_none());
    }

    #[test]
    fn rejects_bad_signatures_and_machine() {
        let good = PeBuilder::new().build();
        let mut no_mz = good.clone();
        no_mz[0] = b'X';
        assert!(matches!(
            PeImage::parse(no_mz),
            Err(GameError::InvalidPe { .. })
        ));
        let mut no_pe = good.clone();
        no_pe[0x80] = b'X';
        assert!(matches!(
            PeImage::parse(no_pe),
            Err(GameError::InvalidPe { .. })
        ));
        let mut x86 = good.clone();
        x86[0x84..0x86].copy_from_slice(&0x014Cu16.to_le_bytes());
        assert!(matches!(
            PeImage::parse(x86),
            Err(GameError::InvalidPe { .. })
        ));
        let mut pe32 = good;
        pe32[0x98..0x9A].copy_from_slice(&0x10Bu16.to_le_bytes());
        assert!(matches!(
            PeImage::parse(pe32),
            Err(GameError::InvalidPe { .. })
        ));
    }

    #[test]
    fn rejects_truncated_and_out_of_bounds_images() {
        let good = PeBuilder::new().build();
        for len in [0, 1, 0x3E, 0x82, 0x90, 0x100, 0x200, 0x500] {
            let result = PeImage::parse(good[..len.min(good.len())].to_vec());
            assert!(result.is_err(), "截断到 {len} 字节应失败");
        }
        let mut bad_lfanew = good.clone();
        bad_lfanew[0x3C..0x40].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
        assert!(matches!(
            PeImage::parse(bad_lfanew),
            Err(GameError::OutOfBounds { .. })
        ));

        let mut builder = PeBuilder::new();
        builder.directories = vec![
            (DIRECTORY_EXPORT, 0x7000, 0x40),
            (DIRECTORY_EXCEPTION, DATA_RVA, 13),
        ];
        let pe = PeImage::parse(builder.build()).unwrap();
        assert!(pe.exports().is_err());
        assert!(pe.runtime_functions().is_err());

        let mut d = Vec::new();
        put_u32(&mut d, 20, 0x4000_0000);
        put_u32(&mut d, 28, DATA_RVA + 0x40);
        let mut builder = PeBuilder::new();
        builder.data = d;
        builder.directories = vec![(DIRECTORY_EXPORT, DATA_RVA, 0x40)];
        let pe = PeImage::parse(builder.build()).unwrap();
        assert!(pe.exports().is_err());
    }

    /// 虚构的重定位目录：页 0x1000 有一个 DIR64 项（偏移 0x80）与一个填充项，
    /// 页 0x3000 有一个 HIGHLOW 项（偏移 0x10），随后是全 0 结束块。
    fn relocated_image(block_size: u32) -> PeImage {
        let mut d = Vec::new();
        put_u32(&mut d, 0, 0x1000);
        put_u32(&mut d, 4, block_size);
        put_bytes(&mut d, 8, &((10u16 << 12) | 0x80).to_le_bytes());
        put_bytes(&mut d, 10, &0u16.to_le_bytes());
        put_u32(&mut d, 12, 0x3000);
        put_u32(&mut d, 16, 10);
        put_bytes(&mut d, 20, &((3u16 << 12) | 0x10).to_le_bytes());
        put_u32(&mut d, 22, 0);
        put_u32(&mut d, 26, 0);
        let mut builder = PeBuilder::new();
        builder.data = d;
        builder.directories = vec![(DIRECTORY_BASERELOC, DATA_RVA, 30)];
        PeImage::parse(builder.build()).unwrap()
    }

    #[test]
    fn detects_relocations_inside_a_window() {
        let pe = relocated_image(12);
        assert!(pe.relocation_overlaps(0x1080, 64).unwrap());
        // DIR64 项改写 0x1080..0x1088，窗口只要碰到其中一个字节就算。
        assert!(pe.relocation_overlaps(0x1041, 64).unwrap());
        assert!(pe.relocation_overlaps(0x1087, 1).unwrap());
        assert!(!pe.relocation_overlaps(0x1040, 64).unwrap());
        assert!(!pe.relocation_overlaps(0x1088, 64).unwrap());
        assert!(pe.relocation_overlaps(0x3012, 4).unwrap());
        assert!(!pe.relocation_overlaps(0x3014, 64).unwrap());
        assert!(!pe.relocation_overlaps(0x2000, 0x1000).unwrap());

        let none = PeImage::parse(PeBuilder::new().build()).unwrap();
        assert!(!none.relocation_overlaps(0x1000, 64).unwrap());
        assert!(relocated_image(7).relocation_overlaps(0x1080, 64).is_err());
        assert!(
            relocated_image(0x400)
                .relocation_overlaps(0x1080, 64)
                .is_err()
        );
    }
}
