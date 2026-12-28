//! Seat access through systemd-logind on the system bus (feature `drm`). Replaces smithay's libseat
//! session so the binary links only libraries that stock desktop installs already ship. Lightdm
//! creates a logind session for the user, so `TakeControl` and `TakeDevice` work without seatd.
//!
//! Device fds come from `TakeDevice`; VT switches arrive as `PauseDevice` / `ResumeDevice` signals.
//! Signals are read by `pump`, which the tty backend calls from a short calloop timer.
//!
//! # Ownership of the pause handshake
//!
//! The D-Bus signal callbacks only enqueue. `PauseDeviceComplete` is sent exclusively by
//! [`LogindSession::ack_pause`], once per paused device, because a pause must be queued for the
//! compositor (which has to stop scanout first) before logind is told the device is free. Paused
//! devices live in a pending list, so an unacknowledged pause is never lost and an acknowledged one
//! is never sent twice. `force` and `gone` are already revoked by logind and need no reply.
//!
//! The event queue and the pause bookkeeping never touch D-Bus directly: they talk to the [`Bus`]
//! abstraction, so the whole handshake is exercised by tests with a recording fake bus and without
//! a seat. The real `dbus` implementation lives in the `system` submodule, which only exists in
//! `drm` builds.
//!
//! # Session activation
//!
//! A session manager (lightdm, a login shell, a `--backend=drm` exec) can start this process before
//! logind has made the session the active one on its seat: the VT is still owned by the greeter while
//! the session is being set up. `TakeControl` does not change that — it only hands us the devices —
//! so this module activates the session itself, the way libseat (cosmic-comp) and wlroots' logind
//! backend do: validation reads `Active` once (see [`ActiveWait`]), then
//! `org.freedesktop.login1.Session.Activate()` is called on our own session path, plus
//! `org.freedesktop.login1.Seat.SwitchTo(XDG_VTNR)` when the session has a VT, and `Active` is
//! polled again until it reports true. Each of the two activation rounds waits up to ~3 s. Skipping the activation is what leaves a
//! compositor holding DRM master on a VT that still belongs to the greeter: the CRTC is taken and
//! blanked, nothing is ever presented and our input/VT handling is never live.
//!
//! A session that is still not active after that makes opening the session FAIL
//! (`reason=inactive_after_activate`) instead of continuing: the tty backend returns before taking
//! DRM master, so the user gets a greeter-visible error instead of a dead black VT. Sessions that
//! are not ours (another user, another seat, a greeter) are rejected while inactive even earlier:
//! taking control of them would steal somebody else's devices.
//!
//! `is_active()` is session activation and nothing else (`ActivateSession` sets it, validation seeds
//! it). A per-device pause — the touchpad or keyboard going away, which logind also does for reasons
//! that have nothing to do with a VT switch — is tracked separately in [`Inner::paused_devices`] and
//! never clears it. Stopping scanout on a pause is the tty backend's own decision, so a single device
//! pause can no longer strand the session in a permanently inactive state.
//!
//! # Bus loss
//!
//! A failed bus starts a bounded reconnect with exponential backoff (see [`Backoff`]): the
//! connection, the signal subscriptions and the session state are rebuilt before the new
//! connection becomes live. While it retries, [`LogindSession::bus_fd`] is `None` and device
//! acquisition is refused (fail closed). A spent attempt budget makes the failure terminal
//! through [`LogindSession::bus_error`], which is what the caller used to get on the first
//! failure.

#![cfg_attr(not(feature = "drm"), allow(unused_imports))]

use std::cell::RefCell;
use std::collections::{BTreeSet, VecDeque};
use std::error::Error as StdError;
use std::fmt;
use std::fs::File;
use std::os::fd::{OwnedFd, RawFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(feature = "drm")]
use crate::drm::acquire;
#[cfg(feature = "drm")]
mod seatd;
#[cfg(feature = "drm")]
mod system;
#[cfg(test)]
mod tests;

/// Why a device was paused.
///
/// `pause` completes the VT switch logind is waiting for, so it must be acknowledged. `force` is
/// sent when logind revokes the device itself and `gone` when the device left the seat; both are
/// already revoked and must not be acknowledged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseKind {
    Pause,
    Force,
    Gone,
}

impl PauseKind {
    /// Parses the third `PauseDevice` signal argument.
    fn from_signal(kind: &str) -> Option<Self> {
        match kind {
            "pause" => Some(Self::Pause),
            "force" => Some(Self::Force),
            "gone" => Some(Self::Gone),
            _ => None,
        }
    }

    /// Only `pause` needs `PauseDeviceComplete`.
    pub fn needs_ack(self) -> bool {
        matches!(self, Self::Pause)
    }

    #[cfg(test)]
    fn name(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Force => "force",
            Self::Gone => "gone",
        }
    }
}

/// One device or session event, in logind delivery order.
#[derive(Debug)]
pub enum Event {
    /// The device is going away. `kind` says whether logind waits for [`LogindSession::ack_pause`].
    Pause {
        major: u32,
        minor: u32,
        kind: PauseKind,
    },
    /// The device is usable again; `fd` is the descriptor logind handed back and belongs to the
    /// consumer from here on (it is never closed by this module).
    Resume { major: u32, minor: u32, fd: OwnedFd },
    /// The session became the active one on its seat.
    ActivateSession,
}

/// `PrepareForSleep` from logind's manager: the machine is about to suspend, or it has woken up.
///
/// While the session holds its delay inhibitor (see [`LogindSession::release_sleep_inhibitor`]) logind
/// waits for that inhibitor to be released before it suspends, bounded by `InhibitDelayMaxUSec`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SleepEvent {
    /// Logind is about to suspend. Scanout should be quiesced before the machine sleeps.
    Prepare,
    /// The machine resumed. Devices may need the same rebuild a VT return needs.
    Resumed,
}

impl SleepEvent {
    /// Maps the boolean argument of `PrepareForSleep` (`true` before suspend, `false` after resume).
    fn from_signal(starting: bool) -> Self {
        if starting {
            Self::Prepare
        } else {
            Self::Resumed
        }
    }

    /// The control signal for a completed resume edge. `Prepare` carries none: consumers
    /// invalidate probes only once the machine is back, never on the way into suspend.
    fn control_signal(self) -> Option<flamewm_control_wire::ControlSignal> {
        match self {
            Self::Prepare => None,
            Self::Resumed => Some(flamewm_control_wire::ControlSignal::SessionResumed),
        }
    }
}

/// A session lock request from logind: `Session.Lock` (`loginctl lock-session`) or `Session.Unlock`
/// (`loginctl unlock-session`). Both signals carry no arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) enum SessionLockEvent {
    /// Someone asked for the session to be locked.
    Lock,
    /// The session should be unlocked. Logind sends this after its own unlock request.
    Unlock,
}

#[cfg_attr(not(test), allow(dead_code))]
impl SessionLockEvent {
    /// Maps the signal member name to the event. Anything else is not a lock signal.
    pub(crate) fn from_member(member: &str) -> Option<Self> {
        match member {
            "Lock" => Some(Self::Lock),
            "Unlock" => Some(Self::Unlock),
            _ => None,
        }
    }

    /// The control signal for this lock transition.
    fn control_signal(self) -> flamewm_control_wire::ControlSignal {
        match self {
            Self::Lock => flamewm_control_wire::ControlSignal::SessionLocked,
            Self::Unlock => flamewm_control_wire::ControlSignal::SessionUnlocked,
        }
    }
}

/// Signal sink shared between the bus callbacks and the [`LogindSession`]; only ever appended to or
/// drained, never borrowed across a bus call.
pub(crate) struct Queue<T>(Arc<Mutex<VecDeque<T>>>);

// Hand-written so that cloning shares the queue for any `T`, not only `Clone` payloads.
impl<T> Clone for Queue<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

/// Device and session events, delivered in logind order.
pub(crate) type EventQueue = Queue<Event>;
/// Sleep notifications, kept apart from device events so neither queue changes the other's shape.
pub(crate) type SleepQueue = Queue<SleepEvent>;
/// Session lock requests (`Session.Lock` / `Session.Unlock`), kept apart from device and sleep events.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) type SessionLockQueue = Queue<SessionLockEvent>;
/// Lifecycle control signals derived from drained transitions, for the control publisher.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) type LifecycleQueue = Queue<flamewm_control_wire::ControlSignal>;

