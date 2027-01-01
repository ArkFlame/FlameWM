use super::*;
use crate::dmabuf::ScanoutOutput;
use flamewm_wm_wayland::output_power::{Apply, Capability, HwWrite, PowerMode, PowerProperty};
use flamewm_wm_wayland::protocols::gamma_wire;
use smithay::backend::allocator::Modifier;
use smithay::reexports::drm::control::{AtomicCommitFlags, ResourceHandle, atomic, property};

use super::gamma::{
    BlueLightLut, BlueLightPath, ColorLut, decide_blue_light_path, gamma_lut_enabled,
    lut_write_due, pack_lut,
};
use flamewm_api::blue_light::gamma_ramp;
use flamewm_api::diag::Throttle;
use flamewm_api::output_brightness::scale_curves;

/// Power mechanism of one output, probed once when it comes up. The connector `DPMS` property is
/// preferred: it blanks the panel without touching the CRTC. `ACTIVE` on the CRTC is the fallback.
pub(super) fn power_capability(
    device: &DrmDevice,
    conn: connector::Handle,
    crtc: crtc::Handle,
) -> Capability {
    if find_property(device, conn, "DPMS").is_some() {
        Capability::ConnectorDpms
    } else if find_property(device, crtc, "ACTIVE").is_some() {
        Capability::CrtcActive
    } else {
        Capability::None
    }
}

/// Handle of the property called `wanted` on `handle`, or `None` when the object lacks it. The
/// power commit looks the handle up here as well, so both sides agree on the property.
pub(super) fn find_property<T: ResourceHandle>(
    device: &DrmDevice,
    handle: T,
    wanted: &str,
) -> Option<property::Handle> {
    property_and_value(device, handle, wanted).map(|(prop, _)| prop)
}

/// Power property handles of one output, looked up once when it is scanned (V16-063 item 9). A `None`
/// makes that write fall back to the per-write lookup, so an empty cache is never a missing property.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct PowerProps {
    /// Connector `DPMS`.
    dpms: Option<property::Handle>,
    /// CRTC `ACTIVE`.
    active: Option<property::Handle>,
    /// CRTC `MODE_ID`; only its current value is read per write.
    mode_id: Option<property::Handle>,
}

/// Looks up the power handles of a freshly scanned output.
pub(super) fn scan_power_props(
    device: &DrmDevice,
    conn: connector::Handle,
    crtc: crtc::Handle,
) -> PowerProps {
    PowerProps {
        dpms: find_property(device, conn, "DPMS"),
        active: find_property(device, crtc, "ACTIVE"),
        mode_id: find_property(device, crtc, "MODE_ID"),
    }
}

/// CRTC `GAMMA_LUT` handle and `GAMMA_LUT_SIZE` value, looked up once per scan (V16-121 stage 2).
/// Empty when the path is off (`FLAMEWM_GAMMA_LUT=0`) or the CRTC lacks either property, so
/// no output can reach the hardware table by accident.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct GammaProps {
    /// CRTC `GAMMA_LUT`; `None` when the CRTC has no hardware table.
    lut: Option<property::Handle>,
    /// CRTC `GAMMA_LUT_SIZE` entries; a table is only sent when it matches this exactly.
    size: u32,
}

/// Table lengths `create_lut_blob` can build a blob for. Keep in step with its match arms.
const LUT_BLOB_LENGTHS: [usize; 8] = [256, 512, 1024, 1025, 2048, 4096, 4097, 262_145];

impl GammaProps {
    /// Entries of the hardware table when this CRTC has one the blob path can carry, else `None`. This
    /// is the size a wlr-gamma-control object advertises; any other size is refused up front.
    pub(super) fn table_len(self) -> Option<usize> {
        let len = self.size as usize;
        (self.lut.is_some() && LUT_BLOB_LENGTHS.contains(&len)).then_some(len)
    }
}

/// Looks up the hardware gamma handles of a freshly scanned CRTC.
pub(super) fn scan_gamma_props(device: &DrmDevice, crtc: crtc::Handle) -> GammaProps {
    if !gamma_lut_enabled() {
        return GammaProps::default();
    }
    let lut = find_property(device, crtc, "GAMMA_LUT");
    let size = property_and_value(device, crtc, "GAMMA_LUT_SIZE")
        .and_then(|(_, value)| u32::try_from(value).ok())
        .unwrap_or(0);
    GammaProps {
        lut,
        size: if lut.is_some() { size } else { 0 },
    }
}

/// Current raw value of the property `prop` on `handle`, read from one property listing.
fn property_value<T: ResourceHandle>(
    device: &DrmDevice,
    handle: T,
    prop: property::Handle,
) -> Option<u64> {
    let props = device.get_properties(handle).ok()?;
    let (handles, values) = props.as_props_and_values();
    handles
        .iter()
        .zip(values.iter())
        .find_map(|(id, value)| (*id == prop).then_some(*value))
}

/// Handle and current raw value of the property `wanted` on `handle`.
fn property_and_value<T: ResourceHandle>(
    device: &DrmDevice,
    handle: T,
    wanted: &str,
) -> Option<(property::Handle, u64)> {
    let props = device.get_properties(handle).ok()?;
    let (handles, values) = props.as_props_and_values();
    handles.iter().zip(values.iter()).find_map(|(prop, value)| {
        let info = device.get_property(*prop).ok()?;
        (info.name().to_str().ok()? == wanted).then_some((*prop, *value))
    })
}

/// The connector's EDID monitor range in whole Hz, from its `EDID` blob. A missing property, an empty
/// blob, a read error or a panel without a range descriptor all give `None`, so VRR keeps its fallback.
pub(super) fn connector_edid_hz(device: &DrmDevice, conn: connector::Handle) -> Option<(u32, u32)> {
    let (_, blob) = property_and_value(device, conn, "EDID")?;
    if blob == 0 {
        return None;
    }
    // The parsed range is reused while the connector still reports the same EDID blob id.
    // A replug or a new EDID gives a new blob id, so the stale entry is never reused.
    let cached = EDID_RANGE_CACHE.with(|cache| {
        cache
            .borrow()
            .get(&u32::from(conn))
            .and_then(|(cached_blob, range)| (*cached_blob == blob).then_some(*range))
    });
    if let Some(range) = cached {
        return range;
    }
    let bytes = device.get_property_blob(blob).ok()?;
    let range = super::edid::vertical_range_hz(&bytes).ok().flatten();
    EDID_RANGE_CACHE.with(|cache| {
        cache.borrow_mut().insert(u32::from(conn), (blob, range));
    });
    range
}

type EdidRangeEntry = (u64, Option<(u32, u32)>);

thread_local! {
    /// Parsed EDID range per connector, with the EDID blob id it came from. Bounded by the
    /// connector count, since each connector handle holds one entry.
    static EDID_RANGE_CACHE: std::cell::RefCell<std::collections::HashMap<u32, EdidRangeEntry>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Writes one power change to `out` as an atomic commit. Returns whether the kernel accepted it.
///
/// `ConnectorDpms` writes the raw DPMS value and needs no modeset. The `CrtcActive` fallback
/// writes `ACTIVE` with the CRTC's current `MODE_ID` blob and `ALLOW_MODESET`. Both writes go
/// behind the surface's GBM compositor, which keeps its own view of the CRTC.
fn power_commit(device: &DrmDevice, out: &OutputSurface, write: HwWrite) -> bool {
    let mut req = atomic::AtomicModeReq::new();
    let flags = match write.property {
        PowerProperty::ConnectorDpms => {
            let cached = out.power_props.dpms;
            let Some(prop) = cached.or_else(|| find_property(device, out.connector, "DPMS")) else {
                return false;
            };
            req.add_property(
                out.connector,
                prop,
                property::Value::UnsignedRange(write.value),
            );
            AtomicCommitFlags::empty()
        }
        PowerProperty::CrtcActive => {
            let cached = out.power_props.active;
            let Some(active) = cached.or_else(|| find_property(device, out.crtc, "ACTIVE")) else {
                return false;
            };
            let mode = match out.power_props.mode_id {
                Some(prop) => property_value(device, out.crtc, prop).map(|value| (prop, value)),
                None => property_and_value(device, out.crtc, "MODE_ID"),
            };
            let Some((mode_id, mode_blob)) = mode else {
                return false;
            };
            req.add_property(out.crtc, active, property::Value::Boolean(write.value != 0));
            req.add_property(out.crtc, mode_id, property::Value::Blob(mode_blob));
            AtomicCommitFlags::ALLOW_MODESET
        }
    };
    device.atomic_commit(flags, req).is_ok()
}

/// Creates a kernel blob holding `entries` as an array of `drm_color_lut`. drm-rs 0.14 only takes
/// sized types for `create_property_blob`, so each supported table length has its own arm. The
/// kernel needs the blob to match `GAMMA_LUT_SIZE` exactly, so other lengths return `None`.
fn create_lut_blob(device: &DrmDevice, entries: &[ColorLut]) -> Option<u64> {
    fn blob<const N: usize>(device: &DrmDevice, entries: &[ColorLut]) -> Option<u64> {
        let fixed: &[ColorLut; N] = entries.try_into().ok()?;
        match device.create_property_blob(fixed).ok()? {
            property::Value::Blob(id) => Some(id),
            _ => None,
        }
    }
    match entries.len() {
        256 => blob::<256>(device, entries),
        512 => blob::<512>(device, entries),
        1024 => blob::<1024>(device, entries),
        1025 => blob::<1025>(device, entries),
        2048 => blob::<2048>(device, entries),
        4096 => blob::<4096>(device, entries),
        4097 => blob::<4097>(device, entries),
        // i915 multi-segment gamma (Tiger Lake and newer).
        262_145 => blob::<262_145>(device, entries),
        _ => None,
    }
}

/// Writes the hardware gamma table of one CRTC (V16-121 stage 2). `lut: None` clears it with
/// blob 0. A `TEST_ONLY` commit runs first; only if it passes is the real commit sent,
/// with no `ALLOW_MODESET`. The commit blocks: a pending non-blocking one would make the next
/// page flip fail with EBUSY. The blob is destroyed after either commit: the kernel keeps its own
/// reference once the state is checked, and a failure never leaves a blob behind. Returns the
/// failing step as a reason string.
pub(super) fn gamma_commit(
    device: &DrmDevice,
    crtc: crtc::Handle,
    props: GammaProps,
    lut: Option<&[Vec<u16>; 3]>,
) -> Result<(), &'static str> {
    if !gamma_lut_enabled() {
        return Err("disabled");
    }
    let prop = props.lut.ok_or("no-gamma-lut-property")?;
    let (blob_id, owned) = match lut {
        None => (0, None),
        Some(curves) => {
            if props.size < 2 {
                return Err("gamma-lut-size");
            }
            let entries = pack_lut(curves).ok_or("lut-shape")?;
            if entries.len() != props.size as usize {
                return Err("lut-size-mismatch");
            }
            let id = create_lut_blob(device, &entries).ok_or("blob")?;
            (id, Some(id))
        }
    };
    let request = || {
        let mut req = atomic::AtomicModeReq::new();
        req.add_property(crtc, prop, property::Value::Blob(blob_id));
        req
    };
    let result = device
        .atomic_commit(AtomicCommitFlags::TEST_ONLY, request())
        .map_err(|_| "test-only")
        .and_then(|()| {
            device
                .atomic_commit(AtomicCommitFlags::empty(), request())
                .map_err(|_| "commit")
        });
    if let Some(id) = owned {
        let _ = device.destroy_property_blob(id);
    }
    result
}

/// Settles one output's blue-light path for this paint (V16-121 stage 3). The table is written only
/// when the intensity or the brightness gain changes. The curve is the X11 one (`gamma_ramp`), so both
/// sessions warm the same way and black stays black. The brightness gain scales that curve after the
/// warmth, so the two compose. A failed write is logged with its step and remembered: the output then
/// takes the veil and the table is cleared back to identity, best effort, so a stale tint is never
/// left behind.
pub(super) fn sync_blue_light(
    device: &DrmDevice,
    crtc: crtc::Handle,
    gamma: GammaProps,
    lut: &mut BlueLightLut,
    intensity: u8,
    gain: u8,
) -> BlueLightPath {
    let has_props = gamma.lut.is_some() && gamma.size >= 2;
    if decide_blue_light_path(gamma_lut_enabled(), has_props, lut.failed) == BlueLightPath::Lut
        && lut_write_due(*lut, intensity, gain)
    {
        // Identity (no warmth, full brightness) is the reset: clear the table rather than write a ramp.
        let curves = (intensity > 0 || gain < 100).then(|| {
            let (red, green, blue) = gamma_ramp(gamma.size as usize, intensity, false);
            let mut curves = [red, green, blue];
            scale_curves(&mut curves, gain);
            curves
        });
        match gamma_commit(device, crtc, gamma, curves.as_ref()) {
            Ok(()) => {
                lut.applied = Some(intensity);
                if lut.gain != gain {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: gamma brightness on crtc {crtc:?} now {gain}%",
                    );
                }
                lut.gain = gain;
            }
            Err(step) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: blue light LUT not applied to crtc {crtc:?} (step {step}); \
                     using the veil on this output",
                );
                lut.failed = true;
                lut.applied = None;
                let _ = gamma_commit(device, crtc, gamma, None);
            }
        }
    }
    decide_blue_light_path(gamma_lut_enabled(), has_props, lut.failed)
}

