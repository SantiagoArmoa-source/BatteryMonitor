//! Minimalist SDF-rendered app and system-tray battery icons.
//!
//! Shared between the runtime binary (`tray.rs` / `ui.rs`) and `build.rs`
//! (which generates the multi-resolution Windows `.ico` embedded into the `.exe`).

/// Standard sizes embedded into the Windows `.ico` resource for Explorer,
/// Task Manager, Alt+Tab, and High-DPI displays.
#[allow(dead_code)]
pub const ICO_SIZES: &[usize] = &[16, 24, 32, 48, 64, 256];

const FG_DARK_SURFACE: [u8; 3] = [241, 245, 249];
const FG_LIGHT_SURFACE: [u8; 3] = [28, 32, 42];
const TILE_BG: [u8; 3] = [22, 25, 32];
const TILE_BORDER: [u8; 3] = [56, 64, 82];

/// Renders the transparent minimalist monochrome battery icon for the Windows
/// system tray (adapting foreground color to light/dark taskbar theme).
#[allow(dead_code)]
pub fn render_tray_icon_rgba(size: usize, light_theme: bool) -> Vec<u8> {
    let fg = if light_theme {
        FG_LIGHT_SURFACE
    } else {
        FG_DARK_SURFACE
    };
    render_battery_rgba(size, false, fg)
}

/// Renders the dark-squircle minimalist app icon used for the `.exe` resource,
/// Task Manager, and window titlebar (legible on both light and dark surfaces).
#[allow(dead_code)]
pub fn render_app_tile_rgba(size: usize) -> Vec<u8> {
    render_battery_rgba(size, true, FG_DARK_SURFACE)
}

