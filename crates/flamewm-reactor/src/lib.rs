//! Small calloop-backed reactor for FlameWM's single desktop event loop.
//!
//! Registered I/O objects are transferred to calloop and are released with the registration; this
//! crate never duplicates a descriptor. Tokio is deliberately not part of this integration boundary.

use std::cell::Cell;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};
use std::panic::Location;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use calloop::generic::Generic;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, Mode, PostAction, Readiness, RegistrationToken};

/// FD interest flag accepted by the registration methods. Re-exported through this facade so
/// callers need no direct `calloop` dependency (`.vendor/smithay-master/src/reexports.rs:5`).
pub use calloop::Interest;
/// Thread-safe wake for the reactor. Re-exported so callers need no direct `calloop` dependency.
pub use calloop::ping::Ping;

pub mod pidfd;

pub mod child_pipe;
pub mod timeline;
pub use child_pipe::ChildPipe;
pub use timeline::{Easing, Start, Timeline, TransitionId};

/// Readiness flags exposed by the reactor without leaking calloop's source types.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FdReadiness {
    pub readable: bool,
    pub writable: bool,
    pub error: bool,
    pub hangup: bool,
}

/// Action returned by an FD callback after handling readiness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FdAction {
    /// Keep the source registered for later readiness notifications.
    Continue,
    /// Remove the source and drop its owned descriptor.
    Remove,
}

impl From<Readiness> for FdReadiness {
    fn from(readiness: Readiness) -> Self {
        Self {
            readable: readiness.readable,
            writable: readiness.writable,
            error: readiness.error,
            // calloop's epoll backend delivers a peer hangup as plain readability and never sets
            // `error`; the mapping is kept so any backend that reports errors surfaces both flags.
            hangup: readiness.error,
        }
    }
}

/// The process-local event loop owner.
///
/// Dropping the reactor is loop exit: the calloop loop drops first, unregistering and
/// dropping every registered source, closure, and owned descriptor. [`ReactorHandle`]s
/// are weak, so handles captured by those closures cannot keep the loop alive past exit.
pub struct Reactor {
    event_loop: EventLoop<'static, ()>,
    /// Strong owner of the loop handle that [`ReactorHandle`]s point at weakly. `calloop` does
    /// not export its `WeakLoopHandle`, so the weak reference is taken through this `Rc`.
    handle_owner: Rc<calloop::LoopHandle<'static, ()>>,
    wake: WakeDeadline,
    owned_wakes: Vec<WakeDeadline>,
    /// Shared dirty flag for every deadline slot this reactor handed out. A slot sets it on
    /// change, so dispatch recomputes the earliest deadline only when a slot actually changed.
    wake_dirty: Rc<Cell<bool>>,
    /// Cached earliest deadline over all slots; outer `None` means "recompute on next read".
    cached_wake: Option<Option<Instant>>,
}

/// Shared wake deadline: dispatch never sleeps past it. Owners set it from their tick without
/// reactor access. `None` leaves dispatch bounded only by its own timeout (zero idle wakeups).
#[derive(Clone, Debug, Default)]
pub struct WakeDeadline {
    at: Rc<Cell<Option<Instant>>>,
    /// Marked when the value changes; the reactor clears it after recomputing the earliest.
    dirty: Rc<Cell<bool>>,
}

impl WakeDeadline {
    /// A fresh unset slot that reports its writes through `dirty`.
    fn with_dirty(dirty: Rc<Cell<bool>>) -> Self {
        Self {
            at: Rc::new(Cell::new(None)),
            dirty,
        }
    }

    /// Stores `at` and dirties the reactor cache only on an actual change.
    ///
    /// Republishing the same value leaves the cache clean (no rescan); any
    /// change - earlier, later, or cleared - dirties it, and the next
    /// `dispatch` recomputes the earliest deadline across all slots before
    /// parking, so an earlier write is never slept past. Slots are
    /// `Rc<Cell<..>>`, so writers are confined to the reactor thread: a
    /// tick runs inside dispatch and the following dispatch observes it;
    /// no cross-thread wakeup is needed (or possible through this type).
    /// While the reactor is parked inside `dispatch`, no reactor-thread
    /// writer can run at all; the callback that sets an earlier deadline
    /// is itself evidence the wait ended, and the next `dispatch`
    /// recomputes from the dirty flag before parking again.
    pub fn set(&self, at: Option<Instant>) {
        if self.at.get() != at {
            self.at.set(at);
            self.dirty.set(true);
        }
    }

