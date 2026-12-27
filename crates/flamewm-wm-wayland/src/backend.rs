//! Backend selection and init: the native/tty fallback chain and the nested winit window.
//!
//! Code moved out of `main.rs` by responsibility; no logic, stage text or exit code changed. The
//! event loop that consumes these handles stays in the binary root and sees every item through the
//! crate-root re-export. `.vendor/smithay-master/anvil/src/main.rs` is the reference for the split:
//! `main` is a thin dispatcher and each backend runner lives in a named module.

use std::error::Error;

use smithay::backend::renderer::glow::GlowRenderer;
use smithay::backend::winit::{WinitEvent, init_from_attributes};
use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::winit::dpi::PhysicalSize;
use smithay::reexports::winit::window::WindowAttributes;
use smithay::utils::Transform;

#[cfg(feature = "drm")]
use crate::drm;
#[cfg(feature = "drm")]
use crate::native_init_failure_detail;
use crate::state::State;
use crate::{
    Stage, StageStatus, append_headless_entry_record, backend_failure_log_path,
    record_backend_failure, stage_line, stage_reported,
};
use crate::{control, dmabuf, presentation_scale, profile, render};

/// Name of the primary output before any backend has initialised. It is replaced by the real name
/// (`rename_primary_output`) as the first backend step, so no client ever sees it on a running
/// compositor; the old static `flamewm-winit` label named a backend that was often not running.
pub(crate) const PENDING_OUTPUT_NAME: &str = "pending-1";
/// Primary output name for the nested winit window.
pub(crate) const NESTED_OUTPUT_NAME: &str = "winit-1";
/// Primary output name for the socket-only headless run.
pub(crate) const HEADLESS_OUTPUT_NAME: &str = "headless-1";

/// The DRM connector name, e.g. `eDP-1` or `HDMI-A-1`: the kernel interface name and its id.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) fn drm_output_name(interface: &str, interface_id: u32) -> String {
    format!("{interface}-{interface_id}")
}

/// Which compositor backend this process runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Backend {
    /// Tty backend: logind session, DRM/KMS, libinput.
    Native,
    /// Window on the host session (winit).
    Nested,
}

impl Backend {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Nested => "nested",
        }
    }
}

impl Default for Backend {
    /// The backend a build would choose with no override.
    fn default() -> Self {
        if cfg!(feature = "drm") {
            Self::Native
        } else {
            Self::Nested
        }
    }
}

/// Backend selection. Only the explicit override and the compiled feature decide; there is no
/// inference from `DISPLAY` or `WAYLAND_DISPLAY` anywhere in this crate.
pub(crate) fn select_backend(explicit: Option<&str>) -> Backend {
    match explicit.map(str::trim).filter(|value| !value.is_empty()) {
        Some("drm" | "native") => Backend::Native,
        Some("winit" | "nested") => Backend::Nested,
        Some(_unknown) => Backend::default(),
        None => Backend::default(),
    }
}

/// Outcome of a backend init attempt in the native → nested → headless fallback chain. The step is
/// part of the variant so the fallback rule is a pure mapping, not a read of process state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BackendFallbackOutcome {
    /// Native (tty) init succeeded; no fallback is needed.
    #[cfg(test)]
    NativeOk,
    /// Native init failed; the nested backend is the next step.
    #[cfg(test)]
    NativeFailed,
    /// Nested (winit) init succeeded after a native failure.
    #[cfg(test)]
    NestedOk,
    /// Nested init failed after a native failure; only the headless step is left.
    NestedFailed,
}

/// The step the compositor runner takes after a backend init outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NextBackend {
    /// Keep the backend that is already running; start nothing else.
    #[cfg(test)]
    Keep,
    /// Attempt the nested winit backend.
    #[cfg(test)]
    Nested,
    /// Keep the Wayland socket alive with no rendering backend.
    Headless,
}

/// Pure fallback rule: an init outcome in, the next backend out. It does no I/O and mutates no
/// state; the caller starts the returned backend and appends the record for the stage that failed.
pub(crate) fn next_backend(outcome: BackendFallbackOutcome) -> NextBackend {
    match outcome {
        #[cfg(test)]
        BackendFallbackOutcome::NativeOk => NextBackend::Keep,
        #[cfg(test)]
        BackendFallbackOutcome::NativeFailed => NextBackend::Nested,
        #[cfg(test)]
        BackendFallbackOutcome::NestedOk => NextBackend::Keep,
        BackendFallbackOutcome::NestedFailed => NextBackend::Headless,
    }
}