/// Settles the wlr-gamma-control ramps for this paint, before the built-in pass (V16-121 stage 4). A
/// held output carries its client's ramp in the CRTC table: it is written when the ramp changes, and
/// again after a resume or DRM rebuild (both clear `external_applied`). A refused write sends `failed`
/// to the control and returns the output to the built-in table. A released output is cleared here, so
/// the built-in pass writes its own curve. Commits happen on change only, never per frame.
pub(super) fn settle_external_ramps(
    device: &DrmDevice,
    surfaces: &mut [OutputSurface],
    state: &mut State,
) {
    let changed = state.gamma.take_changed();
    let display = state.display.clone();
    for out in surfaces.iter_mut() {
        let name = out.output.name();
        let wanted = state.gamma.holds_output(&name) && state.gamma.ramp(&name).is_some();
        if !wanted {
            if out.external_applied {
                release_external(device, out);
            }
            continue;
        }
        let edited = changed.iter().any(|c| c == &name);
        if out.external_applied && !edited {
            continue;
        }
        let Some(ramp) = state.gamma.ramp(&name) else {
            continue;
        };
        let curves = [ramp.red.clone(), ramp.green.clone(), ramp.blue.clone()];
        match gamma_commit(device, out.crtc, out.gamma, Some(&curves)) {
            Ok(()) => out.external_applied = true,
            Err(step) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: control ramp not applied to crtc {:?} (step {step}); \
                     the output returns to the built-in table",
                    out.crtc,
                );
                state.gamma.forget_ramp(&name);
                gamma_wire::output_refused(state, &display, &name);
                release_external(device, out);
            }
        }
    }
}

/// Clears a table this module wrote and marks the built-in baseline unknown, so the next built-in pass
/// writes its own curve (or identity) instead of trusting a table that is no longer there.
fn release_external(device: &DrmDevice, out: &mut OutputSurface) {
    out.external_applied = false;
    out.blue_light.applied = None;
    if let Err(step) = gamma_commit(device, out.crtc, out.gamma, None) {
        flamewm_api::diag_eprintln!("flamewm-wayland: gamma reset failed at {step}");
    }
}

/// Whether power writes may touch the device now. False while the seat is paused or the session
/// is not active (VT switched away): the CRTC then belongs to another session.
pub(super) const fn power_writes_allowed(paused: bool, session_active: bool) -> bool {
    !paused && session_active
}

impl State {
    /// Input arrived: wake idle-off outputs, restart the idle clock and re-arm auto-lock for the next
    /// idle episode. Called for every input event, so the timer is armed lazily and is not re-inserted
    /// per event.
    pub(crate) fn on_input_for_power(&mut self) {
        self.idle_last_input = std::time::Instant::now();
        // A latched or retrying auto-lock leaves the armed timer at a later deadline (display-off
        // only, or the retry check). Re-arming keeps that deadline, so the next auto-lock after an
        // unlock would wait for it. Reschedule once, when the latch or retry actually clears.
        let relock_pending = self.idle_lock_latched || self.idle_lock_retry_at.is_some();
        self.idle_lock_latched = false;
        self.idle_lock_retry_at = None;
        let woke = self.output_power.input_activity();
        if !woke.is_empty() {
            self.output_power.enqueue(woke);
            self.request_redraw();
        }
        // A client killed while inhibiting never sends `destroy`, so smithay never calls
        // `uninhibit`: re-check liveness on input, the only moment the screen could blank.
        if self.output_power.idle_inhibited() {
            self.publish_idle_inhibition();
        }
        if relock_pending {
            crate::idle_notify::reschedule_idle_timer(self);
        } else {
            self.arm_idle_timer();
        }
    }

    /// Starts the idle timer for the nearest pending display-off or auto-lock deadline. Calls after
    /// commits preserve its deadline. See `idle_notify::arm`.
    pub(crate) fn arm_idle_timer(&mut self) {
        crate::idle_notify::arm(self);
    }
}

/// Drains the power registry's queued commits, writes each to its surface, and reports the outcome.
///
/// `finish_apply` may queue a follow-up (the target moved while the commit was in flight), so the
/// loop runs until nothing is pending. Each outcome goes to the wlr protocol objects: `mode` on
/// success, `failed` otherwise. Called at the top of `Drm::paint`.
///
/// A DPMS wake while the session is locked is held so the panel never lights up showing the desktop
/// it went dark with. `covered: None` (input, top of paint) holds it. `Some(crtcs)` (after the paint's
/// draw pass) commits it once the lock cover is in KMS on that CRTC; see [`lock_wake_may_commit`].
pub(super) fn commit_power(drm: &mut Drm, state: &mut State, covered: Option<&[u32]>) {
    // Paused or inactive: the DRM writes would hit a device we do not own. Requests stay queued
    // and run on the first paint after resume, so nothing is failed or lost.
    if !power_writes_allowed(drm.paused, drm.session.is_active()) {
        return;
    }
    // Held applies leave the queue for the drain, so the loop cannot take them again.
    let mut held = Vec::new();
    loop {
        let batch = state.output_power.take_pending();
        if batch.is_empty() {
            break;
        }
        for apply in batch {
            if !lock_wake_may_commit(drm, state, &apply, covered) {
                held.push(apply);
                continue;
            }
            // DPMS 0 is On; ACTIVE 1 is On.
            let wake = match apply.write.property {
                PowerProperty::ConnectorDpms => apply.write.value == 0,
                PowerProperty::CrtcActive => apply.write.value != 0,
            };
            let ok = match drm
                .surfaces
                .iter_mut()
                .find(|out| out.output.name() == apply.output)
            {
                Some(out) => {
                    let ok = power_commit(&drm.device, out, apply.write);
                    // The wake wrote the CRTC behind the GBM compositor, so its view is stale (V16-063
                    // item 8). Re-read it only with no flip in flight: the re-read would race the kernel's
                    // pending commit. `reset_state` touches only the surface state and sets `reset_pending`,
                    // so a frame queued on the compositor is kept and the next paint re-commits it.
                    if ok
                        && wake
                        && out.flips.is_empty()
                        && let Err(error) = out.compositor.reset_state()
                    {
                        flamewm_api::diag_eprintln!(
                            "flamewm-wayland: power wake reset failed on {}: {error}",
                            out.output.name()
                        );
                    }
                    ok
                }
                None => false,
            };
            if let Ok(next) = state
                .output_power
                .finish_apply(&apply.output, apply.mode, ok)
            {
                state.output_power.enqueue(next);
            }
            if ok {
                state
                    .output_power_objects
                    .announce(&apply.output, apply.mode);
            } else {
                state.output_power_objects.fail(&apply.output);
            }
        }
    }
    if !held.is_empty() {
        state.output_power.enqueue(held);
    }
    // A failed transition restores its prior registry state. Re-arm here so a failed
    // wake/off does not leave an otherwise-idle output waiting for unrelated input.
    state.arm_idle_timer();
}

/// Whether the paint must draw `name` while it is dark: its DPMS wake is held for the lock (see
/// [`commit_power`]), so the lock cover has to reach the scanout before the panel lights up.
pub(super) fn lock_wake_held(state: &State, name: &str) -> bool {
    state.session_locked
        && state.output_power.applied_mode(name) == Some(PowerMode::Off)
        && state.output_power.target_mode(name) == Some(PowerMode::On)
}

/// Whether `apply` may be written now. Only a DPMS wake of a locked session waits, and only while its
/// output is still meant to be on (a moved target commits at once). Before the draw (`covered: None`)
/// it waits. After the draw it goes when the lock cover flip is queued on its CRTC, or when nothing is
/// in flight there: drawing failed, and the wake must land rather than leave the panel dark.
fn lock_wake_may_commit(drm: &Drm, state: &State, apply: &Apply, covered: Option<&[u32]>) -> bool {
    let holds_for_lock = state.session_locked
        && apply.mode == PowerMode::On
        && apply.write.property == PowerProperty::ConnectorDpms
        && state.output_power.target_mode(&apply.output) == Some(PowerMode::On);
    if !holds_for_lock {
        return true;
    }
    match drm
        .surfaces
        .iter()
        .find(|out| out.output.name() == apply.output)
    {
        None => true,
        Some(out) => match covered {
            None => false,
            Some(crtcs) => crtcs.contains(&u32::from(out.crtc)) || !out.frames.queued,
        },
    }
}

/// Reports one connector that was left out, as `stage=outputs status=skip detail=<connector> <why>`.
///
/// A connector that cannot be set up never aborts the session: it is skipped here and the remaining
/// connectors still come up.
pub(super) fn skip_connector(device: &DrmDevice, conn: connector::Handle, reason: &str) {
    let name = match device.get_connector(conn, false) {
        Ok(info) => format!("{}-{}", info.interface().as_str(), info.interface_id()),
        Err(_) => "unknown".to_owned(),
    };
    stage_line(
        Stage::Outputs,
        StageStatus::Skip,
        &format!("{name} {reason}"),
    );
}