    #[must_use]
    pub fn get(&self) -> Option<Instant> {
        self.at.get()
    }
}

/// Dispatch timeout bounded by a pending wake deadline. Pure for unit tests.
#[must_use]
pub fn bounded_timeout(
    timeout: Option<Duration>,
    deadline: Option<Instant>,
    now: Instant,
) -> Option<Duration> {
    let Some(at) = deadline else {
        return timeout;
    };
    let until = at.saturating_duration_since(now);
    Some(timeout.map_or(until, |timeout| timeout.min(until)))
}

#[must_use]
pub fn earliest_deadline(deadlines: impl IntoIterator<Item = Option<Instant>>) -> Option<Instant> {
    deadlines.into_iter().flatten().min()
}

/// A descriptor owned elsewhere, as an `AsFd` source for any calloop loop. The owner keeps it
/// open for as long as the source is registered.
pub struct BorrowedRawFd(pub RawFd);

impl AsFd for BorrowedRawFd {
    fn as_fd(&self) -> BorrowedFd<'_> {
        // The caller keeps this descriptor alive for the registration lifetime.
        #[allow(unsafe_code)]
        unsafe {
            BorrowedFd::borrow_raw(self.0)
        }
    }
}

impl AsRawFd for BorrowedRawFd {
    fn as_raw_fd(&self) -> RawFd {
        self.0
    }
}

/// Deadline of the next repetition on a fixed cadence anchored at `anchor`.
///
/// Re-arming with `Instant::now() + delay` folds the callback latency into every period, so the
/// cadence slowly drifts, and after a suspend the overdue periods fire back to back. Anchoring to
/// the first deadline keeps the cadence steady and skips straight past missed periods, turning a
/// catch-up burst into one wakeup.
#[must_use]
fn next_repeat_deadline(anchor: Instant, delay: Duration, now: Instant) -> Instant {
    let period = delay.as_nanos().max(1);
    let elapsed = now.saturating_duration_since(anchor).as_nanos();
    let wait = (elapsed / period + 1)
        .saturating_mul(period)
        .saturating_sub(elapsed);
    let wait = Duration::from_nanos(u64::try_from(wait).unwrap_or(u64::MAX));
    // `now` is a poor overflow fallback: it makes an unrepresentably distant timer due
    // immediately, so each callback can re-arm another immediate callback.
    now.checked_add(wait).unwrap_or_else(|| {
        now.checked_add(Duration::from_secs(1))
            .or_else(|| anchor.checked_add(delay))
            .unwrap_or(now)
    })
}

impl Reactor {
    /// Creates an empty reactor.
    pub fn new() -> calloop::Result<Self> {
        let wake_dirty = Rc::new(Cell::new(false));
        let event_loop = EventLoop::try_new()?;
        let handle_owner = Rc::new(event_loop.handle());
        Ok(Self {
            event_loop,
            handle_owner,
            wake: WakeDeadline::with_dirty(Rc::clone(&wake_dirty)),
            owned_wakes: Vec::new(),
            wake_dirty,
            cached_wake: None,
        })
    }

    /// Creates an owned wake slot that participates in [`Self::dispatch`] only while at least
    /// one clone is held outside the reactor. Dropping the last outside clone retires the slot:
    /// it is removed from the owned set (and its deadline stops pinning dispatch) no later than
    /// the next dispatch or slot creation, so a replaced or hidden surface cannot leak a stale
    /// subscription or keep waking the loop at its old deadline. The shared slot from
    /// [`Self::wake_deadline`] is not owned and is unaffected.
    #[must_use]
    pub fn owned_wake_deadline(&mut self) -> WakeDeadline {
        self.prune_dead_owned_wakes();
        let wake = WakeDeadline::with_dirty(Rc::clone(&self.wake_dirty));
        self.owned_wakes.push(wake.clone());
        // A new slot starts unset, but invalidating here keeps the invariant local to creation.
        self.cached_wake = None;
        wake
    }