/// Last lifecycle edge handed to [`LifecycleQueue`], so a repeated request is not a transition.
#[derive(Default)]
struct LifecycleState {
    locked: bool,
    suspended: bool,
}

impl<T> Queue<T> {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(VecDeque::new())))
    }

    fn push(&self, item: T) {
        match self.0.lock() {
            Ok(mut queue) => queue.push_back(item),
            Err(_) => flamewm_api::diag_eprintln!("flamewm-wayland: logind event queue poisoned"),
        }
    }

    fn drain(&self) -> Vec<T> {
        self.0
            .lock()
            .map(|mut queue| queue.drain(..).collect())
            .unwrap_or_default()
    }
}

/// Session failure with the logind message, so the tty backend can report why it could not start.
#[derive(Debug)]
pub struct LogindError {
    text: String,
    /// The errno behind the failure when logind named one (`EBUSY`, `EACCES`). Exposed through
    /// `source()` and `AsErrno`, so the DRM retry classifies it by errno and not by its text.
    cause: Option<std::io::Error>,
}

impl LogindError {
    /// A failure with a message and no errno.
    fn plain(text: String) -> Self {
        Self { text, cause: None }
    }

    fn rejected(reason: &str, message: String) -> Self {
        Self::plain(format!("reason={reason}: {message}"))
    }

    /// Whether this failure means login1 could not be reached or has no session for us, as opposed
    /// to logind answering and refusing the session.
    #[cfg(feature = "drm")]
    fn login1_unavailable(&self) -> bool {
        match self.text.strip_prefix("reason=") {
            None => true,
            Some(rest) => rest.split(':').next().map(str::trim) == Some("no-session"),
        }
    }

    /// The validated rejection reason (`greeter`, `inactive`, `wrong-seat`, `no-session`) when this
    /// error came from session validation. The runtime path reports it through `Display`.
    #[cfg(test)]
    pub fn reason(&self) -> Option<&str> {
        let rest = self.text.strip_prefix("reason=")?;
        Some(rest.split(':').next().unwrap_or(rest).trim())
    }
}

impl fmt::Display for LogindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl StdError for LogindError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.cause
            .as_ref()
            .map(|io| io as &(dyn StdError + 'static))
    }
}

/// The D-Bus surface logind access needs. Implemented by the real system bus in `drm` builds and by
/// a recording fake in the tests.
pub(crate) trait Bus {
    fn get_session(&self, id: &str) -> Result<String, LogindError>;
    fn get_session_by_pid(&self, pid: u32) -> Result<String, LogindError>;
    /// `(seat name, seat object path)` of a session.
    fn session_seat(&self, session_path: &str) -> Result<(String, String), LogindError>;
    fn session_class(&self, session_path: &str) -> Result<String, LogindError>;
    /// Owner uid of a session (`User` property).
    fn session_uid(&self, session_path: &str) -> Result<u32, LogindError>;
    fn session_active(&self, session_path: &str) -> Result<bool, LogindError>;
    fn take_control(&self, session_path: &str) -> Result<(), LogindError>;
    fn release_control(&self, session_path: &str) -> Result<(), LogindError>;
    /// `org.freedesktop.login1.Session.Activate()`: makes this session the active one on its seat.
    fn activate_session(&self, session_path: &str) -> Result<(), LogindError>;
    fn pause_device_complete(
        &self,
        session_path: &str,
        major: u32,
        minor: u32,
    ) -> Result<(), LogindError>;
    fn take_device(
        &self,
        session_path: &str,
        major: u32,
        minor: u32,
    ) -> Result<(OwnedFd, bool), LogindError>;
    fn release_device(&self, session_path: &str, major: u32, minor: u32)
    -> Result<(), LogindError>;
    fn switch_to(&self, seat_path: &str, vt: u32) -> Result<(), LogindError>;
    /// Starts `PauseDevice`, `ResumeDevice` and `Activate` delivery into `queue`.
    fn subscribe(&self, session_path: &str, queue: EventQueue) -> Result<(), LogindError>;
    /// Starts `PrepareForSleep` delivery into `queue`.
    fn subscribe_sleep(&self, queue: SleepQueue) -> Result<(), LogindError>;
    /// Starts `Session.Lock` and `Session.Unlock` delivery into `queue`. A bus without it simply never
    /// reports lock requests, so the default is a no-op.
    fn subscribe_session_lock(
        &self,
        session_path: &str,
        queue: SessionLockQueue,
    ) -> Result<(), LogindError> {
        let _ = (session_path, queue);
        Ok(())
    }
    /// `org.freedesktop.login1.Manager.Inhibit("sleep", who, reason, "delay")`: the returned descriptor
    /// holds a sleep delay until it is closed. Fails by default so a bus without it degrades cleanly.
    fn inhibit_sleep(&self, who: &str, reason: &str) -> Result<OwnedFd, LogindError> {
        let _ = (who, reason);
        Err(LogindError::plain(
            "sleep delay inhibitor not supported by this bus".to_owned(),
        ))
    }
    /// Dispatches buffered messages without blocking. An `Err` means the connection is unusable:
    /// the caller must stop using it, not retry it in a loop.
    fn pump(&self) -> Result<(), LogindError>;
    /// Whether outgoing data is still queued, so the caller should also watch for writability.
    #[allow(dead_code)] // Write-interest hook kept for the logind poll loop; no caller yet.
    fn wants_write(&self) -> bool {
        false
    }
    /// Readable whenever bus data waits; `None` when the bus has no descriptor (tests).
    fn watch_fd(&self) -> Option<RawFd> {
        None
    }
}

/// Builds a fresh bus connection for a reconnect attempt. `None` on a bus that cannot be re-made
/// (a custom or test bus), where a failure stays terminal.
type BusFactory = Rc<dyn Fn() -> Result<Rc<dyn Bus>, LogindError>>;

/// First wait after a failed reconnect attempt.
const RECONNECT_BASE: Duration = Duration::from_secs(1);
/// Upper bound on one wait, so a long outage still retries at a steady rate.
const RECONNECT_MAX: Duration = Duration::from_secs(30);
/// Attempts after which the bus is declared gone for the rest of the session.
const RECONNECT_ATTEMPTS: u32 = 8;

/// Bounded exponential backoff for a lost bus: 1 s, 2 s, 4 s, ... capped at [`RECONNECT_MAX`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Backoff {
    /// Failed attempts so far.
    failures: u32,
}

impl Backoff {
    /// Wait before the next attempt: the previous wait doubled, never above [`RECONNECT_MAX`].
    fn delay(self) -> Duration {
        if self.failures == 0 {
            return Duration::ZERO;
        }
        let doublings = (self.failures - 1).min(5);
        RECONNECT_BASE
            .saturating_mul(1 << doublings)
            .min(RECONNECT_MAX)
    }

    fn failed(&mut self) {
        self.failures = self.failures.saturating_add(1);
    }

    /// Whether the attempt budget is spent.
    fn exhausted(self) -> bool {
        self.failures >= RECONNECT_ATTEMPTS
    }
}

/// A lost bus being retried.
#[derive(Debug)]
struct Reconnect {
    backoff: Backoff,
    /// Earliest time of the next attempt.
    due: Instant,
    /// Last failure, kept so giving up reports a cause instead of a generic message.
    last_error: Option<LogindError>,
}

impl Reconnect {
    fn new(now: Instant, error: LogindError) -> Self {
        Self {
            backoff: Backoff::default(),
            due: now,
            last_error: Some(error),
        }
    }

    /// Whether an attempt may run now.
    fn due(&self, now: Instant) -> bool {
        now >= self.due
    }

    /// The wait until the next attempt, for the caller's timer.
    fn wait(&self, now: Instant) -> Duration {
        self.due.saturating_duration_since(now)
    }

    fn failed(&mut self, now: Instant, error: LogindError) {
        self.backoff.failed();
        self.last_error = Some(error);
        self.due = now + self.backoff.delay();
    }

    fn exhausted(&self) -> bool {
        self.backoff.exhausted()
    }
}

