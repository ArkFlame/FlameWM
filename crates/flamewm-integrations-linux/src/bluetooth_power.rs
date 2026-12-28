//! Persisted user choice for the Bluetooth adapter power state.
//!
//! Written only when the user toggles power explicitly (quick controls / control protocol), never
//! from observed adapter state. `BlueZ` `AutoEnable` powers the adapter on at every boot, so the
//! session restores an explicit "off" once, when the adapter is first seen. Unset or "on" never
//! forces the radio on: the system default stands.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use flamewm_api::paths::XdgDirs;

const FILE_NAME: &str = "bluetooth-power";
static SAVE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerIntent {
    On,
    Off,
}

impl PowerIntent {
    #[must_use]
    pub fn from_powered(powered: bool) -> Self {
        if powered { Self::On } else { Self::Off }
    }

    #[must_use]
    fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
        }
    }

    /// Unknown or empty content reads as unset (`None`), so a corrupt file never forces a state.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "on" => Some(Self::On),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}

/// `$XDG_CONFIG_HOME/flamewm/bluetooth-power`, next to the other persisted appearance state.
#[must_use]
pub fn state_path() -> Option<PathBuf> {
    XdgDirs::from_env()
        .config_dir()
        .map(|dir| dir.join(FILE_NAME))
}

#[must_use]
pub fn load(path: &Path) -> Option<PowerIntent> {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| PowerIntent::parse(&text))
}

/// Writes through a sibling temp file, syncs it to disk, then renames it into place, so a crash
/// mid-write never leaves a truncated file that `load` would read back as unset. Each save gets its
/// own `<pid>.<n>.tmp` name (the same scheme as `removable_mounts`), so concurrent writers cannot
/// truncate each other's temp file. A failed write or rename removes its temp file.
pub fn save(path: &Path, intent: PowerIntent) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let sequence = SAVE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_extension(format!("{}.{sequence}.tmp", std::process::id()));
    let written = fs::File::create(&temp).and_then(|mut file| {
        file.write_all(format!("{}\n", intent.as_str()).as_bytes())?;
        file.sync_all()
    });
    let result = written.and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Startup decision, settled by the first adapter observation. Returns `true` at most once, and
/// only when the persisted choice is "off", the adapter is powered and the user has not toggled
/// power in this session. The caller issues the power-off request when it gets `true`.
#[derive(Debug, Default)]
pub struct StartupPowerRestore {
    settled: bool,
}

impl StartupPowerRestore {
    pub fn power_off_due(
        &mut self,
        intent: Option<PowerIntent>,
        available: bool,
        powered: bool,
        user_toggled: bool,
    ) -> bool {
        if self.settled || !available {
            return false;
        }
        self.settled = true;
        intent == Some(PowerIntent::Off) && powered && !user_toggled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persisted_off_and_powered_requests_power_off_exactly_once() {
        let mut restore = StartupPowerRestore::default();
        let off = Some(PowerIntent::Off);
        assert!(restore.power_off_due(off, true, true, false));
        assert!(!restore.power_off_due(off, true, true, false));
        assert!(!restore.power_off_due(off, true, true, false));
    }

    #[test]
    fn persisted_on_or_unset_never_requests_power_off() {
        for intent in [None, Some(PowerIntent::On)] {
            let mut restore = StartupPowerRestore::default();
            assert!(!restore.power_off_due(intent, true, true, false));
        }
    }

    #[test]
    fn already_off_adapter_needs_no_request_and_settles() {
        let mut restore = StartupPowerRestore::default();
        let off = Some(PowerIntent::Off);
        assert!(!restore.power_off_due(off, true, false, false));
        assert!(!restore.power_off_due(off, true, true, false));
    }

    #[test]
    fn user_toggle_this_session_suppresses_restore() {
        let mut restore = StartupPowerRestore::default();
        assert!(!restore.power_off_due(Some(PowerIntent::Off), true, true, true));
    }

    #[test]
    fn missing_adapter_waits_without_settling() {
        let mut restore = StartupPowerRestore::default();
        let off = Some(PowerIntent::Off);
        assert!(!restore.power_off_due(off, false, true, false));
        assert!(restore.power_off_due(off, true, true, false));
    }

    #[test]
    fn parse_round_trips_and_rejects_garbage() {
        assert_eq!(PowerIntent::parse("off\n"), Some(PowerIntent::Off));
        assert_eq!(PowerIntent::parse(" on "), Some(PowerIntent::On));
        assert_eq!(PowerIntent::parse(""), None);
        assert_eq!(PowerIntent::parse("1"), None);
        assert_eq!(PowerIntent::from_powered(false), PowerIntent::Off);
        assert_eq!(PowerIntent::Off.as_str(), "off");
    }

    fn fresh_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "flamewm-bt-power-{tag}-{}-{}",
            std::process::id(),
            SAVE_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn entry_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    #[test]
    fn save_round_trips_and_leaves_no_temp_file() {
        let dir = fresh_dir("ok");
        let path = dir.join(FILE_NAME);
        save(&path, PowerIntent::Off).expect("save");
        assert_eq!(load(&path), Some(PowerIntent::Off));
        assert_eq!(entry_names(&dir), vec![FILE_NAME.to_owned()]);
        save(&path, PowerIntent::On).expect("second save");
        assert_eq!(load(&path), Some(PowerIntent::On));
        assert_eq!(entry_names(&dir), vec![FILE_NAME.to_owned()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_rename_removes_its_temp_file() {
        let dir = fresh_dir("rename");
        // A directory at the target name makes the final rename fail after the temp file is written.
        let path = dir.join(FILE_NAME);
        fs::create_dir_all(&path).expect("blocking dir");
        assert!(save(&path, PowerIntent::Off).is_err());
        assert_eq!(entry_names(&dir), vec![FILE_NAME.to_owned()]);
        let _ = fs::remove_dir_all(&dir);
    }
}
