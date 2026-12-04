//! Crisp integer-scaled RGBA QR code renderer for `iced::widget::image`.
//!
//! Renders pure-black modules on a white matrix with zero baked margin so the surrounding
//! `256 × 256` `rounded-[8px]` white card container supplies the exact `22px` Figma quiet zone
//! with smooth anti-aliased rounded corners.

use iced::widget::image;
use iced::Color;
use qrcode::QrCode;
use sharlayan_cn::auth::QrBitmap;

pub fn render_daoyu_qr_handle(bitmap: &QrBitmap) -> image::Handle {
    let scale = 8usize;
    let px_w = bitmap.width.max(1) * scale;
    let px_h = bitmap.height.max(1) * scale;

    let mut rgba = vec![255u8; px_w * px_h * 4];
    for my in 0..bitmap.height {
        for mx in 0..bitmap.width {
            if bitmap.get(mx as isize, my as isize) {
                paint_dark_block(&mut rgba, px_w, mx * scale, my * scale, scale);
            }
        }
    }

    image::Handle::from_rgba(px_w as u32, px_h as u32, rgba)
}

pub fn render_url_qr_handle(url: &str) -> Result<image::Handle, String> {
    let code = QrCode::new(url.as_bytes()).map_err(|e| format!("QR encode error: {e}"))?;
    let grid_w = code.width().max(1);
    let colors = code.to_colors();

    let scale = 8usize;
    let px_side = grid_w * scale;

    let mut rgba = vec![255u8; px_side * px_side * 4];
    for gy in 0..grid_w {
        for gx in 0..grid_w {
            if colors[gy * grid_w + gx] == qrcode::Color::Dark {
                paint_dark_block(&mut rgba, px_side, gx * scale, gy * scale, scale);
            }
        }
    }

    Ok(image::Handle::from_rgba(
        px_side as u32,
        px_side as u32,
        rgba,
    ))
}

