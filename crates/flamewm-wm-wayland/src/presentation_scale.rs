//! `wp_fractional_scale_v1` and `wp_presentation` for the nested winit compositor.
//!
//! Fractional scale advertises the output's own scale, so clients render at the size the output
//! actually uses. Presentation feedback is reported right after each frame is submitted, on the
//! monotonic clock; the nested host window has no vblank timestamp to report.

#[cfg(feature = "drm")]
use std::cell::RefCell;
#[cfg(feature = "drm")]
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use smithay::delegate_fractional_scale;
use smithay::delegate_presentation;
use smithay::desktop::utils::{
    OutputPresentationFeedback, take_presentation_feedback_surface_tree,
};
use smithay::desktop::{PopupManager, layer_map_for_output};
use smithay::output::{Output, Scale};
use smithay::reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback;
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Clock, Monotonic, Transform};
use smithay::wayland::compositor::{send_surface_state, with_states};
use smithay::wayland::fractional_scale::{
    FractionalScaleHandler, FractionalScaleManagerState, with_fractional_scale,
};
use smithay::wayland::presentation::{PresentationState, Refresh};

use crate::state::State;

/// Linux `CLOCK_MONOTONIC`, the clock `wp_presentation` advertises to clients.
pub const PRESENTATION_CLOCK_ID: u32 = 1;

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[cfg(feature = "drm")]
thread_local! {
    /// Last raw kernel vblank counter per output, with its extended 64-bit value. Kept per CRTC so
    /// each output's sequence is its own and never regresses across the u32 wrap.
    static VBLANK_SEQUENCE: RefCell<HashMap<String, (u32, u64)>> = RefCell::new(HashMap::new());
}

/// Extends a 32-bit kernel vblank counter to a 64-bit one across wrap-around. `last` is the previous
/// `(raw, extended)` pair for the same output, `None` for the first sample. A forward step (including
/// across `u32::MAX` to 0) adds its distance. A backward step is a counter reset, not a real rewind:
/// it advances by one so the sequence stays strictly increasing and never jumps forward by ~2^32.
#[cfg_attr(not(feature = "drm"), allow(dead_code))] // live only on the drm backend
pub fn extend_sequence(last: Option<(u32, u64)>, raw: u32) -> u64 {
    match last {
        None => u64::from(raw),
        Some((prev_raw, prev_ext)) => {
            let forward = raw.wrapping_sub(prev_raw);
            if forward < 0x8000_0000 {
                prev_ext.wrapping_add(u64::from(forward))
            } else {
                prev_ext.wrapping_add(1)
            }
        }
    }
}

/// Registers both globals. The managers only own their globals, so they are not kept.
pub fn init(display: &DisplayHandle) {
    let _fractional = FractionalScaleManagerState::new::<State>(display);
    let _presentation = PresentationState::new::<State>(display, PRESENTATION_CLOCK_ID);
}

/// The output scale for a saved percent (100..=200 in 5% steps, validated by the settings parser).
///
/// 100 keeps the integer scale, so the default output is unchanged. Surfaces learn the scale
/// through `new_fractional_scale`, which reads it from the output.
pub fn output_scale(percent: u16) -> Scale {
    if percent == 100 {
        Scale::Integer(1)
    } else {
        Scale::Fractional(f64::from(percent) / 100.0)
    }
}

/// Logical size of a physical mode at the output scale given in percent (see [`output_scale`]).
pub fn logical_output_size(physical: (i32, i32), percent: u16) -> (i32, i32) {
    crate::output_layout::logical_size(physical, percent)
}

/// Frame period for an output mode given in millihertz, rounded to the nearest nanosecond.
/// A zero rate is treated as 1 mHz.
pub fn refresh_period(millihertz: i32) -> Duration {
    let mhz = u64::from(millihertz.max(1).unsigned_abs());
    Duration::from_nanos((1_000_000_000_000 + mhz / 2) / mhz)
}

/// The `wp_presentation` refresh for an output: its exact period, or unknown (zero on the wire)
/// when the output has no current mode. Never a guessed rate.
fn refresh_for(current_mode_mhz: Option<i32>) -> Refresh {
    match current_mode_mhz {
        Some(mhz) => Refresh::Fixed(refresh_period(mhz)),
        None => Refresh::Unknown,
    }
}

