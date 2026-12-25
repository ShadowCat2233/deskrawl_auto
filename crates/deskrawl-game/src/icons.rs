//! 运行时物品图标提取与缓存（`docs/m10a-spike.md`、`docs/catalog-spec.md`）。
//!
//! 从 Unity 6000.3 的 `Sprite`（类 ID 213）与 `Texture2D`（类 ID 28）读取像素数据，
//! 解码 `RGBA32`、`DXT1/BC1` 与 `DXT5/BC3` 三种格式，做垂直翻转、可选子矩形裁剪与
//! 等比例下采样（最大 128×128），编码为 PNG 缓存到 `<数据目录>\runtime\item-icons\`。
//! 图标与索引仅留在本机运行时目录，不写入日志，不进入仓库。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use deskrawl_core::CatalogSource;
use serde::{Deserialize, Serialize};

use crate::assets::{CLASS_SPRITE, CLASS_TEXTURE_2D, PPtr, SerializedFile};
use crate::error::GameError;

/// 图标缓存索引文件名。
pub const ICON_INDEX_FILE: &str = "index.json";
/// 图标缓存索引结构版本。
pub const ICON_CACHE_SCHEMA: u64 = 1;
/// 输出图标的最大边长（像素）。
pub const MAX_ICON_SIZE: u32 = 128;
/// 单个资源名允许的最大长度。
pub const MAX_ASSET_NAME_LEN: usize = 128;
/// 单张源贴图允许的最大边长，防止异常文件耗尽内存。
const MAX_TEXTURE_DIM: u32 = 4096;
/// 单张流式贴图允许读取的最大字节数。
const MAX_STREAM_BYTES: usize = 64 * 1024 * 1024;
const MAX_INDEX_BYTES: u64 = 8 * 1024 * 1024;

/// Unity `TextureFormat::RGBA32`。
pub const TEX_FMT_RGBA32: i32 = 4;
/// Unity `TextureFormat::DXT1`（BC1）。
pub const TEX_FMT_DXT1: i32 = 10;
/// Unity `TextureFormat::DXT5`（BC3）。
pub const TEX_FMT_DXT5: i32 = 12;

/// 校验资源名是否可安全用作图标文件名与接口路径参数：
/// 长度 1–128，仅含 `[A-Za-z0-9._-]`，不以 `.` 开头，不含 `..`。
pub fn is_valid_icon_asset(asset: &str) -> bool {
    if asset.is_empty() || asset.len() > MAX_ASSET_NAME_LEN {
        return false;
    }
    if asset.starts_with('.') || asset.contains("..") {
        return false;
    }
    asset
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// 图标缓存索引。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IconCacheIndex {
    /// 结构版本（[`ICON_CACHE_SCHEMA`]）。
    pub schema: u64,
    /// 来源指纹（与物品目录一致）。
    pub source: CatalogSource,
    /// 已成功缓存的资源名列表（排序后）。
    pub icons: Vec<String>,
    /// 本次提取统计。
    pub stats: IconExtractStats,
}

/// 图标提取统计（不含任何游戏文本或资源名）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IconExtractStats {
    /// 已写入 PNG 的图标数。
    pub extracted: usize,
    /// 引用为空、图集对象或定位失败而跳过的图标数。
    pub skipped: usize,
    /// 贴图压缩格式暂不支持而跳过的图标数。
    pub unsupported: usize,
}

/// 已解析的 `Sprite` 对象元数据（只保留图标提取所需字段）。
#[derive(Debug, Clone, PartialEq)]
pub struct SpriteInfo {
    /// 名称。
    pub name: String,
    /// 裁剪矩形 `[x, y, width, height]`（Unity 像素坐标，左下角为原点）。
    pub rect: [f32; 4],
    /// 所属图集引用（非空时暂不裁剪）。
    pub atlas: PPtr,
    /// 目标贴图引用。
    pub texture: PPtr,
    /// 独立 alpha 贴图引用。
    pub alpha_texture: PPtr,
}

