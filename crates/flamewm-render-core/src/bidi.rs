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
//! Arabic letters are first replaced by their contextual presentation forms (isolated, initial,
//! medial, final), one character for one character, so caret indices keep their meaning.
//!
//! Not handled here: explicit embedding, override and isolate controls, bracket mirroring, and
//! lam-alef ligatures. Those stay open in issue #377.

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

/// Joining type of a character in Arabic-script text (ArabicShaping.txt). Dual-joining (D) and
/// right-joining (R) letters take contextual forms; tatweel (C) and ZWJ join without a form of their
/// own; transparent marks (T) are skipped; any other character breaks the joining context.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Joining {
    Dual,
    Right,
    Causing,
    Transparent,
    Break,
}

/// Joining type and presentation forms `[isolated, final, initial, medial]` of an Arabic letter.
/// A right-joining letter never joins forward, so its initial and medial slots repeat the final
/// form and are never selected.
fn arabic_letter(character: char) -> Option<(Joining, [char; 4])> {
    use Joining::{Dual as D, Right as R};
    Some(match character {
        '\u{0622}' => (R, ['\u{FE81}', '\u{FE82}', '\u{FE82}', '\u{FE82}']),
        '\u{0623}' => (R, ['\u{FE83}', '\u{FE84}', '\u{FE84}', '\u{FE84}']),
        '\u{0624}' => (R, ['\u{FE85}', '\u{FE86}', '\u{FE86}', '\u{FE86}']),
        '\u{0625}' => (R, ['\u{FE87}', '\u{FE88}', '\u{FE88}', '\u{FE88}']),
        '\u{0626}' => (D, ['\u{FE89}', '\u{FE8A}', '\u{FE8B}', '\u{FE8C}']),
        '\u{0627}' => (R, ['\u{FE8D}', '\u{FE8E}', '\u{FE8E}', '\u{FE8E}']),
        '\u{0628}' => (D, ['\u{FE8F}', '\u{FE90}', '\u{FE91}', '\u{FE92}']),
        '\u{0629}' => (R, ['\u{FE93}', '\u{FE94}', '\u{FE94}', '\u{FE94}']),
        '\u{062A}' => (D, ['\u{FE95}', '\u{FE96}', '\u{FE97}', '\u{FE98}']),
        '\u{062B}' => (D, ['\u{FE99}', '\u{FE9A}', '\u{FE9B}', '\u{FE9C}']),
        '\u{062C}' => (D, ['\u{FE9D}', '\u{FE9E}', '\u{FE9F}', '\u{FEA0}']),
        '\u{062D}' => (D, ['\u{FEA1}', '\u{FEA2}', '\u{FEA3}', '\u{FEA4}']),
        '\u{062E}' => (D, ['\u{FEA5}', '\u{FEA6}', '\u{FEA7}', '\u{FEA8}']),
        '\u{062F}' => (R, ['\u{FEA9}', '\u{FEAA}', '\u{FEAA}', '\u{FEAA}']),
        '\u{0630}' => (R, ['\u{FEAB}', '\u{FEAC}', '\u{FEAC}', '\u{FEAC}']),
        '\u{0631}' => (R, ['\u{FEAD}', '\u{FEAE}', '\u{FEAE}', '\u{FEAE}']),
        '\u{0632}' => (R, ['\u{FEAF}', '\u{FEB0}', '\u{FEB0}', '\u{FEB0}']),
        '\u{0633}' => (D, ['\u{FEB1}', '\u{FEB2}', '\u{FEB3}', '\u{FEB4}']),
        '\u{0634}' => (D, ['\u{FEB5}', '\u{FEB6}', '\u{FEB7}', '\u{FEB8}']),
        '\u{0635}' => (D, ['\u{FEB9}', '\u{FEBA}', '\u{FEBB}', '\u{FEBC}']),
        '\u{0636}' => (D, ['\u{FEBD}', '\u{FEBE}', '\u{FEBF}', '\u{FEC0}']),
        '\u{0637}' => (D, ['\u{FEC1}', '\u{FEC2}', '\u{FEC3}', '\u{FEC4}']),
        '\u{0638}' => (D, ['\u{FEC5}', '\u{FEC6}', '\u{FEC7}', '\u{FEC8}']),
        '\u{0639}' => (D, ['\u{FEC9}', '\u{FECA}', '\u{FECB}', '\u{FECC}']),
        '\u{063A}' => (D, ['\u{FECD}', '\u{FECE}', '\u{FECF}', '\u{FED0}']),
        '\u{0641}' => (D, ['\u{FED1}', '\u{FED2}', '\u{FED3}', '\u{FED4}']),
        '\u{0642}' => (D, ['\u{FED5}', '\u{FED6}', '\u{FED7}', '\u{FED8}']),
        '\u{0643}' => (D, ['\u{FED9}', '\u{FEDA}', '\u{FEDB}', '\u{FEDC}']),
        '\u{0644}' => (D, ['\u{FEDD}', '\u{FEDE}', '\u{FEDF}', '\u{FEE0}']),
        '\u{0645}' => (D, ['\u{FEE1}', '\u{FEE2}', '\u{FEE3}', '\u{FEE4}']),
        '\u{0646}' => (D, ['\u{FEE5}', '\u{FEE6}', '\u{FEE7}', '\u{FEE8}']),
        '\u{0647}' => (D, ['\u{FEE9}', '\u{FEEA}', '\u{FEEB}', '\u{FEEC}']),
        '\u{0648}' => (R, ['\u{FEED}', '\u{FEEE}', '\u{FEEE}', '\u{FEEE}']),
        // ArabicShaping marks alef maksura as D, but its presentation set has only isolated and
        // final forms, so it is treated as right-joining.
        '\u{0649}' => (R, ['\u{FEEF}', '\u{FEF0}', '\u{FEF0}', '\u{FEF0}']),
        '\u{064A}' => (D, ['\u{FEF1}', '\u{FEF2}', '\u{FEF3}', '\u{FEF4}']),
        _ => return None,
    })
}