/// Feedback flags for a vblank. `HwClock` and `HwCompletion` are claimed only when the timestamp
/// came from the kernel flip event; a clock read in userspace is not a hardware timestamp.
#[cfg_attr(not(feature = "drm"), allow(dead_code))] // live only on the drm backend
fn vblank_kind(kernel_time: bool) -> wp_presentation_feedback::Kind {
    if kernel_time {
        wp_presentation_feedback::Kind::Vsync
            | wp_presentation_feedback::Kind::HwClock
            | wp_presentation_feedback::Kind::HwCompletion
    } else {
        wp_presentation_feedback::Kind::Vsync
    }
}

impl FractionalScaleHandler for State {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        let scale = self.surface_scale(&surface);
        with_states(&surface, |states| {
            with_fractional_scale(states, |fractional| fractional.set_preferred_scale(scale));
        });
    }
}

delegate_fractional_scale!(State);
delegate_presentation!(State);

/// Toplevels and their popups.
fn window_surfaces(state: &State) -> Vec<WlSurface> {
    let mut surfaces = Vec::new();
    for (_, top) in &state.toplevels {
        let surface = top.wl_surface();
        surfaces.push(surface.clone());
        surfaces.extend(
            PopupManager::popups_for_surface(surface).map(|(popup, _)| popup.wl_surface().clone()),
        );
    }
    surfaces
}

/// Every surface whose scale follows an output: windows, popups, and layer surfaces on any output.
/// Layer surfaces are not limited to the primary's layer map, so a panel on a second output counts.
/// Popups of layer surfaces (menus from a panel) are included, as they are for toplevels.
fn scaled_surfaces(state: &State) -> Vec<WlSurface> {
    let mut surfaces = window_surfaces(state);
    for layer in state.layer_shell.layer_surfaces() {
        let surface = layer.wl_surface();
        surfaces.push(surface.clone());
        surfaces.extend(
            PopupManager::popups_for_surface(surface).map(|(popup, _)| popup.wl_surface().clone()),
        );
    }
    surfaces
}

/// Output scales and the output each mapped surface sits on, taken before a scale change.
#[cfg_attr(not(feature = "drm"), allow(dead_code))] // live only where the drm backend sets scale
pub struct ScaleSnapshot {
    outputs: Vec<(String, f64)>,
    surfaces: Vec<(WlSurface, String)>,
}

/// Snapshots the scale and the mapped surfaces of the compositor's output.
#[cfg_attr(not(feature = "drm"), allow(dead_code))] // live only where the drm backend sets scale
pub fn scale_snapshot(state: &State) -> ScaleSnapshot {
    ScaleSnapshot {
        outputs: scale_table(state),
        surfaces: scaled_surfaces(state)
            .into_iter()
            .map(|surface| {
                let name = state.output_name_of(&surface);
                (surface, name)
            })
            .collect(),
    }
}

/// Scale of every output by name. The primary's entry is its live scale, so a change made just
/// before the snapshot is seen; the other outputs come from the last layout sync.
#[cfg_attr(not(feature = "drm"), allow(dead_code))] // live only where the drm backend sets scale
fn scale_table(state: &State) -> Vec<(String, f64)> {
    let primary = state.output.name();
    let mut table = state.output_scales.clone();
    match table.iter_mut().find(|(name, _)| *name == primary) {
        Some(entry) => entry.1 = state.output_scale(),
        None => table.push((primary, state.output_scale())),
    }
    table
}

/// Re-sends the scale to every surface whose output scale changed since `before`.
///
/// Call after the output's scale is set; a surface whose scale is unchanged gets nothing.
#[cfg_attr(not(feature = "drm"), allow(dead_code))] // live only where the drm backend sets scale
pub fn notify_scale_change(state: &State, before: &ScaleSnapshot) {
    let after = scale_snapshot(state);
    for notice in scale_notices(
        &before.outputs,
        &after.outputs,
        &before.surfaces,
        &after.surfaces,
    ) {
        with_states(&notice.surface, |states| {
            with_fractional_scale(states, |fractional| {
                fractional.set_preferred_scale(notice.scale);
            });
            send_surface_state(
                &notice.surface,
                states,
                buffer_scale(notice.scale),
                Transform::Normal,
            );
        });
    }
}

/// A scale to send to one surface.
#[cfg_attr(not(feature = "drm"), allow(dead_code))] // live only where the drm backend sets scale
#[derive(Debug, Clone, PartialEq)]
pub struct ScaleNotice<S> {
    pub surface: S,
    pub scale: f64,
}

