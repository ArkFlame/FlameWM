//! Visual order of one line of text: a dependency-free reduction of the Unicode bidirectional
//! algorithm (UAX #9) for the software glyph path.
//!
//! The glyph path draws one code point after another, left to right. [`visual_order`] returns the
//! same characters in the order they must be drawn: each run of right-to-left characters is
//! reversed, and the whole line is reversed when its first letter is right-to-left. Left-to-right
//! runs, digits included, keep their order inside a right-to-left line. Neutral characters (spaces,
//! punctuation, combining marks) take the direction of the strong text on both sides, or the
//! paragraph direction at the edges (UAX #9 N1 and N2).
//!
//! Not handled here: explicit embedding, override and isolate controls, bracket mirroring, and
//! Arabic joining into contextual letter forms. Those stay open in issue #377.

use std::borrow::Cow;

/// Blocks that hold right-to-left scripts, from Hebrew through the Arabic presentation forms and
/// the right-to-left supplementary planes. Text outside them needs no reordering.
fn in_rtl_block(code: u32) -> bool {
    matches!(
        code,
        0x0590..=0x08FF
            | 0xFB1D..=0xFDFF
            | 0xFE70..=0xFEFF
            | 0x10800..=0x10FFF
            | 0x1E800..=0x1EFFF
    )
}

/// Strong direction of `character`: `Some(true)` for right-to-left, `Some(false)` for
/// left-to-right, `None` for a neutral.
fn strong_direction(character: char) -> Option<bool> {
    if character.is_numeric() {
        // Digits, Arabic-Indic ones included, read left to right even inside right-to-left text.
        Some(false)
    } else if in_rtl_block(u32::from(character)) {
        // Letters are right-to-left; marks and punctuation of those scripts are neutral.
        character.is_alphabetic().then_some(true)
    } else if character.is_alphabetic() {
        Some(false)
    } else {
        None
    }
}

/// Returns `text` in visual, left-to-right drawing order. Borrows the input when its order does not
/// change, which is every line without right-to-left letters.
#[must_use]
pub(crate) fn visual_order(text: &str) -> Cow<'_, str> {
    if !text.chars().any(|character| in_rtl_block(u32::from(character))) {
        return Cow::Borrowed(text);
    }
    let characters: Vec<char> = text.chars().collect();
    let strong: Vec<Option<bool>> = characters
        .iter()
        .map(|&character| strong_direction(character))
        .collect();
    if !strong.contains(&Some(true)) {
        return Cow::Borrowed(text);
    }

    // Paragraph direction: the first letter decides, as in UAX #9 P2. Digits do not count.
    let paragraph_rtl = characters
        .iter()
        .filter(|character| !character.is_numeric())
        .find_map(|&character| strong_direction(character))
        .unwrap_or(false);

    // A neutral run takes the direction shared by the strong text on both sides, else the
    // paragraph's direction.
    let mut resolved: Vec<bool> = strong
        .iter()
        .map(|direction| direction.unwrap_or(false))
        .collect();
    let mut previous: Option<bool> = None;
    let mut index = 0;
    while index < strong.len() {
        if let Some(direction) = strong[index] {
            previous = Some(direction);
            index += 1;
            continue;
        }
        let start = index;
        while index < strong.len() && strong[index].is_none() {
            index += 1;
        }
        let next = strong.get(index).copied().flatten();
        let direction = match (previous, next) {
            (Some(before), Some(after)) if before == after => before,
            _ => paragraph_rtl,
        };
        resolved[start..index].fill(direction);
    }

    // Embedding levels: right-to-left text is odd. Left-to-right text in a right-to-left paragraph
    // sits two levels deeper, so it is reversed twice and keeps its order.
    let mut units: Vec<(char, u8)> = characters
        .into_iter()
        .zip(resolved)
        .map(|(character, rtl)| {
            let level = match (rtl, paragraph_rtl) {
                (true, _) => 1,
                (false, false) => 0,
                (false, true) => 2,
            };
            (character, level)
        })
        .collect();

    // Rule L2: from the deepest level down to 1, reverse every run at that level or deeper.
    let deepest = units.iter().map(|unit| unit.1).max().unwrap_or(0);
    for level in (1..=deepest).rev() {
        let mut start = 0;
        while start < units.len() {
            if units[start].1 < level {
                start += 1;
                continue;
            }
            let end = units[start..]
                .iter()
                .position(|unit| unit.1 < level)
                .map_or(units.len(), |offset| start + offset);
            units[start..end].reverse();
            start = end;
        }
    }
    Cow::Owned(units.into_iter().map(|(character, _)| character).collect())
}

#[cfg(test)]
mod tests {
    use super::visual_order;
    use std::borrow::Cow;

    #[test]
    fn left_to_right_text_is_borrowed_unchanged() {
        assert!(matches!(visual_order("plain ASCII"), Cow::Borrowed("plain ASCII")));
        assert!(matches!(visual_order("café 北京"), Cow::Borrowed(_)));
    }

    #[test]
    fn hebrew_run_inside_left_to_right_line_is_reversed() {
        // "אב" is logical א then ב, drawn with א at the right.
        assert_eq!(visual_order("abc אב"), "abc בא");
    }

    #[test]
    fn right_to_left_paragraph_reverses_runs_and_keeps_latin_order() {
        // First letter is Hebrew, so the paragraph is right-to-left: the Latin word stays readable.
        assert_eq!(visual_order("אב abc"), "abc בא");
    }

    #[test]
    fn digits_keep_their_order_in_right_to_left_text() {
        // The number is first in logical order, so it is drawn at the far right of the line.
        assert_eq!(visual_order("1 עברית"), "תירבע 1");
        assert_eq!(visual_order("אב 12"), "12 בא");
    }

    #[test]
    fn neutrals_between_strong_runs_follow_the_shared_direction() {
        // Space between two Hebrew letters joins them; the trailing space takes the paragraph's.
        assert_eq!(visual_order("א ב "), " ב א");
    }
}
