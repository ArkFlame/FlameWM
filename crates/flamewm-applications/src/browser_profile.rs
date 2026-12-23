//! Resolve Chromium-family data directories and profile backend metadata.
//! Only the recorded Freedesktop backend label is read. A missing, unknown or
//! portal-only record never identifies the provider used for encryption, and
//! no keys, cookie databases or wallet secrets are opened.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::browser_secrets::browser_for_program;

const MAX_LOCAL_STATE_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SavedBackend {
    KWallet5,
    KWallet6,
    Other,
    NewProfile,
    Unknown,
}

/// Find the stable data directory only when the launch can be resolved
/// unambiguously. Wrappers and unknown channels keep their original environment.
fn data_dir(
    program: &Path,
    args: &[&str],
    user_data_dir: Option<&str>,
    config_home: Option<&str>,
    home: Option<&str>,
) -> Option<PathBuf> {
    let spec = browser_for_program(program.to_str()?)?;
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
    Some(base.join(spec.data_dir))
}

fn environment(name: &str) -> Result<Option<String>, std::env::VarError> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(error @ std::env::VarError::NotUnicode(_)) => Err(error),
    }
}

fn profile_dir(command: &Command) -> Option<PathBuf> {
    let program = command.get_program().to_str().map(Path::new)?;
    let args = command
        .get_args()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    if flamewm_session_core::browser_password_store(args.iter().copied())
        != flamewm_session_core::BrowserPasswordStore::Unspecified
    {
        return None;
    }
    let user_data_dir = environment("CHROME_USER_DATA_DIR").ok()?;
    let config_home = environment("XDG_CONFIG_HOME").ok()?;
    let home = environment("HOME").ok()?;
    data_dir(
        program,
        &args,
        user_data_dir.as_deref(),
        config_home.as_deref(),
        home.as_deref(),
    )
}

/// Inspect directory metadata only. Never open Local State or a wallet.
pub(crate) fn is_new_profile(command: &Command) -> bool {
    let Some(dir) = profile_dir(command) else {
        return false;
    };
    matches!(
        std::fs::symlink_metadata(dir),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound
    )
}

fn skip_whitespace(bytes: &[u8], index: &mut usize) {
    while matches!(bytes.get(*index), Some(b' ' | b'\n' | b'\r' | b'\t')) {
        *index += 1;
    }
}

