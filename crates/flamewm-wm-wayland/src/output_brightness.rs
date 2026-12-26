//! Brightness of every output except the built-in panel.
//!
//! The output under the pointer takes the brightness keys. A monitor whose DDC/CI bus is known is
//! written through `ddcutil` on a worker thread, so the compositor never waits on it. Any other output
//! gets a software gain on its CRTC gamma table, which the paint path composes with the night-light
//! curve. Levels persist per connector. Nothing here polls: the file is written on a changed key press
//! and each bus is resolved once.

use std::collections::BTreeMap;
use std::path::PathBuf;

use flamewm_api::output_brightness::{is_panel_connector, step_percent};
use flamewm_integrations_linux::ddc_brightness::{DDC_PROGRAM, DdcWriter, ddc_bus, run_ddcutil};
use flamewm_integrations_linux::output_brightness_store::{
    OutputBrightnessStore, default_path,
};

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
        self.request_redraw();
    }
}
