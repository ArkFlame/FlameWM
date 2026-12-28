//! D-Bus notification hint, action and markup parsing.

use std::time::Duration;

use dbus::arg::{ArgType, Iter};

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Hints<'a> {
    pub(super) urgency: NotificationUrgency,
    pub(super) progress: Option<u8>,
    pub(super) transient: bool,
    pub(super) resident: bool,
    pub(super) image: Option<RawImage<&'a [u8]>>,
    pub(super) image_path: Option<&'a str>,
    pub(super) desktop_entry: Option<&'a str>,
}

/// Hint entries inspected per notification. Clients send a handful of hints, so a peer that sends
/// millions cannot hold the reactor in this scan; entries past the window are ignored.
pub(super) const MAX_HINT_ENTRIES: usize = 64;

pub(super) fn parse_hints(mut hints: Iter<'_>) -> Hints<'_> {
    let mut parsed = Hints {
        urgency: NotificationUrgency::Normal,
        progress: None,
        transient: false,
        resident: false,
        image: None,
        image_path: None,
        desktop_entry: None,
    };
    let mut scanned = 0;
    while scanned < MAX_HINT_ENTRIES
        && let Some(mut entry) = hints.recurse(ArgType::DictEntry)
    {
        scanned += 1;
        hints.next();
        let Ok(key) = entry.read::<&str>() else {
            continue;
        };
        let Some(mut value) = entry.recurse(ArgType::Variant) else {
            continue;
        };
        while let Some(inner) = value.recurse(ArgType::Variant) {
            value = inner;
        }
        match key {
            "urgency" => match value.get::<u8>() {
                Some(0) => parsed.urgency = NotificationUrgency::Low,
                Some(1) => parsed.urgency = NotificationUrgency::Normal,
                Some(2) => parsed.urgency = NotificationUrgency::Critical,
                _ => {}
            },
            "value" => {
                if let Some(progress) = value.get::<i32>().filter(|v| (0..=100).contains(v)) {
                    parsed.progress = Some(progress as u8);
                }
            }
            "transient" => parsed.transient = value.get().unwrap_or(parsed.transient),
            "resident" => parsed.resident = value.get().unwrap_or(parsed.resident),
            "image-data" | "image_data" | "icon_data" if value.arg_type() == ArgType::Struct => {
                parsed.image = RawImage::read(&mut value);
            }
            "image-path" | "image_path" => {
                if let Some(path) = value.get::<&str>() {
                    parsed.image_path = Some(path);
                }
            }
            "desktop-entry" => {
                if let Some(name) = value.get::<&str>() {
                    parsed.desktop_entry = Some(name);
                }
            }
            // `x-canonical-private-synchronous`, `sound-*`, and unknown hints are ignored.
            _ => {}
        }
    }
    parsed
}

/// Action pairs inspected per notification. Only 3 are shown and `default` is conventionally first, so
/// a window of 32 pairs never changes a real client's menu.
const MAX_ACTION_SCAN_PAIRS: usize = 32;

/// Parses the flat `(key, label, key, label, ...)` array. Returns at most
/// `MAX_VISIBLE_ACTIONS` visible actions and whether a `default` action was present.
pub(super) fn parse_actions<'a>(
    mut items: impl Iterator<Item = &'a str>,
) -> (Vec<NotificationAction>, bool) {
    let mut actions = Vec::new();
    let mut default_action = false;
    // A client can send millions of pairs (D-Bus array ceiling 64 MiB); only the first few matter,
    // so the scan stops at a fixed window instead of walking the whole array on the shell loop.
    let mut pairs_left = MAX_ACTION_SCAN_PAIRS;
    while pairs_left > 0
        && let Some(key) = items.next()
    {
        pairs_left -= 1;
        let Some(label) = items.next() else {
            break;
        };
        if key == DEFAULT_ACTION_KEY {
            default_action = true;
        } else if actions.len() < MAX_VISIBLE_ACTIONS
            && !key.is_empty()
            && key.len() <= MAX_ACTION_KEY_BYTES
        {
            actions.push(NotificationAction {
                key: key.to_owned(),
                label: cap_text(
                    &sanitize_markup(cap_text(label, MAX_TEXT_BYTES)),
                    MAX_ACTION_LABEL_BYTES,
                )
                .to_owned(),
            });
        }
        if default_action && actions.len() == MAX_VISIBLE_ACTIONS {
            break;
        }
    }
    (actions, default_action)
}

/// Longest action key kept. Keys are echoed back on `ActionInvoked`, so an over-long key is
/// dropped rather than truncated, which would break the match against the advertised key.
pub(super) const MAX_ACTION_KEY_BYTES: usize = 64;
/// Longest action label kept, in bytes, cut on a character boundary.
pub(super) const MAX_ACTION_LABEL_BYTES: usize = 256;

