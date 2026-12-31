//! Paints the keyboard into a straight-alpha RGBA frame. The key layout and labels come from
//! `flamewm_lock::osk`; this module only draws them.

use crate::osk::{Action, Key, Rect};
use flamewm_render_core::glyphs::{self, TextMask};
use flamewm_render_core::pixels::RoundedRect;
use flamewm_render_core::soft;

/// Flat, opaque colours: no gradients, shadows, borders or transparency.
const BACKGROUND: [u8; 4] = [22, 24, 30, 255];
const CHARACTER_KEY: [u8; 4] = [58, 63, 75, 255];
const SPECIAL_KEY: [u8; 4] = [42, 46, 56, 255];
/// Only for a held key and a latched Shift.
const ACCENT: [u8; 4] = [214, 104, 36, 255];
const LABEL: [u8; 4] = [236, 236, 240, 255];
/// Logical sizes. `render` multiplies each by its scale to get device pixels.
const KEY_RADIUS: f32 = 4.0;
/// The visible gap between keys. Each key's touch target is the full layout rectangle; the gap is
/// drawn inside it.
const KEY_GAP: f32 = 3.0;
const LABEL_SIZE: f32 = 24.0;
const MIN_LABEL_SIZE: f32 = 12.0;
/// Clear space kept between a label and its key's edges.
const LABEL_PADDING: f32 = 8.0;

/// A key's layout rectangle in device pixels: `(x, y, width, height)`.
type Cell = (i32, i32, i32, i32);

/// Draws `keys` over a cleared panel of `width` x `height` device pixels. The keys are in logical
/// pixels, as the layout gives them, and `scale` is device pixels per logical pixel: 1.0 for a frame
/// painted at logical size. `pressed` is the key under the finger or pointer, which is drawn in the
/// accent colour.
pub fn render(
    keys: &[Key],
    pressed: Option<Action>,
    shifted: bool,
    width: u32,
    height: u32,
    scale: f32,
) -> Result<Vec<u8>, String> {
    let mut frame = vec![0u8; width as usize * height as usize * 4];
    for pixel in frame.as_chunks_mut::<4>().0 {
        pixel.copy_from_slice(&BACKGROUND);
    }
    for key in keys {
        let cell = device_cell(key.rect, scale);
        let fill = face_color(key.action, pressed, shifted);
        soft::fill_rounded_rect_cpu(&mut frame, width, height, face_box(cell, scale), None, fill)?;
        if !key.label.is_empty() {
            draw_label(&mut frame, width, height, &key.label, cell, scale);
        }
    }
    Ok(frame)
}

fn face_color(action: Action, pressed: Option<Action>, shifted: bool) -> [u8; 4] {
    if pressed == Some(action) {
        return ACCENT;
    }
    match action {
        Action::Shift if shifted => ACCENT,
        Action::Char(_) => CHARACTER_KEY,
        _ => SPECIAL_KEY,
    }
}

/// A layout rectangle in device pixels. Both edges are rounded after scaling, so neighbouring keys
/// meet on the same pixel column at any scale.
fn device_cell(rect: Rect, scale: f32) -> Cell {
    let left = (rect.x as f32 * scale).round() as i32;
    let top = (rect.y as f32 * scale).round() as i32;
    let right = ((rect.x + rect.w) as f32 * scale).round() as i32;
    let bottom = ((rect.y + rect.h) as f32 * scale).round() as i32;
    (left, top, right - left, bottom - top)
}

/// The drawn face of a key: its cell inset by the gap on every side, with the corner radius scaled.
fn face_box((x, y, width, height): Cell, scale: f32) -> RoundedRect {
    let gap = (KEY_GAP * scale).round() as i32;
    RoundedRect {
        x: x + gap,
        y: y + gap,
        width: (width - 2 * gap).max(0) as u32,
        height: (height - 2 * gap).max(0) as u32,
        radius: (KEY_RADIUS * scale).round() as u32,
    }
}

/// The largest size up to `LABEL_SIZE * scale` at which `label` fits in `max_width` device pixels,
/// never below `MIN_LABEL_SIZE * scale`. Narrow keys (on small screens) shrink their word labels
/// instead of clipping.
fn fitted_size(label: &str, max_width: f32, scale: f32) -> f32 {
    let full = LABEL_SIZE * scale;
    let Some(advance) = glyphs::advance_width(label, full) else {
        return full;
    };
    if advance <= max_width || advance <= 0.0 {
        return full;
    }
    (full * max_width / advance).max(MIN_LABEL_SIZE * scale)
}

/// Centres the label on its key's cell, on the cell's vertical middle.
fn draw_label(frame: &mut [u8], width: u32, height: u32, label: &str, cell: Cell, scale: f32) {
    let (x, y, cell_width, cell_height) = cell;
    let padding = LABEL_PADDING * scale;
    let size = fitted_size(label, cell_width as f32 - 2.0 * padding, scale);
    let Some(advance) = glyphs::advance_width(label, size) else {
        return;
    };
    let pen_x = x as f32 + (cell_width as f32 - advance) / 2.0;
    let baseline = y as f32 + cell_height as f32 / 2.0 + size * 0.35;
    if let Some(mask) = glyphs::text_mask(label, size, pen_x, baseline) {
        blend_mask(frame, width, height, &mask);
    }
}

/// Source-over blends the label colour through the glyph coverage. The frame stays opaque.
fn blend_mask(frame: &mut [u8], width: u32, height: u32, mask: &TextMask) {
    for row in 0..mask.height {
        let y = mask.y + row as i32;
        if y < 0 || y >= height as i32 {
            continue;
        }
        for col in 0..mask.width {
            let x = mask.x + col as i32;
            if x < 0 || x >= width as i32 {
                continue;
            }
            let Some(&coverage) = mask.coverage.get((row * mask.width + col) as usize) else {
                continue;
            };
            if coverage == 0 {
                continue;
            }
            let alpha = u32::from(coverage);
            let offset = (y as usize * width as usize + x as usize) * 4;
            for (channel, &src) in LABEL.iter().enumerate() {
                let dst = u32::from(frame[offset + channel]);
                frame[offset + channel] =
                    ((u32::from(src) * alpha + dst * (255 - alpha)) / 255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neighbouring_keys_meet_on_one_device_pixel_column() {
        let left = Rect {
            x: 0.0,
            y: 0.0,
            w: 50.5,
            h: 40.0,
        };
        let right = Rect {
            x: 50.5,
            y: 0.0,
            w: 50.5,
            h: 40.0,
        };
        let (x0, _, w0, _) = device_cell(left, 2.0);
        let (x1, _, _, _) = device_cell(right, 2.0);
        assert_eq!(x0 + w0, x1);
    }

    #[test]
    fn face_is_inset_by_the_scaled_gap_and_radius() {
        let face = face_box((10, 20, 100, 60), 2.0);
        assert_eq!(
            (face.x, face.y, face.width, face.height, face.radius),
            (16, 26, 88, 48, 8)
        );
    }

    #[test]
    fn scale_one_keeps_the_logical_geometry() {
        let face = face_box((10, 20, 100, 60), 1.0);
        assert_eq!(
            (face.x, face.y, face.width, face.height, face.radius),
            (13, 23, 94, 54, 4)
        );
    }
}
