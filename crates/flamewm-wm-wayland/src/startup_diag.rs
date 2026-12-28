//! Startup-stage reporting, typed failure records and diagnostic log routing.
//!
//! Code moved out of `main.rs` by responsibility; no logic or output text changed. Every stage line,
//! timing line and failure record still carries the same fields and bytes. This is the reporting
//! half of startup; backend choice and init live in [`crate::backend`], and the event loop stays in
//! the binary root (compare `.vendor/smithay-master/anvil/src/main.rs`, where `main` is a thin
//! dispatcher and the backend runners live in named modules).

use std::env;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Instant;

use flamewm_session_core::diagnostics::{fallback_log_path, session_log_path};
use rustix::process::getuid;

/// Startup stages, in the order they must succeed. The stage index is the `code=` of the structured
/// line, so a log reader can order stages without parsing names.
///
/// `Firstframe` and `Presented` are the two exceptions to "in order": both are reported by the tty
/// backend while it builds its first frame, which happens inside the backend's own init and therefore
/// before `Ready` (emitted by `run` once the socket and `XWayland` exist). They keep the next free codes
/// so no existing code number moves.
///
/// They are *not* the same event and must never be read as one:
/// * `Firstframe` (7) means a flip was queued to KMS. Diagnostic only — a queued flip can still fail,
///   which leaves a black panel with a compositor that owns DRM master.
/// * `Presented` (8) means the first flip *completed*. This is the readiness signal, the point where
///   the tty backend grabs the seat and cancels its own startup deadline.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    Seat = 0,
    Drm = 1,
    Outputs = 2,
    Libinput = 3,
    Socket = 4,
    Xwayland = 5,
    Ready = 6,
    Firstframe = 7,
    Presented = 8,
}

impl Stage {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Seat => "seat",
            Self::Drm => "drm",
            Self::Outputs => "outputs",
            Self::Libinput => "libinput",
            Self::Socket => "socket",
            Self::Xwayland => "xwayland",
            Self::Ready => "ready",
            Self::Firstframe => "firstframe",
            Self::Presented => "presented",
        }
    }

    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Seat => 0,
            Self::Drm => 1,
            Self::Outputs => 2,
            Self::Libinput => 3,
            Self::Socket => 4,
            Self::Xwayland => 5,
            Self::Ready => 6,
            Self::Firstframe => 7,
            Self::Presented => 8,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StageStatus {
    Ok,
    Fail,
    Skip,
}

impl StageStatus {
    fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Fail => "fail",
            Self::Skip => "skip",
        }
    }
}

/// Bit per [`Stage`], so each stage reports exactly once even when several modules contribute.
static REPORTED_STAGES: AtomicU16 = AtomicU16::new(0);

/// Longest `detail` field; longer messages are cut instead of dumping state.
pub(crate) const MAX_DETAIL: usize = 64;

/// How long a presented session may go without `XWayland` becoming ready before the compositor logs it as
/// slow (`stage=xwayland status=fail detail=slow_no_desktop,continuing`). It never stops the session: a slow
/// start on a loaded machine is still a start, and a truly stuck loop is the freeze watchdog's case.
/// Sized well above a slow `XWayland` start (27 s observed on a thrashing machine).
pub(crate) const CONTENT_DEADLINE_MS: u64 = 90_000;

/// Start instant of this process, for the `t=` field of every stage line. A stage that takes seconds
/// (DRM master, libinput, EGL, `XWayland`) is then visible in the log and in the session wrapper's
/// report without a trace tool.
pub(crate) static START: OnceLock<Instant> = OnceLock::new();

/// Milliseconds since this process started; 0 until [`START`] is initialised.
pub(crate) fn elapsed_ms() -> u128 {
    START.get().map_or(0, |start| start.elapsed().as_millis())
}