    /// Drops owned slots whose only remaining clone is the reactor's own entry.
    ///
    /// The reactor stores exactly one clone per owned slot, so `strong_count == 1` on the
    /// slot's cell means every outside owner has dropped its handle (demand ended). Any
    /// pruning invalidates the cached earliest deadline, because a retired slot's last value
    /// must not survive as the dispatch bound. Slots are `Rc` (reactor-thread confined), so
    /// the count is exact, never racy.
    fn prune_dead_owned_wakes(&mut self) {
        let before = self.owned_wakes.len();
        self.owned_wakes
            .retain(|slot| Rc::strong_count(&slot.at) > 1);
        if self.owned_wakes.len() != before {
            self.cached_wake = None;
        }
    }

    /// Earliest deadline across all slots, recomputed only after a slot write dirties the cache.
    /// Absolute deadlines stay valid until changed, so a clean cache never needs a clock read.
    fn earliest_wake(&mut self) -> Option<Instant> {
        // Retire slots whose outside owners are gone before trusting the cache: a dropped
        // handle never dirties the cache, so without this scan its deadline would pin
        // dispatch until some other slot happened to change.
        self.prune_dead_owned_wakes();
        if self.wake_dirty.get() || self.cached_wake.is_none() {
            self.wake_dirty.set(false);
            let earliest = earliest_deadline(
                std::iter::once(&self.wake)
                    .chain(&self.owned_wakes)
                    .map(WakeDeadline::get),
            );
            self.cached_wake = Some(earliest);
        }
        self.cached_wake.flatten()
    }

    /// Handle to the shared wake deadline consumed by [`Reactor::dispatch`].
    #[must_use]
    pub fn wake_deadline(&self) -> WakeDeadline {
        self.wake.clone()
    }

    /// Registers an `AsFd` source. The source is owned by calloop until removal or shutdown.
    pub fn register_fd<F, C>(
        &mut self,
        source: F,
        interest: Interest,
        mut callback: C,
    ) -> calloop::Result<RegistrationToken>
    where
        F: AsFd + AsRawFd + 'static,
        C: FnMut(i32, FdReadiness) + 'static,
    {
        self.register_fd_with_action(source, interest, move |fd, readiness| {
            callback(fd, readiness);
            FdAction::Continue
        })
    }

    /// Registers an `AsFd` source whose callback controls its registration lifecycle.
    ///
    /// Returning [`FdAction::Remove`] unregisters the source immediately after the callback and
    /// drops the source. [`Reactor::remove`] remains available for explicit token-based removal.
    pub fn register_fd_with_action<F, C>(
        &mut self,
        source: F,
        interest: Interest,
        mut callback: C,
    ) -> calloop::Result<RegistrationToken>
    where
        F: AsFd + AsRawFd + 'static,
        C: FnMut(i32, FdReadiness) -> FdAction + 'static,
    {
        self.register_fd_with_source_action(source, interest, move |fd, _, readiness| {
            callback(fd, readiness)
        })
    }

    /// Registers an owned source and exposes it to the readiness callback for nonblocking reads.
    pub fn register_fd_with_source_action<F, C>(
        &mut self,
        source: F,
        interest: Interest,
        callback: C,
    ) -> calloop::Result<RegistrationToken>
    where
        F: AsFd + AsRawFd + 'static,
        C: FnMut(i32, &mut F, FdReadiness) -> FdAction + 'static,
    {
        insert_fd_source(&self.event_loop.handle(), source, interest, callback)
    }

    /// Registers a child-process stdout as a read source. The reactor owns the [`ChildPipe`] until
    /// the callback returns [`FdAction::Remove`] or the reactor is dropped.
    pub fn register_child_pipe<C>(
        &mut self,
        pipe: ChildPipe,
        callback: C,
    ) -> calloop::Result<RegistrationToken>
    where
        C: FnMut(i32, &mut ChildPipe, FdReadiness) -> FdAction + 'static,
    {
        self.register_fd_with_source_action(pipe, Interest::READ, callback)
    }

    /// Cloneable insertion handle for sources registered from inside a dispatch callback, where
    /// `&mut Reactor` is not reachable (for example a bus attached after startup).
    #[must_use]
    pub fn handle(&self) -> ReactorHandle {
        ReactorHandle(Rc::downgrade(&self.handle_owner))
    }

