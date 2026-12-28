//! Equalizer section of the audio popup: its state, slider mapping and settings writes.
//!
//! The quick-controls host is the only writer of the settings file. The audio helper reloads the
//! file when it changes and starts, stops or retunes the filter chain.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use flamewm_equalizer::dsp::{BAND_COUNT, GAIN_LIMIT_DB};
use flamewm_equalizer::presets;
use flamewm_equalizer::settings::{self, Settings};

use crate::projection::{EqualizerView, EQ_LANE_HEIGHT, EQ_LANE_TOP, EQ_PICKER_ROWS};

/// Slider writes during a drag reach the file at most this often. A release always writes.
const SAVE_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone)]
pub(crate) struct EqualizerUi {
    path: Option<PathBuf>,
    settings: Settings,
    open: bool,
    /// The preset list replaces the sliders while open.
    picker_open: bool,
    /// Index in the full preset list of the first row the picker shows.
    picker_top: usize,
    drag_band: Option<usize>,
    dirty: bool,
    last_save: Option<Instant>,
}

impl EqualizerUi {
    pub(crate) fn load() -> Self {
        let path = settings::default_path();
        let settings = path.as_deref().map(Settings::load).unwrap_or_default();
        Self::new(path, settings)
    }

    fn new(path: Option<PathBuf>, settings: Settings) -> Self {
        Self {
            path,
            settings,
            open: false,
            picker_open: false,
            picker_top: 0,
            drag_band: None,
            dirty: false,
            last_save: None,
        }
    }

    /// A host state that never writes a file, for tests.
    #[cfg(test)]
    pub(crate) fn with_settings(settings: Settings) -> Self {
        Self::new(None, settings)
    }