/// The surfaces that must learn a new scale, given outputs and surface placement before and after.
///
/// A surface is notified when the scale of its output now differs from the scale of the output it
/// was on before, so a surface moved to another output is included. A surface absent from
/// `surfaces_before` is new and left to the creation path, and an unchanged scale yields nothing.
#[cfg_attr(not(feature = "drm"), allow(dead_code))] // live only where the drm backend sets scale
pub fn scale_notices<S, K>(
    outputs_before: &[(K, f64)],
    outputs_after: &[(K, f64)],
    surfaces_before: &[(S, K)],
    surfaces_after: &[(S, K)],
) -> Vec<ScaleNotice<S>>
where
    S: Clone + PartialEq,
    K: PartialEq,
{
    let scale_of = |outputs: &[(K, f64)], key: &K| {
        outputs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, scale)| *scale)
    };
    surfaces_after
        .iter()
        .filter_map(|(surface, now)| {
            let (_, was) = surfaces_before.iter().find(|(s, _)| s == surface)?;
            let scale = scale_of(outputs_after, now)?;
            (scale_of(outputs_before, was) != Some(scale)).then(|| ScaleNotice {
                surface: surface.clone(),
                scale,
            })
        })
        .collect()
}

/// The integer `wl_surface.preferred_buffer_scale` for a fractional output scale.
///
/// Rounded up, so buffers are never shown below the output's density; never below 1.
#[cfg_attr(not(feature = "drm"), allow(dead_code))] // live only where the drm backend sets scale
pub fn buffer_scale(scale: f64) -> i32 {
    (scale.ceil() as i32).max(1)
}

/// Gathers the presentation feedback of every surface this frame presents on `output`.
///
/// Call before the frame is submitted, so the callbacks belong to the frame being drawn.
///
/// One pass over the owners, no intermediate surface list: this runs on every painted frame and the
/// old path built a `Vec<WlSurface>` (one clone per surface, plus one `Vec` per popup tree) only to
/// iterate it once. Hidden windows (other workspace, minimised) are skipped along with their
/// popups: their frame was never presented on this output, so reporting it would both tell the
/// client a lie about presentation and keep its pipeline drawing off screen.
pub fn collect_feedback(state: &State, output: &Output) -> OutputPresentationFeedback {
    let mut feedback = OutputPresentationFeedback::new(output);
    // A hidden window's feedback is taken (so it never piles up on the surface) into a scratch set that is
    // dropped: it was never presented, so nothing may report it. `new` allocates nothing until a take.
    let mut discarded = OutputPresentationFeedback::new(output);
    for (id, top) in &state.toplevels {
        let surface = top.wl_surface();
        if state.model.is_hidden(*id) {
            take_tree(surface, output, &mut discarded);
            take_popups(surface, output, &mut discarded);
            continue;
        }
        // A window on another output is presented on that output's flip, not this one.
        if !on_output(state, surface, output) {
            continue;
        }
        take_tree(surface, output, &mut feedback);
        take_popups(surface, output, &mut feedback);
    }
    // X11 windows are presented like toplevels (their wl_surface is the commit target); they had no feedback before.
    for (id, window) in &state.x11 {
        let Some(surface) = window.wl_surface() else {
            continue;
        };
        if state.model.is_hidden(*id) {
            take_tree(&surface, output, &mut discarded);
            continue;
        }
        if !on_output(state, &surface, output) {
            continue;
        }
        take_tree(&surface, output, &mut feedback);
    }
    for layer in layer_map_for_output(output).layers() {
        let surface = layer.layer_surface().wl_surface();
        take_tree(surface, output, &mut feedback);
        take_popups(surface, output, &mut feedback);
    }
    feedback
}

/// True when `surface`'s root sits on `output`. Compares `Output` handles by pointer, so the check
/// allocates nothing; an unmapped surface belongs to the primary output, as `output_name_of` says.
fn on_output(state: &State, surface: &WlSurface, output: &Output) -> bool {
    let key = smithay::reexports::wayland_server::Resource::id(surface);
    let owner = match state.surface_outputs.output_of(&key) {
        Some(name) => state.output_handle_ref(name),
        None => &state.output,
    };
    owner == output
}

fn take_tree(surface: &WlSurface, output: &Output, feedback: &mut OutputPresentationFeedback) {
    take_presentation_feedback_surface_tree(
        surface,
        feedback,
        |_, _| Some(output.clone()),
        |_, _| wp_presentation_feedback::Kind::empty(),
    );
}