/// Adds connectors that became connected and drops outputs whose connector went away.
///
/// Returns an error only for a device-level failure (the connector list cannot be read at all). A
/// single connector that fails to come up is logged with `status=skip` and skipped; startup decides
/// with `state::scan_failed` whether nothing at all came up.
pub(super) fn scan_connectors(d: &mut Drm, state: &mut State) -> Result<(), Box<dyn Error>> {
    let resources = d.device.resource_handles()?;

    let mut index = 0;
    while index < d.surfaces.len() {
        let connector = d.surfaces[index].connector;
        let present = connector_present(
            d.device
                .get_connector(connector, false)
                .map(|info| info.state()),
        );
        if present {
            // A connector that stays connected can still change: a new EDID or a mode set that
            // dropped the stored mode. Reconcile it in place instead of waiting for a replug.
            reconcile_present_output(d, state, index);
            index += 1;
            continue;
        }
        let mut gone = d.surfaces.remove(index);
        // Cancel the stall and refresh timers with the surface: they hold its CRTC and generation,
        // and would otherwise fire against a replugged output on the same CRTC.
        d.cancel_surface_timers(&mut gone);
        sync_pointer_layout(d, state);
        // A wl_output removed mid-lock takes its lock surface and cover entry with it.
        state.forget_lock_output(&gone.output.name());
        crate::dmabuf::disconnect_output_name(&gone.output.name());
        // A real unplug forgets the output's power state; a re-plug starts on again.
        state.output_power_objects.forget(&gone.output.name());
        state.output_power.disconnect(&gone.output.name());
        // A vanished output takes its wlr-gamma-control object (sent `failed`) and its ramp with it.
        let gone_name = gone.output.name();
        let display = state.display.clone();
        gamma_wire::output_removed(state, &display, &gone_name);
        state.gamma.forget_output(&gone_name);
        // A replugged monitor may come back on another DDC bus: resolve it again on its next paint.
        state.output_brightness.forget(&gone.output.name());
        if let Some(global) = gone.global {
            state.display.remove_global::<State>(global);
        }
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: output {} disconnected",
            gone.output.name()
        );
    }

    // Pass 1 reads each new connector and picks its mode; pass 2 gives all of them their CRTCs at once.
    let mut pending: Vec<PendingConnector> = Vec::new();
    for &conn in resources.connectors() {
        if d.surfaces.iter().any(|out| out.connector == conn) {
            continue;
        }
        // A forced probe reads EDID and can stall for seconds on a flaky external connector, which
        // delays the panel behind it. The cached state is enough unless it reports a connected
        // connector with no modes.
        let mut info = match d.device.get_connector(conn, false) {
            Ok(info) => info,
            Err(error) => {
                skip_connector(&d.device, conn, &format!("read {error}"));
                continue;
            }
        };
        if info.state() == connector::State::Connected && info.modes().is_empty() {
            match d.device.get_connector(conn, true) {
                Ok(forced) => info = forced,
                Err(error) => {
                    skip_connector(&d.device, conn, &format!("read {error}"));
                    continue;
                }
            }
        }
        if info.state() != connector::State::Connected {
            continue;
        }
        // Preferred resolution at its highest refresh rate; see `output_layout::select_mode`.
        let candidates: Vec<ModeCandidate> = info
            .modes()
            .iter()
            .map(|mode| ModeCandidate {
                width: i32::from(mode.size().0),
                height: i32::from(mode.size().1),
                refresh_mhz: i32::try_from(mode.vrefresh()).unwrap_or(60) * 1000,
                preferred: mode.mode_type().contains(ModeTypeFlags::PREFERRED),
            })
            .collect();
        // `get` instead of indexing: a chooser that ever answers outside its candidates skips this
        // connector rather than aborting the whole session (release builds are panic=abort).
        // The chosen mode first, then lower ones the kernel may accept when it rejects this one.
        let modes: Vec<DrmMode> = select_mode(&candidates)
            .map(|index| mode_attempt_order(&candidates, index))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|index| info.modes().get(index).copied())
            .collect();
        if modes.is_empty() {
            skip_connector(&d.device, conn, "no-mode");
            continue;
        }
        pending.push(PendingConnector { conn, info, modes });
    }

    // The first output built becomes `State::output`, which sits at (0, 0) with every other output
    // at non-negative coordinates, so the leftmost (then topmost) saved output is built first. The
    // user's primary is only remembered: it may sit anywhere.
    // Greeter mode lays outputs out without the signed-in user's saved display arrangement.
    let store = if crate::greeter::is_active() {
        flamewm_session_core::display_layout::LayoutStore::default()
    } else {
        flamewm_session_core::display_layout::load_store()
    };
    let connector_name = |item: &PendingConnector| {
        crate::backend::drm_output_name(item.info.interface().as_str(), item.info.interface_id())
    };
    let mut connected: Vec<String> = d.surfaces.iter().map(|out| out.output.name()).collect();
    connected.extend(pending.iter().map(connector_name));
    let connected_refs: Vec<&str> = connected.iter().map(String::as_str).collect();
    state.preferred_primary = connected_refs
        .iter()
        .find(|name| {
            saved_placement(&store.layouts, &connected_refs, name)
                .is_some_and(|placement| placement.primary)
        })
        .map(|name| (*name).to_owned());
    pending.sort_by_key(|item| {
        saved_placement(&store.layouts, &connected_refs, &connector_name(item))
            .and_then(|placement| placement.position)
            .map_or((true, 0, 0), |(x, y)| (false, x, y))
    });
    let added = !pending.is_empty();

    // Pass 2 (P5): one CRTC per connector, chosen over the whole batch, so a connector that shares its
    // only CRTC with an earlier one does not leave a later one with nothing.
    let used: Vec<crtc::Handle> = d.surfaces.iter().map(|out| out.crtc).collect();
    let options: Vec<Vec<crtc::Handle>> = pending
        .iter()
        .map(|item| crtc_options(&d.device, &resources, &item.info))
        .collect();
    let assigned = assign_crtcs(&options, &used);
    for (PendingConnector { conn, info, modes }, crtc) in pending.into_iter().zip(assigned) {
        let Some(crtc) = crtc else {
            skip_connector(&d.device, conn, "no-crtc");
            continue;
        };
        let mut modes = modes.into_iter();
        let Some(mut mode) = modes.next() else {
            skip_connector(&d.device, conn, "no-mode");
            continue;
        };
        // Two attempts for the chosen mode, like anvil: a KMS state left behind by whoever owned this
        // connector before us is the usual reason a surface cannot be created, and one
        // `DrmDevice::reset_state` clears it. When the retry fails too, the connector falls back to the
        // next lower mode, which gets one attempt after the same reset (the reset is what makes it
        // fresh). A connector that runs out of modes is skipped, never fatal.
        let name = crate::backend::drm_output_name(info.interface().as_str(), info.interface_id());
        let saved_position = saved_placement(&store.layouts, &connected_refs, &name)
            .and_then(|placement| placement.position);
        let mut attempt = 0;
        loop {
            match build_output(d, state, conn, crtc, mode, &info, saved_position) {
                Ok(out) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: output {} {}x{}",
                        out.output.name(),
                        i32::from(mode.size().0),
                        i32::from(mode.size().1)
                    );
                    // An output connected while the session is locked starts uncovered until its
                    // own lock surface arrives (`LockCover::output_added`).
                    if state.session_locked {
                        state.lock_cover.output_added(&out.output.name());
                    }
                    state
                        .output_power
                        .register(&out.output.name(), power_capability(&d.device, conn, crtc));
                    state.init_output_power_global();
                    // A freshly added output starts its own retry debt generation, so its first
                    // paint may spend an idle fallback if its timer insert fails. An add-only
                    // hotplug has no teardown funnel to clear a flag spent on pre-existing debt;
                    // clearing it here bounds the cost to one extra idle paint for that debt.
                    reset_retry_idle_fallback();
                    state
                        .gamma
                        .set_table(&out.output.name(), out.gamma.table_len());
                    d.surfaces.push(out);
                    sync_pointer_layout(d, state);
                    break;
                }
                Err(error) => {
                    // The atomic interface was rejected on every rung. A device reset does not change
                    // that, so the signal goes up unchanged and `init` decides on the legacy retry.
                    if error.downcast_ref::<LegacyRetryRequired>().is_some() {
                        let live_names: Vec<String> =
                            d.surfaces.iter().map(|out| out.output.name()).collect();
                        reset_fullscreen_on_gone_outputs(state, &live_names);
                        return Err(error);
                    }
                    if attempt > 0 {
                        let Some(next) = modes.next() else {
                            skip_connector(&d.device, conn, &format!("setup {error}"));
                            break;
                        };
                        flamewm_api::diag_eprintln!(
                            "flamewm-wayland: output {} mode {}x{}@{} rejected, trying {}x{}@{}",
                            info.interface_id(),
                            i32::from(mode.size().0),
                            i32::from(mode.size().1),
                            mode.vrefresh(),
                            i32::from(next.size().0),
                            i32::from(next.size().1),
                            next.vrefresh()
                        );
                        mode = next;
                        attempt = 0;
                    }
                    attempt += 1;
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: output setup retry detail={error}"
                    );
                    // Held frames of the outputs already up die with the device reset below.
                    d.cancel_all_fence_watches();
                    if let Err(error) = d.device.reset_state() {
                        skip_connector(&d.device, conn, &format!("reset {error}"));
                        break;
                    }
                    // A device reset disables every connector and plane, so the outputs that are
                    // already up have to be painted again in full.
                    for out in &mut d.surfaces {
                        out.frames.wake(&mut out.flips);
                        if let Err(error) = out.compositor.reset_state() {
                            flamewm_api::diag_eprintln!(
                                "flamewm-wayland: reset failed on {}: {error}",
                                out.output.name()
                            );
                        }
                    }
                }
            }
        }
    }
    // Added and removed connectors are final now: leave fullscreen on every output that is gone,
    // whether it left in this scan (hotplug) or in the rebuild that called us.
    let live_names: Vec<String> = d.surfaces.iter().map(|out| out.output.name()).collect();
    reset_fullscreen_on_gone_outputs(state, &live_names);
    // `build_output` took each saved position as is; a changed scale or a screen saved left of the
    // anchor needs the shared placement.
    if added && d.surfaces.len() > 1 {
        reflow_after_scale_change(d, state);
    }
    Ok(())
}

/// Converts a kernel mode to the smithay [`Mode`] an `Output` advertises: physical pixels and
/// millihertz refresh.
pub(super) fn presentation_mode(mode: DrmMode) -> Mode {
    let (width, height) = mode.size();
    Mode {
        size: (i32::from(width), i32::from(height)).into(),
        refresh: i32::try_from(mode.vrefresh()).unwrap_or(60) * 1000,
    }
}

/// Reconciles a still-connected connector whose EDID or mode set changed.
///
/// The stored output mode is kept when the connector still offers it: a mode that fell back after
/// the kernel rejected the preferred one must not be retried on every hotplug settle. A changed
/// EDID blob or a stored mode that disappeared triggers a fresh selection, staged on the compositor
/// first so a rejected mode leaves the old geometry untouched. `use_mode` is smithay's `TEST_ONLY`
/// probe; the next paint commits it.
/// At most one "mode reconcile rejected" line per interval, device-wide; see `reconcile_present_output`.
static MODE_REJECT_LOG: Throttle = Throttle::new(Duration::from_secs(10));

fn reconcile_present_output(d: &mut Drm, state: &mut State, index: usize) {
    let connector = d.surfaces[index].connector;
    let Ok(info) = d.device.get_connector(connector, false) else {
        return;
    };
    if info.state() != connector::State::Connected {
        return;
    }
    let edid = property_and_value(&d.device, connector, "EDID").map_or(0, |(_, blob)| blob);
    let edid_changed = edid != d.surfaces[index].edid_blob;
    let stored = d.surfaces[index].output.current_mode();
    let stored_supported = stored.is_some_and(|mode| {
        info.modes().iter().any(|candidate| {
            let (width, height) = candidate.size();
            i32::from(width) == mode.size.w
                && i32::from(height) == mode.size.h
                && i32::try_from(candidate.vrefresh()).unwrap_or(60) * 1000 == mode.refresh
        })
    });
    if !edid_changed && stored_supported {
        return;
    }
    let candidates: Vec<ModeCandidate> = info
        .modes()
        .iter()
        .map(|mode| ModeCandidate {
            width: i32::from(mode.size().0),
            height: i32::from(mode.size().1),
            refresh_mhz: i32::try_from(mode.vrefresh()).unwrap_or(60) * 1000,
            preferred: mode.mode_type().contains(ModeTypeFlags::PREFERRED),
        })
        .collect();
    let Some(chosen) = select_mode(&candidates) else {
        return;
    };
    let order = mode_attempt_order(&candidates, chosen);
    let mut accepted = None;
    for candidate in order {
        let Some(drm_mode) = info.modes().get(candidate).copied() else {
            continue;
        };
        if d.surfaces[index].compositor.use_mode(drm_mode).is_ok() {
            accepted = Some(drm_mode);
            break;
        }
    }
    let Some(drm_mode) = accepted else {
        // Every scan retries the probes, and while the seat is away each one fails with EACCES. The
        // log is throttled so a paused device logs once per interval, not once per scan.
        if let Some(skipped) = MODE_REJECT_LOG.admit(Instant::now()) {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: output {} mode reconcile rejected (suppressed {skipped})",
                d.surfaces[index].output.name()
            );
        }
        return;
    };
    d.surfaces[index].edid_blob = edid;
    d.surfaces[index].edid_hz = connector_edid_hz(&d.device, connector);
    let mode = presentation_mode(drm_mode);
    d.surfaces[index].output.set_preferred(mode);
    apply_mode_geometry(d, state, index, mode);
}

/// Applies an accepted in-place mode change to the `Output` and every `State` geometry row derived
/// from it. The caller staged the mode on the compositor already; this is the minimal subset of
/// [`build_output`]'s existing-output path plus the layout reflow a re-add gets from the scan.
pub(super) fn apply_mode_geometry(d: &Drm, state: &mut State, index: usize, mode: Mode) {
    let Some(out) = d.surfaces.get(index) else {
        return;
    };
    out.output
        .change_current_state(Some(mode), None, None, None);
    if out.output.name() == state.output.name() {
        let scale = out.output.current_scale().fractional_scale();
        let (width, height) =
            crate::output_layout::logical_size_at_scale((mode.size.w, mode.size.h), scale);
        state.output_size = Size::from((width, height));
    }
    // Rebuilds the layout/scales/pointer rows from the updated modes and bumps the stamp once.
    sync_pointer_layout(d, state);
    // A lock surface keeps the size it was configured with; tell the locker about the new mode.
    state.resize_lock_surfaces();
    // A secondary output's size is not part of the arrange gate, so its layer maps (panels and
    // their exclusive zones) would keep the old mode's geometry until a layer commit.
    state.mark_layer_layout_dirty();
    state.reflow_if_work_area_changed();
    state.request_full_redraw();
}

/// True when the DRM driver identifies as NVIDIA; anvil disables overlay planes for that driver
/// because using them breaks the atomic commit and the first frame never reaches the panel.
pub(super) fn is_nvidia(device: &DrmDevice) -> bool {
    device.get_driver().is_ok_and(|driver| {
        mentions_nvidia(&driver.name().to_string_lossy())
            || mentions_nvidia(&driver.description().to_string_lossy())
    })
}

/// Case-insensitive `nvidia` match, so the common ASCII driver strings are compared where they
/// are instead of being lowercased into fresh `String`s; non-ASCII keeps the Unicode lowering.
fn mentions_nvidia(text: &str) -> bool {
    if text.is_ascii() {
        text.as_bytes()
            .windows("nvidia".len())
            .any(|window| window.eq_ignore_ascii_case(b"nvidia"))
    } else {
        text.to_lowercase().contains("nvidia")
    }
}