/// A native request in a build without the `drm` feature is a recoverable init failure, not a
/// reason to end the session: the nested backend can still own a window and serve the socket.
pub(crate) fn native_unavailable_falls_back(backend: Backend, drm_compiled: bool) -> bool {
    backend == Backend::Native && !drm_compiled
}

/// The four native prerequisites that can be missing when the tty backend starts. Every field is an
/// observation made by the caller; the chooser itself never touches a device, bus or environment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NativeAvailability {
    pub(crate) drm_device: bool,
    pub(crate) logind_seat: bool,
    pub(crate) drm_master: bool,
    pub(crate) input_devices: bool,
}

impl NativeAvailability {
    /// All prerequisites present: nothing to recover from.
    pub(crate) const fn complete() -> Self {
        Self {
            drm_device: true,
            logind_seat: true,
            drm_master: true,
            input_devices: true,
        }
    }

    /// Maps the stage a native init failed at onto the prerequisite it could not obtain. The other
    /// facts stay at their complete values: the caller only claims the gap it actually observed.
    pub(crate) fn from_failed_stage(stage: &str) -> Self {
        let mut facts = Self::complete();
        match stage {
            "seat" => facts.logind_seat = false,
            "drm" | "outputs" => {
                facts.drm_device = false;
                facts.drm_master = false;
            }
            "libinput" => facts.input_devices = false,
            _ => facts.drm_device = false,
        }
        facts
    }
}

/// What the runner does with a native start that lost a prerequisite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NativeFallbackDecision {
    /// Nothing missing: keep the tty backend that is already running.
    KeepNative,
    /// A recoverable hardware gap: start the nested winit window instead.
    NestedWinit,
    /// No logind seat means there is no session to hand back; exit with this clear code.
    ExitWithCode(i32),
}

/// Exit code for a native start with no logind seat. Distinct from the generic startup error (1) so
/// a session wrapper can tell "no seat" from every other failure.
pub(crate) const EXIT_NO_SEAT: i32 = 2;

/// Exit code when another compositor (Plasma/kwin, GNOME) holds DRM master. Distinct from 1
/// (generic) and 2 (no seat) so the session wrapper records `stage=drm status=skip
/// cause=drm_master_busy` and moves on to nested/x11 at once, with no retry.
pub(crate) const EXIT_DRM_MASTER_BUSY: i32 = 9;

/// Marker carried in the start error text when another process holds DRM master on every card.
/// Defined here, not in the feature-gated `drm` module, because `main` matches on it in all builds.
pub(crate) const DRM_MASTER_BUSY: &str = "drm_master_busy";

/// Pure fallback chooser: availability facts in, one decision out. No I/O, no process state and no
/// panic path, so every combination of missing resources has a defined, testable outcome.
pub(crate) fn choose_native_fallback(facts: NativeAvailability) -> NativeFallbackDecision {
    if facts == NativeAvailability::complete() {
        return NativeFallbackDecision::KeepNative;
    }
    if !facts.logind_seat {
        return NativeFallbackDecision::ExitWithCode(EXIT_NO_SEAT);
    }
    NativeFallbackDecision::NestedWinit
}

/// The `--capabilities` payload. Exactly three lines, in this order, never embellished: the
/// packaging gate greps `drm_compiled=true` literally.
pub(crate) fn capabilities_text() -> String {
    format!(
        "flamewm-capabilities=1\ndrm_compiled={}\nbackend={}\n",
        cfg!(feature = "drm"),
        Backend::default().name()
    )
}

/// Backend handle held for the whole run; `Drop` finishes the DRM backend so a failing startup
/// path, a panic and a normal exit all release DRM master and the logind session exactly once.
#[cfg(feature = "drm")]
pub(crate) struct NativeSession(Option<drm::DrmHandle>);

#[cfg(feature = "drm")]
impl Drop for NativeSession {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            drm::finish(&handle);
        }
    }
}

/// Placeholder for builds without the `drm` feature, where the native backend never starts.
#[cfg(not(feature = "drm"))]
pub(crate) struct NativeSession;

/// A recoverable backend-init failure. `run` matches this type to try the next backend; unrelated
/// errors still propagate to `main` and abort startup.
#[derive(Debug)]
pub(crate) struct BackendInitError {
    pub(crate) stage: String,
    pub(crate) cause: String,
}

impl std::fmt::Display for BackendInitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} backend init failed: {}", self.stage, self.cause)
    }
}

impl Error for BackendInitError {}