/// Per-step monotonic timings of the tty backend startup, in milliseconds.
///
/// Reported exactly once by [`StartupTiming::emit`]: right after the `stage=presented` line of a
/// successful start, or on a failed startup with the steps that completed (`queue=none present=none`).
/// `egl_ms` covers the EGL display and its context. This is the line that localizes a slow or wedged
/// hardware start without a trace tool, and it is the reason each init step also carries its own
/// `elapsed_<n>ms` token in the `detail` of its stage line.
///
/// `queue_ms` and `present_ms` are two different facts: the first is when a flip reached KMS, the
/// second when one came back. A `queue` with no `present` is the black-panel case.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct StartupTiming {
    /// logind session open and activation.
    pub session_ms: u128,
    /// logind `TakeDevice` plus DRM master on the chosen card.
    pub gpu_ms: u128,
    pub gbm_ms: u128,
    /// EGL display and EGL context.
    pub egl_ms: u128,
    pub renderer_ms: u128,
    /// Connector scan: every `DrmCompositor` of every output.
    pub scan_ms: u128,
    /// Time from native backend init to the first flip queued to KMS; `None` when none was queued.
    pub queue_ms: Option<u128>,
    /// Time from native backend init to the first flip that actually completed; `None` when none did.
    pub present_ms: Option<u128>,
}

#[cfg_attr(not(feature = "drm"), allow(dead_code))]
impl StartupTiming {
    /// The exact text of the one-shot summary line:
    /// `flamewm-wayland: startup timing session=Nms gpu=Nms gbm=Nms egl=Nms renderer=Nms scan=Nms
    /// queue=Nms present=Nms` (`none` for a boundary that was never reached).
    pub(crate) fn line(&self) -> String {
        format!(
            "flamewm-wayland: startup timing session={}ms gpu={}ms gbm={}ms egl={}ms renderer={}ms \
             scan={}ms queue={} present={}",
            self.session_ms,
            self.gpu_ms,
            self.gbm_ms,
            self.egl_ms,
            self.renderer_ms,
            self.scan_ms,
            step(self.queue_ms),
            step(self.present_ms)
        )
    }

    /// Emits the summary line once (see [`StartupTiming::line`]).
    pub(crate) fn emit(&self) {
        flamewm_api::diag_eprintln!("{}", self.line());
    }
}

/// One optional timing field: `Nms` when the step happened, `none` when it never did.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
fn step(millis: Option<u128>) -> String {
    match millis {
        Some(millis) => format!("{millis}ms"),
        None => "none".to_owned(),
    }
}

/// The exact text of one structured startup line:
/// `FLAMEWM-WAYLAND-STARTUP stage=<stage> status=<ok|fail|skip> code=<0..7> detail=<tokens> t=<ms>ms`.
///
/// `detail` is reduced to short tokens: no fds, addresses, cookies, environment dumps or file
/// contents reach the line. Split out from [`stage_line`] so the format itself is testable.
pub(crate) fn stage_text(stage: Stage, status: StageStatus, detail: &str) -> String {
    format!(
        "FLAMEWM-WAYLAND-STARTUP stage={} status={} code={} detail={} t={}ms",
        stage.name(),
        status.name(),
        stage.code(),
        detail_tokens(detail),
        elapsed_ms()
    )
}

/// The same session log the panic hook uses, so backend failures and crashes interleave in order.
pub(crate) fn backend_failure_log_path() -> PathBuf {
    session_log_location()
}

/// The session log for this process, chosen from the greeter flag. `main` opens it before `run`.
pub(crate) fn session_log_location() -> PathBuf {
    session_log_location_for(crate::greeter::is_active())
}

/// Greeter mode skips the environment's `XDG_STATE_HOME` and `HOME`: the login screen runs under the
/// greeter account, so its log goes to the fallback path rather than a state directory that was not
/// its own. Other modes resolve the state directory as before.
pub(crate) fn session_log_location_for(greeter: bool) -> PathBuf {
    let fallback = fallback_log_path(getuid().as_raw());
    if greeter {
        return fallback;
    }
    let home = env::var_os("HOME").map(PathBuf::from);
    session_log_path(
        env::var_os("XDG_STATE_HOME").as_deref(),
        home.as_deref(),
        &fallback,
    )
}

/// Appends one typed failure record for a backend init stage to the injected path. `still_works`
/// names what survives the fallback and `degraded` names what the failed stage took away; both are
/// stable subsystem ids. Taking the path as an argument keeps the write testable without touching
/// the session environment.
pub(crate) fn append_backend_failure_record(
    path: &std::path::Path,
    stage: &str,
    cause: impl std::fmt::Display,
    fallback_taken: bool,
) {
    append_failure_record(
        path,
        stage,
        cause,
        ["process", "session_log", "wayland_socket"],
        ["compositor_backend", "hardware_outputs", "input_devices"],
        fallback_taken,
    );
}

