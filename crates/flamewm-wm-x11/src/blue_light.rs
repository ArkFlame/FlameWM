//! Blue light filter on X11: one `RandR` gamma upload per output.
//!
//! X11 exposes the gamma ramp through `RandR` `SetCrtcGamma`, so the filter is a real output
//! calibration: every pixel the server scans out is warmed. The schedule needs a wake when its
//! window boundary is crossed; the WM runtime asks [`flamewm_api::blue_light::refresh_delay`] for
//! that deadline, so an idle desktop with a schedule arms one timer instead of polling.
//!
//! The ramp maths is `flamewm_api::blue_light`; this module only decides *when* and *where* to
//! upload it.
//!
//! This module is the only owner of the crtc gamma. The colour filter `invert` and the blue light
//! warmth are combined into one ramp per upload, never written as two competing ramps. Of the
//! compositor filters, only `invert` has a gamma form: grayscale and colour-blind matrices mix
//! channels, which a per-channel ramp cannot express, and X11 has no colour pass in `render-x11`.
//! Precedent: the Wayland `colour_pass.rs` applies the same filter names as a matrix.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use flamewm_api::blue_light::{BlueLightConfig, LocalClock, resolve_at};
use x11rb::protocol::randr::ConnectionExt as RandrConnectionExt;
use x11rb::protocol::xproto::Window;
use x11rb::rust_connection::RustConnection;

/// What the last uploaded ramp covered, so an unchanged state never round-trips.
#[derive(Clone, Copy)]
struct Applied {
    intensity: u8,
    invert: bool,
    /// Revision of the per-output brightness levels the ramp was scaled with.
    gains: u64,
    /// Whether the ramp carries any per-output software gain (false for the identity ramp).
    scaled: bool,
}

impl Applied {
    /// True when a ramp already on the CRTCs is what `next` would upload.
    fn covers(self, next: Self) -> bool {
        self.intensity == next.intensity
            && self.invert == next.invert
            && self.gains == next.gains
            && self.scaled == next.scaled
    }
}

thread_local! {
    static APPLIED: RefCell<Option<Applied>> = const { RefCell::new(None) };
    /// Committed configuration, refreshed at the single settings sync point.
    static CONFIG: Cell<BlueLightConfig> = const { Cell::new(DEFAULTS) };
    /// Committed `colourFilter` is `invert`; refreshed at the same sync point.
    static INVERT: Cell<bool> = const { Cell::new(false) };
}

/// Records whether the committed colour filter inverts (called from the settings sync point).
pub(crate) fn set_invert(invert: bool) {
    INVERT.with(|slot| slot.set(invert));
}

/// The product defaults, restated as a `const` so the thread-local starts without a call.
const DEFAULTS: BlueLightConfig = BlueLightConfig {
    intensity: flamewm_api::blue_light::DEFAULT_INTENSITY,
    night_shift: false,
    schedule: false,
    start_minutes: flamewm_api::blue_light::DEFAULT_START_MINUTES,
    end_minutes: flamewm_api::blue_light::DEFAULT_END_MINUTES,
    sunset: false,
    location: None,
};

/// Records the committed filter configuration (called from the settings sync point).
pub(crate) fn set_config(config: BlueLightConfig) {
    CONFIG.with(|slot| slot.set(config));
}

/// The committed filter configuration.
pub(crate) fn config() -> BlueLightConfig {
    CONFIG.with(Cell::get)
}

/// The local clock reading the schedule resolves against: minute of day, day of year, UTC offset.
pub(crate) fn local_clock() -> LocalClock {
    use chrono::{Datelike, Local, Timelike};
    let now = Local::now();
    LocalClock {
        minutes: now.hour() * 60 + now.minute(),
        day_of_year: now.ordinal(),
        utc_offset_minutes: now.offset().local_minus_utc() / 60,
    }
}

/// Applies the filter for the current minute; returns whether a ramp was uploaded.
pub(crate) fn apply(
    conn: &RustConnection,
    root: Window,
    config: BlueLightConfig,
) -> Result<bool, x11rb::errors::ReplyError> {
    apply_at(conn, root, config, local_clock())
}

/// Applies the filter for `now`; the clock is injected so the schedule is testable.
///
/// This runs on every WM loop turn, so an unchanged intensity returns before any round trip: the
/// crtc walk happens only when the ramp must actually be uploaded.
pub(crate) fn apply_at(
    conn: &RustConnection,
    root: Window,
    config: BlueLightConfig,
    now: LocalClock,
) -> Result<bool, x11rb::errors::ReplyError> {
    let next = Applied {
        intensity: resolve_at(config, now).intensity,
        invert: INVERT.with(Cell::get),
        gains: crate::output_brightness::revision(),
        scaled: crate::output_brightness::any_dimmed(),
    };
    if APPLIED.with_borrow(|slot| slot.is_some_and(|applied| applied.covers(next))) {
        return Ok(false);
    }
    let crtcs = crtcs_for_root(conn, root)?;
    APPLIED.with_borrow_mut(|slot| *slot = Some(next));
    upload(conn, &crtcs, next);
    Ok(true)
}

