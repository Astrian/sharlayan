//! Crisp integer-scaled RGBA QR code renderer for `iced::widget::image`.
//!
//! Renders pure-black modules on a white matrix with zero baked margin so the surrounding
//! `256 × 256` `rounded-[8px]` white card container supplies the exact `22px` Figma quiet zone
//! with smooth anti-aliased rounded corners.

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

/// Decodes a launcher wallpaper (`JPEG`/`PNG`) and center-crops (`object-cover`) to `306 × 172`
/// (`@2x` of the `153 × 86` Figma Personalization wallpaper thumbnail tile `180:6471`).
pub fn render_wallpaper_thumb_handle(img_bytes: &[u8]) -> Option<image::Handle> {
    const DST_W: u32 = 306;
    const DST_H: u32 = 172;

    let decoded = ::image::load_from_memory(img_bytes).ok()?;
    let (src_w, src_h) = (decoded.width().max(1), decoded.height().max(1));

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
    let resized = ::image::imageops::resize(
        &cropped,
        DST_W,
        DST_H,
        ::image::imageops::FilterType::Triangle,
    );

    Some(image::Handle::from_rgba(DST_W, DST_H, resized.into_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_test_png(width: u32, height: u32) -> Vec<u8> {
        let img = ::image::RgbaImage::from_fn(width, height, |x, y| {
            let i = y * width + x;
            ::image::Rgba([
                (i % 251) as u8,
                ((i * 3) % 251) as u8,
                ((i * 7) % 251) as u8,
                255,
            ])
        });
        let mut out = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut out),
            ::image::ImageOutputFormat::Png,
        )
        .unwrap();
        out
    }

    #[test]
    fn qr_and_banner_thumbnail_renderers_handle_aspect_crops_and_invalid_inputs() {
        let bmp = QrBitmap {
            width: 21,
            height: 21,
            modules: (0..441).map(|i| i % 2 == 0).collect(),
        };
        let _qr_daoyu = render_daoyu_qr_handle(&bmp);

        assert!(render_url_qr_handle("http://192.168.1.10:38451/#pt=abc&spk=xyz").is_ok());
        let huge_url = "x".repeat(8000);
        assert!(render_url_qr_handle(&huge_url).is_err());

        // Wide & tall aspect ratios exercise both center-crop branches + SDF top corner mask
        let wide_png = encode_test_png(400, 100);
        let tall_png = encode_test_png(120, 320);
        assert!(render_carousel_banner_handle(&wide_png).is_some());
        assert!(render_carousel_banner_handle(&tall_png).is_some());
        assert!(render_wallpaper_thumb_handle(&wide_png).is_some());
        assert!(render_wallpaper_thumb_handle(&tall_png).is_some());

        assert!(render_carousel_banner_handle(b"not_an_image").is_none());
        assert!(render_wallpaper_thumb_handle(b"not_an_image").is_none());
    }
}
