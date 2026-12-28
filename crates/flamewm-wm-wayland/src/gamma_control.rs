//! Compositor side of `zwlr_gamma_control_manager_v1`: the global, the dispatch forwarding, and the
//! per-output state the DRM backend settles on each paint.
//!
//! The wire adapter (`protocols::gamma_wire`) owns the protocol objects and the holder table. This
//! module keeps what the compositor needs around it:
//! - the hardware table length of each output (`GAMMA_LUT_SIZE`), which is what a control advertises;
//! - the ramp the holding client last set, per output, so a resume or DRM rebuild can write it again;
//! - the outputs whose ramp changed since the last paint.
//!
//! Nothing here touches the hardware. `drm::outputs::settle_external_ramps` drains the changes on the
//! paint path, after the session gate, so no table is written while the seat is away.

use flamewm_wm_wayland::protocols::gamma::GammaRamp;
use flamewm_wm_wayland::protocols::gamma_wire::{
    self, GammaControlData, GammaControlDispatch, GammaControlHandler, GammaControls,
    GammaGlobalData,
};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New,
};
use wayland_protocols_wlr::gamma_control::v1::server::{
    zwlr_gamma_control_manager_v1::{self, ZwlrGammaControlManagerV1},
    zwlr_gamma_control_v1::{self, ZwlrGammaControlV1},
};

use crate::state::State;

/// Gamma-control state the compositor keeps beside the protocol objects.
#[derive(Default)]
pub struct GammaState {
    /// Which live control holds each output (the arbitration the protocol needs).
    controls: GammaControls,
    /// Hardware table length of each output whose CRTC has a usable `GAMMA_LUT`. An output without one
    /// is absent, and its controls are refused.
    tables: Vec<(String, usize)>,
    /// The ramp last set by the holding client, per output.
    ramps: Vec<(String, GammaRamp)>,
    /// Outputs whose ramp changed since the DRM backend last settled them.
    changed: Vec<String>,
}

#[cfg_attr(not(feature = "drm"), allow(dead_code))]
impl GammaState {
    /// Whether a live control holds `output`. A held output carries its client's ramp, so the built-in
    /// night light stays off it.
    #[must_use]
    pub fn holds_output(&self, output: &str) -> bool {
        self.controls.output_held(output)
    }

    /// Entries per table for `output`, or `None` when it has no usable hardware table.
    #[must_use]
    pub fn table_size(&self, output: &str) -> Option<usize> {
        self.tables
            .iter()
            .find(|(name, _)| name.as_str() == output)
            .map(|(_, size)| *size)
    }

    /// Records the hardware table length of `output`; `None` removes it.
    pub fn set_table(&mut self, output: &str, size: Option<usize>) {
        self.tables.retain(|(name, _)| name.as_str() != output);
        if let Some(size) = size {
            self.tables.push((output.to_owned(), size));
        }
    }

    /// The ramp the holding client last set for `output`.
    #[must_use]
    pub fn ramp(&self, output: &str) -> Option<&GammaRamp> {
        self.ramps
            .iter()
            .find(|(name, _)| name.as_str() == output)
            .map(|(_, ramp)| ramp)
    }

    /// Stores `ramp` for `output` (`None` clears it) and marks the output for the next settle.
    pub fn set_ramp(&mut self, output: &str, ramp: Option<GammaRamp>) {
        self.forget_ramp(output);
        if let Some(ramp) = ramp {
            self.ramps.push((output.to_owned(), ramp));
        }
        if !self.changed.iter().any(|name| name.as_str() == output) {
            self.changed.push(output.to_owned());
        }
    }

    /// Drops the stored ramp of `output` without marking it, for a control the hardware refused.
    pub fn forget_ramp(&mut self, output: &str) {
        self.ramps.retain(|(name, _)| name.as_str() != output);
    }

    /// The outputs whose ramp changed since the last call, in the order they changed.
    pub fn take_changed(&mut self) -> Vec<String> {
        std::mem::take(&mut self.changed)
    }

    /// Forgets everything kept for an output that vanished: its table, its ramp and any pending change.
    pub fn forget_output(&mut self, output: &str) {
        self.set_table(output, None);
        self.forget_ramp(output);
        self.changed.retain(|name| name.as_str() != output);
    }
}

impl GammaControlHandler for State {
    fn gamma_controls(&mut self) -> &mut GammaControls {
        &mut self.gamma.controls
    }

    fn gamma_ramp_size(&self, output: &str) -> Option<usize> {
        self.gamma.table_size(output)
    }

    fn apply_external_ramp(&mut self, output: &str, ramp: Option<GammaRamp>) {
        self.gamma.set_ramp(output, ramp);
        self.request_paint();
    }
}

impl GlobalDispatch<ZwlrGammaControlManagerV1, GammaGlobalData> for State {
    fn bind(
        state: &mut Self,
        handle: &DisplayHandle,
        client: &Client,
        resource: New<ZwlrGammaControlManagerV1>,
        global_data: &GammaGlobalData,
        data_init: &mut DataInit<'_, Self>,
    ) {
        <GammaControlDispatch as GlobalDispatch<ZwlrGammaControlManagerV1, GammaGlobalData, State>>::bind(
            state,
            handle,
            client,
            resource,
            global_data,
            data_init,
        );
    }

