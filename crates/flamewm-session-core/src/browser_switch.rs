//! Chromium's Linux password-store switch, shared by launchers and session overlays.

/// A switch can select a known backend, or be unsafe to infer from its spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserPasswordStore {
    Unspecified,
    KWallet5,
    KWallet6,
    Other,
    Ambiguous,
}

/// Classify arguments after argv[0] without changing the caller's arguments.
/// Chromium accepts `-` and `--` prefixes and requires `=value` for a switch value.
/// Reject duplicates and unknown values, including the legacy `kwallet` backend, and a
/// shell command word that may hide a switch inside one argument.
#[must_use]
pub fn browser_password_store<'a>(args: impl IntoIterator<Item = &'a str>) -> BrowserPasswordStore {
    use BrowserPasswordStore::{Ambiguous, KWallet5, KWallet6, Other, Unspecified};
    let mut found = Unspecified;
    let mut terminated = false;
    for arg in args {
        if arg == "--" {
            terminated = true;
            continue;
        }
        let Some(switch) = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-')) else {
            if arg.contains("password-store") && arg.contains(char::is_whitespace) {
                return Ambiguous;
            }
            continue;
        };
        let (name, value) = switch.split_once('=').unwrap_or((switch, ""));
        if name != "password-store" {
            continue;
        }
        // A wrapper such as `env` may consume `--` before invoking Chromium.
        if terminated || found != Unspecified {
            return Ambiguous;
        }
        found = match value {
            "kwallet5" => KWallet5,
            "kwallet6" => KWallet6,
            // Explicit non-KWallet choices keep the direct launch they had before the guard.
            "basic" | "gnome" | "gnome-libsecret" | "none" => Other,
            _ => Ambiguous,
        };
    }
    found
}

/// Whether environment words before the program select a KDE identity. Only leading `env`
/// (bare or by path) and `NAME=value` words are environment; later words are program arguments
/// or URIs.
#[must_use]
pub fn explicit_desktop_identity<'a>(args: impl IntoIterator<Item = &'a str>) -> bool {
    args.into_iter()
        .take_while(|arg| is_env_program(arg) || is_environment_assignment(arg))
        .any(|arg| {
            arg.starts_with("XDG_CURRENT_DESKTOP=")
                || arg.starts_with("XDG_SESSION_DESKTOP=")
                || arg.starts_with("KDE_SESSION_VERSION=")
        })
}

/// `env` as a bare word or the last component of a path such as `/usr/bin/env`.
fn is_env_program(arg: &str) -> bool {
    arg.rsplit('/').next() == Some("env")
}

fn is_environment_assignment(arg: &str) -> bool {
    arg.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_only_unambiguous_chromium_switches() {
        use BrowserPasswordStore::*;
        for (args, expected) in [
            (vec![], Unspecified),
            (vec!["--password-store=kwallet5"], KWallet5),
            (vec!["-password-store=kwallet6"], KWallet6),
            (vec!["--password-store=basic"], Other),
            (vec!["--password-store=gnome-libsecret"], Other),
            (vec!["--password-store=gnome"], Other),
            (vec!["--password-store=none"], Other),
            (vec!["--password-store=kwallet"], Ambiguous),
            (vec!["--password-store", "kwallet6"], Ambiguous),
            (vec!["--password-store="], Ambiguous),
            (
                vec!["--password-store=kwallet5", "--password-store=kwallet6"],
                Ambiguous,
            ),
            (
                vec!["--password-store=basic", "--password-store=basic"],
                Ambiguous,
            ),
            (vec!["--", "--password-store=kwallet6"], Ambiguous),
            (vec!["--other=--password-store=kwallet6"], Unspecified),
            (vec!["-c", "brave --password-store=kwallet5"], Ambiguous),
        ] {
            assert_eq!(browser_password_store(args), expected);
        }
    }

    #[test]
    fn desktop_identity_comes_only_from_leading_environment() {
        assert!(explicit_desktop_identity([
            "env",
            "XDG_CURRENT_DESKTOP=KDE",
            "brave"
        ]));
        assert!(explicit_desktop_identity([
            "/usr/bin/env",
            "XDG_CURRENT_DESKTOP=KDE",
            "brave"
        ]));
        assert!(explicit_desktop_identity([
            "KDE_SESSION_VERSION=6",
            "brave"
        ]));
        assert!(!explicit_desktop_identity([
            "brave",
            "XDG_CURRENT_DESKTOP=KDE"
        ]));
        assert!(!explicit_desktop_identity([
            "brave",
            "--x=XDG_SESSION_DESKTOP=KDE"
        ]));
        assert!(!explicit_desktop_identity([
            "brave",
            "https://example.test/?KDE_SESSION_VERSION=6"
        ]));
    }
}
