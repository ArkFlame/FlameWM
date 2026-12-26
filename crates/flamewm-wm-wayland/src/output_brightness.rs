//! Brightness of every output except the built-in panel.
//!
//! The output under the pointer takes the brightness keys. A monitor whose DDC/CI bus is known is
//! written through `ddcutil` on a worker thread, so the compositor never waits on it. Any other output
//! gets a software gain on its CRTC gamma table, which the paint path composes with the night-light
//! curve. Levels persist per connector. Nothing here polls: the file is written on a changed key press
//! and each bus is resolved once.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use flamewm_api::output_brightness::{clamp_percent, is_panel_connector, step_percent};
use flamewm_integrations_linux::ddc_brightness::{DDC_PROGRAM, DdcWriter, ddc_bus, run_ddcutil};
use flamewm_integrations_linux::output_brightness_store::{OutputBrightnessStore, default_path};

use crate::state::State;

/// Per-connector brightness of the external outputs.
pub struct OutputBrightness {
    store: OutputBrightnessStore,
    path: Option<PathBuf>,
    /// Worker that runs `ddcutil`. `None` when the program is not installed: every output then uses
    /// the software gain.
    ddc: Option<DdcWriter>,
    /// DDC bus per connector, resolved on first use. `None` records that the output has no DDC link.
    buses: BTreeMap<String, Option<u32>>,
    /// Advances on every stored level change. The control mirror rebuilds its level list on it.
    revision: u64,
    /// Outputs whose CRTC gamma table carried their gain on the last paint. Those outputs need no
    /// overlay; every other output dims through `veil_dim_percent`.
    lut_carried: BTreeSet<String>,
}

impl OutputBrightness {
    /// Loads the persisted levels and starts the DDC worker when `ddcutil` is on `PATH`.
    #[must_use]
    pub fn load() -> Self {
        let path = default_path();
        let store = path
            .as_deref()
            .map(OutputBrightnessStore::load)
            .unwrap_or_default();
        let ddc = flamewm_api::paths::find_in_path(DDC_PROGRAM)
            .and_then(|_| DdcWriter::spawn(run_ddcutil).ok());
        Self {
            store,
            path,
            ddc,
            buses: BTreeMap::new(),
            revision: 0,
            lut_carried: BTreeSet::new(),
        }
    }

    /// DDC bus of `connector`, or `None` for the panel, for an output without a DDC link, and when
    /// no DDC writer runs. The first resolution also restores a stored level below 100 on that monitor.
    fn bus(&mut self, connector: &str) -> Option<u32> {
        if is_panel_connector(connector) {
            return None;
        }
        self.ddc.as_ref()?;
        if let Some(bus) = self.buses.get(connector) {
            return *bus;
        }
        let bus = ddc_bus(connector);
        self.buses.insert(connector.to_owned(), bus);
        if let (Some(bus), Some(ddc)) = (bus, self.ddc.as_ref()) {
            let level = self.store.level(connector);
            if level < 100 {
                ddc.submit(bus, level);
            }
        }
        bus
    }

    /// Software gain the paint path applies to `connector`: the level, unless DDC carries it.
    pub fn gamma_gain(&mut self, connector: &str) -> u8 {
        if self.bus(connector).is_some() {
            100
        } else {
            self.store.level(connector)
        }
    }

    /// Applies one brightness key to `connector` and returns the new level. A DDC monitor is written
    /// through the worker; every other output picks the level up on its next paint.
    pub fn step(&mut self, connector: &str, up: bool) -> u8 {
        let percent = step_percent(self.store.level(connector), up);
        self.set(connector, percent)
    }

    /// Sets `connector` to an absolute `percent` (the Settings slider) and returns the stored level.
    /// Shares the store, persistence and DDC path with [`Self::step`].
    pub fn set(&mut self, connector: &str, percent: u8) -> u8 {
        let percent = clamp_percent(percent);
        if self.store.set(connector, percent) {
            self.revision += 1;
            self.persist();
        }
        if let (Some(bus), Some(ddc)) = (self.bus(connector), self.ddc.as_ref()) {
            ddc.submit(bus, percent);
        }
        percent
    }

