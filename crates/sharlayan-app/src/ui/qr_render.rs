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

/// Samples the bottom horizontal strip of `m_def.jpg` into 3 zone colors (**前 / 中 / 后**, i.e.
/// Left / Center / Right) with a subtle Windows 11 Acrylic chroma boost (`1.25x`), ready to drive
/// an aspect-ratio-independent `iced::gradient::Linear` Oklab translucent bottom bar.
pub fn sample_bottom_bar_acrylic_stops(bg_bytes: &[u8]) -> Option<[Color; 3]> {
    let decoded = ::image::load_from_memory(bg_bytes).ok()?.to_rgba8();
    let (src_w, src_h) = decoded.dimensions();
    if src_w < 3 || src_h < 4 {
        return None;
    }

    // Sample `y` across `85%..96%` of image height (covers the bottom bar across both `16:9` and
    // `16:10` `ContentFit::Cover` crops while avoiding extreme bottom border vignettes).
    let y0 = ((src_h as u64 * 85) / 100) as u32;
    let y1 = (((src_h as u64 * 96) / 100) as u32)
        .max(y0 + 1)
        .min(src_h);

    let x_pad = (src_w / 100).min(src_w / 6);
    let x_start = x_pad;
    let x_end = (src_w - x_pad).max(x_start + 3);
    let span_w = x_end - x_start;
    let x_1 = x_start + span_w / 3;
    let x_2 = x_start + (span_w * 2) / 3;

    let ranges = [(x_start, x_1), (x_1, x_2), (x_2, x_end)];
    let mut stops = [Color::WHITE; 3];

    for (zone_idx, (xa, xb)) in ranges.into_iter().enumerate() {
        let xb = xb.max(xa + 1).min(src_w);
        let mut sum_r = 0.0_f64;
        let mut sum_g = 0.0_f64;
        let mut sum_b = 0.0_f64;
        let mut count = 0_u64;

        for y in y0..y1 {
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

        // Subtle `1.25x` Acrylic chroma boost around perceptual luma so large-area averaging
        // preserves wallpaper warmth/coolness instead of washing out to flat neutral grey.
        let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let boost = 1.25_f32;
        stops[zone_idx] = Color::from_rgb(
            (luma + (r - luma) * boost).clamp(0.0, 1.0),
            (luma + (g - luma) * boost).clamp(0.0, 1.0),
            (luma + (b - luma) * boost).clamp(0.0, 1.0),
        );
    }

    Some(stops)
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
