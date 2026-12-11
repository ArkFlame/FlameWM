//! Shared policy for well-known D-Bus names `FlameWM` provides as the session desktop.
//!
//! A desktop-owned server may replace a stale owner of its own name; a desktop that merely happens
//! to see another server must not steal a name. Lingmo's notification server registers with
//! `ReplaceExistingService` (`.vendor/LingmoOS-main/core/notificationd/notificationserver.cpp:32`,
//! read-only reference). `FlameWM` applies the same idea only when the session identifies `FlameWM`.

/// `DBUS_NAME_FLAG_ALLOW_REPLACEMENT`.
pub const NAME_ALLOW_REPLACEMENT: u32 = 0x1;
/// `DBUS_NAME_FLAG_REPLACE_EXISTING`.
pub const NAME_REPLACE_EXISTING: u32 = 0x2;
/// `DBUS_NAME_FLAG_DO_NOT_QUEUE`.
pub const NAME_DO_NOT_QUEUE: u32 = 0x4;

/// How to request a well-known name owned by `FlameWM`'s shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameRequestPolicy {
    /// We are the session desktop: take over a stale owner and let a newer desktop replace us.
    ReplaceExisting,
    /// Another desktop owns the session: never queue behind or displace its server.
    Defer,
}

impl NameRequestPolicy {
    /// `RequestName` flags for this policy.
    #[must_use]
    pub const fn flags(self) -> u32 {
        match self {
            Self::ReplaceExisting => NAME_ALLOW_REPLACEMENT | NAME_REPLACE_EXISTING,
            Self::Defer => NAME_DO_NOT_QUEUE,
        }
    }
}

/// Pure identity check for one `XDG_CURRENT_DESKTOP`/`DESKTOP_SESSION` value.
///
/// Both variables may hold a colon-separated list; any `FlameWM` entry makes us the session desktop.
#[must_use]
pub fn is_flamewm_desktop(value: Option<&str>) -> bool {
    value.is_some_and(|text| {
        text.split(':').any(|part| {
            let part = part.trim();
            part.eq_ignore_ascii_case("flamewm") || part.eq_ignore_ascii_case("flamewm-wayland")
        })
    })
}

/// Pure name-request policy. `XDG_CURRENT_DESKTOP` wins when non-blank; `DESKTOP_SESSION` is the
/// fallback for sessions that do not export it.
#[must_use]
pub fn name_request_policy(
    current_desktop: Option<&str>,
    desktop_session: Option<&str>,
) -> NameRequestPolicy {
    let declared = current_desktop
        .filter(|value| !value.trim().is_empty())
        .or(desktop_session);
    if is_flamewm_desktop(declared) {
        NameRequestPolicy::ReplaceExisting
    } else {
        NameRequestPolicy::Defer
    }
}

/// Policy from this process's environment.
#[must_use]
pub fn session_name_request_policy() -> NameRequestPolicy {
    let current = std::env::var("XDG_CURRENT_DESKTOP").ok();
    let session = std::env::var("DESKTOP_SESSION").ok();
    name_request_policy(current.as_deref(), session.as_deref())
}

/// Whether a `RequestName` reply means we own the name. Replies 1 (primary owner) and 4 (already
/// owner, a repeated start or a retry) are ownership; 2 (queued) and 3 (exists) are not.
#[must_use]
pub const fn request_name_owned(reply: u32) -> bool {
    matches!(reply, 1 | 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flamewm_session_replaces_a_stale_owner() {
        assert_eq!(
            name_request_policy(Some("FlameWM"), None),
            NameRequestPolicy::ReplaceExisting
        );
        assert_eq!(
            name_request_policy(Some("flamewm"), None),
            NameRequestPolicy::ReplaceExisting
        );
        assert_eq!(
            name_request_policy(Some("KDE:FlameWM-Wayland"), None),
            NameRequestPolicy::ReplaceExisting
        );
        assert_eq!(
            name_request_policy(None, Some("flamewm")),
            NameRequestPolicy::ReplaceExisting
        );
        assert_eq!(
            name_request_policy(None, Some("flamewm-wayland")),
            NameRequestPolicy::ReplaceExisting
        );
        assert_eq!(NameRequestPolicy::ReplaceExisting.flags(), 0x3);
    }

    #[test]
    fn other_and_unknown_desktops_defer_without_queueing() {
        assert_eq!(
            name_request_policy(Some("KDE"), None),
            NameRequestPolicy::Defer
        );
        assert_eq!(
            name_request_policy(Some("GNOME"), Some("flamewm")),
            NameRequestPolicy::Defer
        );
        assert_eq!(name_request_policy(None, None), NameRequestPolicy::Defer);
        assert_eq!(
            name_request_policy(Some("  "), Some("plasmawayland")),
            NameRequestPolicy::Defer
        );
        assert_eq!(NameRequestPolicy::Defer.flags(), 0x4);
    }

    #[test]
    fn only_owner_replies_count_as_acquired() {
        assert!(request_name_owned(1));
        assert!(request_name_owned(4));
        assert!(!request_name_owned(2));
        assert!(!request_name_owned(3));
        assert!(!request_name_owned(0));
    }
}
