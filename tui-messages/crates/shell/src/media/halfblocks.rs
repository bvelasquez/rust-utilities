//! Terminal-agnostic image preview via Unicode braille (dense) or halfblocks.
//!
//! Braille packs 2×4 samples per cell — far more detail than ▀ halfblocks —
//! while still working in any color-capable terminal (no Kitty/Sixel needed).

use image::{DynamicImage, GenericImageView, imageops::FilterType, RgbImage};

use crate::viewmodel::{ImageCellView, ImageThumbView};

/// Max columns for the *selected* image preview.
pub const PREVIEW_MAX_COLS: u16 = 56;
/// Max cell rows for the selected preview (braille → ×4 pixel rows).
pub const PREVIEW_MAX_ROWS: u16 = 24;

/// Back-compat aliases used by older call sites / docs.
pub const THUMB_MAX_COLS: u16 = PREVIEW_MAX_COLS;
pub const THUMB_ROWS: u16 = PREVIEW_MAX_ROWS;

pub type ImageCell = ImageCellView;
pub type ImageThumb = ImageThumbView;

/// Aspect-preserving braille encode into at most `max_cols`×`max_rows` cells.
pub fn encode_preview_fit(img: &DynamicImage, max_cols: u16, max_rows: u16) -> ImageThumb {
    let max_cols = max_cols.max(4);
    let max_rows = max_rows.max(4);
    // Braille: 2×4 samples per cell.
    let max_px_w = u32::from(max_cols).saturating_mul(2).max(2);
    let max_px_h = u32::from(max_rows).saturating_mul(4).max(4);

    let (iw, ih) = img.dimensions();
    if iw == 0 || ih == 0 {
        return ImageThumb { rows: vec![] };
    }

    let scale = (max_px_w as f32 / iw as f32).min(max_px_h as f32 / ih as f32);
    let mut pw = ((iw as f32 * scale).round() as u32).max(2);
    let mut ph = ((ih as f32 * scale).round() as u32).max(4);
    // Align to braille cell grid.
    pw = pw.saturating_add(1) & !1;
    ph = ph.saturating_add(3) & !3;

    let rgb: RgbImage = img
        .resize_exact(pw, ph, FilterType::Lanczos3)
        .to_rgb8();

    let cols = (pw / 2) as u16;
    let rows = (ph / 4) as u16;
    encode_braille(&rgb, cols, rows)
}

/// Legacy fixed-size halfblock encoder (tests / tiny badges).
pub fn encode_halfblocks(img: &DynamicImage, cols: u16, rows: u16) -> ImageThumb {
    let cols = cols.max(1);
    let rows = rows.max(1);
    let px_w = u32::from(cols);
    let px_h = u32::from(rows).saturating_mul(2).max(2);

    let rgb: RgbImage = img
        .resize_exact(px_w, px_h, FilterType::Triangle)
        .to_rgb8();

    let mut out_rows = Vec::with_capacity(rows as usize);
    for row in 0..rows as u32 {
        let y0 = row * 2;
        let y1 = y0 + 1;
        let mut cells = Vec::with_capacity(cols as usize);
        for x in 0..cols as u32 {
            let upper = rgb.get_pixel(x, y0).0;
            let lower = if y1 < px_h {
                rgb.get_pixel(x, y1).0
            } else {
                upper
            };
            cells.push(pack_halfblock(upper, lower));
        }
        out_rows.push(cells);
    }
    ImageThumb { rows: out_rows }
}

fn encode_braille(rgb: &RgbImage, cols: u16, rows: u16) -> ImageThumb {
    let mut out_rows = Vec::with_capacity(rows as usize);
    for row in 0..rows as u32 {
        let mut cells = Vec::with_capacity(cols as usize);
        for col in 0..cols as u32 {
            let x0 = col * 2;
            let y0 = row * 4;
            let mut samples = [[0u8; 3]; 8];
            let mut i = 0usize;
            for dy in 0..4u32 {
                for dx in 0..2u32 {
                    samples[i] = rgb.get_pixel(x0 + dx, y0 + dy).0;
                    i += 1;
                }
            }
            cells.push(pack_braille(samples));
        }
        out_rows.push(cells);
    }
    ImageThumb { rows: out_rows }
}

