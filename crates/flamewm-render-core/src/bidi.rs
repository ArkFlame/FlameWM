//! Visual order of one line of text: a dependency-free reduction of the Unicode bidirectional
//! algorithm (UAX #9) for the software glyph path.
//!
//! The glyph path draws one code point after another, left to right. [`visual`] returns the same
//! characters in the order they must be drawn: each run of right-to-left characters is reversed,
//! and the whole line is reversed when its first letter is right-to-left. Left-to-right runs keep
//! their order inside a right-to-left line. Digits keep their order too, and next to right-to-left
//! letters they count as right-to-left for the neutrals around them (UAX #9 W7, N1). Neutral
//! characters (spaces, punctuation, combining marks) take the direction of the strong text on both
//! sides, or the paragraph direction at the edges (UAX #9 N2).
//!
//! Arabic letters are first replaced by their contextual presentation forms (isolated, initial,
//! medial, final), one character for one character. A lam followed by an alef becomes one lam-alef
//! ligature glyph; the alef's slot then holds a zero-width no-break space, so every logical index
//! still names one slot. [`visual`] also gives, for each logical caret boundary, the visual boundary
//! the caret sits at, so carets and hit-testing follow the drawn order.
//!
//! Extended grapheme clusters stay intact during reordering, so combining marks follow their base
//! in the drawn text. This does not perform font-specific mark positioning or Indic shaping.
//! Explicit embedding, override and isolate controls, bracket mirroring, and complex-script
//! shaping remain open in issue #399.

use std::borrow::Cow;
use unicode_segmentation::UnicodeSegmentation;

/// Zero-width placeholder in the slot of the alef that a lam-alef ligature absorbs. Its advance is
/// zero and it draws nothing.
pub(crate) const ZERO_WIDTH_NO_BREAK_SPACE: char = '\u{FEFF}';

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

