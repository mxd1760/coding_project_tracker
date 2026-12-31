//! The app icon, drawn in code so there is no image file to ship.
//!
//! Used for the window at runtime (`main.rs`) and, through `build.rs`,
//! embedded in the .exe as a multi-size .ico so Explorer, the taskbar and
//! desktop shortcuts show it too. Keep this file free of dependencies: the
//! build script includes it directly.
//!
//! Design: a dark slate rounded square holding a short "project list" of
//! three rows, each a status-colored dot (Active green, Paused amber,
//! Planned blue, as in the app's badges) followed by a white bar.

/// Width and height of the window icon in pixels. Windows scales it down for the taskbar.
pub const SIZE: u32 = 128;

/// Sizes stored in the .ico file. Windows picks the closest one wherever it
/// shows the icon.
pub const ICO_SIZES: [u32; 7] = [16, 20, 24, 32, 48, 64, 256];

/// Samples per pixel along each axis, for anti-aliased edges.
const SUPERSAMPLE: u32 = 4;

type Rgba = [f32; 4];

const CLEAR: Rgba = [0.0, 0.0, 0.0, 0.0];
const BACKGROUND: Rgba = rgb(32, 42, 60);
const WHITE: Rgba = rgb(240, 244, 250);
const GREEN: Rgba = rgb(60, 185, 95);
const AMBER: Rgba = rgb(235, 160, 45);
const BLUE: Rgba = rgb(110, 170, 235);

const fn rgb(r: u8, g: u8, b: u8) -> Rgba {
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0]
}

/// RGBA8 pixels of the window icon, row by row.
pub fn render() -> Vec<u8> {
    render_at(SIZE)
}

/// RGBA8 pixels at `size` x `size`, row by row.
pub fn render_at(size: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    let n = (SUPERSAMPLE * SUPERSAMPLE) as f32;
    for y in 0..size {
        for x in 0..size {
            // Average premultiplied colour over the sub-samples.
            let mut acc = [0.0f32; 4];
            for sy in 0..SUPERSAMPLE {
                for sx in 0..SUPERSAMPLE {
                    let u = (x as f32 + (sx as f32 + 0.5) / SUPERSAMPLE as f32) / size as f32;
                    let v = (y as f32 + (sy as f32 + 0.5) / SUPERSAMPLE as f32) / size as f32;
                    let c = sample(u, v);
                    for i in 0..3 {
                        acc[i] += c[i] * c[3];
                    }
                    acc[3] += c[3];
                }
            }
            let alpha = acc[3] / n;
            for &channel in &acc[..3] {
                let straight = if acc[3] > 0.0 { channel / acc[3] } else { 0.0 };
                out.push((straight * 255.0).round() as u8);
            }
            out.push((alpha * 255.0).round() as u8);
        }
    }
    out
}