    /// Registers a descriptor without taking ownership. The caller must keep it open until the
    /// returned source is removed and all reactor dispatch has stopped.
    pub fn register_raw_fd_with_action<C>(
        &mut self,
        fd: RawFd,
        interest: Interest,
        callback: C,
    ) -> calloop::Result<RegistrationToken>
    where
        C: FnMut(i32, FdReadiness) -> FdAction + 'static,
    {
        self.register_fd_with_action(BorrowedRawFd(fd), interest, callback)
    }

    /// Registers a one-shot or repeating timer.
    #[track_caller]
    pub fn register_timer<C>(
        &mut self,
        delay: Duration,
        repeat: bool,
        mut callback: C,
    ) -> calloop::Result<RegistrationToken>
    where
        C: FnMut() + 'static,
    {
        let site = if timer_trace_enabled() {
            Some(Location::caller())
        } else {
            None
        };
        if let Some(site) = site {
            trace_log(format_args!(
                "register timer {}:{} delay={delay:?} repeat={repeat}",
                site.file(),
                site.line()
            ));
        }
        let anchor = Instant::now();
        self.event_loop
            .handle()
            .insert_source(Timer::from_duration(delay), move |_, _, _| {
                if let Some(site) = site {
                    trace_log(format_args!(
                        "fire timer {}:{} delay={delay:?} repeat={repeat}",
                        site.file(),
                        site.line()
                    ));
                }
                callback();
                if !repeat {
                    return TimeoutAction::Drop;
                }
                if delay.is_zero() {
                    // A zero-delay repeat re-arms a zero-timeout epoll wait, so the loop would
                    // never park. One millisecond keeps the "as soon as possible" intent while
                    // giving the reactor a real idle turn.
                    return TimeoutAction::ToDuration(Duration::from_millis(1));
                }
                TimeoutAction::ToInstant(next_repeat_deadline(anchor, delay, Instant::now()))
            })
            .map_err(Into::into)
    }

    /// Cross-thread wake: [`Ping::ping`] may be called from any thread, and the reactor then runs
    /// `callback` on its own thread during a later dispatch. Pings that arrive before that dispatch
    /// coalesce into one callback, and an idle reactor stays parked (no timer, no polling).
    pub fn register_ping<C>(&mut self, mut callback: C) -> calloop::Result<Ping>
    where
        C: FnMut() + 'static,
    {
        let (ping, source) = calloop::ping::make_ping().map_err(calloop::Error::IoError)?;
        self.event_loop
            .handle()
            .insert_source(source, move |(), (), ()| callback())
            .map_err(|calloop::InsertError { error, .. }| error)?;
        Ok(ping)
    }
}

