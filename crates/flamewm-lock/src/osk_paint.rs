//! Paints the keyboard into a straight-alpha RGBA frame. The key layout and labels come from
//! `flamewm_lock::osk`; this module only draws them.

use crate::osk::{Action, Key};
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
const KEY_RADIUS: u32 = 4;
/// The visible gap between keys. Each key's touch target is the full layout rectangle; the gap is
/// drawn inside it.
const KEY_GAP: i32 = 3;
const LABEL_SIZE: f32 = 24.0;
const MIN_LABEL_SIZE: f32 = 12.0;
/// Clear space kept between a label and its key's edges.
const LABEL_PADDING: f32 = 8.0;

/// Draws `keys` over a cleared panel of `width` x `height`. `pressed` is the key under the finger or
/// pointer, which is drawn in the accent colour.
pub fn render(
    keys: &[Key],
    pressed: Option<Action>,
    shifted: bool,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, String> {
    let mut frame = vec![0u8; width as usize * height as usize * 4];
    for pixel in frame.chunks_exact_mut(4) {
        pixel.copy_from_slice(&BACKGROUND);
    }
    for key in keys {
        let fill = face_color(key.action, pressed, shifted);
        soft::fill_rounded_rect_cpu(&mut frame, width, height, key_box(key), None, fill)?;
        if !key.label.is_empty() {
            draw_label(&mut frame, width, height, key);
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

/// The drawn face of a key: its layout rectangle inset by the gap on every side.
fn key_box(key: &Key) -> RoundedRect {
    let x = key.rect.x.round() as i32 + KEY_GAP;
    let y = key.rect.y.round() as i32 + KEY_GAP;
    let width = (key.rect.w.round() as i32 - 2 * KEY_GAP).max(0) as u32;
    let height = (key.rect.h.round() as i32 - 2 * KEY_GAP).max(0) as u32;
    RoundedRect {
        x,
        y,
        width,
        height,
        radius: KEY_RADIUS,
    }
}

/// The largest size up to `LABEL_SIZE` at which `label` fits in `max_width`, never below
/// `MIN_LABEL_SIZE`. Narrow keys (on small screens) shrink their word labels instead of clipping.
fn fitted_size(label: &str, max_width: f32) -> f32 {
    let Some(advance) = glyphs::advance_width(label, LABEL_SIZE) else {
        return LABEL_SIZE;
    };
    if advance <= max_width || advance <= 0.0 {
        return LABEL_SIZE;
    }
    (LABEL_SIZE * max_width / advance).max(MIN_LABEL_SIZE)
}

/// Centres the label on its key, on the key's vertical middle.
fn draw_label(frame: &mut [u8], width: u32, height: u32, key: &Key) {
    let rect = key.rect;
    let size = fitted_size(&key.label, rect.w as f32 - 2.0 * LABEL_PADDING);
    let Some(advance) = glyphs::advance_width(&key.label, size) else {
        return;
    };
    let pen_x = rect.x as f32 + (rect.w as f32 - advance) / 2.0;
    let baseline = (rect.y + rect.h / 2.0) as f32 + size * 0.35;
    if let Some(mask) = glyphs::text_mask(&key.label, size, pen_x, baseline) {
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
