//! Crisp integer-scaled RGBA QR code renderer for `iced::widget::image`.
//!
//! Renders QR matrices with crisp nearest-neighbor block pixels and a 3-module white quiet zone
//! so phone cameras scan reliably on 7" handheld displays under both light and dark themes.

use iced::widget::image;
use qrcode::QrCode;
use sharlayan_cn::auth::QrBitmap;

pub fn render_daoyu_qr_handle(bitmap: &QrBitmap) -> image::Handle {
    let scale = 7usize;
    let quiet = 3isize;
    let total_modules_w = bitmap.width + (quiet as usize) * 2;
    let total_modules_h = bitmap.height + (quiet as usize) * 2;
    let px_w = total_modules_w * scale;
    let px_h = total_modules_h * scale;

    let mut rgba = vec![255u8; px_w * px_h * 4];
    for my in 0..total_modules_h {
        let qy = my as isize - quiet;
        for mx in 0..total_modules_w {
            let qx = mx as isize - quiet;
            if bitmap.get(qx, qy) {
                paint_dark_block(&mut rgba, px_w, mx * scale, my * scale, scale);
            }
        }
    }

    image::Handle::from_rgba(px_w as u32, px_h as u32, rgba)
}

pub fn render_url_qr_handle(url: &str) -> Result<image::Handle, String> {
    let code = QrCode::new(url.as_bytes()).map_err(|e| format!("QR encode error: {e}"))?;
    let grid_w = code.width();
    let colors = code.to_colors();

    let scale = 6usize;
    let quiet = 3usize;
    let total_m = grid_w + quiet * 2;
    let px_side = total_m * scale;

    let mut rgba = vec![255u8; px_side * px_side * 4];
    for gy in 0..grid_w {
        for gx in 0..grid_w {
            if colors[gy * grid_w + gx] == qrcode::Color::Dark {
                paint_dark_block(
                    &mut rgba,
                    px_side,
                    (gx + quiet) * scale,
                    (gy + quiet) * scale,
                    scale,
                );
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
            rgba[idx] = 17;
            rgba[idx + 1] = 24;
            rgba[idx + 2] = 39;
            rgba[idx + 3] = 255;
        }
    }
}
