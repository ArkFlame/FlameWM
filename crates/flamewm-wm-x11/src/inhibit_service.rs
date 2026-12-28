//! X11 reactor glue for the session-bus inhibit service. The service itself (names, calls, owner
//! watch and table) is `flamewm-inhibit`, shared with the Wayland session. This module only hands its
//! descriptor to the X11 reactor and maps a lost connection to a removed registration.

use std::rc::Rc;
use std::time::Duration;

use flamewm_inhibit::{InhibitService, Ready};
use flamewm_reactor::{FdAction, ReactorHandle};

/// First wait before a lost connection is dialled again. Doubles per failed attempt, up to
/// [`MAX_REDIAL_DELAY`], so a bus that stays down (or a name another service keeps) costs one
/// attempt a minute.
const FIRST_REDIAL_DELAY: Duration = Duration::from_secs(1);
const MAX_REDIAL_DELAY: Duration = Duration::from_secs(60);

/// Connects the shared service and registers its descriptor with the reactor. The returned handle
/// keeps the owner watch alive for the session; with no service (no bus, no name, or no registration)
/// this returns `None` and the session runs without inhibitions. A lost connection is re-dialled.
pub(crate) fn start(reactor: &ReactorHandle) -> Option<Rc<InhibitService>> {
    let service = Rc::new(flamewm_inhibit::connect()?);
    if let Err(error) = register(reactor, &service) {
        eprintln!("flamewm: inhibit service not registered: {error}");
        return None;
    }
    Some(service)
}

/// Registers the service's current descriptor. On a lost connection the source is removed and a
/// timer re-dials: a quiet descriptor never wakes the reactor, so no dispatch would re-arm it.
fn register(reactor: &ReactorHandle, service: &Rc<InhibitService>) -> Result<(), String> {
    let live = Rc::clone(service);
    let callback = Rc::clone(service);
    let retry_reactor = reactor.clone();
    reactor
        .register_bus_fd(
            service.watch().into(),
            move || Some(live.watch().into()),
            move |_, _| match callback.on_ready() {
                Ready::Continue => FdAction::Continue,
                Ready::Lost => {
                    schedule_redial(&retry_reactor, &callback, FIRST_REDIAL_DELAY);
                    FdAction::Remove
                }
            },
        )
        .map_err(|error| error.to_string())
}

fn schedule_redial(reactor: &ReactorHandle, service: &Rc<InhibitService>, delay: Duration) {
    let timer_reactor = reactor.clone();
    let timer_service = Rc::clone(service);
    let scheduled = reactor.register_timer(delay, move || {
        if timer_service.redial() {
            if let Err(error) = register(&timer_reactor, &timer_service) {
                eprintln!("flamewm: inhibit service not re-registered: {error}");
            }
        } else {
            let next = delay.saturating_mul(2).min(MAX_REDIAL_DELAY);
            schedule_redial(&timer_reactor, &timer_service, next);
        }
    });
    if let Err(error) = scheduled {
        eprintln!("flamewm: inhibit service redial not scheduled: {error}");
    }
}
