//! Equalizer section of the audio popup: its state, slider mapping and settings writes.
//!
//! The quick-controls host is the only writer of the settings file. The audio helper reloads the
//! file when it changes and starts, stops or retunes the filter chain.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use flamewm_equalizer::dsp::{BAND_COUNT, GAIN_LIMIT_DB};
use flamewm_equalizer::presets;
use flamewm_equalizer::settings::{self, Settings};

use crate::projection::{EqualizerView, EQ_LANE_HEIGHT, EQ_LANE_TOP};

/// Slider writes during a drag reach the file at most this often. A release always writes.
const SAVE_INTERVAL: Duration = Duration::from_millis(200);

#[derive(Debug, Clone)]
pub(crate) struct EqualizerUi {
    path: Option<PathBuf>,
    settings: Settings,
    open: bool,
    drag_band: Option<usize>,
    dirty: bool,
    last_save: Option<Instant>,
}

impl EqualizerUi {
    pub(crate) fn load() -> Self {
        let path = settings::default_path();
        let settings = path.as_deref().map(Settings::load).unwrap_or_default();
        Self {
            path,
            settings,
            open: false,
            drag_band: None,
            dirty: false,
            last_save: None,
        }
    }

    pub(crate) fn view(&self) -> EqualizerView<'_> {
        EqualizerView {
            open: self.open,
            enabled: self.settings.enabled,
            preset: self.settings.selected.as_deref().unwrap_or("Custom"),
            bands: self.settings.bands,
            can_save: self.settings.has_unsaved_changes(),
            can_delete: self.settings.selected_is_custom(),
        }
    }

    /// Runs one equalizer control action. Returns `false` for an action it does not own.
    pub(crate) fn apply_action(&mut self, action: &str) -> bool {
        match action {
            "audio.eq.open" => self.open = !self.open,
            "eq.toggle" => {
                self.settings.enabled = !self.settings.enabled;
                self.save_now();
            }
            "eq.preset.prev" => self.step_preset(false),
            "eq.preset.next" => self.step_preset(true),
            "eq.save" => self.save_preset(),
            "eq.delete" => {
                if self.settings.delete_selected().is_ok() {
                    self.save_now();
                }
            }
            _ => return false,
        }
        true
    }

    /// Starts a slider drag on `band` at surface `y`.
    pub(crate) fn begin_drag(&mut self, band: usize, y: f32) {
        self.drag_band = Some(band);
        self.set_band_at(band, y);
    }

    /// Moves the grabbed slider. Returns `false` when no slider is grabbed.
    pub(crate) fn drag_to(&mut self, y: f32) -> bool {
        let Some(band) = self.drag_band else {
            return false;
        };
        self.set_band_at(band, y);
        true
    }

    /// Ends the drag and writes the final value.
    pub(crate) fn end_drag(&mut self) {
        self.drag_band = None;
        self.flush();
    }

    fn set_band_at(&mut self, band: usize, y: f32) {
        if self.settings.set_band(band, db_at(y)) {
            self.save_throttled();
        }
    }

    fn step_preset(&mut self, forward: bool) {
        let names = self.preset_names();
        let len = names.len();
        let current = self
            .settings
            .selected
            .as_deref()
            .and_then(|selected| names.iter().position(|name| name == selected));
        let next = match (current, forward) {
            (Some(index), true) => (index + 1) % len,
            (Some(index), false) => (index + len - 1) % len,
            (None, true) => 0,
            (None, false) => len - 1,
        };
        if self.settings.select(&names[next]) {
            self.save_now();
        }
    }

    /// Saves the unsaved sliders under the first free `Custom N` name.
    fn save_preset(&mut self) {
        let names = self.preset_names();
        // At most `names.len()` names are taken, so one of the first `names.len() + 1` is free.
        let name = (1..=names.len() + 1)
            .map(|number| format!("Custom {number}"))
            .find(|candidate| !names.iter().any(|name| name.eq_ignore_ascii_case(candidate)))
            .unwrap_or_default();
        if self.settings.save_as(&name).is_ok() {
            self.save_now();
        }
    }

    fn preset_names(&self) -> Vec<String> {
        presets::BUILTIN
            .iter()
            .map(|preset| preset.name.to_owned())
            .chain(self.settings.custom.iter().map(|custom| custom.name.clone()))
            .collect()
    }

    fn save_throttled(&mut self) {
        self.dirty = true;
        if self.last_save.is_none_or(|at| at.elapsed() >= SAVE_INTERVAL) {
            self.save_now();
        }
    }

    fn flush(&mut self) {
        if self.dirty {
            self.save_now();
        }
    }

    fn save_now(&mut self) {
        self.dirty = false;
        self.last_save = Some(Instant::now());
        let Some(path) = &self.path else {
            return;
        };
        if let Err(error) = self.settings.save(path) {
            flamewm_api::diag_eprintln!("could not save the equalizer settings: {error}");
        }
    }
}