/// Starts the native (tty) backend. On failure the `drm` module already released its devices, the
/// failing stage wrote a failure record, and the distinct error lets `run` fall back.
pub(crate) fn start_native(
    state: &mut State,
    handle: &LoopHandle<'static, State>,
) -> Result<NativeSession, BackendInitError> {
    #[cfg(feature = "drm")]
    {
        match drm::init(state, handle) {
            Ok(drm_handle) => Ok(NativeSession(Some(drm_handle))),
            Err(error) => {
                let cause = native_init_failure_detail(&error.to_string());
                stage_line(Stage::Drm, StageStatus::Fail, &cause);
                Err(BackendInitError {
                    stage: Stage::Drm.name().to_owned(),
                    cause,
                })
            }
        }
    }
    #[cfg(not(feature = "drm"))]
    {
        let _ = (state, handle);
        let cause = "native backend requested but this build has no `drm` feature";
        record_backend_failure(Stage::Drm.name(), cause, true);
        Err(BackendInitError {
            stage: Stage::Drm.name().to_owned(),
            cause: cause.to_owned(),
        })
    }
}

/// Try the nested winit window; if that fails too, keep the compositor alive headless/minimal.
pub(crate) fn start_nested_or_headless(
    state: &mut State,
    handle: &LoopHandle<'static, State>,
) -> Option<NativeSession> {
    if !stage_reported(Stage::Seat) {
        stage_line(Stage::Seat, StageStatus::Skip, "nested backend");
    }
    if !stage_reported(Stage::Drm) {
        stage_line(Stage::Drm, StageStatus::Skip, "nested backend");
    }
    match init_winit(state, handle) {
        Ok(()) => {
            stage_line(Stage::Outputs, StageStatus::Ok, "winit window");
            stage_line(Stage::Libinput, StageStatus::Skip, "host input");
            None
        }
        Err(error) => {
            record_backend_failure("nested_winit", &error, true);
            // Headless is an explicit mode, never a silent fallback.
            if std::env::var("FLAMEWM_WAYLAND_HEADLESS").as_deref() != Ok("1") {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: nested backend failed ({error}); not starting headless without FLAMEWM_WAYLAND_HEADLESS=1"
                );
                state.backend = None;
                return None;
            }
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: nested backend unavailable ({error}); continuing headless/minimal"
            );
            // The pure rule turns the second failed attempt into the headless step; the other arm
            // keeps the pre-extraction behaviour if the rule is ever widened.
            if next_backend(BackendFallbackOutcome::NestedFailed) == NextBackend::Headless {
                append_headless_entry_record(&backend_failure_log_path());
                // `init_winit` installs the renderer before it registers the source, so a late
                // failure can leave a half-started window behind. Drop it before the socket-only run.
                state.backend = None;
                state.rename_primary_output(HEADLESS_OUTPUT_NAME, "Headless", (0, 0));
                let (status, detail) = crate::startup_diag::presented_report(
                    crate::startup_diag::ReadyBackend::Headless,
                );
                stage_line(Stage::Presented, status, detail);
                for (stage, detail) in [
                    (Stage::Seat, "headless_fallback"),
                    (Stage::Drm, "headless_fallback"),
                    (Stage::Outputs, "headless_no_output"),
                    (Stage::Libinput, "headless_no_input"),
                ] {
                    if !stage_reported(stage) {
                        stage_line(stage, StageStatus::Skip, detail);
                    }
                }
            }
            None
        }
    }
}

