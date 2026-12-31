//! Session-bus inhibitions on the Wayland session. Browsers, players and presentation tools call
//! `org.freedesktop.ScreenSaver` (or `org.freedesktop.PowerManagement`) to keep the screen on, and
//! `XWayland` clients reach the same bus. The service is `flamewm-inhibit`, shared with X11. This
//! module runs it on the compositor loop and applies each change at once:
//! - display-off is held back (`publish_idle_inhibition` feeds `output_power`),
//! - the auto-lock is not armed while a client holds an inhibition, as on X11, and the release
//!   re-arms the idle timer, and
//! - ext-idle-notify clients see the session as inhibited.
//!
//! The Wayland `zwp_idle_inhibit` path keeps its own policy: it holds display-off but not auto-lock.

use std::error::Error;
use std::rc::Rc;
use std::time::Duration;

use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction};

use flamewm_inhibit::{InhibitService, Ready};
use flamewm_reactor::BorrowedRawFd;

use crate::state::State;

/// First wait before a lost connection is dialled again. Doubles per failed attempt, up to
/// [`MAX_REDIAL_DELAY`].
const FIRST_REDIAL_DELAY: Duration = Duration::from_secs(1);
const MAX_REDIAL_DELAY: Duration = Duration::from_secs(60);

/// Connects to the session bus and serves the inhibit names on the compositor loop. Without a bus,
/// or without any of the names, the session runs with no session-bus inhibitions, as before. A lost
/// connection is re-dialled from a timer, so the names come back when the bus does.
pub fn install(state: &mut State) -> Result<(), Box<dyn Error>> {
    let Some(service) = flamewm_inhibit::connect() else {
        return Ok(());
    };
    register(&state.loop_handle, Rc::new(service))
}

/// Puts the service's current descriptor on the loop. A lost connection removes this source and
/// schedules a re-dial; the descriptor of a live connection does not change while it is registered.
fn register(
    handle: &LoopHandle<'static, State>,
    service: Rc<InhibitService>,
) -> Result<(), Box<dyn Error>> {
    let fd = service.watch().fd;
    let retry_handle = handle.clone();
    handle.insert_source(
        Generic::new(BorrowedRawFd(fd), Interest::READ, Mode::Level),
        move |_, _, state: &mut State| {
            let before = flamewm_inhibit::is_inhibited();
            let ready = service.on_ready();
            if before != flamewm_inhibit::is_inhibited() {
                state.publish_idle_inhibition();
                crate::idle_notify::reschedule_idle_timer(state);
            }
            Ok(match ready {
                Ready::Continue => PostAction::Continue,
                Ready::Lost => {
                    schedule_redial(&retry_handle, Rc::clone(&service), FIRST_REDIAL_DELAY);
                    PostAction::Remove
                }
            })
        },
    )?;
    Ok(())
}

/// Re-dials after `delay`. A refused attempt waits twice as long, up to [`MAX_REDIAL_DELAY`].
fn schedule_redial(
    handle: &LoopHandle<'static, State>,
    service: Rc<InhibitService>,
    delay: Duration,
) {
    let retry_handle = handle.clone();
    let scheduled = handle.insert_source(
        Timer::from_duration(delay),
        move |_, (), _state: &mut State| {
            if service.redial() {
                if let Err(error) = register(&retry_handle, Rc::clone(&service)) {
                    eprintln!("flamewm: inhibit service not re-registered: {error}");
                }
            } else {
                let next = delay.saturating_mul(2).min(MAX_REDIAL_DELAY);
                schedule_redial(&retry_handle, Rc::clone(&service), next);
            }
            TimeoutAction::Drop
        },
    );
    if let Err(error) = scheduled {
        eprintln!("flamewm: inhibit service redial not scheduled: {error}");
    }
}