fn skip_string(bytes: &[u8], index: &mut usize) -> Option<()> {
    if bytes.get(*index) != Some(&b'"') {
        return None;
    }
    *index += 1;
    while let Some(&byte) = bytes.get(*index) {
        *index += 1;
        match byte {
            b'"' => return Some(()),
            b'\\' => {
                let escape = *bytes.get(*index)?;
                *index += 1;
                if escape == b'u' {
                    for _ in 0..4 {
                        bytes.get(*index)?.is_ascii_hexdigit().then_some(())?;
                        *index += 1;
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn skip_value(bytes: &[u8], index: &mut usize, depth: u8) -> Option<()> {
    if depth > 64 {
        return None;
    }
    skip_whitespace(bytes, index);
    match bytes.get(*index)? {
        b'"' => skip_string(bytes, index),
        b'{' => {
            *index += 1;
            skip_whitespace(bytes, index);
            if bytes.get(*index) == Some(&b'}') {
                *index += 1;
                return Some(());
            }
            loop {
                skip_whitespace(bytes, index);
                skip_string(bytes, index)?;
                skip_whitespace(bytes, index);
                if bytes.get(*index) != Some(&b':') {
                    return None;
                }
                *index += 1;
                skip_value(bytes, index, depth + 1)?;
                skip_whitespace(bytes, index);
                match bytes.get(*index)? {
                    b',' => *index += 1,
                    b'}' => {
                        *index += 1;
                        return Some(());
                    }
                    _ => return None,
                }
            }
        }
        b'[' => {
            *index += 1;
            skip_whitespace(bytes, index);
            if bytes.get(*index) == Some(&b']') {
                *index += 1;
                return Some(());
            }
            loop {
                skip_value(bytes, index, depth + 1)?;
                skip_whitespace(bytes, index);
                match bytes.get(*index)? {
                    b',' => *index += 1,
                    b']' => {
                        *index += 1;
                        return Some(());
                    }
                    _ => return None,
                }
            }
        }
        b't' if bytes.get(*index..*index + 4) == Some(b"true") => {
            *index += 4;
            Some(())
        }
        b'f' if bytes.get(*index..*index + 5) == Some(b"false") => {
            *index += 5;
            Some(())
        }
        b'n' if bytes.get(*index..*index + 4) == Some(b"null") => {
            *index += 4;
            Some(())
        }
        b'-' | b'0'..=b'9' => {
            while matches!(
                bytes.get(*index),
                Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
            ) {
                *index += 1;
            }
            Some(())
        }
        _ => None,
    }
}

fn trim_whitespace(mut bytes: &[u8]) -> &[u8] {
    while bytes.first().is_some_and(u8::is_ascii_whitespace) {
        bytes = &bytes[1..];
    }
    while bytes.last().is_some_and(u8::is_ascii_whitespace) {
        bytes = &bytes[..bytes.len() - 1];
    }
    bytes
}

fn object_member<'a>(object: &'a [u8], key: &str) -> Option<&'a [u8]> {
    let object = trim_whitespace(object);
    if object.first() != Some(&b'{') {
        return None;
    }
    let mut index = 1;
    skip_whitespace(object, &mut index);
    if object.get(index) == Some(&b'}') {
        return None;
    }
    loop {
        skip_whitespace(object, &mut index);
        let key_start = index;
        skip_string(object, &mut index)?;
        let key_end = index;
        let raw_key = &object[key_start..key_end];
        skip_whitespace(object, &mut index);
        if object.get(index) != Some(&b':') {
            return None;
        }
        index += 1;
        skip_whitespace(object, &mut index);
        let value_start = index;
        skip_value(object, &mut index, 0)?;
        let value_end = index;
        if raw_key.len() == key.len() + 2 && &raw_key[1..raw_key.len() - 1] == key.as_bytes() {
            return Some(&object[value_start..value_end]);
        }
        skip_whitespace(object, &mut index);
        match object.get(index)? {
            b',' => index += 1,
            b'}' => return None,
            _ => return None,
        }
    }
}

fn backend_label(bytes: &[u8]) -> SavedBackend {
    let root = trim_whitespace(bytes);
    let Some(os_crypt) = object_member(root, "os_crypt") else {
        return SavedBackend::Unknown;
    };
    let Some(secret) = object_member(os_crypt, "freedesktop_secret") else {
        return SavedBackend::Unknown;
    };
    let Some(backend) = object_member(secret, "backend") else {
        return SavedBackend::Unknown;
    };
    match trim_whitespace(backend) {
        b"\"kwallet5\"" => SavedBackend::KWallet5,
        b"\"kwallet6\"" => SavedBackend::KWallet6,
        b"\"gnome-libsecret\"" => SavedBackend::Other,
        _ => SavedBackend::Unknown,
    }
}

/// Read only the freedesktop backend label from a regular Local State file.
/// Unknown paths, malformed files and missing labels stay Unknown.
pub(crate) fn saved_backend(command: &Command) -> SavedBackend {
    let Some(dir) = profile_dir(command) else {
        return SavedBackend::Unknown;
    };
    if matches!(
        std::fs::symlink_metadata(&dir),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound
    ) {
        return SavedBackend::NewProfile;
    }
    let state_path = dir.join("Local State");
    if !std::fs::symlink_metadata(&state_path).is_ok_and(|metadata| metadata.file_type().is_file())
    {
        return SavedBackend::Unknown;
    }
    let Ok(file) = flamewm_api::safe_config::open_regular_file(&state_path) else {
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

    #[test]
    fn each_chromium_browser_uses_its_own_default_directory() {
        for (program, relative) in [
            ("google-chrome", "google-chrome"),
            ("google-chrome-stable", "google-chrome"),
            ("chromium", "chromium"),
            ("chromium-browser", "chromium"),
            ("microsoft-edge", "microsoft-edge"),
            ("microsoft-edge-stable", "microsoft-edge"),
            ("vivaldi", "vivaldi"),
            ("vivaldi-stable", "vivaldi"),
            ("opera", "opera"),
            ("brave-browser", "BraveSoftware/Brave-Browser"),
        ] {
            assert_eq!(
                data_dir(
                    Path::new(program),
                    &[],
                    None,
                    Some("/config"),
                    Some("/home/u")
                ),
                Some(PathBuf::from(format!("/config/{relative}"))),
                "{program}"
            );
        }
        assert_eq!(
            data_dir(
                Path::new("google-chrome"),
                &["--user-data-dir=/custom"],
                None,
                Some("/config"),
                Some("/home/u"),
            ),
            Some(PathBuf::from("/custom"))
        );
        assert_eq!(
            data_dir(
                Path::new("vivaldi-stable"),
                &["--user-data-dir", "/custom"],
                None,
                Some("/config"),
                Some("/home/u"),
            ),
            None
        );
    }

    #[test]
    fn backend_labels_are_read_only_from_the_known_field() {
        assert_eq!(
            backend_label(br#"{"os_crypt":{"freedesktop_secret":{"backend":"kwallet5"}}}"#),
            SavedBackend::KWallet5
        );
        assert_eq!(
            backend_label(br#"{"os_crypt":{"freedesktop_secret":{"backend":"kwallet6"}}}"#),
            SavedBackend::KWallet6
        );
        assert_eq!(
            backend_label(
                br#" { "os_crypt" : { "freedesktop_secret" : { "backend" : "gnome-libsecret" } } } "#,
            ),
            SavedBackend::Other
        );
        for bytes in [
            &b"{}"[..],
            br#"{"os_crypt":{}}"#,
            br#"{"os_crypt":{"portal":{"prev_desktop":"KDE","prev_init_success":true}}}"#,
            br#"{"os_crypt":{"freedesktop_secret":{"backend":"kwallet"}}}"#,
            br#"{"os_crypt":{"freedesktop_secret":{"backend":"basic"}}}"#,
            b"invalid",
            b"{\"os_crypt\":",
        ] {
            assert_eq!(backend_label(bytes), SavedBackend::Unknown, "{bytes:?}");
        }
    }

    #[test]
    fn only_a_missing_profile_is_considered_new() {
        let root = std::env::temp_dir().join(format!(
            "flamewm-browser-profile-test-{}-{}",
            std::process::id(),
            flamewm_api::clock::unix_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let profile = root.join("profile");
        let mut command = Command::new("brave-browser");
        command.arg(format!("--user-data-dir={}", profile.display()));
        assert!(is_new_profile(&command));
        std::fs::create_dir(&profile).unwrap();
        assert!(!is_new_profile(&command));
        // A recorded label does not make an existing profile new.
        std::fs::write(
            profile.join("Local State"),
            br#"{"os_crypt":{"freedesktop_secret":{"backend":"kwallet6"}}}"#,
        )
        .unwrap();
        assert!(!is_new_profile(&command));
        std::fs::remove_dir_all(root).unwrap();
    }
}