/// Appends one typed failure record with an explicit blast radius. A degraded-but-running session
/// can name what still works without claiming that rendering or input died.
pub(crate) fn append_failure_record(
    path: &std::path::Path,
    stage: &str,
    cause: impl std::fmt::Display,
    still_works: impl IntoIterator<Item = &'static str>,
    degraded: impl IntoIterator<Item = &'static str>,
    fallback_taken: bool,
) {
    use flamewm_session_core::diagnostics::{
        BlastRadius, FailureCode, FailureRecord, append_record,
    };
    let record = FailureRecord::at_now(
        stage,
        FailureCode::SubsystemError,
        cause.to_string(),
        BlastRadius::new(still_works, degraded),
        fallback_taken,
    );
    if let Err(error) = append_record(path, &record) {
        flamewm_api::diag_eprintln!("flamewm-wayland: failure record write failed: {error}");
    }
}

/// Production entry point: append the record to the same session log the panic hook uses.
pub(crate) fn record_backend_failure(
    stage: &str,
    cause: impl std::fmt::Display,
    fallback_taken: bool,
) {
    append_backend_failure_record(&backend_failure_log_path(), stage, cause, fallback_taken);
}

/// Appends the typed record for entering the headless step. Headless is itself a fallback taken, so
/// it is recorded with `fallback_taken=true`. Taking the path as an argument keeps it testable.
pub(crate) fn append_headless_entry_record(path: &std::path::Path) {
    append_backend_failure_record(
        path,
        "headless",
        "nested backend unavailable; headless/minimal compositor without outputs or input",
        true,
    );
}

/// Appends the typed record for a failed `XWayland` spawn. X11 is optional: the Wayland socket,
/// compositor and input keep working, so only X11 clients and autostart are degraded and the record
/// says a fallback was taken. Taking the path as an argument keeps the write testable.
pub(crate) fn append_xwayland_unavailable_record(
    path: &std::path::Path,
    cause: impl std::fmt::Display,
) {
    append_failure_record(
        path,
        "xwayland",
        cause,
        [
            "process",
            "session_log",
            "wayland_socket",
            "compositor_backend",
            "hardware_outputs",
            "input_devices",
        ],
        ["x11_clients", "autostart"],
        true,
    );
}

/// Whether a failed startup stage leaves a fallback running. A missing logind seat exits with
/// [`EXIT_NO_SEAT`](crate::EXIT_NO_SEAT) and takes no fallback, so it records `false`; a DRM or output gap falls through
/// to the nested window and records `true`.
pub(crate) fn stage_failure_fallback(stage: Stage) -> bool {
    matches!(stage, Stage::Drm | Stage::Outputs)
}

/// Marks a native init failure caused by EGL/GL setup, so a no-GL start is diagnosable as such
/// instead of reading as a generic DRM failure. The decision is unchanged: the Drm stage still falls
/// through to the nested window. Smithay classifies EGL setup failures as typed errors for the same
/// reason (`.vendor/smithay-master/src/backend/egl/mod.rs`).
pub(crate) fn native_init_failure_detail(cause: &str) -> String {
    let lower = cause.to_ascii_lowercase();
    if ["egl", "gles", "glow", "gl context"]
        .iter()
        .any(|token| lower.contains(token))
    {
        format!("egl_unavailable,error={cause}")
    } else {
        cause.to_owned()
    }
}

/// Marks a logind seat refusal that stayed inactive after explicit activation as fail-closed. The
/// seat stage takes no fallback (see [`stage_failure_fallback`]); the marker makes that decision
/// visible in the startup line and the failure record without reading the whole message.
pub(crate) fn seat_failure_detail(cause: &dyn std::fmt::Display) -> String {
    let detail = cause.to_string();
    if detail.contains("inactive_after_activate") {
        format!("fail_closed,reason=inactive_after_activate,{detail}")
    } else {
        detail
    }
}

/// Emits one structured startup line (see [`stage_text`]). Every hard failure of a backend init
/// stage also leaves a typed failure record, so a falling-back compositor is diagnosable even when
/// the wrapper throws its stderr away.
pub(crate) fn stage_line(stage: Stage, status: StageStatus, detail: &str) {
    REPORTED_STAGES.fetch_or(1u16 << stage.code(), Ordering::Relaxed);
    flamewm_api::diag_eprintln!("{}", stage_text(stage, status, detail));
    if status == StageStatus::Fail
        && matches!(
            stage,
            Stage::Seat | Stage::Drm | Stage::Outputs | Stage::Libinput
        )
    {
        record_backend_failure(stage.name(), detail, stage_failure_fallback(stage));
    }
}