    pub(crate) fn view(&self) -> EqualizerView<'_> {
        let picker_rows = if self.picker_open {
            self.names()
                .skip(self.picker_top)
                .take(EQ_PICKER_ROWS)
                .collect()
        } else {
            Vec::new()
        };
        EqualizerView {
            open: self.open,
            enabled: self.settings.enabled,
            preset: self.settings.selected.as_deref().unwrap_or("Custom"),
            bands: self.settings.bands,
            can_save: self.settings.has_unsaved_changes(),
            can_delete: self.settings.selected_is_custom(),
            picker_open: self.picker_open,
            picker_rows,
        }
    }

    /// Whether the preset list is showing, so the wheel scrolls it rather than the volume list.
    pub(crate) fn picker_is_open(&self) -> bool {
        self.picker_open
    }

    /// Runs one equalizer control action. Returns `false` for an action it does not own.
    pub(crate) fn apply_action(&mut self, action: &str) -> bool {
        if let Some(slot) = pick_slot(action) {
            self.pick_row(slot);
            return true;
        }
        match action {
            "audio.eq.open" => {
                self.open = !self.open;
                self.picker_open = false;
            }
            "audio.eq.back" => {
                self.open = false;
                self.picker_open = false;
            }
            "eq.toggle" => {
                self.settings.enabled = !self.settings.enabled;
                self.picker_open = false;
                self.save_now();
            }
            "eq.picker.toggle" => self.toggle_picker(),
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

    /// Moves the preset window one row per wheel step (`dy > 0` scrolls down). Returns `true`
    /// when the window moved.
    pub(crate) fn scroll_picker(&mut self, dy: f32) -> bool {
        if !self.picker_open || dy == 0.0 {
            return false;
        }
        let last = self.names().count().saturating_sub(EQ_PICKER_ROWS);
        let next = if dy > 0.0 {
            (self.picker_top + 1).min(last)
        } else {
            self.picker_top.saturating_sub(1)
        };
        let moved = next != self.picker_top;
        self.picker_top = next;
        moved
    }

    /// Opens the preset list with the selected preset on its top row, or closes it.
    fn toggle_picker(&mut self) {
        self.picker_open = !self.picker_open;
        if !self.picker_open {
            return;
        }
        let selected = self
            .settings
            .selected
            .as_deref()
            .and_then(|selected| self.names().position(|name| name == selected));
        let last = self.names().count().saturating_sub(EQ_PICKER_ROWS);
        self.picker_top = selected.unwrap_or(0).min(last);
    }

    /// Selects the preset on picker row `slot` and closes the list.
    fn pick_row(&mut self, slot: usize) {
        let name = self.names().nth(self.picker_top + slot).map(str::to_owned);
        self.picker_open = false;
        if let Some(name) = name {
            if self.settings.select(&name) {
                self.save_now();
            }
        }
    }

    /// Every preset name in list order: built-ins, then custom presets.
    fn names(&self) -> impl Iterator<Item = &str> + '_ {
        presets::BUILTIN.iter().map(|preset| preset.name).chain(
            self.settings
                .custom
                .iter()
                .map(|custom| custom.name.as_str()),
        )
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
            .find(|candidate| {
                !names
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(candidate))
            })
            .unwrap_or_default();
        if self.settings.save_as(&name).is_ok() {
            self.save_now();
        }
    }

    fn preset_names(&self) -> Vec<String> {
        self.names().map(str::to_owned).collect()
    }

    /// Drag writes: atomic but not fsynced, at most once per `SAVE_INTERVAL`.
    fn save_throttled(&mut self) {
        self.dirty = true;
        if self.is_save_due() {
            self.write_now(false);
        }
    }

    /// Trailing edge for drag writes whose release never arrived. Call from the host tick.
    pub(crate) fn flush_pending(&mut self) {
        if self.dirty && self.is_save_due() {
            self.write_now(false);
        }
    }

    /// The final write of a drag (release): durable before it returns.
    fn flush(&mut self) {
        if self.dirty {
            self.save_now();
        }
    }

    fn is_save_due(&self) -> bool {
        self.last_save
            .is_none_or(|at| at.elapsed() >= SAVE_INTERVAL)
    }

    fn save_now(&mut self) {
        self.write_now(true);
    }

    fn write_now(&mut self, sync: bool) {
        self.dirty = false;
        self.last_save = Some(Instant::now());
        let Some(path) = &self.path else {
            return;
        };
        let result = if sync {
            self.settings.save(path)
        } else {
            self.settings.save_unsynced(path)
        };
        if let Err(error) = result {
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

/// The picker row of an `eq.pick.N` action.
fn pick_slot(action: &str) -> Option<usize> {
    action
        .strip_prefix("eq.pick.")?
        .parse()
        .ok()
        .filter(|slot| *slot < EQ_PICKER_ROWS)
}

/// Maps a surface `y` on the slider lane to a dB value: the top is `+GAIN_LIMIT_DB`.
fn db_at(y: f32) -> i8 {
    let range = f32::from(GAIN_LIMIT_DB);
    let fraction = ((y - EQ_LANE_TOP) / EQ_LANE_HEIGHT).clamp(0.0, 1.0);
    (range - fraction * 2.0 * range)
        .round()
        .clamp(-range, range) as i8
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A host state that never touches the user's settings file.
    fn detached() -> EqualizerUi {
        EqualizerUi::with_settings(Settings::default())
    }

    #[test]
    fn picker_rows_follow_the_full_list_and_pick_the_row_under_them() {
        let mut ui = detached();
        // No selection: the list opens at its first row.
        ui.settings.selected = None;
        ui.apply_action("eq.picker.toggle");
        assert!(ui.picker_is_open());
        let rows: Vec<&str> = ui.view().picker_rows;
        assert_eq!(rows.len(), EQ_PICKER_ROWS);
        assert_eq!(rows[0], presets::BUILTIN[0].name);
        // Scrolling moves one row per step and stops at the end of the list.
        assert!(ui.scroll_picker(48.0));
        assert_eq!(ui.view().picker_rows[0], presets::BUILTIN[1].name);
        while ui.scroll_picker(48.0) {}
        let total = presets::BUILTIN.len();
        assert_eq!(ui.picker_top, total - EQ_PICKER_ROWS);
        // Row 2 picks the preset at `picker_top + 2`, and the list closes.
        ui.apply_action("eq.pick.2");
        assert!(!ui.picker_is_open());
        assert_eq!(
            ui.settings.selected.as_deref(),
            Some(presets::BUILTIN[total - EQ_PICKER_ROWS + 2].name)
        );
        assert!(!ui.view().can_delete);
    }

    #[test]
    fn picker_opens_on_the_selected_preset_and_back_closes_the_view() {
        let mut ui = detached();
        ui.apply_action("eq.preset.next");
        ui.apply_action("eq.picker.toggle");
        let selected = presets::BUILTIN
            .iter()
            .position(|preset| Some(preset.name) == ui.settings.selected.as_deref())
            .expect("the selected preset is built in");
        assert_eq!(
            ui.picker_top,
            selected.min(presets::BUILTIN.len() - EQ_PICKER_ROWS)
        );
        ui.apply_action("audio.eq.open");
        assert!(!ui.picker_is_open());
        ui.apply_action("eq.picker.toggle");
        ui.apply_action("audio.eq.back");
        assert!(!ui.view().open);
        assert!(!ui.picker_is_open());
    }

    /// Entry point of `scripts/equalizer-audio-check.sh`: runs one host step on the real settings
    /// file under `$XDG_CONFIG_HOME`, so the audio helper sees the same write a user's click makes.
    /// Does nothing unless the script sets `FLAMEWM_EQ_E2E` to a step name.
    #[test]
    fn host_e2e_action() {
        let Some(step) = std::env::var_os("FLAMEWM_EQ_E2E") else {
            return;
        };
        let path = settings::default_path().expect("the check sets XDG_CONFIG_HOME");
        let mut ui = EqualizerUi::load();
        match step.to_str() {
            Some("pick") => {
                if !ui.view().enabled {
                    ui.apply_action("eq.toggle");
                }
                ui.apply_action("eq.picker.toggle");
                let expected = presets::BUILTIN[ui.picker_top + 2].name;
                ui.apply_action("eq.pick.2");
                let loaded = Settings::load(&path);
                assert!(loaded.enabled, "the switch must reach the file");
                assert_eq!(loaded.selected.as_deref(), Some(expected));
            }
            Some("drag") => {
                // The top of band 0 is +20 dB; a release writes the final value.
                ui.begin_drag(0, EQ_LANE_TOP);
                ui.end_drag();
                let loaded = Settings::load(&path);
                assert_eq!(loaded.bands[0], 20, "the slider must reach the file");
                assert_eq!(loaded.selected, None, "an edited built-in is unsaved");
                ui.apply_action("eq.save");
                let loaded = Settings::load(&path);
                assert_eq!(loaded.custom.len(), 1, "Save must write a custom preset");
                assert_eq!(loaded.bands[0], 20);
            }
            Some("off") => {
                if ui.view().enabled {
                    ui.apply_action("eq.toggle");
                }
                assert!(
                    !Settings::load(&path).enabled,
                    "the switch must reach the file"
                );
            }
            other => panic!("unknown FLAMEWM_EQ_E2E step {other:?}"),
        }
    }

    #[test]
    fn pick_slots_parse_only_their_own_rows() {
        assert_eq!(pick_slot("eq.pick.0"), Some(0));
        assert_eq!(pick_slot("eq.pick.5"), Some(5));
        assert_eq!(pick_slot("eq.pick.6"), None);
        assert_eq!(pick_slot("eq.picker.toggle"), None);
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
        assert_eq!(
            ui.settings.selected.as_deref(),
            Some(presets::DEFAULT_PRESET)
        );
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
