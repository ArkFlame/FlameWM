//! The keyboard layout list the seat cycles through, the Plasma-style `LayoutList`.
//!
//! `keyboardLayouts` holds comma-separated `layout[:variant]` entries. This module reads that text
//! once, keeps only entries the compositor can compile, and turns the list into the xkb `layout`
//! and `variant` strings, the next or previous step, and the setting text. It holds no compositor,
//! seat or X11 state, so both window managers and the settings layer read the list the same way.

use flamewm_api::settings::{DEFAULT_KEYBOARD_LAYOUT, KEYBOARD_LAYOUTS};

/// Most layouts one keymap carries. X11 keymaps hold four xkb groups (`XKB_n_X11` in the vendored
/// libxkbcommon), and the list stays within that limit on both backends.
pub const MAX_KEYBOARD_LAYOUTS: usize = 4;

/// Longest accepted variant name. Real xkb variants are short; the cap bounds the setting text.
const MAX_VARIANT_LEN: usize = 32;

/// One entry of the list: a layout name from [`KEYBOARD_LAYOUTS`] and an optional variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyboardLayout {
    layout: &'static str,
    variant: Option<String>,
}

impl KeyboardLayout {
    /// The xkb layout name, as [`KEYBOARD_LAYOUTS`] spells it.
    #[must_use]
    pub fn layout(&self) -> &'static str {
        self.layout
    }

    /// The xkb variant, when the entry names one.
    #[must_use]
    pub fn variant(&self) -> Option<&str> {
        self.variant.as_deref()
    }

    /// The entry in setting form: `us` or `de:nodeadkeys`.
    #[must_use]
    pub fn to_entry(&self) -> String {
        match &self.variant {
            Some(variant) => format!("{}:{variant}", self.layout),
            None => self.layout.to_owned(),
        }
    }
}

/// The ordered, never-empty list of layouts. Index 0 is the layout a fresh seat starts with.
///
/// The only constructor is [`KeyboardLayouts::parse`], which guarantees at least one entry, so the
/// stepping methods never face an empty list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyboardLayouts {
    entries: Vec<KeyboardLayout>,
}

impl KeyboardLayouts {
    /// Reads a `keyboardLayouts` value, leniently as `keyboardLayout` is read. Entries that name no
    /// known layout, carry a malformed variant or repeat an earlier entry are dropped. The list keeps
    /// at most [`MAX_KEYBOARD_LAYOUTS`] entries, and a value that leaves none gives the default layout.
    ///
    /// A variant is only checked for its characters here. A name xkb does not ship makes the keymap
    /// compile fail, and the seat then falls back to the default layout, as it does for a bad layout.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut entries: Vec<KeyboardLayout> = Vec::new();
        for entry in text.split(',').filter_map(parse_entry) {
            if entries.len() == MAX_KEYBOARD_LAYOUTS {
                break;
            }
            if !entries.contains(&entry) {
                entries.push(entry);
            }
        }
        if entries.is_empty() {
            entries.push(KeyboardLayout {
                layout: DEFAULT_KEYBOARD_LAYOUT,
                variant: None,
            });
        }
        Self { entries }
    }

    /// The entries, in cycle order.
    #[must_use]
    pub fn entries(&self) -> &[KeyboardLayout] {
        &self.entries
    }

    /// The index a step forward from `active` reaches, wrapping after the last entry. An index past
    /// the end is clamped to the last entry before the step.
    #[must_use]
    pub fn next_index(&self, active: usize) -> usize {
        (active.min(self.last_index()) + 1) % self.entries.len()
    }

    /// The index a step backward from `active` reaches, wrapping before the first entry. An index
    /// past the end is clamped to the last entry before the step.
    #[must_use]
    pub fn previous_index(&self, active: usize) -> usize {
        let active = active.min(self.last_index());
        if active == 0 {
            self.last_index()
        } else {
            active - 1
        }
    }

    /// Index of the first entry that names `layout`, whatever its variant.
    #[must_use]
    pub fn index_of_layout(&self, layout: &str) -> Option<usize> {
        self.entries.iter().position(|entry| entry.layout == layout)
    }

    /// The xkb `layout` field: layout names joined with commas in list order, such as `us,de`.
    #[must_use]
    pub fn xkb_layout(&self) -> String {
        comma_join(self.entries.iter().map(|entry| entry.layout))
    }

    /// The xkb `variant` field, one slot per layout, such as `,nodeadkeys` when only the second
    /// layout names a variant. `None` when no entry names one, so xkb keeps its defaults.
    #[must_use]
    pub fn xkb_variant(&self) -> Option<String> {
        self.entries
            .iter()
            .any(|entry| entry.variant.is_some())
            .then(|| {
                comma_join(
                    self.entries
                        .iter()
                        .map(|entry| entry.variant().unwrap_or("")),
                )
            })
    }

    /// The setting text that [`KeyboardLayouts::parse`] reads back as this same list.
    #[must_use]
    pub fn to_setting_text(&self) -> String {
        comma_join(self.entries.iter().map(KeyboardLayout::to_entry))
    }

    fn last_index(&self) -> usize {
        self.entries.len() - 1
    }
}