/// Lam-alef ligature forms `[isolated, final]` for the alef that follows a lam, or `None` when the
/// character is no alef variant with a ligature.
fn lam_alef_ligature(alef: char) -> Option<[char; 2]> {
    Some(match alef {
        '\u{0622}' => ['\u{FEF5}', '\u{FEF6}'],
        '\u{0623}' => ['\u{FEF7}', '\u{FEF8}'],
        '\u{0625}' => ['\u{FEF9}', '\u{FEFA}'],
        '\u{0627}' => ['\u{FEFB}', '\u{FEFC}'],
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
/// joining rules, transparent marks skipped). A lam directly followed by an alef becomes a lam-alef
/// ligature, and the alef's slot takes the zero-width placeholder.
fn join_arabic(characters: &mut [char]) {
    const LAM: char = '\u{0644}';
    let joins: Vec<Joining> = characters.iter().map(|&c| joining_of(c)).collect();
    // Positions of the characters that take part in joining: transparent marks are skipped.
    let spine: Vec<usize> = (0..characters.len())
        .filter(|&index| joins[index] != Joining::Transparent)
        .collect();
    let mut position = 0;
    while position < spine.len() {
        let index = spine[position];
        let joins_before = position
            .checked_sub(1)
            .is_some_and(|previous| connects_after(joins[spine[previous]]));
        if characters[index] == LAM
            && let Some(&next) = spine.get(position + 1)
            && let Some(ligature) = lam_alef_ligature(characters[next])
        {
            // The ligature joins only to the letter before it, like a right-joining letter.
            characters[index] = ligature[usize::from(joins_before)];
            characters[next] = ZERO_WIDTH_NO_BREAK_SPACE;
            position += 2;
            continue;
        }
        if let Some((joining, forms)) = arabic_letter(characters[index]) {
            let joins_after = joining == Joining::Dual
                && spine
                    .get(position + 1)
                    .is_some_and(|&next| connects_before(joins[next]));
            // Index order matches the form order: isolated, final, initial, medial.
            characters[index] = forms[usize::from(joins_before) + 2 * usize::from(joins_after)];
        }
        position += 1;
    }
}

/// One line in drawing order.
pub(crate) struct Visual<'a> {
    /// The text to shape and draw: joined letters in visual order. Borrows the input when nothing
    /// changes, which is every line without right-to-left letters.
    pub(crate) text: Cow<'a, str>,
    /// For each logical caret boundary `0..=chars`, the visual boundary it is drawn at. `None` when
    /// the logical and visual boundaries coincide.
    pub(crate) caret: Option<Vec<usize>>,
}

/// Returns `text` in its drawing order (see the module docs) with the caret boundary map.
#[must_use]
pub(crate) fn visual(text: &str) -> Visual<'_> {
    let unchanged = || Visual {
        text: Cow::Borrowed(text),
        caret: None,
    };
    if text.is_ascii()
        || !text
            .chars()
            .any(|character| in_rtl_block(u32::from(character)))
    {
        return unchanged();
    }
    let mut characters: Vec<char> = text.chars().collect();
    join_arabic(&mut characters);
    let mut classes: Vec<Class> = characters
        .iter()
        .map(|&character| class_of(character))
        .collect();
    if !classes.contains(&Class::Rtl) {
        return unchanged();
    }

    // Preserve the logical grapheme boundaries before Arabic presentation-form substitution.
    // UAX #9 W1 assigns combining marks the preceding character's direction. Applying that
    // direction to the entire cluster also keeps joiners and variation selectors with their base.
    // A cluster whose members are strong letters of another direction (a prepend character such
    // as U+0600 before an Arabic letter) is left character by character.
    let mut clusters = Vec::new();
    let mut start = 0;
    for grapheme in text.graphemes(true) {
        let end = start + grapheme.chars().count();
        if end > start + 1 {
            let class = classes[start];
            if classes[start + 1..end]
                .iter()
                .all(|&member| member == class || matches!(member, Class::Neutral | Class::Number))
            {
                classes[start + 1..end].fill(class);
                clusters.push(start..end);
            }
        }
        start = end;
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
    let levels: Vec<u8> = classes
        .iter()
        .map(|&class| match (class, paragraph_rtl) {
            (Class::Rtl, _) => 1,
            (Class::Number, _) | (Class::Ltr, true) => 2,
            (Class::Ltr | Class::Neutral, _) => 0,
        })
        .collect();

    // Rule L2: from the deepest level down to 1, reverse every run at that level or deeper. `units`
    // holds the logical index of the character in each visual slot.
    let mut units: Vec<usize> = (0..characters.len()).collect();
    let deepest = levels.iter().copied().max().unwrap_or(0);
    for level in (1..=deepest).rev() {
        let mut start = 0;
        while start < units.len() {
            if levels[units[start]] < level {
                start += 1;
                continue;
            }
            let end = units[start..]
                .iter()
                .position(|&unit| levels[unit] < level)
                .map_or(units.len(), |offset| start + offset);
            units[start..end].reverse();
            start = end;
        }
    }

    // UAX #9 L3: keep the base and its combining marks in logical order within a
    // reversed run. Every member has the same level, so the cluster is contiguous.
    let mut visual_at = vec![0usize; units.len()];
    for (slot, &logical) in units.iter().enumerate() {
        visual_at[logical] = slot;
    }
    for cluster in &clusters {
        if levels[cluster.start] % 2 == 1 {
            let left = visual_at[cluster.end - 1];
            units[left..left + cluster.len()].reverse();
        }
    }
    for (slot, &logical) in units.iter().enumerate() {
        visual_at[logical] = slot;
    }
    // Caret boundary `k` lies between logical characters `k - 1` and `k`. Where they are adjacent in
    // one run the caret sits between them. Where the levels differ, it sits on the deeper
    // character's edge that faces the boundary: the start edge of a deeper character after the
    // boundary, the end edge of a deeper character before it.
    let mut start_edges: Vec<_> = (0..units.len())
        .map(|logical| visual_at[logical] + usize::from(levels[logical] % 2 == 1))
        .collect();
    let mut end_edges: Vec<_> = (0..units.len())
        .map(|logical| visual_at[logical] + usize::from(levels[logical] % 2 == 0))
        .collect();
    let mut inside_cluster = vec![false; units.len() + 1];
    for cluster in &clusters {
        let left = visual_at[cluster.start..cluster.end]
            .iter()
            .copied()
            .min()
            .unwrap_or(0);
        let right = left + cluster.len();
        let (start, end) = if levels[cluster.start] % 2 == 1 {
            (right, left)
        } else {
            (left, right)
        };
        start_edges[cluster.clone()].fill(start);
        end_edges[cluster.clone()].fill(end);
        inside_cluster[cluster.start + 1..cluster.end].fill(true);
    }
    let caret: Vec<usize> = (0..=units.len())
        .map(|boundary| {
            if inside_cluster[boundary] {
                return end_edges[boundary - 1];
            }
            match (
                boundary.checked_sub(1),
                (boundary < units.len()).then_some(boundary),
            ) {
                (Some(before), Some(after)) if levels[before] >= levels[after] => end_edges[before],
                (Some(_), Some(after)) => start_edges[after],
                (Some(before), None) => end_edges[before],
                (None, Some(after)) => start_edges[after],
                (None, None) => 0,
            }
        })
        .collect();
    let drawn: String = units.iter().map(|&logical| characters[logical]).collect();
    Visual {
        text: Cow::Owned(drawn),
        caret: Some(caret),
    }
}

/// The string an Xft backend draws and measures: the drawn order of `text` with the zero-width
/// placeholders of lam-alef ligatures removed, since each ligature glyph already covers them.
#[must_use]
pub fn visual_text(text: &str) -> Cow<'_, str> {
    let drawn = visual(text).text;
    if drawn.contains(ZERO_WIDTH_NO_BREAK_SPACE) {
        Cow::Owned(
            drawn
                .chars()
                .filter(|&character| character != ZERO_WIDTH_NO_BREAK_SPACE)
                .collect(),
        )
    } else {
        drawn
    }
}

/// Logical char index of the caret nearest `x` when `text` is drawn in its visual order.
///
/// `width` is the advance of a prefix of [`visual_text`], in the units of `x`. Each boundary sits
/// at the advance of the drawn characters before its visual slot, so right-to-left text maps a
/// click to the boundary its caret is drawn at. Ties keep the lowest index, as
/// `glyphs::char_index_at` does.
#[must_use]
pub fn visual_char_index_at(text: &str, x: f32, mut width: impl FnMut(&str) -> f32) -> usize {
    let shown = visual(text);
    let drawn: String = shown
        .text
        .chars()
        .filter(|&character| character != ZERO_WIDTH_NO_BREAK_SPACE)
        .collect();
    // `ends[p]` is the byte length of the first `p` drawn characters.
    let ends: Vec<usize> = std::iter::once(0)
        .chain(
            drawn
                .char_indices()
                .map(|(index, character)| index + character.len_utf8()),
        )
        .collect();
    let widths: Vec<f32> = ends.iter().map(|&end| width(&drawn[..end])).collect();
    // `drawn_before[s]`: drawn characters in the first `s` slots. A placeholder fills a slot only.
    let mut drawn_before = Vec::with_capacity(shown.text.len() + 1);
    drawn_before.push(0);
    for character in shown.text.chars() {
        let before = drawn_before.last().copied().unwrap_or_default();
        drawn_before.push(before + usize::from(character != ZERO_WIDTH_NO_BREAK_SPACE));
    }
    let slots = shown
        .caret
        .unwrap_or_else(|| (0..drawn_before.len()).collect());
    let mut best = 0;
    let mut best_distance = f32::INFINITY;
    for (index, &slot) in slots.iter().enumerate() {
        let distance = (widths[drawn_before[slot]] - x).abs();
        if distance < best_distance {
            best = index;
            best_distance = distance;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::{
        ZERO_WIDTH_NO_BREAK_SPACE, join_arabic, visual, visual_char_index_at, visual_text,
    };
    use std::borrow::Cow;

    fn joined(text: &str) -> String {
        let mut characters: Vec<char> = text.chars().collect();
        join_arabic(&mut characters);
        characters.into_iter().collect()
    }

    fn visual_order(text: &str) -> Cow<'_, str> {
        visual(text).text
    }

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
    fn lam_alef_pairs_form_one_ligature_and_a_placeholder() {
        // Isolated lam-alef, then a lam-alef after a dual-joining letter takes the final form.
        assert_eq!(joined("لا"), "\u{FEFB}\u{FEFF}");
        assert_eq!(joined("بلا"), "\u{FE91}\u{FEFC}\u{FEFF}");
        // Lam not followed by an alef keeps its joining forms.
        assert_eq!(joined("لب"), "\u{FEDF}\u{FE90}");
    }

    #[test]
    fn lam_alef_is_drawn_without_its_placeholder() {
        assert_eq!(visual_text("بلا"), "\u{FEFC}\u{FE91}");
        assert_eq!(visual_text("لا"), "\u{FEFB}");
    }

    #[test]
    fn caret_boundaries_follow_the_drawn_order() {
        // "1 עברית" is drawn "תירבע 1". Logical boundary 0 is before the number, at its left edge
        // (slot 6); boundary 1 is after the number, at the line end (7); the Hebrew boundaries run
        // from right to left through slots 5 down to 0, the last one at the logical end.
        assert_eq!(visual("1 עברית").caret, Some(vec![6, 7, 5, 4, 3, 2, 1, 0]));
        // "abc אב" is drawn "abc בא": the Hebrew run starts at its right edge (slot 6).
        assert_eq!(visual("abc אב").caret, Some(vec![0, 1, 2, 3, 6, 5, 4]));
        assert!(visual("plain ASCII").caret.is_none());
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
    fn hebrew_points_stay_after_their_base_in_visual_order() {
        assert_eq!(visual_order("שָׁלוֹם"), "םוֹלשָׁ");
        assert_eq!(visual_order("abc שָׁב xyz"), "abc בשָׁ xyz");
        assert_eq!(
            visual("שָׁלוֹם").caret,
            Some(vec![7, 4, 4, 4, 3, 1, 1, 0]),
            "boundaries within a grapheme share its logical end"
        );
    }

    #[test]
    fn arabic_marks_follow_the_joined_base_after_reversal() {
        assert_eq!(visual_order("بَت"), "\u{FE96}\u{FE91}\u{064E}");
        // A Latin combining mark also remains attached in mixed-direction text.
        assert_eq!(visual_order("e\u{0301} אב"), "e\u{0301} בא");
    }

    #[test]
    fn prepend_character_keeps_the_direction_of_the_letter_after_it() {
        // U+0600 is a prepend character, so it shares a grapheme with the letter after it. The
        // letter stays right-to-left and sets the paragraph direction.
        assert_eq!(visual_order("\u{0600}ب"), "\u{FE8F}\u{0600}");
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

    #[test]
    fn hit_test_follows_the_drawn_order() {
        // Each drawn character is one unit wide. Boundaries 0..=3 are drawn at x = 3, 2, 1, 0, so the
        // first letter's boundary is at the right edge and the logical end is at the left.
        let width = |drawn: &str| drawn.chars().count() as f32;
        assert_eq!(visual_char_index_at("אבג", 0.0, width), 3);
        assert_eq!(visual_char_index_at("אבג", 2.1, width), 1);
        assert_eq!(visual_char_index_at("אבג", 3.0, width), 0);
        assert_eq!(visual_char_index_at("אבג", -5.0, width), 3);
    }

    #[test]
    fn left_to_right_hit_test_is_nearest_logical_prefix() {
        let width = |drawn: &str| drawn.chars().count() as f32;
        assert_eq!(visual_char_index_at("abc", 1.4, width), 1);
        assert_eq!(visual_char_index_at("abc", 1.6, width), 2);
        assert_eq!(visual_char_index_at("abc", 9.0, width), 3);
        assert_eq!(visual_char_index_at("", 4.0, width), 0);
    }

    #[test]
    fn ligature_placeholder_adds_no_drawn_width() {
        // "لا" draws one ligature glyph: boundary 0 is at the right edge, boundaries 1 and 2 at the left.
        let width = |drawn: &str| drawn.chars().count() as f32;
        assert_eq!(visual_char_index_at("لا", 1.0, width), 0);
        assert!(matches!(visual_char_index_at("لا", 0.0, width), 1 | 2));
    }

    #[test]
    fn placeholder_is_zero_width_in_the_drawn_text() {
        assert!(visual("لا").text.contains(ZERO_WIDTH_NO_BREAK_SPACE));
    }
}