/// The next reconnect generation. Saturates instead of wrapping, so a generation can never repeat
/// an old value and be mistaken for the one a watch was installed under.
fn bump_generation(generation: u64) -> u64 {
    generation.saturating_add(1)
}

struct Inner {
    bus: Rc<dyn Bus>,
    session_path: String,
    seat_name: String,
    seat_path: String,
    /// Session activation only: seeded by validation and set by the `ActivateSession` event. A
    /// per-device pause never writes it (see [`Inner::paused_devices`]).
    active: bool,
    controlled: bool,
    /// Devices paused with [`PauseKind::Pause`] that still need `PauseDeviceComplete`, in arrival
    /// order. Recorded when the pause is handed to the compositor, so an ack can never overtake the
    /// pause it completes.
    pending: Vec<(u32, u32)>,
    /// Devices logind has paused and not yet resumed, keyed by `(major, minor)`.
    ///
    /// Per-device state, deliberately separate from session activation: a paused keyboard or
    /// touchpad says nothing about whether the session is the active one on its seat. Read by the
    /// resume path (a resume for a device that was never paused is logged) and by the tests.
    #[cfg_attr(not(test), allow(dead_code))]
    paused_devices: BTreeSet<(u32, u32)>,
    /// Set once the bus is gone for good. Pumping stops, the descriptor is no longer offered, and
    /// the reason stays available through [`LogindSession::bus_error`].
    bus_error: Option<LogindError>,
    /// A lost bus being retried: backoff and the earliest time of the next attempt. While set the
    /// bus is not usable: no descriptor is offered, device acquisition is refused, and the dead
    /// connection is never pumped.
    reconnect: Option<Reconnect>,
    /// Bumped each time a reconnect swaps in a fresh bus. A descriptor number can be reused by the
    /// new connection, so watchers compare this generation, not the descriptor alone.
    generation: u64,
    /// Builds a fresh connection for [`Inner::reconnect`]. `None` for a bus that cannot be
    /// re-made (custom or test buses): a failure is then terminal, as it always was.
    reconnect_bus: Option<BusFactory>,
    /// The sleep delay inhibitor, held while the session is live. `None` after a release for suspend
    /// and when `Inhibit` failed (fail open: suspend then proceeds without waiting for us).
    sleep_inhibitor: Option<OwnedFd>,
    /// Whether the session wants a sleep inhibitor. Cleared by a release for suspend and set again by
    /// a re-take request, even one that lands during a bus reconnect. A reconnect takes the inhibitor
    /// when this is set, so a resume that arrives mid-reconnect is never lost.
    sleep_inhibit_wanted: bool,
}

/// Why the session asks logind for a sleep delay. Shown in `loginctl list-inhibitors`.
const SLEEP_INHIBIT_WHO: &str = "flamewm";
const SLEEP_INHIBIT_REASON: &str = "quiesce scanout before suspend";

/// Takes the sleep delay inhibitor. Fail open: a refusal is logged and the session carries on without
/// one, so suspend is never blocked by this compositor.
fn acquire_sleep_inhibitor(bus: &dyn Bus) -> Option<OwnedFd> {
    match bus.inhibit_sleep(SLEEP_INHIBIT_WHO, SLEEP_INHIBIT_REASON) {
        Ok(fd) => Some(fd),
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: logind sleep inhibitor unavailable: {error} detail=fail_open"
            );
            None
        }
    }
}

impl Inner {
    fn release(&mut self) {
        if !self.controlled {
            return;
        }
        self.controlled = false;
        // Best effort: this also runs from `Drop`, where a failure has nowhere useful to go.
        if let Err(error) = self.bus.release_control(&self.session_path) {
            flamewm_api::diag_eprintln!("flamewm-wayland: logind ReleaseControl failed: {error}");
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        // A failing `drm::init` drops the session before anything else ran; logind must not keep
        // control of a session this compositor no longer uses.
        self.release();
    }
}

/// Cloneable handle; every clone shares one bus connection and event queue.
#[derive(Clone)]
pub struct LogindSession {
    inner: Rc<RefCell<Inner>>,
    events: EventQueue,
    sleep: SleepQueue,
    locks: SessionLockQueue,
    lifecycle: LifecycleQueue,
    lifecycle_state: Rc<RefCell<LifecycleState>>,
}

fn device_numbers(path: &Path) -> Result<(u32, u32), LogindError> {
    let rdev = std::fs::metadata(path)
        .map_err(|e| LogindError::plain(format!("stat {}: {e}", path.display())))?
        .rdev();
    Ok((major(rdev), minor(rdev)))
}

fn major(dev: u64) -> u32 {
    (((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff)) as u32
}

fn minor(dev: u64) -> u32 {
    ((dev & 0xff) | ((dev >> 12) & !0xff)) as u32
}

/// Resolves the logind session object path for this process.
///
/// `XDG_SESSION_ID` is only a hint: under login managers, wrappers and `su` it can be absent or
/// stale, so any failure of `GetSession` falls back to `GetSessionByPID` for our own pid.
///
/// The process's own session (`GetSessionByPID`, the `sd_pid_get_session` answer) wins. A stale
/// `XDG_SESSION_ID` (left over from a greeter, `su`, or an earlier login) used to be trusted first
/// and pointed at an inactive or foreign session, which the backend then refused as "not an active
/// user session". The hint is only consulted when the PID lookup fails, and then the session must be
/// owned by our uid.
fn resolve_session(bus: &dyn Bus, explicit: Option<&str>) -> Result<String, LogindError> {
    let pid = std::process::id();
    let hint = explicit.map(str::trim).filter(|id| !id.is_empty());
    match bus.get_session_by_pid(pid) {
        Ok(own) => {
            if let Some(id) = hint
                && let Ok(hinted) = bus.get_session(id)
                && hinted != own
            {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: logind XDG_SESSION_ID={id} is {hinted} but this process belongs to {own}; using {own} detail=stale_session_hint"
                );
            }
            Ok(own)
        }
        Err(pid_error) => {
            let Some(id) = hint else {
                return Err(LogindError::rejected(
                    "no-session",
                    format!("no logind session for pid {pid}: {pid_error}"),
                ));
            };
            let path = bus.get_session(id).map_err(|error| {
                LogindError::rejected(
                    "no-session",
                    format!(
                        "no logind session for pid {pid} ({pid_error}) and GetSession({id}) failed: {error}"
                    ),
                )
            })?;
            let uid = rustix::process::getuid().as_raw();
            match bus.session_uid(&path) {
                Ok(owner) if owner == uid => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: logind session {path} from XDG_SESSION_ID={id} detail=hint_after_pid_failure"
                    );
                    Ok(path)
                }
                Ok(owner) => Err(LogindError::rejected(
                    "foreign-session",
                    format!("session {path} belongs to uid {owner}, not {uid}"),
                )),
                Err(error) => Err(LogindError::rejected(
                    "no-session",
                    format!("cannot read the owner of {path}: {error}"),
                )),
            }
        }
    }
}

/// The properties a session must have before this compositor may take it over.
struct Validated {
    seat_name: String,
    seat_path: String,
    /// Session activation at the end of validation. False when the wait below expired; the session
    /// is then activated explicitly (see [`activate`]) or the open fails.
    active: bool,
    /// Short log token describing what the activation wait decided, for the startup log.
    note: Option<&'static str>,
}

/// Bounded wait for the `Active` property, in logind property reads.
///
/// libseat does not wait for the greeter's VT to hand over: it activates the session itself. A session
/// that is not active yet is therefore activated at once (see [`activate`]), and only the reads after
/// that are waited for. The startup log of a healthy login spent 2779 ms in the seat stage before
/// `Session.Activate` was sent, because validation used to poll for three seconds first.
#[derive(Clone, Copy, Debug)]
struct ActiveWait {
    attempts: usize,
    interval: Duration,
}

impl ActiveWait {
    /// The pre-activation check: one read, no pause. The caller activates an inactive session next.
    const PROBE: Self = Self {
        attempts: 1,
        interval: Duration::ZERO,
    };

    /// The budget of one activation round, after `Session.Activate` + `Seat.SwitchTo`: 150 × 20 ms,
    /// about 3 s. The first read happens without a pause, and the poll stops at the first read that
    /// reports `Active`, so a healthy login never spends the whole budget.
    const AFTER_ACTIVATE: Self = Self {
        attempts: 150,
        interval: Duration::from_millis(20),
    };