/// Nested winit backend: a window on the host session.
pub(crate) fn init_winit(
    state: &mut State,
    handle: &LoopHandle<'static, State>,
) -> Result<(), Box<dyn Error>> {
    let (mut backend, winit_source) =
        init_from_attributes::<GlowRenderer>(nested_window_attributes())?;
    render::log_gl_renderer(backend.renderer(), "winit");
    dmabuf::init(state, backend.renderer());
    let size = backend.window_size();
    state.rename_primary_output(NESTED_OUTPUT_NAME, "Nested", (0, 0));
    let mode = smithay::output::Mode {
        size,
        refresh: 60_000,
    };
    let percent = control::nested_output_scale_percent();
    // The winit/EGL window surface is y-inverted: the output transform carries the flip and
    // cancels the renderer's own y-flip. Upstream's winit backend uses the same transform.
    state.output.change_current_state(
        Some(mode),
        Some(Transform::Flipped180),
        Some(presentation_scale::output_scale(percent)),
        Some((0, 0).into()),
    );
    state.output.set_preferred(mode);
    let (w, h) = presentation_scale::logical_output_size((size.w, size.h), percent);
    state.output_size = (w, h).into();
    state.bump_stamp_generation();
    // The host window draws named pointers (no software frame per motion); surfaces stay software.
    state.backend = Some(backend);
    state.sync_host_cursor();
    handle.insert_source(winit_source, |event, (), state| match event {
        WinitEvent::Resized { size, .. } => {
            let _span = profile::resize();
            state.on_resized(size.w, size.h);
        }
        WinitEvent::Input(event) => {
            let _span = profile::input();
            // Nested pointer motion never reaches the DRM bump (drm/input.rs), so count it here
            // to keep MotionIn meaningful for winit sessions too.
            if matches!(
                event,
                smithay::backend::input::InputEvent::PointerMotionAbsolute { .. }
                    | smithay::backend::input::InputEvent::PointerMotion { .. }
            ) {
                crate::pointer_stats::bump(crate::pointer_stats::Event::MotionIn);
            }
            state.process_input(event);
        }
        WinitEvent::Redraw => render::render_frame(state),
        WinitEvent::CloseRequested => state.loop_signal.stop(),
        WinitEvent::Focus(_) => {}
    })?;
    Ok(())
}

/// Match the Xephyr development viewport unless the caller supplies a size. Using the
/// host root size (or maximizing the nested winit window) used to hide `FlameWM`'s bottom
/// panel behind the host desktop panel/titlebar, especially at fractional host scaling.
/// Both native and X11 development harnesses must start with the same *content* size.
const NESTED_DEFAULT_WIDTH: u32 = 1350;
const NESTED_DEFAULT_HEIGHT: u32 = 641;

fn nested_window_attributes() -> WindowAttributes {
    let (width, height) =
        explicit_window_size().unwrap_or((NESTED_DEFAULT_WIDTH, NESTED_DEFAULT_HEIGHT));
    WindowAttributes::default()
        .with_title("FlameWM Wayland (nested)")
        .with_inner_size(PhysicalSize::new(width, height))
}

fn explicit_window_size() -> Option<(u32, u32)> {
    let width = std::env::var("FLAMEWM_WAYLAND_WIDTH").ok()?.parse().ok()?;
    let height = std::env::var("FLAMEWM_WAYLAND_HEIGHT").ok()?.parse().ok()?;
    // A zero edge is not a usable content size: fall back to the development default instead
    // of asking winit for a degenerate window.
    (width > 0 && height > 0).then_some((width, height))
}

#[cfg(test)]
mod selection_tests {
    use super::*;

    // G01/G02: the requested backend is the one selected; unknown values never pick a display.
    #[test]
    fn requested_backend_is_the_selected_one() {
        assert_eq!(select_backend(Some("drm")), Backend::Native);
        assert_eq!(select_backend(Some("winit")), Backend::Nested);
        assert_eq!(Backend::Native.name(), "native");
        assert_eq!(Backend::Nested.name(), "nested");
    }

    // G05: output names are the real backend, never the old static label.
    #[test]
    fn output_names_name_the_real_backend() {
        assert_eq!(drm_output_name("eDP", 1), "eDP-1");
        assert_eq!(drm_output_name("HDMI-A", 2), "HDMI-A-2");
        for name in [
            PENDING_OUTPUT_NAME,
            NESTED_OUTPUT_NAME,
            HEADLESS_OUTPUT_NAME,
        ] {
            assert_ne!(name, "flamewm-winit");
        }
    }

    // W01-W05: the native failure never maps to an internal nested/headless start in main; the
    // pure chooser still reports the gap so the wrapper's chain stays the single owner.
    #[test]
    fn missing_seat_exits_distinct_and_other_gaps_are_reported() {
        let seat = NativeAvailability::from_failed_stage("seat");
        assert_eq!(
            choose_native_fallback(seat),
            NativeFallbackDecision::ExitWithCode(EXIT_NO_SEAT)
        );
        assert_ne!(EXIT_NO_SEAT, EXIT_DRM_MASTER_BUSY);
        let drm = NativeAvailability::from_failed_stage("drm");
        assert!(!drm.drm_device && drm.logind_seat);
        let input = NativeAvailability::from_failed_stage("libinput");
        assert!(!input.input_devices && input.drm_device);
    }

    #[test]
    fn headless_name_and_native_without_feature() {
        assert!(native_unavailable_falls_back(Backend::Native, false));
        assert!(!native_unavailable_falls_back(Backend::Nested, false));
        assert_ne!(HEADLESS_OUTPUT_NAME, NESTED_OUTPUT_NAME);
    }
}
