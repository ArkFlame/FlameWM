//! Reactor loop of the tray process. Four sources feed it: the X socket (docks, damage, undocks),
//! the session bus (item calls and watcher arrivals), and two one-shot timers: the refresh that folds
//! the damage of a repainting icon into one capture per window per [`REFRESH_DELAY`], and the redial
//! that reconnects a dropped session bus every [`REDIAL_DELAY`] until it succeeds.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::os::fd::RawFd;
use std::rc::Rc;
use std::time::Duration;

use flamewm_api::{FlameError, FlameResult};
use flamewm_reactor::{BusFdState, FdAction, FdReadiness, Interest, Reactor, ReactorHandle};

use crate::CapturedIcon;
use crate::bus::{Changed, Click, SniExport};
use crate::x11::{TrayEvent, WAYLAND_RELEASE_DELAY, XEmbedTray};

/// Damage from a repainting icon is folded into one refresh per window per this interval. The
/// host applies every item signal to all exported items, so the rate is kept low.
const REFRESH_DELAY: Duration = Duration::from_millis(200);
/// Pause between attempts to reconnect a lost session bus.
const REDIAL_DELAY: Duration = Duration::from_secs(2);

struct Session {
    tray: XEmbedTray,
    sni: SniExport,
    handle: ReactorHandle,
    dirty: BTreeSet<u32>,
    refresh_scheduled: bool,
    redial_scheduled: bool,
    /// Set by a callback that ends the loop. `None` keeps it running.
    end: Option<FlameResult<()>>,
}

/// Runs the tray until the X selection is lost, or fails with the error that stopped it. A lost
/// session bus is redialled; only a lost X connection or a failed start ends the tray.
pub fn run() -> FlameResult<()> {
    check_display()?;
    let tray = XEmbedTray::claim()?;
    let sni = SniExport::connect()?;
    let mut reactor = Reactor::new().map_err(reactor_error)?;
    let handle = reactor.handle();
    let wake_fd = tray.wake_fd();
    let session = Rc::new(RefCell::new(Session {
        tray,
        sni,
        handle: handle.clone(),
        dirty: BTreeSet::new(),
        refresh_scheduled: false,
        redial_scheduled: false,
        end: None,
    }));
    register_x(&handle, &session, wake_fd)?;
    register_bus(&handle, &session)?;
    loop {
        reactor.dispatch(None).map_err(reactor_error)?;
        let end = session.borrow_mut().end.take();
        if let Some(end) = end {
            return end;
        }
    }
}

fn reactor_error(error: impl std::fmt::Display) -> FlameError {
    FlameError::unavailable(error.to_string())
}

/// Under Wayland the tray runs on XWayland, and XWayland publishes `DISPLAY` only once it is up.
/// Without it there is no X server to claim the tray on, so the tray refuses to start rather than
/// guessing; the autostart entry tries again.
fn check_display() -> FlameResult<()> {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    if wayland && std::env::var_os("DISPLAY").is_none() {
        return Err(FlameError::unavailable(
            "Wayland session without DISPLAY: XWayland is not ready",
        ));
    }
    Ok(())
}

fn register_x(
    handle: &ReactorHandle,
    session: &Rc<RefCell<Session>>,
    fd: RawFd,
) -> FlameResult<()> {
    let session = Rc::clone(session);
    handle
        .register_raw_fd_with_action(fd, Interest::READ, move |_, readiness| {
            on_x_ready(&session, readiness)
        })
        .map(|_| ())
        .map_err(reactor_error)
}

/// The bus descriptor follows the connection: `live` re-reads it after a change, so a dropped
/// connection is never polled.
fn register_bus(handle: &ReactorHandle, session: &Rc<RefCell<Session>>) -> FlameResult<()> {
    let initial: BusFdState = session.borrow().sni.watch().into();
    let live_session = Rc::clone(session);
    let callback_session = Rc::clone(session);
    handle
        .register_bus_fd(
            initial,
            move || {
                live_session
                    .try_borrow()
                    .ok()
                    .map(|session| session.sni.watch().into())
            },
            move |_, _| on_bus_ready(&callback_session),
        )
        .map_err(reactor_error)
}

fn on_x_ready(session: &Rc<RefCell<Session>>, readiness: FdReadiness) -> FdAction {
    let Ok(mut s) = session.try_borrow_mut() else {
        return FdAction::Continue;
    };
    if readiness.hangup || readiness.error {
        s.end = Some(Err(FlameError::unavailable("the X connection closed")));
        return FdAction::Continue;
    }
    let events = match s.drain() {
        Ok(events) => events,
        Err(error) => {
            s.end = Some(Err(error));
            return FdAction::Continue;
        }
    };
    let mut damaged = false;
    for event in events {
        match event {
            TrayEvent::Docked(window) => s.dock(window),
            TrayEvent::Damaged(window) => {
                s.dirty.insert(window);
                damaged = true;
            }
            TrayEvent::Undocked(window) => {
                s.dirty.remove(&window);
                s.undock(window);
            }
            TrayEvent::Lost => {
                s.end = Some(Ok(()));
                return FdAction::Continue;
            }
        }
    }
    if damaged {
        schedule_refresh(session, &mut s);
    }
    FdAction::Continue
}

