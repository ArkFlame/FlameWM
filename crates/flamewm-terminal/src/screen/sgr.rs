//! SGR extended colour parsing (`38/48` in both semicolon and colon forms).

use super::cell::Color;

/// A palette index from a `38;5;n` operand. Past 255 it clamps to the last entry, as foot does (`foot/csi.c`
/// clamps `38;5;<idx>` to the table size); a plain `as u8` wrapped 260 to entry 4.
fn indexed(n: u16) -> Color {
    Color::Indexed(channel(n))
}

/// One 8-bit operand (palette index or RGB component), clamped to 255 by the same policy as `indexed`: a plain
/// `as u8` wrapped 256 to 0 and 300 to 44.
fn channel(n: u16) -> u8 {
    u8::try_from(n).unwrap_or(u8::MAX)
}

/// Parses `38/48` extended colours in both forms: `38;5;n` / `38;2;r;g;b` (separate groups) and `38:5:n` /
/// `38:2:cs:r:g:b` (one group). Returns the colour and how many extra groups it consumed.
pub(super) fn extended_color(
    group: &[u16],
    params: &[Vec<u16>],
    index: usize,
) -> (Option<Color>, usize) {
    if group.len() > 1 {
        return match group[1] {
            5 => (group.get(2).copied().map(indexed), 0),
            2 if group.len() >= 6 => (
                Some(Color::Rgb(
                    channel(group[3]),
                    channel(group[4]),
                    channel(group[5]),
                )),
                0,
            ),
            2 if group.len() >= 5 => (
                Some(Color::Rgb(
                    channel(group[2]),
                    channel(group[3]),
                    channel(group[4]),
                )),
                0,
            ),
            _ => (None, 0),
        };
    }
    let first = |i: usize| {
        params
            .get(index + i)
            .and_then(|g| g.first())
            .copied()
            .unwrap_or(0)
    };
    match params.get(index + 1).and_then(|g| g.first()).copied() {
        Some(5) => (Some(indexed(first(2))), 2),
        Some(2) => (
            Some(Color::Rgb(
                channel(first(2)),
                channel(first(3)),
                channel(first(4)),
            )),
            4,
        ),
        _ => (None, 0),
    }
}
