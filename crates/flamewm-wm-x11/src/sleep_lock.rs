//! Lock-before-suspend for the X11 session. When enabled (`lockOnSleep` setting or the
//! `FLAMEWM_LOCK_ON_SLEEP` env flag), a logind `sleep` delay inhibitor is held. On
//! `PrepareForSleep(true)` the lock screen is started and the inhibitor is released after a short
//! hold, so the locker gets a chance to appear before the machine suspends. The inhibitor is taken
//! again on `PrepareForSleep(false)`. With the switch off nothing connects to the bus.
//!
//! The connection is owned by `flamewm-dbus-reactor` (`BusPump`); this module only drives it from
//! the reactor's bus-fd source.
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use calloop::RegistrationToken;
use dbus::arg::OwnedFd as InhibitFd;
use flamewm_dbus_reactor::{
    BusKind, BusPump, MatchSubscription, Message, MessageDisposition, MessageType,
};
use flamewm_reactor::{FdAction, ReactorHandle};

const LOGIN: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const MANAGER_IF: &str = "org.freedesktop.login1.Manager";
const PREPARE_FOR_SLEEP_RULE: &str = "type='signal',sender='org.freedesktop.login1',\
    interface='org.freedesktop.login1.Manager',member='PrepareForSleep',\
    path='/org/freedesktop/login1'";
const BUS_TIMEOUT: Duration = Duration::from_secs(5);
/// Time the suspend stays held after the lock screen was started (mirrors the Wayland hold).
const SLEEP_LOCK_HOLD: Duration = Duration::from_secs(2);

/// Owns the bus connection, the inhibitor and the hold timer. Held by the thread-local gate while the
/// setting is on; the reactor callbacks hold clones of the same `Rc`.
pub(crate) struct SleepLock {
    inner: Rc<Inner>,
}

struct Inner {
    reactor: ReactorHandle,
    bus: BusPump,
    /// Keeps the `PrepareForSleep` rule registered; dropping it sends `RemoveMatch`.
    _subscription: MatchSubscription,
    /// `PrepareForSleep` flags queued by the bus handler, applied after the bus is drained.
    inbox: RefCell<Vec<bool>>,
    inhibitor: RefCell<Option<InhibitFd>>,
    hold_timer: Cell<Option<RegistrationToken>>,
    /// The `Inhibit` call sent by `after_resume`, until its reply or its timeout arrives.
    pending_inhibit: RefCell<Option<PendingInhibit>>,
    /// Cleared by [`SleepLock::stop`]. The next bus wake then drops the source and the connection.
    active: Cell<bool>,
}

/// The live watcher and the reactor it registers on. Lives in a thread-local because the setting can
/// change on any turn and the settings sync point has no reactor of its own.
struct Gate {
    reactor: ReactorHandle,
    lock: Option<SleepLock>,
}

/// Desired state from the `lockOnSleep` setting, published from the settings sync point.
static LIVE_ENABLED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static GATE: RefCell<Option<Gate>> = const { RefCell::new(None) };
}

/// An `Inhibit` call waiting for its reply. `timeout` is the timer that gives up on the reply.
struct PendingInhibit {
    serial: u32,
    timeout: Option<RegistrationToken>,
}

/// Installs the reactor handle for the gate and starts the watcher if the setting or the env flag asks
/// for it. Called once, before the reactor runs.
pub(crate) fn install(reactor: &ReactorHandle, setting_enabled: bool) {
    LIVE_ENABLED.store(setting_enabled, Ordering::Relaxed);
    GATE.with_borrow_mut(|slot| {
        *slot = Some(Gate {
            reactor: reactor.clone(),
            lock: None,
        });
    });
    reconcile();
}

/// Publishes the live `lockOnSleep` value from the settings sync point. The watcher starts or stops
/// at once; a change does not wait for the next launch.
pub(crate) fn set_live(enabled: bool) {
    LIVE_ENABLED.store(enabled, Ordering::Relaxed);
    reconcile();
}

/// Reads the `FLAMEWM_LOCK_ON_SLEEP` override. Same accepted values as the Wayland session.
pub(crate) fn env_enabled() -> bool {
    matches!(
        std::env::var("FLAMEWM_LOCK_ON_SLEEP")
            .ok()
            .as_deref()
            .map(str::trim),
        Some("1" | "true" | "yes" | "on")
    )
}

/// Whether the watcher should run: the env override, or the live setting.
fn wanted(env_override: bool, setting: bool) -> bool {
    env_override || setting
}

/// Starts or stops the watcher to match the wanted state. A failed start is logged and retried on the
/// next publish; the session continues without the lock-before-suspend behaviour meanwhile.
fn reconcile() {
    let desired = wanted(env_enabled(), LIVE_ENABLED.load(Ordering::Relaxed));
    GATE.with_borrow_mut(|slot| {
        let Some(gate) = slot.as_mut() else {
            return;
        };
        match (desired, gate.lock.is_some()) {
            (true, false) => match connect(&gate.reactor) {
                Ok(lock) => gate.lock = Some(lock),
                Err(error) => eprintln!("flamewm: lock-on-sleep unavailable: {error}"),
            },
            (false, true) => {
                if let Some(lock) = gate.lock.take() {
                    lock.stop();
                }
            }
            _ => {}
        }
    });
}

