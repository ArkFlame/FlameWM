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
/// Reject duplicates and unknown values, including the legacy `kwallet` backend.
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
            "basic" | "gnome-libsecret" => Other,
            _ => Ambiguous,
        };
        if found == Ambiguous {
            return Ambiguous;
        }
    }
    found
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
            (vec!["--password-store=kwallet"], Ambiguous),
            (vec!["--password-store=none"], Ambiguous),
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
        ] {
            assert_eq!(browser_password_store(args), expected);
        }
    }
}