pub(crate) fn stage_reported(stage: Stage) -> bool {
    REPORTED_STAGES.load(Ordering::Relaxed) & (1u16 << stage.code()) != 0
}

/// The stages a successful backend init stands for. `Stage::Libinput` is deliberately absent: the tty
/// backend grabs the seat only after the first frame has been queued, so "backend init ok" is no
/// evidence that input is up, and claiming it would hide a session that never grabbed a keyboard.
/// `Stage::Firstframe` is absent for the same reason: it is only ever reported by a real queued frame.
pub(crate) const BACKEND_STAGES: [Stage; 3] = [Stage::Seat, Stage::Drm, Stage::Outputs];

/// Fills the stages the backend owns but did not report itself: a successful backend init covers
/// them, and a stage never appears twice.
pub(crate) fn fill_backend_stages() {
    for stage in BACKEND_STAGES {
        if !stage_reported(stage) {
            stage_line(stage, StageStatus::Ok, "backend init");
        }
    }
}

pub(crate) fn detail_tokens(detail: &str) -> String {
    let mut tokens = String::with_capacity(detail.len().min(MAX_DETAIL));
    for ch in detail.chars() {
        if tokens.len() >= MAX_DETAIL {
            break;
        }
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            tokens.push(ch);
        } else if !tokens.ends_with('_') {
            tokens.push('_');
        }
    }
    // Trim in place: the token string is already owned, and the trimmed copy was a second
    // allocation of the same bytes for every stage, failure and exit line.
    let start = tokens.find(|ch| ch != '_').unwrap_or(tokens.len());
    let end = tokens
        .rfind(|ch| ch != '_')
        .map_or(start, |index| index + 1);
    tokens.truncate(end);
    let _ = tokens.drain(..start);
    if tokens.is_empty() {
        "none".to_owned()
    } else {
        tokens
    }
}

/// Routes smithay's own diagnostics to stderr.
///
/// Smithay reports DRM, EGL/GBM, libinput and `XWayland` failures through `log`. Without a subscriber
/// every one of them is discarded, which is how a failed hardware start can leave no trace beyond
/// this crate's own stage lines. Warnings and errors only, plus INFO from the multi-GPU copy
/// target (`subscriber_wants`): smithay logs other per-frame detail at info/debug, and the
/// `eprintln!` stage lines above stay the canonical startup record.
/// Receives smithay's `tracing` output. Without a subscriber, `tracing` forwards every span open
/// to the `log` facade at the span's own level: smithay's `warn_span!("output_bind")` then printed
/// as WARN on every client bind. This subscriber keeps events at WARN and above and records no spans.
struct StderrSubscriber;

/// smithay's multi-GPU copy path (`renderer::multigpu`): its INFO lines report which copy route
/// each frame took ("Found dma-copy set", "Falling back to cpu-copy.").
const MULTIGPU_TARGET: &str = "smithay::backend::renderer::multigpu";

/// Whether the `tracing` subscriber prints a callsite: warnings and errors that are events, plus
/// INFO events from the multi-GPU copy target only (and its submodules).
pub(crate) fn subscriber_wants(level: tracing::Level, is_span: bool, target: &str) -> bool {
    if is_span {
        return false;
    }
    let multigpu = target == MULTIGPU_TARGET
        || target
            .strip_prefix(MULTIGPU_TARGET)
            .is_some_and(|rest| rest.starts_with("::"));
    level <= tracing::Level::WARN || (level == tracing::Level::INFO && multigpu)
}

struct MessageVisitor(String);

impl tracing::field::Visit for MessageVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        use std::fmt::Write;
        if field.name() == "message" {
            let _ = write!(self.0, "{value:?}");
        } else {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }
}

impl tracing::Subscriber for StderrSubscriber {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        subscriber_wants(*metadata.level(), metadata.is_span(), metadata.target())
    }

    fn new_span(&self, _attributes: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let metadata = event.metadata();
        if !self.enabled(metadata) {
            return;
        }
        let mut visitor = MessageVisitor(String::new());
        event.record(&mut visitor);
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: {}: {}:{}",
            metadata.level(),
            metadata.target(),
            visitor.0
        );
    }

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
}

