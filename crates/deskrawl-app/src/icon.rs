//! 窗口图标：按 `assets/icon.svg` 的几何形状栅格化。
//!
//! 图标只由圆角矩形与方块组成，直接在代码里按 SVG 坐标采样，避免为一个小图标引入 SVG 渲染依赖。
//! 修改 `assets/icon.svg` 时需同步修改这里的常量。

/// 栅格化后的边长（像素）。
pub const SIZE: u32 = 64;

/// SVG 视口边长。
const VIEW: f64 = 32.0;
/// 背景圆角半径。
const RADIUS: f64 = 6.0;
/// 方块的左上角坐标（行列相同）与边长。
const CELL_ORIGINS: [f64; 3] = [5.0, 13.0, 21.0];
const CELL: f64 = 6.0;

const BACKGROUND: [u8; 4] = [0x1f, 0x6f, 0x78, 0xff];
const CELL_COLOR: [u8; 4] = [0xe8, 0xf1, 0xf2, 0xff];
const ACCENT: [u8; 4] = [0xf2, 0xb1, 0x34, 0xff];
const TRANSPARENT: [u8; 4] = [0, 0, 0, 0];

/// `SIZE`×`SIZE` 的 RGBA 像素，按行排列。
pub fn rgba() -> Vec<u8> {
    let scale = VIEW / f64::from(SIZE);
    let mut pixels = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for row in 0..SIZE {
        for column in 0..SIZE {
            let x = (f64::from(column) + 0.5) * scale;
            let y = (f64::from(row) + 0.5) * scale;
            pixels.extend_from_slice(&color_at(x, y));
        }
    }
    pixels
}

fn color_at(x: f64, y: f64) -> [u8; 4] {
    if !inside_rounded_square(x, y) {
        return TRANSPARENT;
    }
    let column = CELL_ORIGINS
        .iter()
        .position(|&o| (o..o + CELL).contains(&x));
    let row = CELL_ORIGINS
        .iter()
        .position(|&o| (o..o + CELL).contains(&y));
    match (column, row) {
        (Some(2), Some(0)) => ACCENT,
        (Some(_), Some(_)) => CELL_COLOR,
        _ => BACKGROUND,
    }
}

fn inside_rounded_square(x: f64, y: f64) -> bool {
    let cx = x.clamp(RADIUS, VIEW - RADIUS);
    let cy = y.clamp(RADIUS, VIEW - RADIUS);
    (x - cx).powi(2) + (y - cy).powi(2) <= RADIUS * RADIUS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(pixels: &[u8], column: u32, row: u32) -> [u8; 4] {
        let start = ((row * SIZE + column) * 4) as usize;
        pixels[start..start + 4].try_into().unwrap()
    }

    #[test]
    fn rasterizes_svg_shapes() {
        let pixels = rgba();
        assert_eq!(pixels.len(), (SIZE * SIZE * 4) as usize);
        assert_eq!(pixel(&pixels, 0, 0), TRANSPARENT, "圆角外透明");
        assert_eq!(pixel(&pixels, SIZE / 2, 2), BACKGROUND);
        assert_eq!(pixel(&pixels, SIZE / 2, SIZE / 2), CELL_COLOR);
        assert_eq!(pixel(&pixels, 48, 16), ACCENT, "右上角方块为强调色");
    }
}
