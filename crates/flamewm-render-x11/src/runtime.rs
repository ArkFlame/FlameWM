use super::*;
use crate::xlib::*;

pub fn run(document: RuntimeDocument, config: X11Config) -> Result<(), String> {
    run_with_handler(document, config, |action| {
        println!("FLAMEWM_RENDER_ACTION {action}")
    })
}

/// One Xlib connection, opened once so a caller can read the root geometry and then open its window
/// on the same connection. Dropping it closes the connection unless the window loop has taken it.
pub struct SharedDisplay {
    display: *mut Display,
}

impl SharedDisplay {
    /// Opens the default display.
    pub fn open() -> Result<Self, String> {
        let display = unsafe { XOpenDisplay(ptr::null()) };
        if display.is_null() {
            return Err("XOpenDisplay failed; DISPLAY is unset or unreachable".to_string());
        }
        Ok(Self { display })
    }

    /// Root size in logical pixels (X pixels / device scale), read on this connection.
    pub fn root_geometry(&self) -> Result<(u32, u32), String> {
        unsafe {
            let screen = XDefaultScreen(self.display);
            self.refresh_device_scale();
            let width = XDisplayWidth(self.display, screen).max(0) as u32;
            let height = XDisplayHeight(self.display, screen).max(0) as u32;
            if width == 0 || height == 0 {
                return Err("X11 root geometry is empty".to_string());
            }
            Ok((
                crate::device_scale::from_x_u(width),
                crate::device_scale::from_x_u(height),
            ))
        }
    }

    /// Re-reads the compositor's `_FLAMEWM_DEVICE_SCALE` from the root window into the cache the
    /// geometry conversions read. One property round trip.
    pub fn refresh_device_scale(&self) {
        // SAFETY: `self.display` is a live connection until `Drop`.
        unsafe { crate::device_scale::refresh(self.display) };
    }

    /// Hands the connection to the caller, who now owns it and must close it with `XCloseDisplay`.
    fn into_raw(self) -> *mut Display {
        let display = self.display;
        std::mem::forget(self);
        display
    }
}

impl Drop for SharedDisplay {
    fn drop(&mut self) {
        unsafe { XCloseDisplay(self.display) };
    }
}

/// Return the default X screen root dimensions in logical pixels (X pixels / device scale).
pub fn root_geometry() -> Result<(u32, u32), String> {
    SharedDisplay::open()?.root_geometry()
}

/// Requested outer geometry (root-relative position and client size) for the
/// single app window. Applied by the X11 event loop on its next reactor wake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowGeometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Single-slot geometry request shared between the reactor callback (writer)
/// and the X11 event loop (taker). Latest request wins; `None` means no-op.
pub type WindowGeometrySlot = std::rc::Rc<std::cell::Cell<Option<WindowGeometry>>>;

/// One root press observed while the host has armed `RawPressWatch`. Presses
/// are only observed: they are never grabbed, replayed or consumed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RawPress {
    /// Root-space position in logical px.
    pub x: f32,
    pub y: f32,
    pub button: u32,
    pub time_ms: u64,
}

/// Host request for the root press observer, written by the host's callbacks
/// and read by the X11 event loop on each turn. `true` arms the observer.
pub type RawPressWatch = std::rc::Rc<std::cell::Cell<bool>>;

/// Action name the reactor loop reports once per drained X batch. The reactor runtime routes it to
/// the batch-end hook and never forwards it as a user action.
pub(crate) const BATCH_END_ACTION: &str = "__flamewm.batch_end";