/// A connector that passed its checks and waits for a CRTC in [`scan_connectors`].
struct PendingConnector {
    conn: connector::Handle,
    info: connector::Info,
    /// The chosen mode first, then the lower fallbacks in the order they are tried.
    modes: Vec<DrmMode>,
}

/// How many lower modes a connector falls back to after the kernel rejects its chosen one.
const MODE_FALLBACKS: usize = 3;

/// The mode indices a connector tries, in order: `chosen` first, then up to [`MODE_FALLBACKS`] modes
/// that are strictly lower (smaller area, or the same area at a lower refresh). Lower modes are taken
/// largest-area first, then fastest, so a rejected 4K mode falls to the next resolution down.
/// An out-of-range `chosen` gives an empty order.
fn mode_attempt_order(modes: &[ModeCandidate], chosen: usize) -> Vec<usize> {
    let area = |m: &ModeCandidate| i64::from(m.width) * i64::from(m.height);
    let Some(top) = modes.get(chosen).copied() else {
        return Vec::new();
    };
    let mut lower: Vec<usize> = (0..modes.len())
        .filter(|&index| {
            let m = modes[index];
            area(&m) < area(&top) || (area(&m) == area(&top) && m.refresh_mhz < top.refresh_mhz)
        })
        .collect();
    lower.sort_by_key(|&index| {
        let m = modes[index];
        (
            std::cmp::Reverse(area(&m)),
            std::cmp::Reverse(m.refresh_mhz),
            index,
        )
    });
    let mut order = vec![chosen];
    order.extend(lower.into_iter().take(MODE_FALLBACKS));
    order
}

/// Whether a connector stays attached to its output after a rescan. Only a connector the kernel reports
/// as `Disconnected` is gone. A failed read is transient and keeps the live output up, so one unreadable
/// probe does not tear the panel down.
fn connector_present<E>(state: Result<connector::State, E>) -> bool {
    !matches!(state, Ok(connector::State::Disconnected))
}

/// Every CRTC this connector's encoders can drive, in preference order: each encoder's current CRTC,
/// then its possible CRTCs. Duplicates are dropped, the first occurrence keeps its place.
pub(super) fn crtc_options(
    device: &DrmDevice,
    resources: &ResourceHandles,
    info: &connector::Info,
) -> Vec<crtc::Handle> {
    let mut options: Vec<crtc::Handle> = Vec::new();
    for encoder in info.encoders() {
        let Ok(encoder) = device.get_encoder(*encoder) else {
            continue;
        };
        let mut candidates: Vec<crtc::Handle> = encoder.crtc().into_iter().collect();
        candidates.extend(resources.filter_crtcs(encoder.possible_crtcs()));
        for crtc in candidates {
            if !options.contains(&crtc) {
                options.push(crtc);
            }
        }
    }
    options
}

/// Search steps [`assign_crtcs`] may take before it returns the best assignment found so far.
pub(super) const CRTC_SEARCH_STEPS: u32 = 4096;

/// Gives each connector one CRTC from its options, never reusing a CRTC in `used` or one already
/// given out. Connectors are tried in order and each one's options in preference order, so the first
/// complete assignment found is the greedy one whenever greedy works. When it does not, the search
/// backtracks. If no assignment covers every connector, the one that gives the most connectors a CRTC
/// wins, and the rest are `None`. The search is bounded by [`CRTC_SEARCH_STEPS`].
pub(super) fn assign_crtcs<T: Copy + PartialEq>(options: &[Vec<T>], used: &[T]) -> Vec<Option<T>> {
    let mut search = CrtcSearch {
        options,
        taken: used.to_vec(),
        current: vec![None; options.len()],
        best: vec![None; options.len()],
        best_count: 0,
        steps_left: CRTC_SEARCH_STEPS,
    };
    search.descend(0, 0);
    search.best
}

struct CrtcSearch<'a, T> {
    options: &'a [Vec<T>],
    taken: Vec<T>,
    current: Vec<Option<T>>,
    best: Vec<Option<T>>,
    best_count: usize,
    steps_left: u32,
}

impl<T: Copy + PartialEq> CrtcSearch<'_, T> {
    /// Explores connectors from `index` on, with `assigned` of them already given a CRTC. Returns true
    /// when the search must stop: every connector has one, or the step budget is spent.
    fn descend(&mut self, index: usize, assigned: usize) -> bool {
        if self.steps_left == 0 {
            return true;
        }
        self.steps_left -= 1;
        if assigned > self.best_count {
            self.best_count = assigned;
            self.best.clone_from(&self.current);
        }
        let total = self.options.len();
        if self.best_count == total {
            return true;
        }
        if index == total || assigned + (total - index) <= self.best_count {
            return false;
        }
        let options = self.options;
        for option in &options[index] {
            if self.taken.contains(option) {
                continue;
            }
            self.taken.push(*option);
            self.current[index] = Some(*option);
            let done = self.descend(index + 1, assigned + 1);
            self.current[index] = None;
            self.taken.pop();
            if done {
                return true;
            }
        }
        // This connector goes without a CRTC; the others may still all get one.
        self.descend(index + 1, assigned)
    }
}

/// What the saved display layout (`display-order`, read by `flamewm_session_core::display_layout`)
/// says about one connector: whether it was the primary, and where its top-left sat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SavedPlacement {
    primary: bool,
    /// `None` for an order-only entry, which saves no position.
    position: Option<(i32, i32)>,
}

/// The saved placement of `connector` among the `connected` connectors. The layout that drives exactly
/// the connected set wins; otherwise the newest layout that names the connector. `None` when no layout
/// names it, so the connector takes the defaults. `KWin` keys its stored output config the same way
/// (`.vendor/kwin-master/src/outputconfigurationstore.cpp`).
fn saved_placement(
    layouts: &[flamewm_session_core::display_layout::SavedLayout],
    connected: &[&str],
    connector: &str,
) -> Option<SavedPlacement> {
    let find = |layout: &flamewm_session_core::display_layout::SavedLayout| {
        layout
            .outputs
            .iter()
            .find(|output| output.connector == connector)
            .map(|output| SavedPlacement {
                primary: output.primary,
                position: output.position,
            })
    };
    let same_set = |layout: &flamewm_session_core::display_layout::SavedLayout| {
        layout.outputs.len() == connected.len()
            && connected.iter().all(|name| {
                layout
                    .outputs
                    .iter()
                    .any(|output| output.connector == *name)
            })
    };
    layouts
        .iter()
        .rev()
        .filter(|&layout| same_set(layout))
        .find_map(&find)
        .or_else(|| layouts.iter().rev().find_map(&find))
}

#[cfg(test)]
mod saved_placement_tests {
    use super::{SavedPlacement, saved_placement};
    use flamewm_session_core::display_layout::{SavedLayout, SavedOutput};

    fn saved(connector: &str, primary: bool, position: Option<(i32, i32)>) -> SavedOutput {
        SavedOutput {
            connector: connector.to_owned(),
            mode: None,
            refresh_millihz: None,
            rotation: flamewm_api::display::Rotation::Normal,
            position,
            primary,
        }
    }

    fn layout(outputs: Vec<SavedOutput>) -> SavedLayout {
        SavedLayout { outputs }
    }

    /// The VM's saved file: only Virtual-2 is saved (primary at 0x0); Virtual-1 never was.
    #[test]
    fn a_partial_saved_layout_still_places_the_connector_it_names() {
        let layouts = [layout(vec![saved("Virtual-2", true, Some((0, 0)))])];
        let connected = ["Virtual-1", "Virtual-2"];
        assert_eq!(
            saved_placement(&layouts, &connected, "Virtual-2"),
            Some(SavedPlacement {
                primary: true,
                position: Some((0, 0)),
            })
        );
        assert_eq!(saved_placement(&layouts, &connected, "Virtual-1"), None);
    }

    /// A layout for exactly the connected set beats a newer partial one that names the connector too.
    #[test]
    fn the_layout_for_the_connected_set_wins_over_a_newer_partial_one() {
        let layouts = [
            layout(vec![
                saved("Virtual-1", true, Some((0, 0))),
                saved("Virtual-2", false, Some((1920, 0))),
            ]),
            layout(vec![saved("Virtual-2", true, Some((0, 0)))]),
        ];
        assert_eq!(
            saved_placement(&layouts, &["Virtual-2", "Virtual-1"], "Virtual-2"),
            Some(SavedPlacement {
                primary: false,
                position: Some((1920, 0)),
            })
        );
        // Only Virtual-2 connected: the one-output layout is the exact match.
        assert_eq!(
            saved_placement(&layouts, &["Virtual-2"], "Virtual-2"),
            Some(SavedPlacement {
                primary: true,
                position: Some((0, 0)),
            })
        );
    }

    #[test]
    fn an_empty_store_places_nothing() {
        assert_eq!(saved_placement(&[], &["Virtual-1"], "Virtual-1"), None);
    }

    /// Order-only entries (legacy `left=`/`right=` files) carry no position.
    #[test]
    fn an_order_only_entry_has_no_position() {
        let layouts = [layout(vec![saved("DP-1", false, None)])];
        assert_eq!(
            saved_placement(&layouts, &["DP-1"], "DP-1"),
            Some(SavedPlacement {
                primary: false,
                position: None,
            })
        );
    }
}