/// 已解析的 `Texture2D` 对象。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Texture2DInfo {
    /// 名称。
    pub name: String,
    /// 宽度（像素）。
    pub width: u32,
    /// 高度（像素）。
    pub height: u32,
    /// Unity `TextureFormat` 编号。
    pub format: i32,
    /// 内联像素数据。
    pub inline_data: Vec<u8>,
    /// 流式文件偏移。
    pub stream_offset: u64,
    /// 流式数据字节数。
    pub stream_size: u32,
    /// 流式文件名（如 `resources.assets.resS`）。
    pub stream_path: String,
}

/// 一张解出的 RGBA8 图像（左上角为原点，行主序）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    /// 宽度。
    pub width: u32,
    /// 高度。
    pub height: u32,
    /// `width * height * 4` 字节 RGBA 像素。
    pub pixels: Vec<u8>,
}

struct BytesReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BytesReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(len)
            .filter(|&e| e <= self.data.len())
            .ok_or_else(|| format!("偏移 {} 读取 {len} 字节越界", self.pos))?;
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn i32(&mut self) -> Result<i32, String> {
        let b = self.take(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u32(&mut self) -> Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i64(&mut self) -> Result<i64, String> {
        let b = self.take(8)?;
        Ok(i64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn u64(&mut self) -> Result<u64, String> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn f32(&mut self) -> Result<f32, String> {
        let b = self.take(4)?;
        Ok(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn align4(&mut self) -> Result<(), String> {
        let pad = (4 - self.pos % 4) % 4;
        self.take(pad).map(|_| ())
    }

    fn prefixed_bytes(&mut self) -> Result<&'a [u8], String> {
        let len = usize::try_from(self.i32()?).map_err(|_| "长度不能为负".to_owned())?;
        let bytes = self.take(len)?;
        self.align4()?;
        Ok(bytes)
    }

    fn string(&mut self) -> Result<String, String> {
        let bytes = self.prefixed_bytes()?;
        String::from_utf8(bytes.to_vec()).map_err(|_| "字符串不是 UTF-8".to_owned())
    }

    fn pptr(&mut self) -> Result<PPtr, String> {
        Ok(PPtr {
            file_id: self.i32()?,
            path_id: self.i64()?,
        })
    }
}

/// 按 Unity 6000.3 序列化布局解析 `Sprite`（类 ID 213）字节。
pub fn parse_sprite(raw: &[u8]) -> Result<SpriteInfo, String> {
    let mut r = BytesReader::new(raw);
    let name = r.string()?;
    let rect = [r.f32()?, r.f32()?, r.f32()?, r.f32()?];
    // m_Offset(8) + m_Border(16) + m_PixelsToUnits(4) + m_Pivot(8) + m_Extrude(4)
    r.take(40)?;
    let _is_polygon = r.u8()?;
    r.align4()?;
    // m_RenderDataKey: GUID(16) + i64(8)
    r.take(24)?;
    let tag_count = usize::try_from(r.i32()?).map_err(|_| "atlas_tags 数量无效".to_owned())?;
    for _ in 0..tag_count.min(4096) {
        let _ = r.string()?;
    }
    let atlas = r.pptr()?;
    let texture = r.pptr()?;
    let alpha_texture = r.pptr()?;
    Ok(SpriteInfo {
        name,
        rect,
        atlas,
        texture,
        alpha_texture,
    })
}

/// 按 Unity 6000.3 序列化布局解析 `Texture2D`（类 ID 28）字节。
pub fn parse_texture2d(raw: &[u8]) -> Result<Texture2DInfo, String> {
    let mut r = BytesReader::new(raw);
    let name = r.string()?;
    let _forced_fallback = r.i32()?;
    let width = u32::try_from(r.i32()?).map_err(|_| "贴图宽度无效".to_owned())?;
    let height = u32::try_from(r.i32()?).map_err(|_| "贴图高度无效".to_owned())?;
    if width == 0 || height == 0 || width > MAX_TEXTURE_DIM || height > MAX_TEXTURE_DIM {
        return Err(format!("贴图尺寸 {width}x{height} 超出范围"));
    }
    let _complete_image_size = r.i32()?;
    let _mips_stripped = r.i32()?;
    let format = r.i32()?;
    let _mip_count = r.i32()?;
    let _is_readable = r.u8()?;
    let _is_preprocessed = r.u8()?;
    let _ignore_mipmap_limit = r.u8()?;
    r.align4()?;
    let _mip_limit_group = r.string()?;
    let _streaming_mipmaps = r.u8()?;
    r.align4()?;
    let _streaming_prio = r.i32()?;
    let _image_count = r.i32()?;
    let _tex_dim = r.i32()?;
    // GLTextureSettings: 6 个 i32
    r.take(24)?;
    let _lightmap_format = r.i32()?;
    let _color_space = r.i32()?;
    let _platform_blob = r.prefixed_bytes()?;
    let inline_data = r.prefixed_bytes()?.to_vec();
    let stream_offset = r.u64()?;
    let stream_size = r.u32()?;
    let stream_path = r.string()?;
    Ok(Texture2DInfo {
        name,
        width,
        height,
        format,
        inline_data,
        stream_offset,
        stream_size,
        stream_path,
    })
}

/// 解码 RGB565 为 RGB8。
fn rgb565_to_rgb8(c: u16) -> [u8; 3] {
    let r = ((c >> 11) & 0x1F) as u32;
    let g = ((c >> 5) & 0x3F) as u32;
    let b = (c & 0x1F) as u32;
    [
        ((r * 255 + 15) / 31) as u8,
        ((g * 255 + 31) / 63) as u8,
        ((b * 255 + 15) / 31) as u8,
    ]
}

fn lerp_u8(a: u8, b: u8, num: u32, den: u32) -> u8 {
    ((u32::from(a) * (den - num) + u32::from(b) * num) / den) as u8
}

fn decode_bc_color_block(block: &[u8], dxt1_alpha: bool) -> [[u8; 4]; 16] {
    let c0 = u16::from_le_bytes([block[0], block[1]]);
    let c1 = u16::from_le_bytes([block[2], block[3]]);
    let bits = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);
    let rgb0 = rgb565_to_rgb8(c0);
    let rgb1 = rgb565_to_rgb8(c1);
    let palette = if !dxt1_alpha || c0 > c1 {
        [
            [rgb0[0], rgb0[1], rgb0[2], 255],
            [rgb1[0], rgb1[1], rgb1[2], 255],
            [
                lerp_u8(rgb0[0], rgb1[0], 1, 3),
                lerp_u8(rgb0[1], rgb1[1], 1, 3),
                lerp_u8(rgb0[2], rgb1[2], 1, 3),
                255,
            ],
            [
                lerp_u8(rgb0[0], rgb1[0], 2, 3),
                lerp_u8(rgb0[1], rgb1[1], 2, 3),
                lerp_u8(rgb0[2], rgb1[2], 2, 3),
                255,
            ],
        ]
    } else {
        [
            [rgb0[0], rgb0[1], rgb0[2], 255],
            [rgb1[0], rgb1[1], rgb1[2], 255],
            [
                lerp_u8(rgb0[0], rgb1[0], 1, 2),
                lerp_u8(rgb0[1], rgb1[1], 1, 2),
                lerp_u8(rgb0[2], rgb1[2], 1, 2),
                255,
            ],
            [0, 0, 0, 0],
        ]
    };
    let mut out = [[0u8; 4]; 16];
    for (i, px) in out.iter_mut().enumerate() {
        let idx = ((bits >> (i * 2)) & 0x03) as usize;
        *px = palette[idx];
    }
    out
}

fn decode_bc3_alpha_block(block: &[u8]) -> [u8; 16] {
    let a0 = block[0];
    let a1 = block[1];
    let mut palette = [0u8; 8];
    palette[0] = a0;
    palette[1] = a1;
    if a0 > a1 {
        for i in 1..=6u32 {
            palette[i as usize + 1] = lerp_u8(a0, a1, i, 7);
        }
    } else {
        for i in 1..=4u32 {
            palette[i as usize + 1] = lerp_u8(a0, a1, i, 5);
        }
        palette[6] = 0;
        palette[7] = 255;
    }
    let mut bits = 0u64;
    for i in 0..6 {
        bits |= u64::from(block[2 + i]) << (i * 8);
    }
    let mut out = [0u8; 16];
    for (i, a) in out.iter_mut().enumerate() {
        let idx = ((bits >> (i * 3)) & 0x07) as usize;
        *a = palette[idx];
    }
    out
}

/// 解码 Unity 贴图原始字节（仅取首级 mip，原点仍在左下角）为 RGBA8。
/// 不支持的格式返回 `Ok(None)`。
pub fn decode_texture_rgba(
    width: u32,
    height: u32,
    format: i32,
    data: &[u8],
) -> Result<Option<RgbaImage>, String> {
    let w = width as usize;
    let h = height as usize;
    let pixel_bytes = w
        .checked_mul(h)
        .and_then(|p| p.checked_mul(4))
        .ok_or_else(|| "贴图尺寸溢出".to_owned())?;

    let pixels = match format {
        TEX_FMT_RGBA32 => {
            if data.len() < pixel_bytes {
                return Err(format!(
                    "RGBA32 数据不足：需要 {pixel_bytes} 字节，实际 {}",
                    data.len()
                ));
            }
            data[..pixel_bytes].to_vec()
        }
        TEX_FMT_DXT1 | TEX_FMT_DXT5 => {
            let block_size = if format == TEX_FMT_DXT1 {
                8usize
            } else {
                16usize
            };
            let bx = w.div_ceil(4);
            let by = h.div_ceil(4);
            let needed = bx
                .checked_mul(by)
                .and_then(|b| b.checked_mul(block_size))
                .ok_or_else(|| "压缩贴图尺寸溢出".to_owned())?;
            if data.len() < needed {
                return Err(format!(
                    "压缩贴图数据不足：需要 {needed} 字节，实际 {}",
                    data.len()
                ));
            }
            let mut out = vec![0u8; pixel_bytes];
            for y_block in 0..by {
                for x_block in 0..bx {
                    let off = (y_block * bx + x_block) * block_size;
                    let block = &data[off..off + block_size];
                    let (alphas, colors) = if format == TEX_FMT_DXT1 {
                        (None, decode_bc_color_block(block, true))
                    } else {
                        (
                            Some(decode_bc3_alpha_block(&block[0..8])),
                            decode_bc_color_block(&block[8..16], false),
                        )
                    };
                    for py in 0..4 {
                        let y = y_block * 4 + py;
                        if y >= h {
                            continue;
                        }
                        for px in 0..4 {
                            let x = x_block * 4 + px;
                            if x >= w {
                                continue;
                            }
                            let bi = py * 4 + px;
                            let di = (y * w + x) * 4;
                            out[di..di + 3].copy_from_slice(&colors[bi][0..3]);
                            out[di + 3] = alphas.map_or(colors[bi][3], |a| a[bi]);
                        }
                    }
                }
            }
            out
        }
        _ => return Ok(None),
    };
    Ok(Some(RgbaImage {
        width,
        height,
        pixels,
    }))
}

/// 垂直翻转图像（Unity 左下角原点转为 PNG 左上角原点）。
pub fn flip_vertical(img: &RgbaImage) -> RgbaImage {
    let row_bytes = img.width as usize * 4;
    let mut out = vec![0u8; img.pixels.len()];
    for y in 0..img.height as usize {
        let src = (img.height as usize - 1 - y) * row_bytes;
        let dst = y * row_bytes;
        out[dst..dst + row_bytes].copy_from_slice(&img.pixels[src..src + row_bytes]);
    }
    RgbaImage {
        width: img.width,
        height: img.height,
        pixels: out,
    }
}

/// 按 Unity `Sprite.m_Rect`（左下角原点）裁剪子区域；覆盖整图时直接返回克隆。
pub fn crop_unity_rect(img: &RgbaImage, rect: [f32; 4]) -> RgbaImage {
    let [rx, ry, rw, rh] = rect;
    if !rx.is_finite() || !ry.is_finite() || !rw.is_finite() || !rh.is_finite() {
        return img.clone();
    }
    let x0 = rx.round().max(0.0) as u32;
    let y0 = ry.round().max(0.0) as u32;
    let cw = rw.round().max(0.0) as u32;
    let ch = rh.round().max(0.0) as u32;
    if cw == 0 || ch == 0 || (x0 == 0 && y0 == 0 && cw == img.width && ch == img.height) {
        return img.clone();
    }
    let x1 = x0.saturating_add(cw).min(img.width);
    let y1 = y0.saturating_add(ch).min(img.height);
    if x1 <= x0 || y1 <= y0 {
        return img.clone();
    }
    let out_w = x1 - x0;
    let out_h = y1 - y0;
    let mut pixels = Vec::with_capacity((out_w as usize) * (out_h as usize) * 4);
    for y in y0..y1 {
        let start = ((y as usize) * (img.width as usize) + (x0 as usize)) * 4;
        let end = start + (out_w as usize) * 4;
        pixels.extend_from_slice(&img.pixels[start..end]);
    }
    RgbaImage {
        width: out_w,
        height: out_h,
        pixels,
    }
}

/// 当宽高超过 `max_dim` 时，用盒式滤波等比例下采样。
pub fn downsample(img: &RgbaImage, max_dim: u32) -> RgbaImage {
    if max_dim == 0 || (img.width <= max_dim && img.height <= max_dim) {
        return img.clone();
    }
    let (out_w, out_h) = if img.width >= img.height {
        let h = ((u64::from(img.height) * u64::from(max_dim)) / u64::from(img.width)).max(1) as u32;
        (max_dim, h)
    } else {
        let w = ((u64::from(img.width) * u64::from(max_dim)) / u64::from(img.height)).max(1) as u32;
        (w, max_dim)
    };
    let mut out = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
    for dy in 0..out_h {
        let sy0 = (u64::from(dy) * u64::from(img.height)) / u64::from(out_h);
        let sy1 = ((u64::from(dy + 1) * u64::from(img.height)) / u64::from(out_h))
            .max(sy0 + 1)
            .min(u64::from(img.height));
        for dx in 0..out_w {
            let sx0 = (u64::from(dx) * u64::from(img.width)) / u64::from(out_w);
            let sx1 = ((u64::from(dx + 1) * u64::from(img.width)) / u64::from(out_w))
                .max(sx0 + 1)
                .min(u64::from(img.width));
            let mut sum = [0u64; 4];
            let mut count = 0u64;
            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    let i = ((sy as usize) * (img.width as usize) + (sx as usize)) * 4;
                    for (c, acc) in sum.iter_mut().enumerate() {
                        *acc += u64::from(img.pixels[i + c]);
                    }
                    count += 1;
                }
            }
            let di = ((dy as usize) * (out_w as usize) + (dx as usize)) * 4;
            for (c, acc) in sum.iter().enumerate() {
                out[di + c] = (*acc / count.max(1)) as u8;
            }
        }
    }
    RgbaImage {
        width: out_w,
        height: out_h,
        pixels: out,
    }
}

/// 将 RGBA8 图像编码为 PNG 字节。
pub fn encode_png(img: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, img.width, img.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("写入 PNG 文件头失败：{e}"))?;
        writer
            .write_image_data(&img.pixels)
            .map_err(|e| format!("写入 PNG 像素失败：{e}"))?;
    }
    Ok(bytes)
}