fn render_battery_rgba(size: usize, with_tile: bool, fg: [u8; 3]) -> Vec<u8> {
    let mut rgba = vec![0u8; size * size * 4];
    if size == 0 {
        return rgba;
    }

    let size_f = size as f32;
    let aa = 0.65 / size_f;
    let half_stroke = match (with_tile, size) {
        (true, 0..=20) => 0.042,
        (true, _) => 0.036,
        (false, 0..=20) => 0.048,
        (false, 21..=36) => 0.040,
        (false, _) => 0.036,
    };

    for py in 0..size {
        for px in 0..size {
            let mut cov_tile = 0.0f32;
            let mut cov_border = 0.0f32;
            let mut cov_glyph = 0.0f32;

            for sy in 0..4 {
                for sx in 0..4 {
                    let u = (px as f32 + (sx as f32 + 0.5) * 0.25) / size_f;
                    let v = (py as f32 + (sy as f32 + 0.5) * 0.25) / size_f;

                    let (gu, gv) = if with_tile {
                        let d_tile = sdf_round_box(u - 0.5, v - 0.5, 0.46, 0.46, 0.19);
                        cov_tile += ((-d_tile + aa) / (2.0 * aa)).clamp(0.0, 1.0);

                        let d_border = (d_tile + 0.014).abs();
                        cov_border += ((0.014 + aa - d_border) / (2.0 * aa)).clamp(0.0, 1.0);

                        ((u - 0.5) / 0.72 + 0.5, (v - 0.5) / 0.72 + 0.5)
                    } else {
                        (u, v)
                    };

                    // Vertical minimalist rounded battery outline + terminal cap + 2 charge bars.
                    let d_body = sdf_round_box(gu - 0.5, gv - 0.555, 0.245, 0.34, 0.11).abs();
                    let d_cap = sdf_segment(gu, gv, 0.415, 0.125, 0.585, 0.125);
                    let d_outline = d_body.min(d_cap);
                    let a_outline = ((half_stroke + aa - d_outline) / (2.0 * aa)).clamp(0.0, 1.0);

                    let d_bar1 = sdf_segment(gu, gv, 0.385, 0.725, 0.615, 0.725);
                    let d_bar2 = sdf_segment(gu, gv, 0.385, 0.565, 0.615, 0.565);
                    let d_bars = d_bar1.min(d_bar2);
                    let a_bars =
                        ((half_stroke * 0.90 + aa - d_bars) / (2.0 * aa)).clamp(0.0, 1.0);

                    cov_glyph += a_outline.max(a_bars);
                }
            }

            cov_tile /= 16.0;
            cov_border /= 16.0;
            cov_glyph /= 16.0;

            let mut out = [0.0f32; 4]; // premultiplied r, g, b, a in 0..=1
            if with_tile {
                over_premul(&mut out, TILE_BG, cov_tile);
                over_premul(&mut out, TILE_BORDER, cov_border * 0.85 * cov_tile);
            }
            over_premul(&mut out, fg, cov_glyph);

            let idx = (py * size + px) * 4;
            if out[3] > 0.0001 {
                rgba[idx] = ((out[0] / out[3]).clamp(0.0, 1.0) * 255.0).round() as u8;
                rgba[idx + 1] = ((out[1] / out[3]).clamp(0.0, 1.0) * 255.0).round() as u8;
                rgba[idx + 2] = ((out[2] / out[3]).clamp(0.0, 1.0) * 255.0).round() as u8;
                rgba[idx + 3] = (out[3].clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
    }

    rgba
}

#[inline]
fn over_premul(dst: &mut [f32; 4], rgb: [u8; 3], alpha: f32) {
    if alpha <= 0.0001 {
        return;
    }
    let inv = 1.0 - alpha;
    dst[0] = (rgb[0] as f32 / 255.0) * alpha + dst[0] * inv;
    dst[1] = (rgb[1] as f32 / 255.0) * alpha + dst[1] * inv;
    dst[2] = (rgb[2] as f32 / 255.0) * alpha + dst[2] * inv;
    dst[3] = alpha + dst[3] * inv;
}

#[inline]
pub fn sdf_round_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - bx + r;
    let qy = py.abs() - by + r;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    let out_d = (ox * ox + oy * oy).sqrt();
    let in_d = qx.max(qy).min(0.0);
    out_d + in_d - r
}

#[inline]
pub fn sdf_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = bax * bax + bay * bay;
    let h = if denom > 0.0 {
        ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = pax - bax * h;
    let dy = pay - bay * h;
    (dx * dx + dy * dy).sqrt()
}

/// Encodes a multi-size 32-bit BGRA Windows `.ico` file from the app tile renderer.
#[allow(dead_code)]
pub fn build_app_ico(sizes: &[usize]) -> Vec<u8> {
    let mut dibs: Vec<(usize, Vec<u8>)> = Vec::with_capacity(sizes.len());
    for &sz in sizes {
        let rgba = render_app_tile_rgba(sz);
        dibs.push((sz, encode_ico_dib(sz, &rgba)));
    }

    let header_len = 6 + dibs.len() * 16;
    let total_len: usize = header_len + dibs.iter().map(|(_, d)| d.len()).sum::<usize>();
    let mut out = Vec::with_capacity(total_len);

    // ICONDIR
    out.extend_from_slice(&0u16.to_le_bytes()); // idReserved
    out.extend_from_slice(&1u16.to_le_bytes()); // idType (1 = ICO)
    out.extend_from_slice(&(dibs.len() as u16).to_le_bytes()); // idCount

    // ICONDIRENTRY table
    let mut offset = header_len as u32;
    for (sz, dib) in &dibs {
        let dim_byte = if *sz >= 256 { 0u8 } else { *sz as u8 };
        out.push(dim_byte); // bWidth
        out.push(dim_byte); // bHeight
        out.push(0); // bColorCount
        out.push(0); // bReserved
        out.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        out.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        out.extend_from_slice(&(dib.len() as u32).to_le_bytes()); // dwBytesInRes
        out.extend_from_slice(&offset.to_le_bytes()); // dwImageOffset
        offset += dib.len() as u32;
    }

    // DIB payloads
    for (_, dib) in dibs {
        out.extend_from_slice(&dib);
    }

    out
}

#[allow(dead_code)]
fn encode_ico_dib(size: usize, rgba: &[u8]) -> Vec<u8> {
    let pixel_bytes = size * size * 4;
    let mask_stride = size.div_ceil(32) * 4;
    let mask_bytes = mask_stride * size;
    let mut dib = Vec::with_capacity(40 + pixel_bytes + mask_bytes);

    // BITMAPINFOHEADER (40 bytes)
    dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
    dib.extend_from_slice(&(size as i32).to_le_bytes()); // biWidth
    dib.extend_from_slice(&((size * 2) as i32).to_le_bytes()); // biHeight (XOR + AND)
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    dib.extend_from_slice(&(pixel_bytes as u32).to_le_bytes()); // biSizeImage
    dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    // XOR bitmap: bottom-up BGRA
    for y in (0..size).rev() {
        for x in 0..size {
            let idx = (y * size + x) * 4;
            dib.push(rgba[idx + 2]); // B
            dib.push(rgba[idx + 1]); // G
            dib.push(rgba[idx]); // R
            dib.push(rgba[idx + 3]); // A
        }
    }

    // AND mask: bottom-up 1bpp (1 = transparent, 0 = opaque)
    let mut row = vec![0u8; mask_stride];
    for y in (0..size).rev() {
        row.fill(0);
        for x in 0..size {
            let alpha = rgba[(y * size + x) * 4 + 3];
            if alpha == 0 {
                row[x / 8] |= 0x80 >> (x % 8);
            }
        }
        dib.extend_from_slice(&row);
    }

    dib
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_has_transparent_corners_and_visible_glyph() {
        let rgba = render_tray_icon_rgba(32, false);
        assert_eq!(rgba.len(), 32 * 32 * 4);
        assert_eq!(rgba[3], 0, "top-left corner must be transparent");
        let opaque_pixels = rgba.as_chunks::<4>().0.iter().filter(|px| px[3] > 200).count();
        assert!(opaque_pixels > 50, "expected visible battery glyph strokes");
    }

    #[test]
    fn builds_valid_multi_size_ico_header() {
        let ico = build_app_ico(&[16, 32]);
        assert_eq!(&ico[0..6], &[0, 0, 1, 0, 2, 0]);
        assert_eq!(ico[6], 16);
        assert_eq!(ico[22], 32);
    }
}
