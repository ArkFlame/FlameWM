//! Box-drawing (U+2500 to U+257F), block (U+2580 to U+259F), braille (U+2800 to U+28FF) and Powerline separators
//! (U+E0B0 to U+E0B3) as filled rectangles instead of font glyphs. Font glyphs for these do not reach the cell edges
//! on every line metric, and most fonts lack braille and Powerline entirely, so the cell would show a missing-glyph
//! box. Rectangles meet exactly and never depend on the installed font. Geometry is in cell fractions: x runs 0..=1
//! across the cell, y 0..=1 down it.

/// A filled rectangle inside a cell span. `x` is in cells relative to the run's first column, so a merged
/// full-width band spans several cells; `y` is a fraction of the row height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Arm {
    pub x0: f32,
    pub x1: f32,
    pub y0: f32,
    pub y1: f32,
}

impl Arm {
    const fn new(x0: f32, x1: f32, y0: f32, y1: f32) -> Self {
        Self { x0, x1, y0, y1 }
    }
}

/// Stroke overlap past the cell centre, so arms meet at the junction without a notch.
const EPS: f32 = 1.0 / 16.0;

/// Arms (left, right, up, down) of each supported box glyph; weight 1 light, 2 heavy, 3 double, 0 none.
/// A direct match keeps the lookup O(1) for the border-heavy screens (`htop`, curses UIs) that redraw every tick.
fn box_weights(ch: char) -> Option<[u8; 4]> {
    Some(match ch {
        '─' => [1, 1, 0, 0],
        '━' => [2, 2, 0, 0],
        '═' => [3, 3, 0, 0],
        '│' => [0, 0, 1, 1],
        '┃' => [0, 0, 2, 2],
        '║' => [0, 0, 3, 3],
        '┌' | '╭' => [0, 1, 0, 1],
        '┏' => [0, 2, 0, 2],
        '╔' => [0, 3, 0, 3],
        '┐' | '╮' => [1, 0, 0, 1],
        '┓' => [2, 0, 0, 2],
        '╗' => [3, 0, 0, 3],
        '└' | '╰' => [0, 1, 1, 0],
        '┗' => [0, 2, 2, 0],
        '╚' => [0, 3, 3, 0],
        '┘' | '╯' => [1, 0, 1, 0],
        '┛' => [2, 0, 2, 0],
        '╝' => [3, 0, 3, 0],
        '├' => [0, 1, 1, 1],
        '┣' => [0, 2, 2, 2],
        '╠' => [0, 3, 3, 3],
        '┤' => [1, 0, 1, 1],
        '┫' => [2, 0, 2, 2],
        '╣' => [3, 0, 3, 3],
        '┬' => [1, 1, 0, 1],
        '┳' => [2, 2, 0, 2],
        '╦' => [3, 3, 0, 3],
        '┴' => [1, 1, 1, 0],
        '┻' => [2, 2, 2, 0],
        '╩' => [3, 3, 3, 0],
        '┼' => [1, 1, 1, 1],
        '╋' => [2, 2, 2, 2],
        '╬' => [3, 3, 3, 3],
        '╴' => [1, 0, 0, 0],
        '╵' => [0, 0, 1, 0],
        '╶' => [0, 1, 0, 0],
        '╷' => [0, 0, 0, 1],
        _ => return None,
    })
}

/// Most rectangles any supported glyph needs: a double junction, eight braille dots, or one slice per row of a
/// Powerline separator (sixteen rows per cell).
const MAX_RECTS: usize = 16;

/// Up to four filled rectangles for one glyph, enough for a double junction. Fixed size on the stack, so a screen
/// of borders and bars costs no heap allocation per cell.
#[derive(Clone, Copy, Debug)]
pub struct Rects {
    arms: [(Arm, u32); MAX_RECTS],
    len: usize,
}

impl Rects {
    const EMPTY: (Arm, u32) = (Arm::new(0.0, 0.0, 0.0, 0.0), 0);

    const fn new() -> Self {
        Self {
            arms: [Self::EMPTY; MAX_RECTS],
            len: 0,
        }
    }

    fn push(&mut self, arm: Arm, colour: u32) {
        if let Some(slot) = self.arms.get_mut(self.len) {
            *slot = (arm, colour);
            self.len += 1;
        }
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[must_use]
    pub fn as_slice(&self) -> &[(Arm, u32)] {
        &self.arms[..self.len]
    }
}

/// Thickness bands (y) of a horizontal stroke by weight. Light is one pixel at a 16 pixel cell.
fn h_strokes(weight: u8) -> &'static [(f32, f32)] {
    match weight {
        1 => &[(7.0 / 16.0, 8.0 / 16.0)],
        2 => &[(7.0 / 16.0, 9.0 / 16.0)],
        _ => &[(4.0 / 16.0, 5.0 / 16.0), (11.0 / 16.0, 12.0 / 16.0)],
    }
}