/// 从内联数据或同目录 `.resS` 流式文件读取贴图像素字节。
fn read_texture_bytes(data_dir: &Path, tex: &Texture2DInfo) -> Result<Vec<u8>, String> {
    if !tex.inline_data.is_empty() {
        return Ok(tex.inline_data.clone());
    }
    if tex.stream_path.is_empty() || tex.stream_size == 0 {
        return Err("贴图既无内联像素也无流式数据".to_owned());
    }
    let size = usize::try_from(tex.stream_size).map_err(|_| "流式数据大小溢出".to_owned())?;
    if size > MAX_STREAM_BYTES {
        return Err(format!("流式贴图过大（{size} 字节）"));
    }
    // 仅允许读取 data_dir 下的单个文件名，拒绝路径穿越。
    let file_name = tex
        .stream_path
        .rsplit(['/', '\\'])
        .next()
        .filter(|n| !n.is_empty() && !n.contains("..") && *n != ".")
        .ok_or_else(|| "流式贴图文件名非法".to_owned())?;
    let path = data_dir.join(file_name);
    let mut file = File::open(&path).map_err(|e| format!("打开流式文件 {file_name} 失败：{e}"))?;
    file.seek(SeekFrom::Start(tex.stream_offset))
        .map_err(|e| format!("定位流式文件 {file_name} 失败：{e}"))?;
    let mut buf = vec![0u8; size];
    file.read_exact(&mut buf)
        .map_err(|e| format!("读取流式文件 {file_name} 失败：{e}"))?;
    Ok(buf)
}

