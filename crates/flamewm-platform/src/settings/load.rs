//! Safe startup load for the settings file.
//!
//! File IO only: parsing, validation and key tables stay with `ConfigStore`/`ProductSettings`.
//! Every read failure degrades to defaults. Bad bytes are preserved under a `settings.corrupt-<epoch>`
//! name so a bad file is never silently destroyed. An I/O error (EMFILE, EIO, EACCES) says nothing
//! about the bytes, so that file is left in place and saves are refused while it cannot be read.
//! The caller receives at most one notice string, already emitted once through the existing
//! `flamewm:` error line.

#[cfg(test)]
use std::io;
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;

use super::{ConfigStore, ProductSettings};

// Bounded read, quarantine and failure classification are shared with the explorer, terminal
// and workspace-count loaders; see `flamewm_api::safe_config`.
#[cfg(test)]
pub(crate) use flamewm_api::safe_config::{MAX_CONFIG_BYTES as MAX_SETTINGS_BYTES, corrupt_name};
pub(crate) use flamewm_api::safe_config::{
    ReadFailure, decode_read, failure_reason, quarantine, read_bounded,
};

/// Result of a startup load: usable settings plus at most one user-visible notice.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadOutcome {
    pub settings: ProductSettings,
    pub notice: Option<String>,
    /// The file exists but could not be read (I/O error). `settings` are then defaults, not the
    /// user's file, so the caller must not save until the file reads again.
    pub unreadable: bool,
}

/// Build the one user-visible notification. Pure: no printing, no IO.
pub(crate) fn notice_text(path: &Path, backup: Option<&Path>, reason: &str) -> String {
    match backup {
        Some(backup) => format!(
            "flamewm: settings {} {}; preserved at {}; using defaults",
            path.display(),
            reason,
            backup.display()
        ),
        None => format!(
            "flamewm: settings {} {}; using defaults (preservation failed)",
            path.display(),
            reason
        ),
    }
}

/// Build the notice for a read that failed with an I/O error. The file is not moved, so no backup is
/// named. Pure: no printing, no IO.
pub(crate) fn io_failure_notice_text(path: &Path, reason: &str) -> String {
    format!(
        "flamewm: settings {} {reason}; not quarantined, using defaults; saving is refused while it cannot be read",
        path.display()
    )
}

/// Emit exactly one error-line notice and return it for callers/tests that need the text.
fn report(notice: &str) -> String {
    flamewm_api::diag_eprintln!("{notice}");
    notice.to_owned()
}