thread_local! {
    /// Address of the reactor-driven `X11App` that asked for batch-end signals on this thread, or 0.
    static BATCH_END_OWNER: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Opts one reactor-driven app in to batch-end signals for the guard's lifetime. Other callers of
/// `event_loop` (single-event pumps) keep receiving only their usual actions.
pub(crate) struct BatchEndScope {
    previous: usize,
}

impl BatchEndScope {
    pub(crate) fn enter(app: &X11App) -> Self {
        let previous =
            BATCH_END_OWNER.with(|owner| owner.replace(std::ptr::from_ref(app) as usize));
        Self { previous }
    }

    /// Whether `app` is the opted-in owner on this thread.
    pub(crate) fn owns(app: &X11App) -> bool {
        BATCH_END_OWNER.with(|owner| owner.get()) == std::ptr::from_ref(app) as usize
    }
}

impl Drop for BatchEndScope {
    fn drop(&mut self) {
        BATCH_END_OWNER.with(|owner| owner.set(self.previous));
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run_with_controller_events_with_reactor_geometry<F, P, R>(
    document: RuntimeDocument,
    config: X11Config,
    reactor: &mut Reactor,
    geometry: WindowGeometrySlot,
    press_watch: RawPressWatch,
    on_event: F,
    on_press: P,
    on_reactor: R,
) -> Result<(), String>
where
    F: FnMut(&ControllerEvent, &mut RuntimeDocument) -> Result<(), String>,
    P: FnMut(&RawPress, &mut RuntimeDocument) -> Result<(), String>,
    R: FnMut(&mut RuntimeDocument) -> Result<(), String>,
{
    run_with_controller_events_with_reactor_geometry_batched(
        document,
        config,
        reactor,
        geometry,
        press_watch,
        on_event,
        on_press,
        on_reactor,
        |_document: &mut RuntimeDocument| Ok(()),
    )
}

/// The reactor loop with an end-of-batch hook. `on_batch_end` runs once each time the X queue
/// drains, after the last action of that batch and before any paint, so an owner can deliver what
/// it held back during the batch (for example the newest coalesced pointer motion).
#[allow(clippy::too_many_arguments)]
pub fn run_with_controller_events_with_reactor_geometry_batched<F, P, R, B>(
    document: RuntimeDocument,
    config: X11Config,
    reactor: &mut Reactor,
    geometry: WindowGeometrySlot,
    press_watch: RawPressWatch,
    on_event: F,
    on_press: P,
    on_reactor: R,
    on_batch_end: B,
) -> Result<(), String>
where
    F: FnMut(&ControllerEvent, &mut RuntimeDocument) -> Result<(), String>,
    P: FnMut(&RawPress, &mut RuntimeDocument) -> Result<(), String>,
    R: FnMut(&mut RuntimeDocument) -> Result<(), String>,
    B: FnMut(&mut RuntimeDocument) -> Result<(), String>,
{
    let display = SharedDisplay::open()?;
    run_on_shared_display_with_reactor_geometry_batched(
        display,
        document,
        config,
        reactor,
        geometry,
        press_watch,
        on_event,
        on_press,
        on_reactor,
        on_batch_end,
    )
}

thread_local! {
    /// Normal-role windows whose loop runs on this thread, oldest first. Each entry is held by a
    /// [`PortalParentScope`] for as long as its window loop runs.
    static NORMAL_WINDOWS: std::cell::RefCell<Vec<Window>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Lists one Normal window in [`current_normal_window_xid`] until the scope is dropped.
struct PortalParentScope {
    window: Window,
}

impl PortalParentScope {
    fn enter(window: Window) -> Self {
        NORMAL_WINDOWS.with(|windows| windows.borrow_mut().push(window));
        Self { window }
    }
}

impl Drop for PortalParentScope {
    fn drop(&mut self) {
        let _ = NORMAL_WINDOWS.try_with(|windows| {
            let mut windows = windows.borrow_mut();
            if let Some(index) = windows.iter().rposition(|window| *window == self.window) {
                windows.remove(index);
            }
        });
    }
}

/// X window id (XID) of the newest live Normal-role window whose loop runs on the calling thread.
/// A portal `parent_window` of the form `x11:<hex XID>` names it. `None` when no such window
/// is open on this thread.
pub fn current_normal_window_xid() -> Option<u32> {
    NORMAL_WINDOWS
        .try_with(|windows| {
            windows
                .borrow()
                .last()
                .and_then(|window| u32::try_from(*window).ok())
        })
        .ok()
        .flatten()
}

/// The batched reactor loop on a connection the caller already opened (see [`SharedDisplay`]). The
/// loop takes the connection over and closes it when it returns.
#[allow(clippy::too_many_arguments)]
pub fn run_on_shared_display_with_reactor_geometry_batched<F, P, R, B>(
    display: SharedDisplay,
    mut document: RuntimeDocument,
    config: X11Config,
    reactor: &mut Reactor,
    geometry: WindowGeometrySlot,
    press_watch: RawPressWatch,
    mut on_event: F,
    mut on_press: P,
    mut on_reactor: R,
    mut on_batch_end: B,
) -> Result<(), String>
where
    F: FnMut(&ControllerEvent, &mut RuntimeDocument) -> Result<(), String>,
    P: FnMut(&RawPress, &mut RuntimeDocument) -> Result<(), String>,
    R: FnMut(&mut RuntimeDocument) -> Result<(), String>,
    B: FnMut(&mut RuntimeDocument) -> Result<(), String>,
{
    let display = display.into_raw();
    unsafe {
        let opened = {
            let _open = flamewm_profiler::start("x11.window.open");
            X11App::new(display, &config)
        };
        let mut app = match opened {
            Ok(app) => app,
            Err(error) => {
                XCloseDisplay(display);
                return Err(error);
            }
        };
        // A Normal window is the parent for portal dialogs for as long as its loop runs.
        let portal_parent =
            (config.role == X11WindowRole::Normal).then(|| PortalParentScope::enter(app.window));
        let x_fd = XConnectionNumber(display);
        let token =
            match reactor.register_raw_fd_with_action(x_fd, calloop::Interest::READ, |_, _| {
                FdAction::Continue
            }) {
                Ok(token) => token,
                Err(error) => {
                    let deferred_native = app.take_deferred_native_libraries();
                    drop(app);
                    XCloseDisplay(display);
                    drop(deferred_native);
                    return Err(error.to_string());
                }
            };
        // Root PropertyNotify for the device scale reaches `event_loop` only while this window follows it.
        let follow_scale = app.follow_device_scale;
        if follow_scale {
            crate::device_scale::watch(display);
        }
        let result = {
            let _batch_end = BatchEndScope::enter(&app);
            app.event_loop_with_reactor(
                &mut document,
                &mut |event, document| {
                    if event.action == BATCH_END_ACTION {
                        return on_batch_end(document);
                    }
                    on_event(&ControllerEvent::Action(event.clone()), document)
                },
                reactor,
                &mut on_reactor,
                &geometry,
                &press_watch,
                &mut on_press,
            )
        };
        if follow_scale {
            crate::device_scale::unwatch(display);
        }
        let remove_result = reactor.remove(token).map_err(|error| error.to_string());
        drop(portal_parent);
        let deferred_native = app.take_deferred_native_libraries();
        drop(app);
        XCloseDisplay(display);
        drop(deferred_native);
        remove_result?;
        result
    }
}

pub fn run_with_handler<F>(
    document: RuntimeDocument,
    config: X11Config,
    mut on_action: F,
) -> Result<(), String>
where
    F: FnMut(&str),
{
    run_with_controller(document, config, move |event, _document| {
        if event.phase == ActionPhase::Release && event.inside {
            on_action(&event.action);
        }
        Ok(())
    })
}

pub fn run_with_controller<F>(
    mut document: RuntimeDocument,
    config: X11Config,
    mut on_action: F,
) -> Result<(), String>
where
    F: FnMut(&ActionEvent, &mut RuntimeDocument) -> Result<(), String>,
{
    unsafe {
        let display = XOpenDisplay(ptr::null());
        if display.is_null() {
            return Err("XOpenDisplay failed; DISPLAY is unset or unreachable".to_string());
        }
        let mut app = match X11App::new(display, &config) {
            Ok(app) => app,
            Err(error) => {
                XCloseDisplay(display);
                return Err(error);
            }
        };
        let result = app.event_loop(&mut document, &mut on_action);
        let deferred_native = app.take_deferred_native_libraries();
        drop(app);
        XCloseDisplay(display);
        drop(deferred_native);
        result
    }
}
