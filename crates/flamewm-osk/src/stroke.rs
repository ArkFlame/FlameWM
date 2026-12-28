//! Maps the characters on the keyboard's faces to evdev key codes on a US layout.
//!
//! The compositor applies its own keymap, so a character that has no US key (for example `€`) has no
//! stroke here and is not typed.

pub const KEY_BACKSPACE: u32 = 14;
pub const KEY_ENTER: u32 = 28;
pub const KEY_LEFTSHIFT: u32 = 42;

/// One key press that produces a character: the key, and whether Shift is held with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stroke {
    pub key: u32,
    pub shift: bool,
}

/// Letter rows of a US keyboard, with the evdev code of each row's first key.
const LETTER_ROWS: [(&str, u32); 3] = [("qwertyuiop", 16), ("asdfghjkl", 30), ("zxcvbnm", 44)];

fn letter_key(lower: char) -> Option<u32> {
    LETTER_ROWS
        .iter()
        .find_map(|(row, base)| row.find(lower).map(|index| base + index as u32))
}

/// The stroke that types `c`, or `None` when no US key produces it.
#[must_use]
pub fn for_char(c: char) -> Option<Stroke> {
    let (key, shift) = match c {
        'a'..='z' => (letter_key(c)?, false),
        'A'..='Z' => (letter_key(c.to_ascii_lowercase())?, true),
        '1'..='9' => (c as u32 - '1' as u32 + 2, false),
        '0' => (11, false),
        ' ' => (57, false),
        '!' => (2, true),
        '@' => (3, true),
        '#' => (4, true),
        '$' => (5, true),
        '%' => (6, true),
        '^' => (7, true),
        '&' => (8, true),
        '*' => (9, true),
        '(' => (10, true),
        ')' => (11, true),
        '-' => (12, false),
        '_' => (12, true),
        '=' => (13, false),
        '+' => (13, true),
        '[' => (26, false),
        '{' => (26, true),
        ']' => (27, false),
        '}' => (27, true),
        '\\' => (43, false),
        '|' => (43, true),
        ';' => (39, false),
        ':' => (39, true),
        '\'' => (40, false),
        '"' => (40, true),
        '`' => (41, false),
        '~' => (41, true),
        ',' => (51, false),
        '<' => (51, true),
        '.' => (52, false),
        '>' => (52, true),
        '/' => (53, false),
        '?' => (53, true),
        _ => return None,
    };
    Some(Stroke { key, shift })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_and_shifted_letters() {
        assert_eq!(
            for_char('a'),
            Some(Stroke {
                key: 30,
                shift: false
            })
        );
        assert_eq!(
            for_char('q'),
            Some(Stroke {
                key: 16,
                shift: false
            })
        );
        assert_eq!(
            for_char('m'),
            Some(Stroke {
                key: 50,
                shift: false
            })
        );
        assert_eq!(
            for_char('A'),
            Some(Stroke {
                key: 30,
                shift: true
            })
        );
    }

    #[test]
    fn digits_and_symbols() {
        assert_eq!(
            for_char('1'),
            Some(Stroke {
                key: 2,
                shift: false
            })
        );
        assert_eq!(
            for_char('0'),
            Some(Stroke {
                key: 11,
                shift: false
            })
        );
        assert_eq!(
            for_char('@'),
            Some(Stroke {
                key: 3,
                shift: true
            })
        );
        assert_eq!(
            for_char(' '),
            Some(Stroke {
                key: 57,
                shift: false
            })
        );
    }

    #[test]
    fn characters_without_a_us_key_have_no_stroke() {
        assert_eq!(for_char('€'), None);
        assert_eq!(for_char('é'), None);
    }

    #[test]
    fn every_character_key_on_every_page_has_a_stroke() {
        use flamewm_lock::osk::{Action, Osk, Page, Rect};

        let panel = Rect {
            x: 0.0,
            y: 0.0,
            w: 960.0,
            h: 248.0,
        };
        for page in [Page::Letters, Page::Symbols, Page::MoreSymbols] {
            for shift in [false, true] {
                let mut osk = Osk::new();
                osk.toggle();
                let _ = osk.press(Action::Page(page));
                if shift {
                    let _ = osk.press(Action::Shift);
                }
                for key in osk.keys(panel) {
                    if let Action::Char(c) = key.action {
                        assert!(
                            for_char(c).is_some(),
                            "{c:?} on {page:?} (shift {shift}) has no US key"
                        );
                    }
                }
            }
        }
    }
}