    /// The same number of reads without the pauses, so the tests exercise the polling loop itself.
    #[cfg(test)]
    const IMMEDIATE: Self = Self {
        attempts: 20,
        interval: Duration::ZERO,
    };
}

/// Polls the `Active` property up to `wait.attempts` times. A read that fails counts as "not active
/// yet": the caller decides whether that is a failure (see [`activate`]).
///
/// Runs before the event loop takes over, so the short sleeps here never block a calloop callback.
fn wait_for_active(bus: &dyn Bus, session_path: &str, wait: ActiveWait) -> bool {
    for attempt in 0..wait.attempts {
        if !wait.interval.is_zero() && attempt > 0 {
            std::thread::sleep(wait.interval);
        }
        match bus.session_active(session_path) {
            Ok(true) => return true,
            Ok(false) => {}
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-wayland: logind Active read failed: {error}");
            }
        }
    }
    false
}

/// The VT this session owns, from `XDG_VTNR`, when it is set and parses.
///
/// A number below 1 is not a VT and is ignored rather than handed to `Seat.SwitchTo`.
fn vt_number() -> Option<u32> {
    parse_vt(std::env::var("XDG_VTNR").ok().as_deref())
}

/// [`vt_number`] without the environment, so the parsing is testable.
fn parse_vt(value: Option<&str>) -> Option<u32> {
    value
        .map(str::trim)
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|vt| *vt > 0)
}

/// Activation rounds. logind may refuse a request made before the session is fully set up, and the
/// old validation poll (3 s) sent the only request late enough for that. A second round, sent after
/// the first round's wait, keeps that chance without making a healthy login wait for it.
const ACTIVATE_ROUNDS: usize = 2;

/// Asks logind to make this session the active one on its seat, then waits for `Active`.
///
/// `TakeControl` does not activate the session. libseat (cosmic-comp) and wlroots' logind backend
/// call `Session.Activate` — and `Seat.SwitchTo` when the session has a VT — as part of opening it.
/// A compositor that skips this takes DRM master on a VT that still belongs to the greeter: the CRTC
/// is taken and blanked, no frame is ever presented and input/VT handling is not live.
///
/// Each round sends the requests and then waits up to `wait` for `Active`; the rounds stop at the
/// first `Active`. Returns whether the session reported `Active`; the caller fails the open on
/// `false`. The requests are best effort at this level (a failure is logged).
fn activate(
    bus: &dyn Bus,
    session_path: &str,
    seat_path: &str,
    vt: Option<u32>,
    wait: ActiveWait,
) -> bool {
    for round in 1..=ACTIVATE_ROUNDS {
        request_activation(bus, session_path, seat_path, vt);
        if wait_for_active(bus, session_path, wait) {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: logind session {session_path} detail=activated round={round}"
            );
            return true;
        }
    }
    flamewm_api::diag_eprintln!(
        "flamewm-wayland: logind session {session_path} detail=still_inactive"
    );
    false
}

/// One `Session.Activate`, and `Seat.SwitchTo` when the session has a VT. Both are logged on failure.
fn request_activation(bus: &dyn Bus, session_path: &str, seat_path: &str, vt: Option<u32>) {
    match bus.activate_session(session_path) {
        Ok(()) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: logind session {session_path} detail=activate_requested"
            );
        }
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-wayland: logind Session.Activate failed: {error}");
        }
    }
    if let Some(vt) = vt {
        match bus.switch_to(seat_path, vt) {
            Ok(()) => flamewm_api::diag_eprintln!(
                "flamewm-wayland: logind session {session_path} detail=switched_to_vt{vt}"
            ),
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: logind Seat.SwitchTo({vt}) failed: {error}"
                );
            }
        }
    }
}

/// Whether `session_path` is this process's own session.
///
/// `GetSessionByPID` is how logind itself answers the question. When that lookup fails, the session
/// is ours only on a verified hint: the caller has already checked the class is `user`, and the
/// session's owner must be `uid`. A failed lookup is never taken as "ours" on its own, because a
/// stale `XDG_SESSION_ID` can name another user's session; then the error is precise.
fn is_own_session(bus: &dyn Bus, session_path: &str, uid: u32) -> Result<bool, LogindError> {
    let pid_error = match bus.get_session_by_pid(std::process::id()) {
        Ok(own) => return Ok(own == session_path),
        Err(error) => error,
    };
    match bus.session_uid(session_path) {
        Ok(owner) if owner == uid => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: logind session {session_path} detail=own_by_verified_hint pid_lookup_failed={pid_error}"
            );
            Ok(true)
        }
        Ok(owner) => Err(LogindError::rejected(
            "foreign-session",
            format!(
                "GetSessionByPID failed ({pid_error}) and session {session_path} belongs to uid {owner}, not {uid}"
            ),
        )),
        Err(error) => Err(LogindError::rejected(
            "no-session",
            format!(
                "GetSessionByPID failed ({pid_error}) and the owner of {session_path} is unknown: {error}"
            ),
        )),
    }
}

/// Validates the resolved session.
///
/// Only a user session on the expected seat may be controlled: a greeter or another seat's session
/// belongs to somebody else, and taking control of it would steal their devices. A session of our
/// own that is not active yet is not rejected: it is reported inactive, and [`open_with_bus_waiting`]
/// activates it at once (see [`ActiveWait`]). Any other inactive session is still rejected.
fn validate_session(
    bus: &dyn Bus,
    session_path: &str,
    expected_seat: Option<&str>,
    wait: ActiveWait,
) -> Result<Validated, LogindError> {
    let class = bus.session_class(session_path)?;
    // FlameGreet runs in greetd's greeter session: allowed in greeter mode, and only for our own.
    let own_greeter = class == "greeter"
        && std::env::args().any(|arg| arg == "--greeter")
        && is_own_session(bus, session_path, rustix::process::getuid().as_raw())?;
    if class != "user" && !own_greeter {
        return Err(LogindError::rejected(
            "greeter",
            format!("session {session_path} has class {class}, not a user session"),
        ));
    }
    // The seat is checked before any activation: a foreign seat must not be activated or waited for.
    let (seat_name, seat_path) = bus.session_seat(session_path)?;
    if let Some(expected) = expected_seat.map(str::trim).filter(|seat| !seat.is_empty())
        && expected != seat_name
    {
        return Err(LogindError::rejected(
            "wrong-seat",
            format!("XDG_SEAT={expected} but session {session_path} is on seat {seat_name}"),
        ));
    }
    let mut active = bus.session_active(session_path)?;
    let mut note = None;
    if !active {
        if !is_own_session(bus, session_path, rustix::process::getuid().as_raw())? {
            return Err(LogindError::rejected(
                "inactive",
                format!("session {session_path} is not the active session on its seat"),
            ));
        }
        if wait_for_active(bus, session_path, wait) {
            active = true;
            note = Some("waited_for_active");
        }
        // Still inactive: the caller activates the session explicitly and fails the open when that
        // does not help (see [`activate`]). There is no "continue inactive" path.
    }
    Ok(Validated {
        seat_name,
        seat_path,
        active,
        note,
    })
}

impl LogindSession {
    /// Connects to the system bus, takes control of the caller's logind session and subscribes to
    /// the device pause, resume and activation signals.
    #[cfg(feature = "drm")]
    pub fn new() -> Result<Self, LogindError> {
        let bus: Rc<dyn Bus> = Rc::new(system::SystemBus::connect()?);
        let session_id = std::env::var("XDG_SESSION_ID").ok();
        let seat = std::env::var("XDG_SEAT").ok();
        let session = Self::open_with_bus(bus, session_id.as_deref(), seat.as_deref())?;
        // A lost system bus is rebuilt through a fresh private connection to the same daemon.
        session.inner.borrow_mut().reconnect_bus = Some(Rc::new(|| {
            Ok(Rc::new(system::SystemBus::connect()?) as Rc<dyn Bus>)
        }));
        Ok(session)
    }

    /// Opens the seat over libseat (seatd), for systems without `org.freedesktop.login1`.
    #[cfg(feature = "drm")]
    pub fn new_seatd() -> Result<Self, LogindError> {
        let bus: Rc<dyn Bus> = Rc::new(seatd::SeatdBus::connect()?);
        Self::open_with_bus(bus, None, None)
    }

