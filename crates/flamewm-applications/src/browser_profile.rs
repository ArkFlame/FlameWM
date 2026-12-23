//! Read only the backend label from Chromium's Local State. The absence of a
//! label is common in older profiles and cannot identify their encryption key.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;

const MAX_LOCAL_STATE_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SavedBackend {
    KWallet5,
    KWallet6,
    Other,
    Unknown,
}

/// Find the stable Brave data directory only when the launch can be resolved
/// unambiguously. Wrappers and unknown channels keep their original environment.
fn data_dir(
    program: &Path,
    args: &[&str],
    user_data_dir: Option<&str>,
    config_home: Option<&str>,
    home: Option<&str>,
) -> Option<PathBuf> {
    if !matches!(
        program.file_name()?.to_str()?,
        "brave-browser" | "brave-browser-stable" | "brave" | "brave-bin"
    ) {
        return None;
    }
    let mut explicit = None;
    for (index, arg) in args.iter().enumerate() {
        if *arg == "--" {
            break;
        }
        if *arg == "--user-data-dir" || *arg == "-user-data-dir" {
            // A separated value is not reliably parsed as a Chromium switch.
            return None;
        }
        if let Some(value) = arg
            .strip_prefix("--user-data-dir=")
            .or_else(|| arg.strip_prefix("-user-data-dir="))
        {
            if value.is_empty() || explicit.is_some() || index > 4096 {
                return None;
            }
            explicit = Some(value);
        }
    }
    if let Some(path) = explicit.or(user_data_dir.filter(|path| !path.is_empty())) {
        return Some(PathBuf::from(path));
    }
    let base = match config_home.filter(|path| Path::new(path).is_absolute()) {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(home?).join(".config"),
    };
    Some(base.join("BraveSoftware/Brave-Browser"))
}

fn backend_label(bytes: &[u8]) -> SavedBackend {
    let Ok(state) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return SavedBackend::Unknown;
    };
    match state
        .pointer("/os_crypt/freedesktop_secret/backend")
        .and_then(serde_json::Value::as_str)
    {
        Some("kwallet5") => SavedBackend::KWallet5,
        Some("kwallet6") => SavedBackend::KWallet6,
        Some("gnome-libsecret" | "kwallet") => SavedBackend::Other,
        _ => SavedBackend::Unknown,
    }
}

/// Unknown paths, oversized or malformed files, and missing labels leave
/// Chromium's desktop identity untouched. No keys or cookie databases are read.
pub(crate) fn saved_backend(command: &Command) -> SavedBackend {
    let Some(program) = command.get_program().to_str().map(Path::new) else {
        return SavedBackend::Unknown;
    };
    let Some(args) = command
        .get_args()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()
    else {
        return SavedBackend::Unknown;
    };
    if flamewm_session_core::browser_password_store(args.iter().copied())
        != flamewm_session_core::BrowserPasswordStore::Unspecified
    {
        return SavedBackend::Unknown;
    }
    let user_data_dir = std::env::var("CHROME_USER_DATA_DIR").ok();
    let config_home = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var("HOME").ok();
    let Some(dir) = data_dir(
        program,
        &args,
        user_data_dir.as_deref(),
        config_home.as_deref(),
        home.as_deref(),
    ) else {
        return SavedBackend::Unknown;
    };
    let Ok(file) = flamewm_api::safe_config::open_regular_file(&dir.join("Local State")) else {
        return SavedBackend::Unknown;
    };
    let mut bytes = Vec::new();
    if file
        .take(MAX_LOCAL_STATE_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() as u64 > MAX_LOCAL_STATE_BYTES
    {
        return SavedBackend::Unknown;
    }
    backend_label(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_backend_labels_select_kwallet() {
        assert_eq!(
            backend_label(br#"{"os_crypt":{"freedesktop_secret":{"backend":"kwallet5"}}}"#),
            SavedBackend::KWallet5
        );
        assert_eq!(
            backend_label(br#"{"os_crypt":{"freedesktop_secret":{"backend":"kwallet6"}}}"#),
            SavedBackend::KWallet6
        );
        assert_eq!(
            backend_label(br#"{"os_crypt":{"freedesktop_secret":{"backend":"gnome-libsecret"}}}"#),
            SavedBackend::Other
        );
        assert_eq!(backend_label(br#"{"os_crypt":{}}"#), SavedBackend::Unknown);
        assert_eq!(backend_label(b"invalid"), SavedBackend::Unknown);
    }

    #[test]
    fn profile_path_respects_overrides_and_rejects_ambiguous_commands() {
        let brave = Path::new("/usr/bin/brave-browser");
        assert_eq!(
            data_dir(brave, &[], None, Some("/config"), Some("/home/u")),
            Some(PathBuf::from("/config/BraveSoftware/Brave-Browser"))
        );
        assert_eq!(
            data_dir(
                brave,
                &["--user-data-dir=/custom"],
                Some("/env"),
                None,
                Some("/home/u")
            ),
            Some(PathBuf::from("/custom"))
        );
        assert_eq!(
            data_dir(brave, &[], Some("/env"), None, Some("/home/u")),
            Some(PathBuf::from("/env"))
        );
        assert_eq!(
            data_dir(
                brave,
                &["--user-data-dir", "/custom"],
                None,
                None,
                Some("/home/u")
            ),
            None
        );
        assert_eq!(
            data_dir(Path::new("env"), &[], None, None, Some("/home/u")),
            None
        );
    }
}