fn joining_of(character: char) -> Joining {
    match character {
        '\u{0640}' | '\u{200D}' => Joining::Causing,
        '\u{0610}'..='\u{061A}' | '\u{064B}'..='\u{065F}' | '\u{0670}' => Joining::Transparent,
        _ => arabic_letter(character).map_or(Joining::Break, |(joining, _)| joining),
    }
}

/// Whether a character joins to the character after it.
fn connects_after(joining: Joining) -> bool {
    matches!(joining, Joining::Dual | Joining::Causing)
}

/// Whether a character joins to the character before it.
fn connects_before(joining: Joining) -> bool {
    matches!(joining, Joining::Dual | Joining::Right | Joining::Causing)
}

/// Replaces each Arabic letter with the contextual form its neighbours call for (Arabic shaping
/// joining rules, transparent marks skipped). Lam-alef ligatures are not formed.
fn join_arabic(characters: &mut [char]) {
    let joins: Vec<Joining> = characters.iter().map(|&c| joining_of(c)).collect();
    // Positions of the characters that take part in joining: transparent marks are skipped.
    let spine: Vec<usize> = (0..characters.len())
        .filter(|&index| joins[index] != Joining::Transparent)
        .collect();
    for (position, &index) in spine.iter().enumerate() {
        let Some((joining, forms)) = arabic_letter(characters[index]) else {
            continue;
        };
        let joins_before = position
            .checked_sub(1)
            .is_some_and(|previous| connects_after(joins[spine[previous]]));
        let joins_after = joining == Joining::Dual
            && spine
                .get(position + 1)
                .is_some_and(|&next| connects_before(joins[next]));
        // Index order matches the form order: isolated, final, initial, medial.
        characters[index] = forms[usize::from(joins_before) + 2 * usize::from(joins_after)];
    }
}

/// Returns `text` with its Arabic letters in their contextual forms. Measuring and drawing both use
/// this string, so advances match the glyphs drawn. Borrows the input when it has no Arabic letters.
#[must_use]
pub(crate) fn joined(text: &str) -> Cow<'_, str> {
    if text.is_ascii()
        || !text
            .chars()
            .any(|character| arabic_letter(character).is_some())
    {
        return Cow::Borrowed(text);
    }
    let mut characters: Vec<char> = text.chars().collect();
    join_arabic(&mut characters);
    Cow::Owned(characters.into_iter().collect())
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
    let joined_text = joined(text);
    let mut characters: Vec<char> = joined_text.chars().collect();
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
    use super::{joined, visual_order};
    use std::borrow::Cow;

    #[test]
    fn arabic_letters_take_isolated_initial_medial_and_final_forms() {
        // A lone letter is isolated; a dual-joining pair is initial then final.
        assert_eq!(joined("ب"), "\u{FE8F}");
        assert_eq!(joined("بب"), "\u{FE91}\u{FE90}");
        // Alef is right-joining: it never joins to the letter after it.
        assert_eq!(joined("اب"), "\u{FE8D}\u{FE8F}");
        assert_eq!(joined("بار"), "\u{FE91}\u{FE8E}\u{FEAD}");
    }

    #[test]
    fn spaces_break_joining_and_transparent_marks_do_not() {
        assert_eq!(joined("ب ب"), "\u{FE8F} \u{FE8F}");
        assert_eq!(joined("ب\u{064E}ب"), "\u{FE91}\u{064E}\u{FE90}");
    }

    #[test]
    fn joined_arabic_is_drawn_in_visual_order() {
        // The joined letters form a right-to-left run, so the whole word is reversed.
        assert_eq!(visual_order("بار"), "\u{FEAD}\u{FE8E}\u{FE91}");
    }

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