    /// Picks the seat backend: `FLAMEWM_SEAT=logind|seatd` forces one, otherwise logind first and
    /// libseat only when login1 itself is unavailable. A session logind *rejected* (greeter, foreign
    /// seat, still inactive) stays a failure: a second broker must not override a refusal.
    /// Returns the session and the backend name for the startup line.
    #[cfg(feature = "drm")]
    pub fn open_seat() -> Result<(Self, &'static str), LogindError> {
        match std::env::var("FLAMEWM_SEAT").ok().as_deref() {
            Some("logind") => return Self::new().map(|session| (session, "logind")),
            Some("seatd" | "libseat") => {
                return Self::new_seatd().map(|session| (session, "seatd"));
            }
            _ => {}
        }
        match Self::new() {
            Ok(session) => Ok((session, "logind")),
            Err(error) if error.login1_unavailable() => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: logind unavailable ({error}); trying seatd detail=seat_fallback"
                );
                Self::new_seatd().map(|session| (session, "seatd"))
            }
            Err(error) => Err(error),
        }
    }

    /// Session discovery, validation, `TakeControl`, activation and signal subscription over any
    /// [`Bus`].
    fn open_with_bus(
        bus: Rc<dyn Bus>,
        session_id: Option<&str>,
        expected_seat: Option<&str>,
    ) -> Result<Self, LogindError> {
        Self::open_with_bus_waiting(
            bus,
            session_id,
            expected_seat,
            ActiveWait::PROBE,
            ActiveWait::AFTER_ACTIVATE,
            vt_number(),
        )
    }

    /// [`Self::open_with_bus`] with an explicit activation budget and VT, so tests do not sleep and
    /// do not depend on the ambient environment.
    fn open_with_bus_waiting(
        bus: Rc<dyn Bus>,
        session_id: Option<&str>,
        expected_seat: Option<&str>,
        wait: ActiveWait,
        after_activate: ActiveWait,
        vt: Option<u32>,
    ) -> Result<Self, LogindError> {
        let session_path = resolve_session(bus.as_ref(), session_id)?;
        let validated = validate_session(bus.as_ref(), &session_path, expected_seat, wait)?;
        bus.take_control(&session_path).map_err(|error| {
            LogindError::plain(format!(
                "logind TakeControl on {session_path} failed; run from the user's own graphical session: {error}"
            ))
        })?;
        // Control is ours from here on, so every failure below has to give it back: the guard owns
        // the release (`Inner::drop`), exactly like a running session does.
        let inner = Rc::new(RefCell::new(Inner {
            bus: Rc::clone(&bus),
            session_path: session_path.clone(),
            seat_name: validated.seat_name.clone(),
            seat_path: validated.seat_path.clone(),
            active: validated.active,
            controlled: true,
            pending: Vec::new(),
            paused_devices: BTreeSet::new(),
            bus_error: None,
            reconnect: None,
            generation: 0,
            reconnect_bus: None,
            sleep_inhibitor: None,
            sleep_inhibit_wanted: true,
        }));
        let events = EventQueue::new();
        let sleep = SleepQueue::new();
        let locks = SessionLockQueue::new();
        // Subscribed before the activation below, so an `Activate` signal that arrives while we wait
        // is queued and still flips `is_active()` later.
        bus.subscribe(&session_path, events.clone())?;
        bus.subscribe_sleep(sleep.clone())?;
        // Fail open: a refused lock match only means lock requests go unseen, never a failed open.
        if let Err(error) = bus.subscribe_session_lock(&session_path, locks.clone()) {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: logind session lock signals unavailable: {error} detail=fail_open"
            );
        }
        // Held for the whole live session; the sleep handler releases it only around suspend.
        inner.borrow_mut().sleep_inhibitor = acquire_sleep_inhibitor(bus.as_ref());
        if let Some(note) = validated.note {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: logind session {session_path} detail={note}"
            );
        }
        // `TakeControl` only hands over the devices: the session has to be activated explicitly,
        // like libseat and wlroots' logind backend do. Fail closed when it still will not activate:
        // continuing would take DRM master on a VT that belongs to the greeter (black screen, no
        // frames, no VT switches) instead of leaving a diagnosable failure behind.
        if !validated.active {
            if !activate(
                bus.as_ref(),
                &session_path,
                &validated.seat_path,
                vt,
                after_activate,
            ) {
                return Err(LogindError::rejected(
                    "inactive_after_activate",
                    format!(
                        "session {session_path} is still not active after Session.Activate and Seat.SwitchTo"
                    ),
                ));
            }
            inner.borrow_mut().active = true;
        }
        Ok(Self {
            inner,
            events,
            sleep,
            locks,
            lifecycle: LifecycleQueue::new(),
            lifecycle_state: Rc::new(RefCell::new(LifecycleState::default())),
        })
    }

    /// Dispatches pending bus messages without blocking. Callbacks only enqueue.
    ///
    /// A bus failure starts a bounded reconnect (see [`Self::reconnect`]); while it retries, this
    /// drives one attempt when the backoff is due. [`Self::bus_error`] is only set once the attempts
    /// are spent (or the bus cannot be re-made), and [`Self::bus_fd`] is `None` for the whole outage
    /// so the caller drops its watch instead of spinning on a dead descriptor. Events queued before
    /// the failure are still delivered by [`Self::take_events`].
    pub fn pump(&self) {
        let bus = {
            let inner = self.inner.borrow();
            if inner.bus_error.is_some() {
                return;
            }
            if inner.reconnect.is_some() {
                drop(inner);
                self.reconnect();
                return;
            }
            Rc::clone(&inner.bus)
        };
        if let Err(error) = bus.pump() {
            self.bus_lost(error);
        }
    }

    /// Records a lost bus and starts the retry, or makes the failure terminal on a bus that cannot
    /// be re-made.
    fn bus_lost(&self, error: LogindError) {
        flamewm_api::diag_eprintln!("flamewm-wayland: logind bus lost: {error} detail=bus_lost");
        let mut inner = self.inner.borrow_mut();
        if inner.reconnect_bus.is_none() {
            inner.bus_error = Some(error);
            return;
        }
        if inner.reconnect.is_none() {
            inner.reconnect = Some(Reconnect::new(Instant::now(), error));
        }
    }

    /// Whether a lost bus is still being retried.
    #[allow(dead_code)] // Reconnect status kept for diagnostics; no caller in this build.
    pub fn reconnecting(&self) -> bool {
        self.inner.borrow().reconnect.is_some()
    }

    /// How long until the next reconnect attempt, for the caller's timer. `None` when no reconnect
    /// is pending.
    pub fn next_reconnect_wait(&self) -> Option<Duration> {
        self.inner
            .borrow()
            .reconnect
            .as_ref()
            .map(|state| state.wait(Instant::now()))
    }

    /// One reconnect tick: when the backoff is due, rebuilds the connection, the signal
    /// subscriptions and the session state, then makes it the live bus again. Returns whether the
    /// bus is usable afterwards. A failed attempt is logged and scheduled with the next backoff;
    /// after [`RECONNECT_ATTEMPTS`] the failure becomes terminal ([`Self::bus_error`]).
    pub fn reconnect(&self) -> bool {
        let now = Instant::now();
        let (factory, due, exhausted) = {
            let inner = self.inner.borrow();
            let Some(state) = inner.reconnect.as_ref() else {
                return true;
            };
            (
                inner.reconnect_bus.clone(),
                state.due(now),
                state.exhausted(),
            )
        };
        if !due {
            return false;
        }
        if exhausted {
            self.give_up_reconnect();
            return false;
        }
        let Some(factory) = factory else {
            self.give_up_reconnect();
            return false;
        };
        match factory().and_then(|bus| self.reestablish(bus)) {
            Ok(()) => {
                self.inner.borrow_mut().reconnect = None;
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: logind bus reconnected detail=bus_reconnected"
                );
                true
            }
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: logind bus reconnect failed: {error} detail=reconnect_retry"
                );
                if let Some(state) = self.inner.borrow_mut().reconnect.as_mut() {
                    state.failed(now, error);
                }
                false
            }
        }
    }

    /// Ends the reconnect: the bus stays failed and the caller stops watching it.
    fn give_up_reconnect(&self) {
        let mut inner = self.inner.borrow_mut();
        let error = inner
            .reconnect
            .as_mut()
            .and_then(|state| state.last_error.take())
            .unwrap_or_else(|| LogindError::plain("logind bus reconnect exhausted".to_owned()));
        inner.reconnect = None;
        inner.bus_error = Some(LogindError::plain(format!(
            "logind bus reconnect exhausted: {error}"
        )));
    }

    /// Rebuilds everything the dead connection owned on `bus`, then swaps it in. The candidate is
    /// dropped (and its connection closed) when a step fails, so a half-restored bus never becomes
    /// live.
    fn reestablish(&self, bus: Rc<dyn Bus>) -> Result<(), LogindError> {
        let (session_path, inhibit_wanted, controlled) = {
            let inner = self.inner.borrow();
            (
                inner.session_path.clone(),
                inner.sleep_inhibit_wanted,
                inner.controlled,
            )
        };
        // Subscriptions first: a pause or sleep signal that arrives while the rest is rebuilt must
        // still be queued.
        bus.subscribe(&session_path, self.events.clone())?;
        bus.subscribe_sleep(self.sleep.clone())?;
        if let Err(error) = bus.subscribe_session_lock(&session_path, self.locks.clone()) {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: logind session lock signals unavailable after reconnect: {error} detail=fail_open"
            );
        }
        // Control went away with the old connection. A session that already gave it up does not
        // take it again.
        if controlled {
            bus.take_control(&session_path)?;
        }
        let active = bus.session_active(&session_path)?;
        // The old inhibitor belonged to the dead connection, so it is replaced. A deliberate
        // release for suspend is not undone: only a wanted inhibitor is taken again.
        let inhibitor = if inhibit_wanted {
            acquire_sleep_inhibitor(bus.as_ref())
        } else {
            None
        };
        let mut inner = self.inner.borrow_mut();
        inner.bus = bus;
        inner.active = active;
        inner.controlled = controlled;
        inner.sleep_inhibitor = inhibitor;
        inner.generation = bump_generation(inner.generation);
        Ok(())
    }

    /// The reconnect generation: starts at 0 and increases by one on every successful reestablish.
    /// A bus watch compares it with the value it was installed under, because the fresh connection
    /// may reuse the old descriptor number.
    pub fn reconnect_generation(&self) -> u64 {
        self.inner.borrow().generation
    }

    /// Refuses device work while the bus is lost or reconnecting: a device taken over a dead
    /// connection would never be tracked, so acquisition fails closed until the bus is back.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    fn ensure_bus(&self) -> Result<(), LogindError> {
        let inner = self.inner.borrow();
        if let Some(state) = inner.reconnect.as_ref() {
            return Err(LogindError::plain(format!(
                "logind bus reconnecting: device acquisition refused (next attempt in {:?})",
                state.wait(Instant::now())
            )));
        }
        if let Some(error) = inner.bus_error.as_ref() {
            return Err(LogindError::plain(format!("logind bus lost: {error}")));
        }
        Ok(())
    }

    /// The failure that ended the bus connection for good, as text, or `None` while it is healthy
    /// or reconnecting.
    pub fn bus_error(&self) -> Option<String> {
        self.inner
            .borrow()
            .bus_error
            .as_ref()
            .map(ToString::to_string)
    }

    /// The bus descriptor, so the caller can sleep until logind has something to say. `None` while
    /// the bus is failed or reconnecting: the caller must remove its source rather than wait on it.
    pub fn bus_fd(&self) -> Option<RawFd> {
        let inner = self.inner.borrow();
        if inner.bus_error.is_some() || inner.reconnect.is_some() {
            return None;
        }
        inner.bus.watch_fd()
    }

    /// Whether the bus holds queued outgoing data, so the caller should also watch for writability.
    /// Always `false` while the bus is failed or reconnecting.
    #[allow(dead_code)] // Write-interest probe kept for the bus poll loop; no caller yet.
    pub fn bus_wants_write(&self) -> bool {
        let inner = self.inner.borrow();
        inner.bus_error.is_none() && inner.reconnect.is_none() && inner.bus.wants_write()
    }

    /// Whether the sleep delay inhibitor is currently held, so logind waits for this process before
    /// it suspends.
    pub fn holds_sleep_inhibitor(&self) -> bool {
        self.inner.borrow().sleep_inhibitor.is_some()
    }

    /// Gives up the sleep delay inhibitor so logind may suspend. Returns whether one was held. The
    /// descriptor is closed here, which is the release logind waits for; the caller does its scanout
    /// quiesce before calling this.
    pub fn release_sleep_inhibitor(&self) -> bool {
        let mut inner = self.inner.borrow_mut();
        inner.sleep_inhibit_wanted = false;
        inner.sleep_inhibitor.take().is_some()
    }

    /// Takes the sleep delay inhibitor again after resume. A no-op when one is already held. Fail open:
    /// a refused `Inhibit` is logged and the session continues without it. While a reconnect is in
    /// progress the want is recorded only: the reconnect takes the inhibitor on the fresh bus.
    pub fn retake_sleep_inhibitor(&self) {
        let bus = {
            let mut inner = self.inner.borrow_mut();
            inner.sleep_inhibit_wanted = true;
            if inner.sleep_inhibitor.is_some()
                || inner.bus_error.is_some()
                || inner.reconnect.is_some()
            {
                return;
            }
            Rc::clone(&inner.bus)
        };
        let fd = acquire_sleep_inhibitor(bus.as_ref());
        self.inner.borrow_mut().sleep_inhibitor = fd;
    }

    /// Drains the `PrepareForSleep` notifications seen since the last call, in order. Sleep is not a
    /// device pause: nothing here needs an acknowledgement.
    pub fn take_sleep_events(&self) -> Vec<SleepEvent> {
        let events = self.sleep.drain();
        for event in &events {
            let mut state = self.lifecycle_state.borrow_mut();
            match event {
                SleepEvent::Prepare => state.suspended = true,
                SleepEvent::Resumed if state.suspended => {
                    state.suspended = false;
                    // The resume edge is complete at drain time; publish exactly once for it.
                    drop(state);
                    if let Some(signal) = event.control_signal() {
                        self.lifecycle.push(signal);
                    }
                }
                SleepEvent::Resumed => {}
            }
        }
        events
    }

    /// Drains the lifecycle control signals queued by [`Self::take_session_lock_events`] and
    /// [`Self::take_sleep_events`], in transition order. The control publisher emits each one;
    /// subscribing alone never queues a signal, so a reconnect cannot replay a stale edge.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn take_pending_lifecycle_signals(
        &self,
    ) -> Vec<flamewm_control_wire::ControlSignal> {
        self.lifecycle.drain()
    }

    /// Drains the `Session.Lock` / `Session.Unlock` requests seen since the last call, in order. The
    /// request only reports logind's ask; whether to act on it is the compositor's decision.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn take_session_lock_events(&self) -> Vec<SessionLockEvent> {
        let events = self.locks.drain();
        for event in &events {
            let signal = {
                let mut state = self.lifecycle_state.borrow_mut();
                let target = matches!(event, SessionLockEvent::Lock);
                if state.locked == target {
                    continue;
                }
                state.locked = target;
                event.control_signal()
            };
            self.lifecycle.push(signal);
        }
        events
    }

    /// Gives one device back to logind (`ReleaseDevice`), by its `dev_t`.
    ///
    /// Used for a card that was opened but will not be driven, and for one whose `DrmDevice` failed
    /// to build. logind refuses a second `TakeDevice` for a device that is still marked taken, so
    /// without this a retry fails with "Device already taken". The caller closes its descriptor
    /// first: after this call the device belongs to logind again.
    pub fn release_device(&self, rdev: u64) -> Result<(), LogindError> {
        let (bus, session_path) = {
            let inner = self.inner.borrow();
            (Rc::clone(&inner.bus), inner.session_path.clone())
        };
        bus.release_device(&session_path, major(rdev), minor(rdev))
    }

    /// Drains the pause, resume and activation events seen since the last call, in delivery order.
    ///
    /// A `pause` handed out here becomes pending: the compositor has seen the pause, so
    /// [`Self::ack_pause`] may now complete it. `force` and `gone` are not tracked because logind
    /// never waits for them.
    ///
    /// A device pause is per-device bookkeeping only. Session activation changes on
    /// `ActivateSession` alone, so a keyboard or touchpad pause can no longer mark the session
    /// inactive for the rest of its life.
    pub fn take_events(&self) -> Vec<Event> {
        let events = self.events.drain();
        let mut inner = self.inner.borrow_mut();
        // Bookkeeping reads the drained events by reference, so the same Vec is returned instead
        // of being rebuilt event by event.
        for event in &events {
            match event {
                Event::Pause { major, minor, kind } => {
                    // `gone` means the device left the seat, so it is neither paused nor resumable.
                    if *kind != PauseKind::Gone {
                        inner.paused_devices.insert((*major, *minor));
                    }
                    if kind.needs_ack() {
                        inner.pending.push((*major, *minor));
                    }
                }
                Event::Resume { major, minor, .. } => {
                    if !inner.paused_devices.remove(&(*major, *minor)) {
                        flamewm_api::diag_eprintln!(
                            "flamewm-wayland: logind resume {major}:{minor} detail=resume_without_pause"
                        );
                    }
                }
                Event::ActivateSession => inner.active = true,
            }
        }
        events
    }

    /// Completes one paused device. This is the only place `PauseDeviceComplete` is sent.
    ///
    /// Each paused device is acknowledged exactly once: the device leaves the pending list before
    /// the call, so a repeated ack fails instead of repeating the reply. A call that fails is put
    /// back so the caller can retry.
    pub fn ack_pause(&self, major: u32, minor: u32) -> Result<(), LogindError> {
        let (bus, session_path) = {
            let mut inner = self.inner.borrow_mut();
            match inner
                .pending
                .iter()
                .position(|device| *device == (major, minor))
            {
                Some(index) => {
                    inner.pending.remove(index);
                }
                None => {
                    return Err(LogindError::plain(format!(
                        "ack_pause({major}:{minor}): device is not pending a pause reply"
                    )));
                }
            }
            (Rc::clone(&inner.bus), inner.session_path.clone())
        };
        if let Err(error) = bus.pause_device_complete(&session_path, major, minor) {
            self.inner.borrow_mut().pending.push((major, minor));
            return Err(error);
        }
        Ok(())
    }

    /// Gives control of the session back to logind. Idempotent, so it is safe from both an explicit
    /// shutdown path and `Drop`.
    pub fn release_control(&self) -> Result<(), LogindError> {
        let (bus, session_path, controlled) = {
            let inner = self.inner.borrow();
            (
                Rc::clone(&inner.bus),
                inner.session_path.clone(),
                inner.controlled,
            )
        };
        if !controlled {
            return Ok(());
        }
        bus.release_control(&session_path)?;
        self.inner.borrow_mut().controlled = false;
        Ok(())
    }

    /// Devices that are waiting for [`Self::ack_pause`].
    #[cfg(test)]
    fn pending_devices(&self) -> Vec<(u32, u32)> {
        self.inner.borrow().pending.clone()
    }

    /// Devices logind paused and has not resumed yet. Independent of the activation flag.
    #[cfg(test)]
    fn paused_devices(&self) -> Vec<(u32, u32)> {
        self.inner.borrow().paused_devices.iter().copied().collect()
    }

    /// The session object path this handle controls.
    #[cfg(test)]
    fn path(&self) -> String {
        self.inner.borrow().session_path.clone()
    }

    /// Test-only view of the cached session-active flag (the `Session` trait's `is_active` only
    /// exists in `drm` builds).
    #[cfg(test)]
    fn is_active_flag(&self) -> bool {
        self.inner.borrow().active
    }

    /// Test-only: pretend logind took the session away without pausing a device, so the resume path
    /// can be checked against an inactive session without a seat.
    #[cfg(test)]
    fn clear_active_flag(&self) {
        self.inner.borrow_mut().active = false;
    }
}