/// 读取图标缓存索引；不存在、损坏、schema 不符或来源指纹不符时返回 `None`。
pub fn read_icon_index(cache_dir: &Path, source: &CatalogSource) -> Option<IconCacheIndex> {
    let path = cache_dir.join(ICON_INDEX_FILE);
    let meta = fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MAX_INDEX_BYTES {
        return None;
    }
    let bytes = fs::read(&path).ok()?;
    let index: IconCacheIndex = serde_json::from_slice(&bytes).ok()?;
    if index.schema != ICON_CACHE_SCHEMA || index.source != *source {
        return None;
    }
    Some(index)
}

/// 清理图标缓存目录中的旧 `.png` 与索引（只清理该可再生运行时缓存目录本身）。
fn clear_icon_cache_dir(cache_dir: &Path) -> Result<(), GameError> {
    if !cache_dir.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(cache_dir).map_err(|source| GameError::CacheWrite {
        path: cache_dir.to_path_buf(),
        source,
    })? {
        let entry = entry.map_err(|source| GameError::CacheWrite {
            path: cache_dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if path.is_file() {
            let _ = fs::remove_file(&path);
        }
    }
    Ok(())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), GameError> {
    let fail = |source| GameError::CacheWrite {
        path: path.to_path_buf(),
        source,
    };
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir).map_err(fail)?;
    }
    let mut temp = path.as_os_str().to_owned();
    temp.push(format!(".tmp-{}", std::process::id()));
    let temp = PathBuf::from(temp);
    fs::write(&temp, bytes).map_err(fail)?;
    if let Err(err) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(fail(err));
    }
    Ok(())
}