/// The band index of an `eq.band.N.set` slider action.
pub(crate) fn band_command(action: &str) -> Option<usize> {
    action
        .strip_prefix("eq.band.")?
        .strip_suffix(".set")?
        .parse()
        .ok()
        .filter(|band| *band < BAND_COUNT)
}

/// Maps a surface `y` on the slider lane to a dB value: the top is `+GAIN_LIMIT_DB`.
fn db_at(y: f32) -> i8 {
    let range = f32::from(GAIN_LIMIT_DB);
    let fraction = ((y - EQ_LANE_TOP) / EQ_LANE_HEIGHT).clamp(0.0, 1.0);
    (range - fraction * 2.0 * range).round().clamp(-range, range) as i8
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A host state that never touches the user's settings file.
    fn detached() -> EqualizerUi {
        EqualizerUi {
            path: None,
            settings: Settings::default(),
            open: false,
            drag_band: None,
            dirty: false,
            last_save: None,
        }
    }

    #[test]
    fn band_actions_parse_only_their_own_lanes() {
        assert_eq!(band_command("eq.band.3.set"), Some(3));
        assert_eq!(band_command("eq.band.9.set"), Some(9));
        assert_eq!(band_command("eq.band.10.set"), None);
        assert_eq!(band_command("audio.slot.1.set"), None);
    }

    #[test]
    fn pointer_maps_the_lane_to_the_full_db_range() {
        let top = EQ_LANE_TOP;
        let bottom = EQ_LANE_TOP + EQ_LANE_HEIGHT;
        assert_eq!(db_at(top), 20);
        assert_eq!(db_at(top + EQ_LANE_HEIGHT / 2.0), 0);
        assert_eq!(db_at(bottom), -20);
        assert_eq!(db_at(top - 500.0), 20);
        assert_eq!(db_at(bottom + 500.0), -20);
    }

    #[test]
    fn stepping_through_presets_wraps_and_marks_builtins_as_not_deletable() {
        let mut ui = detached();
        let start = presets::BUILTIN
            .iter()
            .position(|preset| preset.name == presets::DEFAULT_PRESET)
            .unwrap_or_default();
        let count = presets::BUILTIN.len();
        ui.apply_action("eq.preset.next");
        assert_eq!(
            ui.settings.selected.as_deref(),
            Some(presets::BUILTIN[(start + 1) % count].name)
        );
        assert!(!ui.view().can_delete);
        ui.apply_action("eq.preset.prev");
        ui.apply_action("eq.preset.prev");
        assert_eq!(
            ui.settings.selected.as_deref(),
            Some(presets::BUILTIN[(start + count - 1) % count].name)
        );
    }

    #[test]
    fn editing_a_builtin_offers_save_and_saving_makes_a_deletable_custom_preset() {
        let mut ui = detached();
        ui.apply_action("eq.preset.next");
        ui.set_band_at(0, EQ_LANE_TOP);
        assert!(ui.view().can_save);
        assert_eq!(ui.view().preset, "Custom");
        ui.apply_action("eq.save");
        assert_eq!(ui.settings.selected.as_deref(), Some("Custom 1"));
        assert!(ui.view().can_delete);
        assert!(!ui.view().can_save);
        ui.apply_action("eq.delete");
        assert_eq!(ui.settings.selected.as_deref(), Some(presets::DEFAULT_PRESET));
        assert_eq!(ui.settings.custom.len(), 0);
    }

    #[test]
    fn editing_a_saved_custom_preset_updates_it_in_place() {
        let mut ui = detached();
        ui.apply_action("eq.save");
        ui.set_band_at(4, EQ_LANE_TOP);
        assert_eq!(ui.settings.custom.len(), 1);
        assert_eq!(ui.settings.custom[0].bands[4], 20);
        assert!(ui.view().can_delete);
    }

    #[test]
    fn unknown_actions_are_not_claimed() {
        let mut ui = detached();
        assert!(!ui.apply_action("audio.tab.devices"));
        assert!(ui.apply_action("audio.eq.open"));
        assert!(ui.view().open);
    }
}