/// Thickness bands (x) of a vertical stroke by weight. Light is one pixel at an 8 pixel cell.
fn v_strokes(weight: u8) -> &'static [(f32, f32)] {
    match weight {
        1 => &[(3.0 / 8.0, 4.0 / 8.0)],
        2 => &[(3.0 / 8.0, 5.0 / 8.0)],
        _ => &[(1.0 / 8.0, 2.0 / 8.0), (6.0 / 8.0, 7.0 / 8.0)],
    }
}

fn box_arms([left, right, up, down]: [u8; 4], colour: u32) -> Rects {
    let mut rects = Rects::new();
    // A pair of arms of equal weight is one full-length stroke, which lets a run of them merge into one rectangle.
    if left > 0 && right > 0 {
        for &(y0, y1) in h_strokes(left) {
            rects.push(Arm::new(0.0, 1.0, y0, y1), colour);
        }
    } else if left + right > 0 {
        let (weight, x0, x1) = if left > 0 {
            (left, 0.0, 0.5 + EPS)
        } else {
            (right, 0.5 - EPS, 1.0)
        };
        for &(y0, y1) in h_strokes(weight) {
            rects.push(Arm::new(x0, x1, y0, y1), colour);
        }
    }
    if up > 0 && down > 0 {
        for &(x0, x1) in v_strokes(up) {
            rects.push(Arm::new(x0, x1, 0.0, 1.0), colour);
        }
    } else if up + down > 0 {
        let (weight, y0, y1) = if up > 0 {
            (up, 0.0, 0.5 + EPS)
        } else {
            (down, 0.5 - EPS, 1.0)
        };
        for &(x0, x1) in v_strokes(weight) {
            rects.push(Arm::new(x0, x1, y0, y1), colour);
        }
    }
    rects
}

/// Braille dot bits (U+2800 + bits) with their grid column (0 left, 1 right) and row (0 top to 3 bottom): dots 1-3
/// run down the left column, dots 4-6 down the right, dots 7 and 8 are the bottom row of the two columns.
const BRAILLE_DOTS: [(u32, u8, u8); 8] = [
    (0x01, 0, 0),
    (0x02, 0, 1),
    (0x04, 0, 2),
    (0x08, 1, 0),
    (0x10, 0, 3),
    (0x20, 1, 1),
    (0x40, 1, 2),
    (0x80, 1, 3),
];

/// Braille pattern: each set dot is a square centred on its grid point, a quarter of the cell wide and a fifth of it
/// tall. Rows are a quarter of the cell apart, so the dots of a spinner frame never touch the cell edge.
fn braille(code: u32, fg: u32) -> Rects {
    let bits = code - 0x2800;
    let mut rects = Rects::new();
    for (bit, col, row) in BRAILLE_DOTS {
        if bits & bit != 0 {
            let cx = if col == 0 { 0.25 } else { 0.75 };
            let cy = (f32::from(row) + 0.5) / 4.0;
            rects.push(Arm::new(cx - 0.125, cx + 0.125, cy - 0.1, cy + 0.1), fg);
        }
    }
    rects
}

/// Half-width of a Powerline chevron stroke, as a fraction of the cell width.
const CHEVRON_WIDTH: f32 = 0.125;

/// Powerline separators U+E0B0 to U+E0B3 as horizontal slices, sixteen per cell. Each slice takes the profile
/// at its mid height: a solid triangle (E0B0 right, E0B2 left) or a thin chevron (E0B1 right, E0B3 left).
fn powerline(code: u32, fg: u32) -> Rects {
    const ROWS: usize = 16;
    let mut rects = Rects::new();
    for row in 0..ROWS {
        let y0 = row as f32 / ROWS as f32;
        let y1 = (row + 1) as f32 / ROWS as f32;
        let mid = f32::midpoint(y0, y1);
        // 0 at the top and bottom edges, 1 at mid height: where a right-pointing edge reaches.
        let apex = 1.0 - (2.0 * mid - 1.0).abs();
        let (x0, x1) = match code {
            0xe0b0 => (0.0, apex),
            0xe0b2 => (1.0 - apex, 1.0),
            0xe0b1 => ((apex - CHEVRON_WIDTH).max(0.0), apex),
            _ => (1.0 - apex, (1.0 - apex + CHEVRON_WIDTH).min(1.0)),
        };
        if x1 > x0 {
            rects.push(Arm::new(x0, x1, y0, y1), fg);
        }
    }
    rects
}

