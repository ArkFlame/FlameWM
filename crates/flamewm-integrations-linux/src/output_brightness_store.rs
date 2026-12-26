//! Brightness level per output connector, persisted in the XDG state directory.
//!
//! One `CONNECTOR=PERCENT` line per output. A missing or unreadable file means every output is at
//! full brightness. The file is written only when a level changes, never on a timer.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use flamewm_api::output_brightness::clamp_percent;

/// Level of an output that has never been adjusted.
pub const DEFAULT_PERCENT: u8 = 100;

/// File name under `$XDG_STATE_HOME/flamewm/`.
pub const STATE_FILE: &str = "output-brightness";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutputBrightnessStore {
    levels: BTreeMap<String, u8>,
}

impl OutputBrightnessStore {
    /// Every stored level, in connector order.
    pub fn entries(&self) -> impl Iterator<Item = (&str, u8)> + '_ {
        self.levels
            .iter()
            .map(|(connector, level)| (connector.as_str(), *level))
    }

    /// Level of `connector`, or [`DEFAULT_PERCENT`] when it was never set.
    #[must_use]
    pub fn level(&self, connector: &str) -> u8 {
        self.levels
            .get(connector)
            .copied()
            .unwrap_or(DEFAULT_PERCENT)
    }

    /// Stores a clamped level. Returns `true` only when the stored value changed.
    pub fn set(&mut self, connector: &str, percent: u8) -> bool {
        let percent = clamp_percent(percent);
        if self.levels.get(connector) == Some(&percent) {
            return false;
        }
        self.levels.insert(connector.to_owned(), percent);
        true
    }

    /// Parses the file text. Malformed lines are skipped; values are clamped to the adjustable range.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut levels = BTreeMap::new();
        for line in text.lines() {
            let Some((connector, value)) = line.split_once('=') else {
                continue;
            };
            let connector = connector.trim();
            let valid_name = !connector.is_empty()
                && connector
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
            let Ok(percent) = value.trim().parse::<u8>() else {
                continue;
            };
            if valid_name {
                levels.insert(connector.to_owned(), clamp_percent(percent));
            }
        }
        Self { levels }
    }

    #[must_use]
    pub fn serialize(&self) -> String {
        self.levels
            .iter()
            .map(|(connector, percent)| format!("{connector}={percent}\n"))
            .collect()
    }

    /// Loads the store. A missing or unreadable file is the empty store.
    #[must_use]
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    /// Writes the store atomically: a sibling temp file, then a rename over `path`. Not fsynced, so a
    /// power cut may lose the newest level, but the file is never half-written. The caller is the
    /// compositor thread, which must not wait on the disk for a key press.
    ///
    /// # Errors
    /// Returns the first I/O error from creating the directory, writing or renaming.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("tmp");
        std::fs::File::create(&tmp)?.write_all(self.serialize().as_bytes())?;
        std::fs::rename(&tmp, path)
    }
}

/// `$XDG_STATE_HOME/flamewm/output-brightness`, falling back to `~/.local/state`.
#[must_use]
pub fn default_path() -> Option<PathBuf> {
    flamewm_api::paths::xdg_dir("XDG_STATE_HOME", ".local/state")
        .map(|dir| dir.join("flamewm").join(STATE_FILE))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        std::env::temp_dir()
            .join(format!("flamewm-obstore-{}-{nanos}", std::process::id()))
            .join(name)
    }

    #[test]
    fn unset_outputs_are_at_full_brightness() {
        let store = OutputBrightnessStore::default();
        assert_eq!(store.level("HDMI-A-1"), DEFAULT_PERCENT);
    }

    #[test]
    fn set_reports_only_real_changes_and_clamps() {
        let mut store = OutputBrightnessStore::default();
        assert!(store.set("HDMI-A-1", 60));
        assert!(!store.set("HDMI-A-1", 60));
        assert!(store.set("HDMI-A-1", 0));
        assert_eq!(store.level("HDMI-A-1"), clamp_percent(0));
    }

    #[test]
    fn parse_skips_garbage_and_clamps_values() {
        let store = OutputBrightnessStore::parse(
            "HDMI-A-1=40\nDP-2=250\nbad line\n=5\nDP 3=10\nDP-4=abc\neDP-1=0\n",
        );
        assert_eq!(store.level("HDMI-A-1"), 40);
        assert_eq!(store.level("DP-2"), 100);
        assert_eq!(store.level("eDP-1"), clamp_percent(0));
        assert_eq!(store.level("DP 3"), DEFAULT_PERCENT);
        assert_eq!(store.level("DP-4"), DEFAULT_PERCENT);
    }

    #[test]
    fn serialize_round_trips() {
        let mut store = OutputBrightnessStore::default();
        store.set("HDMI-A-1", 45);
        store.set("DP-2", 80);
        assert_eq!(OutputBrightnessStore::parse(&store.serialize()), store);
    }

    #[test]
    fn save_then_load_restores_levels_and_missing_file_is_default() {
        let path = temp_file("output-brightness");
        assert_eq!(
            OutputBrightnessStore::load(&path),
            OutputBrightnessStore::default()
        );
        let mut store = OutputBrightnessStore::default();
        store.set("HDMI-A-1", 35);
        store.save(&path).expect("save");
        assert_eq!(OutputBrightnessStore::load(&path).level("HDMI-A-1"), 35);
        assert!(!path.with_extension("tmp").exists());
        std::fs::remove_dir_all(path.parent().expect("parent")).expect("cleanup");
    }
}