/// One `layout[:variant]` entry, trimmed. `None` for an unknown layout, a malformed variant or an
/// empty entry. A trailing colon with no variant names the plain layout.
fn parse_entry(raw: &str) -> Option<KeyboardLayout> {
    let entry = raw.trim();
    let (name, variant) = entry
        .split_once(':')
        .map_or((entry, ""), |(name, variant)| (name.trim(), variant.trim()));
    let layout = KEYBOARD_LAYOUTS
        .iter()
        .copied()
        .find(|known| *known == name)?;
    let variant = match variant {
        "" => None,
        variant if is_valid_variant(variant) => Some(variant.to_owned()),
        _ => return None,
    };
    Some(KeyboardLayout { layout, variant })
}

/// Variant names are ASCII lowercase letters, digits, `_` and `-`, at most [`MAX_VARIANT_LEN`] bytes.
/// That keeps the separators of the setting text and of xkb's name lists out of a variant.
fn is_valid_variant(variant: &str) -> bool {
    variant.len() <= MAX_VARIANT_LEN
        && variant.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-'
        })
}

/// Joins `parts` with commas, keeping empty parts so xkb's positional fields stay aligned.
fn comma_join<S: AsRef<str>>(parts: impl Iterator<Item = S>) -> String {
    let mut out = String::new();
    for (index, part) in parts.enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(part.as_ref());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_known_layouts_in_their_listed_order() {
        assert_eq!(KeyboardLayouts::parse("fr,us").to_setting_text(), "fr,us");
    }

    #[test]
    fn drops_unknown_malformed_and_empty_entries() {
        let layouts = KeyboardLayouts::parse("bogus, us ,,de:bad variant,fr:,de:nodeadkeys");
        assert_eq!(layouts.to_setting_text(), "us,fr,de:nodeadkeys");
    }

    #[test]
    fn repeated_entries_are_kept_once_and_a_bare_colon_is_the_plain_layout() {
        assert_eq!(
            KeyboardLayouts::parse("us,us:,de,us").to_setting_text(),
            "us,de"
        );
    }

    #[test]
    fn list_is_capped_at_the_xkb_group_limit() {
        let layouts = KeyboardLayouts::parse("us,gb,de,fr,es,it");
        assert_eq!(layouts.entries().len(), MAX_KEYBOARD_LAYOUTS);
        assert_eq!(layouts.to_setting_text(), "us,gb,de,fr");
    }

    #[test]
    fn a_value_with_no_usable_entry_gives_the_default_layout_alone() {
        for text in ["", "bogus", " , ", ":dvorak"] {
            assert_eq!(
                KeyboardLayouts::parse(text).to_setting_text(),
                DEFAULT_KEYBOARD_LAYOUT
            );
        }
    }

    #[test]
    fn variant_names_are_restricted_to_safe_characters() {
        let kept = KeyboardLayouts::parse("us:dvorak_1-x");
        assert_eq!(kept.entries()[0].variant(), Some("dvorak_1-x"));
        assert_eq!(
            KeyboardLayouts::parse("de:Nodeadkeys,fr").to_setting_text(),
            "fr"
        );
        assert_eq!(KeyboardLayouts::parse("us:a:b,fr").to_setting_text(), "fr");
        let longest = "a".repeat(MAX_VARIANT_LEN);
        assert_eq!(
            KeyboardLayouts::parse(&format!("us:{longest}")).entries()[0].variant(),
            Some(longest.as_str())
        );
        let too_long = "a".repeat(MAX_VARIANT_LEN + 1);
        assert_eq!(
            KeyboardLayouts::parse(&format!("us:{too_long},fr")).to_setting_text(),
            "fr"
        );
    }

    #[test]
    fn next_and_previous_step_and_wrap() {
        let layouts = KeyboardLayouts::parse("us,de,fr");
        assert_eq!(layouts.next_index(0), 1);
        assert_eq!(layouts.next_index(2), 0);
        assert_eq!(layouts.previous_index(0), 2);
        assert_eq!(layouts.previous_index(1), 0);
    }

    #[test]
    fn an_index_past_the_end_is_clamped_before_the_step() {
        let layouts = KeyboardLayouts::parse("us,de,fr");
        assert_eq!(layouts.next_index(99), 0);
        assert_eq!(layouts.previous_index(99), 1);
        let single = KeyboardLayouts::parse("de");
        assert_eq!(single.next_index(0), 0);
        assert_eq!(single.previous_index(0), 0);
        assert_eq!(single.previous_index(7), 0);
    }

    #[test]
    fn xkb_strings_keep_layouts_and_variants_aligned() {
        let plain = KeyboardLayouts::parse("us,de");
        assert_eq!(plain.xkb_layout(), "us,de");
        assert_eq!(plain.xkb_variant(), None);

        let second_varied = KeyboardLayouts::parse("us,de:nodeadkeys");
        assert_eq!(second_varied.xkb_layout(), "us,de");
        assert_eq!(second_varied.xkb_variant().as_deref(), Some(",nodeadkeys"));

        let first_varied = KeyboardLayouts::parse("us:intl,de");
        assert_eq!(first_varied.xkb_variant().as_deref(), Some("intl,"));
    }

    #[test]
    fn index_of_layout_finds_the_first_entry_by_name() {
        let layouts = KeyboardLayouts::parse("us,de:nodeadkeys,fr");
        assert_eq!(layouts.index_of_layout("de"), Some(1));
        assert_eq!(layouts.index_of_layout("jp"), None);
    }

    #[test]
    fn setting_text_reads_back_as_the_same_list() {
        let parsed = KeyboardLayouts::parse("gb,de:nodeadkeys,fr");
        assert_eq!(parsed.to_setting_text(), "gb,de:nodeadkeys,fr");
        assert_eq!(KeyboardLayouts::parse(&parsed.to_setting_text()), parsed);
    }
}