#[cfg(feature = "drm")]
impl smithay::backend::session::AsErrno for LogindError {
    fn as_errno(&self) -> Option<i32> {
        self.cause.as_ref().and_then(std::io::Error::raw_os_error)
    }
}

#[cfg(feature = "drm")]
impl From<dbus::Error> for LogindError {
    fn from(error: dbus::Error) -> Self {
        let name = error.name().unwrap_or("dbus error");
        let cause = acquire::dbus_error_errno(name).map(std::io::Error::from_raw_os_error);
        Self {
            text: format!("{name}: {}", error.message().unwrap_or("")),
            cause,
        }
    }
}

#[cfg(feature = "drm")]
impl smithay::backend::session::Session for LogindSession {
    type Error = LogindError;

    fn open(
        &mut self,
        path: &Path,
        _flags: smithay::reexports::rustix::fs::OFlags,
    ) -> Result<OwnedFd, Self::Error> {
        self.ensure_bus()?;
        let (major, minor) = device_numbers(path)?;
        let mut inner = self.inner.borrow_mut();
        let session_path = inner.session_path.clone();
        let (fd, paused) = inner.bus.take_device(&session_path, major, minor)?;
        // `paused` is about this device, not about the session: a device logind hands over paused
        // (the VT is being switched, the device was reclaimed) says nothing about whether the
        // session is the active one on its seat.
        if paused {
            inner.paused_devices.insert((major, minor));
        }
        Ok(fd)
    }