/// Creates the scanout surface, the wayland `Output` (or the shared primary one) and the
/// `DrmCompositor` for one connector. `saved_position` places a secondary at its saved top-left
/// instead of the end of the row; the primary always sits at the origin.
pub(super) fn build_output(
    d: &mut Drm,
    state: &mut State,
    conn: connector::Handle,
    crtc: crtc::Handle,
    mode: DrmMode,
    info: &connector::Info,
    saved_position: Option<(i32, i32)>,
) -> Result<OutputSurface, Box<dyn Error>> {
    flamewm_api::diag_eprintln!("flamewm-wayland: init phase=create_surface");
    let surface = d.device.create_surface(crtc, mode, &[conn])?;
    let drm_mode = mode;
    let mode = presentation_mode(mode);
    // The first output is `State::output`, which already has a global; later ones get their own.
    let secondary = d.surfaces.iter().any(|out| out.global.is_none());
    // Retain live slot bookkeeping separately from the connector identity used for scale settings.
    let scale_slot = if secondary {
        let live: Vec<usize> = d.surfaces.iter().map(|out| out.scale_slot).collect();
        crate::output_layout::secondary_scale_slot(&live)
    } else {
        crate::output_layout::PRIMARY_SCALE_SLOT
    };
    let connector_name =
        crate::backend::drm_output_name(info.interface().as_str(), info.interface_id());
    let percent = crate::control::output_scale_percent(&connector_name);
    let output_scale = crate::presentation_scale::output_scale(percent);
    let (output, global) = if secondary {
        let name = crate::backend::drm_output_name(info.interface().as_str(), info.interface_id());
        let size_mm = info
            .size()
            .map(|(w, h)| Size::from((w as i32, h as i32)))
            .unwrap_or_default();
        let output = Output::new(
            name,
            PhysicalProperties {
                size: size_mm,
                subpixel: Subpixel::Unknown,
                make: "FlameWM".to_owned(),
                model: "DRM".to_owned(),
            },
        );
        // Placed at the end of the row of outputs already added, as `output_layout::arrange_row`
        // does, so a second connector no longer overlaps the first at (0, 0).
        let rightmost = d
            .surfaces
            .iter()
            .filter_map(|out| {
                let m = out.output.current_mode()?;
                let scale = (out.output.current_scale().fractional_scale() * 100.0).round() as u16;
                let (w, _) = crate::output_layout::logical_size((m.size.w, m.size.h), scale);
                Some(out.output.current_location().x.saturating_add(w))
            })
            .max()
            .unwrap_or(0);
        let origin = saved_position.unwrap_or((rightmost, 0));
        output.change_current_state(
            Some(mode),
            Some(Transform::Normal),
            Some(output_scale),
            Some(origin.into()),
        );
        output.set_preferred(mode);
        let global = output.create_global::<State>(&state.display);
        (output, Some(global))
    } else {
        // A renamed anchor is a new smithay `Output` with its own layer maps. Carry the panels of the
        // object it replaces, or they stay mapped on an output nothing drives.
        let previous = state.output.clone();
        state.rename_primary_output(
            &crate::backend::drm_output_name(info.interface().as_str(), info.interface_id()),
            "DRM",
            info.size().map_or((0, 0), |(w, h)| (w as i32, h as i32)),
        );
        state.carry_layers_from(&previous);
        let before = presentation_scale::scale_snapshot(state);
        state.output.change_current_state(
            Some(mode),
            Some(Transform::Normal),
            Some(output_scale),
            Some((0, 0).into()),
        );
        state.output.set_preferred(mode);
        let (w, h) = presentation_scale::logical_output_size((mode.size.w, mode.size.h), percent);
        state.output_size = Size::from((w, h));
        state.bump_stamp_generation();
        presentation_scale::notify_scale_change(state, &before);
        (state.output.clone(), None)
    };
    // One line per connector: the scanned mode, the saved scale and the logical size it implies, so a
    // blurry output can be matched to its mode and scale in the session log (see the XWayland line).
    let (logical_w, logical_h) =
        presentation_scale::logical_output_size((mode.size.w, mode.size.h), percent);
    flamewm_api::diag_eprintln!(
        "flamewm-wayland: output-scale name={connector_name} physical={}x{} scale_percent={percent} logical={logical_w}x{logical_h} secondary={secondary}",
        mode.size.w,
        mode.size.h
    );
    // Anvil disables overlay planes on NVIDIA: using them there breaks the atomic commit and the
    // first frame never reaches the panel. Dropping them costs one extra composition, not correctness.
    let nvidia = is_nvidia(&d.device);
    flamewm_api::diag_eprintln!("flamewm-wayland: init phase=compositor");
    // One format per `DrmCompositor::new`, so each failure is visible and its resources are gone before
    // the next format. The first surface is reused for the first format, so a format that works first
    // costs nothing extra; later formats get a fresh surface.
    let order = scanout_ladder(
        surface
            .plane_info()
            .formats
            .iter()
            .any(|format| format.code == Fourcc::Argb8888),
    );
    // Client buffers reach the primary plane only through a named import node; off without the opt-in.
    let import_node = super::scanout_opt_in()
        .ok()
        .and_then(|()| crate::dmabuf::scanout_node_for(d.device.device_id()));
    let mut first_surface = Some(surface);
    let picked = first_working(
        &order,
        |rung| -> Result<_, RungFailure> {
            let surface = match first_surface.take() {
                Some(surface) => surface,
                None => d
                    .device
                    .create_surface(crtc, drm_mode, &[conn])
                    .map_err(|error| RungFailure::other(error.to_string()))?,
            };
            let mut planes = surface.planes().clone();
            if nvidia {
                planes.overlay.clear();
            }
            let allocator = GbmAllocator::new(
                d.gbm.clone(),
                GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
            );
            let exporter = GbmFramebufferExporter::new(d.gbm.clone(), import_node);
            // The render formats of this rung: every modifier for the first two, linear only for the
            // last one, so a driver that scans out linear buffers alone can still start.
            let render_formats: Vec<Format> = d
                .formats
                .iter()
                .copied()
                .filter(|format| rung.allows(format.modifier))
                .collect();
            DrmCompositor::new(
                &output,
                surface,
                Some(planes),
                allocator,
                exporter,
                [rung.format],
                render_formats,
                d.device.cursor_size(),
                Some(d.gbm.clone()),
            )
            .map_err(|error| RungFailure {
                test_rejected: is_test_rejection(&error),
                reason: error.to_string(),
            })
        },
        |rung, failure| {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: init phase=compositor format={:?} modifiers={:?} status=fail detail={failure}",
                rung.format,
                rung.modifiers
            );
        },
    );
    let (rung, compositor) = match picked {
        Ok(found) => found,
        Err(failures) => {
            // The global belongs to an output that will never appear: withdraw it before the
            // caller retries, so a retry does not leave a second one behind.
            if let Some(global) = global {
                state.display.remove_global::<State>(global);
            }
            let rejections: Vec<bool> = failures
                .iter()
                .map(|(_, failure)| failure.test_rejected)
                .collect();
            if after_failed_ladder(&rejections, legacy_forced()) == AfterLadder::RetryLegacy {
                return Err(LegacyRetryRequired {
                    connector: output.name(),
                }
                .into());
            }
            let detail = failures
                .iter()
                .map(|(rung, failure)| format!("{:?}/{:?}: {failure}", rung.format, rung.modifiers))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(format!("no scanout format works on the primary plane ({detail})").into());
        }
    };
    flamewm_api::diag_eprintln!(
        "flamewm-wayland: init phase=compositor format={:?} modifiers={:?} status=ok",
        rung.format,
        rung.modifiers
    );
    // Nothing is on this CRTC yet, whatever state the previous DRM master (firmware, fbcon, a login
    // screen) left on it. `reset_state` re-reads the CRTC and forces `render_frame` to report a
    // non-empty frame until the first `queue_frame`, so the very first paint can never be judged
    // "unchanged" against that inherited state and dropped; without it an output can repaint forever
    // with `is_empty` results and never queue (`no_first_queue`). It touches only the surface state.
    let mut compositor = compositor;
    if let Err(error) = compositor.reset_state() {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: init phase=compositor reset_state failed on {}: {error}",
            output.name()
        );
    }
    // Once a plane rung is chosen the real scanout formats are known: publish them as the
    // Scanout-preference feedback snapshot. Never call this before the ladder has picked a rung.
    // Planes AND renderer must both support a format, so every scanout hint keeps a composited
    // fallback (audit S4, Anvil `udev.rs:724-733`). The rung filter still applies on top.
    let plane_formats: Vec<Format> = compositor
        .surface()
        .plane_info()
        .formats
        .iter()
        .copied()
        .collect();
    let renderer_formats: Vec<Format> = d.formats.clone();
    let scanout = rung_scanout_formats(&plane_formats, &renderer_formats, rung);
    let (drm_width, drm_height) = drm_mode.size();
    let identity = scanout_identity(conn, &output, u32::from(drm_width), u32::from(drm_height));
    // Surfaces resolve their output by name (`State::output_name_of`): bind it to this slot.
    crate::dmabuf::bind_output_name(&output.name(), identity);
    match crate::dmabuf::install_scanout_feedback(&d.renderer, d.primary_dev, scanout, identity) {
        Ok(true) => {}
        Ok(false) => {} // Not debounced yet: keep the default global feedback.
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-wayland: scanout feedback unavailable: {error}");
        }
    }
    // The pointer path is decided once, by the first output that comes up: its cursor plane (if any)
    // decides hardware, `FLAMEWM_CURSOR` overrides. Logged once so the path is visible at startup.
    // The probe reads this CRTC's cursor plane: presence, ARGB8888 support and the device cursor size.
    let cursor_info = compositor.surface().planes().cursor.first();
    let cursor_probe = super::cursor_plane::CursorPlaneProbe {
        plane_present: cursor_info.is_some(),
        formats: cursor_info
            .map(|plane| plane.formats.iter().map(|f| f.code as u32).collect())
            .unwrap_or_default(),
        device_cursor_size: {
            let size = d.device.cursor_size();
            (size.w, size.h)
        },
    };
    let cursor_verdict = super::cursor_plane::probe_verdict(&cursor_probe);
    let hardware_capable = matches!(
        cursor_verdict,
        super::cursor_plane::CursorPlaneVerdict::Hardware { .. }
    );
    let (cursor_path, cursor_reason) = super::cursor_plane::path_for(
        std::env::var(crate::cursor::CURSOR_ENV).ok().as_deref(),
        cursor_verdict,
    );
    let cursor_planes = compositor.surface().planes().cursor.len();
    // `decide_path` records the path once; the probe verdict feeds it, and the log reports the probe reason.
    if state
        .cursors
        .decide_path(
            std::env::var(crate::cursor::CURSOR_ENV).ok().as_deref(),
            hardware_capable,
        )
        .is_some()
    {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: cursor output={} path={} reason={cursor_reason} cursor_planes={cursor_planes}",
            output.name(),
            cursor_path.label(),
        );
    }
    let generation = d.next_surface_generation();
    let edid_hz = connector_edid_hz(&d.device, conn);
    let edid_blob = property_and_value(&d.device, conn, "EDID").map_or(0, |(_, blob)| blob);
    let frame_clock =
        super::frame_clock::FrameClock::new(super::clock_mode(&output, false, false, edid_hz));
    let render_budget = super::render_budget::RenderBudget::for_vblank(
        std::time::Duration::from_nanos(frame_clock.interval_ns()),
    );
    Ok(OutputSurface {
        connector: conn,
        crtc,
        output,
        global,
        scale_slot,
        compositor,
        // A connector that just appeared has never been painted.
        frames: OutputFrames {
            dirty: true,
            ..OutputFrames::default()
        },
        retry_attempts: 0,
        submit_error_logged: false,
        held_feedback: None,
        escalated_generation: None,
        generation,
        flips: FlipFifo::default(),
        stall_token: None,
        stall_deadline: None,
        recoveries: 0,
        vrr_support: None,
        vrr_enabled: false,
        vrr_candidate: false,
        vrr_exit_left: 0,
        vrr_retry: Default::default(),
        power_props: scan_power_props(&d.device, conn, crtc),
        gamma: scan_gamma_props(&d.device, crtc),
        blue_light: BlueLightLut::default(),
        blue_light_lut: false,
        external_applied: false,
        cursor_change: CursorChange::None,
        refresh_token: None,
        last_present: None,
        frame_clock,
        render_budget,
        flip_epoch: None,
        realtime_offset_ns: None,
        failed_scanout: Default::default(),
        #[cfg(feature = "multi-gpu")]
        offload_copy_logged: false,
        cursor_snapshot: None,
        cursor_verdict,
        plane_move_failed: false,
        scanout_rung: Some(rung),
        scanout_hold: ScanoutHysteresis::default(),
        async_flip: false,
        frame_target: None,
        pacing: super::pacing::PacingState::default(),
        pacing_until: None,
        pending_frames: super::pacing::PendingFrameTracker::default(),
        render_fence: super::fence_tracker::FenceTracker::new(
            super::fence_tracker::DEFAULT_MAX_LATE_RETRIES,
        ),
        render_watch: None,
        fence_repaint: None,
        render_fence_guard: None,
        render_fence_deadline: None,
        edid_hz,
        edid_blob,
        rollback: super::rollback::Rollback::new(),
        lease: super::lease::ModeLease::new(),
        // smithay's `PlaneInfo` carries formats, zpos and size hints but not the plane's
        // SCALING_FILTER property, so the capability defaults to "no" (GpuOnePass) until a
        // property read exists.
        plane_scaling: super::scaling::plane_scaling_from_props(None),
    })
}

/// How `content` reaches `output` for this surface's primary plane (G31). Plane scaling is used
/// only when the plane advertises it; otherwise one GPU pass resamples into the destination.
#[allow(dead_code)]
pub(super) fn scale_path_for(
    out: &OutputSurface,
    content: super::scaling::Size,
    output: super::scaling::Size,
    facts: super::scaling::ScaleFacts,
) -> super::scaling::ScalePath {
    super::scaling::scale_path(
        content,
        output,
        super::scaling::ScaleFacts {
            plane_scaling: out.plane_scaling,
            ..facts
        },
    )
}

/// Stable identity of one connector for DMA-BUF scanout hints: geometry and transform are part of
/// the key so a stale hint cannot survive a modeset or rotation.
pub(super) fn scanout_identity(
    connector: connector::Handle,
    output: &Output,
    width: u32,
    height: u32,
) -> ScanoutOutput {
    ScanoutOutput {
        id: u64::from(u32::from(connector)),
        transform: output.current_transform(),
        width,
        height,
    }
}

/// Reinstalls Scanout-preference feedback from the live rung and renderer formats. Called at init
/// and again after resume, before any client commits against the new render node.
pub(super) fn refresh_scanout_feedback(d: &Drm) {
    // Each output installs from its own planes and its own rung, in surface order. With one output
    // this is the same single pass as before. Each install writes that output's own slot (V16-077);
    // the global snapshot is the primary output's slot and is the default for unbound surfaces.
    let renderer_formats: Vec<Format> = d.formats.clone();
    for out in &d.surfaces {
        let Some(rung) = out.scanout_rung else {
            continue;
        };
        let Some(mode) = out.output.current_mode() else {
            continue;
        };
        let identity = scanout_identity(
            out.connector,
            &out.output,
            u32::try_from(mode.size.w).unwrap_or(0),
            u32::try_from(mode.size.h).unwrap_or(0),
        );
        // Same intersection as the startup path (audit S4): planes AND renderer, then the rung
        // filter.
        let plane_formats: Vec<Format> = out
            .compositor
            .surface()
            .plane_info()
            .formats
            .iter()
            .copied()
            .collect();
        let scanout = rung_scanout_formats(&plane_formats, &renderer_formats, rung);
        crate::dmabuf::bind_output_name(&out.output.name(), identity);
        match crate::dmabuf::install_scanout_feedback(&d.renderer, d.primary_dev, scanout, identity)
        {
            // `false` keeps the default feedback until debounce completes.
            Ok(true | false) => {}
            Err(error) => flamewm_api::diag_eprintln!(
                "flamewm-wayland: scanout feedback unavailable: {error}"
            ),
        }
        // Offload writes the same per-output slot, so it is installed right after this output's
        // scanout snapshot, the order the single-output path always used.
        #[cfg(feature = "multi-gpu")]
        install_offload_feedback(d, out, identity);
    }
}