pub(crate) fn install_smithay_logger() {
    struct StderrLogger;

    static LOGGER: StderrLogger = StderrLogger;

    impl log::Log for StderrLogger {
        fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
            metadata.level() <= log::Level::Warn
        }

        fn log(&self, record: &log::Record<'_>) {
            if self.enabled(record.metadata()) {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: {}: {}: {}",
                    record.level(),
                    record.target(),
                    record.args()
                );
            }
        }

        fn flush(&self) {}
    }

    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(log::LevelFilter::Warn);
    }
    // Replaces `tracing`'s log fallback, which forwarded span opens as WARN records.
    let _ = tracing::subscriber::set_global_default(StderrSubscriber);
}

/// `detail` of the `stage=xwayland status=fail` line when `XWayland` cannot be spawned.
///
/// X11 is optional, so the line says so instead of looking like a fatal stage: the fixed tokens come
/// first (a long error message can only truncate itself), then the error. Split out from the startup
/// path so the non-fatal contract is testable without an X server.
pub(crate) fn xwayland_unavailable_detail(error: &dyn std::fmt::Display) -> String {
    format!("continuing,no_x11_client,autostart_skipped,error={error}")
}

/// Backend that actually initialised, as named in readiness lines. The label is what a log reader
/// compares against the requested backend, so it is a closed set and never free text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadyBackend {
    /// Tty backend; the readiness line is the DRM `presented` one.
    #[allow(dead_code)] // Reserved startup stage; not emitted by this build yet.
    Drm,
    /// Window on a host session.
    Winit,
    /// Socket only, nothing is drawn anywhere.
    Headless,
}

/// The `stage=presented` status and detail for a backend. Only DRM and winit can report `ok`
/// (a flip completed / a host frame was submitted). Headless is always `skip` with
/// `visible=no`, so a wrapper that gates on `status=ok` never mistakes it for a visible desktop.
pub(crate) fn presented_report(backend: ReadyBackend) -> (StageStatus, &'static str) {
    match backend {
        ReadyBackend::Drm => (StageStatus::Ok, "backend=drm visible=yes"),
        ReadyBackend::Winit => (StageStatus::Ok, "backend=winit host_frame visible=host"),
        ReadyBackend::Headless => (StageStatus::Skip, "backend=headless visible=no"),
    }
}

#[cfg(test)]
mod greeter_log_tests {
    use super::*;

    #[test]
    fn greeter_mode_logs_to_the_fallback_path_only() {
        let fallback = fallback_log_path(getuid().as_raw());
        assert_eq!(session_log_location_for(true), fallback);
    }
}

#[cfg(test)]
mod ready_tests {
    use super::*;

    #[test]
    fn headless_is_never_ok() {
        let (status, detail) = presented_report(ReadyBackend::Headless);
        assert_eq!(status, StageStatus::Skip);
        assert!(detail.contains("visible=no"));
    }

    #[test]
    fn winit_and_drm_are_ok_and_named() {
        let (s, d) = presented_report(ReadyBackend::Winit);
        assert_eq!(s, StageStatus::Ok);
        assert!(d.contains("backend=winit"));
        let (s, d) = presented_report(ReadyBackend::Drm);
        assert_eq!((s, d.contains("backend=drm")), (StageStatus::Ok, true));
    }

    #[test]
    fn presented_line_keeps_code_8() {
        let (s, d) = presented_report(ReadyBackend::Winit);
        let line = stage_text(Stage::Presented, s, d);
        assert!(line.starts_with("FLAMEWM-WAYLAND-STARTUP stage=presented status=ok code=8 "));
    }
}

/// The one line written before every process exit: the exit code and a precise reason, so a
/// compositor that ends right after output creation is never silent. Reason is token-reduced.
pub(crate) fn exit_text(code: i32, reason: &str) -> String {
    format!(
        "FLAMEWM-WAYLAND-EXIT code={code} reason={} t={}ms",
        detail_tokens(reason),
        elapsed_ms()
    )
}

#[cfg(test)]
mod exit_tests {
    use super::*;

    #[test]
    fn exit_line_has_code_and_reason() {
        let line = exit_text(9, "drm_master_busy");
        assert!(line.starts_with("FLAMEWM-WAYLAND-EXIT code=9 reason=drm_master_busy "));
    }
}
