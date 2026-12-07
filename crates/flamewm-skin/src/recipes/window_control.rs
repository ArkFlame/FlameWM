//! Titlebar window-control style: the single colour owner for minimize, maximize/restore and
//! close, shared by the Wayland chrome and the X11 frame.
//!
//! Hover and pressed are inverted for minimize/maximize: a light fill with a dark glyph. Close
//! takes the red fill with a light glyph. The rest state keeps the light glyph on the titlebar.

use crate::palette::{LIGHT_TEXT, Palette, Rgb, TEXT};
use crate::recipes::window_chrome::WINDOW_CHROME;

/// Pressed fill for minimize/maximize on Dark ink: one step darker than the hover fill.
pub const INVERTED_PRESSED_FILL: Rgb = Rgb(0x00c7_c9cb);
/// Pressed fill for minimize/maximize on Light ink: one step lighter than the dark hover fill.
pub const LIGHT_INVERTED_PRESSED_FILL: Rgb = Rgb(0x0034_3a40);
/// Pressed fill for close: one step darker than `WINDOW_CHROME.close_hover`.
pub const CLOSE_PRESSED_FILL: Rgb = Rgb(0x00c4_2b1c);

/// Straight alpha of a resting control plate (circle disk or square tile): the titlebar ink at
/// about 9%, so the shape reads at rest without a new colour. Both backends paint it.
pub const REST_PLATE_ALPHA: u8 = 24;

/// Resting plate for the square button style: `(rgb, straight alpha)`. The circle style has no
/// resting plate; its disk appears only on hover or press.
#[must_use]
pub const fn rest_plate(ink: Palette) -> (Rgb, u8) {
    (ink.text, REST_PLATE_ALPHA)
}

/// Top-left origin of an `edge`-square control box centred in a cell (`cell_start`, `cell_len`).
/// Whole-pixel floor, shared by both backends so the glyph and its hover disk land on one grid.
#[must_use]
pub const fn glyph_origin(cell_start: i32, cell_len: i32, edge: u32) -> i32 {
    cell_start + (cell_len - edge as i32).div_euclid(2)
}

