//! Visual order of one line of text: a dependency-free reduction of the Unicode bidirectional
//! algorithm (UAX #9) for the software glyph path.
//!
//! The glyph path draws one code point after another, left to right. [`visual_order`] returns the
//! same characters in the order they must be drawn: each run of right-to-left characters is
//! reversed, and the whole line is reversed when its first letter is right-to-left. Left-to-right
//! runs keep their order inside a right-to-left line. Digits keep their order too, and next to
//! right-to-left letters they count as right-to-left for the neutrals around them (UAX #9 W7, N1).
//! Neutral characters (spaces, punctuation, combining marks) take the direction of the strong text
//! on both sides, or the paragraph direction at the edges (UAX #9 N2).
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

/// Bidi class of one character, reduced to the cases this module resolves.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    /// Right-to-left letter.
    Rtl,
    /// Left-to-right letter, or a number that W7 turned left-to-right.
    Ltr,
    /// Digit that stays a number: it reads left to right, but counts as right-to-left for neutrals.
    Number,
    /// Space, punctuation and marks, resolved from their neighbours.
    Neutral,
}

/// Class of `character` before any resolution. Digits, Arabic-Indic ones included, are numbers;
/// marks and punctuation of right-to-left scripts are neutral.
fn class_of(character: char) -> Class {
    if character.is_numeric() {
        Class::Number
    } else if !character.is_alphabetic() {
        Class::Neutral
    } else if in_rtl_block(u32::from(character)) {
        Class::Rtl
    } else {
        Class::Ltr
    }
}

/// Returns `text` in visual, left-to-right drawing order. Borrows the input when its order does not
/// change, which is every line without right-to-left letters.
#[must_use]
pub(crate) fn visual_order(text: &str) -> Cow<'_, str> {
    if text.is_ascii()
        || !text
            .chars()
            .any(|character| in_rtl_block(u32::from(character)))
    {
        return Cow::Borrowed(text);
    }
    let characters: Vec<char> = text.chars().collect();
    let mut classes: Vec<Class> = characters
        .iter()
        .map(|&character| class_of(character))
        .collect();
    if !classes.contains(&Class::Rtl) {
        return Cow::Borrowed(text);
    }

    // Paragraph direction: the first letter decides, as in UAX #9 P2. Digits do not count.
    let paragraph_rtl = classes
        .iter()
        .find_map(|class| match class {
            Class::Rtl => Some(true),
            Class::Ltr => Some(false),
            Class::Number | Class::Neutral => None,
        })
        .unwrap_or(false);

    // W7: a number after left-to-right text, or at the start of a left-to-right paragraph, reads
    // as left-to-right. Other numbers stay numbers.
    let mut last_letter = paragraph_rtl;
    for class in &mut classes {
        match *class {
            Class::Rtl => last_letter = true,
            Class::Ltr => last_letter = false,
            Class::Number if !last_letter => *class = Class::Ltr,
            Class::Number | Class::Neutral => {}
        }
    }

    // N1 and N2: a run of neutrals takes the direction shared by the strong text on both sides,
    // numbers counting as right-to-left, else the paragraph direction.
    let direction_of = |class: Class| match class {
        Class::Rtl | Class::Number => Some(true),
        Class::Ltr => Some(false),
        Class::Neutral => None,
    };
    let mut index = 0;
    while index < classes.len() {
        if classes[index] != Class::Neutral {
            index += 1;
            continue;
        }
        let start = index;
        while index < classes.len() && classes[index] == Class::Neutral {
            index += 1;
        }
        let left = start
            .checked_sub(1)
            .and_then(|previous| direction_of(classes[previous]));
        let right = classes.get(index).copied().and_then(direction_of);
        let rtl = match (left, right) {
            (Some(before), Some(after)) if before == after => before,
            _ => paragraph_rtl,
        };
        classes[start..index].fill(if rtl { Class::Rtl } else { Class::Ltr });
    }

    // Embedding levels (UAX #9 I1 and I2): right-to-left text is odd. Left-to-right text in a
    // right-to-left paragraph and numbers sit two levels deeper, so they are reversed twice and
    // keep their order.
    let mut units: Vec<(char, u8)> = characters
        .into_iter()
        .zip(classes)
        .map(|(character, class)| {
            let level = match (class, paragraph_rtl) {
                (Class::Rtl, _) => 1,
                (Class::Number, _) | (Class::Ltr, true) => 2,
                (Class::Ltr | Class::Neutral, _) => 0,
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
        assert!(matches!(
            visual_order("plain ASCII"),
            Cow::Borrowed("plain ASCII")
        ));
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
    fn numbers_after_right_to_left_text_are_drawn_before_it_in_left_to_right_text() {
        // The number follows the Hebrew word, so in a left-to-right line it is drawn to its left.
        assert_eq!(visual_order("abc אב 12"), "abc 12 בא");
    }

    #[test]
    fn numbers_after_left_to_right_text_keep_their_place() {
        assert_eq!(visual_order("abc 12 אב"), "abc 12 בא");
    }

    #[test]
    fn neutrals_between_strong_runs_follow_the_shared_direction() {
        // Space between two Hebrew letters joins them; the trailing space takes the paragraph's.
        assert_eq!(visual_order("א ב "), " ב א");
    }
}