fn connect(reactor: &ReactorHandle) -> Result<SleepLock, String> {
    let bus = BusPump::connect(BusKind::System).map_err(|error| error.to_string())?;
    let subscription = bus
        .add_match(PREPARE_FOR_SLEEP_RULE)
        .map_err(|error| error.to_string())?;
    // A watch that cannot be made fails the start. The quiet fallback would leave a source that never wakes.
    let initial = bus.watch().map_err(|error| error.to_string())?;

    let inner = Rc::new(Inner {
        reactor: reactor.clone(),
        bus,
        _subscription: subscription,
        inbox: RefCell::new(Vec::new()),
        inhibitor: RefCell::new(None),
        hold_timer: Cell::new(None),
        pending_inhibit: RefCell::new(None),
        active: Cell::new(true),
    });
    let watcher = Rc::clone(&inner);
    let live = Rc::clone(&inner);
    // Set once the bus stops giving a watch, so the report is printed once, not on every turn.
    let watch_reported = Cell::new(false);
    reactor
        .register_bus_fd(
            initial.into(),
            move || match live.bus.watch() {
                Ok(watch) => Some(watch.into()),
                Err(error) => {
                    if !watch_reported.replace(true) {
                        eprintln!("flamewm: lock-on-sleep bus watch lost, the sleep lock is inactive: {error}");
                    }
                    // Without a watch nothing reports the resume, so the inhibitor is let go now.
                    live.release_inhibitor();
                    Some(live.bus.watch_or_quiet().into())
                }
            },
            move |_, _| watcher.on_readable(),
        )
        .map_err(|error| error.to_string())?;
    // The inhibitor is taken on the reactor, as a resume re-takes it: the WM loop never waits on logind.
    inner.after_resume();
    Ok(SleepLock { inner })
}

impl SleepLock {
    /// Stops the watcher. The inhibitor is let go now; the bus connection is dropped on the next bus wake.
    fn stop(self) {
        self.inner.active.set(false);
        self.inner.release_inhibitor();
    }
}

/// The `Inhibit` call for a `sleep` delay inhibitor. Its reply carries the descriptor.
fn inhibit_call() -> Result<Message, String> {
    let mut call = Message::new_method_call(LOGIN, MANAGER_PATH, MANAGER_IF, "Inhibit")?;
    call.append_all((
        "sleep",
        "FlameWM",
        "Lock the screen before suspend",
        "delay",
    ));
    Ok(call)
}

/// The `PrepareForSleep` flag of a logind manager signal, or `None` for any other message.
fn prepare_for_sleep(message: &Message) -> Option<bool> {
    if message.interface().as_deref() != Some(MANAGER_IF)
        || message.member().as_deref() != Some("PrepareForSleep")
    {
        return None;
    }
    message.read1::<bool>().ok()
}

/// What `before_suspend` does on `PrepareForSleep(true)`, decided without touching the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SuspendPlan {
    /// Start the locker. Skipped when one already holds the session.
    start_locker: bool,
    /// Hold the suspend for `SLEEP_LOCK_HOLD`. Possible only while the inhibitor is in hand.
    hold: bool,
}

fn suspend_plan(lock_active: bool, inhibitor_held: bool) -> SuspendPlan {
    SuspendPlan {
        start_locker: !lock_active,
        hold: inhibitor_held,
    }
}

impl Inner {
    /// Reactor callback: drains the bus, then applies every queued `PrepareForSleep` signal.
    /// Returning `Remove` drops the source when the bus connection is lost.
    fn on_readable(self: &Rc<Self>) -> FdAction {
        // Stopped by the setting: nothing is handled, and the source (with the connection) is dropped.
        if !self.active.get() {
            self.release_inhibitor();
            return FdAction::Remove;
        }
        let drained = self.bus.on_ready(|message| {
            if let Some(serial) = message.get_reply_serial()
                && self.take_inhibit_reply(serial, message)
            {
                return MessageDisposition::Handled;
            }
            match prepare_for_sleep(message) {
                Some(starting) => {
                    self.inbox.borrow_mut().push(starting);
                    MessageDisposition::Handled
                }
                None => MessageDisposition::Unhandled,
            }
        });
        if let Err(error) = drained {
            eprintln!("flamewm: lock-on-sleep bus error: {error}");
            return self.disconnect();
        }
        if !self.bus.is_connected() {
            return self.disconnect();
        }
        let queued: Vec<bool> = std::mem::take(&mut *self.inbox.borrow_mut());
        for starting in queued {
            if starting {
                self.before_suspend();
            } else {
                self.after_resume();
            }
        }
        FdAction::Continue
    }

    fn disconnect(&self) -> FdAction {
        self.release_inhibitor();
        FdAction::Remove
    }

