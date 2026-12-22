//! Reactor wakes for queued `SetBrightness` calls on X11. The logind reply is drained from a reactor
//! fd source, and a write that outlives its deadline is expired by one one-shot timer, so a brightness
//! key never blocks the compositor. Nothing here polls: each wake is armed by a queued call.
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use calloop::Interest;
use flamewm_integrations_linux::LinuxIntegrationRuntime;
use flamewm_reactor::{FdAction, ReactorHandle};

type Integrations = Rc<RefCell<Option<LinuxIntegrationRuntime>>>;

/// Owns the reply watch and the deadline timer for queued brightness writes. Cheap to clone.
#[derive(Clone)]
pub(super) struct BrightnessWake {
    reactor: ReactorHandle,
    integrations: Integrations,
    /// Cleared when a queued write finishes, so the next turn re-reads and publishes the final level.
    read_due: Rc<Cell<Option<Instant>>>,
}

impl BrightnessWake {
    pub(super) fn new(
        reactor: ReactorHandle,
        integrations: Integrations,
        read_due: Rc<Cell<Option<Instant>>>,
    ) -> Self {
        Self {
            reactor,
            integrations,
            read_due,
        }
    }

    /// Called once per turn with the runtime already borrowed. Arms the reply fd the first time it is
    /// needed and one deadline timer per pending burst. A no-op while no brightness write is queued.
    pub(super) fn arm(&self, runtime: &LinuxIntegrationRuntime) {
        if let Some(fd) = runtime.brightness_reply_fd() {
            let wake = self.clone();
            let registered = self.reactor.register_raw_fd_with_action(
                fd,
                Interest::READ,
                move |_, readiness| {
                    // A dead bus stays readable forever: drop the watch, the deadline timer
                    // still expires any queued write through the sysfs fallback.
                    if readiness.error || readiness.hangup {
                        return FdAction::Remove;
                    }
                    wake.on_reply()
                },
            );
            if let Err(error) = registered {
                eprintln!("flamewm: brightness reply watch unavailable: {error}");
            }
        }
        if let Some(deadline) = runtime.claim_brightness_deadline() {
            self.schedule(runtime, deadline);
        }
    }

    /// A reply became readable: drain every queued answer on this turn. A bus that EOFs is readable
    /// on every turn, so the watch is removed as soon as the bus reports disconnected.
    fn on_reply(&self) -> FdAction {
        let mut slot = self.integrations.borrow_mut();
        let Some(runtime) = slot.as_mut() else {
            return FdAction::Remove;
        };
        self.drain(runtime);
        if runtime.brightness_bus_connected() {
            FdAction::Continue
        } else {
            FdAction::Remove
        }
    }

    /// The deadline timer fired: drain (which expires overdue writes), then re-arm for any write
    /// still queued behind it.
    fn on_deadline(&self) {
        let mut slot = self.integrations.borrow_mut();
        let Some(runtime) = slot.as_mut() else {
            return;
        };
        runtime.release_brightness_timer();
        self.drain(runtime);
        if let Some(deadline) = runtime.claim_brightness_deadline() {
            self.schedule(runtime, deadline);
        }
    }

    fn drain(&self, runtime: &mut LinuxIntegrationRuntime) {
        if runtime.drain_brightness() {
            self.read_due.set(None);
        }
    }

    /// Arms one one-shot timer at `deadline`. On failure the claim is released so a later turn retries.
    fn schedule(&self, runtime: &LinuxIntegrationRuntime, deadline: Instant) {
        let delay = deadline.saturating_duration_since(Instant::now());
        let wake = self.clone();
        if let Err(error) = self
            .reactor
            .register_timer(delay, move || wake.on_deadline())
        {
            runtime.release_brightness_timer();
            eprintln!("flamewm: brightness timeout unavailable: {error}");
        }
    }
}