fn resolve_target(
    files: &BTreeMap<String, SerializedFile>,
    from_file: &str,
    pptr: PPtr,
) -> Option<(String, i64)> {
    if pptr.path_id == 0 {
        return None;
    }
    let target = if pptr.file_id == 0 {
        from_file.to_owned()
    } else {
        files
            .get(from_file)?
            .external(pptr.file_id)?
            .file_name()
            .to_ascii_lowercase()
    };
    files.get(&target)?.object(pptr.path_id)?;
    Some((target, pptr.path_id))
}

/// 从已打开的 `SerializedFile` 集合提取物品图标到 `cache_dir`。
/// 当缓存索引的来源指纹与 `source` 一致时直接跳过并返回已有统计。
pub fn extract_item_icons(
    data_dir: &Path,
    files: &BTreeMap<String, SerializedFile>,
    icon_refs: &BTreeMap<String, (String, PPtr)>,
    source: &CatalogSource,
    cache_dir: &Path,
) -> Result<IconExtractStats, GameError> {
    if let Some(index) = read_icon_index(cache_dir, source) {
        return Ok(index.stats);
    }
    fs::create_dir_all(cache_dir).map_err(|source| GameError::CacheWrite {
        path: cache_dir.to_path_buf(),
        source,
    })?;
    clear_icon_cache_dir(cache_dir)?;

    let mut stats = IconExtractStats::default();
    let mut cached = BTreeSet::new();
    // 同一张 Texture2D 可能被多个物品复用，缓存解码后的 PNG 字节以避免重复解码。
    let mut encoded_by_sprite: BTreeMap<(String, i64), Option<Vec<u8>>> = BTreeMap::new();

    for (asset, (def_file, icon_pptr)) in icon_refs {
        if !is_valid_icon_asset(asset) {
            stats.skipped += 1;
            continue;
        }
        let Some((sprite_file, sprite_pid)) = resolve_target(files, def_file, *icon_pptr) else {
            stats.skipped += 1;
            continue;
        };
        let key = (sprite_file.clone(), sprite_pid);
        let png_opt = if let Some(existing) = encoded_by_sprite.get(&key) {
            existing.clone()
        } else {
            let result = (|| -> Option<(Result<Vec<u8>, ()>, bool)> {
                let sf = files.get(&sprite_file)?;
                let spr_obj = sf.object(sprite_pid)?;
                if spr_obj.class_id != CLASS_SPRITE {
                    return None;
                }
                let sprite = parse_sprite(&sf.read_object(spr_obj).ok()?).ok()?;
                if sprite.atlas.path_id != 0 || sprite.alpha_texture.path_id != 0 {
                    return None;
                }
                let (tex_file, tex_pid) = resolve_target(files, &sprite_file, sprite.texture)?;
                let tsf = files.get(&tex_file)?;
                let tex_obj = tsf.object(tex_pid)?;
                if tex_obj.class_id != CLASS_TEXTURE_2D {
                    return None;
                }
                let tex = parse_texture2d(&tsf.read_object(tex_obj).ok()?).ok()?;
                let raw = read_texture_bytes(data_dir, &tex).ok()?;
                let decoded = match decode_texture_rgba(tex.width, tex.height, tex.format, &raw) {
                    Ok(Some(img)) => img,
                    Ok(None) => return Some((Err(()), true)),
                    Err(_) => return None,
                };
                let cropped = crop_unity_rect(&decoded, sprite.rect);
                let flipped = flip_vertical(&cropped);
                let resized = downsample(&flipped, MAX_ICON_SIZE);
                let png = encode_png(&resized).ok()?;
                Some((Ok(png), false))
            })();
            match result {
                Some((Ok(png), _)) => {
                    encoded_by_sprite.insert(key, Some(png.clone()));
                    Some(png)
                }
                Some((Err(()), true)) => {
                    stats.unsupported += 1;
                    encoded_by_sprite.insert(key, None);
                    None
                }
                _ => {
                    encoded_by_sprite.insert(key, None);
                    None
                }
            }
        };

        let Some(png_bytes) = png_opt else {
            stats.skipped += 1;
            continue;
        };
        let out_path = cache_dir.join(format!("{asset}.png"));
        write_atomic(&out_path, &png_bytes)?;
        cached.insert(asset.clone());
        stats.extracted += 1;
    }

    let index = IconCacheIndex {
        schema: ICON_CACHE_SCHEMA,
        source: source.clone(),
        icons: cached.into_iter().collect(),
        stats: stats.clone(),
    };
    let index_bytes = serde_json::to_vec(&index).map_err(|e| GameError::CacheWrite {
        path: cache_dir.join(ICON_INDEX_FILE),
        source: std::io::Error::new(std::io::ErrorKind::InvalidData, e),
    })?;
    write_atomic(&cache_dir.join(ICON_INDEX_FILE), &index_bytes)?;
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskrawl_core::FileStamp;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("deskrawl-icons-test-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn source(build: &str) -> CatalogSource {
        CatalogSource {
            game_build: Some(build.to_owned()),
            metadata_sha256: "ab".repeat(32),
            files: vec![FileStamp {
                path: "Data/fake.assets".to_owned(),
                size: 100,
                modified: 200,
            }],
        }
    }

    #[test]
    fn validates_icon_asset_names_strictly() {
        assert!(is_valid_icon_asset("FakeBlade_01"));
        assert!(is_valid_icon_asset("item-a.v2"));
        for bad in [
            "",
            ".hidden",
            "..",
            "../secret",
            "a/../b",
            "a/b",
            "a\\b",
            "a%2fb",
            "a b",
            "中文",
            &"x".repeat(MAX_ASSET_NAME_LEN + 1),
        ] {
            assert!(!is_valid_icon_asset(bad), "{bad:?} 应被拒绝");
        }
    }

    #[test]
    fn decodes_rgba32_dxt1_dxt5_and_unsupported() {
        // RGBA32 2x2
        let rgba = vec![255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 255, 1, 2, 3, 4];
        let img = decode_texture_rgba(2, 2, TEX_FMT_RGBA32, &rgba)
            .unwrap()
            .unwrap();
        assert_eq!(img.pixels, rgba);

        // DXT1 4x4: solid red (c0 = 0xF800, c1 = 0x0000, bits = 0)
        let mut dxt1 = [0u8; 8];
        dxt1[0..2].copy_from_slice(&0xF800u16.to_le_bytes());
        let img1 = decode_texture_rgba(4, 4, TEX_FMT_DXT1, &dxt1)
            .unwrap()
            .unwrap();
        assert_eq!(&img1.pixels[0..4], &[255, 0, 0, 255]);

        // DXT5 4x4: alpha 200, solid green (c0 = 0x07E0)
        let mut dxt5 = [0u8; 16];
        dxt5[0] = 200;
        dxt5[1] = 200;
        dxt5[8..10].copy_from_slice(&0x07E0u16.to_le_bytes());
        let img5 = decode_texture_rgba(4, 4, TEX_FMT_DXT5, &dxt5)
            .unwrap()
            .unwrap();
        assert_eq!(&img5.pixels[0..4], &[0, 255, 0, 200]);

        // 不支持的格式返回 Ok(None) 而不报错
        assert_eq!(decode_texture_rgba(4, 4, 999, &[]).unwrap(), None);
    }

    #[test]
    fn flips_crops_downsamples_and_encodes_png() {
        let img = RgbaImage {
            width: 2,
            height: 2,
            pixels: vec![
                10, 20, 30, 255, 40, 50, 60, 255, // bottom row in Unity
                70, 80, 90, 255, 100, 110, 120, 255, // top row in Unity
            ],
        };
        let flipped = flip_vertical(&img);
        assert_eq!(&flipped.pixels[0..4], &[70, 80, 90, 255]);
        let cropped = crop_unity_rect(&img, [1.0, 0.0, 1.0, 1.0]);
        assert_eq!((cropped.width, cropped.height), (1, 1));
        assert_eq!(cropped.pixels, vec![40, 50, 60, 255]);

        let big = RgbaImage {
            width: 256,
            height: 128,
            pixels: vec![128; 256 * 128 * 4],
        };
        let small = downsample(&big, MAX_ICON_SIZE);
        assert_eq!((small.width, small.height), (128, 64));

        let png = encode_png(&small).unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    }

    #[test]
    fn cache_index_invalidates_on_fingerprint_or_schema_change() {
        let tmp = TempDir::new();
        let src1 = source("100");
        let src2 = source("200");
        let idx = IconCacheIndex {
            schema: ICON_CACHE_SCHEMA,
            source: src1.clone(),
            icons: vec!["FakeItem".to_owned()],
            stats: IconExtractStats {
                extracted: 1,
                skipped: 0,
                unsupported: 0,
            },
        };
        let bytes = serde_json::to_vec(&idx).unwrap();
        fs::write(tmp.0.join(ICON_INDEX_FILE), &bytes).unwrap();
        fs::write(tmp.0.join("FakeItem.png"), b"old").unwrap();

        assert_eq!(read_icon_index(&tmp.0, &src1), Some(idx));
        assert_eq!(read_icon_index(&tmp.0, &src2), None);

        let mut bad_schema = serde_json::to_value(IconCacheIndex {
            schema: 99,
            source: src1.clone(),
            icons: vec![],
            stats: IconExtractStats::default(),
        })
        .unwrap();
        bad_schema["schema"] = 99.into();
        fs::write(
            tmp.0.join(ICON_INDEX_FILE),
            serde_json::to_vec(&bad_schema).unwrap(),
        )
        .unwrap();
        assert_eq!(read_icon_index(&tmp.0, &src1), None);

        // 指纹变更时清理旧文件
        clear_icon_cache_dir(&tmp.0).unwrap();
        assert!(!tmp.0.join("FakeItem.png").exists());
    }
}