/// Load settings from `path`, degrading to defaults on every failure.
///
/// A missing file is a normal fresh install and is silent. An I/O failure is reported once and the
/// file is left in place. An unreadable, oversized, non-UTF-8, blank or unparsable file is
/// quarantined to `settings.corrupt-<epoch>` and reported once; defaults are used instead.
/// Out-of-range scalars are clamped in place, so the rest of the file survives; that emits the
/// same clamped line the settings writer prints and produces no notice.
/// This function never returns an `Err`, so a bad file or a read-only home cannot abort startup.
#[must_use]
pub fn load_settings(path: &Path, epoch_secs: u64) -> LoadOutcome {
    let defaults = ProductSettings::default();
    match decode_read(read_bounded(path)) {
        // A present but blank file is not a fresh install (that is `NotFound`): an editor or an old
        // non-atomic write truncated it. It would parse as defaults and the next save would replace
        // it with no notice, so it takes the same quarantine path as any other unusable file.
        Ok(text) if text.trim().is_empty() => {
            let backup = quarantine(path, epoch_secs).ok();
            let notice = notice_text(path, backup.as_deref(), "empty");
            LoadOutcome {
                settings: defaults,
                notice: Some(report(&notice)),
                unreadable: false,
            }
        }
        // Clamped parse: one out-of-range scalar must not quarantine the user's other keys.
        // Structural damage still fails here and takes the quarantine path below.
        Ok(text) => match ConfigStore::default().parse_snapshot_clamped(&text) {
            Ok((parsed, clamped)) => {
                if clamped {
                    flamewm_api::diag_eprintln!(
                        "flamewm: out-of-range settings values clamped to supported ranges; \
                         unknown keys preserved"
                    );
                }
                let mut settings = parsed;
                if settings.revision <= defaults.revision {
                    settings.revision = defaults.revision.saturating_add(1);
                }
                LoadOutcome {
                    settings,
                    notice: None,
                    unreadable: false,
                }
            }
            Err(error) => {
                let backup = quarantine(path, epoch_secs).ok();
                let notice = notice_text(
                    path,
                    backup.as_deref(),
                    &format!("unparsable ({})", error.message),
                );
                LoadOutcome {
                    settings: defaults,
                    notice: Some(report(&notice)),
                    unreadable: false,
                }
            }
        },
        Err(ReadFailure::NotFound) => LoadOutcome {
            settings: defaults,
            notice: None,
            unreadable: false,
        },
        // Not evidence of bad bytes: no quarantine. The settings service refuses to save over the
        // file until it reads again, so the defaults never replace the user's settings.
        Err(ReadFailure::Io) => {
            let notice = io_failure_notice_text(path, failure_reason(ReadFailure::Io));
            LoadOutcome {
                settings: defaults,
                notice: Some(report(&notice)),
                unreadable: true,
            }
        }
        Err(failure) => {
            let backup = quarantine(path, epoch_secs).ok();
            let notice = notice_text(path, backup.as_deref(), failure_reason(failure));
            LoadOutcome {
                settings: defaults,
                notice: Some(report(&notice)),
                unreadable: false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;

    #[test]
    fn decode_read_accepts_utf8() {
        assert_eq!(
            decode_read(Ok(b"revision=3\n".to_vec())).as_deref(),
            Ok("revision=3\n")
        );
    }

    #[test]
    fn decode_read_rejects_non_utf8() {
        assert_eq!(decode_read(Ok(vec![0xff, 0xfe])), Err(ReadFailure::NotUtf8));
    }

    #[test]
    fn decode_read_rejects_oversized_input() {
        let huge = vec![b'#'; MAX_SETTINGS_BYTES as usize + 1];
        assert_eq!(decode_read(Ok(huge)), Err(ReadFailure::TooLarge));
    }

    #[test]
    fn decode_read_separates_missing_unusable_and_io() {
        let missing = io::Error::new(ErrorKind::NotFound, "gone");
        let not_regular = io::Error::new(ErrorKind::InvalidData, "not a regular file");
        let denied = io::Error::new(ErrorKind::PermissionDenied, "denied");
        let too_many_files = io::Error::from_raw_os_error(24); // EMFILE
        assert_eq!(decode_read(Err(missing)), Err(ReadFailure::NotFound));
        assert_eq!(decode_read(Err(not_regular)), Err(ReadFailure::Unreadable));
        assert_eq!(decode_read(Err(denied)), Err(ReadFailure::Io));
        assert_eq!(decode_read(Err(too_many_files)), Err(ReadFailure::Io));
    }

    #[test]
    fn failure_reason_covers_every_read_failure() {
        assert_eq!(failure_reason(ReadFailure::NotFound), "missing");
        assert_eq!(failure_reason(ReadFailure::Unreadable), "unreadable");
        assert_eq!(failure_reason(ReadFailure::NotUtf8), "not UTF-8");
        assert_eq!(failure_reason(ReadFailure::TooLarge), "too large");
        assert_eq!(
            failure_reason(ReadFailure::Io),
            "could not be read (I/O error)"
        );
    }

    #[test]
    fn io_failure_notice_is_one_line_and_never_claims_a_backup() {
        let notice = io_failure_notice_text(Path::new("settings"), failure_reason(ReadFailure::Io));
        assert!(!notice.contains('\n'));
        assert_eq!(notice.matches("flamewm:").count(), 1);
        assert!(notice.contains("could not be read (I/O error)"));
        assert!(!notice.contains("temporarily"));
        assert!(notice.contains("not quarantined"));
        assert!(notice.contains("using defaults"));
        assert!(notice.contains("saving is refused while it cannot be read"));
        assert!(!notice.contains("preserved"));
    }

    #[test]
    fn corrupt_name_uses_timestamp_and_preserves_extension() {
        let path = Path::new("/home/user/.config/flamewm/settings.toml");
        assert_eq!(
            corrupt_name(path, 1_764_200_000, 0),
            Some(PathBuf::from(
                "/home/user/.config/flamewm/settings.corrupt-1764200000.toml"
            ))
        );
    }

    #[test]
    fn corrupt_name_without_extension_matches_documented_shape() {
        assert_eq!(
            corrupt_name(Path::new("settings"), 42, 0),
            Some(PathBuf::from("settings.corrupt-42"))
        );
    }

    #[test]
    fn corrupt_name_disambiguates_same_second_collisions() {
        let path = Path::new("settings");
        assert_eq!(
            corrupt_name(path, 7, 1),
            Some(PathBuf::from("settings.corrupt-7.1"))
        );
        assert_eq!(
            corrupt_name(path, 7, 2),
            Some(PathBuf::from("settings.corrupt-7.2"))
        );
    }

    #[test]
    fn corrupt_name_stays_in_the_same_directory() {
        let path = Path::new("settings");
        let backup = corrupt_name(path, 9, 0).expect("path names a file");
        assert_eq!(backup.parent(), path.parent());
    }

    #[test]
    fn corrupt_name_rejects_path_without_file_name() {
        assert_eq!(corrupt_name(Path::new(""), 1, 0), None);
        assert_eq!(corrupt_name(Path::new("/"), 1, 0), None);
    }

    #[test]
    fn notice_text_is_one_line_and_names_the_backup() {
        let notice = notice_text(
            Path::new("settings"),
            Some(Path::new("settings.corrupt-1")),
            "not UTF-8",
        );
        assert!(!notice.contains('\n'));
        assert!(notice.starts_with("flamewm: settings "));
        assert!(notice.contains("settings.corrupt-1"));
        assert!(notice.contains("not UTF-8"));
        assert!(notice.contains("using defaults"));
    }

    #[test]
    fn notice_text_reports_failed_preservation_once() {
        let notice = notice_text(Path::new("settings"), None, "unreadable");
        assert!(!notice.contains('\n'));
        assert!(notice.contains("preservation failed"));
        assert_eq!(notice.matches("flamewm:").count(), 1);
    }
}
