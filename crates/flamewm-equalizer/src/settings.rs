//! The equalizer's state and its file format.
//!
//! Editing rules (the UI maps directly onto these):
//! - Selecting a preset copies its values into the sliders.
//! - Moving a slider while a *custom* preset is selected saves into that preset at once.
//! - Moving a slider while a *built-in* preset is selected leaves that preset untouched and clears
//!   the selection (`selected == None`), which means "unsaved": the UI shows a Save button.
//! - Delete is only meaningful for a selected custom preset. Built-in presets cannot be deleted.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::dsp::{BAND_COUNT, GAIN_LIMIT_DB};
use crate::presets::{self, DEFAULT_PRESET};

/// Longest custom preset name, in characters (the file bounds the bytes at four per character).
pub const MAX_NAME_LEN: usize = 32;
/// Most custom presets kept. Bounds the file size and the menu length.
pub const MAX_CUSTOM_PRESETS: usize = 64;

/// A user-created preset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomPreset {
    pub name: String,
    pub preamp: i8,
    pub bands: [i8; BAND_COUNT],
}

/// Why a preset operation was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresetError {
    /// Empty, too long, or contains control characters.
    InvalidName,
    /// The name is a built-in preset or another custom preset.
    NameTaken,
    /// The custom list is full.
    TooMany,
    /// The operation needs a custom preset to be selected.
    NotCustom,
}

impl std::fmt::Display for PresetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidName => "preset name must be 1 to 32 printable characters",
            Self::NameTaken => "a preset with this name already exists",
            Self::TooMany => "too many custom presets",
            Self::NotCustom => "only a custom preset can be changed this way",
        })
    }
}

impl std::error::Error for PresetError {}

/// The equalizer state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub enabled: bool,
    pub preamp: i8,
    pub bands: [i8; BAND_COUNT],
    /// Name of the preset the sliders belong to. `None` while the sliders differ from it.
    pub selected: Option<String>,
    pub custom: Vec<CustomPreset>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            preamp: 0,
            bands: [0; BAND_COUNT],
            selected: Some(DEFAULT_PRESET.to_owned()),
            custom: Vec::new(),
        }
    }
}

impl Settings {
    /// Makes `name` the selected preset and copies its values into the sliders.
    /// Returns `false` if no built-in or custom preset has that name.
    pub fn select(&mut self, name: &str) -> bool {
        if let Some(preset) = presets::builtin(name) {
            self.preamp = preset.preamp;
            self.bands = preset.bands;
            self.selected = Some(preset.name.to_owned());
            return true;
        }
        if let Some(custom) = self.custom.iter().find(|c| c.name == name) {
            self.preamp = custom.preamp;
            self.bands = custom.bands;
            self.selected = Some(custom.name.clone());
            return true;
        }
        false
    }

    /// Whether the selected preset is a custom one (the Delete button applies).
    #[must_use]
    pub fn selected_is_custom(&self) -> bool {
        self.selected_custom().is_some()
    }

    /// Whether the sliders differ from the selected preset (the Save button applies).
    #[must_use]
    pub fn has_unsaved_changes(&self) -> bool {
        self.selected.is_none()
    }

    fn selected_custom(&self) -> Option<&CustomPreset> {
        let name = self.selected.as_deref()?;
        self.custom.iter().find(|c| c.name == name)
    }

    /// Sets one band. `db` is clamped to the slider range. Returns `true` if a value changed.
    pub fn set_band(&mut self, index: usize, db: i8) -> bool {
        let Some(slot) = self.bands.get_mut(index) else {
            return false;
        };
        let db = db.clamp(-GAIN_LIMIT_DB, GAIN_LIMIT_DB);
        if *slot == db {
            return false;
        }
        *slot = db;
        self.after_slider_edit();
        true
    }

    /// Sets the preamp. `db` is clamped to the slider range. Returns `true` if a value changed.
    pub fn set_preamp(&mut self, db: i8) -> bool {
        let db = db.clamp(-GAIN_LIMIT_DB, GAIN_LIMIT_DB);
        if self.preamp == db {
            return false;
        }
        self.preamp = db;
        self.after_slider_edit();
        true
    }

