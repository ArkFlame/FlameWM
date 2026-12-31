//! Wire adapter for `zwlr_gamma_control_manager_v1` (wlr-gamma-control-unstable-v1).
//!
//! The ramp policy lives in [`super::gamma`]. This module owns the protocol objects: one control
//! per output, `gamma_size` on creation, the `set_gamma` payload, and `failed` for a refused object.
//!
//! Arbitration: the compositor's built-in Night Light table is the baseline. A ramp set through this
//! protocol takes precedence while its client holds the control. Destroying the control (or the
//! client going away) hands the output back through [`GammaControlHandler::apply_external_ramp`]
//! with `None`, which restores the built-in table.
//!
//! The compositor decides who may bind the global through the filter passed to [`create_global`];
//! sandboxed clients are kept out by the same list as the other output-control globals.

use std::fs::File;
use std::io::ErrorKind;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;

use smithay::output::Output;
use smithay::reexports::wayland_server::backend::{ClientId, GlobalId, ObjectId};
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
};
use wayland_protocols_wlr::gamma_control::v1::server::{
    zwlr_gamma_control_manager_v1::{self, ZwlrGammaControlManagerV1},
    zwlr_gamma_control_v1::{self, ZwlrGammaControlV1},
};

use super::gamma::{GammaRamp, ramp_from_bytes};

/// Protocol version advertised.
pub const VERSION: u32 = 1;

/// Holder table for the gamma controls: which object currently holds each output.
///
/// Generic over the holder key so the arbitration can be tested without a display. The compositor
/// uses [`GammaControls`].
#[derive(Debug)]
pub struct GammaHolders<H> {
    holders: Vec<(String, H)>,
}

impl<H> Default for GammaHolders<H> {
    fn default() -> Self {
        Self {
            holders: Vec::new(),
        }
    }
}

impl<H: PartialEq> GammaHolders<H> {
    /// Gives `holder` the control of `output`, unless another object already holds that output.
    pub fn claim(&mut self, output: &str, holder: H) -> bool {
        if self.output_held(output) {
            return false;
        }
        self.holders.push((output.to_owned(), holder));
        true
    }

    /// Whether a live control holds `output`. The compositor's built-in Night Light table checks this
    /// and stays out of the output while it is `true`.
    #[must_use]
    pub fn output_held(&self, output: &str) -> bool {
        self.holders.iter().any(|(name, _)| name.as_str() == output)
    }

    /// Drops the control held for `output` (the output was unplugged) and returns its holder, so the
    /// caller can send `failed` to it. Returns `None` when nothing holds the output.
    pub fn remove_output(&mut self, output: &str) -> Option<H> {
        let index = self
            .holders
            .iter()
            .position(|(name, _)| name.as_str() == output)?;
        Some(self.holders.swap_remove(index).1)
    }

    /// Whether `holder` currently holds a control.
    pub fn holds(&self, holder: &H) -> bool {
        self.holders.iter().any(|(_, held)| held == holder)
    }

    /// Releases the control held by `holder`. Returns the output it held, so the caller can restore
    /// the baseline; `None` when `holder` held nothing (a refused object is released silently).
    pub fn release(&mut self, holder: &H) -> Option<String> {
        let index = self.holders.iter().position(|(_, held)| held == holder)?;
        Some(self.holders.swap_remove(index).0)
    }
}

/// The compositor's holder table, keyed by the protocol object.
pub type GammaControls = GammaHolders<ObjectId>;

/// User data of a control object: the output it was created for (empty when the output is unknown).
#[derive(Debug, Clone)]
pub struct GammaControlData {
    pub output: String,
}

/// User data of the manager global: the filter that decides which clients may bind it.
pub struct GammaGlobalData {
    may_see: Box<dyn Fn(&Client) -> bool + Send + Sync>,
}

/// What the compositor supplies to the gamma wire.
pub trait GammaControlHandler {
    /// The holder table that arbitrates each output's control.
    fn gamma_controls(&mut self) -> &mut GammaControls;

    /// Entries per ramp table for `output`, or `None` when the output has no hardware table or is
    /// unknown. A `None` answer refuses the control with `failed`. Must not be zero.
    fn gamma_ramp_size(&self, output: &str) -> Option<usize>;

    /// Applies an external ramp, or restores the built-in Night Light table with `None`.
    fn apply_external_ramp(&mut self, output: &str, ramp: Option<GammaRamp>);
}

/// Delegate target for the gamma-control objects. The compositor forwards its dispatch impls here.
#[derive(Debug)]
pub struct GammaControlDispatch;

/// Advertises `zwlr_gamma_control_manager_v1` on `display`. `may_see` decides which clients may bind it.
pub fn create_global<D>(
    display: &DisplayHandle,
    may_see: impl Fn(&Client) -> bool + Send + Sync + 'static,
) -> GlobalId
where
    D: GlobalDispatch<ZwlrGammaControlManagerV1, GammaGlobalData> + 'static,
{
    display.create_global::<D, ZwlrGammaControlManagerV1, GammaGlobalData>(
        VERSION,
        GammaGlobalData {
            may_see: Box::new(may_see),
        },
    )
}