    fn can_view(client: Client, global_data: &GammaGlobalData) -> bool {
        <GammaControlDispatch as GlobalDispatch<ZwlrGammaControlManagerV1, GammaGlobalData, State>>::can_view(
            client,
            global_data,
        )
    }
}

impl Dispatch<ZwlrGammaControlManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &ZwlrGammaControlManagerV1,
        request: zwlr_gamma_control_manager_v1::Request,
        data: &(),
        handle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        <GammaControlDispatch as Dispatch<ZwlrGammaControlManagerV1, (), State>>::request(
            state, client, resource, request, data, handle, data_init,
        );
    }
}

impl Dispatch<ZwlrGammaControlV1, GammaControlData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &ZwlrGammaControlV1,
        request: zwlr_gamma_control_v1::Request,
        data: &GammaControlData,
        handle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        <GammaControlDispatch as Dispatch<ZwlrGammaControlV1, GammaControlData, State>>::request(
            state, client, resource, request, data, handle, data_init,
        );
    }

    fn destroyed(
        state: &mut Self,
        client: ClientId,
        resource: &ZwlrGammaControlV1,
        data: &GammaControlData,
    ) {
        <GammaControlDispatch as Dispatch<ZwlrGammaControlV1, GammaControlData, State>>::destroyed(
            state, client, resource, data,
        );
    }
}

impl State {
    /// Advertises `zwlr_gamma_control_manager_v1` once at startup. Each output is refused per object
    /// when it has no hardware table, so the global itself needs no output. Sandboxed clients are kept
    /// out by the same privileged list as the other output-control globals.
    pub fn init_gamma_control(&mut self) {
        let _ = gamma_wire::create_global::<State>(&self.display, |client| {
            flamewm_wm_wayland::protocols::security_context::may_see_global(
                &crate::compat::client_kind(client),
                "zwlr_gamma_control_manager_v1",
            )
        });
    }
}

#[cfg(test)]
mod tests {
    use super::GammaState;
    use flamewm_wm_wayland::protocols::gamma::GammaRamp;

    fn ramp(size: usize) -> GammaRamp {
        GammaRamp {
            red: vec![0; size],
            green: vec![1; size],
            blue: vec![2; size],
        }
    }

    #[test]
    fn table_size_follows_set_and_clear() {
        let mut gamma = GammaState::default();
        assert_eq!(gamma.table_size("DP-1"), None);
        gamma.set_table("DP-1", Some(256));
        assert_eq!(gamma.table_size("DP-1"), Some(256));
        gamma.set_table("DP-1", Some(512));
        assert_eq!(gamma.table_size("DP-1"), Some(512));
        gamma.set_table("DP-1", None);
        assert_eq!(gamma.table_size("DP-1"), None);
    }

    #[test]
    fn a_changed_ramp_is_reported_once_until_taken() {
        let mut gamma = GammaState::default();
        gamma.set_ramp("DP-1", Some(ramp(4)));
        gamma.set_ramp("DP-1", Some(ramp(4)));
        assert_eq!(gamma.take_changed(), vec!["DP-1".to_owned()]);
        assert!(gamma.take_changed().is_empty());
        assert_eq!(gamma.ramp("DP-1"), Some(&ramp(4)));
    }

    #[test]
    fn clearing_a_ramp_marks_the_output_for_the_built_in_table() {
        let mut gamma = GammaState::default();
        gamma.set_ramp("DP-1", Some(ramp(4)));
        assert_eq!(gamma.take_changed(), vec!["DP-1".to_owned()]);
        gamma.set_ramp("DP-1", None);
        assert_eq!(gamma.ramp("DP-1"), None);
        assert_eq!(gamma.take_changed(), vec!["DP-1".to_owned()]);
    }

    #[test]
    fn a_refused_ramp_is_forgotten_without_a_settle() {
        let mut gamma = GammaState::default();
        gamma.set_ramp("DP-1", Some(ramp(4)));
        let _ = gamma.take_changed();
        gamma.forget_ramp("DP-1");
        assert_eq!(gamma.ramp("DP-1"), None);
        assert!(gamma.take_changed().is_empty());
    }

    #[test]
    fn forgetting_an_output_drops_its_table_ramp_and_pending_change() {
        let mut gamma = GammaState::default();
        gamma.set_table("DP-1", Some(256));
        gamma.set_ramp("DP-1", Some(ramp(4)));
        gamma.set_table("HDMI-A-1", Some(256));
        gamma.forget_output("DP-1");
        assert_eq!(gamma.table_size("DP-1"), None);
        assert_eq!(gamma.ramp("DP-1"), None);
        assert_eq!(gamma.take_changed(), Vec::<String>::new());
        assert_eq!(gamma.table_size("HDMI-A-1"), Some(256));
    }
}