    fn close(&mut self, fd: OwnedFd) -> Result<(), Self::Error> {
        let meta = File::from(fd)
            .metadata()
            .map_err(|e| LogindError::plain(format!("fstat device: {e}")))?;
        let key = (major(meta.rdev()), minor(meta.rdev()));
        let inner = self.inner.borrow();
        inner.bus.release_device(&inner.session_path, key.0, key.1)
    }

    fn change_vt(&mut self, vt: i32) -> Result<(), Self::Error> {
        let inner = self.inner.borrow();
        let vt = u32::try_from(vt).map_err(|_| LogindError::plain(format!("invalid VT {vt}")))?;
        inner.bus.switch_to(&inner.seat_path, vt)
    }

    fn is_active(&self) -> bool {
        self.inner.borrow().active
    }

    fn seat(&self) -> String {
        self.inner.borrow().seat_name.clone()
    }
}

#[cfg(test)]
mod session_lock_queue_tests {
    use super::tests::FakeBus;
    use super::*;

    /// A [`FakeBus`] that captures the `Session.Lock` queue, or refuses the match when asked to.
    struct LockBus {
        fake: FakeBus,
        locks: RefCell<Option<SessionLockQueue>>,
        refuse_lock_match: bool,
    }

    impl Bus for LockBus {
        fn get_session(&self, id: &str) -> Result<String, LogindError> {
            self.fake.get_session(id)
        }
        fn get_session_by_pid(&self, pid: u32) -> Result<String, LogindError> {
            self.fake.get_session_by_pid(pid)
        }
        fn session_seat(&self, session_path: &str) -> Result<(String, String), LogindError> {
            self.fake.session_seat(session_path)
        }
        fn session_class(&self, session_path: &str) -> Result<String, LogindError> {
            self.fake.session_class(session_path)
        }
        fn session_uid(&self, session_path: &str) -> Result<u32, LogindError> {
            self.fake.session_uid(session_path)
        }
        fn session_active(&self, session_path: &str) -> Result<bool, LogindError> {
            self.fake.session_active(session_path)
        }
        fn take_control(&self, session_path: &str) -> Result<(), LogindError> {
            self.fake.take_control(session_path)
        }
        fn release_control(&self, session_path: &str) -> Result<(), LogindError> {
            self.fake.release_control(session_path)
        }
        fn activate_session(&self, session_path: &str) -> Result<(), LogindError> {
            self.fake.activate_session(session_path)
        }
        fn pause_device_complete(
            &self,
            session_path: &str,
            major: u32,
            minor: u32,
        ) -> Result<(), LogindError> {
            self.fake.pause_device_complete(session_path, major, minor)
        }
        fn take_device(
            &self,
            session_path: &str,
            major: u32,
            minor: u32,
        ) -> Result<(OwnedFd, bool), LogindError> {
            self.fake.take_device(session_path, major, minor)
        }
        fn release_device(
            &self,
            session_path: &str,
            major: u32,
            minor: u32,
        ) -> Result<(), LogindError> {
            self.fake.release_device(session_path, major, minor)
        }
        fn switch_to(&self, seat_path: &str, vt: u32) -> Result<(), LogindError> {
            self.fake.switch_to(seat_path, vt)
        }
        fn subscribe(&self, session_path: &str, queue: EventQueue) -> Result<(), LogindError> {
            self.fake.subscribe(session_path, queue)
        }
        fn subscribe_sleep(&self, queue: SleepQueue) -> Result<(), LogindError> {
            self.fake.subscribe_sleep(queue)
        }
        fn subscribe_session_lock(
            &self,
            _session_path: &str,
            queue: SessionLockQueue,
        ) -> Result<(), LogindError> {
            if self.refuse_lock_match {
                return Err(LogindError::plain("Match refused".to_owned()));
            }
            *self.locks.borrow_mut() = Some(queue);
            Ok(())
        }
        fn inhibit_sleep(&self, who: &str, reason: &str) -> Result<OwnedFd, LogindError> {
            self.fake.inhibit_sleep(who, reason)
        }
        fn pump(&self) -> Result<(), LogindError> {
            self.fake.pump()
        }
        fn watch_fd(&self) -> Option<RawFd> {
            self.fake.watch_fd()
        }
    }