/// Longest prefix of `text` that is at most `max` bytes, cut on a character boundary.
pub(super) fn cap_text(text: &str, max: usize) -> &str {
    if text.len() > max {
        let mut end = max;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        return &text[..end];
    }
    text
}

/// True when a client-advertised action key may be invoked on this notification.
pub(super) fn action_advertised(view: &NotificationView, key: &str) -> bool {
    if key == DEFAULT_ACTION_KEY {
        view.default_action
    } else {
        view.actions.iter().any(|action| action.key == key)
    }
}

/// Maximum bytes scanned from a `<` for a closing `>`. A tag longer than this window is emitted
/// as literal text, the same as an unterminated tag.
const TAG_LOOKAHEAD: usize = 256;
/// Maximum byte offset from `&` at which a closing `;` is still considered. The longest
/// supported reference (`&#x10FFFF;`) is 10 bytes and its `;` sits at offset 9.
const ENTITY_LOOKAHEAD: usize = 10;

/// Plain text for a body or summary: spec markup tags are removed, entities are decoded, and
/// the result is only ever shown as text nodes, so it cannot inject markup or links.
#[must_use]
pub fn sanitize_markup(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('<') {
        push_decoded(&mut out, &rest[..start]);
        let tag = &rest[start..];
        let is_tag = tag[1..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?'));
        let end = tag
            .as_bytes()
            .get(..tag.len().min(TAG_LOOKAHEAD))
            .and_then(|window| window.iter().position(|&b| b == b'>'));
        match end {
            Some(end) if is_tag => {
                if tag[1..end].trim().eq_ignore_ascii_case("br")
                    || tag[1..end].trim().eq_ignore_ascii_case("br/")
                {
                    out.push('\n');
                }
                rest = &tag[end + 1..];
            }
            _ => {
                // A lone `<`, an unterminated tag, or a tag longer than the lookahead is text.
                out.push('<');
                rest = &tag[1..];
            }
        }
    }
    push_decoded(&mut out, rest);
    // Raw control and bidi override characters must not reach a text node: a spoofed file name
    // ("invoice\u{202E}fdp.exe") or a terminal escape would otherwise render as sent.
    out.retain(|c| (!c.is_control() || matches!(c, '\n' | '\t')) && !is_bidi_spoof(c));
    out
}

/// Invisible or reordering format characters. U+200C and U+200D stay: emoji and several scripts
/// need the joiners.
fn is_bidi_spoof(c: char) -> bool {
    matches!(
        c,
        '\u{200B}'
            | '\u{200E}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

pub(super) fn push_decoded(out: &mut String, text: &str) {
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        let semi = after
            .as_bytes()
            .get(1..after.len().min(ENTITY_LOOKAHEAD + 1))
            .and_then(|window| window.iter().position(|&b| b == b';'))
            .map(|offset| offset + 1);
        let Some(semi) = semi else {
            out.push('&');
            rest = &after[1..];
            continue;
        };
        let name = &after[1..semi];
        let decoded = match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => name
                .strip_prefix('#')
                .and_then(|number| {
                    number.strip_prefix(['x', 'X']).map_or_else(
                        || number.parse().ok(),
                        |hex| u32::from_str_radix(hex, 16).ok(),
                    )
                })
                .and_then(char::from_u32)
                .filter(|c| !c.is_control() || *c == '\n' || *c == '\t'),
        };
        if let Some(c) = decoded {
            out.push(c);
            rest = &after[semi + 1..];
        } else {
            out.push('&');
            rest = &after[1..];
        }
    }
    out.push_str(rest);
}

/// Spec `expire_timeout`: 0 never expires, -1 uses the server default, otherwise milliseconds.
/// Critical notifications never auto-expire; low urgency uses a shorter default.
pub(super) fn expiration(timeout_ms: i32, urgency: NotificationUrgency) -> Option<Duration> {
    if timeout_ms == 0 || urgency == NotificationUrgency::Critical {
        return None;
    }
    let duration = if timeout_ms < 0 {
        match urgency {
            NotificationUrgency::Low => LOW_URGENCY_TIMEOUT,
            _ => DEFAULT_TIMEOUT,
        }
    } else {
        Duration::from_millis(u64::from(timeout_ms.unsigned_abs()))
    };
    Some(duration.min(MAX_TIMEOUT))
}

#[cfg(test)]
mod tests {
    use super::sanitize_markup;

    #[test]
    fn long_run_of_open_angles_stays_literal() {
        let input = "<".repeat(8192);
        assert_eq!(sanitize_markup(&input), input);
    }

    #[test]
    fn long_run_of_ampersands_stays_literal() {
        let input = "&".repeat(8192);
        assert_eq!(sanitize_markup(&input), input);
    }

    #[test]
    fn well_formed_tag_and_entity_still_decode() {
        assert_eq!(sanitize_markup("<b>x</b>"), "x");
        assert_eq!(sanitize_markup("&amp;"), "&");
    }
}