    /// Autosaves into a selected custom preset, or marks a built-in/unsaved state as changed.
    fn after_slider_edit(&mut self) {
        if let Some(custom) = self
            .selected
            .as_deref()
            .and_then(|name| self.custom.iter_mut().find(|c| c.name == name))
        {
            custom.bands = self.bands;
            custom.preamp = self.preamp;
            return;
        }
        // Matching a built-in again selects it; anything else is unsaved.
        self.selected = presets::BUILTIN
            .iter()
            .find(|p| p.bands == self.bands && p.preamp == self.preamp)
            .map(|p| p.name.to_owned());
    }

    /// Creates a custom preset from the current sliders and selects it.
    pub fn save_as(&mut self, name: &str) -> Result<(), PresetError> {
        let name = normalise_name(name)?;
        if presets::is_builtin_name(&name) {
            return Err(PresetError::NameTaken);
        }
        if let Some(existing) = self
            .custom
            .iter_mut()
            .find(|c| c.name.eq_ignore_ascii_case(&name))
        {
            // Saving under an existing custom name overwrites it, as a save dialog would.
            existing.bands = self.bands;
            existing.preamp = self.preamp;
            existing.name.clone_from(&name);
        } else {
            if self.custom.len() >= MAX_CUSTOM_PRESETS {
                return Err(PresetError::TooMany);
            }
            self.custom.push(CustomPreset {
                name: name.clone(),
                preamp: self.preamp,
                bands: self.bands,
            });
        }
        self.selected = Some(name);
        Ok(())
    }

    /// Deletes the selected custom preset. Afterwards the flat `Default` preset is selected.
    pub fn delete_selected(&mut self) -> Result<(), PresetError> {
        let name = self.selected.clone().ok_or(PresetError::NotCustom)?;
        let index = self
            .custom
            .iter()
            .position(|c| c.name == name)
            .ok_or(PresetError::NotCustom)?;
        self.custom.remove(index);
        self.select(DEFAULT_PRESET);
        Ok(())
    }
}

/// Trims and validates a custom preset name.
pub fn normalise_name(name: &str) -> Result<String, PresetError> {
    let trimmed = name.trim();
    let printable = trimmed.chars().all(|c| !c.is_control());
    // Counted in characters, as the error message says; a name of 32 characters is 32 characters
    // whatever its UTF-8 length.
    if trimmed.is_empty() || trimmed.chars().count() > MAX_NAME_LEN || !printable {
        return Err(PresetError::InvalidName);
    }
    Ok(trimmed.to_owned())
}

/// Where the settings are stored: `$XDG_CONFIG_HOME/flamewm/equalizer.conf`, else `~/.config`.
#[must_use]
pub fn default_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(base.join("flamewm").join("equalizer.conf"))
}

const FORMAT_HEADER: &str = "flamewm-equalizer 1";

impl Settings {
    /// Reads settings from `path`. A missing or unreadable file gives the defaults. Malformed
    /// lines are skipped, so a damaged file cannot stop the desktop from starting.
    #[must_use]
    pub fn load(path: &Path) -> Self {
        let mut settings = Self::default();
        let Ok(text) = fs::read_to_string(path) else {
            return settings;
        };
        let mut lines = text.lines();
        if lines.next() != Some(FORMAT_HEADER) {
            return settings;
        }
        // `None` marks a stored unsaved state; the stored selection is resolved after the presets.
        let mut stored_selection: Option<Option<String>> = None;
        for line in lines {
            if let Some(value) = line.strip_prefix("enabled ") {
                settings.enabled = value.trim() == "1";
            } else if let Some(value) = line.strip_prefix("preamp ") {
                settings.preamp = parse_db(value).unwrap_or(0);
            } else if let Some(value) = line.strip_prefix("bands ") {
                settings.bands = parse_bands(value).unwrap_or(settings.bands);
            } else if line == "selected" {
                stored_selection = Some(None);
            } else if let Some(name) = line.strip_prefix("selected ") {
                stored_selection = Some(Some(name.to_owned()));
            } else if let Some(value) = line.strip_prefix("preset ")
                && let Some(custom) = parse_custom(value)
                && settings.custom.len() < MAX_CUSTOM_PRESETS
                && !presets::is_builtin_name(&custom.name)
                && !settings
                    .custom
                    .iter()
                    .any(|c| c.name.eq_ignore_ascii_case(&custom.name))
            {
                settings.custom.push(custom);
            }
        }
        settings.selected = match stored_selection {
            // Written by an older or edited file: keep the sliders and mark them unsaved.
            None => Some(DEFAULT_PRESET.to_owned()),
            Some(None) => None,
            Some(Some(name)) => {
                let known = presets::builtin(&name).is_some()
                    || settings.custom.iter().any(|c| c.name == name);
                known.then_some(name)
            }
        };
        settings
    }

