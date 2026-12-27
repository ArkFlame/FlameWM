//! Canonical application identity matching shared by the catalog, dock, and window
//! snapshots. A match is either an exact desktop-id form (case and `.desktop` suffix
//! normalized) or a single unambiguous alias: a Snap id's app segment or the last
//! segment of a reverse-DNS id. Two different reverse-DNS ids never match on their
//! shared last segment alone.

use std::borrow::Cow;

/// Lowercased, trimmed desktop id without a trailing `.desktop`, borrowing when the
/// input is already normalized.
#[must_use]
pub fn normalize_token_cow(raw: &str) -> Option<Cow<'_, str>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let stripped = trimmed
        .strip_suffix(".desktop")
        .or_else(|| {
            trimmed
                .len()
                .checked_sub(".desktop".len())
                .filter(|_| {
                    trimmed.as_bytes()[trimmed.len() - ".desktop".len()..]
                        .eq_ignore_ascii_case(b".desktop")
                })
                .map(|len| &trimmed[..len])
        })
        .unwrap_or(trimmed)
        .trim();
    if stripped.is_empty() {
        return None;
    }
    if stripped.bytes().any(|byte| byte.is_ascii_uppercase()) {
        Some(Cow::Owned(stripped.to_ascii_lowercase()))
    } else {
        Some(Cow::Borrowed(stripped))
    }
}

/// Owned form of [`normalize_token_cow`].
#[must_use]
pub fn normalize_token(raw: &str) -> Option<String> {
    normalize_token_cow(raw).map(Cow::into_owned)
}

/// The app segment of a Snap desktop id (`firefox_firefox`, or a reverse-DNS prefix
/// ending in the same app segment), when it differs from the id itself.
fn snap_alias(normalized: &str) -> Option<&str> {
    let (prefix, app) = normalized.split_once('_')?;
    if prefix.is_empty() || app.is_empty() || app.contains('_') {
        return None;
    }
    if prefix == app || prefix.rsplit('.').next() == Some(app) {
        Some(app)
    } else {
        None
    }
}

fn reverse_dns_last(normalized: &str) -> Option<&str> {
    let (prefix, last) = normalized.rsplit_once('.')?;
    (!prefix.is_empty() && !last.is_empty()).then_some(last)
}

/// Unambiguous aliases of a desktop id: its Snap app segment and reverse-DNS last
/// segment, excluding the normalized id itself. Callers must still detect collisions
/// across entries before matching on one of these weak aliases.
#[must_use]
pub fn identity_aliases(raw: &str) -> Vec<String> {
    let Some(normalized) = normalize_token(raw) else {
        return Vec::new();
    };
    let mut aliases = Vec::new();
    if let Some(last) = reverse_dns_last(&normalized) {
        aliases.push(last.to_owned());
    }
    if let Some(snap) = snap_alias(&normalized)
        && !aliases.iter().any(|alias| alias == snap)
    {
        aliases.push(snap.to_owned());
    }
    aliases
}

fn strong_equal(left: &str, right: &str) -> bool {
    left == right || snap_alias(left) == Some(right) || snap_alias(right) == Some(left)
}

/// Whether `other` (which must differ from `bare`) is a reverse-DNS or Snap alias of
/// the bare token.
fn aliases_bare(bare: &str, other: &str) -> bool {
    !bare.contains('.')
        && other != bare
        && (reverse_dns_last(other) == Some(bare) || snap_alias(other) == Some(bare))
}

/// Context-free match: exact normalized ids, Snap aliases, or a bare token against a
/// single reverse-DNS id. Use [`same_identity_among`] when the other known ids are
/// available so an ambiguous last segment is rejected.
#[must_use]
pub fn same_identity(left: &str, right: &str) -> bool {
    let (Some(left), Some(right)) = (normalize_token_cow(left), normalize_token_cow(right)) else {
        return false;
    };
    let (left, right): (&str, &str) = (&left, &right);
    if strong_equal(left, right) {
        return true;
    }
    let one_dotted = left.contains('.') != right.contains('.');
    one_dotted && (aliases_bare(left, right) || aliases_bare(right, left))
}

/// Whether two ids name the same app given every id visible in the current context.
/// A bare token resolves to a reverse-DNS or Snap id only when exactly one other
/// known id carries that alias; two different apps sharing a last segment stay apart.
#[must_use]
pub fn same_identity_among(left: &str, right: &str, known: &[&str]) -> bool {
    let (Some(left), Some(right)) = (normalize_token_cow(left), normalize_token_cow(right)) else {
        return false;
    };
    let (left, right): (&str, &str) = (&left, &right);
    if left == right {
        return true;
    }
    if left.contains('.') && right.contains('.') {
        return snap_alias(left) == Some(right) || snap_alias(right) == Some(left);
    }
    let (bare, other) = if left.contains('.') {
        (right, left)
    } else {
        (left, right)
    };
    if bare.contains('.') || other == bare || !aliases_bare(bare, other) {
        return false;
    }
    // `other` already aliases `bare`, so the match is unambiguous exactly when no other
    // known id aliases `bare` too. Short-circuits on the first conflict, no allocation.
    known
        .iter()
        .filter_map(|candidate| normalize_token_cow(candidate))
        .all(|candidate| {
            let candidate: &str = &candidate;
            candidate == bare
                || candidate == other
                || (reverse_dns_last(candidate) != Some(bare)
                    && snap_alias(candidate) != Some(bare))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_suffix_and_case_are_equivalent() {
        assert!(same_identity("org.kde.Dolphin.desktop", "org.kde.dolphin"));
        assert!(same_identity("Firefox", "firefox.desktop"));
        assert!(!same_identity("", "firefox"));
    }

    #[test]
    fn reverse_dns_last_segment_matches_only_when_unambiguous() {
        assert!(same_identity_among(
            "dolphin",
            "org.kde.dolphin.desktop",
            &["dolphin", "org.kde.dolphin.desktop"]
        ));
        assert!(!same_identity_among(
            "foo",
            "org.a.foo.desktop",
            &["foo", "org.a.foo.desktop", "org.b.foo.desktop"]
        ));
        assert!(!same_identity("org.a.foo.desktop", "org.b.foo.desktop"));
    }

    #[test]
    fn normalization_borrows_canonical_input_and_owns_when_changed() {
        assert!(matches!(
            normalize_token_cow("firefox"),
            Some(Cow::Borrowed("firefox"))
        ));
        assert!(matches!(
            normalize_token_cow("Firefox.desktop"),
            Some(Cow::Owned(ref id)) if id == "firefox"
        ));
        assert!(normalize_token_cow("  .desktop ").is_none());
    }

    #[test]
    fn snap_and_flatpak_ids_use_their_application_token() {
        assert!(same_identity_among(
            "firefox",
            "firefox_firefox.desktop",
            &["firefox", "firefox_firefox.desktop"]
        ));
        assert!(same_identity("firefox", "org.mozilla.firefox.desktop"));
        assert!(!same_identity("foo_bar", "bar"));
    }
}