/// `from` blended toward `to` by `num / den` per channel.
#[must_use]
pub fn blend(from: u32, to: u32, num: u32, den: u32) -> u32 {
    let channel = |shift: u32| {
        let (a, b) = ((from >> shift) & 0xff, (to >> shift) & 0xff);
        (a * (den - num) + b * num) / den
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

/// Rectangles that draw `ch`, each with its colour, or `None` when the glyph is drawn as text. `fg` and `bg` are the
/// cell's resolved colours, so shades blend the two. The rectangles live in the returned value, not on the heap.
#[must_use]
pub fn glyph_rects(ch: char, fg: u32, bg: u32) -> Option<Rects> {
    // Ordinary text never reaches the table: one range test instead of the whole match per cell.
    let code = ch as u32;
    if !matches!(code, 0x2500..=0x259f | 0x2800..=0x28ff | 0xe0b0..=0xe0b3) {
        return None;
    }
    if (0x2800..=0x28ff).contains(&code) {
        return Some(braille(code, fg));
    }
    if (0xe0b0..=0xe0b3).contains(&code) {
        return Some(powerline(code, fg));
    }
    if let Some(weights) = box_weights(ch) {
        return Some(box_arms(weights, fg));
    }
    let full = Arm::new(0.0, 1.0, 0.0, 1.0);
    let mut rects = Rects::new();
    let arm = match code {
        0x2580 => Arm::new(0.0, 1.0, 0.0, 0.5),
        // Lower n/8 blocks: 2581 is 1/8, 2587 is 7/8.
        0x2581..=0x2587 => Arm::new(0.0, 1.0, 1.0 - (code - 0x2580) as f32 / 8.0, 1.0),
        0x2588 => full,
        // Left blocks: 2589 is 7/8 wide, 258F is 1/8.
        0x2589..=0x258f => Arm::new(0.0, (0x2590 - code) as f32 / 8.0, 0.0, 1.0),
        0x2590 => Arm::new(0.5, 1.0, 0.0, 1.0),
        // Shades: 2591 is 1/4, 2592 is 1/2, 2593 is 3/4 of the foreground over the background.
        0x2591..=0x2593 => {
            rects.push(full, blend(bg, fg, code - 0x2590, 4));
            return Some(rects);
        }
        0x2594 => Arm::new(0.0, 1.0, 0.0, 1.0 / 8.0),
        0x2595 => Arm::new(7.0 / 8.0, 1.0, 0.0, 1.0),
        // Quadrants 2596 to 259F as bit sets: upper-left 1, upper-right 2, lower-left 4, lower-right 8.
        0x2596..=0x259f => {
            const QUADRANTS: [u8; 10] = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14];
            let bits = QUADRANTS[(code - 0x2596) as usize];
            let quarters = [
                (1, Arm::new(0.0, 0.5, 0.0, 0.5)),
                (2, Arm::new(0.5, 1.0, 0.0, 0.5)),
                (4, Arm::new(0.0, 0.5, 0.5, 1.0)),
                (8, Arm::new(0.5, 1.0, 0.5, 1.0)),
            ];
            for (bit, arm) in quarters {
                if bits & bit != 0 {
                    rects.push(arm, fg);
                }
            }
            return Some(rects);
        }
        _ => return None,
    };
    rects.push(arm, fg);
    Some(rects)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_and_vertical_light_lines_are_single_full_bands() {
        let line = glyph_rects('─', 0x00ff_ffff, 0).expect("box glyph");
        assert_eq!(
            line.as_slice(),
            &[(Arm::new(0.0, 1.0, 7.0 / 16.0, 8.0 / 16.0), 0x00ff_ffff)]
        );
        let bar = glyph_rects('│', 1, 0).expect("box glyph");
        assert_eq!(bar.len(), 1);
        let (arm, _) = bar.as_slice()[0];
        assert_eq!((arm.y0, arm.y1), (0.0, 1.0));
    }

    #[test]
    fn cross_is_two_full_bands_and_corner_has_two_arms() {
        assert_eq!(glyph_rects('┼', 1, 0).expect("cross").len(), 2);
        assert_eq!(glyph_rects('┌', 1, 0).expect("corner").len(), 2);
    }

    #[test]
    fn double_lines_are_two_strokes_per_direction() {
        assert_eq!(glyph_rects('═', 1, 0).expect("double").len(), 2);
        assert_eq!(glyph_rects('║', 1, 0).expect("double").len(), 2);
    }

    #[test]
    fn block_elements_cover_their_fraction_of_the_cell() {
        let lower_half = glyph_rects('\u{2584}', 1, 0).expect("block");
        assert_eq!(lower_half.as_slice()[0].0, Arm::new(0.0, 1.0, 0.5, 1.0));
        let left_eighth = glyph_rects('\u{258f}', 1, 0).expect("block");
        assert_eq!(left_eighth.as_slice()[0].0, Arm::new(0.0, 0.125, 0.0, 1.0));
        let upper_left = glyph_rects('\u{2598}', 1, 0).expect("quadrant");
        assert_eq!(upper_left.as_slice()[0].0, Arm::new(0.0, 0.5, 0.0, 0.5));
        assert_eq!(glyph_rects('\u{259f}', 1, 0).expect("quadrant").len(), 3);
    }

    #[test]
    fn shades_blend_foreground_into_background() {
        let half = glyph_rects('\u{2592}', 0x00ff_ffff, 0x0000_0000).expect("shade");
        assert_eq!(half.as_slice()[0].1, 0x007f_7f7f);
        let quarter = glyph_rects('\u{2591}', 0x00ff_ffff, 0x0000_0000).expect("shade");
        assert_eq!(quarter.as_slice()[0].1, 0x003f_3f3f);
    }

    #[test]
    fn braille_dots_sit_on_the_two_by_four_grid() {
        // Blank pattern draws nothing; a full pattern is eight dots.
        assert_eq!(glyph_rects('\u{2800}', 1, 0).expect("braille").len(), 0);
        assert_eq!(glyph_rects('\u{28ff}', 1, 0).expect("braille").len(), 8);
        // U+2801 is dot 1: top-left of the 2 by 4 grid.
        let dot = glyph_rects('\u{2801}', 1, 0).expect("braille");
        assert_eq!(dot.len(), 1);
        let (arm, _) = dot.as_slice()[0];
        assert_close(arm.x0, 0.125);
        assert_close(arm.x1, 0.375);
        assert_close(arm.y0, 0.025);
        assert_close(arm.y1, 0.225);
        // U+2880 is dot 8: bottom-right of the grid.
        let (arm, _) = glyph_rects('\u{2880}', 1, 0).expect("braille").as_slice()[0];
        assert_close(arm.x0, 0.625);
        assert_close(arm.y0, 0.775);
    }

    #[test]
    fn powerline_triangles_fill_half_the_cell() {
        for ch in ['\u{e0b0}', '\u{e0b2}'] {
            let rects = glyph_rects(ch, 1, 0).expect("powerline");
            let area: f32 = rects
                .as_slice()
                .iter()
                .map(|(arm, _)| (arm.x1 - arm.x0) * (arm.y1 - arm.y0))
                .sum();
            assert!((area - 0.5).abs() < 0.04, "{ch:?} covers {area}");
        }
        // The right triangle touches the left edge at every row and reaches the right edge only at mid height.
        let rects = glyph_rects('\u{e0b0}', 1, 0).expect("powerline");
        let first = rects.as_slice()[0].0;
        assert_close(first.x0, 0.0);
        assert!(
            first.x1 < 0.1,
            "top row stays near the left edge: {first:?}"
        );
    }

    #[test]
    fn powerline_chevrons_are_thin_and_not_filled() {
        for ch in ['\u{e0b1}', '\u{e0b3}'] {
            let rects = glyph_rects(ch, 1, 0).expect("powerline");
            let area: f32 = rects
                .as_slice()
                .iter()
                .map(|(arm, _)| (arm.x1 - arm.x0) * (arm.y1 - arm.y0))
                .sum();
            assert!(area > 0.05 && area < 0.2, "{ch:?} covers {area}");
        }
    }

    #[test]
    fn other_characters_stay_text() {
        assert!(glyph_rects('a', 1, 0).is_none());
        assert!(glyph_rects('中', 1, 0).is_none());
        // Nerd Font icons and emoji are not builtin: they need a face that has them.
        assert!(glyph_rects('\u{f013}', 1, 0).is_none());
        assert!(glyph_rects('\u{1f680}', 1, 0).is_none());
        assert!(
            glyph_rects('┄', 1, 0).is_none(),
            "dashed lines are not in the table"
        );
    }

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-4,
            "{actual} is not {expected}"
        );
    }
}
