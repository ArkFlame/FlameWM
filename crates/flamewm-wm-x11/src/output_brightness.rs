//! Brightness of the external outputs on X11. The output under the pointer takes the brightness keys:
//! a DDC/CI monitor is written through `ddcutil` on a worker thread, and any other output gets a
//! software gain on its RandR gamma ramp (`blue_light` applies it on the next upload). Levels persist
//! per connector in the same store the Wayland session uses. The panel never comes through here.
//!
//! Nothing polls. A DDC bus is probed when its output is first needed and again on a key press after
//! a failed probe, so a paint never reads sysfs on its own.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use flamewm_api::output_brightness::{
    clamp_percent, is_panel_connector, software_gain, step_percent,
};
use flamewm_api::{ErrorCode, FlameError};
use flamewm_integrations_linux::ddc_brightness::{DDC_PROGRAM, DdcWriter, ddc_bus, run_ddcutil};
use flamewm_integrations_linux::output_brightness_store::{
    OutputBrightnessStore, default_path, write_atomic,
};

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

struct State {
    store: OutputBrightnessStore,
    path: Option<PathBuf>,
    /// Worker that runs `ddcutil`. `None` when the program is not installed: every output then uses
    /// the software gain.
    ddc: Option<DdcWriter>,
    /// DDC bus of each connector whose probe succeeded.
    buses: BTreeMap<String, u32>,
    /// Connectors whose probe found no DDC link. Cleared by the next key press on that connector.
    missing: BTreeSet<String>,
    /// Advances on every stored level change or newly found bus, so the gamma upload is redone.
    revision: u64,
    /// Whether any stored level is below 100, so a gamma upload may need to scale a ramp.
    dimmed: bool,
    /// Whether the idle dim is on. Transient: it scales the gamma gain only and is never stored.
    idle_dimmed: bool,
}

impl State {
    fn load() -> Self {
        let path = default_path();
        let store = path
            .as_deref()
            .map(OutputBrightnessStore::load)
            .unwrap_or_default();
        let ddc = flamewm_api::paths::find_in_path(DDC_PROGRAM)
            .and_then(|_| DdcWriter::spawn(run_ddcutil).ok());
        let dimmed = store.entries().any(|(_, level)| level < 100);
        Self {
            store,
            path,
            ddc,
            buses: BTreeMap::new(),
            missing: BTreeSet::new(),
            revision: 0,
            dimmed,
            idle_dimmed: false,
        }
    }

    /// DDC bus of `connector`, or `None` for the panel, an output without a DDC link, or when no DDC
    /// worker runs. A found bus takes the stored level below 100 immediately.
    fn bus(&mut self, connector: &str) -> Option<u32> {
        if is_panel_connector(connector) {
            return None;
        }
        if let Some(bus) = self.buses.get(connector) {
            return Some(*bus);
        }
        if self.ddc.is_none() || self.missing.contains(connector) {
            return None;
        }
        let Some(bus) = ddc_bus(connector) else {
            self.missing.insert(connector.to_owned());
            return None;
        };
        self.buses.insert(connector.to_owned(), bus);
        self.revision += 1;
        let level = self.store.level(connector);
        if level < 100 {
            if let Some(ddc) = &self.ddc {
                ddc.submit(bus, level);
            }
        }
        Some(bus)
    }

    /// Software gain the gamma upload applies to `connector`: the level, unless DDC carries it, scaled
    /// by the idle dim while it is on.
    fn gain(&mut self, connector: &str) -> u8 {
        let hardware = if self.bus(connector).is_some() {
            100
        } else {
            self.store.level(connector)
        };
        software_gain(hardware, self.idle_dimmed)
    }

    /// Turns the idle dim on or off. Only the gain changes; the store is not written.
    fn set_idle_dim(&mut self, dimmed: bool) -> bool {
        if self.idle_dimmed == dimmed {
            return false;
        }
        self.idle_dimmed = dimmed;
        self.revision += 1;
        true
    }

    fn step(&mut self, connector: &str, up: bool) -> u8 {
        // A manual change starts from the stored level at full strength, never from the dimmed one.
        self.set_idle_dim(false);
        // A key press is the one moment a previously missing DDC link is probed again.
        self.missing.remove(connector);
        let percent = step_percent(self.store.level(connector), up);
        self.set(connector, percent)
    }

    fn set(&mut self, connector: &str, percent: u8) -> u8 {
        let percent = clamp_percent(percent);
        if self.store.set(connector, percent) {
            self.revision += 1;
            self.dimmed = self.store.entries().any(|(_, level)| level < 100);
            self.persist();
        }
        if let Some(bus) = self.bus(connector) {
            if let Some(ddc) = &self.ddc {
                ddc.submit(bus, percent);
            }
        }
        percent
    }

    /// Queues the level file on the shared disk-IO worker, so a key press never waits on the disk.
    fn persist(&self) {
        let Some(path) = &self.path else {
            return;
        };
        let text = self.store.serialize();
        let job_path = path.clone();
        flamewm_api::disk_io::submit(
            path.clone(),
            "output brightness",
            Box::new(move || {
                write_atomic(&job_path, &text).map_err(|error| {
                    FlameError::new(
                        ErrorCode::IoFailure,
                        format!("write {}: {error}", job_path.display()),
                    )
                })
            }),
        );
    }
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with_borrow_mut(|slot| f(slot.get_or_insert_with(State::load)))
}

/// Applies one brightness key to `connector`. Returns the new level.
pub(crate) fn step(connector: &str, up: bool) -> u8 {
    with(|state| state.step(connector, up))
}

/// Software gain (0..=100) for `connector` on the gamma ramp; 100 when DDC or the panel carries it.
pub(crate) fn gain(connector: &str) -> u8 {
    with(|state| state.gain(connector))
}

/// Changes whenever a level or a DDC bus changes, so the gamma upload knows to run again.
pub(crate) fn revision() -> u64 {
    with(|state| state.revision)
}

/// Whether any output has a stored level below 100, or the idle dim is on.
pub(crate) fn any_dimmed() -> bool {
    with(|state| state.dimmed || state.idle_dimmed)
}

/// Turns the idle dim on or off. Returns whether the state changed, so the caller re-applies the ramps once.
pub(crate) fn set_idle_dim(dimmed: bool) -> bool {
    with(|state| state.set_idle_dim(dimmed))
}
