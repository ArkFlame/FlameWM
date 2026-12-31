//! Character width (East Asian wide, combining marks) and the DEC Special Graphics line-drawing map.

mod tables;

use std::cmp::Ordering;

use self::tables::{WIDE, ZERO_WIDTH};

/// Invisible format scalars: bidi controls, joiners, the BOM, variation selectors and tags. They never take a cell and
/// never attach to one, so a program cannot spend a cell or smuggle a reordering override into a copy.
/// (U+00AD stays width 1, as in glibc.)
fn is_format(u: u32) -> bool {
    in_table(FORMAT, u)
}

const FORMAT: &[(u32, u32)] = &[
    (0x061c, 0x061c),
    (0x180e, 0x180e),
    (0x200b, 0x200f),
    (0x2028, 0x202e),
    (0x2060, 0x206f),
    (0xfe00, 0xfe0f),
    (0xfeff, 0xfeff),
    (0xfff0, 0xfffb),
    (0xe0000, 0xe0fff),
];

/// Whether `u` lies in one of the sorted, inclusive ranges of `table`.
fn in_table(table: &[(u32, u32)], u: u32) -> bool {
    table
        .binary_search_by(|&(lo, hi)| {
            if hi < u {
                Ordering::Less
            } else if lo > u {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        })
        .is_ok()
}

const BMP_LEN: usize = 0x1_0000;

/// Sets `[lo, hi]` of every range in `table`, clipped to the basic plane and to U+0300 and up.
const fn paint_widths(out: &mut [u8; BMP_LEN], table: &[(u32, u32)], width: u8) {
    let mut index = 0;
    while index < table.len() {
        let (lo, hi) = table[index];
        let mut u = if lo < 0x300 { 0x300 } else { lo as usize };
        while u <= hi as usize && u < BMP_LEN {
            out[u] = width;
            u += 1;
        }
        index += 1;
    }
}

#[allow(clippy::large_stack_arrays)] // evaluated at compile time
const fn bmp_widths() -> [u8; BMP_LEN] {
    let mut out = [1; BMP_LEN];
    // Later paints win, matching `search_width`: zero width is tested before wide.
    paint_widths(&mut out, WIDE, 2);
    paint_widths(&mut out, ZERO_WIDTH, 0);
    paint_widths(&mut out, FORMAT, 0);
    out
}

/// Width of every basic-plane scalar, built at compile time: one load per character instead of two range searches.
#[allow(clippy::large_stack_arrays)]
static BMP_WIDTHS: [u8; BMP_LEN] = bmp_widths();

/// Display width of one scalar: 0 for zero-width scalars (combining marks and format controls), 2 for East Asian
/// wide and emoji ranges, else 1.
#[must_use]
pub fn char_width(c: char) -> usize {
    match BMP_WIDTHS.get(c as usize) {
        Some(&width) => usize::from(width),
        None => search_width(c),
    }
}

/// [`char_width`] by range search, for the supplementary planes.
fn search_width(c: char) -> usize {
    let u = c as u32;
    // Everything below U+0300 is one cell (ASCII, Latin-1); the range search starts above it.
    if u < 0x300 {
        return 1;
    }
    if is_format(u) || in_table(ZERO_WIDTH, u) {
        0
    } else if in_table(WIDE, u) {
        2
    } else {
        1
    }
}

/// True for a zero-width scalar that joins the cell before it (a combining mark or a Hangul jamo). Format controls are
/// zero-width too, but they are dropped rather than attached.
#[must_use]
pub fn is_combining(c: char) -> bool {
    let u = c as u32;
    u >= 0x300 && !is_format(u) && in_table(ZERO_WIDTH, u)
}

/// DEC Special Graphics (ESC ( 0): the line-drawing characters used by curses programs.
pub(super) fn dec_graphics(c: char) -> char {
    match c {
        '`' => '◆',
        'a' => '▒',
        'f' => '°',
        'g' => '±',
        'j' => '┘',
        'k' => '┐',
        'l' => '┌',
        'm' => '└',
        'n' => '┼',
        'o' => '⎺',
        'p' => '⎻',
        'q' => '─',
        'r' => '⎼',
        's' => '⎽',
        't' => '├',
        'u' => '┤',
        'v' => '┴',
        'w' => '┬',
        'x' => '│',
        'y' => '≤',
        'z' => '≥',
        '{' => 'π',
        '|' => '≠',
        '}' => '£',
        '~' => '·',
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_width_table_matches_the_range_search_for_every_scalar() {
        for c in '\0'..=char::MAX {
            assert_eq!(char_width(c), search_width(c), "U+{:04X}", c as u32);
        }
    }
}