/// Copy format for the offload cross-GPU copy (audit S5), chosen from the first output's plane
/// formats so the copy lands where its planes scan out. Argb8888 when no output is up yet.
#[cfg(feature = "multi-gpu")]
pub(super) fn offload_copy_format(first: Option<&OutputSurface>) -> Fourcc {
    let planes: Vec<Format> = first
        .map(|out| {
            out.compositor
                .surface()
                .plane_info()
                .formats
                .iter()
                .copied()
                .collect()
        })
        .unwrap_or_default();
    crate::render::multi_gpu::copy_format_for(&planes)
}

/// Publishes the offload Scanout snapshot once the pool holds the render node (audit S3): clients
/// allocate on the render device, and this output's planes are the only Scanout tranche. The plane
/// formats come from the live `DrmSurface`, so the tranche never names a format the planes cannot
/// scan out. A no-op without an offload pool, which keeps the single-GPU feedback unchanged.
#[cfg(feature = "multi-gpu")]
fn install_offload_feedback(d: &Drm, out: &OutputSurface, identity: ScanoutOutput) {
    let Some((render, render_formats)) = d.gpu.offload_render() else {
        return;
    };
    let plane_formats: Vec<Format> = out
        .compositor
        .surface()
        .plane_info()
        .formats
        .iter()
        .copied()
        .collect();
    match crate::dmabuf::install_offload_feedback(
        render,
        render_formats.to_vec(),
        d.primary_dev,
        &plane_formats,
        identity,
    ) {
        Ok(_) => {}
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-wayland: offload feedback unavailable: {error}");
        }
    }
}

/// Drops every output surface and its compositor. The connectors go back to `State`, which keeps
/// the primary `Output` global alive. Each output's `wl_output` goes with its global, so its lock
/// surface and cover entry are forgotten too (the same rule as a connector that disconnects).
pub(super) fn drop_outputs(d: &mut Drm, state: &mut State) {
    // The startup deadline and the bounded retry belong to the surfaces being dropped. Remove both
    // tokens (calloop 0.14 has no token Drop); a rebuild re-arms the deadline, which is a no-op while
    // the old token is still stored, so a stale one would govern the new surfaces.
    if let Some(token) = d.first_frame_deadline.take() {
        d.handle.remove(token);
    }
    if let Some(token) = d.retry_token.take() {
        d.handle.remove(token);
    }
    d.retry_scheduled = false;
    // Take the surfaces first: calloop 0.14 tokens have no Drop, so each dropped output's stall and
    // refresh timers must be removed from the loop before its CRTC can be reused by a new surface.
    let surfaces = std::mem::take(&mut d.surfaces);
    for mut out in surfaces {
        d.cancel_surface_timers(&mut out);
        state.forget_lock_output(&out.output.name());
        // Dropped for a session re-acquire or device event, then rebuilt with a fresh modeset that
        // lights the panel. The desired power and reason stay in the registry; the rebuild reconciles
        // the applied state with `PowerRegistry::hardware_reset` (a client-off output stays off).
        if let Some(global) = out.global {
            state.display.remove_global::<State>(global);
        }
    }
    // GS-3: streaks counted against the dropped surfaces must not carry into the rebuilt set, and a
    // route downgraded under the old surfaces starts again from a clean count. The new generation is
    // taken here so the next `note_cross_copy_failures` sees a mismatch and starts from zero.
    #[cfg(feature = "multi-gpu")]
    {
        d.cross_failure_streaks.clear();
        d.cross_failure_generation = d.next_surface_generation();
    }
    sync_pointer_layout(d, state);
    // No fullscreen reset here. drop_outputs also runs for a device reset that rebuilds the same
    // connectors, and a fullscreen window on a connector that comes back must stay fullscreen.
    // The caller that knows the live set calls reset_fullscreen_on_gone_outputs.
}

/// Leaves fullscreen for each window whose fullscreen owner is not in `live_names`. Call it with the
/// names of the surfaces that exist after a rebuild re-enumerated connectors, or with an empty slice
/// when the outputs are gone for good (primary card lost). A window on a connector that came back
/// keeps its fullscreen record, mode lease and hidden-cursor owner.
pub(crate) fn reset_fullscreen_on_gone_outputs(state: &mut State, live_names: &[String]) {
    let stale: Vec<crate::model::WindowId> = state
        .model
        .managed()
        .iter()
        .filter(|w| owned_by_removed(w.fullscreen_owner.as_deref(), live_names))
        .map(|w| w.id)
        .collect();
    for id in stale {
        // Leave fullscreen through the normal path; reapply returns early when the model is already
        // windowed, so the hidden-cursor owner is checked separately.
        state.reapply_fullscreen_on(id, None, false);
        state.drop_hidden_cursor_if_not_allowed(id);
    }
}

/// Whether a window's fullscreen owner is absent from `live`, the outputs that exist now. A window
/// without an owner is never selected. Pure so the rule is tested.
fn owned_by_removed(owner: Option<&str>, live: &[String]) -> bool {
    owner.is_some_and(|name| !live.iter().any(|alive| alive == name))
}

/// Appends one output to the two rows that index each other: `layout_outputs[i]` names the output
/// whose rect is `pointer_layout[i]`. An output without a mode has no rect, so it joins neither row;
/// pushing a name alone would shift every later output's index onto the wrong rect.
pub(super) fn push_layout_row(
    layout_outputs: &mut Vec<String>,
    pointer_layout: &mut Vec<crate::model::Rect>,
    name: String,
    rect: Option<crate::model::Rect>,
) {
    if let Some(rect) = rect {
        layout_outputs.push(name);
        pointer_layout.push(rect);
    }
}

/// Logical size of a driven output at its exact advertised scale, or `None` without a mode. The
/// exact fraction, not a percent rounded to an integer: the hit rect must match the grid the cursor
/// and renderer use, or the far edge drops points.
fn driven_logical_size(out: &smithay::output::Output) -> Option<(i32, i32)> {
    let mode = out.current_mode()?;
    let scale = out.current_scale().fractional_scale();
    Some(crate::output_layout::logical_size_at_scale(
        (mode.size.w, mode.size.h),
        scale,
    ))
}

/// Rebuilds `State::pointer_layout` from the outputs the DRM backend drives: each logical rect at
/// its current origin. `on_motion` clamps the pointer to this union.
pub(super) fn sync_pointer_layout(d: &Drm, state: &mut State) {
    let before = presentation_scale::scale_snapshot(state);
    let previous_names = state.layout_outputs.clone();
    let handles: Vec<smithay::output::Output> = d
        .surfaces
        .iter()
        .filter(|out| out.output.current_mode().is_some())
        .map(|out| out.output.clone())
        .collect();
    // One name per driven output: the removal filter compares every old output against them, and
    // `Output::name` builds a fresh `String` each call.
    let handle_names: Vec<String> = handles.iter().map(smithay::output::Output::name).collect();
    // An unplugged anchor hands over first, so it is retired like any other output.
    // The removed anchor's size is wrong for the survivor: take the new anchor's own mode at its scale.
    if !handle_names.contains(&state.output.name())
        && let Some(next) = handles.first()
        && let Some(size) = driven_logical_size(next)
    {
        state.adopt_anchor(next.clone(), size);
    }
    let primary = state.output.name();
    let gone: Vec<smithay::output::Output> = state
        .output_handles
        .iter()
        .filter(|old| {
            let name = old.name();
            name != primary && !handle_names.contains(&name)
        })
        .cloned()
        .collect();
    for out in &gone {
        state.retire_output(out);
    }
    // After the retire loop: `retire_output` resolves handles through `cached_output_index`, which
    // pairs `output_handles` with the still-old `layout_outputs` row; storing the shorter new row
    // first shifted every index by the removed count and addressed the wrong output.
    state.output_handles = handles;
    // One pass over the driven outputs fills the name list, the scale table and the pointer row;
    // three separate walks called `name()` twice and `current_scale()` twice per output.
    let mut layout_outputs: Vec<String> = Vec::with_capacity(d.surfaces.len());
    let mut output_scales: Vec<(String, f64)> = Vec::with_capacity(d.surfaces.len());
    let mut pointer_layout: Vec<crate::model::Rect> = Vec::with_capacity(d.surfaces.len());
    let mut output_scale_slots = Vec::with_capacity(d.surfaces.len());
    for out in &d.surfaces {
        let name = out.output.name();
        let scale = out.output.current_scale().fractional_scale();
        let rect = driven_logical_size(&out.output).map(|(w, h)| {
            let origin = out.output.current_location();
            crate::model::Rect::new(origin.x, origin.y, w, h)
        });
        if rect.is_some() {
            output_scales.push((name.clone(), scale));
            output_scale_slots.push(out.scale_slot);
        }
        push_layout_row(&mut layout_outputs, &mut pointer_layout, name, rect);
    }
    state.layout_outputs = layout_outputs;
    state.output_scales = output_scales;
    state.output_scale_slots = output_scale_slots;
    state.drm_layout_initialized = true;
    state.pointer_layout = pointer_layout;
    state.anchor_to_origin();
    state.bump_stamp_generation();
    // A connector set change is the only time we consult the saved layout. A normal sync must
    // never overwrite an unconfirmed preview or a user move in progress.
    let topology_changed = previous_names.len() != state.layout_outputs.len()
        || previous_names
            .iter()
            .any(|name| !state.layout_outputs.contains(name));
    if topology_changed {
        let sizes: Vec<_> = state.pointer_layout.iter().map(|r| (r.w, r.h)).collect();
        let store = flamewm_session_core::display_layout::load_store();
        let rects = crate::output_layout::saved_arrangement(&store, &state.layout_outputs, &sizes)
            .or_else(|| crate::output_layout::repair_arrangement(&state.pointer_layout));
        if let Some(rects) = rects.filter(|rects| *rects != state.pointer_layout) {
            let placements: Vec<_> = state
                .layout_outputs
                .iter()
                .zip(rects)
                .map(|(name, rect)| flamewm_api::display::OutputPlacement {
                    output: flamewm_api::OutputId::new(crate::output_layout::connector_output_key(
                        name,
                    )),
                    x: rect.x,
                    y: rect.y,
                })
                .collect();
            if let Err(reason) = state.set_output_arrangement(&placements) {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: saved output arrangement could not be restored: {reason}"
                );
            }
        }
    }
    // Windows an unplug moved off this layout go back to their places, now that it is whole again.
    // Must precede the refresh below, which homes each window by where it ends up.
    if topology_changed {
        state.return_displaced_windows();
    }
    // The largest output scale sets the XWayland client scale. An unplug can lower it, and nothing
    // else on this path recomputes it, so X clients stayed at the removed output's scale.
    state.sync_xwayland_client_scale();
    // An output that went away takes its surface entries with it; they fall back to the primary.
    let mut live = state.layout_outputs.clone();
    live.push(state.output.name());
    state.surface_outputs.retain_outputs(&live);
    // Toplevels on a removed output were dropped to the primary above; re-home them by rect so the
    // enter/leave they get matches the output they now sit on.
    state.refresh_window_outputs();
    // A new anchor can change the size a lock surface is configured to; resends only on a change.
    state.resize_lock_surfaces();
    presentation_scale::notify_scale_change(state, &before);
}

/// True when a driven output's live scale differs from the scale its layout rows were built at. A
/// shell scale change edits the outputs in place, which leaves those rows stale until they rebuild.
pub(super) fn layout_scales_stale(d: &Drm, state: &State) -> bool {
    d.surfaces.iter().any(|out| {
        let name = out.output.name();
        let live = out.output.current_scale().fractional_scale();
        state
            .output_scales
            .iter()
            .any(|(known, scale)| *known == name && (*scale - live).abs() > f64::EPSILON)
    })
}