/// Insertion handle onto the reactor's event loop. Clones share the same loop.
///
/// The handle is weak: it never keeps the loop alive. A callback that captures a handle is
/// stored inside that same loop, so a strong handle would form an `Rc` cycle
/// (loop -> source -> closure -> handle -> loop) and leak every source and descriptor when
/// the [`Reactor`] is dropped. With the weak handle, dropping the reactor drops the loop,
/// which unregisters and drops all registered sources, closures, and owned descriptors,
/// even when a retired callback still holds a handle. Registering through an expired
/// handle returns [`calloop::Error::InvalidToken`] and drops the passed source.
#[derive(Clone)]
pub struct ReactorHandle(std::rc::Weak<calloop::LoopHandle<'static, ()>>);

impl ReactorHandle {
    /// Whether the owning [`Reactor`] has been dropped and this handle can no longer register.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.0.strong_count() == 0
    }

    fn loop_handle(&self) -> calloop::Result<calloop::LoopHandle<'static, ()>> {
        self.0
            .upgrade()
            .map(|handle| (*handle).clone())
            .ok_or(calloop::Error::InvalidToken)
    }

    /// Same contract as [`Reactor::register_raw_fd_with_action`].
    pub fn register_raw_fd_with_action<C>(
        &self,
        fd: RawFd,
        interest: Interest,
        mut callback: C,
    ) -> calloop::Result<RegistrationToken>
    where
        C: FnMut(i32, FdReadiness) -> FdAction + 'static,
    {
        insert_fd_source(
            &self.loop_handle()?,
            BorrowedRawFd(fd),
            interest,
            move |fd, _, readiness| callback(fd, readiness),
        )
    }

    /// Same contract as [`Reactor::register_child_pipe`], for registration from inside a dispatch
    /// callback where `&mut Reactor` is not reachable.
    pub fn register_child_pipe<C>(
        &self,
        pipe: ChildPipe,
        callback: C,
    ) -> calloop::Result<RegistrationToken>
    where
        C: FnMut(i32, &mut ChildPipe, FdReadiness) -> FdAction + 'static,
    {
        self.register_child_pipe_recoverable(pipe, callback)
            .map_err(|(_pipe, error)| error)
    }

    /// [`ReactorHandle::register_child_pipe`] that gives the [`ChildPipe`] back on failure.
    ///
    /// Registration failure does not reap the child, so the caller still owns the pipe and must
    /// decide whether to kill, reap, or keep it. Returning it avoids dropping a live child inside
    /// registration, where its pid could later be reused.
    pub fn register_child_pipe_recoverable<C>(
        &self,
        pipe: ChildPipe,
        callback: C,
    ) -> Result<RegistrationToken, (ChildPipe, calloop::Error)>
    where
        C: FnMut(i32, &mut ChildPipe, FdReadiness) -> FdAction + 'static,
    {
        let handle = match self.loop_handle() {
            Ok(handle) => handle,
            Err(error) => return Err((pipe, error)),
        };
        insert_fd_source_recoverable(&handle, pipe, Interest::READ, callback)
    }

    /// One-shot timer for registration from a dispatch callback. `callback` runs once after
    /// `delay`. For a timer that must not outlive its owner, check a flag inside `callback`.
    pub fn register_timer<C>(
        &self,
        delay: Duration,
        mut callback: C,
    ) -> calloop::Result<RegistrationToken>
    where
        C: FnMut() + 'static,
    {
        self.loop_handle()?
            .insert_source(Timer::from_duration(delay), move |_, _, _| {
                callback();
                TimeoutAction::Drop
            })
            .map_err(Into::into)
    }
}

fn insert_fd_source<F, C>(
    handle: &calloop::LoopHandle<'static, ()>,
    source: F,
    interest: Interest,
    callback: C,
) -> calloop::Result<RegistrationToken>
where
    F: AsFd + AsRawFd + 'static,
    C: FnMut(i32, &mut F, FdReadiness) -> FdAction + 'static,
{
    insert_fd_source_recoverable(handle, source, interest, callback)
        .map_err(|(_source, error)| error)
}

fn insert_fd_source_recoverable<F, C>(
    handle: &calloop::LoopHandle<'static, ()>,
    source: F,
    interest: Interest,
    mut callback: C,
) -> Result<RegistrationToken, (F, calloop::Error)>
where
    F: AsFd + AsRawFd + 'static,
    C: FnMut(i32, &mut F, FdReadiness) -> FdAction + 'static,
{
    let fd = source.as_raw_fd();
    handle
        .insert_source(
            Generic::new(source, interest, Mode::Level),
            move |readiness, source, _| {
                #[allow(unsafe_code)]
                let source = unsafe { source.get_mut() };
                let action = callback(fd, source, readiness.into());
                Ok(match action {
                    FdAction::Continue => PostAction::Continue,
                    FdAction::Remove => PostAction::Remove,
                })
            },
        )
        .map_err(|calloop::InsertError { inserted, error }| (inserted.unwrap(), error))
}

/// Injectable wall-time source for the wall-clock timer.
///
/// Production code uses [`SystemWallClock`]; tests inject a fake cell-based
/// clock. Epoch milliseconds are timezone-independent, and minute/second
/// boundaries computed from them coincide with local minute/second
/// boundaries wherever the local UTC offset is minute-aligned.
pub trait WallClockSource {
    /// Current wall time as milliseconds since the Unix epoch.
    fn now_epoch_ms(&self) -> u64;
}

/// [`WallClockSource`] backed by `SystemTime`.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemWallClock;

impl WallClockSource for SystemWallClock {
    fn now_epoch_ms(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
            .unwrap_or_default()
    }
}