/// Braille dot bit order (Unicode):
/// 1 4
/// 2 5
/// 3 6
/// 7 8
fn pack_braille(samples: [[u8; 3]; 8]) -> ImageCell {
    // samples in row-major 2×4: (0,0)(1,0)(0,1)(1,1)(0,2)(1,2)(0,3)(1,3)
    let order = [0usize, 2, 4, 1, 3, 5, 6, 7]; // map to braille bits 1..8
    let mut sum = [0u32; 3];
    let mut lums = [0u32; 8];
    for (i, px) in samples.iter().enumerate() {
        sum[0] += u32::from(px[0]);
        sum[1] += u32::from(px[1]);
        sum[2] += u32::from(px[2]);
        lums[i] = luminance(*px);
    }
    let avg = [
        (sum[0] / 8) as u8,
        (sum[1] / 8) as u8,
        (sum[2] / 8) as u8,
    ];
    let thresh = lums.iter().sum::<u32>() / 8;

    let mut bits = 0u32;
    for (bit, &si) in order.iter().enumerate() {
        // Prefer lit dots for brighter-than-average samples (photo detail).
        if lums[si] >= thresh {
            bits |= 1 << bit;
        }
    }
    // Avoid empty/full cells losing all structure: force at least one dot if not flat.
    if bits == 0 && lums.iter().any(|&l| l > 20) {
        bits = 1;
    }
    if bits == 0xFF && lums.iter().any(|&l| l < 235) {
        bits &= !0x80; // clear one corner
    }

    let ch = char::from_u32(0x2800 + bits).unwrap_or('⣿');
    // Dark background helps colored braille read as an image.
    let bg = [
        (u16::from(avg[0]) * 25 / 100) as u8,
        (u16::from(avg[1]) * 25 / 100) as u8,
        (u16::from(avg[2]) * 25 / 100) as u8,
    ];
    ImageCell {
        ch,
        fg: avg,
        bg,
    }
}

fn pack_halfblock(upper: [u8; 3], lower: [u8; 3]) -> ImageCell {
    if upper == lower {
        return ImageCell {
            ch: ' ',
            fg: upper,
            bg: lower,
        };
    }
    let lu = luminance(upper);
    let ll = luminance(lower);
    if ll > lu {
        ImageCell {
            ch: '▄',
            fg: lower,
            bg: upper,
        }
    } else {
        ImageCell {
            ch: '▀',
            fg: upper,
            bg: lower,
        }
    }
}

fn luminance(rgb: [u8; 3]) -> u32 {
    30 * u32::from(rgb[0]) + 59 * u32::from(rgb[1]) + 11 * u32::from(rgb[2])
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    #[test]
    fn solid_color_uses_space() {
        let mut img = RgbImage::new(2, 4);
        for p in img.pixels_mut() {
            *p = Rgb([10, 20, 30]);
        }
        let thumb = encode_halfblocks(&DynamicImage::ImageRgb8(img), 2, 2);
        assert_eq!(thumb.rows.len(), 2);
        assert_eq!(thumb.rows[0][0].ch, ' ');
        assert_eq!(thumb.rows[0][0].fg, [10, 20, 30]);
    }

    #[test]
    fn preview_fit_preserves_aspect_bounds() {
        let mut img = RgbImage::new(400, 200);
        for p in img.pixels_mut() {
            *p = Rgb([80, 120, 200]);
        }
        let thumb = encode_preview_fit(&DynamicImage::ImageRgb8(img), 40, 20);
        assert!(!thumb.rows.is_empty());
        assert!(thumb.rows.len() as u16 <= 20);
        assert!(thumb.rows[0].len() as u16 <= 40);
        // Landscape → wider than tall in cells.
        assert!(thumb.rows[0].len() > thumb.rows.len());
    }
}
