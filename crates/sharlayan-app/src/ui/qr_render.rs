//! Crisp integer-scaled RGBA QR code renderer for `iced::widget::image`.
//!
//! Renders pure-black modules on a white matrix with zero baked margin so the surrounding
//! `256 × 256` `rounded-[8px]` white card container supplies the exact `22px` Figma quiet zone
//! with smooth anti-aliased rounded corners.

use ::image::imageops::{self, FilterType};
use iced::widget::image;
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

/// Pre-renders the `944 × 60` (`1888 × 120` `@2x`) Figma `Bottombar` frosted-glass backdrop
/// (`backdrop-blur-[4px]` + `bg-[rgba(248,250,252,0.5)]` + smooth anti-aliased `12px` corners)
/// from the `m_def.jpg` wallpaper bytes so `iced` renders crisp blurred glass with zero runtime GPU pass cost.
pub fn render_frosted_bottom_bar_handle(bg_bytes: &[u8]) -> Option<image::Handle> {
    let (bar_w, bar_h, out) = render_frosted_bottom_bar_rgba(bg_bytes)?;
    Some(image::Handle::from_rgba(bar_w, bar_h, out))
}

fn render_frosted_bottom_bar_rgba(bg_bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let decoded = ::image::load_from_memory(bg_bytes).ok()?.to_rgba8();
    let (src_w, src_h) = decoded.dimensions();
    if src_w == 0 || src_h == 0 {
        return None;
    }

    // Match `ContentFit::Cover` onto the `1920 × 1080` (`960 × 540 @2x`) physical canvas.
    let target_w = 1920u32;
    let target_h = 1080u32;
    let scale = f64::max(
        target_w as f64 / src_w as f64,
        target_h as f64 / src_h as f64,
    );
    let scaled_w = ((src_w as f64 * scale).round() as u32).max(target_w);
    let scaled_h = ((src_h as f64 * scale).round() as u32).max(target_h);
    let resized = imageops::resize(&decoded, scaled_w, scaled_h, FilterType::Triangle);
    let crop_x = (scaled_w - target_w) / 2;
    let crop_y = (scaled_h - target_h) / 2;

    // Extract a padded strip around `(x=16, y=944, w=1888, h=120)` so Gaussian blur (`sigma=8px` = `4px @2x`)
    // has clean boundary pixels without blurring the entire 1080p frame.
    let pad = 24u32;
    let bar_x = 16u32;
    let bar_y = 944u32;
    let bar_w = 1888u32;
    let bar_h = 120u32;

    let roi_x0 = bar_x.saturating_sub(pad);
    let roi_y0 = bar_y.saturating_sub(pad);
    let roi_x1 = (bar_x + bar_w + pad).min(target_w);
    let roi_y1 = (bar_y + bar_h + pad).min(target_h);
    let roi = imageops::crop_imm(
        &resized,
        crop_x + roi_x0,
        crop_y + roi_y0,
        roi_x1 - roi_x0,
        roi_y1 - roi_y0,
    )
    .to_image();

    let blurred = imageops::blur(&roi, 8.0);
    let inner_x = bar_x - roi_x0;
    let inner_y = bar_y - roi_y0;

    let radius = 24.0_f32; // `12px` logical * `@2x`
    let mut out = vec![0u8; (bar_w * bar_h * 4) as usize];

    for y in 0..bar_h {
        for x in 0..bar_w {
            let p = blurred.get_pixel(inner_x + x, inner_y + y);
            // Composite `rgba(248, 250, 252, 0.5)` over the blurred wallpaper pixel
            let r = ((p[0] as u16 + 248) / 2) as u8;
            let g = ((p[1] as u16 + 250) / 2) as u8;
            let b = ((p[2] as u16 + 252) / 2) as u8;

            // Smooth SDF anti-aliased rounded rectangle alpha (`12px` logical radius)
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let dx = if px < radius {
                radius - px
            } else if px > bar_w as f32 - radius {
                px - (bar_w as f32 - radius)
            } else {
                0.0
            };
            let dy = if py < radius {
                radius - py
            } else if py > bar_h as f32 - radius {
                py - (bar_h as f32 - radius)
            } else {
                0.0
            };
            let cov = if dx > 0.0 && dy > 0.0 {
                let dist = (dx * dx + dy * dy).sqrt();
                (radius + 0.5 - dist).clamp(0.0, 1.0)
            } else {
                1.0
            };

            let idx = ((y * bar_w + x) * 4) as usize;
            out[idx] = r;
            out[idx + 1] = g;
            out[idx + 2] = b;
            out[idx + 3] = (cov * 255.0).round() as u8;
        }
    }

    Some((bar_w, bar_h, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::image::{ImageBuffer, ImageFormat, Rgba};
    use std::io::Cursor;

    #[test]
    fn renders_frosted_bottom_bar_with_antialiased_rounded_corners() {
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_fn(320, 180, |x, _y| {
                if x < 160 {
                    Rgba([240, 244, 248, 255])
                } else {
                    Rgba([180, 120, 60, 255])
                }
            });
        let mut png_bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .unwrap();

        let (width, height, pixels) = render_frosted_bottom_bar_rgba(&png_bytes)
            .expect("frosted bottom bar RGBA should render from valid PNG/JPEG bytes");
        assert_eq!(width, 1888);
        assert_eq!(height, 120);
        assert_eq!(pixels.len(), 1888 * 120 * 4);
        // Outer corner pixel (0, 0) lies outside the 24px radius -> fully transparent!
        assert_eq!(pixels[3], 0);
        // Center pixel (944, 60) -> fully opaque!
        let mid_idx = ((60 * 1888 + 944) * 4) + 3;
        assert_eq!(pixels[mid_idx], 255);
    }
}