/// Milliseconds until the next second (`with_seconds == true`) or minute
/// boundary after `now_epoch_ms`. Returns the full interval when already
/// exactly on a boundary so the timer always advances.
#[must_use]
pub fn wall_clock_delay_ms(now_epoch_ms: u64, with_seconds: bool) -> u64 {
    let interval_ms = if with_seconds { 1_000 } else { 60_000 };
    let remainder = now_epoch_ms % interval_ms;
    if remainder == 0 {
        interval_ms
    } else {
        interval_ms - remainder
    }
}

impl Reactor {
    /// Registers one self-rescheduling wall-clock timer.
    ///
    /// The initial timeout and every repeat are recomputed from the current
    /// wall time reported by `clock`, so drift never accumulates and a
    /// suspend/resume jump simply realigns to the next live boundary on the
    /// following tick (at most one catch-up tick fires after a forward jump).
    #[track_caller]
    pub fn register_wall_clock<C, W>(
        &mut self,
        clock: W,
        with_seconds: bool,
        mut callback: C,
    ) -> calloop::Result<RegistrationToken>
    where
        W: WallClockSource + 'static,
        C: FnMut() + 'static,
    {
        let site = if timer_trace_enabled() {
            Some(Location::caller())
        } else {
            None
        };
        let initial = wall_clock_delay_ms(clock.now_epoch_ms(), with_seconds);
        if let Some(site) = site {
            trace_log(format_args!(
                "register wall_clock {}:{} with_seconds={with_seconds} initial={initial}ms",
                site.file(),
                site.line()
            ));
        }
        self.event_loop
            .handle()
            .insert_source(
                Timer::from_duration(Duration::from_millis(initial.max(1))),
                move |_, _, _| {
                    if let Some(site) = site {
                        trace_log(format_args!(
                            "fire wall_clock {}:{} with_seconds={with_seconds}",
                            site.file(),
                            site.line()
                        ));
                    }
                    callback();
                    let next = wall_clock_delay_ms(clock.now_epoch_ms(), with_seconds);
                    TimeoutAction::ToDuration(Duration::from_millis(next.max(1)))
                },
            )
            .map_err(Into::into)
    }

    /// Removes a previously registered source.
    pub fn remove(&mut self, token: RegistrationToken) -> calloop::Result<()> {
        self.event_loop.handle().remove(token);
        Ok(())
    }

    /// Dispatches pending events, waiting no longer than `timeout` for the next event.
    pub fn dispatch(&mut self, timeout: Option<Duration>) -> calloop::Result<()> {
        let requested = timeout;
        // Only read the clock when an owner actually asked for a deadline; the common idle and
        // event-driven turns then pay no `Instant::now()` before parking in epoll.
        let wake = self.earliest_wake();
        let timeout = match wake {
            Some(at) => bounded_timeout(timeout, Some(at), Instant::now()),
            None => timeout,
        };
        if timer_trace_enabled() {
            let source = if timeout != requested {
                "wake_deadline"
            } else {
                "caller"
            };
            trace_log(format_args!(
                "dispatch wait={timeout:?} source={source} requested={requested:?} wake_deadline={wake:?}"
            ));
        }
        self.event_loop.dispatch(timeout, &mut ())
    }
}

const TIMER_TRACE_ENV: &str = "FLAMEWM_TIMER_TRACE";

/// Parses the raw `FLAMEWM_TIMER_TRACE` value; only exactly `1` enables tracing.
#[must_use]
fn timer_trace_flag(value: Option<&str>) -> bool {
    value == Some("1")
}

/// Reads the trace gate once per process; afterwards this is a single cached bool load.
#[inline]
fn timer_trace_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| timer_trace_flag(std::env::var(TIMER_TRACE_ENV).ok().as_deref()))
}

fn trace_log(args: std::fmt::Arguments<'_>) {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    let origin = *ORIGIN.get_or_init(Instant::now);
    eprintln!(
        "[flamewm-timer +{:.3}ms] {args}",
        origin.elapsed().as_secs_f64() * 1000.0
    );
}

#[cfg(test)]
mod wake_tests {
    use super::*;

    fn assert_timeout(timeout: Option<u64>, at: Option<u64>, expected: Option<u64>) {
        let now = Instant::now();
        let ms = Duration::from_millis;
        let got = bounded_timeout(timeout.map(ms), at.map(|t| now + ms(t)), now);
        assert_eq!(got, expected.map(ms));
    }