fn take_popups(surface: &WlSurface, output: &Output, feedback: &mut OutputPresentationFeedback) {
    for (popup, _) in PopupManager::popups_for_surface(surface) {
        take_tree(popup.wl_surface(), output, feedback);
    }
}

/// Reports the collected feedback as presented now (nested host: no hardware timestamp).
pub fn presented(feedback: OutputPresentationFeedback, output: &Output) {
    let seq = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    report(
        feedback,
        output,
        monotonic_now(),
        seq,
        wp_presentation_feedback::Kind::empty(),
    );
}

fn monotonic_now() -> Duration {
    Clock::<Monotonic>::new().now().into()
}

/// Reports the collected feedback as presented at the DRM vblank that completed its flip.
///
/// `time` is the kernel's `CLOCK_MONOTONIC` flip time; a realtime-stamped device has none, so the
/// clock is read instead. `sequence` is the kernel's 32-bit vblank counter for the CRTC, `None` when
/// the flip completed without a vblank event. Only a real vblank earns the vblank flags; without one
/// the feedback carries no flags and the last extended sequence, never a forged zero.
#[cfg(feature = "drm")]
pub fn presented_on_vblank(
    feedback: OutputPresentationFeedback,
    output: &Output,
    time: Option<Duration>,
    sequence: Option<u32>,
) {
    let key = output.name();
    let (seq, kind) = match sequence {
        Some(raw) => {
            let seq = VBLANK_SEQUENCE.with(|cell| {
                let mut map = cell.borrow_mut();
                let next = extend_sequence(map.get(&key).copied(), raw);
                map.insert(key, (raw, next));
                next
            });
            (seq, vblank_kind(time.is_some()))
        }
        None => {
            let last = VBLANK_SEQUENCE.with(|cell| cell.borrow().get(&key).map(|&(_, ext)| ext));
            (last.unwrap_or(0), wp_presentation_feedback::Kind::empty())
        }
    };
    let time = vblank_time(time, monotonic_now());
    report(feedback, output, time, seq, kind);
}

#[cfg(feature = "drm")]
/// The timestamp a vblank is reported at: the kernel flip time, or `now` when there is none.
fn vblank_time(kernel: Option<Duration>, now: Duration) -> Duration {
    kernel.unwrap_or(now)
}