/// Places the driven outputs from their saved positions at their live logical sizes, then rebuilds
/// the layout they feed. Runs after a connect and after a live scale change. [`State::output`] stays
/// at the origin ([`State::anchor_to_origin`]). A window moves with the output it sits
/// on, so it keeps its output and its offset from that output's origin.
pub(super) fn reflow_after_scale_change(d: &Drm, state: &mut State) {
    // Each window's output and that output's origin before the move. The window then shifts by
    // the delta of its output's origin, so it stays on the same output.
    let placed: Vec<(crate::model::WindowId, String, crate::model::Rect)> = state
        .model
        .managed()
        .iter()
        .map(|window| {
            let name = state.window_output_name(window.id).to_owned();
            let output = state.output_rect_on(&name);
            (window.id, name, output)
        })
        .collect();
    let sizes: Vec<_> = state
        .output_handles
        .iter()
        .zip(&state.pointer_layout)
        .map(|(out, old)| {
            out.current_mode().map_or((old.w, old.h), |mode| {
                crate::output_layout::logical_size_at_scale(
                    (mode.size.w, mode.size.h),
                    out.current_scale().fractional_scale(),
                )
            })
        })
        .collect();
    let rects = crate::output_layout::reflow_arrangement(&state.pointer_layout, &sizes);
    let (px, py) = crate::output_layout::remap_pointer(
        &state.pointer_layout,
        &rects,
        (state.pointer.x, state.pointer.y),
    );
    state.pointer = (px, py).into();
    state.raw_pointer = state.pointer;
    state.pointer_hit = None;
    let mut outputs = Vec::with_capacity(rects.len());
    for ((out, name), rect) in state
        .output_handles
        .iter()
        .zip(&state.layout_outputs)
        .zip(rects)
    {
        out.change_current_state(None, None, None, Some((rect.x, rect.y).into()));
        outputs.push((name.clone(), rect));
    }
    let mut relocated = Vec::new();
    for (id, name, old) in placed {
        let Some((_, new)) = outputs.iter().find(|(known, _)| *known == name) else {
            continue;
        };
        if state.model.reflow_with_output(id, old, *new) {
            relocated.push(id);
        }
    }
    // The largest output scale may have changed (a 125% output plugged in beside a 100% one). Sync
    // the XWayland client scale now that the outputs and model rects are final.
    state.sync_xwayland_client_scale();
    sync_pointer_layout(d, state);
    state.resize_lock_surfaces();
    state.mark_layer_layout_dirty();
    state.reflow_if_work_area_changed();
    // Floating windows may already be fitted above and therefore skipped by the
    // work-area reflow. Publish their new geometry too.
    for id in relocated {
        state.apply_geometry(id);
    }
    state.request_full_redraw();
}

/// Scanout formats for the primary plane, in the order [`build_output`] tries them.
///
/// A plane that advertises `Argb8888` tries it first, so modern hardware keeps the path it always
/// took. A plane without it tries `Xrgb8888` first, which older drivers scan out, and fails over to
/// `Argb8888` as the second and last step. The ladder never grows past these two formats.
pub(super) fn scanout_format_order(plane_has_argb: bool) -> [Fourcc; 2] {
    if plane_has_argb {
        [Fourcc::Argb8888, Fourcc::Xrgb8888]
    } else {
        [Fourcc::Xrgb8888, Fourcc::Argb8888]
    }
}

/// Which modifiers a scanout rung may hand to the compositor as render formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Modifiers {
    /// Every modifier the renderer and the plane agree on: the path modern hardware always took.
    Any,
    /// `DRM_FORMAT_MOD_LINEAR` only, for drivers whose primary plane scans out linear buffers alone
    /// (old Intel, Bay Trail, some old AMD), where every tiled or compressed modifier is rejected.
    LinearOnly,
}

/// One rung of the primary-plane scanout ladder: a fourcc and the modifiers it may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ScanoutRung {
    pub(super) format: Fourcc,
    pub(super) modifiers: Modifiers,
}

impl ScanoutRung {
    /// Whether a renderer format with this modifier belongs to the rung.
    pub(super) fn allows(self, modifier: Modifier) -> bool {
        match self.modifiers {
            Modifiers::Any => true,
            Modifiers::LinearOnly => modifier == Modifier::Linear,
        }
    }

    /// Whether a scanout format belongs to the rung: its modifier passes [`Self::allows`], and a
    /// linear-only rung also admits nothing but its own fourcc. Without that, the `Xrgb8888` linear
    /// rung would advertise `Argb8888` linear, which the rung never tried. The full rungs keep every
    /// fourcc the plane lists, so a single-output tranche is unchanged.
    pub(super) fn admits(self, format: Format) -> bool {
        let fourcc_ok = match self.modifiers {
            Modifiers::Any => true,
            Modifiers::LinearOnly => format.code == self.format,
        };
        fourcc_ok && self.allows(format.modifier)
    }
}

/// The Scanout-preference formats one output advertises: planes AND renderer (audit S4), then the
/// rung filter. Shared by the startup install and the refresh, so both agree.
pub(super) fn rung_scanout_formats(
    plane_formats: &[Format],
    renderer_formats: &[Format],
    rung: ScanoutRung,
) -> Vec<Format> {
    crate::dmabuf::scanout_tranche_formats(plane_formats, renderer_formats)
        .into_iter()
        .filter(|format| rung.admits(*format))
        .collect()
}

/// The ladder [`build_output`] walks: the two formats of [`scanout_format_order`] with every modifier,
/// then `Xrgb8888` with the linear modifier only. The first two rungs are unchanged, so a plane that
/// works today never reaches the third one; the third is tried only after both fail.
pub(super) fn scanout_ladder(plane_has_argb: bool) -> [ScanoutRung; 3] {
    let [first, second] = scanout_format_order(plane_has_argb);
    [
        ScanoutRung {
            format: first,
            modifiers: Modifiers::Any,
        },
        ScanoutRung {
            format: second,
            modifiers: Modifiers::Any,
        },
        ScanoutRung {
            format: Fourcc::Xrgb8888,
            modifiers: Modifiers::LinearOnly,
        },
    ]
}

/// Why one rung failed. `test_rejected` is true when the kernel refused the atomic state in its test
/// commit (`DrmError::TestFailed`), which is the signature of a driver that accepts the atomic cap and
/// then cannot take the state; any other failure is a different problem and never triggers the retry.
#[derive(Debug)]
pub(super) struct RungFailure {
    pub(super) test_rejected: bool,
    pub(super) reason: String,
}

impl RungFailure {
    pub(super) fn other(reason: String) -> Self {
        Self {
            test_rejected: false,
            reason,
        }
    }
}

impl std::fmt::Display for RungFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

/// True for the error that smithay raises when the kernel's test commit rejects the atomic state.
fn is_test_rejection<A, B, F>(error: &FrameError<A, B, F>) -> bool
where
    A: std::error::Error + Send + Sync + 'static,
    B: std::error::Error + Send + Sync + 'static,
    F: std::error::Error + Send + Sync + 'static,
{
    matches!(error, FrameError::DrmError(DrmError::TestFailed(_)))
}

/// Whether the process was started with the legacy KMS interface forced (`SMITHAY_USE_LEGACY`, the
/// same spellings smithay accepts). Read once per decision; smithay itself reads it in `DrmDevice::new`.
pub(super) fn legacy_forced() -> bool {
    std::env::var("SMITHAY_USE_LEGACY").is_ok_and(|value| {
        matches!(
            value.to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "y"
        )
    })
}

/// Marker returned when an atomic device rejected every rung of the ladder for one connector. `init`
/// answers it with one re-exec under `SMITHAY_USE_LEGACY=1`; the legacy process never asks again.
#[derive(Debug)]
pub struct LegacyRetryRequired {
    pub(super) connector: String,
}

impl std::fmt::Display for LegacyRetryRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "atomic KMS rejected every scanout rung on {}; retrying with the legacy interface",
            self.connector
        )
    }
}

impl std::error::Error for LegacyRetryRequired {}

/// The next step after every rung of the ladder failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AfterLadder {
    /// Report the failures and skip the connector, as before.
    GiveUp,
    /// Re-probe the device on the legacy interface, once.
    RetryLegacy,
}

/// Decides after a failed ladder from the sequence of rejections. Pure, so the rule is tested without
/// a device. The legacy retry needs every rung to be a kernel test rejection (one rung rejected for
/// another reason says nothing about the interface) and it is never asked for twice.
pub(super) fn after_failed_ladder(
    test_rejections: &[bool],
    legacy_already_forced: bool,
) -> AfterLadder {
    let all_rejected =
        !test_rejections.is_empty() && test_rejections.iter().all(|rejected| *rejected);
    if all_rejected && !legacy_already_forced {
        AfterLadder::RetryLegacy
    } else {
        AfterLadder::GiveUp
    }
}