    #[test]
    fn earliest_deadline_ignores_unset_slots() {
        let now = Instant::now();
        let soon = now + Duration::from_millis(5);
        let later = now + Duration::from_millis(50);
        assert_eq!(earliest_deadline([None, None]), None);
        assert_eq!(
            earliest_deadline([Some(later), None, Some(soon)]),
            Some(soon)
        );
    }

    #[test]
    fn owned_wake_slots_do_not_overwrite_the_shared_slot() {
        let mut reactor = Reactor::new().expect("reactor");
        let shared = reactor.wake_deadline();
        let owned = reactor.owned_wake_deadline();
        let now = Instant::now();
        shared.set(Some(now + Duration::from_secs(5)));
        owned.set(Some(now + Duration::from_secs(1)));
        assert_eq!(reactor.earliest_wake(), Some(now + Duration::from_secs(1)));
        owned.set(None);
        assert_eq!(reactor.earliest_wake(), Some(now + Duration::from_secs(5)));
    }

    #[test]
    fn no_deadline_keeps_the_caller_timeout() {
        assert_timeout(None, None, None);
        assert_timeout(Some(3000), None, Some(3000));
    }

    #[test]
    fn deadline_bounds_an_unbounded_or_longer_timeout() {
        assert_timeout(None, Some(1200), Some(1200));
        assert_timeout(Some(5000), Some(1200), Some(1200));
        assert_timeout(Some(100), Some(1200), Some(100));
    }

    #[test]
    fn past_deadline_yields_zero_wait() {
        assert_timeout(None, Some(0), Some(0));
    }

    #[test]
    fn wake_deadline_handles_share_one_slot() {
        let reactor = Reactor::new().expect("reactor");
        let handle = reactor.wake_deadline();
        let clone = handle.clone();
        let at = Instant::now() + Duration::from_secs(1);
        clone.set(Some(at));
        assert_eq!(handle.get(), Some(at));
        clone.set(None);
        assert_eq!(handle.get(), None);
    }

    #[test]
    fn wake_cache_recomputes_only_when_a_slot_changes() {
        let mut reactor = Reactor::new().expect("reactor");
        let shared = reactor.wake_deadline();
        let owned = reactor.owned_wake_deadline();
        let now = Instant::now();
        // No slot set yet: dispatch would park with an infinite timeout.
        assert_eq!(reactor.earliest_wake(), None);
        shared.set(Some(now + Duration::from_secs(5)));
        assert_eq!(reactor.earliest_wake(), Some(now + Duration::from_secs(5)));
        // A clean cache returns the same deadline without touching the slots again.
        assert_eq!(reactor.earliest_wake(), Some(now + Duration::from_secs(5)));
        owned.set(Some(now + Duration::from_secs(1)));
        assert_eq!(reactor.earliest_wake(), Some(now + Duration::from_secs(1)));
        owned.set(None);
        assert_eq!(reactor.earliest_wake(), Some(now + Duration::from_secs(5)));
    }

    #[test]
    fn republishing_the_same_deadline_keeps_the_cache_clean() {
        let mut reactor = Reactor::new().expect("reactor");
        let slot = reactor.owned_wake_deadline();
        let at = Instant::now() + Duration::from_secs(1);
        slot.set(Some(at));
        assert!(reactor.wake_dirty.get());
        assert_eq!(reactor.earliest_wake(), Some(at));
        assert!(!reactor.wake_dirty.get());
        // An owner that recomputes the same absolute deadline must not force a rescan.
        slot.set(Some(at));
        assert!(!reactor.wake_dirty.get());
        slot.set(None);
        assert!(reactor.wake_dirty.get());
    }