    fn open(refuse_lock_match: bool) -> (LogindSession, Rc<LockBus>) {
        let bus = Rc::new(LockBus {
            fake: FakeBus::new(),
            locks: RefCell::new(None),
            refuse_lock_match,
        });
        let dyn_bus: Rc<dyn Bus> = bus.clone();
        let session =
            LogindSession::open_with_bus(dyn_bus, Some("5"), Some("seat0")).expect("user session");
        (session, bus)
    }

    #[test]
    fn lock_requests_drain_in_order_and_only_once() {
        let (session, bus) = open(false);
        assert_eq!(session.take_session_lock_events().len(), 0);
        let queue = bus.locks.borrow().clone().expect("lock match subscribed");
        queue.push(SessionLockEvent::Lock);
        queue.push(SessionLockEvent::Unlock);
        queue.push(SessionLockEvent::Lock);
        assert_eq!(
            session.take_session_lock_events(),
            vec![
                SessionLockEvent::Lock,
                SessionLockEvent::Unlock,
                SessionLockEvent::Lock
            ]
        );
        assert_eq!(session.take_session_lock_events().len(), 0);
    }

    #[test]
    fn a_refused_lock_match_fails_open_with_no_requests() {
        let (session, bus) = open(true);
        assert!(bus.locks.borrow().is_none());
        assert_eq!(session.take_session_lock_events().len(), 0);
    }
}

#[cfg(test)]
mod reconnect_tests {
    use super::tests::{Call, session};
    use super::*;

    #[test]
    fn backoff_doubles_from_one_second_and_caps() {
        let mut backoff = Backoff::default();
        assert_eq!(backoff.delay(), Duration::ZERO);
        let mut waits = Vec::new();
        for _ in 0..8 {
            backoff.failed();
            waits.push(backoff.delay());
        }
        assert_eq!(
            waits,
            vec![
                Duration::from_secs(1),
                Duration::from_secs(2),
                Duration::from_secs(4),
                Duration::from_secs(8),
                Duration::from_secs(16),
                RECONNECT_MAX,
                RECONNECT_MAX,
                RECONNECT_MAX,
            ]
        );
    }

    #[test]
    fn backoff_budget_is_bounded() {
        let mut backoff = Backoff::default();
        for _ in 0..RECONNECT_ATTEMPTS - 1 {
            backoff.failed();
        }
        assert!(!backoff.exhausted());
        backoff.failed();
        assert!(backoff.exhausted());
    }

    #[test]
    fn reconnect_generation_bump_is_monotonic_and_saturating() {
        assert_eq!(bump_generation(0), 1);
        assert_eq!(bump_generation(41), 42);
        assert_eq!(bump_generation(u64::MAX), u64::MAX);
    }

    #[test]
    fn reconnect_waits_between_attempts() {
        let now = Instant::now();
        let mut state = Reconnect::new(now, LogindError::plain("bus down".to_owned()));
        assert!(state.due(now), "the first attempt is immediate");
        state.failed(now, LogindError::plain("still down".to_owned()));
        assert!(!state.due(now));
        assert_eq!(state.wait(now), Duration::from_secs(1));
        assert!(state.due(now + Duration::from_secs(1)));
    }

    /// The state machine rebuilds subscriptions, control, activation and the inhibitor on a fresh
    /// bus, and swaps it in only after every step succeeded.
    #[test]
    fn reconnect_reestablishes_the_session_on_a_fresh_bus() {
        let (session, old) = session();
        let fresh = Rc::new(super::tests::FakeBus::new());
        fresh.active.set(false);
        let fresh_bus: Rc<dyn Bus> = fresh.clone();
        session.inner.borrow_mut().reconnect_bus = Some(Rc::new(move || Ok(fresh_bus.clone())));

        *old.pump_fault.borrow_mut() = Some("connection closed".to_owned());
        session.pump();
        assert!(session.reconnecting());
        assert!(
            session.bus_error().is_none(),
            "a retry is not a terminal failure"
        );
        assert!(
            session.bus_fd().is_none(),
            "the dead descriptor is withdrawn"
        );

        assert_eq!(session.reconnect_generation(), 0);
        assert!(session.reconnect(), "the first attempt is immediate");
        assert!(!session.reconnecting());
        assert_eq!(
            session.reconnect_generation(),
            1,
            "a swapped-in bus bumps the generation"
        );
        assert_eq!(fresh.count(&Call::Subscribe), 1);
        assert_eq!(fresh.count(&Call::SubscribeSleep), 1);
        assert_eq!(fresh.count(&Call::TakeControl), 1);
        assert_eq!(fresh.count(&Call::Inhibit), 1);
        assert!(!session.is_active_flag(), "Active is re-read from logind");
    }

    /// A refused reconnect keeps the session in the retry state, and device acquisition stays
    /// closed until it succeeds.
    #[test]
    fn device_acquisition_is_refused_while_reconnecting() {
        let (session, old) = session();
        let refused: BusFactory = Rc::new(|| Err(LogindError::plain("logind down".to_owned())));
        session.inner.borrow_mut().reconnect_bus = Some(refused);
        *old.pump_fault.borrow_mut() = Some("lost".to_owned());
        session.pump();
        assert!(session.ensure_bus().is_err());
        assert!(!session.reconnect(), "the daemon is still down");
        assert!(session.reconnecting());
        assert!(session.ensure_bus().is_err());
    }

    /// Without a factory the old behavior is kept: the first failure is terminal.
    #[test]
    fn failure_without_a_factory_stays_terminal() {
        let (session, old) = session();
        *old.pump_fault.borrow_mut() = Some("connection closed".to_owned());
        session.pump();
        assert!(!session.reconnecting());
        assert_eq!(session.bus_error().as_deref(), Some("connection closed"));
    }

    /// A resume that is drained while the bus is reconnecting must not lose the sleep inhibitor: the
    /// re-take is recorded and the reconnect takes the inhibitor on the fresh bus.
    #[test]
    fn resume_during_reconnect_retakes_the_sleep_inhibitor_on_the_fresh_bus() {
        let (session, old) = session();
        let fresh = Rc::new(super::tests::FakeBus::new());
        let fresh_bus: Rc<dyn Bus> = fresh.clone();
        session.inner.borrow_mut().reconnect_bus = Some(Rc::new(move || Ok(fresh_bus.clone())));

        assert!(session.release_sleep_inhibitor(), "released for suspend");
        *old.pump_fault.borrow_mut() = Some("connection closed".to_owned());
        session.pump();
        assert!(session.reconnecting());

        session.retake_sleep_inhibitor();
        assert!(!session.holds_sleep_inhibitor(), "no bus to ask yet");
        assert!(session.reconnect(), "the first attempt is immediate");
        assert!(session.holds_sleep_inhibitor());
        assert_eq!(fresh.count(&Call::Inhibit), 1);
    }
}
