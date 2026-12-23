//! Determine whether the launch targets a new Brave data directory.
//! Existing profiles require explicit backend selection. Chromium 157 does
//! not record its selected Freedesktop backend, and portal initialization
//! metadata does not identify the provider used for encryption.

use std::path::{Path, PathBuf};
use std::process::Command;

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

fn environment(name: &str) -> Result<Option<String>, std::env::VarError> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(error @ std::env::VarError::NotUnicode(_)) => Err(error),
    }
}

/// Inspect directory metadata only. Never open Local State or a wallet.
pub(crate) fn is_new_profile(command: &Command) -> bool {
    let Some(program) = command.get_program().to_str().map(Path::new) else {
        return false;
    };
    let Some(args) = command
        .get_args()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    if flamewm_session_core::browser_password_store(args.iter().copied())
        != flamewm_session_core::BrowserPasswordStore::Unspecified
    {
        return false;
    }
    let Ok(user_data_dir) = environment("CHROME_USER_DATA_DIR") else {
        return false;
    };
    let Ok(config_home) = environment("XDG_CONFIG_HOME") else {
        return false;
    };
    let Ok(home) = environment("HOME") else {
        return false;
    };
    let Some(dir) = data_dir(
        program,
        &args,
        user_data_dir.as_deref(),
        config_home.as_deref(),
        home.as_deref(),
    ) else {
        return false;
    };
    matches!(
        std::fs::symlink_metadata(dir),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound
    )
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
        // Even a plausible backend label cannot establish the original key.
        std::fs::write(
            profile.join("Local State"),
            br#"{"os_crypt":{"freedesktop_secret":{"backend":"kwallet6"}}}"#,
        )
        .unwrap();
        assert!(!is_new_profile(&command));
        std::fs::remove_dir_all(root).unwrap();
    }
}