    #[test]
    fn repeat_deadline_keeps_cadence_and_skips_missed_periods() {
        let anchor = Instant::now();
        let step = Duration::from_millis(100);
        // A callback that lands 30 ms late stays on the original grid.
        let late = anchor + Duration::from_millis(130);
        assert_eq!(
            next_repeat_deadline(anchor, step, late),
            anchor + Duration::from_millis(200)
        );
        // An on-time callback advances exactly one period.
        assert_eq!(
            next_repeat_deadline(anchor, step, anchor + step),
            anchor + Duration::from_millis(200)
        );
        // A long suspend jumps to the next boundary instead of replaying missed periods.
        let resumed = anchor + Duration::from_millis(1_050);
        assert_eq!(
            next_repeat_deadline(anchor, step, resumed),
            anchor + Duration::from_millis(1_100)
        );
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn fd_callback_can_remove_its_source() {
        let (reader, mut writer) = UnixStream::pair().expect("socket pair");
        let mut reactor = Reactor::new().expect("reactor");
        let callback_count = Arc::new(AtomicUsize::new(0));
        let callback_count_for_callback = Arc::clone(&callback_count);

        reactor
            .register_fd_with_action(reader, Interest::READ, move |_, _| {
                callback_count_for_callback.fetch_add(1, Ordering::SeqCst);
                FdAction::Remove
            })
            .expect("register source");

        writer.write_all(&[1]).expect("write readiness byte");
        reactor
            .dispatch(Some(Duration::ZERO))
            .expect("dispatch first event");
        reactor
            .dispatch(Some(Duration::ZERO))
            .expect("dispatch after removal");

        assert_eq!(callback_count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cross_thread_pings_coalesce_into_one_callback() {
        let mut reactor = Reactor::new().expect("reactor");
        let callback_count = Arc::new(AtomicUsize::new(0));
        let callback_count_for_callback = Arc::clone(&callback_count);
        let ping = reactor
            .register_ping(move || {
                callback_count_for_callback.fetch_add(1, Ordering::SeqCst);
            })
            .expect("register ping");

        let worker_ping = ping.clone();
        std::thread::spawn(move || {
            worker_ping.ping();
            worker_ping.ping();
        })
        .join()
        .expect("worker thread");
        reactor
            .dispatch(Some(Duration::ZERO))
            .expect("dispatch pings");
        assert_eq!(callback_count.load(Ordering::SeqCst), 1);

        reactor
            .dispatch(Some(Duration::ZERO))
            .expect("dispatch idle");
        assert_eq!(callback_count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn wall_clock_delay_aligns_to_second_and_minute_boundaries() {
        assert_eq!(wall_clock_delay_ms(61_234, false), 58_766);
        assert_eq!(wall_clock_delay_ms(1_250, true), 750);
        assert_eq!(wall_clock_delay_ms(60_000, false), 60_000);
        assert_eq!(wall_clock_delay_ms(1_000, true), 1_000);
        assert_eq!(wall_clock_delay_ms(0, false), 60_000);
    }

    struct FakeClock {
        now_ms: std::sync::Mutex<u64>,
    }

    impl FakeClock {
        fn new(now_ms: u64) -> Self {
            Self {
                now_ms: std::sync::Mutex::new(now_ms),
            }
        }

        fn advance(&self, delta_ms: u64) {
            *self.now_ms.lock().expect("fake clock") += delta_ms;
        }
    }

    impl WallClockSource for &'static FakeClock {
        fn now_epoch_ms(&self) -> u64 {
            *self.now_ms.lock().expect("fake clock")
        }
    }

    #[test]
    fn wall_clock_recomputes_delay_from_current_time_after_jump() {
        let fake: &'static FakeClock = Box::leak(Box::new(FakeClock::new(61_234)));
        assert_eq!(wall_clock_delay_ms(fake.now_epoch_ms(), false), 58_766);
        // Registration itself must not block or sleep; the delay math above
        // drives the first timeout.
        let mut reactor = Reactor::new().expect("reactor");
        let token = reactor
            .register_wall_clock(fake, false, || {})
            .expect("wall-clock source");
        reactor.remove(token).expect("remove wall-clock source");
        // Simulate a suspend/resume jump of one hour plus half a minute.
        fake.advance(3_630_000);
        assert_eq!(wall_clock_delay_ms(fake.now_epoch_ms(), false), 28_766);
        assert!(fake.now_epoch_ms() % 60_000 != 0);
    }
}

#[cfg(test)]
mod timer_trace_tests {
    use super::timer_trace_flag;

    #[test]
    fn timer_trace_gate_is_enabled_only_by_exact_one() {
        assert!(timer_trace_flag(Some("1")));
        assert!(!timer_trace_flag(None));
        assert!(!timer_trace_flag(Some("")));
        assert!(!timer_trace_flag(Some("0")));
        assert!(!timer_trace_flag(Some("true")));
    }
}