/// Straight coverage (0..=255) of the hover disk over an `edge`-square box, row-major.
///
/// The disk is inscribed in the box: centre `(edge/2, edge/2)`, radius `edge/2`, so it is
/// symmetric about the box centre and no pixel outside the box can be covered. Each pixel is
/// 4x4 supersampled, which gives the rim intermediate alpha.
#[must_use]
pub fn hover_disk_coverage(edge: u32) -> Vec<u8> {
    const SAMPLES: u32 = 4;
    // `(sample + 0.5) / SAMPLES` per subsample, exact in f32; constant per call.
    const SAMPLE_OFFSETS: [f32; SAMPLES as usize] = [0.125, 0.375, 0.625, 0.875];
    let radius = edge as f32 / 2.0;
    let radius_sq = radius * radius;
    let mut coverage = Vec::with_capacity((edge * edge) as usize);
    for y in 0..edge {
        for x in 0..edge {
            let mut inside = 0;
            for sy in SAMPLE_OFFSETS {
                let py = y as f32 + sy - radius;
                let py_sq = py * py;
                for sx in SAMPLE_OFFSETS {
                    let px = x as f32 + sx - radius;
                    if px * px + py_sq <= radius_sq {
                        inside += 1;
                    }
                }
            }
            coverage.push(((inside * 255 + SAMPLES * SAMPLES / 2) / (SAMPLES * SAMPLES)) as u8);
        }
    }
    coverage
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ControlKind {
    Minimize,
    /// Maximize and restore share one style.
    Maximize,
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ControlState {
    #[default]
    Rest,
    Hover,
    Pressed,
}

impl ControlState {
    /// Pressed wins over hover; a pointer on a control that is armed is pressed.
    #[must_use]
    pub const fn from_pointer(hovered: bool, pressed: bool) -> Self {
        if pressed {
            Self::Pressed
        } else if hovered {
            Self::Hover
        } else {
            Self::Rest
        }
    }
}

/// Fill behind the glyph (`None` at rest: the titlebar shows through) and the glyph colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ControlColors {
    pub background: Option<Rgb>,
    pub glyph: Rgb,
}

/// Colours for one control. `ink` is the titlebar's text palette (`ChromeTokens::ink`): the rest
/// glyph takes its text ink, and minimize/maximize hover and pressed invert against it. Close keeps
/// its red fill with a light glyph whatever the ink.
#[must_use]
pub const fn control_colors(kind: ControlKind, state: ControlState, ink: Palette) -> ControlColors {
    let light = ink.text.0 == LIGHT_TEXT.0;
    match (kind, state) {
        (_, ControlState::Rest) => ControlColors {
            background: None,
            glyph: ink.text,
        },
        (ControlKind::Close, ControlState::Hover) => ControlColors {
            background: Some(WINDOW_CHROME.close_hover),
            glyph: TEXT,
        },
        (ControlKind::Close, ControlState::Pressed) => ControlColors {
            background: Some(CLOSE_PRESSED_FILL),
            glyph: TEXT,
        },
        (_, ControlState::Hover) => ControlColors {
            background: Some(ink.text),
            glyph: ink.panel,
        },
        (_, ControlState::Pressed) => ControlColors {
            background: Some(if light {
                LIGHT_INVERTED_PRESSED_FILL
            } else {
                INVERTED_PRESSED_FILL
            }),
            glyph: ink.panel,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn min_and_max_hover_invert_to_white_fill_with_dark_glyph() {
        for kind in [ControlKind::Minimize, ControlKind::Maximize] {
            let hover = control_colors(kind, ControlState::Hover, Palette::RWR_0_0_9);
            assert_eq!(hover.background, Some(Rgb(0x00f1_f2f3)));
            assert_eq!(hover.glyph, Rgb(0x001c_1c1c));
        }
    }

    #[test]
    fn light_ink_inverts_min_and_max_against_dark_text() {
        let ink = crate::palette::Palette::LIGHT;
        let hover = control_colors(ControlKind::Minimize, ControlState::Hover, ink);
        assert_eq!(hover.background, Some(ink.text));
        assert_eq!(hover.glyph, ink.panel);
        assert_eq!(
            control_colors(ControlKind::Maximize, ControlState::Rest, ink).glyph,
            ink.text
        );
    }

    #[test]
    fn close_hover_is_red_with_light_glyph() {
        let hover = control_colors(ControlKind::Close, ControlState::Hover, Palette::RWR_0_0_9);
        assert_eq!(hover.background, Some(Rgb(0x00e8_1123)));
        assert_eq!(hover.glyph, Rgb(0x00f1_f2f3));
    }

    #[test]
    fn pressed_states_are_distinct_from_hover() {
        for kind in [
            ControlKind::Minimize,
            ControlKind::Maximize,
            ControlKind::Close,
        ] {
            let hover = control_colors(kind, ControlState::Hover, Palette::RWR_0_0_9);
            let pressed = control_colors(kind, ControlState::Pressed, Palette::RWR_0_0_9);
            assert_ne!(hover.background, pressed.background, "{kind:?}");
        }
        assert_eq!(
            control_colors(
                ControlKind::Minimize,
                ControlState::Pressed,
                Palette::RWR_0_0_9
            )
            .background,
            Some(INVERTED_PRESSED_FILL)
        );
        assert_eq!(
            control_colors(
                ControlKind::Close,
                ControlState::Pressed,
                Palette::RWR_0_0_9
            )
            .background,
            Some(CLOSE_PRESSED_FILL)
        );
    }

    #[test]
    fn rest_has_no_fill_and_light_glyph_for_every_kind() {
        for kind in [
            ControlKind::Minimize,
            ControlKind::Maximize,
            ControlKind::Close,
        ] {
            assert_eq!(
                control_colors(kind, ControlState::Rest, Palette::RWR_0_0_9),
                ControlColors {
                    background: None,
                    glyph: Rgb(0x00f1_f2f3),
                }
            );
        }
    }

    /// Coverage-weighted centroid of a square coverage mask, in box coordinates.
    fn centroid(mask: &[u8], edge: u32) -> (f64, f64) {
        let (mut sum, mut sx, mut sy) = (0.0f64, 0.0f64, 0.0f64);
        for (index, &c) in mask.iter().enumerate() {
            let (x, y) = (index as u32 % edge, index as u32 / edge);
            let w = f64::from(c);
            sum += w;
            sx += w * (f64::from(x) + 0.5);
            sy += w * (f64::from(y) + 0.5);
        }
        (sx / sum, sy / sum)
    }

    #[test]
    fn hover_disk_centre_is_the_box_centre_for_odd_and_even_edges() {
        for edge in [4, 5, 13, 14, 15, 16, 17] {
            let mask = hover_disk_coverage(edge);
            let (cx, cy) = centroid(&mask, edge);
            let mid = f64::from(edge) / 2.0;
            assert!(
                (cx - mid).abs() < 1e-9,
                "edge {edge}: centre x {cx} != {mid}"
            );
            assert!(
                (cy - mid).abs() < 1e-9,
                "edge {edge}: centre y {cy} != {mid}"
            );
        }
    }

    #[test]
    fn hover_disk_is_symmetric_and_antialiased_at_the_rim() {
        for edge in [13, 16] {
            let mask = hover_disk_coverage(edge);
            let e = edge as usize;
            for y in 0..e {
                for x in 0..e {
                    assert_eq!(mask[y * e + x], mask[y * e + (e - 1 - x)], "mirror x");
                    assert_eq!(mask[y * e + x], mask[(e - 1 - y) * e + x], "mirror y");
                }
            }
            let partial = mask.iter().filter(|&&c| c > 0 && c < 255).count();
            assert!(partial > 0, "edge {edge}: rim has no intermediate alpha");
            assert_eq!(mask[(e / 2) * e + e / 2], 255, "interior is fully covered");
        }
    }

    #[test]
    fn glyph_origin_centres_the_box_in_its_cell() {
        assert_eq!(glyph_origin(0, 38, 16), 11);
        assert_eq!(glyph_origin(100, 38, 16), 111);
        assert_eq!(glyph_origin(0, 31, 16), 7);
        // Odd edge in an even cell rounds down to a whole pixel.
        assert_eq!(glyph_origin(0, 38, 13), 12);
    }

    #[test]
    fn pointer_state_maps_pressed_over_hover_over_rest() {
        assert_eq!(ControlState::from_pointer(false, false), ControlState::Rest);
        assert_eq!(ControlState::from_pointer(true, false), ControlState::Hover);
        assert_eq!(
            ControlState::from_pointer(true, true),
            ControlState::Pressed
        );
        assert_eq!(
            ControlState::from_pointer(false, true),
            ControlState::Pressed
        );
    }
}