/// Runs `attempt` on each candidate in order and returns the first success with its candidate.
///
/// Every failure is handed to `on_fail` with its reason, and then the next candidate is tried. The
/// attempt owns what it builds, so a failed attempt has already dropped its resources when it returns.
/// When all candidates fail, every typed failure comes back in order.
pub(super) fn first_working<F: Copy, T, E: std::fmt::Display>(
    candidates: &[F],
    mut attempt: impl FnMut(F) -> Result<T, E>,
    mut on_fail: impl FnMut(F, &str),
) -> Result<(F, T), Vec<(F, E)>> {
    let mut failures = Vec::new();
    for &candidate in candidates {
        match attempt(candidate) {
            Ok(value) => return Ok((candidate, value)),
            Err(error) => {
                on_fail(candidate, &error.to_string());
                failures.push((candidate, error));
            }
        }
    }
    Err(failures)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// P5: the greedy choice takes CRTC 1 for the first connector and leaves the second with nothing.
    /// The search gives the first connector its second option so both connectors get a CRTC.
    #[test]
    fn two_connectors_sharing_one_crtc_backtrack_to_a_full_assignment() {
        let options = vec![vec![1u32, 2], vec![1]];
        assert_eq!(assign_crtcs(&options, &[]), vec![Some(2), Some(1)]);
    }

    #[test]
    fn three_connectors_in_a_chain_all_get_distinct_crtcs() {
        let options = vec![vec![1u32, 2], vec![2, 3], vec![1, 3]];
        let assigned = assign_crtcs(&options, &[]);
        assert!(assigned.iter().all(Option::is_some), "{assigned:?}");
        let mut ids: Vec<u32> = assigned.iter().flatten().copied().collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 3, "{assigned:?}");
    }

    /// P5: when every connector can take the same CRTCs, the earlier option wins.
    #[test]
    fn preference_order_is_kept_when_greedy_already_works() {
        assert_eq!(
            assign_crtcs(&[vec![1u32, 2], vec![1, 2]], &[]),
            vec![Some(1), Some(2)]
        );
        assert_eq!(assign_crtcs(&[vec![2u32, 1]], &[]), vec![Some(2)]);
    }

    /// P5: a CRTC already driving an output is never handed out again.
    #[test]
    fn used_crtcs_are_excluded() {
        assert_eq!(assign_crtcs(&[vec![1u32, 2]], &[1]), vec![Some(2)]);
    }

    /// P5: no free CRTC leaves the connector without one, and nothing panics.
    #[test]
    fn no_free_crtc_gives_none() {
        assert_eq!(assign_crtcs(&[vec![1u32]], &[1]), vec![None]);
        assert_eq!(assign_crtcs(&[Vec::<u32>::new()], &[]), vec![None]);
    }

    /// P5: with more connectors than CRTCs, the most connectors that can get one do, and the rest
    /// are left out rather than the search failing.
    #[test]
    fn more_connectors_than_crtcs_gives_the_maximum() {
        let assigned = assign_crtcs(&[vec![1u32], vec![1], vec![1]], &[]);
        assert_eq!(assigned.iter().filter(|c| c.is_some()).count(), 1);
        assert_eq!(assigned.iter().filter(|c| c.is_none()).count(), 2);
    }

    /// P5: the search is bounded. 40 connectors over four CRTCs cannot all be covered, and the search
    /// returns the best assignment within its step budget.
    #[test]
    fn search_is_bounded_when_no_full_assignment_exists() {
        let options: Vec<Vec<u32>> = (0..40).map(|_| vec![1, 2, 3, 4]).collect();
        let assigned = assign_crtcs(&options, &[]);
        assert_eq!(assigned.len(), 40);
        assert_eq!(assigned.iter().filter(|c| c.is_some()).count(), 4);
    }

    #[test]
    fn empty_input_gives_empty_output() {
        assert_eq!(assign_crtcs::<u32>(&[], &[]), Vec::new());
    }

    /// S4: a scanout hint needs plane AND renderer support, so a format only one side has is dropped.
    #[test]
    fn scanout_hint_needs_plane_and_renderer_support() {
        let fmt = |code| Format {
            code,
            modifier: Modifier::Linear,
        };
        let planes = [fmt(Fourcc::Argb8888), fmt(Fourcc::Xbgr8888)];
        let renderer = [fmt(Fourcc::Argb8888), fmt(Fourcc::Xrgb8888)];
        let hint = crate::dmabuf::scanout_tranche_formats(&planes, &renderer);
        assert_eq!(hint, vec![fmt(Fourcc::Argb8888)]);
        assert_eq!(
            crate::dmabuf::scanout_tranche_formats(&[], &renderer),
            Vec::new()
        );
        assert_eq!(
            crate::dmabuf::scanout_tranche_formats(&planes, &[]),
            Vec::new()
        );
    }

    /// P1: modern hardware (plane advertises Argb8888) keeps the original order.
    #[test]
    fn plane_with_argb_tries_argb_first() {
        assert_eq!(
            scanout_format_order(true),
            [Fourcc::Argb8888, Fourcc::Xrgb8888]
        );
    }

    /// P1: a plane without Argb8888 tries Xrgb8888 first, with Argb8888 as the fallback.
    #[test]
    fn plane_without_argb_tries_xrgb_first() {
        assert_eq!(
            scanout_format_order(false),
            [Fourcc::Xrgb8888, Fourcc::Argb8888]
        );
    }

    /// P1: the first working format wins, and later candidates are never touched.
    #[test]
    fn first_working_stops_at_the_first_success() {
        let calls = RefCell::new(Vec::new());
        let picked = first_working(
            &[Fourcc::Argb8888, Fourcc::Xrgb8888],
            |format| {
                calls.borrow_mut().push(format);
                Ok::<_, String>(7)
            },
            |_, _| panic!("no failure expected"),
        );
        assert_eq!(picked.expect("works"), (Fourcc::Argb8888, 7));
        assert_eq!(*calls.borrow(), vec![Fourcc::Argb8888]);
    }

    /// P1: a failing first format is logged as a stage detail and the second one wins.
    #[test]
    fn failing_format_is_logged_and_the_next_one_wins() {
        let logged = RefCell::new(Vec::new());
        let picked = first_working(
            &[Fourcc::Xrgb8888, Fourcc::Argb8888],
            |format| match format {
                Fourcc::Xrgb8888 => Err("plane rejects it".to_owned()),
                _ => Ok(3),
            },
            |format, reason| logged.borrow_mut().push((format, reason.to_owned())),
        );
        assert_eq!(picked.expect("second works"), (Fourcc::Argb8888, 3));
        assert_eq!(
            *logged.borrow(),
            vec![(Fourcc::Xrgb8888, "plane rejects it".to_owned())]
        );
    }

    /// P1: when every format fails, every failure comes back in candidate order, and each was logged.
    #[test]
    fn all_formats_failing_reports_each_reason_in_order() {
        let attempts = Cell::new(0);
        let logged = Cell::new(0);
        let picked: Result<(Fourcc, u32), _> = first_working(
            &[Fourcc::Xrgb8888, Fourcc::Argb8888],
            |_| {
                attempts.set(attempts.get() + 1);
                Err::<u32, _>(format!("reject {}", attempts.get()))
            },
            |_, _| logged.set(logged.get() + 1),
        );
        assert_eq!(attempts.get(), 2);
        assert_eq!(logged.get(), 2);
        assert_eq!(
            picked.expect_err("all fail"),
            vec![
                (Fourcc::Xrgb8888, "reject 1".to_owned()),
                (Fourcc::Argb8888, "reject 2".to_owned()),
            ]
        );
    }

    fn rung(format: Fourcc, modifiers: Modifiers) -> ScanoutRung {
        ScanoutRung { format, modifiers }
    }

    /// #6: modern planes (Argb8888 advertised) keep their two rungs in the original order and get the
    /// linear rung last. Nothing before the third rung changed.
    #[test]
    fn ladder_keeps_the_modern_path_and_adds_a_linear_rung_last() {
        assert_eq!(
            scanout_ladder(true),
            [
                rung(Fourcc::Argb8888, Modifiers::Any),
                rung(Fourcc::Xrgb8888, Modifiers::Any),
                rung(Fourcc::Xrgb8888, Modifiers::LinearOnly),
            ]
        );
        assert_eq!(
            scanout_ladder(false),
            [
                rung(Fourcc::Xrgb8888, Modifiers::Any),
                rung(Fourcc::Argb8888, Modifiers::Any),
                rung(Fourcc::Xrgb8888, Modifiers::LinearOnly),
            ]
        );
    }

    /// #6: the linear rung keeps only the linear modifier; the others keep every modifier.
    #[test]
    fn linear_rung_admits_only_the_linear_modifier() {
        let linear = rung(Fourcc::Xrgb8888, Modifiers::LinearOnly);
        assert!(linear.allows(Modifier::Linear));
        assert!(!linear.allows(Modifier::I915_y_tiled));
        assert!(rung(Fourcc::Xrgb8888, Modifiers::Any).allows(Modifier::I915_y_tiled));
    }

    /// Item 7: the Xrgb linear-only rung must not advertise Argb8888 linear, and still admits its own
    /// fourcc in linear. A tiled Xrgb format is refused by the modifier rule.
    #[test]
    fn linear_rung_admits_only_its_own_fourcc_in_linear() {
        let linear = rung(Fourcc::Xrgb8888, Modifiers::LinearOnly);
        let argb_linear = Format {
            code: Fourcc::Argb8888,
            modifier: Modifier::Linear,
        };
        let xrgb_linear = Format {
            code: Fourcc::Xrgb8888,
            modifier: Modifier::Linear,
        };
        let xrgb_tiled = Format {
            code: Fourcc::Xrgb8888,
            modifier: Modifier::I915_y_tiled,
        };
        assert!(!linear.admits(argb_linear));
        assert!(linear.admits(xrgb_linear));
        assert!(!linear.admits(xrgb_tiled));
    }

    /// Item 7: the full rungs keep every fourcc and modifier they were given, so the modern
    /// tranche is unchanged.
    #[test]
    fn full_rungs_admit_every_fourcc_and_modifier() {
        let argb_tiled = Format {
            code: Fourcc::Argb8888,
            modifier: Modifier::I915_y_tiled,
        };
        let xrgb_linear = Format {
            code: Fourcc::Xrgb8888,
            modifier: Modifier::Linear,
        };
        assert!(rung(Fourcc::Argb8888, Modifiers::Any).admits(argb_tiled));
        assert!(rung(Fourcc::Argb8888, Modifiers::Any).admits(xrgb_linear));
    }

    /// #6: a plane where only the linear rung succeeds is started by the ladder, and the earlier rungs
    /// are each tried and logged first.
    #[test]
    fn ladder_starts_on_the_linear_rung_when_only_linear_scans_out() {
        let ladder = scanout_ladder(true);
        let attempted = RefCell::new(Vec::new());
        let picked = first_working(
            &ladder,
            |candidate| {
                attempted.borrow_mut().push(candidate);
                if candidate.modifiers == Modifiers::LinearOnly {
                    Ok(11)
                } else {
                    Err(RungFailure::other("plane rejects tiled".to_owned()))
                }
            },
            |_, _| {},
        );
        let (won, value) = picked.expect("the linear rung starts the output");
        assert_eq!(won, rung(Fourcc::Xrgb8888, Modifiers::LinearOnly));
        assert_eq!(value, 11);
        assert_eq!(attempted.borrow().len(), 3, "every earlier rung was tried");
    }

    /// #5: the legacy retry is asked for only when the kernel rejected every rung and the legacy
    /// interface is not already forced. One non-rejection, or a forced legacy run, gives up.
    #[test]
    fn legacy_retry_only_after_every_rung_is_rejected_by_the_kernel() {
        assert_eq!(
            after_failed_ladder(&[true, true, true], false),
            AfterLadder::RetryLegacy
        );
        assert_eq!(
            after_failed_ladder(&[true, false, true], false),
            AfterLadder::GiveUp,
            "a rung that failed for another reason says nothing about the interface"
        );
        assert_eq!(
            after_failed_ladder(&[true, true, true], true),
            AfterLadder::GiveUp,
            "a legacy process never asks for the retry again"
        );
        assert_eq!(after_failed_ladder(&[], false), AfterLadder::GiveUp);
    }

    /// #5: the rejection flag survives `first_working`, so the decision sees the kernel's answer per rung.
    #[test]
    fn rejections_reach_the_decision_per_rung() {
        let ladder = scanout_ladder(false);
        let failures = first_working(
            &ladder,
            |candidate| -> Result<(), RungFailure> {
                Err(RungFailure {
                    test_rejected: candidate.modifiers == Modifiers::Any,
                    reason: "state".to_owned(),
                })
            },
            |_, _| {},
        )
        .expect_err("every rung fails");
        let flags: Vec<bool> = failures.iter().map(|(_, f)| f.test_rejected).collect();
        assert_eq!(flags, vec![true, true, false]);
        assert_eq!(after_failed_ladder(&flags, false), AfterLadder::GiveUp);
    }
}

#[cfg(test)]
mod mode_fallback_tests {
    use super::*;
    use crate::output_layout::ModeCandidate;

    fn mode(width: i32, height: i32, refresh_mhz: i32) -> ModeCandidate {
        ModeCandidate {
            width,
            height,
            refresh_mhz,
            preferred: false,
        }
    }

    #[test]
    fn a_rejected_top_mode_falls_to_the_next_resolution_first() {
        let modes = [
            mode(3840, 2160, 60_000),
            mode(2560, 1440, 144_000),
            mode(1920, 1080, 60_000),
            mode(1920, 1080, 144_000),
            mode(1280, 720, 60_000),
        ];
        // 4K first, then 1440p, then the 1080p modes (fastest first), capped at MODE_FALLBACKS.
        assert_eq!(mode_attempt_order(&modes, 0), vec![0, 1, 3, 2]);
    }

    #[test]
    fn same_size_lower_refresh_is_a_fallback_but_higher_refresh_is_not() {
        let modes = [
            mode(1920, 1080, 60_000),
            mode(1920, 1080, 144_000),
            mode(3840, 2160, 60_000),
        ];
        // The 4K mode is higher, so it never becomes a fallback of the 1080p144 choice.
        assert_eq!(mode_attempt_order(&modes, 1), vec![1, 0]);
    }

    #[test]
    fn the_chosen_mode_is_always_first_and_the_list_is_capped() {
        let modes: Vec<ModeCandidate> = (1..=10)
            .map(|step| mode(320 * step, 240 * step, 60_000))
            .collect();
        let order = mode_attempt_order(&modes, 9);
        assert_eq!(order.len(), 1 + MODE_FALLBACKS);
        assert_eq!(order[0], 9);
        assert_eq!(order[1], 8, "the next lower size comes first");
    }

    #[test]
    fn an_out_of_range_choice_gives_no_attempts() {
        assert_eq!(mode_attempt_order(&[], 0), Vec::<usize>::new());
        assert_eq!(
            mode_attempt_order(&[mode(1920, 1080, 60_000)], 3),
            Vec::<usize>::new()
        );
    }

    #[test]
    fn a_connector_is_dropped_only_when_the_kernel_reports_disconnected() {
        assert!(connector_present::<()>(Ok(connector::State::Connected)));
        assert!(connector_present::<()>(Ok(connector::State::Unknown)));
        assert!(
            connector_present::<()>(Err(())),
            "a failed probe is transient and keeps the output"
        );
        assert!(!connector_present::<()>(Ok(connector::State::Disconnected)));
    }
}

#[cfg(test)]
mod power_gate_tests {
    use super::power_writes_allowed;

    #[test]
    fn power_writes_need_an_active_unpaused_session() {
        assert!(power_writes_allowed(false, true));
        assert!(!power_writes_allowed(true, true), "paused seat");
        assert!(!power_writes_allowed(false, false), "VT switched away");
        assert!(!power_writes_allowed(true, false));
    }
}

#[cfg(test)]
mod removed_owner_tests {
    use super::owned_by_removed;

    #[test]
    fn only_windows_whose_owner_is_not_live_are_selected() {
        let live = vec!["DP-1".to_owned()];
        assert!(owned_by_removed(Some("DP-2"), &live));
        assert!(!owned_by_removed(Some("DP-1"), &live));
        assert!(!owned_by_removed(None, &live));
        // Empty live set (primary card lost): every owned window is selected.
        assert!(owned_by_removed(Some("DP-1"), &[]));
    }

    #[test]
    fn rebuild_keeps_fullscreen_on_a_connector_that_came_back() {
        // Drop-then-rescan: DP-2 was a surface before the reset and is live again, so it is kept.
        let live = vec!["DP-1".to_owned(), "DP-2".to_owned()];
        assert!(!owned_by_removed(Some("DP-2"), &live));
    }
}

#[cfg(test)]
mod layout_row_tests {
    use super::push_layout_row;
    use crate::model::Rect;

    /// A mode-less output between two live ones must not shift the later output's index.
    #[test]
    fn modeless_output_leaves_both_rows_and_later_indices_stay_aligned() {
        let mut names: Vec<String> = Vec::new();
        let mut rects: Vec<Rect> = Vec::new();
        push_layout_row(
            &mut names,
            &mut rects,
            "A".to_owned(),
            Some(Rect::new(0, 0, 1920, 1080)),
        );
        push_layout_row(&mut names, &mut rects, "B".to_owned(), None);
        push_layout_row(
            &mut names,
            &mut rects,
            "C".to_owned(),
            Some(Rect::new(1920, 0, 2560, 1440)),
        );
        assert_eq!(names.len(), rects.len());
        let index = names.iter().position(|name| name == "C").unwrap();
        assert_eq!(rects[index], Rect::new(1920, 0, 2560, 1440));
        assert_eq!(names, ["A", "C"]);
    }
}