/// A Windows .ico file holding the icon at every size in [`ICO_SIZES`], as
/// 32-bit BMP images (alpha included), which every Windows version reads.
pub fn ico_bytes() -> Vec<u8> {
    let images: Vec<Vec<u8>> = ICO_SIZES.iter().map(|&s| ico_bmp(s)).collect();
    let count = images.len() as u16;
    let mut out = Vec::new();
    // ICONDIR: reserved, type 1 = icon, image count.
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (&size, image) in ICO_SIZES.iter().zip(&images) {
        // ICONDIRENTRY. A width or height of 0 means 256.
        let dim = if size >= 256 { 0 } else { size as u8 };
        out.extend_from_slice(&[dim, dim, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes()); // colour planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        out.extend_from_slice(&(image.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += image.len() as u32;
    }
    for image in images {
        out.extend_from_slice(&image);
    }
    out
}

/// One icon image: a BITMAPINFOHEADER, BGRA rows bottom-up, then the 1-bit
/// AND mask (all zero: the alpha channel already says what's transparent).
fn ico_bmp(size: u32) -> Vec<u8> {
    let rgba = render_at(size);
    let mask_row = size.div_ceil(32) * 4;
    let mut out = Vec::new();
    out.extend_from_slice(&40u32.to_le_bytes()); // header size
    out.extend_from_slice(&(size as i32).to_le_bytes());
    out.extend_from_slice(&(2 * size as i32).to_le_bytes()); // colour + mask
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    out.extend_from_slice(&0u32.to_le_bytes()); // no compression
    out.extend_from_slice(&(size * size * 4 + mask_row * size).to_le_bytes());
    out.extend_from_slice(&[0; 16]); // resolution and palette: unused
    for y in (0..size).rev() {
        for x in 0..size {
            let i = ((y * size + x) * 4) as usize;
            out.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
        }
    }
    out.resize(out.len() + (mask_row * size) as usize, 0);
    out
}

/// Colour at (u, v), both 0..1 from the top-left. Later shapes paint over earlier ones.
fn sample(u: f32, v: f32) -> Rgba {
    let mut color = CLEAR;
    if in_rounded_rect(u, v, [0.04, 0.04, 0.96, 0.96], 0.22) {
        color = BACKGROUND;
    }
    let rows = [(0.29, GREEN, 0.78), (0.50, AMBER, 0.70), (0.71, BLUE, 0.62)];
    for (cy, dot, bar_end) in rows {
        if in_circle(u, v, 0.27, cy, 0.075) {
            color = dot;
        }
        if in_rounded_rect(u, v, [0.40, cy - 0.045, bar_end, cy + 0.045], 0.045) {
            color = WHITE;
        }
    }
    color
}

fn in_circle(u: f32, v: f32, cx: f32, cy: f32, r: f32) -> bool {
    (u - cx).powi(2) + (v - cy).powi(2) <= r * r
}

/// `rect` is [left, top, right, bottom].
fn in_rounded_rect(u: f32, v: f32, rect: [f32; 4], radius: f32) -> bool {
    let [l, t, r, b] = rect;
    if u < l || u > r || v < t || v > b {
        return false;
    }
    // Distance into the corner region, if any.
    let dx = (l + radius - u).max(u - (r - radius)).max(0.0);
    let dy = (t + radius - v).max(v - (b - radius)).max(0.0);
    dx * dx + dy * dy <= radius * radius
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(px: &[u8], x: u32, y: u32) -> [u8; 4] {
        let i = ((y * SIZE + x) * 4) as usize;
        px[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn icon_has_transparent_corners_and_opaque_body() {
        let px = render();
        assert_eq!(px.len(), (SIZE * SIZE * 4) as usize);
        assert_eq!(pixel(&px, 0, 0)[3], 0, "corner is transparent");
        assert_eq!(pixel(&px, SIZE - 1, SIZE - 1)[3], 0);
        let mid = pixel(&px, SIZE / 2, SIZE / 2);
        assert_eq!(mid[3], 255, "centre is opaque");
        // The first status dot is green.
        let dot = pixel(
            &px,
            (0.27 * SIZE as f32) as u32,
            (0.29 * SIZE as f32) as u32,
        );
        assert!(dot[1] > dot[0] && dot[1] > dot[2], "{dot:?}");
    }

    #[test]
    fn ico_file_is_well_formed() {
        let ico = ico_bytes();
        let u16_at = |i: usize| u16::from_le_bytes([ico[i], ico[i + 1]]);
        let u32_at = |i: usize| u32::from_le_bytes(ico[i..i + 4].try_into().unwrap());
        assert_eq!((u16_at(0), u16_at(2)), (0, 1));
        assert_eq!(u16_at(4) as usize, ICO_SIZES.len());
        let mut end = 6 + 16 * ICO_SIZES.len();
        for (k, &size) in ICO_SIZES.iter().enumerate() {
            let entry = 6 + 16 * k;
            assert_eq!(ico[entry], if size == 256 { 0 } else { size as u8 });
            let (len, offset) = (u32_at(entry + 8) as usize, u32_at(entry + 12) as usize);
            assert_eq!(offset, end, "images are back to back");
            assert_eq!(u32_at(offset + 4), size);
            assert_eq!(u32_at(offset + 8), 2 * size);
            end += len;
        }
        assert_eq!(end, ico.len());
    }
}