fn report(
    mut feedback: OutputPresentationFeedback,
    output: &Output,
    time: Duration,
    seq: u64,
    kind: wp_presentation_feedback::Kind,
) {
    let refresh = refresh_for(output.current_mode().map(|mode| mode.refresh));
    feedback.presented::<_, Monotonic>(time, refresh, seq, kind);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "drm")]
    #[test]
    fn vblank_uses_kernel_flip_time_when_monotonic() {
        let flip = Duration::from_millis(5_000);
        assert_eq!(vblank_time(Some(flip), Duration::from_millis(9_999)), flip);
    }

    #[cfg(feature = "drm")]
    #[test]
    fn vblank_falls_back_to_now_without_kernel_time() {
        let now = Duration::from_millis(42);
        assert_eq!(vblank_time(None, now), now);
    }

    #[test]
    fn refresh_period_rounds_to_nearest_nanosecond() {
        // 1e12 / 60000 = 16_666_666.67 ns: nearest is ...667, not the truncated ...666.
        assert_eq!(refresh_period(60_000), Duration::from_nanos(16_666_667));
        // 1e12 / 59940 = 16_683_350.02 ns.
        assert_eq!(refresh_period(59_940), Duration::from_nanos(16_683_350));
        assert_eq!(refresh_period(144_000), Duration::from_nanos(6_944_444));
    }

    #[test]
    fn zero_refresh_does_not_divide_by_zero() {
        assert_eq!(refresh_period(0), Duration::from_secs(1_000));
    }

    #[test]
    fn missing_mode_reports_unknown_refresh_not_a_guess() {
        assert!(matches!(refresh_for(None), Refresh::Unknown));
        assert_eq!(
            refresh_for(Some(60_000)),
            Refresh::Fixed(Duration::from_nanos(16_666_667))
        );
    }

    #[test]
    fn vblank_claims_hardware_flags_only_with_kernel_time() {
        let hw = wp_presentation_feedback::Kind::Vsync
            | wp_presentation_feedback::Kind::HwClock
            | wp_presentation_feedback::Kind::HwCompletion;
        assert_eq!(vblank_kind(true), hw);
        assert_eq!(vblank_kind(false), wp_presentation_feedback::Kind::Vsync);
    }

    #[test]
    fn sequence_starts_at_the_raw_counter() {
        assert_eq!(extend_sequence(None, 7), 7);
        assert_eq!(extend_sequence(None, u32::MAX), u64::from(u32::MAX));
    }

    #[test]
    fn sequence_keeps_counting_across_the_u32_wrap() {
        let last = Some((u32::MAX - 1, 10_000_000_000));
        assert_eq!(extend_sequence(last, u32::MAX), 10_000_000_001);
        // Wrap to zero is one more vblank, not a rewind to 0 and not a 2^32 jump.
        assert_eq!(
            extend_sequence(Some((u32::MAX, 10_000_000_001)), 0),
            10_000_000_002
        );
        assert_eq!(extend_sequence(Some((0, 4_294_967_296)), 3), 4_294_967_299);
    }

    #[test]
    fn sequence_never_regresses_on_a_counter_reset() {
        // A backward step is treated as one vblank forward, never as a 2^32-sized forward jump.
        assert_eq!(extend_sequence(Some((500, 900)), 499), 901);
        assert_eq!(extend_sequence(Some((500, 900)), 500), 900);
    }

    #[test]
    fn default_scale_stays_integer_one() {
        assert!(matches!(output_scale(100), Scale::Integer(1)));
    }

    #[test]
    fn saved_percent_becomes_fractional_scale() {
        match output_scale(125) {
            Scale::Fractional(scale) => assert!((scale - 1.25).abs() < f64::EPSILON),
            other => panic!("expected fractional scale, got {other:?}"),
        }
    }

    #[test]
    fn presentation_clock_is_linux_monotonic() {
        assert_eq!(PRESENTATION_CLOCK_ID, 1);
    }

    fn notices(
        outputs_before: &[(&'static str, f64)],
        outputs_after: &[(&'static str, f64)],
        surfaces_before: &[(u32, &'static str)],
        surfaces_after: &[(u32, &'static str)],
    ) -> Vec<(u32, f64)> {
        scale_notices(
            outputs_before,
            outputs_after,
            surfaces_before,
            surfaces_after,
        )
        .into_iter()
        .map(|notice| (notice.surface, notice.scale))
        .collect()
    }

    #[test]
    fn unchanged_scale_sends_nothing() {
        let outputs = [("out", 1.25)];
        let surfaces = [(1, "out"), (2, "out")];
        assert_eq!(notices(&outputs, &outputs, &surfaces, &surfaces).len(), 0);
    }

    #[test]
    fn scale_change_reaches_every_surface_on_that_output() {
        let before = [("out", 1.0)];
        let after = [("out", 1.25)];
        let surfaces = [(1, "out"), (2, "out")];
        assert_eq!(
            notices(&before, &after, &surfaces, &surfaces),
            vec![(1, 1.25), (2, 1.25)]
        );
    }

    #[test]
    fn scale_change_skips_surfaces_on_other_outputs() {
        let before = [("a", 1.0), ("b", 1.0)];
        let after = [("a", 2.0), ("b", 1.0)];
        let surfaces = [(1, "a"), (2, "b")];
        assert_eq!(
            notices(&before, &after, &surfaces, &surfaces),
            vec![(1, 2.0)]
        );
    }

    #[test]
    fn surface_moved_to_output_with_other_scale_is_notified() {
        let outputs = [("a", 1.0), ("b", 2.0)];
        let before = [(1, "a")];
        let after = [(1, "b")];
        assert_eq!(notices(&outputs, &outputs, &before, &after), vec![(1, 2.0)]);
    }

    #[test]
    fn surface_moved_to_output_with_same_scale_is_not_notified() {
        let outputs = [("a", 1.5), ("b", 1.5)];
        let before = [(1, "a")];
        let after = [(1, "b")];
        assert_eq!(notices(&outputs, &outputs, &before, &after).len(), 0);
    }

    #[test]
    fn new_surface_is_left_to_creation_path() {
        let outputs = [("out", 1.0)];
        let before: [(u32, &str); 0] = [];
        let after = [(1, "out")];
        assert_eq!(notices(&outputs, &outputs, &before, &after).len(), 0);
    }

    #[test]
    fn buffer_scale_rounds_up_and_stays_positive() {
        assert_eq!(buffer_scale(1.0), 1);
        assert_eq!(buffer_scale(1.25), 2);
        assert_eq!(buffer_scale(2.0), 2);
        assert_eq!(buffer_scale(0.0), 1);
    }
}