/// Uploads one combined ramp to every crtc: invert and warmth are a single per-channel function, and
/// an output with a software brightness gain gets that gain scaled into the same ramp.
fn upload(conn: &RustConnection, crtcs: &[(u32, String)], state: Applied) {
    for (crtc, connector) in crtcs {
        let crtc = *crtc;
        let Ok(size) = gamma_size(conn, crtc) else {
            continue;
        };
        if size == 0 {
            // A virtual or nested server may report no ramp; the filter simply cannot apply there.
            continue;
        }
        let (red, green, blue) =
            flamewm_api::blue_light::gamma_ramp(size, state.intensity, state.invert);
        let gain = if state.scaled {
            crate::output_brightness::gain(connector)
        } else {
            100
        };
        let [red, green, blue] = if gain < 100 {
            let mut curves = [red, green, blue];
            flamewm_api::output_brightness::scale_curves(&mut curves, gain);
            curves
        } else {
            [red, green, blue]
        };
        let uploaded = conn
            .randr_set_crtc_gamma(crtc, &red, &green, &blue)
            .map_err(x11rb::errors::ReplyError::ConnectionError);
        let uploaded = uploaded.and_then(x11rb::cookie::VoidCookie::check);
        if let Err(error) = uploaded {
            // A read-only gamma is a property of the server, not a WM failure.
            eprintln!("flamewm: blue light filter not applied to crtc {crtc}: {error}");
        }
    }
}

/// Forgets the last upload so the next apply walks the crtcs again and re-uploads the same ramp.
///
/// Called when the output topology changed: the same intensity must reach the new crtc set, and the
/// cached crtc ids may no longer be valid. An idle build has no topology signal to hook, so the
/// forget is also what keeps a hotplug from leaving an unwarmed output.
pub(crate) fn invalidate() {
    APPLIED.with_borrow_mut(|slot| *slot = None);
}

/// Restores the identity ramp when dropped, but only if this process applied a non-identity ramp.
///
/// A session that never used the filter leaves any ramp another tool set alone. Held for the whole
/// X11 loop in `wm/event_loop.rs`, next to `zoom_transform::ResetOnExit`. A WM crash skips the drop,
/// so the last ramp stays until the next WM turn or the X server restarts.
pub(crate) struct GammaResetOnExit {
    conn: Rc<RustConnection>,
    root: Window,
}

impl GammaResetOnExit {
    pub(crate) fn new(conn: Rc<RustConnection>, root: Window) -> Self {
        Self { conn, root }
    }
}

impl Drop for GammaResetOnExit {
    fn drop(&mut self) {
        let applied = APPLIED.with_borrow(Clone::clone);
        if applied.is_none_or(|state| state.intensity == 0 && !state.invert && !state.scaled) {
            return;
        }
        invalidate();
        let identity = Applied {
            intensity: 0,
            invert: false,
            gains: 0,
            scaled: false,
        };
        if let Ok(crtcs) = crtcs_for_root(&self.conn, self.root) {
            upload(&self.conn, &crtcs, identity);
        }
    }
}

/// Entries in one crtc's gamma ramp, or 0 when the crtc has none.
fn gamma_size(conn: &RustConnection, crtc: u32) -> Result<usize, x11rb::errors::ReplyError> {
    Ok(usize::from(
        conn.randr_get_crtc_gamma_size(crtc)?.reply()?.size,
    ))
}

/// Crtcs currently scanning out on this screen, each with the name of the output it drives.
pub(crate) fn crtcs_for_root(
    conn: &RustConnection,
    root: Window,
) -> Result<Vec<(u32, String)>, x11rb::errors::ReplyError> {
    let resources = conn.randr_get_screen_resources_current(root)?.reply()?;
    let mut crtcs: Vec<(u32, String)> = Vec::with_capacity(resources.outputs.len());
    for output in resources.outputs {
        let Ok(info) = conn
            .randr_get_output_info(output, resources.config_timestamp)?
            .reply()
        else {
            continue;
        };
        if info.crtc != 0 && !crtcs.iter().any(|(crtc, _)| *crtc == info.crtc) {
            let name = String::from_utf8_lossy(&info.name).into_owned();
            crtcs.push((info.crtc, name));
        }
    }
    Ok(crtcs)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Production path on a live `RandR` server: `apply_at` uploads, the server's ramp is read back,
    /// and the guard restores identity. Opt-in, because it needs a `DISPLAY` with an active crtc
    /// (a private Xvfb with `xrandr --auto`): `cargo test -p flamewm-wm-x11 -- --ignored`.
    #[test]
    #[ignore = "needs DISPLAY with an active RandR crtc"]
    fn live_ramp_is_inverted_then_restored() {
        let (conn, screen) = x11rb::connect(None).expect("DISPLAY");
        let root = x11rb::connection::Connection::setup(&conn).roots[screen].root;
        let conn = Rc::new(conn);
        let crtc = crtcs_for_root(&conn, root)
            .expect("screen resources")
            .first()
            .map(|(crtc, _)| *crtc)
            .expect("an active crtc");
        let size = gamma_size(&conn, crtc).expect("gamma size");
        let read_back = || {
            let reply = conn
                .randr_get_crtc_gamma(crtc)
                .expect("request")
                .reply()
                .expect("reply");
            (reply.red, reply.blue)
        };
        let warm = BlueLightConfig {
            intensity: 100,
            night_shift: true,
            ..BlueLightConfig::default()
        };

        set_invert(true);
        assert!(apply_at(&conn, root, warm, LocalClock::at_minutes(12 * 60)).expect("apply"));
        let (red, blue) = read_back();
        let expected = flamewm_api::blue_light::gamma_ramp(size, 100, true);
        assert_eq!((red, blue), (expected.0, expected.2));

        let guard = GammaResetOnExit::new(Rc::clone(&conn), root);
        drop(guard);
        let (red, blue) = read_back();
        let identity = flamewm_api::blue_light::gamma_ramp(size, 0, false);
        assert_eq!((red, blue), (identity.0, identity.2));
        set_invert(false);
    }
}