    /// Writes the settings to `path` atomically (temporary file, then rename), durable on return.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        self.write(path, true)
    }

    /// Like [`Settings::save`] but skips the fsync. Still atomic: a reader sees the old or the new
    /// file. Use it for intermediate drag writes; the final value must go through `save`.
    pub fn save_unsynced(&self, path: &Path) -> io::Result<()> {
        self.write(path, false)
    }

    fn write(&self, path: &Path, sync: bool) -> io::Result<()> {
        let mut text = String::new();
        text.push_str(FORMAT_HEADER);
        text.push('\n');
        let _ = writeln!(text, "enabled {}", u8::from(self.enabled));
        let _ = writeln!(text, "preamp {}", self.preamp);
        let _ = writeln!(text, "bands {}", join_bands(&self.bands));
        match &self.selected {
            Some(name) => {
                let _ = writeln!(text, "selected {name}");
            }
            None => text.push_str("selected\n"),
        }
        for custom in &self.custom {
            // Tab before the name: names cannot contain tabs, but they may contain spaces.
            let _ = writeln!(
                text,
                "preset {} {}\t{}",
                custom.preamp,
                join_bands(&custom.bands),
                custom.name
            );
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("conf.tmp");
        let result = write_then_rename(&tmp, path, text.as_bytes(), sync);
        if result.is_err() {
            // A failed write or rename must not leave the temp file behind.
            let _ = fs::remove_file(&tmp);
        }
        result
    }
}

/// Writes `bytes` to `tmp`, optionally fsyncs it, then renames it over `path`.
fn write_then_rename(tmp: &Path, path: &Path, bytes: &[u8], sync: bool) -> io::Result<()> {
    let mut file = fs::File::create(tmp)?;
    file.write_all(bytes)?;
    if sync {
        file.sync_all()?;
    }
    drop(file);
    fs::rename(tmp, path)?;
    if sync {
        // The rename is only durable once the directory entry is flushed too.
        let parent = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        fs::File::open(parent)?.sync_all()?;
    }
    Ok(())
}

fn parse_db(text: &str) -> Option<i8> {
    // A range check, not `abs()`: `i8::MIN.abs()` overflows (a panic in debug builds, and a value
    // that slips past the limit in release builds).
    text.trim()
        .parse::<i8>()
        .ok()
        .filter(|v| (-GAIN_LIMIT_DB..=GAIN_LIMIT_DB).contains(v))
}

fn parse_bands(text: &str) -> Option<[i8; BAND_COUNT]> {
    let values: Vec<i8> = text
        .split_whitespace()
        .map(parse_db)
        .collect::<Option<_>>()?;
    values.try_into().ok()
}

/// Parses `<preamp> <band0> ... <band9>\t<name>`.
fn parse_custom(text: &str) -> Option<CustomPreset> {
    let (values, name) = text.split_once('\t')?;
    let mut numbers = values.split_whitespace();
    let preamp = parse_db(numbers.next()?)?;
    let rest: Vec<&str> = numbers.collect();
    let bands = parse_bands(&rest.join(" "))?;
    let name = normalise_name(name).ok()?;
    Some(CustomPreset {
        name,
        preamp,
        bands,
    })
}