fn on_bus_ready(session: &Rc<RefCell<Session>>) -> FdAction {
    let Ok(mut s) = session.try_borrow_mut() else {
        return FdAction::Continue;
    };
    let served = s.sni.pump_ready();
    if !s.sni.is_connected() || served.is_err() {
        if let Err(error) = served {
            eprintln!("flamewm-xembed-tray: session bus turn failed: {error}");
        }
        eprintln!("flamewm-xembed-tray: session bus lost, redialling");
        schedule_redial(session, &mut s);
        return FdAction::Continue;
    }
    if s.sni.take_watcher_arrival() {
        if let Err(error) = s.sni.register_all() {
            eprintln!("flamewm-xembed-tray: registering icons with the watcher failed: {error}");
        }
    }
    forward_clicks(session, &mut s);
    FdAction::Continue
}

/// Tries to reconnect the session bus. A failed attempt schedules the next one; a success needs no
/// further step, because the reactor re-reads the new connection's descriptor on its next turn.
fn redial(session: &Rc<RefCell<Session>>) {
    let mut s = session.borrow_mut();
    s.redial_scheduled = false;
    match s.sni.reconnect() {
        Ok(()) => eprintln!("flamewm-xembed-tray: session bus reconnected"),
        Err(error) => {
            eprintln!("flamewm-xembed-tray: session bus not reconnected: {error}");
            schedule_redial(session, &mut s);
        }
    }
}

fn schedule_redial(session: &Rc<RefCell<Session>>, s: &mut Session) {
    if s.redial_scheduled {
        return;
    }
    let timer_session = Rc::clone(session);
    match s
        .handle
        .register_timer(REDIAL_DELAY, move || redial(&timer_session))
    {
        Ok(_) => s.redial_scheduled = true,
        Err(error) => s.end = Some(Err(reactor_error(error))),
    }
}

/// Injects the clicks the item methods queued since the last bus turn. An XTest click under Wayland
/// keeps its container open for a while, so its hide is a timer; the others hide at once.
fn forward_clicks(session: &Rc<RefCell<Session>>, s: &mut Session) {
    for click in s.sni.take_clicks() {
        match s.tray.forward_click(click) {
            Ok(false) => {}
            Ok(true) => schedule_release(session, s, click),
            Err(error) => eprintln!(
                "flamewm-xembed-tray: click on icon {:#x} not forwarded: {error}",
                click.window
            ),
        }
    }
}

fn schedule_release(session: &Rc<RefCell<Session>>, s: &mut Session, click: Click) {
    let timer_session = Rc::clone(session);
    let window = click.window;
    if let Err(error) = s.handle.register_timer(WAYLAND_RELEASE_DELAY, move || {
        release(&timer_session, window)
    }) {
        eprintln!("flamewm-xembed-tray: release of icon {window:#x} scheduled late: {error}");
        if let Err(error) = s.tray.release_click(window) {
            eprintln!("flamewm-xembed-tray: icon {window:#x} not hidden: {error}");
        }
    }
}

fn release(session: &Rc<RefCell<Session>>, window: u32) {
    if let Err(error) = session.borrow().tray.release_click(window) {
        eprintln!("flamewm-xembed-tray: icon {window:#x} not hidden: {error}");
    }
}

/// Captures every damaged window once and sends one signal per kind for the whole batch.
fn flush(session: &Rc<RefCell<Session>>) {
    let mut s = session.borrow_mut();
    s.refresh_scheduled = false;
    let windows = std::mem::take(&mut s.dirty);
    let mut changed = Changed::default();
    for window in windows {
        match s.snapshot(window) {
            Ok((title, icon)) => {
                changed = changed.merge(s.sni.refresh(window, title, icon));
            }
            Err(error) => eprintln!("flamewm-xembed-tray: icon {window:#x} not refreshed: {error}"),
        }
    }
    if changed.any() {
        if let Err(error) = s.sni.announce(changed) {
            eprintln!("flamewm-xembed-tray: icon signal not sent: {error}");
        }
    }
}

fn schedule_refresh(session: &Rc<RefCell<Session>>, s: &mut Session) {
    if s.refresh_scheduled {
        return;
    }
    let timer_session = Rc::clone(session);
    match s
        .handle
        .register_timer(REFRESH_DELAY, move || flush(&timer_session))
    {
        Ok(_) => s.refresh_scheduled = true,
        Err(error) => eprintln!("flamewm-xembed-tray: icon refresh not scheduled: {error}"),
    }
}

impl Session {
    /// Every event the X connection has ready. A full batch is drained again until none is left.
    fn drain(&mut self) -> FlameResult<Vec<TrayEvent>> {
        let mut events = self.tray.drain_events()?;
        while self.tray.needs_turn() {
            events.extend(self.tray.drain_events()?);
        }
        Ok(events)
    }

    /// The window's current title and icon. The title is empty when the client names itself with
    /// neither property.
    fn snapshot(&self, window: u32) -> FlameResult<(String, Option<CapturedIcon>)> {
        let title = self.tray.window_title(window)?.unwrap_or_default();
        let icon = self.tray.capture(window)?;
        Ok((title, icon))
    }

    fn dock(&mut self, window: u32) {
        let (title, icon) = match self.snapshot(window) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                eprintln!("flamewm-xembed-tray: icon {window:#x} not read: {error}");
                return;
            }
        };
        match self.sni.dock(window, title, icon) {
            Ok(true) => {}
            Ok(false) => eprintln!(
                "flamewm-xembed-tray: icon {window:#x} not exported: its name belongs to another process"
            ),
            Err(error) => eprintln!("flamewm-xembed-tray: icon {window:#x} not exported: {error}"),
        }
    }

    fn undock(&mut self, window: u32) {
        if let Err(error) = self.sni.undock(window) {
            eprintln!("flamewm-xembed-tray: icon {window:#x} not withdrawn: {error}");
        }
    }
}