#[inline]
fn paint_dark_block(rgba: &mut [u8], stride_px: usize, x0: usize, y0: usize, size: usize) {
    for dy in 0..size {
        let row_off = (y0 + dy) * stride_px;
        for dx in 0..size {
            let idx = (row_off + x0 + dx) * 4;
            rgba[idx] = 0;
            rgba[idx + 1] = 0;
            rgba[idx + 2] = 0;
            rgba[idx + 3] = 255;
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct BentoMicaTints {
    pub carousel: Color,
    pub quick_links: Color,
    pub news_list: Color,
}

#[derive(Debug, Clone)]
pub struct LoadedBackgroundBundle {
    pub bytes: Vec<u8>,
    pub acrylic_stops: Option<[Color; 3]>,
    pub mica_tints: Option<BentoMicaTints>,
}

fn sample_region_chroma_boosted(
    decoded: &::image::RgbaImage,
    x0_pct: u64,
    x1_pct: u64,
    y0_pct: u64,
    y1_pct: u64,
    boost: f32,
) -> Option<Color> {
    let (src_w, src_h) = decoded.dimensions();
    let xa = ((src_w as u64 * x0_pct) / 100) as u32;
    let xb = (((src_w as u64 * x1_pct) / 100) as u32)
        .max(xa + 1)
        .min(src_w);
    let ya = ((src_h as u64 * y0_pct) / 100) as u32;
    let yb = (((src_h as u64 * y1_pct) / 100) as u32)
        .max(ya + 1)
        .min(src_h);

    let mut sum_r = 0.0_f64;
    let mut sum_g = 0.0_f64;
    let mut sum_b = 0.0_f64;
    let mut count = 0_u64;

    for y in ya..yb {
        for x in xa..xb {
            let p = decoded.get_pixel(x, y);
            sum_r += p[0] as f64 / 255.0;
            sum_g += p[1] as f64 / 255.0;
            sum_b += p[2] as f64 / 255.0;
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }

    let r = (sum_r / count as f64) as f32;
    let g = (sum_g / count as f64) as f32;
    let b = (sum_b / count as f64) as f32;
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    Some(Color::from_rgb(
        (luma + (r - luma) * boost).clamp(0.0, 1.0),
        (luma + (g - luma) * boost).clamp(0.0, 1.0),
        (luma + (b - luma) * boost).clamp(0.0, 1.0),
    ))
}

/// Decodes the launcher wallpaper once and samples both the 3-zone Bottom Bar Acrylic stops and
/// the 3 Bento Mica region tints (`Carousel`, `Quick link`, `News list`).
pub fn sample_wallpaper_tints(bg_bytes: &[u8]) -> Option<([Color; 3], BentoMicaTints)> {
    let decoded = ::image::load_from_memory(bg_bytes).ok()?.to_rgba8();
    let (src_w, src_h) = decoded.dimensions();
    if src_w < 3 || src_h < 4 {
        return None;
    }

    let front = sample_region_chroma_boosted(&decoded, 1, 34, 85, 96, 1.25)?;
    let mid = sample_region_chroma_boosted(&decoded, 34, 67, 85, 96, 1.25)?;
    let back = sample_region_chroma_boosted(&decoded, 67, 99, 85, 96, 1.25)?;

    // Bento cards on `960x540`:
    // - Carousel: `x = 8..348` (`1..36%`), `y = 8..168` (`2..31%`)
    // - Quick link: `x = 8..348` (`1..36%`), `y = 176..464` (`33..86%`)
    // - News list: `x = 356..756` (`37..79%`), `y = 8..464` (`2..86%`)
    let mica = BentoMicaTints {
        carousel: sample_region_chroma_boosted(&decoded, 1, 36, 2, 31, 1.20)?,
        quick_links: sample_region_chroma_boosted(&decoded, 1, 36, 33, 86, 1.20)?,
        news_list: sample_region_chroma_boosted(&decoded, 37, 79, 2, 86, 1.20)?,
    };

    Some(([front, mid, back], mica))
}

/// Samples the bottom horizontal strip of `m_def.jpg` into 3 zone colors (**前 / 中 / 后**, i.e.
/// Left / Center / Right) with a subtle Windows 11 Acrylic chroma boost (`1.25x`), ready to drive
/// an aspect-ratio-independent `iced::gradient::Linear` Oklab translucent bottom bar.
#[allow(dead_code)]
pub fn sample_bottom_bar_acrylic_stops(bg_bytes: &[u8]) -> Option<[Color; 3]> {
    sample_wallpaper_tints(bg_bytes).map(|(stops, _)| stops)
}

/// Decodes a remote banner image (`JPEG`/`PNG`), center-crops (`object-cover`) to `680 × 266`
/// (`@2x` of the `340 × 133` Figma Carousel image slot `61:3423`), and applies smooth SDF
/// anti-aliased `8px` logical (`16px` `@2x`) rounding to the top-left and top-right corners only.
pub fn render_carousel_banner_handle(img_bytes: &[u8]) -> Option<image::Handle> {
    const DST_W: u32 = 680;
    const DST_H: u32 = 266;
    const CORNER_R: f32 = 16.0;

    let decoded = ::image::load_from_memory(img_bytes).ok()?;
    let (src_w, src_h) = (decoded.width().max(1), decoded.height().max(1));

    // Compute `object-cover` center crop rectangle in source pixel space
    let target_aspect = DST_W as f64 / DST_H as f64;
    let src_aspect = src_w as f64 / src_h as f64;
    let (crop_x, crop_y, crop_w, crop_h) = if src_aspect > target_aspect {
        let cw = ((src_h as f64 * target_aspect).round() as u32)
            .max(1)
            .min(src_w);
        ((src_w - cw) / 2, 0, cw, src_h)
    } else {
        let ch = ((src_w as f64 / target_aspect).round() as u32)
            .max(1)
            .min(src_h);
        (0, (src_h - ch) / 2, src_w, ch)
    };

    let cropped = decoded.crop_imm(crop_x, crop_y, crop_w, crop_h);
    let mut resized = ::image::imageops::resize(
        &cropped,
        DST_W,
        DST_H,
        ::image::imageops::FilterType::Triangle,
    );

    // Mask top-left and top-right `16px` corners with 1px smooth SDF coverage
    let r = CORNER_R;
    let r_ceil = r.ceil() as u32;
    for y in 0..r_ceil.min(DST_H) {
        let py = y as f32 + 0.5;
        let dy = r - py;
        for x in 0..r_ceil.min(DST_W) {
            let px = x as f32 + 0.5;
            let dx = r - px;
            if dx > 0.0 && dy > 0.0 {
                let dist = (dx * dx + dy * dy).sqrt();
                let cov = (r + 0.5 - dist).clamp(0.0, 1.0);
                // Top-left corner
                let tl = resized.get_pixel_mut(x, y);
                tl[3] = ((tl[3] as f32) * cov).round() as u8;
                // Top-right corner (`DST_W - 1 - x`)
                let rx = DST_W - 1 - x;
                let tr = resized.get_pixel_mut(rx, y);
                tr[3] = ((tr[3] as f32) * cov).round() as u8;
            }
        }
    }

    Some(image::Handle::from_rgba(DST_W, DST_H, resized.into_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::image::{ImageBuffer, ImageFormat, Rgba};
    use std::io::Cursor;

    #[test]
    fn samples_three_distinct_acrylic_zones_from_wallpaper_bottom_strip() {
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_fn(300, 180, |x, _y| {
                if x < 100 {
                    Rgba([70, 130, 220, 255]) // Front (Left): Cool Blue
                } else if x < 200 {
                    Rgba([220, 226, 232, 255]) // Mid (Center): Silver Mist
                } else {
                    Rgba([225, 145, 75, 255]) // Back (Right): Warm Amber
                }
            });
        let mut png_bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .unwrap();

        let [front, mid, back] = sample_bottom_bar_acrylic_stops(&png_bytes)
            .expect("should sample 3 zone colors from valid image bytes");

        // Front zone preserves cool blue dominance
        assert!(front.b > front.r + 0.35);
        // Middle zone stays high-luminance neutral silver
        assert!(mid.r > 0.80 && mid.g > 0.80 && mid.b > 0.80);
        // Back zone preserves warm amber dominance
        assert!(back.r > back.b + 0.35);
    }
}