    /// Drops every hold that depends on the bus connection: the hold timer, a re-inhibit still awaiting
    /// its reply and the inhibitor descriptor. Closing the descriptor lets logind stop waiting.
    fn release_inhibitor(&self) {
        self.cancel_hold();
        self.cancel_pending_inhibit();
        self.inhibitor.borrow_mut().take();
    }

    fn before_suspend(self: &Rc<Self>) {
        // The locker starts even without the inhibitor (re-inhibit pending or refused). The inhibitor only
        // decides whether suspend waits for the locker, so suspend never passes unlocked.
        let plan = suspend_plan(
            flamewm_x11_desktop::lock_session_active(),
            self.inhibitor.borrow().is_some(),
        );
        if plan.start_locker
            && let Err(error) = flamewm_x11_desktop::start_lock_screen()
        {
            eprintln!("flamewm: lock-on-sleep could not start the locker: {error}");
        }
        if !plan.hold {
            return;
        }
        self.cancel_hold();
        let release = Rc::clone(self);
        match self.reactor.register_timer(SLEEP_LOCK_HOLD, move || {
            release.hold_timer.set(None);
            release.inhibitor.borrow_mut().take();
        }) {
            Ok(token) => self.hold_timer.set(Some(token)),
            // Without the timer the inhibitor is released at the next resume instead of early.
            Err(error) => eprintln!("flamewm: lock-on-sleep hold timer unavailable: {error}"),
        }
    }

    /// Re-takes the inhibitor on resume. The `Inhibit` call is only sent here: its reply is adopted by
    /// `take_inhibit_reply` from the bus handler, so the reactor callback never waits on logind.
    fn after_resume(self: &Rc<Self>) {
        self.cancel_hold();
        if self.inhibitor.borrow().is_some() || self.pending_inhibit.borrow().is_some() {
            return;
        }
        let sent =
            inhibit_call().and_then(|call| self.bus.send(call).map_err(|error| error.to_string()));
        let serial = match sent {
            Ok(serial) => serial,
            Err(error) => {
                eprintln!("flamewm: lock-on-sleep could not re-inhibit: {error}");
                return;
            }
        };
        // A reply that never comes must not block a later retry, so the wait is bounded.
        let expire = Rc::clone(self);
        let timeout = match self.reactor.register_timer(BUS_TIMEOUT, move || {
            let mut pending = expire.pending_inhibit.borrow_mut();
            if pending
                .as_ref()
                .is_some_and(|pending| pending.serial == serial)
            {
                pending.take();
                eprintln!(
                    "flamewm: lock-on-sleep could not re-inhibit: logind did not reply in time"
                );
            }
        }) {
            Ok(token) => Some(token),
            Err(error) => {
                eprintln!("flamewm: lock-on-sleep re-inhibit timeout unavailable: {error}");
                None
            }
        };
        *self.pending_inhibit.borrow_mut() = Some(PendingInhibit { serial, timeout });
    }

    /// Adopts the reply to the pending `Inhibit` call. Returns `false` for any other message.
    fn take_inhibit_reply(&self, serial: u32, reply: &Message) -> bool {
        if !self
            .pending_inhibit
            .borrow()
            .as_ref()
            .is_some_and(|pending| pending.serial == serial)
        {
            return false;
        }
        self.cancel_pending_inhibit();
        if reply.msg_type() == MessageType::Error {
            eprintln!("flamewm: lock-on-sleep could not re-inhibit: logind refused the call");
        } else {
            match reply.read1::<InhibitFd>() {
                Ok(fd) => *self.inhibitor.borrow_mut() = Some(fd),
                Err(error) => eprintln!("flamewm: lock-on-sleep could not re-inhibit: {error}"),
            }
        }
        true
    }

    /// Forgets the pending `Inhibit` call and cancels its timeout.
    fn cancel_pending_inhibit(&self) {
        let timeout = self
            .pending_inhibit
            .borrow_mut()
            .take()
            .and_then(|pending| pending.timeout);
        if let Some(token) = timeout {
            self.reactor.remove(token);
        }
    }

    fn cancel_hold(&self) {
        if let Some(token) = self.hold_timer.take() {
            self.reactor.remove(token);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_inhibitor_still_starts_the_locker_without_a_hold() {
        assert_eq!(
            suspend_plan(false, false),
            SuspendPlan {
                start_locker: true,
                hold: false
            }
        );
    }

    #[test]
    fn a_held_inhibitor_starts_the_locker_and_holds_the_suspend() {
        assert_eq!(
            suspend_plan(false, true),
            SuspendPlan {
                start_locker: true,
                hold: true
            }
        );
    }

    #[test]
    fn the_env_override_or_the_live_setting_enables_the_watcher() {
        assert!(!wanted(false, false));
        assert!(wanted(false, true));
        assert!(wanted(true, false));
        assert!(wanted(true, true));
    }

    #[test]
    fn a_running_lock_is_not_started_twice() {
        assert_eq!(
            suspend_plan(true, true),
            SuspendPlan {
                start_locker: false,
                hold: true
            }
        );
        assert_eq!(
            suspend_plan(true, false),
            SuspendPlan {
                start_locker: false,
                hold: false
            }
        );
    }
}