fn join_bands(bands: &[i8; BAND_COUNT]) -> String {
    bands
        .iter()
        .map(i8::to_string)
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("flamewm-eq-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("equalizer.conf")
    }

    #[test]
    fn failed_save_leaves_no_temp_file() {
        let path = temp_path("save-failure");
        // A directory at the target makes the final rename fail after the temp file was written.
        fs::create_dir_all(&path).unwrap();
        assert!(Settings::default().save(&path).is_err());
        assert!(!path.with_extension("conf.tmp").exists());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn selecting_a_builtin_copies_its_values() {
        let mut s = Settings::default();
        assert!(s.select("Full Bass"));
        assert_eq!(s.bands, [14, 14, 14, 8, 4, -4, -9, -10, -11, -11]);
        assert_eq!(s.selected.as_deref(), Some("Full Bass"));
        assert!(!s.selected_is_custom());
        assert!(!s.select("No Such Preset"));
    }

    #[test]
    fn editing_a_builtin_marks_unsaved_and_does_not_touch_it() {
        let mut s = Settings::default();
        s.select("Pop");
        assert!(s.set_band(0, 5));
        assert!(s.has_unsaved_changes());
        assert_eq!(s.selected, None);
        assert_eq!(presets::builtin("Pop").unwrap().bands[0], -2);
        // Restoring the built-in's exact values selects it again rather than staying unsaved.
        assert!(s.set_band(0, -2));
        assert_eq!(s.selected.as_deref(), Some("Pop"));
    }

    #[test]
    fn editing_a_custom_preset_autosaves() {
        let mut s = Settings::default();
        s.select("Pop");
        s.set_band(3, 7);
        s.save_as("My Bass").unwrap();
        assert!(s.selected_is_custom());
        s.set_band(0, 12);
        assert_eq!(s.custom[0].bands[0], 12);
        assert!(!s.has_unsaved_changes());
    }

    #[test]
    fn save_and_delete_rules() {
        let mut s = Settings::default();
        assert_eq!(s.save_as("Pop"), Err(PresetError::NameTaken));
        assert_eq!(s.save_as("   "), Err(PresetError::InvalidName));
        assert_eq!(
            s.save_as(&"x".repeat(MAX_NAME_LEN + 1)),
            Err(PresetError::InvalidName)
        );
        assert_eq!(s.delete_selected(), Err(PresetError::NotCustom));
        s.set_band(0, 3);
        s.save_as("Mine").unwrap();
        s.delete_selected().unwrap();
        assert_eq!(s.custom.len(), 0);
        assert_eq!(s.selected.as_deref(), Some("Default"));
    }

    #[test]
    fn clamps_to_slider_range() {
        let mut s = Settings::default();
        s.set_band(9, 100);
        s.set_preamp(-100);
        assert_eq!(s.bands[9], GAIN_LIMIT_DB);
        assert_eq!(s.preamp, -GAIN_LIMIT_DB);
    }

    #[test]
    fn round_trips_through_the_file() {
        let path = temp_path("roundtrip");
        let mut s = Settings {
            enabled: true,
            ..Settings::default()
        };
        s.select("Laptop/Headphones");
        s.set_band(1, 11);
        s.save_as("Night  Drive").unwrap();
        s.set_band(2, -3);
        s.select("Pop");
        s.set_band(2, 4);
        assert_eq!(s.selected, None);
        s.save(&path).unwrap();
        let loaded = Settings::load(&path);
        assert_eq!(loaded, s);
        assert_eq!(loaded.selected, None);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn out_of_range_values_in_a_file_are_rejected() {
        // -128 is the one i8 value whose negation overflows; it must not load as a boost.
        let path = temp_path("min-value");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            "flamewm-equalizer 1\npreamp -128\nbands -128 0 0 0 0 0 0 0 0 0\n",
        )
        .unwrap();
        let loaded = Settings::load(&path);
        assert_eq!(loaded.preamp, 0);
        assert_eq!(loaded.bands, [0; BAND_COUNT]);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn damaged_file_falls_back_per_line() {
        let path = temp_path("damaged");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            "flamewm-equalizer 1\nenabled 1\nbands 1 2 nope\npreset 0 1 2\tBad\npreset 0 1 2 3 4 5 6 7 8 9 10\tOK\n",
        )
        .unwrap();
        let loaded = Settings::load(&path);
        assert!(loaded.enabled);
        assert_eq!(loaded.bands, [0; BAND_COUNT]);
        assert_eq!(loaded.custom.len(), 1);
        assert_eq!(loaded.custom[0].name, "OK");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn missing_or_foreign_file_gives_defaults() {
        assert_eq!(
            Settings::load(Path::new("/nonexistent/flamewm/eq.conf")),
            Settings::default()
        );
    }
}