/// Reads the `set_gamma` payload from `fd`.
///
/// The table is read on the compositor thread, so only a regular file (plain or memfd) is accepted:
/// a pipe, socket or device with no writer would block the whole desktop. The data is read with
/// `pread` from offset 0, as the protocol maps the fd from its start, and never past one byte beyond
/// the expected length, so an oversized file is refused without being read to its end.
fn read_ramp(fd: OwnedFd, size: usize) -> Option<GammaRamp> {
    if size == 0 {
        return None;
    }
    let expected = size.checked_mul(6)?;
    let file = File::from(fd);
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = vec![0u8; expected + 1];
    let mut filled = 0;
    while filled < bytes.len() {
        match file.read_at(&mut bytes[filled..], filled as u64) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    bytes.truncate(filled);
    ramp_from_bytes(&bytes, size)
}

/// Output `output` was unplugged. Its live control, if any, is sent `failed` and forgotten: a later
/// `set_gamma` from that client is ignored, and its destroy finds no holder and does not touch the
/// vanished output. No baseline is restored, because the output no longer exists.
pub fn output_removed(state: &mut impl GammaControlHandler, display: &DisplayHandle, output: &str) {
    let Some(holder) = state.gamma_controls().remove_output(output) else {
        return;
    };
    if let Ok(control) = ZwlrGammaControlV1::from_id(display, holder) {
        control.failed();
    }
}

/// The hardware refused `output`'s ramp (the CRTC table write failed). Its live control is sent
/// `failed` and forgotten, so the built-in table takes the output back. The effect matches
/// [`output_removed`]; the separate name records why the holder is dropped.
pub fn output_refused(state: &mut impl GammaControlHandler, display: &DisplayHandle, output: &str) {
    output_removed(state, display, output);
}

impl<D> GlobalDispatch<ZwlrGammaControlManagerV1, GammaGlobalData, D> for GammaControlDispatch
where
    D: Dispatch<ZwlrGammaControlManagerV1, ()> + 'static,
{
    fn bind(
        _state: &mut D,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrGammaControlManagerV1>,
        _global_data: &GammaGlobalData,
        data_init: &mut DataInit<'_, D>,
    ) {
        data_init.init(resource, ());
    }

    fn can_view(client: Client, global_data: &GammaGlobalData) -> bool {
        (global_data.may_see)(&client)
    }
}

impl<D> Dispatch<ZwlrGammaControlManagerV1, (), D> for GammaControlDispatch
where
    D: GammaControlHandler
        + Dispatch<ZwlrGammaControlManagerV1, ()>
        + Dispatch<ZwlrGammaControlV1, GammaControlData>
        + 'static,
{
    fn request(
        state: &mut D,
        _client: &Client,
        _resource: &ZwlrGammaControlManagerV1,
        request: zwlr_gamma_control_manager_v1::Request,
        _data: &(),
        _handle: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        if let zwlr_gamma_control_manager_v1::Request::GetGammaControl { id, output } = request {
            let name = Output::from_resource(&output)
                .map(|o| o.name())
                .unwrap_or_default();
            let obj = data_init.init(
                id,
                GammaControlData {
                    output: name.clone(),
                },
            );
            // The protocol advertises `gamma_size` as a u32 and a zero-length ramp is unusable.
            let size = state
                .gamma_ramp_size(&name)
                .filter(|size| (1..=u32::MAX as usize).contains(size));
            match size {
                Some(size) if state.gamma_controls().claim(&name, obj.id()) => {
                    obj.gamma_size(size as u32);
                }
                _ => obj.failed(),
            }
        }
    }
}

impl<D> Dispatch<ZwlrGammaControlV1, GammaControlData, D> for GammaControlDispatch
where
    D: GammaControlHandler + 'static,
{
    fn request(
        state: &mut D,
        _client: &Client,
        resource: &ZwlrGammaControlV1,
        request: zwlr_gamma_control_v1::Request,
        data: &GammaControlData,
        _handle: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        if let zwlr_gamma_control_v1::Request::SetGamma { fd } = request {
            // Only the holder may set a ramp; a refused or released object is ignored.
            if !state.gamma_controls().holds(&resource.id()) {
                return;
            }
            let ramp = state
                .gamma_ramp_size(&data.output)
                .and_then(|size| read_ramp(fd, size));
            match ramp {
                Some(ramp) => state.apply_external_ramp(&data.output, Some(ramp)),
                // Wrong length or output gone: refuse this object. The client destroys it, and the
                // destroy path restores the baseline.
                None => resource.failed(),
            }
        }
    }

    fn destroyed(
        state: &mut D,
        _client: ClientId,
        resource: &ZwlrGammaControlV1,
        _data: &GammaControlData,
    ) {
        if let Some(output) = state.gamma_controls().release(&resource.id()) {
            state.apply_external_ramp(&output, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::GammaHolders;

    #[test]
    fn a_second_object_cannot_claim_a_held_output() {
        let mut holders = GammaHolders::<u32>::default();
        assert!(holders.claim("DP-1", 1));
        assert!(!holders.claim("DP-1", 2));
        assert!(holders.claim("HDMI-A-1", 2));
    }

    #[test]
    fn only_the_holder_releases_and_gets_its_output_back() {
        let mut holders = GammaHolders::<u32>::default();
        assert!(holders.claim("DP-1", 1));
        assert_eq!(holders.release(&2), None);
        assert!(holders.holds(&1));
        assert_eq!(holders.release(&1), Some("DP-1".to_owned()));
        assert!(!holders.holds(&1));
        assert_eq!(holders.release(&1), None);
        assert!(holders.claim("DP-1", 3));
    }

    #[test]
    fn an_unplugged_output_gives_up_its_holder_once() {
        let mut holders = GammaHolders::<u32>::default();
        assert!(holders.claim("DP-1", 1));
        assert!(holders.output_held("DP-1"));
        assert_eq!(holders.remove_output("DP-1"), Some(1));
        assert!(!holders.output_held("DP-1"));
        assert_eq!(holders.remove_output("DP-1"), None);
        // The destroy that follows finds nothing to restore.
        assert_eq!(holders.release(&1), None);
        assert!(holders.claim("DP-1", 2));
    }
}