    /// Stored level of `connector`, 100 when none was ever set.
    pub fn level(&self, connector: &str) -> u8 {
        self.store.level(connector)
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Records whether `connector`'s gamma table carried its gain on this paint. A change bumps the
    /// revision, which the scene cache's stamp includes, so the cached veil is rebuilt.
    pub fn record_lut(&mut self, connector: &str, carried: bool) {
        let changed = if carried {
            self.lut_carried.insert(connector.to_owned())
        } else {
            self.lut_carried.remove(connector)
        };
        if changed {
            self.revision += 1;
        }
    }

    /// Black overlay, in percent, that dims `connector` when its gain is not on the gamma table.
    /// Reads the DDC bus cache, so `gamma_gain` must have resolved `connector` first (the paint loop
    /// does, before the render reads this).
    /// Panels dim through the backlight, DDC monitors through their own controls, and a table
    /// carrying the gain needs no overlay: those all answer 0.
    #[must_use]
    pub fn veil_dim_percent(&self, connector: &str) -> u8 {
        if is_panel_connector(connector) || self.buses.get(connector).is_some_and(Option::is_some) {
            return 0;
        }
        if self.lut_carried.contains(connector) {
            return 0;
        }
        100 - self.store.level(connector)
    }

    /// Whether any output may need the overlay. The offload path draws Glow-only solids, so it
    /// falls back to Glow while this holds.
    #[must_use]
    pub fn any_veil_dim(&self) -> bool {
        self.store
            .entries()
            .any(|(connector, _)| self.veil_dim_percent(connector) > 0)
    }

    fn persist(&self) {
        let Some(path) = &self.path else {
            return;
        };
        if let Err(error) = self.store.save(path) {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: output brightness was not saved to {}: {error}",
                path.display()
            );
        }
    }
}

impl State {
    /// Connector of the output under the pointer. A single-output session has no layout, so its one
    /// output is the answer. `None` when the pointer is outside every output.
    pub(crate) fn pointer_connector(&self) -> Option<String> {
        if self.pointer_layout.is_empty() {
            return Some(self.output.name());
        }
        let (x, y) = (self.pointer.x, self.pointer.y);
        let index = self
            .pointer_layout
            .iter()
            .position(|rect| rect.contains(x, y))?;
        self.layout_outputs.get(index).cloned()
    }

    /// Steps the brightness of one external output and asks for a paint so the gain takes effect.
    pub(crate) fn step_output_brightness(&mut self, connector: &str, up: bool) {
        self.output_brightness.step(connector, up);
        self.output_brightness_changed();
    }

    /// Applies an absolute level from the Settings slider. Panels keep the backlight path, and a
    /// connector outside the layout is refused, so the store only ever holds real outputs.
    pub(crate) fn set_output_brightness(&mut self, connector: &str, percent: u8) {
        if is_panel_connector(connector)
            || !self.layout_outputs.iter().any(|name| name == connector)
        {
            return;
        }
        self.output_brightness.set(connector, percent);
        self.output_brightness_changed();
    }

    /// A level moved: force the cached scene's exact stamp compare so the veil dim is rebuilt at
    /// the new level, then paint so the gain takes effect.
    fn output_brightness_changed(&self) {
        self.bump_stamp_generation();
        self.request_redraw();
    }
}

#[cfg(test)]
mod veil_tests {
    use super::*;

    fn with_level(connector: &str, percent: u8) -> OutputBrightness {
        let mut brightness = OutputBrightness {
            store: OutputBrightnessStore::default(),
            path: None,
            ddc: None,
            buses: BTreeMap::new(),
            revision: 0,
            lut_carried: BTreeSet::new(),
        };
        brightness.store.set(connector, percent);
        brightness
    }

    #[test]
    fn veil_only_output_dims_by_the_complement_of_its_level() {
        let brightness = with_level("HDMI-A-1", 40);
        assert_eq!(brightness.veil_dim_percent("HDMI-A-1"), 60);
        assert!(brightness.any_veil_dim());
    }

    #[test]
    fn full_level_output_needs_no_overlay() {
        let brightness = with_level("HDMI-A-1", 100);
        assert_eq!(brightness.veil_dim_percent("HDMI-A-1"), 0);
        assert!(!brightness.any_veil_dim());
    }

    #[test]
    fn panel_and_ddc_outputs_never_take_the_overlay() {
        let mut brightness = with_level("eDP-1", 60);
        brightness.store.set("DP-2", 30);
        brightness.buses.insert("DP-2".to_owned(), Some(7));
        assert_eq!(brightness.veil_dim_percent("eDP-1"), 0);
        assert_eq!(brightness.veil_dim_percent("DP-2"), 0);
        assert!(!brightness.any_veil_dim());
    }

    #[test]
    fn gamma_table_carrying_the_gain_drops_the_overlay_and_bumps_once() {
        let mut brightness = with_level("HDMI-A-1", 40);
        let before = brightness.revision();
        brightness.record_lut("HDMI-A-1", true);
        assert_eq!(brightness.veil_dim_percent("HDMI-A-1"), 0);
        assert!(!brightness.any_veil_dim());
        let after = brightness.revision();
        assert_eq!(after, before + 1);
        brightness.record_lut("HDMI-A-1", true);
        assert_eq!(
            brightness.revision(),
            after,
            "an unchanged routing must not bump"
        );
        brightness.record_lut("HDMI-A-1", false);
        assert_eq!(brightness.veil_dim_percent("HDMI-A-1"), 60);
        assert_eq!(brightness.revision(), after + 1);
    }
}
