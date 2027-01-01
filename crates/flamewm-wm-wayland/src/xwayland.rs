//! `XWayland` hosting and X11 window bookkeeping.
//!
//! smithay runs the X11 window manager side (`X11Wm`); this module decides how X11 windows enter
//! the compositor model. Normal windows join `WindowModel` and receive `FlameWM` frames.
//! Override-redirect windows (menus, tooltips), docks and the desktop are unmanaged: they are
//! drawn at their own geometry, never framed or moved by the compositor. Docks reserve their
//! strut from the work area. smithay 0.7 does not expose `_NET_WM_WINDOW_TYPE` or
//! `_NET_WM_STRUT*`, so they are read through a second X connection to the `XWayland` display.

/// Pure fullscreen intent rules (explicit state vs exact output cover, menus never).
#[path = "xwayland_fullscreen.rs"]
pub mod fullscreen;

use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::net::Shutdown;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use flamewm_applications::launch_feedback::{Fragments, StartupMessage};
use flamewm_profiler::CounterPoint;
use flamewm_space::{PxRect, Scale};
use smithay::delegate_xwayland_shell;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, LoopHandle, Mode as CalloopMode, PostAction, channel};
use smithay::reexports::wayland_server::{Client, Resource};
use smithay::reexports::x11rb::connection::Connection;
use smithay::reexports::x11rb::protocol::Event as X11Event;
use smithay::reexports::x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt, CreateWindowAux, EventMask,
    GetPropertyReply, InputFocus, PropMode, Window as X11Window, WindowClass,
};
use smithay::reexports::x11rb::rust_connection::RustConnection;
use smithay::reexports::x11rb::wrapper::ConnectionExt as WrapperConnectionExt;
use smithay::utils::{Logical, Point, Rectangle, Size};
use smithay::wayland::selection::SelectionTarget;
use smithay::wayland::selection::data_device::{
    clear_data_device_selection, current_data_device_selection_userdata,
    request_data_device_client_selection, set_data_device_selection,
};
use smithay::wayland::selection::primary_selection::{
    clear_primary_selection, current_primary_selection_userdata, request_primary_client_selection,
    set_primary_selection,
};
use smithay::wayland::xwayland_shell::{XWaylandShellHandler, XWaylandShellState};
use smithay::xwayland::xwm::{PreparedX11Wm, Reorder, ResizeEdge, WmWindowProperty, XwmId};
use smithay::xwayland::{X11Surface, X11Wm, XWayland, XWaylandEvent, XwmHandler};

use crate::model::{Rect, ResizeEdge as Edge, ResizeGrid, WindowId};
use crate::state::{Grab, State};

/// Opt-in X11 request counter. Same cached `OnceLock<CounterPoint>` shape used
/// by other `FlameWM` counters, but the registry slot is resolved only while
/// profiling is on: a disabled hit reads the cached profiler config and takes
/// one branch, with no `CounterPoint` allocation or relaxed `fetch_add`; an
/// enabled hit performs one relaxed `fetch_add` per call.
struct X11Counter {
    slot: OnceLock<CounterPoint>,
    label: &'static str,
    #[cfg(test)]
    observed: std::sync::atomic::AtomicU64,
}

impl X11Counter {
    const fn new(label: &'static str) -> Self {
        Self {
            slot: OnceLock::new(),
            label,
            #[cfg(test)]
            observed: std::sync::atomic::AtomicU64::new(0),
        }
    }

    #[inline]
    fn add_when(&'static self, profiling: bool, n: u64) {
        if !profiling {
            return;
        }
        self.slot
            .get_or_init(|| CounterPoint::new(self.label))
            .increment_by(n);
        #[cfg(test)]
        self.observed
            .fetch_add(n, std::sync::atomic::Ordering::Relaxed);
    }

    #[inline]
    fn hit_when(&'static self, profiling: bool) {
        self.add_when(profiling, 1);
    }

    #[inline]
    fn hit(&'static self) {
        self.hit_when(flamewm_profiler::enabled());
    }

    #[inline]
    fn add(&'static self, n: u64) {
        self.add_when(flamewm_profiler::enabled(), n);
    }

    #[cfg(test)]
    fn observed(&self) -> u64 {
        self.observed.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// Call-site counters record attempted X11 requests before the connection
/// accepts them or a reply succeeds: reads, writes, focus, event-mask changes
/// and batch groups all mean attempts. `configure_window` is the exception: it
/// counts only `ConfigureWindow` paths known to issue a request, so a
/// `raise_window` that finds the XID already top is not counted.
static PROPERTY_READS: X11Counter = X11Counter::new("xwayland.x11.property_read");
static PROPERTY_WRITES: X11Counter = X11Counter::new("xwayland.x11.property_write");
static SET_INPUT_FOCUS: X11Counter = X11Counter::new("xwayland.x11.set_input_focus");
static CONFIGURE_WINDOW: X11Counter = X11Counter::new("xwayland.x11.configure_window");
static RESTACKS: X11Counter = X11Counter::new("xwayland.x11.restack");
static EVENT_MASK_SELECTIONS: X11Counter = X11Counter::new("xwayland.x11.event_mask_selection");
static READ32_MANY_GROUPS: X11Counter = X11Counter::new("xwayland.x11.read32_many_group");

/// Bytes of `RESOURCE_MANAGER` read back before merging `Xft.dpi`, in 4-byte units (64 KiB).
const RESOURCE_MANAGER_READ_UNITS: u32 = 16 * 1024;

/// Window role as far as `FlameWM` cares about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Dock,
    Desktop,
    Other,
}

/// The `RESOURCE_MANAGER` lines [`Props::publish_device_scale`] last merged.
#[derive(Clone, Default, PartialEq)]
struct ResourceLines {
    /// The `Xft.dpi` value `FlameWM` last wrote, if any; a return to 1.0 clears only that write.
    dpi: Option<u32>,
    /// The `Xft.*` lines and scaled `Xcursor.size` last asked for.
    xft: Vec<(&'static str, String)>,
    /// The resource keys `FlameWM` wrote itself. A line of any other key is the user's and is kept.
    owned: Vec<&'static str>,
}

/// Second X connection used for the properties smithay does not expose.
pub struct Props {
    conn: RustConnection,
    window_type: Atom,
    dock: Atom,
    desktop: Atom,
    strut: Atom,
    strut_partial: Atom,
    /// Stadium corner radius (device px) the Dock publishes for its own shell-drawn pill.
    corner_radius: Atom,
    /// `_FLAMEWM_DOCK_BAND`: the floating taskbar's bar rect in window px (x, y, w, h).
    dock_band: Atom,
    window_material: Atom,
    gtk_frame_extents: Atom,
    net_wm_state: Atom,
    fullscreen: Atom,
    max_vert: Atom,
    max_horz: Atom,
    /// Window types a fullscreen decision must never override: menu, dropdown, popup menu,
    /// tooltip, combo, drag-and-drop and notification (`_NET_WM_WINDOW_TYPE_*`).
    menu_types: Vec<u32>,
    net_wm_name: Atom,
    /// `_NET_WM_CM_S0`, interned with the other startup atoms so the compositor claim needs no
    /// extra blocking round trip.
    cm_selection: Atom,
    /// `_FLAMEWM_COMPOSITOR_BACKDROP`, interned with the other startup atoms.
    compositor_backdrop: Atom,
    /// `_FLAMEWM_DEVICE_SCALE` on the root: the `XWayland` client scale in thousandths (issue #501).
    device_scale: Atom,
    /// The `RESOURCE_MANAGER` lines [`Props::publish_device_scale`] last merged. An unchanged scale and
    /// settings table write nothing.
    resources: std::cell::RefCell<ResourceLines>,
    /// Last X11 target given keyboard focus. Re-issuing `SetInputFocus` for the same window only
    /// flushes the connection again, so identical focus requests are dropped.
    last_focus: std::cell::Cell<Option<X11Window>>,
    /// Unmapped `InputOnly` window retaining the _`NET_WM_CM_S0` selection for `XWayland`.
    _compositor_owner: Option<X11Window>,
    /// Set once the Dock property event source is registered. Every Dock strut, corner and band
    /// change then reaches `refresh_dock_strut_ids` through that source, so input paths need no re-read.
    event_driven: std::cell::Cell<bool>,
    /// Mapped Dock, override-redirect and managed XIDs selected for property notifications on this
    /// connection. Override-redirect entries feed `_NET_WM_STATE` invalidation through `state_dirty`.
    watched_docks: HashSet<X11Window>,
    /// Last complete X11 bottom-to-top stack sent by `sync_xwayland_stacking`. An unchanged order
    /// then re-issues no `ConfigureWindow` per window. `None` until a full pass succeeds.
    last_stack: std::cell::RefCell<Option<Vec<X11Window>>>,
    /// XID -> internal window id for managed X11 clients. `manage_x11` and `forget_x11` are the
    /// only mutators of `State::x11`, so this index is updated at every insert/remove/reuse and
    /// makes the per-request XID lookup constant-time instead of a scan of all managed windows.
    managed_ids: std::cell::RefCell<HashMap<X11Window, WindowId>>,
    /// Map/associate/unmap fence per XID. `XWayland` can deliver a second map request, a late
    /// associate or a duplicate unmap; without this, each one repeated property reads, focus
    /// requests and a full restack.
    lifecycles: std::cell::RefCell<HashMap<X11Window, SurfaceLifecycle>>,
    /// Last geometry passed to `X11Surface::configure` per XID. Smithay 0.7 does not expose its
    /// applied/pending configure rect, so `FlameWM` caches the rect it actually sent and drops a
    /// repeated request for the same rect instead of reconfiguring the client.
    configures: std::cell::RefCell<HashMap<X11Window, Rectangle<i32, Logical>>>,
    /// Last applied fullscreen intent and the client size it was decided at, per XID. Every
    /// fullscreen path reads its previous intent here and writes the next one, so one
    /// [`fullscreen::transition`] history drives Enter/Leave/Resize for all of them.
    fullscreen_records: std::cell::RefCell<HashMap<X11Window, FullscreenRecord>>,
    /// XIDs whose `_NET_WM_STATE` property changed since the last drain. Filled by the watcher
    /// drain, emptied by the event callback, so a same-geometry configure never has to guess.
    state_dirty: HashSet<X11Window>,
    /// `_GTK_FRAME_EXTENTS` non-zero verdict per watched XID. Only filled and used while the
    /// property event source is live; a `PropertyNotify` for the atom drops the entry.
    gtk_extents: std::cell::RefCell<HashMap<X11Window, bool>>,
    /// When the polling-fallback Dock read last ran; see [`dock_poll_due`].
    last_dock_poll: std::cell::Cell<Option<Instant>>,
    /// `_NET_STARTUP_INFO_BEGIN` and `_NET_STARTUP_INFO`: the startup-notification messages that desktop,
    /// explorer and other X11 launchers broadcast on the root. They are reassembled into `startup_messages`.
    startup_begin: Atom,
    startup_cont: Atom,
    /// `_NET_ACTIVE_WINDOW`: the WM writes it on every X focus assert, see `publish_active_window`.
    net_active_window: Atom,
    startup_fragments: Fragments,
    /// Complete startup messages drained since the last [`Props::take_startup_messages`].
    startup_messages: Vec<StartupMessage>,
}

/// Minimum gap between polling-fallback Dock reads (only used while the event source is down).
const DOCK_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Whether a polling-fallback Dock read may run at `now`, given the previous read at `last`.
fn dock_poll_due(last: Option<Instant>, now: Instant, interval: Duration) -> bool {
    last.is_none_or(|last| now.saturating_duration_since(last) >= interval)
}

/// Outcome of the `_NET_WM_CM_S0` claim on the private `XWayland` display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompositorClaim {
    /// We hold the selection. `displaced` is the foreign owner X notified with `SelectionClear`.
    Owned { displaced: Option<X11Window> },
    /// The X server kept another owner after our request; we do not hold the selection.
    Refused { owner: Option<X11Window> },
}

/// Maps the X11 "no owner" value (0) to `None`.
fn owner_xid(raw: X11Window) -> Option<X11Window> {
    (raw != 0).then_some(raw)
}

/// The startup log line for a claim outcome. A displaced foreign owner and a refused request
/// are different events and are worded differently.
fn compositor_claim_message(claim: CompositorClaim) -> String {
    match claim {
        CompositorClaim::Owned { displaced: None } => {
            "XWayland ARGB compositor selection active".to_owned()
        }
        CompositorClaim::Owned {
            displaced: Some(previous),
        } => format!(
            "XWayland ARGB compositor selection active; displaced foreign owner 0x{previous:x}"
        ),
        CompositorClaim::Refused { owner } => format!(
            "XWayland ARGB compositor selection refused; X server kept owner {}",
            owner.map_or_else(|| "none".to_owned(), |xid| format!("0x{xid:x}"))
        ),
    }
}

/// Interns every name in one pipeline: all requests are queued, then the replies are collected.
fn intern_atoms<const N: usize>(
    conn: &RustConnection,
    names: [&str; N],
) -> Result<[Atom; N], Box<dyn Error>> {
    let cookies = names.map(|name| conn.intern_atom(false, name.as_bytes()));
    let mut atoms = [0; N];
    for (atom, cookie) in atoms.iter_mut().zip(cookies) {
        *atom = cookie?.reply()?.atom;
    }
    Ok(atoms)
}

impl Props {
    /// A duplicate of this connection's socket. Shutting it down ends the connection for every fd that
    /// shares it, which releases the claims this connection holds.
    pub fn socket(&self) -> std::io::Result<UnixStream> {
        Ok(UnixStream::from(
            self.conn.stream().as_fd().try_clone_to_owned()?,
        ))
    }

    pub fn connect(display: u32) -> Result<Self, Box<dyn Error>> {
        let (conn, _) = RustConnection::connect(Some(&format!(":{display}")))?;
        // Queue every atom request before reading any reply: one round trip for all names
        // instead of one blocking round trip per atom at startup.
        let [
            window_type,
            dock,
            desktop,
            strut,
            strut_partial,
            corner_radius,
            dock_band,
            window_material,
            gtk_frame_extents,
            net_wm_state,
            max_vert,
            max_horz,
            fullscreen,
            net_wm_name,
            cm_selection,
            compositor_backdrop,
            device_scale,
            menu,
            dropdown_menu,
            popup_menu,
            tooltip,
            combo,
            dnd,
            notification,
            startup_begin,
            startup_cont,
            net_active_window,
        ] = intern_atoms(
            &conn,
            [
                "_NET_WM_WINDOW_TYPE",
                "_NET_WM_WINDOW_TYPE_DOCK",
                "_NET_WM_WINDOW_TYPE_DESKTOP",
                "_NET_WM_STRUT",
                "_NET_WM_STRUT_PARTIAL",
                "_FLAMEWM_DOCK_CORNER_RADIUS",
                "_FLAMEWM_DOCK_BAND",
                "_FLAMEWM_WINDOW_MATERIAL",
                "_GTK_FRAME_EXTENTS",
                "_NET_WM_STATE",
                "_NET_WM_STATE_FULLSCREEN",
                "_NET_WM_STATE_MAXIMIZED_VERT",
                "_NET_WM_STATE_MAXIMIZED_HORZ",
                "_NET_WM_NAME",
                "_NET_WM_CM_S0",
                "_FLAMEWM_COMPOSITOR_BACKDROP",
                "_FLAMEWM_DEVICE_SCALE",
                "_NET_WM_WINDOW_TYPE_MENU",
                "_NET_WM_WINDOW_TYPE_DROPDOWN_MENU",
                "_NET_WM_WINDOW_TYPE_POPUP_MENU",
                "_NET_WM_WINDOW_TYPE_TOOLTIP",
                "_NET_WM_WINDOW_TYPE_COMBO",
                "_NET_WM_WINDOW_TYPE_DND",
                "_NET_WM_WINDOW_TYPE_NOTIFICATION",
                "_NET_STARTUP_INFO_BEGIN",
                "_NET_STARTUP_INFO",
                "_NET_ACTIVE_WINDOW",
            ],
        )?;
        // Startup messages arrive on the root as client messages, and only a client that selected
        // property events on the root receives them.
        let root = conn.setup().roots[0].root;
        conn.change_window_attributes(
            root,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        conn.flush()?;
        let menu_types = [
            menu,
            dropdown_menu,
            popup_menu,
            tooltip,
            combo,
            dnd,
            notification,
        ]
        .map(u32::from)
        .to_vec();
        let props = Self {
            window_type,
            dock,
            desktop,
            strut,
            strut_partial,
            corner_radius,
            dock_band,
            window_material,
            gtk_frame_extents,
            net_wm_state,
            max_vert,
            max_horz,
            fullscreen,
            menu_types,
            net_wm_name,
            cm_selection,
            compositor_backdrop,
            device_scale,
            resources: std::cell::RefCell::new(ResourceLines::default()),
            last_focus: std::cell::Cell::new(None),
            _compositor_owner: None,
            event_driven: std::cell::Cell::new(false),
            watched_docks: HashSet::new(),
            last_stack: std::cell::RefCell::new(None),
            managed_ids: std::cell::RefCell::new(HashMap::new()),
            lifecycles: std::cell::RefCell::new(HashMap::new()),
            configures: std::cell::RefCell::new(HashMap::new()),
            fullscreen_records: std::cell::RefCell::new(HashMap::new()),
            state_dirty: HashSet::new(),
            gtk_extents: std::cell::RefCell::new(HashMap::new()),
            last_dock_poll: std::cell::Cell::new(None),
            startup_begin,
            startup_cont,
            net_active_window,
            startup_fragments: Fragments::default(),
            startup_messages: Vec::new(),
            conn,
        };
        Ok(props)
    }

    /// X-side keyboard focus: `XWayland` does not derive it from Wayland keyboard focus while we are
    /// the WM, so without this X clients receive no key events. Reuses the long-lived connection.
    /// `explicit` is true for every activation (click, taskbar, alt-tab, popup restore): those
    /// always send, because X focus can change behind the latch. Only a non-activation caller may
    /// pass `false` to drop a repeat of the latched target.
    pub fn set_input_focus(&self, window: X11Window, explicit: bool) {
        if !focus_request_needed(self.last_focus.get(), window, explicit) {
            return;
        }
        SET_INPUT_FOCUS.hit();
        let focus = self.conn.set_input_focus(
            InputFocus::POINTER_ROOT,
            window,
            smithay::reexports::x11rb::CURRENT_TIME,
        );
        if focus.is_ok() {
            self.publish_active_window(window);
            let _ = self.conn.flush();
            self.last_focus.set(Some(window));
        }
    }

    /// EWMH: the window manager owns `_NET_ACTIVE_WINDOW`. Smithay's X WM rewrites it from every
    /// FocusIn/FocusOut it sees, so a game that holds X focus would read the root as active. Written
    /// with each focus assert, so the property names the window that X input focus was given.
    fn publish_active_window(&self, window: X11Window) {
        let root = self.conn.setup().roots[0].root;
        PROPERTY_WRITES.hit();
        let _ = self.conn.change_property32(
            PropMode::REPLACE,
            root,
            self.net_active_window,
            AtomEnum::WINDOW,
            &[window],
        );
    }

    /// Forgets an XID that left the X11 scene. A later remap of the same XID must send focus again.
    fn clear_focus(&self, window: X11Window) {
        self.last_focus
            .set(focus_after_remove(self.last_focus.get(), window));
    }

    /// Any X window unmapped or destroyed: X input focus may have sat on it (a popup another client
    /// focused) and reverted to `PointerRoot`, so the latch cannot name a live focus target.
    /// Dropped unconditionally; the next activation sends `SetInputFocus` again.
    fn forget_focus(&self) {
        self.last_focus.set(None);
    }

    /// The X11 window this connection last asked X to focus, if still believed current.
    fn focus_latch(&self) -> Option<X11Window> {
        self.last_focus.get()
    }

    /// Reconciles the latch with canonical focus on every restack, including focus changes to a
    /// non-X11 window that never call `set_x11_input_focus` themselves.
    fn reconcile_focus(&self, focused_xid: Option<X11Window>) {
        self.last_focus
            .set(focus_after_non_x11(self.last_focus.get(), focused_xid));
    }

    /// Duplicate the properties connection fd for calloop readiness; the X11 connection remains
    /// the sole owner of event decoding and protocol requests.
    fn strut_event_source(&self) -> Result<Generic<OwnedFd>, std::io::Error> {
        let fd = self.conn.stream().as_fd().try_clone_to_owned()?;
        Ok(Generic::new(fd, Interest::READ, CalloopMode::Level))
    }

    /// Select notifications before the initial property read so an intervening update is either
    /// reflected by that read or remains queued for the event source.
    fn watch_window(&mut self, window: X11Window) -> Result<(), Box<dyn Error>> {
        // A remap of an already-watched XID needs no new event-mask request: the selection is
        // still active and the second `check()` was a redundant X round trip.
        if self.watched_docks.contains(&window) {
            return Ok(());
        }
        // A newly selected XID starts with no cached GTK verdict.
        self.gtk_extents.borrow_mut().remove(&window);
        EVENT_MASK_SELECTIONS.hit();
        self.conn.change_window_attributes(
            window,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        // No `check()`: it waits on XWayland, which can itself be waiting on the compositor (the
        // deadlock class `unwatch_window` documents). X orders requests on one connection, so the
        // mask is installed before any later property read; a late error for a window that died
        // meanwhile reaches the event pump, which ignores it.
        self.conn.flush()?;
        self.watched_docks.insert(window);
        Ok(())
    }

    /// Stop selecting a Dock after unmap/destroy. A destroyed XID may already be invalid, so
    /// selection cleanup is best-effort; queued notifications are fenced by `watched_docks`.
    fn unwatch_window(&mut self, window: X11Window) {
        if !self.watched_docks.remove(&window) {
            return;
        }
        self.gtk_extents.borrow_mut().remove(&window);
        // A dirty flag left for an XID that is no longer watched would re-decide whatever window
        // reuses that XID on the next property callback.
        self.state_dirty.remove(&window);
        EVENT_MASK_SELECTIONS.hit();
        // Fire and forget: this runs on the compositor thread while the window is being torn
        // down, and a blocking `check()` here waits on XWayland, which can itself be waiting on
        // the compositor. A late X error for the dead XID is ignored by the event pump.
        if self
            .conn
            .change_window_attributes(
                window,
                &ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT),
            )
            .is_ok()
        {
            let _ = self.conn.flush();
        }
    }

    /// Applies one lifecycle event for an XID. `false` marks a duplicate or stale event that must
    /// not issue X requests, focus changes, restacks or repaints.
    fn note_lifecycle(&self, window: X11Window, event: SurfaceLifecycleEvent) -> bool {
        let mut lifecycles = self.lifecycles.borrow_mut();
        let current = lifecycles
            .get(&window)
            .copied()
            .unwrap_or(SurfaceLifecycle::New);
        let (next, changed) = lifecycle_transition(current, event);
        if changed {
            if next == SurfaceLifecycle::New {
                lifecycles.remove(&window);
            } else {
                lifecycles.insert(window, next);
            }
        }
        changed
    }

    /// Geometry the WM last applied to this XID, when it has configured it.
    fn applied_configure(&self, window: X11Window) -> Option<Rectangle<i32, Logical>> {
        self.configures.borrow().get(&window).copied()
    }

    /// Records a configure that was actually sent. The cached rect covers both Smithay's applied
    /// and pending state without depending on API the pinned 0.7 surface does not expose.
    pub(crate) fn note_configure(&self, window: X11Window, geometry: Rectangle<i32, Logical>) {
        self.configures.borrow_mut().insert(window, geometry);
    }

    /// Drops the cached rect when the XID leaves the scene so reuse cannot suppress a configure.
    fn forget_configure(&self, window: X11Window) {
        self.configures.borrow_mut().remove(&window);
    }

    /// Drops the cached `_GTK_FRAME_EXTENTS` verdict when the XID leaves the scene. Only docks are
    /// watched, so a managed window's verdict would otherwise outlive it and apply to an XID reuse.
    fn forget_gtk_extents(&self, window: X11Window) {
        self.gtk_extents.borrow_mut().remove(&window);
    }

    /// Drain queued watched X11 property events; values are fetched by the compositor callback.
    fn drain_strut_events(&mut self) -> Result<HashSet<X11Window>, Box<dyn Error>> {
        // Most drains see only managed-window property events, so the set is allocated on the
        // first relevant event instead of on every call.
        let mut affected = None;
        let mut drained = 0;
        // Level-triggered readiness brings us back if a burst exceeds the budget; one callback
        // must never spin on an unbounded stream of X11 property events.
        while !drain_budget_done(drained) {
            let Some(event) = self.conn.poll_for_event()? else {
                break;
            };
            drained += 1;
            if let X11Event::ClientMessage(message) = &event {
                let startup = message.format == 8
                    && (message.type_ == self.startup_begin || message.type_ == self.startup_cont);
                if startup
                    && let Some(launch) = self.startup_fragments.push(
                        message.window,
                        message.type_ == self.startup_begin,
                        message.data.as_data8(),
                    )
                {
                    self.startup_messages.push(launch);
                }
                continue;
            }
            if let X11Event::PropertyNotify(event) = event
                && self.watched_docks.contains(&event.window)
            {
                if event.atom == self.net_wm_state {
                    self.state_dirty.insert(event.window);
                } else if is_strut_property(event.atom, self.strut, self.strut_partial)
                    || event.atom == self.corner_radius
                    || event.atom == self.dock_band
                    || event.atom == self.window_material
                {
                    affected
                        .get_or_insert_with(HashSet::new)
                        .insert(event.window);
                } else if event.atom == self.gtk_frame_extents {
                    self.gtk_extents.borrow_mut().remove(&event.window);
                }
            }
        }
        Ok(affected.unwrap_or_default())
    }

    /// Removes and returns the startup-notification messages drained since the last call.
    fn take_startup_messages(&mut self) -> Vec<StartupMessage> {
        std::mem::take(&mut self.startup_messages)
    }

    /// Removes and returns the XIDs whose `_NET_WM_STATE` changed since the last call.
    fn take_state_dirty(&mut self) -> Vec<X11Window> {
        if self.state_dirty.is_empty() {
            return Vec::new();
        }
        self.state_dirty.drain().collect()
    }

    /// Last applied fullscreen intent and client size for an XID. `None` intent and size when the
    /// XID has no record yet (not yet decided, or forgotten after unmap). The size is logical, like
    /// every size the fullscreen decisions compare (`x11_logical_probe`, the model rect).
    fn fullscreen_previous(&self, window: X11Window) -> (fullscreen::Intent, Option<(i32, i32)>) {
        self.fullscreen_records
            .borrow()
            .get(&window)
            .map_or((fullscreen::Intent::None, None), |&(intent, size)| {
                (intent, Some(size))
            })
    }

    fn note_fullscreen(&self, window: X11Window, intent: fullscreen::Intent, size: (i32, i32)) {
        self.fullscreen_records
            .borrow_mut()
            .insert(window, (intent, size));
    }

    fn forget_fullscreen(&self, window: X11Window) {
        self.fullscreen_records.borrow_mut().remove(&window);
    }

    /// Advertises ARGB compositing on this *private `XWayland` display* by taking `_NET_WM_CM_S0`.
    ///
    /// The claim is unconditional, as wlroots (`xwm.c`) and xwayland-satellite do it. X sends
    /// `SelectionClear` to any previous owner, so a live foreign compositor is displaced, and
    /// that is reported as `Owned { displaced: Some(..) }`. A `Refused` outcome means the X server
    /// kept a different owner after our request, so the claim did not take effect. The owner
    /// window is kept alive for the lifetime of this connection only when the claim is `Owned`.
    fn claim_compositor(&mut self) -> Result<CompositorClaim, Box<dyn Error>> {
        let selection = self.cm_selection;
        let root = self.conn.setup().roots[0].root;
        let owner = self.conn.generate_id()?;
        // One round trip for everything: the pre-claim owner read is queued before the create and
        // claim, and the post-claim read after them. X orders requests on one connection, so the
        // first reply is the previous owner and the second is the owner that actually holds the
        // selection. No `check()` anywhere: a `check()` waits on XWayland, which can be waiting on
        // this thread.
        let previous = self.conn.get_selection_owner(selection)?;
        let actual = (|| {
            self.conn.create_window(
                0,
                owner,
                root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_ONLY,
                0,
                &CreateWindowAux::new(),
            )?;
            self.conn.set_selection_owner(owner, selection, 0_u32)?;
            self.conn.get_selection_owner(selection)
        })();
        // Any failure after the create (send error, reply error) must still release the window.
        let replies: Result<(X11Window, X11Window), Box<dyn Error>> = (|| {
            let actual = actual?;
            Ok((previous.reply()?.owner, actual.reply()?.owner))
        })();
        let (previous_owner, actual_owner) = match replies {
            Ok(pair) => pair,
            Err(error) => {
                self.discard_owner_window(owner);
                return Err(error);
            }
        };
        if actual_owner != owner {
            self.discard_owner_window(owner);
            return Ok(CompositorClaim::Refused {
                owner: owner_xid(actual_owner),
            });
        }
        self._compositor_owner = Some(owner);
        Ok(CompositorClaim::Owned {
            displaced: owner_xid(previous_owner),
        })
    }

    /// Releases an owner window that is not kept. Fire and forget, as `unwatch_window` does: a
    /// blocking `check()` here could wait on `XWayland` while `XWayland` waits on this thread.
    fn discard_owner_window(&self, owner: X11Window) {
        let _ = self.conn.destroy_window(owner);
        let _ = self.conn.flush();
    }

    /// Root window size in X pixels as the connection setup reports it (no round trip). It is the size
    /// `XWayland` had when this connection opened, which is what a startup log line needs.
    fn root_px(&self) -> (u16, u16) {
        let screen = &self.conn.setup().roots[0];
        (screen.width_in_pixels, screen.height_in_pixels)
    }

    /// Publishes the `XWayland` client scale as `_FLAMEWM_DEVICE_SCALE` (thousandths) on the root, so
    /// `FlameWM` X11 clients lay out in logical units and rasterise at `ui * device` (issue #501).
    /// Absent means 1.0. Fire and forget: a blocking `check()` could wait on `XWayland`.
    fn publish_device_scale(
        &self,
        scale: Scale,
        xft: &[(&'static str, String)],
    ) -> Result<(), Box<dyn Error>> {
        let root = self.conn.setup().roots[0].root;
        let factor = scale.get();
        let thousandths = (factor * 1000.0).round() as u32;
        PROPERTY_WRITES.hit();
        self.conn.change_property32(
            PropMode::REPLACE,
            root,
            self.device_scale,
            AtomEnum::CARDINAL,
            &[thousandths],
        )?;
        // Xlib and Xft clients read `Xft.dpi`, the `Xft.*` hints and `Xcursor.size` from
        // RESOURCE_MANAGER. FlameWM publishes a device-sized cursor to match its scaled shell and
        // compositor. Child `XCURSOR_SIZE` is also set to device size because libXcursor prefers it.
        // FlameWM's own text is opened by pixel size, so it does not apply DPI a second time; at 1.0
        // only a DPI value FlameWM wrote is cleared.
        let dpi = ((factor - 1.0).abs() > f64::EPSILON).then(|| (96.0 * factor).round() as u32);
        let previous = self.resources.borrow().clone();
        if previous.dpi != dpi || previous.xft.as_slice() != xft {
            // `Xcursor.size` is compositor-owned and authoritative for XWayland, just like the
            // device scale. Replace inherited/user duplicates so libXcursor cannot select stale size.
            let mut owned = previous.owned.clone();
            if !owned.contains(&"Xcursor.size") {
                owned.push("Xcursor.size");
            }
            let prior = ResourceLines {
                owned,
                ..previous.clone()
            };
            let written = self.publish_resource_lines(root, dpi, xft, &prior)?;
            *self.resources.borrow_mut() = ResourceLines {
                dpi,
                xft: xft.to_vec(),
                owned: written,
            };
        }
        self.conn.flush()?;
        Ok(())
    }

    /// Merges the DPI and the `Xft.*` lines into `RESOURCE_MANAGER` and returns the `Xft.*` keys it wrote.
    /// Every other line, such as the user's `xrdb` entries, is written back unchanged.
    fn publish_resource_lines(
        &self,
        root: X11Window,
        dpi: Option<u32>,
        xft: &[(&'static str, String)],
        previous: &ResourceLines,
    ) -> Result<Vec<&'static str>, Box<dyn Error>> {
        let current = self
            .property_reply(
                root,
                u32::from(AtomEnum::RESOURCE_MANAGER),
                AtomEnum::STRING,
                RESOURCE_MANAGER_READ_UNITS,
            )
            .ok_or("cannot read RESOURCE_MANAGER")?;
        // Writing back a truncated read would drop the lines past the limit.
        if current.bytes_after != 0 {
            return Err("RESOURCE_MANAGER exceeds the merge read limit; not written".into());
        }
        let existing = if dpi.is_some() || previous.dpi.is_some() {
            merge_xft_dpi(&current.value, dpi)
        } else {
            current.value.clone()
        };
        let (merged, written) = merge_xft_lines(&existing, xft, &previous.owned);
        if merged.is_empty() {
            self.conn
                .delete_property(root, u32::from(AtomEnum::RESOURCE_MANAGER))?;
        } else {
            self.conn.change_property8(
                PropMode::REPLACE,
                root,
                AtomEnum::RESOURCE_MANAGER,
                AtomEnum::STRING,
                &merged,
            )?;
        }
        Ok(written)
    }

    fn publish_backdrop(&self) -> Result<(), Box<dyn Error>> {
        let root = self.conn.setup().roots[0].root;
        PROPERTY_WRITES.hit();
        self.conn
            .change_property32(
                PropMode::REPLACE,
                root,
                self.compositor_backdrop,
                AtomEnum::CARDINAL,
                &[1],
            )?
            .check()?;
        Ok(())
    }

    /// One property reply, or `None` on a connection or protocol error.
    fn property_reply(
        &self,
        window: X11Window,
        property: Atom,
        ty: AtomEnum,
        len: u32,
    ) -> Option<GetPropertyReply> {
        self.conn
            .get_property(false, window, property, ty, 0, len)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
    }

    /// Reads several 32-bit properties in one pipelined batch. Every request is queued before
    /// the first reply is awaited, so N properties cost one round trip instead of N.
    fn read32_many(&self, requests: &[(X11Window, Atom, AtomEnum)]) -> Vec<Vec<u32>> {
        READ32_MANY_GROUPS.hit();
        PROPERTY_READS.add(requests.len() as u64);
        let cookies: Vec<_> = requests
            .iter()
            .map(|&(window, property, ty)| {
                self.conn
                    .get_property(false, window, property, ty, 0, 64)
                    .ok()
            })
            .collect();
        cookies
            .into_iter()
            .map(|cookie| {
                cookie
                    .and_then(|cookie| cookie.reply().ok())
                    .and_then(|reply| reply.value32().map(std::iter::Iterator::collect))
                    .unwrap_or_default()
            })
            .collect()
    }

    /// `_GTK_FRAME_EXTENTS` property is present: a GTK client draws its own frame (CSD), including
    /// while maximized when GTK zeros the extents. With the property source live the verdict is
    /// cached until its `PropertyNotify` drains; otherwise every call reads, as before.
    pub fn gtk_frame_extents_present(&self, window: X11Window) -> bool {
        let live = self.event_driven.get();
        if live && let Some(cached) = self.gtk_extents.borrow().get(&window).copied() {
            return cached;
        }
        PROPERTY_READS.hit();
        let present = self
            .property_reply(window, self.gtk_frame_extents, AtomEnum::CARDINAL, 64)
            .is_some_and(|reply| reply_u32_iter(Some(&reply)).take(4).count() == 4);
        if live {
            self.gtk_extents.borrow_mut().insert(window, present);
        }
        present
    }

    /// Dock kind from a window's `_NET_WM_WINDOW_TYPE` values.
    fn kind_of_types(&self, types: &[u32]) -> Kind {
        if types.contains(&self.dock) {
            Kind::Dock
        } else if types.contains(&self.desktop) {
            Kind::Desktop
        } else {
            Kind::Other
        }
    }

    /// Claims the polling-fallback Dock read slot at `now`; `false` when the last one was too recent.
    fn claim_dock_poll(&self, now: Instant) -> bool {
        let due = dock_poll_due(self.last_dock_poll.get(), now, DOCK_POLL_INTERVAL);
        if due {
            self.last_dock_poll.set(Some(now));
        }
        due
    }

    /// Everything `manage_x11` needs from a mapped window, in one pipelined batch: fullscreen
    /// state, GTK frame extents, window material and both title properties. Six requests are
    /// queued before the first reply is awaited, so a managed map costs one round trip, not four.
    fn map_properties(&self, window: X11Window) -> MapProperties {
        READ32_MANY_GROUPS.hit();
        PROPERTY_READS.add(6);
        let queue = |property: Atom, ty: AtomEnum, len: u32| {
            self.conn
                .get_property(false, window, property, ty, 0, len)
                .ok()
        };
        // Reply order matches request order; `_NET_WM_NAME` still wins over `WM_NAME`.
        let replies = [
            queue(self.net_wm_state, AtomEnum::ATOM, 64),
            queue(self.gtk_frame_extents, AtomEnum::CARDINAL, 64),
            queue(self.window_material, AtomEnum::CARDINAL, 64),
            queue(self.net_wm_name, AtomEnum::ANY, 256),
            queue(u32::from(AtomEnum::WM_NAME), AtomEnum::ANY, 256),
            queue(self.window_type, AtomEnum::ATOM, 64),
        ]
        .map(|cookie| cookie.and_then(|cookie| cookie.reply().ok()));
        let [state, gtk, material, name, legacy, types] = replies;
        // `state` and `gtk` are only tested, so they are scanned in the reply instead of being
        // collected into a `Vec` first.
        let fullscreen = reply_u32_iter(state.as_ref()).any(|value| value == self.fullscreen);
        let has = |atom: Atom| reply_u32_iter(state.as_ref()).any(|value| value == atom);
        let maximized = has(self.max_vert) && has(self.max_horz);
        let gtk_present = reply_u32_iter(gtk.as_ref()).take(4).count() == 4;
        let material = parse_window_material(&reply_u32s(material.as_ref()));
        let types = reply_u32s(types.as_ref());
        let kind = self.kind_of_types(&types);
        let menu_like = fullscreen::has_menu_like_type(&types, &self.menu_types);
        let raw_titles =
            [name, legacy].map(|reply| reply.map(|reply| reply.value).unwrap_or_default());
        MapProperties {
            kind,
            fullscreen,
            maximized,
            menu_like,
            gtk_frame_extents_present: gtk_present,
            material,
            title: title_from_values(&raw_titles),
        }
    }

    /// `(explicit fullscreen state, menu-like type)` for an override-redirect window, read in one
    /// pipelined batch. Only called for override-redirect windows that might be fullscreen.
    fn fullscreen_evidence(&self, window: X11Window) -> (bool, bool) {
        let values = self.read32_many(&[
            (window, self.net_wm_state, AtomEnum::ATOM),
            (window, self.window_type, AtomEnum::ATOM),
        ]);
        let explicit = values
            .first()
            .is_some_and(|state| state.contains(&self.fullscreen));
        let menu_like = values
            .get(1)
            .is_some_and(|types| fullscreen::has_menu_like_type(types, &self.menu_types));
        (explicit, menu_like)
    }

    /// Kind, fullscreen evidence and corner radius of an override-redirect window, read in one
    /// pipelined batch: one round trip where the map path used to need three.
    fn window_facts(&self, window: X11Window) -> WindowFacts {
        let values: [Vec<u32>; 3] = self
            .read32_many(&[
                (window, self.window_type, AtomEnum::ATOM),
                (window, self.net_wm_state, AtomEnum::ATOM),
                (window, self.corner_radius, AtomEnum::CARDINAL),
            ])
            .try_into()
            .unwrap_or_else(|_| [Vec::new(), Vec::new(), Vec::new()]);
        let [types, state, corner] = values;
        WindowFacts {
            kind: self.kind_of_types(&types),
            explicit_fullscreen: state.contains(&self.fullscreen),
            menu_like: fullscreen::has_menu_like_type(&types, &self.menu_types),
            corner_radius: corner.first().copied().unwrap_or(0),
        }
    }

    /// Strut, corner radius and floating band of every Dock, in one pipelined batch: four
    /// property requests per dock but a single round trip for all of them.
    fn dock_properties(&self, docks: impl IntoIterator<Item = X11Window>) -> Vec<DockStrutRow> {
        // Four requests per dock, built straight from the id stream: no intermediate id `Vec`.
        let requests: Vec<_> = docks
            .into_iter()
            .flat_map(|xid| {
                [
                    (xid, self.strut_partial, AtomEnum::CARDINAL),
                    (xid, self.strut, AtomEnum::CARDINAL),
                    (xid, self.corner_radius, AtomEnum::CARDINAL),
                    (xid, self.dock_band, AtomEnum::CARDINAL),
                ]
            })
            .collect();
        self.read32_many(&requests)
            .as_chunks::<4>()
            .0
            .iter()
            .map(|values| {
                let strut = strut_from_values(&values[0], &values[1]);
                let corner_radius = values[2].first().copied().unwrap_or(0);
                let dock_band = match values[3].as_slice() {
                    [x, y, w, h, ..] if *w > 0 && *h > 0 => Some([*x, *y, *w, *h]),
                    _ => None,
                };
                (strut, corner_radius, dock_band)
            })
            .collect()
    }

    /// Corner radius of each override-redirect window, in one pipelined batch. A menu may publish its
    /// radius after it maps, so this is read on every property change, not only at map time.
    fn corner_radii(&self, windows: impl IntoIterator<Item = X11Window>) -> Vec<u32> {
        let requests: Vec<_> = windows
            .into_iter()
            .map(|xid| (xid, self.corner_radius, AtomEnum::CARDINAL))
            .collect();
        self.read32_many(&requests)
            .iter()
            .map(|values| values.first().copied().unwrap_or(0))
            .collect()
    }
}

/// Per-map facts `manage_x11` reads for a managed window, gathered in a single round trip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapProperties {
    /// Dock, desktop or other, from `_NET_WM_WINDOW_TYPE`; decides the map route.
    pub kind: Kind,
    pub fullscreen: bool,
    /// `_NET_WM_STATE` carried both maximize axes before the map.
    pub maximized: bool,
    /// The window type is menu-like; never a fullscreen candidate.
    pub menu_like: bool,
    pub gtk_frame_extents_present: bool,
    pub material: (u8, u8),
    pub title: Option<String>,
}

/// Map-time facts of an override-redirect window, gathered in one batch by [`Props::window_facts`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WindowFacts {
    kind: Kind,
    explicit_fullscreen: bool,
    menu_like: bool,
    corner_radius: u32,
}

type FullscreenRecord = (fullscreen::Intent, (i32, i32));
type DockStrutRow = (Option<[i32; 4]>, u32, Option<[u32; 4]>);

/// The 32-bit values of a property reply, borrowed: a caller that only tests or scans them pays
/// no `Vec` allocation.
fn reply_u32_iter(reply: Option<&GetPropertyReply>) -> impl Iterator<Item = u32> + '_ {
    reply
        .and_then(|reply| reply.value32())
        .into_iter()
        .flatten()
}

/// The 32-bit values of a property reply; a missing or non-32-bit reply reads as empty.
fn reply_u32s(reply: Option<&GetPropertyReply>) -> Vec<u32> {
    reply_u32_iter(reply).collect()
}

/// Reservation from the `_NET_WM_STRUT_PARTIAL` and `_NET_WM_STRUT` values: the partial list wins
/// when it carries the four edges, else the legacy list.
fn strut_from_values(partial: &[u32], strut: &[u32]) -> Option<[i32; 4]> {
    let values = if partial.len() >= 4 { partial } else { strut };
    if values.len() < 4 || values[..4].iter().all(|value| *value == 0) {
        return None;
    }
    // A client-supplied u32 above i32::MAX would wrap negative with `as`; clamp instead.
    let edge = |value: u32| i32::try_from(value).unwrap_or(i32::MAX);
    Some([
        edge(values[0]),
        edge(values[1]),
        edge(values[2]),
        edge(values[3]),
    ])
}

/// One line per material change (not per frame): the window's `Mode` next to the words the client published.
/// No material writer reads `Mode`, so a maximized window's logged words are the client's own spec.
fn log_material_change(id: WindowId, mode: crate::model::Mode, material: (u8, u8), reason: &str) {
    flamewm_api::diag_eprintln!(
        "flamewm-wayland: window-material id={id} mode={mode:?} opacity={} blur={} source=x11 reason={reason}",
        material.0,
        material.1
    );
}

fn parse_window_material(values: &[u32]) -> (u8, u8) {
    match values {
        [opacity, blur] => ((*opacity).min(100) as u8, (*blur).min(100) as u8),
        _ => (100, 0),
    }
}

/// Whether `SetInputFocus` changes protocol state. The same target twice is a no-op; dropping it
/// avoids a second flush of the X connection on repeated focus requests.
fn focus_request_needed(last: Option<X11Window>, next: X11Window, explicit: bool) -> bool {
    explicit || last != Some(next)
}

/// Drops a latched X focus target when that XID is unmapped or destroyed. Without this the next
/// map and refocus of the same XID is mistaken for a duplicate and `SetInputFocus` is skipped.
fn focus_after_remove(last: Option<X11Window>, removed: X11Window) -> Option<X11Window> {
    if last == Some(removed) { None } else { last }
}

/// Drops the latch when canonical focus no longer names that X11 window. `focused_xid` is `None`
/// for a Wayland window or no focus at all, so returning to X11 must reassert `SetInputFocus`.
fn focus_after_non_x11(
    last: Option<X11Window>,
    focused_xid: Option<X11Window>,
) -> Option<X11Window> {
    if last.is_some() && focused_xid != last {
        None
    } else {
        last
    }
}

/// Per-XID progress through smithay's map/associate/unmap callbacks. `New` means no map has been
/// handled for this XID yet; `Associated` means the `wl_surface` has arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SurfaceLifecycle {
    New,
    Mapped,
    Associated,
}

/// Callback delivered for one X11 XID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SurfaceLifecycleEvent {
    Map,
    Associate,
    Remove,
}

/// Idempotent lifecycle step. `false` means the event is a duplicate or stale and calls no X or
/// compositor work; a completed unmap returns to `New` so a reused XID can map again.
fn lifecycle_transition(
    current: SurfaceLifecycle,
    event: SurfaceLifecycleEvent,
) -> (SurfaceLifecycle, bool) {
    use SurfaceLifecycle as S;
    use SurfaceLifecycleEvent as E;
    match (current, event) {
        (S::New, E::Map) => (S::Mapped, true),
        (S::Mapped, E::Associate) => (S::Associated, true),
        (S::Mapped | S::Associated, E::Remove) => (S::New, true),
        (S::Mapped | S::Associated, E::Map)
        | (S::Associated, E::Associate)
        | (S::New, E::Associate | E::Remove) => (current, false),
    }
}

/// First non-empty title from the `_NET_WM_NAME` then `WM_NAME` replies, in that precedence order.
/// Replies are raw bytes: X11 titles may be UTF-8 strings or legacy encoded single lines.
fn title_from_values(values: &[Vec<u8>]) -> Option<String> {
    values.iter().find_map(|value| {
        let text = String::from_utf8_lossy(value);
        let title = text.split('\0').next().unwrap_or("").trim();
        (!title.is_empty()).then(|| title.to_owned())
    })
}

/// Whether a `ConfigureRequest` would leave the X window geometry unchanged. Managed windows are
/// configured to the model rect, so a repeated request for an already-applied rect has no effect.
fn same_geometry(current: Rectangle<i32, Logical>, requested: Rectangle<i32, Logical>) -> bool {
    current.loc == requested.loc && current.size == requested.size
}

/// A size asked for in an X11 `ConfigureRequest`, as a layout extent. X sizes are 16-bit and a
/// zero extent is invalid, so anything outside `1..=65535` (a wrapped or hostile value) keeps the
/// window's current size instead of a wrapped negative or huge extent (the fallback is not clamped).
fn request_extent(asked: Option<u32>, current: i32) -> i32 {
    asked
        .and_then(|value| i32::try_from(value).ok())
        .filter(|value| (1..=i32::from(u16::MAX)).contains(value))
        .unwrap_or(current)
}

/// The geometry of a managed X11 window, in logical units. Smithay's `X11Surface::geometry()` and
/// `configure()` are logical (X pixels divided by the client scale; `configure` multiplies back on
/// the way out), so the model rect is the value to send and `XWayland` gets `logical * scale`. A
/// fullscreen client keeps the size it asked for (`asked`, already logical from its `ConfigureRequest`,
/// else its current size); the model rect only places it. `window_stretch` fills the output.
fn managed_x11_geometry(
    window: &X11Surface,
    managed: &crate::model::Managed,
    asked: (Option<u32>, Option<u32>),
) -> Rectangle<i32, Logical> {
    let current = window.geometry();
    managed_x11_target(
        managed.rect,
        managed.mode == crate::model::Mode::Fullscreen,
        asked,
        (current.size.w, current.size.h),
    )
}

/// The pure choice behind [`managed_x11_geometry`]: the model rect, with the size a fullscreen
/// client asked for (or kept) when it is fullscreen.
fn managed_x11_target(
    rect: Rect,
    fullscreen: bool,
    asked: (Option<u32>, Option<u32>),
    current: (i32, i32),
) -> Rectangle<i32, Logical> {
    let target =
        Rectangle::<i32, Logical>::new(Point::from((rect.x, rect.y)), Size::from((rect.w, rect.h)));
    if fullscreen {
        let size = (
            request_extent(asked.0, current.0),
            request_extent(asked.1, current.1),
        );
        if size.0 > 0 && size.1 > 0 {
            return Rectangle::<i32, Logical>::new(target.loc, Size::from(size));
        }
    }
    target
}

/// Whether a configure request repeats the rect the WM last sent for this XID. `geometry()` is the
/// buffer bbox minus frame extents with a zero origin, not the configured rect; comparing it with
/// the requested model rect never suppresses a repeat for a moved window. The cache is `FlameWM`'s
/// own record of the applied/pending configure state on pinned Smithay 0.7.
fn configure_is_noop(
    applied: Option<Rectangle<i32, Logical>>,
    requested: Rectangle<i32, Logical>,
) -> bool {
    applied.is_some_and(|rect| same_geometry(rect, requested))
}

/// Whether `Xwm::raise_window` will issue `ConfigureWindow` for this XID.
/// Smithay returns `Ok` without a request when the XID is already top of its
/// internal stack; `current_top` tracks that stack as the pass raises windows.
fn raise_sends_configure(current_top: Option<X11Window>, xid: X11Window) -> bool {
    current_top != Some(xid)
}

/// Indexed XID lookup; the fallback scan is only for sessions without a properties connection.
fn indexed_managed_id(
    index: &HashMap<X11Window, WindowId>,
    surface: &X11Surface,
) -> Option<WindowId> {
    index.get(&surface.window_id()).copied()
}

/// Drop an index entry only when it still names the window being forgotten. A late unmap of a
/// reused XID must not erase the newer window's entry.
fn forget_indexed_id(
    index: &mut HashMap<X11Window, WindowId>,
    xid: X11Window,
    id: WindowId,
) -> bool {
    if index.get(&xid) == Some(&id) {
        index.remove(&xid);
        true
    } else {
        false
    }
}

/// X11 window the compositor draws without managing.
pub struct Unmanaged {
    pub surface: X11Surface,
    /// Window role; only Dock properties reserve space, refreshed on property events and boundaries.
    pub kind: Kind,
    /// Drawn beneath managed windows (desktop background) instead of above them.
    pub below: bool,
    pub strut: Option<[i32; 4]>,
    /// Published `_FLAMEWM_DOCK_CORNER_RADIUS` (device px) of a Dock or translucent popup; zero when unset.
    pub corner_radius: u32,
    /// Floating taskbar band (window px `x, y, w, h`) a Dock published; `None` for a whole-window dock.
    /// The compositor clips the dock surface and its backdrop to this rect, and strip pointers
    /// reach the bar through the surface's input region.
    pub dock_band: Option<[u32; 4]>,
    /// Output rect an override-redirect fullscreen game covers (G02/G03). `None` for every other
    /// entry. The X window cannot be moved by smithay (it rejects `configure` on override-redirect
    /// windows), so this compositor-side rect is where it is drawn and hit-tested, scaled from its
    /// own size by [`Unmanaged::placed_stretch`].
    pub placed: Option<Rect>,
    /// `(client probe, output rect)` of the last fullscreen evaluation that read X properties. A
    /// placed window whose probe and output are unchanged skips the property round trip.
    pub placement_key: Option<(Rect, Rect)>,
    /// `XWayland` client scale in effect at the last sync (`State::xwayland_scale`). Only the dock
    /// band uses it: that rect comes from a raw X property in native pixels. The window geometry is
    /// already logical.
    pub x_scale: Scale,
}

/// Logical rect of an X11 rect given in native pixels at `scale` (origin and size alike). The rule
/// lives in `flamewm_space`; this only carries smithay's rect type across it.
fn x11_to_logical(rect: Rectangle<i32, Logical>, scale: Scale) -> Rectangle<i32, Logical> {
    let logical = scale.rect_from_x11(PxRect::new(
        rect.loc.x,
        rect.loc.y,
        rect.size.w,
        rect.size.h,
    ));
    Rectangle::new(
        (logical.x.value, logical.y.value).into(),
        (logical.w.value, logical.h.value).into(),
    )
}

/// An X window's client rect in logical root coordinates. `geometry()` is already logical (Smithay
/// divides `XWayland`'s native pixels by the client scale), so this only changes the type.
fn x11_logical_probe(window: &X11Surface) -> Rect {
    let geometry = window.geometry();
    Rect::new(
        geometry.loc.x,
        geometry.loc.y,
        geometry.size.w,
        geometry.size.h,
    )
}

#[cfg(test)]
mod x11_scale_tests {
    use super::*;

    fn at(factor: f64) -> Scale {
        Scale::new(factor).expect("test factor is valid")
    }

    /// Native X pixels of a logical rect at `scale`, the inverse of `x11_to_logical`. The WM no
    /// longer converts managed geometry this way (Smithay does), so only these tests need it.
    fn logical_to_x11(rect: Rectangle<i32, Logical>, scale: Scale) -> Rectangle<i32, Logical> {
        let native = scale.rect_to_x11(PxRect::new(
            rect.loc.x,
            rect.loc.y,
            rect.size.w,
            rect.size.h,
        ));
        Rectangle::new(
            (native.x.value, native.y.value).into(),
            (native.w.value, native.h.value).into(),
        )
    }

    #[test]
    fn managed_target_is_the_model_rect_in_logical_units() {
        // A tiled window at 125%: the target is the model rect itself, never multiplied by the scale.
        let rect = Rect::new(100, 48, 1536, 864);
        let target = managed_x11_target(rect, false, (Some(4000), Some(3000)), (1536, 864));
        assert_eq!(target, Rectangle::new((100, 48).into(), (1536, 864).into()));
        assert_eq!(
            logical_to_x11(target, at(1.25)),
            Rectangle::new((125, 60).into(), (1920, 1080).into()),
        );
    }

    #[test]
    fn fullscreen_keeps_the_logical_size_it_asked_for() {
        // A 1920x1080 game at 125% asks for logical 1536x864, which Smithay already divided.
        let rect = Rect::new(0, 0, 1536, 864);
        let kept = managed_x11_target(rect, true, (Some(1536), Some(864)), (1200, 700));
        assert_eq!(kept, Rectangle::new((0, 0).into(), (1536, 864).into()));
        // No request and no usable size: the model rect stands.
        let model = managed_x11_target(rect, true, (None, None), (0, 0));
        assert_eq!(model, Rectangle::new((0, 0).into(), (1536, 864).into()));
    }

    #[test]
    fn native_origin_and_size_divide_by_the_client_scale() {
        // The taskbar of a 1920x1080 output at 125%: native y 1025, 55 px tall -> logical y 820, 44 tall.
        let native = Rectangle::new((0, 1025).into(), (1920, 55).into());
        let logical = x11_to_logical(native, at(1.25));
        assert_eq!(logical, Rectangle::new((0, 820).into(), (1536, 44).into()));
    }

    #[test]
    fn second_output_at_100_percent_maps_into_the_125_percent_x_root() {
        // eDP 1536x864 logical at x 0; HDMI 1360x768 logical at x 1536, X root at 125%.
        // HDMI's native origin is 1920 (no gap), and its taskbar row is 44 logical px at y 724.
        let hdmi = Rectangle::new((1536, 0).into(), (1360, 768).into());
        assert_eq!(
            logical_to_x11(hdmi, at(1.25)),
            Rectangle::new((1920, 0).into(), (1700, 960).into()),
        );
        let bar = Rectangle::new((1536, 724).into(), (1360, 44).into());
        let native = logical_to_x11(bar, at(1.25));
        assert_eq!(
            native,
            Rectangle::new((1920, 905).into(), (1700, 55).into())
        );
        assert_eq!(x11_to_logical(native, at(1.25)), bar);
    }

    #[test]
    fn native_round_trips_at_150_and_200_percent() {
        // 1920x1080 at 150%: a 75 px native taskbar at y 1005 is 50 logical px at y 670.
        let native = Rectangle::new((0, 1005).into(), (1920, 75).into());
        assert_eq!(
            x11_to_logical(native, at(1.5)),
            Rectangle::new((0, 670).into(), (1280, 50).into()),
        );
        // 1920x1080 at 200%: the same bar is 110 native px at y 2010 and 55 logical at y 1005.
        let bar = Rectangle::new((0, 1005).into(), (960, 55).into());
        assert_eq!(
            logical_to_x11(bar, at(2.0)),
            Rectangle::new((0, 2010).into(), (1920, 110).into()),
        );
    }

    #[test]
    fn dock_band_is_drawn_at_the_output_to_client_scale_ratio() {
        // Output and X root both at 125%: the band (X px) is already in device pixels.
        assert_eq!(
            crate::render::dock_band_physical([0, 1025, 1920, 55], 1.25 / 1.25),
            [0, 1025, 1920, 55],
        );
        // The 100% HDMI under a 125% root draws each X px at 0.8 device px.
        assert_eq!(
            crate::render::dock_band_physical([0, 1025, 1920, 55], 1.0 / 1.25),
            [0, 820, 1536, 44],
        );
        // A 100% output under a 200% root (the largest scale of a mixed set) halves the band.
        assert_eq!(
            crate::render::dock_band_physical([0, 2010, 3840, 110], 1.0 / 2.0),
            [0, 1005, 1920, 55],
        );
    }

    #[test]
    fn unit_scale_keeps_the_rect() {
        let native = Rectangle::new((12, 34).into(), (56, 78).into());
        assert_eq!(x11_to_logical(native, Scale::UNIT), native);
        assert_eq!(logical_to_x11(native, Scale::UNIT), native);
    }

    #[test]
    fn logical_work_area_maps_to_native_pixels_at_125_percent() {
        // 1536x864 logical eDP, 44 px taskbar reserved: the X maximize target is 1920x1025.
        let work = Rectangle::new((0, 0).into(), (1536, 820).into());
        assert_eq!(
            logical_to_x11(work, at(1.25)),
            Rectangle::new((0, 0).into(), (1920, 1025).into())
        );
    }

    #[test]
    fn logical_to_x11_inverts_x11_to_logical_on_the_taskbar_row() {
        // Second-output origin (x 1536), a 44 px strip at y 820, and two more rects: round trip.
        for factor in [1.25, 1.5, 2.0] {
            let scale = at(factor);
            for rect in [
                Rectangle::new((1536, 820).into(), (1360, 44).into()),
                Rectangle::new((0, 0).into(), (1536, 864).into()),
                Rectangle::new((960, 540).into(), (480, 270).into()),
            ] {
                assert_eq!(x11_to_logical(logical_to_x11(rect, scale), scale), rect);
            }
        }
    }
}

/// Whether an override-redirect placement must re-read its X properties. A placed window whose
/// probe and output rect match the last evaluation keeps its placement without a round trip.
fn placement_reread_needed(
    last: Option<(Rect, Rect)>,
    probe: Rect,
    output: Rect,
    placed: bool,
) -> bool {
    !(placed && last == Some((probe, output)))
}

impl Unmanaged {
    /// Where this entry is drawn and hit-tested, logical root coordinates: the placed output rect
    /// for a fullscreen override-redirect window, else the window's geometry. Smithay already
    /// converted `XWayland`'s native pixels to logical, so no client-scale division happens here.
    #[must_use]
    pub fn placed_geometry(&self) -> Rectangle<i32, Logical> {
        match self.placed {
            Some(rect) => Rectangle::new((rect.x, rect.y).into(), (rect.w, rect.h).into()),
            None => self.surface.geometry(),
        }
    }

    /// Per-axis stretch from the client's own size to the placed rect; `None` when not placed or
    /// when the client already fills it. Both sides are logical (a 1920x1080 game at 125% reads as
    /// 1536x864 and fills a 1536x864 output with no stretch). Applied once: render and pointer
    /// inverse share it.
    #[must_use]
    pub fn placed_stretch(&self) -> Option<(f64, f64)> {
        let rect = self.placed?;
        let geometry = self.surface.geometry();
        crate::fullscreen_stretch::stretch((geometry.size.w, geometry.size.h), (rect.w, rect.h))
    }

    /// The rect this entry is shown in, logical root coordinates. A floating Dock shows only its bar
    /// (`dock_band`): the strip around it is transparent and carries no backdrop.
    #[must_use]
    pub fn visible_rect(&self) -> Rectangle<i32, Logical> {
        let geometry = self.placed_geometry();
        match self.dock_band {
            // The band is read from the client's X property in native pixels, so it converts here.
            Some([x, y, w, h]) if self.kind == Kind::Dock => {
                let band = x11_to_logical(
                    Rectangle::new(
                        (
                            i32::try_from(x).unwrap_or(i32::MAX),
                            i32::try_from(y).unwrap_or(i32::MAX),
                        )
                            .into(),
                        (
                            i32::try_from(w).unwrap_or(i32::MAX),
                            i32::try_from(h).unwrap_or(i32::MAX),
                        )
                            .into(),
                    ),
                    self.x_scale,
                );
                Rectangle::new(
                    (
                        geometry.loc.x.saturating_add(band.loc.x),
                        geometry.loc.y.saturating_add(band.loc.y),
                    )
                        .into(),
                    band.size,
                )
            }
            _ => geometry,
        }
    }
}

/// Replaces one cached Dock reservation and reports whether layout inputs changed.
fn replace_strut(cached: &mut Option<[i32; 4]>, current: Option<[i32; 4]>) -> bool {
    if *cached == current {
        return false;
    }
    *cached = current;
    true
}

/// Whether a property event can affect a Dock's reserved work area.
fn is_strut_property(atom: Atom, strut: Atom, strut_partial: Atom) -> bool {
    atom == strut || atom == strut_partial
}

/// Maximum X11 property events consumed by one level-triggered watcher callback.
const STRUT_EVENT_BUDGET: usize = 256;

/// Whether the watcher has reached its per-callback event budget.
fn drain_budget_done(drained: usize) -> bool {
    drained >= STRUT_EVENT_BUDGET
}

/// Maximum number of `XWayland` start attempts in one session.
///
/// Smithay's `XWayland` calloop source disables itself after `Ready` or `Error`, so the compositor
/// never starts a second X server after a failure. Keeping the bound here makes it testable
/// without launching a display.
pub(crate) const XWAYLAND_START_LIMIT: u32 = 1;

/// Pure decision when the `XWayland` binary is missing, crashes, or exits before the WM serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct XwaylandFailureDecision {
    /// Keep serving Wayland clients; X11 clients are simply absent.
    pub(crate) continue_wayland_only: bool,
    /// Emit the single `stage=xwayland status=fail` record for this session.
    pub(crate) report_failure: bool,
    /// Whether another `XWayland` start is allowed; bounded by `XWAYLAND_START_LIMIT`.
    pub(crate) restart: bool,
}

/// Decide how a Wayland session handles an `XWayland` failure. Pure: no I/O and no shared state.
///
/// `attempts` counts start attempts already made, including the one that just failed; `reported`
/// is true once this session has emitted its one `XWayland` failure record. X11 is optional, so the
/// session stays Wayland-only, a failure is reported at most once, and a missing or crashing binary
/// can never restart-loop past the start limit.
pub(crate) fn xwayland_failure_decision(attempts: u32, reported: bool) -> XwaylandFailureDecision {
    XwaylandFailureDecision {
        continue_wayland_only: true,
        report_failure: !reported,
        restart: attempts.saturating_add(1) <= XWAYLAND_START_LIMIT,
    }
}

/// How long the X11 WM setup may take before X11 is reported unavailable. A slow start has been measured at
/// 27 s on a thrashing machine (see `CONTENT_DEADLINE_MS` in `main.rs`), so the bound clears that with margin.
const X11_SETUP_DEADLINE: Duration = Duration::from_secs(30);

/// What the off-loop X11 setup hands back to the compositor loop.
struct X11SetupOutput {
    wm: PreparedX11Wm,
    /// `None` when the property connection failed; the session then runs without Dock properties.
    props: Option<Props>,
    xdnd: Option<crate::xdnd_bridge::XdndBridge>,
    /// Diagnostic lines, printed on the loop in the order the inline setup printed them.
    diagnostics: Vec<String>,
}

// The helper thread sends this back to the loop, so it must be `Send`. A compile error here means a field broke the bound.
const _: fn() = || {
    fn assert_send<T: Send>() {}
    assert_send::<X11SetupOutput>();
};

/// Every socket the off-loop setup has open. The loop keeps duplicates, so a give-up can shut them down even
/// while the helper thread is blocked in a reply wait: that ends the connections, and the X server then drops
/// the `WM_S0` and `_NET_WM_CM_S0` claims those connections hold.
#[derive(Default)]
struct SetupSockets {
    streams: Vec<UnixStream>,
    /// Set by the loop when it gives up. A helper that opens a socket after this bails out instead of claiming.
    abandoned: bool,
}

fn lock_sockets(sockets: &Mutex<SetupSockets>) -> MutexGuard<'_, SetupSockets> {
    sockets.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keeps `stream` for a later cut. Fails once the loop gave up, so the helper stops before it claims anything.
fn hold_socket(sockets: &Mutex<SetupSockets>, stream: UnixStream) -> Result<(), String> {
    let mut held = lock_sockets(sockets);
    if held.abandoned {
        return Err("X11 setup was abandoned by the compositor loop".to_owned());
    }
    held.streams.push(stream);
    Ok(())
}

/// Drops the loop's duplicates after the setup settled. The connections then close with their owners.
fn release_sockets(sockets: &Mutex<SetupSockets>) {
    lock_sockets(sockets).streams.clear();
}

/// The loop gives up: shuts every held socket down, which unblocks the helper and releases its claims.
fn give_up_sockets(sockets: &Mutex<SetupSockets>) {
    let mut held = lock_sockets(sockets);
    held.abandoned = true;
    for stream in &held.streams {
        let _ = stream.shutdown(Shutdown::Both);
    }
    held.streams.clear();
}

/// Debug delay before the X11 setup, read from `FLAMEWM_XWAYLAND_SETUP_DELAY_MS`. It exercises the loop-side
/// deadline without a slow machine. Release builds ignore it.
fn x11_setup_debug_delay() -> Option<Duration> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var("FLAMEWM_XWAYLAND_SETUP_DELAY_MS")
        .ok()?
        .parse::<u64>()
        .ok()
        .map(Duration::from_millis)
}

/// The blocking X11 setup, run on a helper thread: the WM handshake, then the property connection.
///
/// The property socket is registered in `sockets` before its first claim, so a give-up on the loop reaches it.
fn run_x11_setup(
    x11_socket: UnixStream,
    display: u32,
    sockets: &Mutex<SetupSockets>,
) -> Result<X11SetupOutput, String> {
    if let Some(delay) = x11_setup_debug_delay() {
        std::thread::sleep(delay);
    }
    let wm = X11Wm::prepare(x11_socket).map_err(|error| error.to_string())?;
    let mut diagnostics = Vec::new();
    let props = match Props::connect(display) {
        Ok(mut props) => {
            let property_socket = props
                .socket()
                .map_err(|error| format!("X11 property socket could not be duplicated: {error}"))?;
            hold_socket(sockets, property_socket)?;
            match props.claim_compositor() {
                Ok(claim) => {
                    diagnostics.push(format!(
                        "flamewm-wayland: {}",
                        compositor_claim_message(claim)
                    ));
                }
                Err(error) => diagnostics.push(format!(
                    "flamewm-wayland: XWayland compositor selection unavailable: {error}"
                )),
            }
            if let Err(error) = props.publish_backdrop() {
                diagnostics.push(format!(
                    "flamewm-wayland: cannot publish compositor backdrop: {error}"
                ));
            }
            Some(props)
        }
        Err(error) => {
            diagnostics.push(format!(
                "flamewm-wayland: X11 property connection failed: {error}; docks unavailable"
            ));
            None
        }
    };
    let xdnd = match crate::xdnd_bridge::XdndBridge::connect(display) {
        Ok(bridge) => {
            let socket = bridge
                .socket()
                .map_err(|error| format!("XDND socket could not be duplicated: {error}"))?;
            hold_socket(sockets, socket)?;
            Some(bridge)
        }
        Err(error) => {
            diagnostics.push(format!("flamewm-wayland: XDND bridge unavailable: {error}"));
            None
        }
    };
    Ok(X11SetupOutput {
        wm,
        props,
        xdnd,
        diagnostics,
    })
}

/// Spawns `XWayland` and returns the source to insert into the loop. `Ready` starts the WM.
pub fn spawn_xwayland(
    dh: &smithay::reexports::wayland_server::DisplayHandle,
    handle: &LoopHandle<'static, State>,
) -> Result<smithay::reexports::wayland_server::Client, Box<dyn Error>> {
    let (xwayland, client) = XWayland::spawn(
        dh,
        None,
        std::iter::empty::<(String, String)>(),
        true,
        std::process::Stdio::null(),
        std::process::Stdio::inherit(),
        |_| (),
    )?;
    let wm_client = client.clone();
    handle.insert_source(xwayland, move |event, (), state| {
        let _span = crate::profile::xwayland();
        match event {
            XWaylandEvent::Ready {
                x11_socket,
                display_number,
            } => {
                // KWin-style: XWayland runs at the output scale, so X pixels are device pixels and the
                // X root is physical-sized. Re-send the output so the client sees the scaled logical size.
                state.xwayland_client = Some(wm_client.clone());
                state.sync_xwayland_client_scale();
                // XWayland is a child of the boosted compositor, but its early threads were created before
                // any boost could reach them. Raise them so input and paint run at the compositor's nice.
                for pid in flamewm_integrations_linux::realtime::child_pids_named("Xwayland") {
                    flamewm_integrations_linux::realtime::boost_process_threads(pid);
                }
                state.start_x11_setup(x11_socket, display_number, wm_client.clone());
            }
            XWaylandEvent::Error => state.xwayland_unavailable("XWayland exited before ready"),
        }
    })?;
    Ok(client)
}

/// Every input `State::window_fit` reads, so a memo hit is exactly the value a recompute would give:
/// the fullscreen flag, the drawn surface size, the managed rect and the `fullscreenScaling` policy.
#[derive(Clone, Copy, PartialEq)]
struct FitKey {
    fullscreen: bool,
    drawn: Option<(i32, i32)>,
    rect: (i32, i32, i32, i32),
    scaling: flamewm_api::settings::FullscreenScaling,
    /// The scale of the window's output: the integer policy is taken in its physical pixels.
    output_scale: f64,
}

#[derive(Clone, Copy)]
struct FitEntry {
    key: FitKey,
    fit: Option<crate::presentation::FullscreenFit>,
}

/// Guard on the memo size. Entries are replaced in place when a window's inputs change, so the cap only
/// matters for windows that close and are never looked up again.
const FIT_MEMO_LIMIT: usize = 256;

thread_local! {
    /// Last `window_fit` result per window. The compositor runs on one thread, so this needs no lock.
    static FIT_MEMO: std::cell::RefCell<std::collections::HashMap<crate::model::WindowId, FitEntry>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

impl State {
    /// Runs the X11 WM setup on a helper thread so the compositor loop keeps dispatching Wayland. `XWayland`
    /// answers the setup's X replies only while that dispatch runs, so a blocking setup on the loop stalls it.
    ///
    /// The loop side has a deadline. The first of {result, deadline} settles the start; a late result is dropped.
    /// On the deadline the loop shuts down every socket the helper holds, so a hung helper unblocks and the
    /// `WM_S0` and `_NET_WM_CM_S0` claims go with its connections. Only the helper's own stack can keep a
    /// blocked call alive, and that call then fails on the dead socket.
    fn start_x11_setup(&mut self, x11_socket: UnixStream, display: u32, client: Client) {
        let started = Instant::now();
        let settled = std::rc::Rc::new(std::cell::Cell::new(false));
        let (sender, receiver) = channel::channel::<Result<X11SetupOutput, String>>();
        // The loop's duplicate of the WM socket: the cut for a give-up while `prepare` is blocked.
        let wm_cut = match x11_socket.try_clone() {
            Ok(cut) => cut,
            Err(error) => {
                self.xwayland_unavailable(format!(
                    "X11 setup socket could not be duplicated: {error}"
                ));
                return;
            }
        };
        let sockets = Arc::new(Mutex::new(SetupSockets {
            streams: vec![wm_cut],
            abandoned: false,
        }));

        let helper_sockets = Arc::clone(&sockets);
        let spawned = std::thread::Builder::new()
            .name("flamewm-xwayland-setup".to_owned())
            .spawn(move || {
                // A send error means the loop already settled the start; the setup is then dropped here.
                let _ = sender.send(run_x11_setup(x11_socket, display, &helper_sockets));
            });
        if let Err(error) = spawned {
            release_sockets(&sockets);
            self.xwayland_unavailable(format!("X11 setup thread could not start: {error}"));
            return;
        }

        let result_settled = std::rc::Rc::clone(&settled);
        let result_sockets = Arc::clone(&sockets);
        let registered = self
            .loop_handle
            .insert_source(receiver, move |event, (), state| match event {
                channel::Event::Msg(result) => {
                    // A settled setup has nothing left to cut, so the duplicates go whether or not the result is used.
                    release_sockets(&result_sockets);
                    if !result_settled.replace(true) {
                        state.finish_x11_setup(result, display, client.clone(), started);
                    }
                }
                channel::Event::Closed => {
                    release_sockets(&result_sockets);
                    if !result_settled.replace(true) {
                        state.xwayland_unavailable("X11 setup thread exited without a result");
                    }
                }
            });
        if registered.is_err() {
            settled.set(true);
            give_up_sockets(&sockets);
            self.xwayland_unavailable("X11 setup result channel could not be registered");
            return;
        }

        let deadline_settled = std::rc::Rc::clone(&settled);
        let deadline_sockets = Arc::clone(&sockets);
        let deadline = self.loop_handle.insert_source(
            Timer::from_duration(X11_SETUP_DEADLINE),
            move |_, (), state| {
                if !deadline_settled.replace(true) {
                    give_up_sockets(&deadline_sockets);
                    state.xwayland_unavailable(format!(
                        "X11 setup did not finish within {} s",
                        X11_SETUP_DEADLINE.as_secs()
                    ));
                }
                TimeoutAction::Drop
            },
        );
        if deadline.is_err() {
            settled.set(true);
            give_up_sockets(&sockets);
            self.xwayland_unavailable("X11 setup deadline could not be registered");
        }
    }

    /// Attaches the off-loop setup result and finishes the start on the loop thread.
    fn finish_x11_setup(
        &mut self,
        result: Result<X11SetupOutput, String>,
        display: u32,
        client: Client,
        started: Instant,
    ) {
        let output = match result {
            Ok(output) => output,
            Err(error) => {
                self.xwayland_unavailable(error);
                return;
            }
        };
        for line in &output.diagnostics {
            flamewm_api::diag_eprintln!("{line}");
        }
        match X11Wm::attach(output.wm, self.loop_handle.clone(), client) {
            Ok(wm) => {
                // Same clock as the startup stage lines (`t=`), so the checker can take spawn-to-ready deltas.
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: X11 WM setup took {} ms off-loop; XWayland ready at t={}ms",
                    started.elapsed().as_millis(),
                    crate::startup_diag::elapsed_ms()
                );
                self.xwayland_ready(wm, display, output.props);
                if let Some(bridge) = output.xdnd {
                    self.attach_xdnd_bridge(bridge);
                }
            }
            Err(error) => self.xwayland_unavailable(error),
        }
    }

    /// X11 is optional: one failure record, an explicit autostart skip, and a session that keeps
    /// serving Wayland clients. Autostart lives in `xwayland_ready`, which can never run after this,
    /// and the content deadline watches `desktop_pending` (`xwm` absent + autostart present), so
    /// clearing the list is what actually keeps a crash from killing the VT.
    fn xwayland_unavailable(&mut self, cause: impl std::fmt::Display) {
        // One pure decision for every failure cause: report once, keep the Wayland-only session,
        // and never restart XWayland once the start budget is spent.
        let decision = xwayland_failure_decision(XWAYLAND_START_LIMIT, false);
        debug_assert!(
            !decision.restart,
            "XWayland is not respawned after a failure"
        );
        if decision.report_failure {
            crate::stage_line(
                crate::Stage::Xwayland,
                crate::StageStatus::Fail,
                &crate::xwayland_unavailable_detail(&cause),
            );
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: X11 support unavailable ({cause}); continuing without X11 clients"
            );
        }
        if decision.continue_wayland_only {
            self.autostart.clear();
        }
    }

    /// The resize grid an X11 client declared (`WM_NORMAL_HINTS` base and increments) in the logical
    /// units the model uses. `None` for every other window, and for one that set no increment.
    pub(crate) fn client_resize_grid(&self, id: WindowId) -> Option<ResizeGrid> {
        let ((base_x, base_y), inc) = self.x11_window(id)?.resize_grid()?;
        Some(ResizeGrid {
            base: (base_x, base_y),
            inc,
            scale: self.xwayland_scale().get(),
        })
    }

    /// Grants a floating managed X11 client's own size request, as `KWin` does: the model takes the
    /// size asked for (on its grid, within its limits) and the window is configured to it. Refusing
    /// it re-sends the old size, so a client that sizes itself (qmmp's grip calls `resize()`) bounces
    /// on every motion. Position stays with the model. Returns `false` when the request does not
    /// apply, and then the caller answers with the model geometry, as before.
    fn grant_x11_size_request(&mut self, id: WindowId, asked: (Option<u32>, Option<u32>)) -> bool {
        let Some(managed) = self.model.get(id).cloned() else {
            return false;
        };
        let grabbed = matches!(
            self.grab,
            Some(Grab::Move { id: held, .. } | Grab::Resize { id: held, .. }) if held == id
        );
        if managed.mode != crate::model::Mode::Normal || grabbed || asked == (None, None) {
            return false;
        }
        // `asked` comes from a ConfigureRequest, which Smithay already divided by the client scale.
        let asked_rect = Rect::new(
            managed.rect.x,
            managed.rect.y,
            request_extent(asked.0, managed.rect.w),
            request_extent(asked.1, managed.rect.h),
        );
        // Bottom-right anchors the origin: the grant moves the far edges only.
        let granted = self.limit_resize(
            id,
            Edge {
                left: false,
                right: true,
                top: false,
                bottom: true,
            },
            managed.rect,
            asked_rect,
        );
        if granted.w == managed.rect.w && granted.h == managed.rect.h {
            return false;
        }
        self.model.set_rect(id, granted);
        self.apply_geometry(id);
        self.request_paint();
        true
    }

    pub fn x11_window(&self, id: WindowId) -> Option<&X11Surface> {
        // `x11` is kept sorted by id: entries are appended with the monotonic `alloc_id` and
        // removals preserve order, so a binary search beats the linear scan used per commit.
        self.x11
            .binary_search_by_key(&id, |(wid, _)| *wid)
            .ok()
            .map(|index| &self.x11[index].1)
    }

    /// The stretch a fullscreen X11 window needs: its client size (the mode the game set) against
    /// the output rect it is shown in. `None` for every other window, and for a client that already
    /// fills the output, so ordinary windows keep the exact 1:1 path.
    pub fn window_stretch(&self, id: WindowId) -> Option<(f64, f64)> {
        self.window_fit(id).map(|fit| fit.stretch)
    }

    /// Scale of the output a managed window sits on. The primary's scale when the window has no
    /// surface or its output has no recorded scale.
    fn window_output_scale(&self, id: WindowId) -> f64 {
        let name = self
            .window_wl_surface(id)
            .map(|surface| self.output_name_of(&surface));
        crate::output_layout::scale_for_output(
            &self.output_scales,
            name.as_deref(),
            self.output_scale(),
        )
    }

    /// The fullscreen fit of a managed window under the `fullscreenScaling` setting (`None` for every
    /// window that keeps the 1:1 path). Render, pointer, scene and capture all read this one value.
    pub fn window_fit(&self, id: WindowId) -> Option<crate::presentation::FullscreenFit> {
        let managed = self.model.get(id)?;
        // Only a fullscreen window can be fitted: `fullscreen_fit_scaled` answers `None` for every
        // other mode. Ordinary windows return here, before the drawn-size, output-scale and memo
        // lookups that every drag motion would otherwise pay for.
        if managed.mode != crate::model::Mode::Fullscreen {
            return None;
        }
        let drawn = self.drawn_surface_size_of(id);
        let r = managed.rect;
        let key = FitKey {
            fullscreen: managed.mode == crate::model::Mode::Fullscreen,
            drawn,
            rect: (r.x, r.y, r.w, r.h),
            scaling: self.fullscreen_scaling,
            output_scale: self.window_output_scale(id),
        };
        let hit = FIT_MEMO.with(|memo| {
            memo.borrow()
                .get(&id)
                .filter(|entry| entry.key == key)
                .map(|entry| entry.fit)
        });
        if let Some(fit) = hit {
            return fit;
        }
        let fit = crate::fullscreen_stretch::fullscreen_fit_scaled(
            key.fullscreen,
            drawn,
            (
                f64::from(r.x),
                f64::from(r.y),
                f64::from(r.w),
                f64::from(r.h),
            ),
            crate::fullscreen_stretch::aspect_policy(key.scaling),
            key.output_scale,
        );
        FIT_MEMO.with(|memo| {
            let mut memo = memo.borrow_mut();
            if memo.len() >= FIT_MEMO_LIMIT && !memo.contains_key(&id) {
                memo.clear();
            }
            memo.insert(id, FitEntry { key, fit });
        });
        fit
    }

    /// The size smithay draws for a managed window (`render::drawn_surface_size` of its surface). A
    /// toplevel's surface is borrowed in place; only the X11 path, whose accessor returns an owned
    /// surface, clones. Same surface choice as `window_wl_surface`: toplevel first, then X11.
    fn drawn_surface_size_of(&self, id: WindowId) -> Option<(i32, i32)> {
        if let Some(top) = self.toplevel(id) {
            crate::render::drawn_surface_size(top.wl_surface())
        } else {
            let surface = self.x11_window(id)?.wl_surface()?;
            crate::render::drawn_surface_size(&surface)
        }
    }

    /// Canonical placement of a fitted fullscreen X11 window (G06). `Some` exactly when `window_fit` is
    /// `Some`. The origin is the fit rect's (the output rect for stretch, centred for fit and integer);
    /// a letterboxed client is bounded to its own size so the bars are not its input.
    pub fn window_placement(&self, id: WindowId) -> Option<crate::presentation::Placement> {
        let fit = self.window_fit(id)?;
        let bounds = if fit.letterboxed {
            let drawn = self
                .window_wl_surface(id)
                .and_then(|surface| crate::render::drawn_surface_size(&surface))?;
            Some(crate::presentation::Size::new(
                f64::from(drawn.0),
                f64::from(drawn.1),
            ))
        } else {
            None
        };
        crate::presentation::Placement::new(
            crate::presentation::Point::new(fit.rect.loc.x, fit.rect.loc.y),
            fit.stretch,
            bounds,
        )
        .ok()
    }

    /// Global origin of a managed window's surface (0,0): the fit origin when the window is fitted,
    /// else the rect's top-left, minus the declared xdg window-geometry offset (a client-side shadow
    /// is drawn outside the geometry the model rect names). Pointer focus and client mapping both
    /// start from this origin.
    pub fn client_origin(&self, id: WindowId) -> Option<(f64, f64)> {
        let (x, y) = if let Some(placement) = self.window_placement(id) {
            let origin = placement.origin();
            (origin.x, origin.y)
        } else {
            let rect = self.model.get(id)?.rect;
            (f64::from(rect.x), f64::from(rect.y))
        };
        let Some(surface) = self.window_wl_surface(id) else {
            return Some((x, y));
        };
        let (gx, gy) = crate::handlers::xdg_window_geometry_offset(&surface);
        let (sx, sy) = self.window_stretch(id).unwrap_or((1.0, 1.0));
        Some((x - f64::from(gx) * sx, y - f64::from(gy) * sy))
    }

    /// False only for a point in a letterbox bar of a fitted window. Every 1:1 window returns true.
    pub fn on_client_area(&self, id: WindowId, location: (f64, f64)) -> bool {
        self.window_placement(id).is_none_or(|placement| {
            placement.contains_global(crate::presentation::Point::new(location.0, location.1))
        })
    }

    /// Letterbox bars of a fitted fullscreen window, as integer logical rects, for render to paint
    /// solid black. Empty for every window that is not letterboxed. Written into a caller-owned
    /// buffer, which is cleared first: per-frame callers keep one buffer and avoid the allocation
    /// in the steady state.
    pub fn window_letterbox_bars_into(&self, id: WindowId, out: &mut Vec<(i32, i32, i32, i32)>) {
        out.clear();
        let Some(fit) = self.window_fit(id) else {
            return;
        };
        if !fit.letterboxed {
            return;
        }
        let Some(rect) = self.model.get(id).map(|managed| managed.rect) else {
            return;
        };
        let loc = fit.rect.loc;
        let size = fit.rect.size;
        crate::fullscreen_stretch::letterbox_bars_into(
            (rect.x, rect.y, rect.w, rect.h),
            (loc.x, loc.y, size.w, size.h),
            out,
        );
    }

    /// The canonical presentation of a stretched window on `output` (G06, hunk 5): the committed
    /// surface state (buffer, viewport, subsurface offset) combined with `window_placement`. `None`
    /// exactly when `window_placement` is `None`, so every 1:1 window keeps its existing path.
    pub fn window_presentation(
        &self,
        id: WindowId,
        output: &crate::presentation::OutputSpec,
    ) -> Option<crate::presentation::Presentation> {
        let placement = self.window_placement(id)?;
        let surface = self.window_wl_surface(id)?;
        let commit = smithay::wayland::compositor::with_states(&surface, |states| {
            let data = states
                .data_map
                .get::<smithay::backend::renderer::utils::RendererSurfaceStateUserData>()?;
            let renderer_state = data.lock().ok()?;
            Self::commit_from_renderer_state(&renderer_state)
        })?;
        crate::presentation::Presentation::build(&commit, &placement, output).ok()
    }

    /// Plain committed values from smithay's renderer state. Smithay has already resolved the
    /// viewport: `view.src` and `view.dst` are what it draws, so `Presentation` reproduces its
    /// viewport exactly. X11 surfaces have client scale 1.0.
    fn commit_from_renderer_state(
        state: &smithay::backend::renderer::utils::RendererSurfaceState,
    ) -> Option<crate::presentation::SurfaceCommit> {
        use crate::presentation::{ClientUnits, Point, Rect, Size, SurfaceCommit, SurfaceLogical};
        let px = state.buffer_dimensions_px()?;
        let view = state.view()?;
        let src = view.src;
        Some(SurfaceCommit {
            buffer_px: (px.w, px.h),
            buffer_scale: state.buffer_scale(),
            buffer_transform: state.buffer_transform(),
            viewport_src: Some(Rect {
                loc: Point::<SurfaceLogical>::new(src.loc.x, src.loc.y),
                size: Size::<SurfaceLogical>::new(src.size.w, src.size.h),
            }),
            viewport_dst: Some(Size::<ClientUnits>::new(
                f64::from(view.dst.w),
                f64::from(view.dst.h),
            )),
            client_scale: 1.0,
            subsurface_offset: Point::<ClientUnits>::new(
                f64::from(view.offset.x),
                f64::from(view.offset.y),
            ),
        })
    }

    /// Whether `surface` belongs to a managed or unmanaged X11 window.
    pub fn is_x11_surface(
        &self,
        surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    ) -> bool {
        self.x11
            .iter()
            .any(|(_, window)| window.wl_surface().as_ref() == Some(surface))
            || self
                .unmanaged
                .iter()
                .any(|entry| entry.surface.wl_surface().as_ref() == Some(surface))
    }

    /// The xdg move/resize gate for an X11 window. `_NET_WM_MOVERESIZE` cites no serial, so the
    /// request implicitly cites the newest forwarded press: that press must have landed on this
    /// window's surface tree, a button must still be held, and the window state must allow a grab.
    fn x11_client_grab_allowed(&self, window: &X11Surface) -> bool {
        let (Some(surface), Some((serial, _))) =
            (window.wl_surface(), crate::input::pointer::last_press())
        else {
            return false;
        };
        self.client_grab_allowed(&surface, serial)
    }

    pub fn x11_id(&self, window: &X11Surface) -> Option<WindowId> {
        if let Some(props) = self.props.as_ref() {
            let indexed = indexed_managed_id(&props.managed_ids.borrow(), window);
            if indexed.is_some() {
                return indexed;
            }
        }
        self.x11
            .iter()
            .find(|(_, managed)| managed.window_id() == window.window_id())
            .map(|(id, _)| *id)
    }

    /// Gives X input focus to a managed X11 client.
    ///
    /// Keyboard focus on the `wl_surface` alone does not reach the X client: `XWayland` leaves X
    /// input focus where it is when a WM owns the window, so keys go to `PointerRoot`. The WM must
    /// `SetInputFocus` itself, which any client connection may do. A second connection keeps this
    /// independent of the XWM connection smithay owns.
    pub fn set_x11_input_focus(&self, window: &X11Surface) {
        // Every current caller is an explicit activation, so this always sends.
        if let Some(props) = self.props.as_ref() {
            props.set_input_focus(window.window_id(), true);
        }
    }

    /// Whether the property connection exists, so the X focus latch is actually tracked.
    pub(crate) fn x11_focus_tracked(&self) -> bool {
        self.props.is_some()
    }

    /// The X11 window this WM last gave X input focus (`None` when unknown or reverted).
    pub(crate) fn x11_focus_latch(&self) -> Option<X11Window> {
        self.props.as_ref().and_then(Props::focus_latch)
    }

    /// The one keyboard-focus path for popup grabs and popup focus. Sets the seat keyboard to
    /// `surface`; for an X11 target it asserts X input focus (`SetInputFocus`, never deduped) and
    /// latches it, otherwise it reconciles the latch so a later return to that window re-sends.
    pub(crate) fn set_keyboard_focus_with_x11(
        &mut self,
        surface: Option<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,
        x11: Option<X11Surface>,
    ) {
        self.set_keyboard_focus_released(surface, crate::state::next_serial());
        match x11 {
            Some(window) => self.set_x11_input_focus(&window),
            None => {
                if let Some(props) = self.props.as_ref() {
                    props.reconcile_focus(None);
                }
            }
        }
    }

    /// Applies the `XWayland` client scale (issue #501). When it changes, the client scale is set and
    /// the output is re-sent so `XWayland` sizes its root in device pixels. Unchanged calls do nothing.
    /// Also refreshes `_FLAMEWM_DEVICE_SCALE` on the root once the properties connection exists.
    pub fn sync_xwayland_client_scale(&mut self) {
        let scale = self.xwayland_scale();
        // Unmanaged entries convert their native geometry with this scale: keep it current.
        for entry in &mut self.unmanaged {
            entry.x_scale = scale;
        }
        if let Some(client) = self.xwayland_client.clone() {
            let compositor = State::client_compositor_state(&client);
            if (compositor.client_scale() - scale.get()).abs() > f64::EPSILON {
                compositor.set_client_scale(scale.get());
                self.output.change_current_state(None, None, None, None);
                // Every output, not just the primary: one left at the old scale keeps its unscaled
                // size and position in XWayland, so the root (and the desktop window) falls short.
                for output in self.output_handles.iter().filter(|o| **o != self.output) {
                    output.change_current_state(None, None, None, None);
                }
                // A managed window's model rect is logical, so its X pixel rect moves with the scale.
                // Re-send it now: a client that never asks again would keep its old-scale size.
                // KWin does the same on a scale change (x11window.cpp:3062).
                self.reconfigure_managed_x11();
                // Startup evidence for blurry XWayland output: the client scale applied and the root XWayland
                // reported. At a 1.25 scale on two outputs the device-pixel root is the sum of the physical
                // widths; a root equal to the sum of logical widths means XWayland sizes from logical geometry.
                let root = self.props.as_ref().map(Props::root_px);
                let outputs: Vec<String> =
                    std::iter::once(format!("{}={:.3}", self.output.name(), self.output_scale()))
                        .chain(self.output_handles.iter().map(|handle| {
                            format!(
                                "{}={:.3}",
                                handle.name(),
                                handle.current_scale().fractional_scale()
                            )
                        }))
                        .collect();
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: xwayland client scale={:.3} root_px={} output_scales=[{}]",
                    scale.get(),
                    root.map_or_else(|| "unknown".to_owned(), |(w, h)| format!("{w}x{h}")),
                    outputs.join(" ")
                );
            }
        }
        // The XSETTINGS table and the matching `Xft.*` lines follow the settings and the device scale.
        let xft = crate::xwayland_xsettings::resource_lines(self.xsettings.input(), scale.get());
        if let Some(props) = self.props.as_ref()
            && let Err(error) = props.publish_device_scale(scale, &xft)
        {
            flamewm_api::diag_eprintln!("flamewm-wayland: cannot publish device scale: {error}");
        }
        crate::xwayland_xsettings::publish(self.xwm.as_mut(), &mut self.xsettings, scale.get());
    }

    /// Re-sends the geometry of every managed X11 window after the client scale changed. The cached
    /// rect is logical and the scale does not change it, so this sends unconditionally: the X pixel
    /// size of every window changes with the scale.
    fn reconfigure_managed_x11(&self) {
        for (id, window) in &self.x11 {
            let Some(managed) = self.model.get(*id) else {
                continue;
            };
            let geometry = managed_x11_geometry(window, managed, (None, None));
            self.send_x11_configure(window, geometry);
        }
    }

    /// Sends `geometry` to a managed X11 window unless it repeats the rect `FlameWM` last sent.
    fn configure_x11(&self, window: &X11Surface, geometry: Rectangle<i32, Logical>) {
        // A client repeating a request for the geometry it already has would only reissue
        // `ConfigureWindow`. FlameWM caches the rect it sent, because `geometry()` does not
        // report a moved window's position reliably enough to compare against.
        let applied = self
            .props
            .as_ref()
            .and_then(|props| props.applied_configure(window.window_id()));
        if configure_is_noop(applied, geometry) {
            return;
        }
        self.send_x11_configure(window, geometry);
    }

    /// Sends a logical `geometry` to an X11 window and records it. Smithay scales it to X pixels by
    /// the client scale, so this never multiplies by the scale itself.
    fn send_x11_configure(&self, window: &X11Surface, geometry: Rectangle<i32, Logical>) {
        if window.configure(geometry).is_ok() {
            CONFIGURE_WINDOW.hit();
            if let Some(props) = self.props.as_ref() {
                props.note_configure(window.window_id(), geometry);
            }
        }
    }

    /// `XWayland` is serving: keep the WM and the properties connection, then start the session clients.
    /// Both came from the off-loop setup, which already claimed the compositor selection and published the backdrop.
    pub fn xwayland_ready(&mut self, wm: X11Wm, display: u32, props: Option<Props>) {
        // Apply the saved output scale before any client spawns below (issue #501): the settings poll
        // runs after this callback, so clients would otherwise start at 1.0 and stay blurry.
        if let Some(saved) = crate::control::saved_primary_scale_percent(
            self.drm_layout_initialized,
            &self.primary_name,
        ) && (self.output_scale() * 100.0).round() as u16 != saved
        {
            self.apply_output_percent(saved);
        }
        self.props = props;
        // Publish the initial device-scale resources now that the properties connection exists.
        // The earlier scale sync ran before this connection was attached to State.
        self.sync_xwayland_client_scale();
        // The compositor has no DISPLAY of its own, so its launch announcements need this root.
        flamewm_applications::launch_feedback::set_broadcast_display(display);
        self.sync_xwayland_client_scale();
        if let Some(props) = self.props.as_ref() {
            match props.strut_event_source() {
                Ok(source) => {
                    if let Err(error) = self.loop_handle.insert_source(source, |_, _, state| {
                        let _span = crate::profile::xwayland();
                        let affected = match state.props.as_mut().map(Props::drain_strut_events) {
                            Some(Ok(affected)) => affected,
                            Some(Err(error)) => {
                                flamewm_api::diag_eprintln!(
                                    "flamewm-wayland: X11 Dock property watcher stopped: {error}"
                                );
                                if let Some(props) = state.props.as_ref() {
                                    props.event_driven.set(false);
                                }
                                return Ok(PostAction::Remove);
                            }
                            None => return Ok(PostAction::Remove),
                        };
                        // The root now wakes this source too (startup messages), so an empty set costs nothing.
                        if !affected.is_empty() {
                            state.refresh_window_material_ids(affected.iter().copied());
                            state.refresh_dock_strut_ids(affected);
                        }
                        // Launches from desktop, explorer and other X11 clients: the compositor never spawns
                        // them, so their launch badge is shown here from the root's startup message.
                        let launches = state
                            .props
                            .as_mut()
                            .map(Props::take_startup_messages)
                            .unwrap_or_default();
                        for launch in &launches {
                            state.apply_startup_message(launch);
                        }
                        // `_NET_WM_STATE` changed behind the client message path: re-decide those
                        // override-redirect windows now, so their next same-geometry configure
                        // needs no property read of its own.
                        let state_xids = state
                            .props
                            .as_mut()
                            .map(Props::take_state_dirty)
                            .unwrap_or_default();
                        for xid in state_xids {
                            state.or_state_changed(xid);
                        }
                        Ok(PostAction::Continue)
                    }) {
                        flamewm_api::diag_eprintln!(
                            "flamewm-wayland: X11 Dock property watcher unavailable: {error}"
                        );
                    } else {
                        props.event_driven.set(true);
                    }
                }
                Err(error) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: X11 Dock property watcher unavailable: {error}"
                    );
                }
            }
        }
        // The previous connection is closed; its retired manager is no longer reachable from a live client.
        self.retired_xwm = None;
        self.xwm = Some(wm);
        // A new server has no XSETTINGS yet: publish the table with the cursor the compositor draws with.
        self.xsettings
            .set_cursor(self.cursors.theme_name(), self.cursors.size());
        self.xsettings.forget_sent();
        let scale = self.xwayland_scale().get();
        crate::xwayland_xsettings::publish(self.xwm.as_mut(), &mut self.xsettings, scale);
        self.display_number = Some(display);
        flamewm_api::diag_eprintln!("flamewm-wayland: XWayland ready on DISPLAY=:{display}");
        // A restarted XWayland server must not leave the old component owner
        // or its socket attached to the previous display.
        self.component_owner.take();
        // The shell and desktop are X clients too: they take the same device cursor size as every child.
        let cursor_size = self.child_cursor_size();
        match crate::state::component_reload::ComponentOwner::start(
            display,
            &self.socket_name,
            &self.autostart,
            cursor_size,
        ) {
            Ok((owner, other)) => {
                self.component_owner = Some(owner);
                for program in other {
                    self.spawn(&program, &[]);
                }
            }
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: live component control unavailable: {error}"
                );
                for program in &self.autostart {
                    self.spawn(program, &[]);
                }
            }
        }
    }

    /// Fullscreen intent for an X11 window whose client geometry is `probe` (G02/G03). Explicit
    /// `_NET_WM_STATE_FULLSCREEN` always counts; an exact output cover counts only without a
    /// transient parent and, for override-redirect windows, only at the output origin.
    fn x11_fullscreen_intent(
        &self,
        previous: fullscreen::Intent,
        probe: Rect,
        explicit: bool,
        menu_like: bool,
        transient: bool,
        override_redirect: bool,
    ) -> fullscreen::Intent {
        let output = self.output_rect_for_rect(probe);
        let evidence = fullscreen::Evidence {
            explicit_state: explicit,
            menu_like,
            override_redirect,
            size: (probe.w, probe.h),
            at_output_origin: !override_redirect || (probe.x, probe.y) == (output.x, output.y),
        };
        // History-aware: a client that drops the state while still covering the output stays windowed.
        let intent = fullscreen::transition(previous, evidence, Some((output.w, output.h)));
        if transient && intent == fullscreen::Intent::CoversOutput {
            fullscreen::Intent::None
        } else {
            intent
        }
    }

    /// Fullscreen intent for a window, its edge, and the placed rect when fullscreen. The previous
    /// intent comes from the shared record and the new one is written back, so every fullscreen path
    /// (map, configure, state property) sees one history. Menus never qualify.
    /// `evidence` is `(explicit fullscreen state, menu-like type)`, supplied by the caller's read.
    fn or_fullscreen_step(
        &self,
        window: &X11Surface,
        evidence: (bool, bool),
    ) -> (Option<Rect>, fullscreen::Edge) {
        let xid = window.window_id();
        let probe = x11_logical_probe(window);
        let (explicit, menu_like) = evidence;
        let transient = window.is_transient_for().is_some();
        let (previous, last_size) = self
            .props
            .as_ref()
            .map_or((fullscreen::Intent::None, None), |props| {
                props.fullscreen_previous(xid)
            });
        let intent =
            self.x11_fullscreen_intent(previous, probe, explicit, menu_like, transient, true);
        let size_changed = last_size.is_some_and(|size| size != (probe.w, probe.h));
        let edge = fullscreen::edge(previous, intent, size_changed);
        if let Some(props) = self.props.as_ref() {
            props.note_fullscreen(xid, intent, (probe.w, probe.h));
        }
        let placed = intent
            .is_fullscreen()
            .then(|| self.output_rect_for_rect(probe));
        (placed, edge)
    }

    /// `(explicit fullscreen state, menu-like type)` for an override-redirect window, one read.
    fn or_evidence(&self, xid: X11Window) -> (bool, bool) {
        self.props
            .as_ref()
            .map_or((false, false), |props| props.fullscreen_evidence(xid))
    }

    /// A raw `_NET_WM_STATE` change on an override-redirect window: re-decide it now, whatever its
    /// geometry, because the state can flip without any configure.
    pub(crate) fn or_state_changed(&mut self, xid: X11Window) {
        let Some(window) = self
            .unmanaged
            .iter()
            .find(|entry| entry.kind == Kind::Other && entry.surface.window_id() == xid)
            .map(|entry| entry.surface.clone())
        else {
            return;
        };
        self.reevaluate_or_placement(&window, true);
    }

    /// `_NET_WM_STATE` client messages (add, remove, toggle) for one window. A managed window goes
    /// through [`State::x11_fullscreen_request`]; an override-redirect one is re-decided from its
    /// state, so a request that arrives before or without a configure still takes effect.
    fn x11_fullscreen_or_state(&mut self, window: &X11Surface, on: bool) {
        match self.x11_id(window) {
            Some(id) => {
                // A `_NET_WM_STATE` toggle reaches this as a leave too. A window fullscreen on another
                // output than the one it sits on is covered again on its current output, not released.
                let on = on || self.fullscreen_on_other_output(id);
                self.x11_fullscreen_request(id, on);
            }
            None => self.reevaluate_or_placement(window, true),
        }
    }

    /// The single explicit-fullscreen entry for a managed X11 window. `_NET_WM_STATE` client messages,
    /// the Alt+Enter shortcut (through `set_fullscreen_id`) and late requests all end here: the shared
    /// record gives the edge, the model follows it, and the client's `_NET_WM_STATE` is written back
    /// when it disagrees, so Wine and SDL read the state they asked for.
    pub(crate) fn x11_fullscreen_request(&mut self, id: WindowId, on: bool) {
        let Some(window) = self.x11_window(id).cloned() else {
            static GONE_LOGGED: std::sync::Once = std::sync::Once::new();
            GONE_LOGGED.call_once(|| {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: fullscreen request for a gone X11 window ignored"
                );
            });
            return;
        };
        let xid = window.window_id();
        let (previous, stored) = self
            .props
            .as_ref()
            .map_or((fullscreen::Intent::None, None), |props| {
                props.fullscreen_previous(xid)
            });
        let step = fullscreen::explicit_request(previous, on);
        let size = self
            .model
            .get(id)
            .map_or((0, 0), |managed| (managed.rect.w, managed.rect.h));
        if let Some(props) = self.props.as_ref() {
            // Only Enter captures the windowed size; Leave sees the fullscreen rect in the model.
            props.note_fullscreen(
                xid,
                step.intent,
                fullscreen::remembered_size(step.edge, stored, size),
            );
        }
        if window.is_fullscreen() != on {
            // smithay ignores an unchanged state, so this only writes a real difference.
            let _ = window.set_fullscreen(on);
        }
        match step.edge {
            fullscreen::Edge::Resize => {
                self.apply_geometry(id);
            }
            // Enter, Leave and None: the model call is idempotent, so a repeat changes nothing.
            fullscreen::Edge::Enter | fullscreen::Edge::Leave | fullscreen::Edge::None => {
                self.set_fullscreen_requested(id, None, on);
            }
        }
    }

    /// Shared body for configure-driven and state-property-driven re-evaluation. `state_event` skips
    /// the geometry gates and the same-rect cache, because the state changed regardless of geometry.
    fn reevaluate_or_placement(&mut self, window: &X11Surface, state_event: bool) {
        let wid = window.window_id();
        let Some(index) = self
            .unmanaged
            .iter()
            .position(|entry| entry.kind == Kind::Other && entry.surface.window_id() == wid)
        else {
            return;
        };
        let probe = x11_logical_probe(window);
        let placed = self.unmanaged[index].placed;
        let output = self.output_rect_for_rect(probe);
        if !state_event {
            let size_is_output = (output.w, output.h) == (probe.w, probe.h);
            if placed.is_none() && !size_is_output {
                return;
            }
            // Unchanged geometry on an already placed window: no fullscreen property read per configure.
            if !placement_reread_needed(
                self.unmanaged[index].placement_key,
                probe,
                output,
                placed.is_some(),
            ) {
                return;
            }
        }
        let (next, edge) = self.or_fullscreen_step(window, self.or_evidence(wid));
        self.unmanaged[index].placement_key = Some((probe, output));
        if next != placed {
            self.unmanaged[index].placed = next;
            self.bump_stamp_generation();
            self.request_redraw();
        } else if edge != fullscreen::Edge::None {
            // Same placed rect but a different edge (a Resize of an already-placed game): redraw it.
            self.request_redraw();
        }
    }

    /// `properties` is the batch `map_window_request` already read for this map (one round trip).
    fn manage_x11(&mut self, window: X11Surface, properties: Option<MapProperties>) {
        let id = self.alloc_id();
        let workspace = self.model.current_workspace();
        // Same policy as a Wayland toplevel: cascade inside the work area of the pointer's output.
        let area = self.work_area_on(&self.output_name_under_pointer());
        // The model rect is logical, and so is the window geometry Smithay reports.
        let geometry = window.geometry();
        let (w, h) = if geometry.size.w > 0 && geometry.size.h > 0 {
            (geometry.size.w, geometry.size.h)
        } else {
            let fallback = self.model.cascade_rect(workspace, area);
            (fallback.w, fallback.h)
        };
        let cascade = self.model.cascade_rect_sized(workspace, area, w, h);
        // Fullscreen set before the map arrives as state, not as a later request, or implied by an
        // exact cover of its output. Menus never qualify.
        let explicit = window.is_fullscreen()
            || properties
                .as_ref()
                .is_some_and(|properties| properties.fullscreen);
        let menu_like = properties
            .as_ref()
            .is_some_and(|properties| properties.menu_like);
        let xid = window.window_id();
        let previous = self
            .props
            .as_ref()
            .map_or(fullscreen::Intent::None, |props| {
                props.fullscreen_previous(xid).0
            });
        let intent = self.x11_fullscreen_intent(
            previous,
            Rect::new(cascade.x, cascade.y, w, h),
            explicit,
            menu_like,
            window.is_transient_for().is_some(),
            false,
        );
        let wants_maximized = properties
            .as_ref()
            .is_some_and(|properties| properties.maximized);
        let intent = intent.at_map(wants_maximized);
        if let Some(props) = self.props.as_ref() {
            props.note_fullscreen(xid, intent, (w, h));
        }
        let wants_fullscreen = intent.is_fullscreen();
        self.model
            .add(id, Rect::new(cascade.x, cascade.y, w, h), workspace);
        let client_side = crate::model::x11_client_side(
            window.is_decorated(),
            properties
                .as_ref()
                .is_some_and(|properties| properties.gtk_frame_extents_present),
        );
        self.model.set_client_side(id, client_side);
        let watch_result = self
            .props
            .as_mut()
            .map(|props| props.watch_window(window.window_id()));
        if let Some(properties) = properties.as_ref()
            && let Some(managed) = self.model.get_mut(id)
            && managed.material != properties.material
        {
            managed.material = properties.material;
            log_material_change(id, managed.mode, managed.material, "manage");
            self.bump_stamp_generation();
        }
        if let Some(Err(error)) = watch_result {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: cannot watch X11 window properties for 0x{:x}: {error}",
                window.window_id()
            );
        }
        let title = properties
            .and_then(|properties| properties.title)
            .unwrap_or_else(|| "FlameWM".to_owned());
        self.titles.insert(id, title);
        let wid = window.window_id();
        self.x11.push((id, window));
        // Hints set before the map are never a `NormalHints` change, so the model learns them here.
        self.sync_client_min_for(id);
        if let Some(props) = self.props.as_ref() {
            props.managed_ids.borrow_mut().insert(wid, id);
        }
        // Firefox asks for maximize before mapping; Smithay does not read that property, so
        // without this the first state write drops the request.
        if wants_maximized {
            self.set_maximized_id(id, true);
        }
        if wants_fullscreen {
            let output = self.output_rect_of(id);
            // Per-output ownership (G05): the X11 window is fullscreen on the output it sits on.
            let owner = self.window_output_name(id).to_owned();
            // An implied cover (no state set, only output-sized) is borderless placement: it keeps the
            // fullscreen layout but is not a scanout candidate. Only an explicit state is `Requested`.
            let model_intent = if intent.is_inferred() {
                crate::model::FullscreenIntent::Borderless
            } else {
                crate::model::FullscreenIntent::Requested
            };
            self.model
                .set_fullscreen_on(id, Some(owner.as_str()), output, true, model_intent);
            // The model now holds the output rect, but the X window still sits where the client
            // left it. Place it on the output origin before the first input: XWayland derives X
            // root coordinates, and so the client's own pointer math, from the window position.
            self.apply_geometry(id);
        }
        self.set_focus(Some(id));
    }

    /// `corner_radius` is the override-redirect window's batched value; `None` for Docks and desktops.
    fn map_unmanaged(
        &mut self,
        window: X11Surface,
        kind: Kind,
        placed: Option<Rect>,
        corner_radius: Option<u32>,
    ) {
        let wid = window.window_id();
        // Docks and override-redirect windows are watched: a Dock for its strut and band, an
        // override-redirect window for `_NET_WM_STATE` changes that carry no configure.
        if matches!(kind, Kind::Dock | Kind::Other)
            && let Some(props) = self.props.as_mut()
            && let Err(error) = props.watch_window(wid)
        {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: cannot watch X11 properties for 0x{wid:x}: {error}"
            );
        }
        // One pipelined batch for a Dock's strut, corner radius and band; other kinds only need
        // the corner radius (desktop surfaces carry no backdrop at all).
        let (strut, corner_radius, dock_band) = match (kind, self.props.as_ref()) {
            (Kind::Dock, Some(props)) => props
                .dock_properties([wid])
                .pop()
                .unwrap_or((None, 0, None)),
            (Kind::Desktop, _) => (None, 0, None),
            (_, Some(_)) => (None, corner_radius.unwrap_or(0), None),
            _ => (None, 0, None),
        };
        self.unmanaged
            .retain(|entry| entry.surface.window_id() != wid);
        let x_scale = self.xwayland_scale();
        self.unmanaged.push(Unmanaged {
            surface: window,
            kind,
            below: kind == Kind::Desktop,
            strut,
            corner_radius,
            dock_band,
            placed,
            placement_key: None,
            x_scale,
        });
        self.bump_stamp_generation();
        if kind == Kind::Dock {
            self.reflow_if_work_area_changed();
        }
        // XWayland routes buttons by X stacking rather than Wayland's pointer focus. Reapply the
        // compositor's complete relative X11 order after each map, including desktop surfaces.
        self.sync_xwayland_stacking();
        self.request_redraw();
    }

    /// Publishes the minimized state of managed X11 windows: EWMH `_NET_WM_STATE_HIDDEN` and ICCCM
    /// `WM_STATE`. Every minimize path (titlebar, taskbar, show desktop, shortcut, client request) ends
    /// in the model, so one pass keyed on the model revision covers them all. A minimized window stays
    /// mapped under `XWayland` (the scene skips it), so this never unmaps: an unmap would reach smithay's
    /// `unmapped_window`, which unmanages the window.
    pub(crate) fn sync_x11_minimized(&mut self) {
        let revision = self.model.revision();
        if revision == self.x11_minimized_revision {
            return;
        }
        let mut synced = true;
        for (id, window) in &self.x11 {
            let minimized = self.model.get(*id).is_some_and(|managed| managed.minimized);
            if window.is_minimized() == minimized {
                continue;
            }
            // WM_STATE first. On failure the revision stays stale, so the next turn retries.
            if window.set_iconic(minimized).is_ok() {
                let _ = window.set_suspended(minimized);
            } else {
                synced = false;
            }
        }
        if synced {
            self.x11_minimized_revision = revision;
        }
    }

    /// Refresh current Dock reservations at a layout boundary, then reflow every placed window.
    /// The cached value stays untouched during pointer motion, so property reads are never on the
    /// drag hot path.
    pub(crate) fn refresh_dock_struts(&mut self) {
        // With the property event source live, the cached Dock values already reflect every change
        // (`refresh_dock_strut_ids` runs per event). A re-read here would only return unchanged data
        // and reflow nothing, so input paths skip the blocking X round trips.
        if self
            .props
            .as_ref()
            .is_some_and(|props| props.event_driven.get())
        {
            return;
        }
        if !self.unmanaged.iter().any(|entry| entry.kind == Kind::Dock) {
            return;
        }
        // Polling fallback: at most one blocking Dock read per interval, however many input presses.
        if self
            .props
            .as_ref()
            .is_some_and(|props| !props.claim_dock_poll(Instant::now()))
        {
            return;
        }
        let docks: Vec<_> = self
            .unmanaged
            .iter()
            .filter(|entry| entry.kind == Kind::Dock)
            .map(|entry| entry.surface.window_id())
            .collect();
        self.refresh_dock_strut_ids(docks);
    }

    fn refresh_dock_strut(&mut self, window: &X11Surface) {
        // Same rule as `refresh_dock_struts`: once the property source is live, every Dock strut
        // change already arrived as an event, so a configure notify must not block on a re-read.
        if self
            .props
            .as_ref()
            .is_some_and(|props| props.event_driven.get())
        {
            return;
        }
        let xid = window.window_id();
        if !self
            .unmanaged
            .iter()
            .any(|entry| entry.kind == Kind::Dock && entry.surface.window_id() == xid)
        {
            return;
        }
        // Same polling-fallback throttle as `refresh_dock_struts`. Non-Dock configure events
        // must not consume the shared slot before a Dock can refresh its reservations.
        if self
            .props
            .as_ref()
            .is_some_and(|props| !props.claim_dock_poll(Instant::now()))
        {
            return;
        }
        self.refresh_dock_strut_ids([xid]);
    }

    fn refresh_dock_strut_ids(&mut self, docks: impl IntoIterator<Item = X11Window>) {
        // Property events also name managed windows (material, strut atoms); only a tracked Dock
        // (strut, band, radius) or a watched override-redirect surface (its radius, which a menu may
        // publish after it maps) has anything to read, so the other ids are dropped before any X
        // request. Each id is resolved to its list index once; the update pass writes through that
        // index instead of scanning the whole unmanaged list again per window.
        let tracked: Vec<(usize, X11Window, Kind)> = docks
            .into_iter()
            .filter_map(|xid| {
                self.unmanaged
                    .iter()
                    .position(|entry| {
                        matches!(entry.kind, Kind::Dock | Kind::Other)
                            && entry.surface.window_id() == xid
                    })
                    .map(|index| (index, xid, self.unmanaged[index].kind))
            })
            .collect();
        // Property notifications from managed windows and desktop surfaces need no request at all.
        if tracked.is_empty() {
            return;
        }
        let Some(props) = self.props.as_ref() else {
            return;
        };
        let (dock_ids, menu_ids): (Vec<_>, Vec<_>) = tracked
            .into_iter()
            .partition(|(_, _, kind)| *kind == Kind::Dock);
        // One pipelined batch per kind: four requests per dock, one request per menu, one round trip each.
        let dock_updates = if dock_ids.is_empty() {
            Vec::new()
        } else {
            props.dock_properties(dock_ids.iter().map(|(_, xid, _)| *xid))
        };
        let menu_radii = if menu_ids.is_empty() {
            Vec::new()
        } else {
            props.corner_radii(menu_ids.iter().map(|(_, xid, _)| *xid))
        };
        let mut changed = false;
        let mut repaint = false;
        for ((index, _, _), (strut, corner_radius, dock_band)) in
            dock_ids.into_iter().zip(dock_updates)
        {
            let entry = &mut self.unmanaged[index];
            changed |= replace_strut(&mut entry.strut, strut);
            repaint |= std::mem::replace(&mut entry.corner_radius, corner_radius) != corner_radius;
            repaint |= std::mem::replace(&mut entry.dock_band, dock_band) != dock_band;
        }
        for ((index, _, _), corner_radius) in menu_ids.into_iter().zip(menu_radii) {
            let entry = &mut self.unmanaged[index];
            repaint |= std::mem::replace(&mut entry.corner_radius, corner_radius) != corner_radius;
        }
        if changed {
            self.reflow_if_work_area_changed();
        }
        if changed || repaint {
            self.bump_stamp_generation();
            self.request_redraw();
        }
    }

    fn refresh_window_material_ids(&mut self, windows: impl IntoIterator<Item = X11Window>) {
        // One pass over the managed list against the requested ids, instead of searching the
        // whole list once per id.
        let requested: HashSet<X11Window> = windows.into_iter().collect();
        let updates: Vec<(WindowId, X11Window)> = self
            .x11
            .iter()
            .filter(|(_, window)| requested.contains(&window.window_id()))
            .map(|(id, window)| (*id, window.window_id()))
            .collect();
        if updates.is_empty() {
            return;
        }
        let Some(props) = self.props.as_ref() else {
            return;
        };
        // One pipelined batch for every changed window instead of one round trip each.
        let requests: Vec<_> = updates
            .iter()
            .map(|(_, xid)| (*xid, props.window_material, AtomEnum::CARDINAL))
            .collect();
        let mut changed = false;
        for ((id, _), values) in updates.into_iter().zip(props.read32_many(&requests)) {
            let material = parse_window_material(&values);
            if let Some(managed) = self.model.get_mut(id) {
                let previous = std::mem::replace(&mut managed.material, material);
                if previous != material {
                    changed = true;
                    log_material_change(id, managed.mode, material, "property");
                }
            }
        }
        if changed {
            self.bump_stamp_generation();
            self.request_redraw();
        }
    }

    /// The X11 bottom-to-top order the compositor scene implies, as a lazy iterator. Hidden managed
    /// windows, then unmanaged below, then the Docks a fullscreen cover hides, then placed fullscreen
    /// games that lost the keyboard (both drawn beneath managed windows by `walk_scene_on`), then
    /// visible managed (bottom to top), then the remaining unmanaged above.
    fn stacking_order(&self) -> impl Iterator<Item = X11Window> + '_ {
        let state = self;
        let model = &self.model;
        let x11 = &self.x11;
        let unmanaged = &self.unmanaged;
        x11_stacking_order(
            x11.iter()
                .filter(move |(id, _)| {
                    !model.visible_top_first_iter().any(|visible| visible == *id)
                })
                .map(|(_, window)| window.window_id()),
            unmanaged
                .iter()
                .filter(|entry| entry.below)
                .chain(
                    unmanaged
                        .iter()
                        .filter(|entry| crate::scene::dock_under_active_cover(state, entry)),
                )
                .chain(
                    unmanaged
                        .iter()
                        .filter(|entry| crate::scene::unmanaged_unfocused_fullscreen(state, entry)),
                )
                .map(|entry| entry.surface.window_id()),
            model.visible_top_first_iter().rev().filter_map(move |id| {
                // `x11` is sorted by id, so the per-window lookup is a binary search.
                x11.binary_search_by_key(&id, |(managed, _)| *managed)
                    .ok()
                    .map(|index| x11[index].1.window_id())
            }),
            unmanaged
                .iter()
                .filter(|entry| !entry.below)
                .filter(|entry| !crate::scene::dock_under_active_cover(state, entry))
                .filter(|entry| !crate::scene::unmanaged_unfocused_fullscreen(state, entry))
                .map(|entry| entry.surface.window_id()),
        )
    }

    /// Keep `XWayland`'s stack in the same relative order as the compositor scene: desktop, managed
    /// windows bottom-to-top, then override-redirect docks/menus bottom-to-top. Smithay synchronizes
    /// its internal stack in `raise_window`; failures are reported with the affected XID so input
    /// routing cannot silently drift from the scene order.
    pub(crate) fn sync_xwayland_stacking(&mut self) {
        // `set_focus` restacks on every focus change. If the X11 focus latch still names a window
        // that is no longer canonically focused, focus moved to a Wayland window or cleared; the
        // next X11 focus must not be suppressed by the stale latch.
        if let Some(props) = self.props.as_ref() {
            let focused_xid = self
                .focused
                .and_then(|id| self.x11_window(id))
                .map(X11Surface::window_id);
            props.reconcile_focus(focused_xid);
        }
        if self.xwm.is_none() {
            return;
        }
        // The common focus case repeats the last order: compare it in place, allocating nothing.
        if self.props.as_ref().is_some_and(|props| {
            props
                .last_stack
                .borrow()
                .as_deref()
                .is_some_and(|last| order_matches(last, self.stacking_order()))
        }) {
            return;
        }
        let order: Vec<X11Window> = self.stacking_order().collect();
        let Some(xwm) = self.xwm.as_mut() else {
            return;
        };
        RESTACKS.hit();
        let mut current_top = self.props.as_ref().and_then(|props| {
            props
                .last_stack
                .borrow()
                .as_ref()
                .and_then(|stack| stack.last().copied())
        });
        let surfaces: HashMap<X11Window, &X11Surface> = {
            // Exact size known: no rehash while the per-restack map is built.
            let mut map =
                HashMap::with_capacity(self.unmanaged.len().saturating_add(self.x11.len()));
            map.extend(
                self.unmanaged
                    .iter()
                    .map(|entry| &entry.surface)
                    .chain(self.x11.iter().map(|(_, window)| window))
                    .map(|surface| (surface.window_id(), surface)),
            );
            map
        };
        let mut synced = true;
        for xid in order.iter().copied() {
            let Some(surface) = surfaces.get(&xid) else {
                continue;
            };
            if let Err(error) = xwm.raise_window(*surface) {
                synced = false;
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: failed to restack XWayland window 0x{xid:x}: {error}"
                );
            } else {
                // Smithay restacks with `ConfigureWindow` unless the XID is already top.
                if raise_sends_configure(current_top, xid) {
                    CONFIGURE_WINDOW.hit();
                }
                current_top = Some(xid);
            }
        }
        if synced && let Some(props) = self.props.as_ref() {
            *props.last_stack.borrow_mut() = Some(order);
        }
    }

    /// Removes an X11 window from every list it may sit in and refocuses if it was focused.
    fn forget_x11(&mut self, window: &X11Surface) {
        let wid = window.window_id();
        // Per-XID caches are dropped for every removal, including a window destroyed before it
        // mapped: such a window is still `New` and the lifecycle guard below returns early for it.
        // Each removal is idempotent, so a duplicate unmap/destroy is harmless here.
        if let Some(props) = self.props.as_ref() {
            props.forget_configure(wid);
            props.forget_fullscreen(wid);
            props.forget_gtk_extents(wid);
        }
        // Unmap and destroy are both delivered for one XID. Only the first one changes state;
        // the second must not restack or repaint again. An unknown/before-map unmap is ignored.
        if self
            .props
            .as_ref()
            .is_some_and(|props| !props.note_lifecycle(wid, SurfaceLifecycleEvent::Remove))
        {
            return;
        }
        // RevertToPointerRoot: X focus may have sat on this XID (or on a popup another client
        // focused) and reverted to PointerRoot. Clear the latch before any refocus, managed or not.
        if let Some(props) = self.props.as_ref() {
            props.forget_focus();
        }
        // A popup grab rooted on this window can never be dismissed by a key once the window is gone:
        // end the chain now, as `toplevel_destroyed` does for a native root.
        if let Some(root) = window.wl_surface() {
            self.dismiss_popup_grab_rooted_at(&root);
        }
        let unmanaged_index = self
            .unmanaged
            .iter()
            .position(|entry| entry.surface.window_id() == wid);
        let managed_index = self
            .x11
            .iter()
            .position(|(_, managed)| managed.window_id() == wid);
        let was_dock =
            unmanaged_index.is_some_and(|index| self.unmanaged[index].kind == Kind::Dock);
        if (unmanaged_index.is_some() || managed_index.is_some())
            && let Some(props) = self.props.as_mut()
        {
            props.unwatch_window(wid);
        }
        if let Some(index) = unmanaged_index {
            self.unmanaged.remove(index);
            self.bump_stamp_generation();
            // Only a Dock carries a strut; other unmanaged kinds and managed windows leave the
            // work area unchanged, so the reflow would be a no-op.
            if was_dock {
                self.reflow_if_work_area_changed();
            }
            self.rehome_keyboard_focus(window.wl_surface().as_ref());
            // The removed override-redirect window was the pointer hit target while it was up. Nothing
            // else bumps the focus revision for an unmanaged removal, so the cached hover stays on its
            // dead surface until the pointer moves: a click on a resting cursor lands on nothing.
            // Re-key the stationary refresh and re-resolve hover now, as `popup_destroyed` does.
            self.focus_revision.surfaces = self.focus_revision.surfaces.wrapping_add(1);
            self.resolve_pointer_hover();
        }
        if let Some(index) = managed_index {
            let (id, _) = self.x11.remove(index);
            if let Some(props) = self.props.as_ref() {
                forget_indexed_id(&mut props.managed_ids.borrow_mut(), wid, id);
            }
            // Same end-of-life as `toplevel_destroyed`: a closed owner must not keep a mode lease,
            // because the focus-loss path below clears `focused` first and never sees it leave.
            self.release_mode_lease(id, crate::mode_lease_queue::EndReason::Exit);
            self.model.remove(id);
            self.holds.forget(id);
            self.titles.remove(&id);
            let ended_grab = self.grab.is_some_and(
                |grab| matches!(grab, Grab::Move { id: g, .. } | Grab::Resize { id: g, .. } if g == id),
            );
            if ended_grab {
                self.grab = None;
                self.refresh_cursor_status();
                self.snap_preview.hide();
            }
            self.clear_keyboard_grab_for(id);
            if self.focused == Some(id) {
                // Capture the window that lost focus so its constraint is released with its real surface.
                let prev = self.focused;
                self.focused = None;
                self.refocus();
                // set_focus(None) saw no change, so it did not release the hidden-cursor owner.
                self.release_unfocused_capture_owner();
                self.on_keyboard_focus_changed(prev);
                self.capture_owner_transition();
            }
            if ended_grab {
                self.resolve_pointer_hover();
            }
        }
        // One restack and one repaint for either removal path; the early return repeated both.
        self.sync_xwayland_stacking();
        self.request_redraw();
    }

    /// Asks the X11 client to close; the client decides whether to honour it.
    pub fn close_window(&self, id: WindowId) {
        if let Some(top) = self.toplevel(id) {
            top.send_close();
        } else if let Some(window) = self.x11_window(id) {
            let _ = window.close();
        }
    }
}

/// X11 bottom-to-top stacking order matching the scene's front-to-back order. Managed windows
/// not currently rendered stay below the desktop/unmanaged lower stack, so hidden workspaces do
/// not remain accidental X input targets.
fn x11_stacking_order(
    managed_hidden: impl IntoIterator<Item = X11Window>,
    unmanaged_below: impl IntoIterator<Item = X11Window>,
    managed_visible_bottom_to_top: impl IntoIterator<Item = X11Window>,
    unmanaged_above: impl IntoIterator<Item = X11Window>,
) -> impl Iterator<Item = X11Window> {
    managed_hidden
        .into_iter()
        .chain(unmanaged_below)
        .chain(managed_visible_bottom_to_top)
        .chain(unmanaged_above)
}

/// Whether `last` is exactly the sequence `order` yields, without collecting `order`.
fn order_matches(last: &[X11Window], order: impl IntoIterator<Item = X11Window>) -> bool {
    let mut order = order.into_iter();
    last.iter().all(|xid| order.next() == Some(*xid)) && order.next().is_none()
}

/// `RESOURCE_MANAGER` with its `Xft.dpi` line set (`Some`) or removed (`None`). Every other line is
/// copied byte for byte, so the user's `xrdb` entries survive. Empty when nothing is left.
fn merge_xft_dpi(existing: &[u8], dpi: Option<u32>) -> Vec<u8> {
    let mut merged = Vec::with_capacity(existing.len() + 16);
    for line in existing.split_inclusive(|&byte| byte == b'\n') {
        if !is_xft_dpi_line(line) {
            merged.extend_from_slice(line);
        }
    }
    if !merged.is_empty() && !merged.ends_with(b"\n") {
        merged.push(b'\n');
    }
    if let Some(dpi) = dpi {
        merged.extend_from_slice(format!("Xft.dpi:\t{dpi}\n").as_bytes());
    }
    merged
}

/// Whether a `RESOURCE_MANAGER` line names the `Xft.dpi` resource (the text before its colon).
fn is_xft_dpi_line(line: &[u8]) -> bool {
    line.split(|&byte| byte == b':')
        .next()
        .is_some_and(|key| key.trim_ascii() == b"Xft.dpi")
}

/// Merges the `Xft.*` lines in `wanted` into `existing` and returns the bytes and the keys written.
/// A key in `owned` (`FlameWM` wrote it last time) is replaced. A key with no line is written. A line
/// the user wrote for a key `FlameWM` does not own is kept as it is, and that key is not written.
fn merge_xft_lines(
    existing: &[u8],
    wanted: &[(&'static str, String)],
    owned: &[&'static str],
) -> (Vec<u8>, Vec<&'static str>) {
    let mut merged = Vec::with_capacity(existing.len() + 64);
    let mut kept_user: Vec<&'static str> = Vec::new();
    for line in existing.split_inclusive(|&byte| byte == b'\n') {
        let key = line
            .split(|&byte| byte == b':')
            .next()
            .map(<[u8]>::trim_ascii);
        match wanted.iter().find(|(name, _)| key == Some(name.as_bytes())) {
            Some((name, _)) if owned.contains(name) => {}
            Some((name, _)) => {
                kept_user.push(*name);
                merged.extend_from_slice(line);
            }
            None => merged.extend_from_slice(line),
        }
    }
    if !merged.is_empty() && !merged.ends_with(b"\n") {
        merged.push(b'\n');
    }
    let mut written = Vec::new();
    for (name, value) in wanted {
        if kept_user.contains(name) {
            continue;
        }
        merged.extend_from_slice(format!("{name}:\t{value}\n").as_bytes());
        written.push(*name);
    }
    (merged, written)
}

#[cfg(test)]
mod resource_manager_tests {
    use super::{merge_xft_dpi, merge_xft_lines};

    #[test]
    fn setting_dpi_keeps_other_lines_and_replaces_only_xft_dpi() {
        let existing = b"Xcursor.size:\t24\nXft.dpi:\t96\nXft.antialias: true\nXterm*faceSize: 12";
        assert_eq!(
            merge_xft_dpi(existing, Some(144)),
            b"Xcursor.size:\t24\nXft.antialias: true\nXterm*faceSize: 12\nXft.dpi:\t144\n".to_vec()
        );
    }

    #[test]
    fn removing_dpi_keeps_other_lines() {
        assert_eq!(
            merge_xft_dpi(b"Xcursor.size:\t24\nXft.dpi:\t144\n", None),
            b"Xcursor.size:\t24\n".to_vec()
        );
    }

    #[test]
    fn removing_the_only_line_leaves_nothing_to_write() {
        assert_eq!(merge_xft_dpi(b"Xft.dpi:\t144\n", None).len(), 0);
    }

    #[test]
    fn absent_property_gets_only_the_dpi_line() {
        assert_eq!(merge_xft_dpi(b"", Some(192)), b"Xft.dpi:\t192\n".to_vec());
    }

    #[test]
    fn fresh_property_gets_every_wanted_xft_line() {
        let wanted = [
            ("Xft.antialias", "1".to_owned()),
            ("Xft.rgba", "rgb".to_owned()),
        ];
        assert_eq!(
            merge_xft_lines(b"", &wanted, &[]),
            (
                b"Xft.antialias:\t1\nXft.rgba:\trgb\n".to_vec(),
                vec!["Xft.antialias", "Xft.rgba"]
            )
        );
    }

    #[test]
    fn scaled_cursor_size_replaces_stale_and_duplicate_resource_lines() {
        let wanted = [("Xcursor.size", "30".to_owned())];
        assert_eq!(
            merge_xft_lines(
                b"Xcursor.size: 24\nXterm*faceSize: 12\nXcursor.size: 48\n",
                &wanted,
                &["Xcursor.size"],
            ),
            (
                b"Xterm*faceSize: 12\nXcursor.size:\t30\n".to_vec(),
                vec!["Xcursor.size"]
            )
        );
    }

    #[test]
    fn users_own_xft_line_is_kept_and_its_key_is_not_written() {
        let wanted = [("Xft.antialias", "1".to_owned())];
        assert_eq!(
            merge_xft_lines(b"Xft.antialias: 0\nXterm*faceSize: 12", &wanted, &[]),
            (
                b"Xft.antialias: 0\nXterm*faceSize: 12\n".to_vec(),
                Vec::new()
            )
        );
    }

    #[test]
    fn flamewm_owned_xft_line_is_replaced_in_place() {
        let wanted = [("Xft.antialias", "0".to_owned())];
        assert_eq!(
            merge_xft_lines(
                b"Xcursor.size:\t24\nXft.antialias:\t1\n",
                &wanted,
                &["Xft.antialias"]
            ),
            (
                b"Xcursor.size:\t24\nXft.antialias:\t0\n".to_vec(),
                vec!["Xft.antialias"]
            )
        );
    }
}

impl XWaylandShellHandler for State {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.xwayland_shell
    }

    fn surface_associated(
        &mut self,
        _xwm: XwmId,
        _wl_surface: smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
        window: X11Surface,
    ) {
        let xid = window.window_id();
        // Association is delivered once per surface. A late repeat after unmap, or one for a
        // window that never mapped here, would only repeat focus, restack and hit-test work.
        if self
            .props
            .as_ref()
            .is_some_and(|props| !props.note_lifecycle(xid, SurfaceLifecycleEvent::Associate))
        {
            return;
        }
        // The wl_surface can arrive after the map request; re-apply focus so keyboard input lands.
        // A remapped XID may still hold a stale latch, so drop it before reasserting X focus.
        let focused_managed = self
            .x11_id(&window)
            .is_some_and(|id| self.focused == Some(id));
        if focused_managed {
            if let Some(props) = self.props.as_ref() {
                props.clear_focus(xid);
            }
            let associated = window.wl_surface();
            let already_focused = self
                .seat
                .get_keyboard()
                .and_then(|keyboard| keyboard.current_focus())
                .as_ref()
                .zip(associated.as_ref())
                .is_some_and(|(current, new)| current.id() == new.id());
            if already_focused {
                // Wayland focus already follows this surface: only X input focus needs reasserting.
                // This avoids a second `apply_geometry`, serial and repaint from `set_focus`.
                self.set_x11_input_focus(&window);
            } else {
                self.set_focus(self.focused);
            }
        }
        // Association may complete after mapping and changes which X surfaces are available for
        // input and restacking, even when this is not the keyboard-focused window.
        self.sync_xwayland_stacking();
        // An override-redirect window mapped before its wl_surface was associated painted nothing
        // (`render` skips an unmanaged entry with no wl_surface). A first commit that landed before
        // this association leaves no later commit to repaint it, so the association owes one paint.
        // Coalesced by the repaint flags; association happens once per surface.
        self.request_redraw();
        // Resolve pointer focus even if the pointer is still over a surface just associated.
        // Hover-only: `on_motion` would also send a relative delta (pointer minus the drifted
        // raw_pointer) to a locked client, a burst in the wrong direction after every refocus.
        self.resolve_pointer_hover();
    }
}

delegate_xwayland_shell!(State);

impl State {
    /// Whether an X11 window draws its own frame. Motif `decorations == 0` comes from smithay's
    /// `is_decorated()` (true means the client owns the frame); `_GTK_FRAME_EXTENTS` presence is
    /// read through the properties connection. Same rule as `flamewm-wm-x11` `decoration_policy`.
    fn x11_frame_is_client_side(&self, window: &X11Surface) -> bool {
        let gtk_present = self
            .props
            .as_ref()
            .is_some_and(|props| props.gtk_frame_extents_present(window.window_id()));
        crate::model::x11_client_side(window.is_decorated(), gtk_present)
    }

    /// Re-reads the X11 decoration hints for a mapped window and re-applies geometry on a change.
    fn sync_x11_decoration(&mut self, window: &X11Surface) {
        let Some(id) = self.x11_id(window) else {
            return;
        };
        let client_side = self.x11_frame_is_client_side(window);
        if self.model.set_client_side(id, client_side) {
            self.apply_geometry(id);
        }
    }
}

/// The manager that answers smithay: the live one, else the retired one after its connection closed.
fn live_or_retired<'a, T>(
    live: Option<&'a mut T>,
    retired: Option<&'a mut T>,
) -> Option<&'a mut T> {
    live.or(retired)
}

/// Moves the live manager into the retired slot when its connection closes. A missing live
/// manager leaves the existing retired one in place.
fn retire_xwm<T>(live: &mut Option<T>, retired: &mut Option<T>) {
    if let Some(wm) = live.take() {
        *retired = Some(wm);
    }
}

impl XwmHandler for State {
    fn xwm_state(&mut self, _xwm: XwmId) -> &mut X11Wm {
        // smithay's serial commit hook can run for a dying XWayland after `disconnected`; the
        // retired manager answers it. Panicking here would abort the compositor (panic = "abort").
        // Invariant: smithay only fires handlers for an X11Wm created in `start`. Events are
        // dispatched from the event loop after `start` sets `xwm`. `retire_xwm` only moves `xwm`
        // into `retired_xwm`, and `retired_xwm` is cleared only in `start` right before `xwm` is
        // set again. So once any X11Wm exists, at least one slot is Some, and both are None only
        // before the first start.
        live_or_retired(self.xwm.as_mut(), self.retired_xwm.as_mut())
            .expect("XWayland handlers fire only after `start` stored an X11Wm")
    }

    fn new_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn new_override_redirect_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn map_window_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let _step = crate::loop_turn::timed("x11_map");
        let xid = window.window_id();
        // A client can repeat a map request while the window is already in the model. Regranting
        // it reissues MapWindow plus WM_STATE and creates duplicate managed/unmanaged entries.
        if self
            .props
            .as_ref()
            .is_some_and(|props| !props.note_lifecycle(xid, SurfaceLifecycleEvent::Map))
        {
            return;
        }
        if window.set_mapped(true).is_err() {
            // The X server refused the map: the window never enters the model, and the lifecycle
            // returns to New so a later map request is handled afresh. Entering the model anyway
            // leaves a ghost that the New-state unmap/destroy early return can never remove.
            if let Some(props) = self.props.as_ref() {
                props.note_lifecycle(xid, SurfaceLifecycleEvent::Remove);
            }
            return;
        }
        flamewm_applications::launch_watch::OPENED_WINDOWS.note();
        // One batch serves both the route (kind) and the managed map's own facts and titles.
        let properties = self.props.as_ref().map(|props| props.map_properties(xid));
        let kind = properties
            .as_ref()
            .map_or(Kind::Other, |properties| properties.kind);
        match kind {
            Kind::Dock | Kind::Desktop => self.map_unmanaged(window, kind, None, None),
            Kind::Other => self.manage_x11(window, properties),
        }
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, window: X11Surface) {
        let _step = crate::loop_turn::timed("x11_map_override");
        let xid = window.window_id();
        // Popups, menus and tooltips map frequently. A repeated MapNotify for the same XID needs
        // no new property read, watch, strut reflow or restack.
        if self
            .props
            .as_ref()
            .is_some_and(|props| !props.note_lifecycle(xid, SurfaceLifecycleEvent::Map))
        {
            return;
        }
        // Type, fullscreen state and corner radius come from one batch (one round trip). The batch
        // runs before `map_unmanaged` selects property notifications, as the separate reads did.
        let facts = self.props.as_ref().map(|props| props.window_facts(xid));
        let kind = facts.map_or(Kind::Other, |facts| facts.kind);
        let evidence = facts.map_or((false, false), |facts| {
            (facts.explicit_fullscreen, facts.menu_like)
        });
        // An override-redirect game that is fullscreen by intent is placed on its output; menus and
        // every other untyped-fullscreen window keep their own geometry.
        let placed = if kind == Kind::Other {
            self.or_fullscreen_step(&window, evidence).0
        } else {
            None
        };
        self.map_unmanaged(window, kind, placed, facts.map(|facts| facts.corner_radius));
    }

    fn property_notify(&mut self, _xwm: XwmId, window: X11Surface, property: WmWindowProperty) {
        let _step = crate::loop_turn::timed("x11_property");
        match property {
            WmWindowProperty::MotifHints => self.sync_x11_decoration(&window),
            // smithay has already re-read `_NET_WM_NAME`/`WM_NAME` into the surface before this call. Titles were
            // read only at manage time before, so a `cd` or a tab switch never reached the titlebar or taskbar.
            WmWindowProperty::Title => {
                if let Some(id) = self.x11_id(&window) {
                    let title =
                        title_from_values(&[window.title().into_bytes()]).unwrap_or_default();
                    self.store_window_title(id, title);
                }
            }
            // A changed WM_NORMAL_HINTS can move the minimum. The model must hear it, or a snapped tile
            // could shrink below what the client can draw. Unmanaged windows have no model entry.
            WmWindowProperty::NormalHints => {
                if let Some(id) = self.x11_id(&window) {
                    self.sync_client_min_for(id);
                }
            }
            _ => {}
        }
    }

    fn unmapped_window(&mut self, _xwm: XwmId, window: X11Surface) {
        self.forget_x11(&window);
    }

    fn destroyed_window(&mut self, _xwm: XwmId, window: X11Surface) {
        self.forget_x11(&window);
    }

    fn configure_request(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _reorder: Option<Reorder>,
    ) {
        // Managed windows keep the model geometry. Unmanaged windows get what they asked for. Both
        // are logical: Smithay divided the request by the client scale before it got here.
        if let Some(id) = self.x11_id(&window)
            && self.grant_x11_size_request(id, (w, h))
        {
            return;
        }
        let geometry = if let Some(managed) = self.x11_id(&window).and_then(|id| self.model.get(id))
        {
            managed_x11_geometry(&window, managed, (w, h))
        } else {
            let current = window.geometry();
            Rectangle::<i32, Logical>::new(
                Point::from((x.unwrap_or(current.loc.x), y.unwrap_or(current.loc.y))),
                Size::from((
                    request_extent(w, current.size.w),
                    request_extent(h, current.size.h),
                )),
            )
        };
        self.configure_x11(&window, geometry);
    }

    fn configure_notify(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        _geometry: Rectangle<i32, Logical>,
        _above: Option<X11Window>,
    ) {
        // smithay tracks geometry on the surface; rendering reads it on each frame. Dock struts
        // are private X properties, so their owner boundary refreshes the cached work area here.
        // A Dock's stamp row reads its live surface geometry, which smithay already updated:
        // bump the stamp generation for any unmanaged entry so the cache re-compares exactly.
        if self
            .unmanaged
            .iter()
            .any(|entry| entry.surface.window_id() == window.window_id())
        {
            self.bump_stamp_generation();
        }
        self.refresh_dock_strut(&window);
        // An override-redirect game that changes its mode re-decides its fullscreen placement. Only the
        // windows that could change state are re-read: placed ones, and ones whose size now equals an
        // output size. Every other menu or tooltip costs no property round trip.
        self.reevaluate_or_placement(&window, false);
        // A managed window's size can change `window_stretch`. Bump the pointer focus revision so a
        // resting pointer re-keys its stationary refresh (superset of "size changed": no old size kept).
        if self.x11_id(&window).is_some() {
            self.focus_revision.surfaces = self.focus_revision.surfaces.wrapping_add(1);
        }
    }

    fn move_request(&mut self, _xwm: XwmId, window: X11Surface, _button: u32) {
        if !self.x11_client_grab_allowed(&window) {
            return;
        }
        let Some(id) = self.x11_id(&window) else {
            return;
        };
        self.refresh_dock_struts();
        if let Some(managed) = self.model.get(id).cloned() {
            self.begin_pointer_grab(Grab::move_window(
                id,
                (self.pointer.x, self.pointer.y),
                &managed,
                false,
                true,
            ));
        }
    }

    fn resize_request(&mut self, _xwm: XwmId, window: X11Surface, _button: u32, edge: ResizeEdge) {
        if !self.x11_client_grab_allowed(&window) {
            return;
        }
        let Some(id) = self.x11_id(&window) else {
            return;
        };
        if let Some(managed) = self.model.get(id).cloned() {
            self.begin_pointer_grab(Grab::Resize {
                id,
                pointer: (self.pointer.x, self.pointer.y),
                start: managed.rect,
                edge: xwm_edge(edge),
                client_owned: true,
            });
        }
    }

    fn maximize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(id) = self.x11_id(&window) {
            self.set_maximized_id(id, true);
        }
    }

    fn unmaximize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(id) = self.x11_id(&window) {
            self.set_maximized_id(id, false);
        }
    }

    fn fullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        self.x11_fullscreen_or_state(&window, true);
    }

    fn unfullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        self.x11_fullscreen_or_state(&window, false);
    }

    fn minimize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        // ICCCM `WM_CHANGE_STATE(IconicState)` (XIconifyWindow): the same entry point as the xdg
        // request. The EWMH/ICCCM publication follows the model in `sync_x11_minimized`.
        if let Some(id) = self.x11_id(&window) {
            self.client_minimize_window(id);
        }
    }

    fn unminimize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        // ICCCM `WM_CHANGE_STATE(NormalState)`: deiconify in place. Focus and desktop stay as they
        // are, as in the native X11 WM's `restore_minimized_in_place`.
        if let Some(id) = self.x11_id(&window) {
            self.model.restore(id);
            self.request_redraw();
        }
    }

    fn send_selection(
        &mut self,
        _xwm: XwmId,
        selection: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
    ) {
        // Locked: no client reads the selection. Dropping `fd` gives the reader EOF.
        if !crate::clipboard::history_visible(self.session_locked) {
            return;
        }
        // Kept text (an owner that exited, or one re-published by the compositor) has no client
        // source to ask: serve it from the slot exactly like the Wayland-side handler does.
        if let Some(bytes) = self.compat.clipboard.slot(selection).bytes(&mime_type) {
            crate::clipboard::write_off_loop(bytes, fd);
            return;
        }
        let result = match selection {
            SelectionTarget::Clipboard => {
                request_data_device_client_selection(&self.seat, mime_type, fd)
                    .map_err(|e| e.to_string())
            }
            SelectionTarget::Primary => request_primary_client_selection(&self.seat, mime_type, fd)
                .map_err(|e| e.to_string()),
        };
        if let Err(error) = result {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: {selection:?} request from X11 failed: {error}"
            );
        }
    }

    fn allow_selection_access(&mut self, _xwm: XwmId, selection: SelectionTarget) -> bool {
        let focused = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus());
        let focused_x11 = focused.is_some_and(|surface| self.is_x11_surface(&surface));
        x11_may_read_selection(selection, focused_x11)
    }

    fn new_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_types: Vec<String>) {
        // An X11 owner picks its TARGETS list: bound what is offered to every Wayland client.
        let mime_types: Vec<String> = mime_types
            .into_iter()
            .filter(|mime| mime.len() <= 256)
            .take(64)
            .collect();
        // X11 owns the selection now: any text kept from a Wayland owner is stale.
        self.compat.clipboard.slot_mut(selection).clear();
        // Locked: the X11 mime list is not published. Withdrawn once Smithay has stored the new owner,
        // as the Wayland path does (`read_client_selection`).
        if !crate::clipboard::history_visible(self.session_locked) {
            self.loop_handle
                .insert_idle(move |state| state.withdraw_while_locked(selection));
            return;
        }
        // Read the owner's targets and keep them, so the text outlives the X11 client that copied it.
        self.read_x11_selection(selection, &mime_types);
        match selection {
            SelectionTarget::Clipboard => {
                set_data_device_selection(&self.display, &self.seat, mime_types, ());
            }
            SelectionTarget::Primary => {
                set_primary_selection(&self.display, &self.seat, mime_types, ());
            }
        }
    }

    fn cleared_selection(&mut self, _xwm: XwmId, selection: SelectionTarget) {
        // Only a compositor-owned Wayland selection is an X11 mirror. A client-owned one is a newer Wayland
        // copy, and an empty one has nothing to clear. This NONE can also be the echo of our own release
        // (`new_selection(None)` on a Wayland clear) that arrives after a newer copy was claimed. Acting on it
        // would clear that copy and cancel its read, so it is ignored.
        let mirrored = match selection {
            SelectionTarget::Clipboard => {
                current_data_device_selection_userdata(&self.seat).is_some()
            }
            SelectionTarget::Primary => current_primary_selection_userdata(&self.seat).is_some(),
        };
        if !mirrored {
            return;
        }
        // The X11 owner exited after its text was kept: the compositor keeps serving it. The X side claims
        // the selection again, so X clients still find it (Smithay sends no owner for a dead client).
        if self.compat.clipboard.slot(selection).holds_targets() {
            let offers = self.compat.clipboard.slot(selection).offers();
            if let Some(xwm) = self.xwm.as_mut()
                && let Err(error) = xwm.new_selection(selection, Some(offers))
            {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: keeping the X11 {selection:?} text failed: {error}"
                );
            }
            return;
        }
        self.compat.clipboard.slot_mut(selection).clear();
        match selection {
            SelectionTarget::Clipboard => clear_data_device_selection(&self.display, &self.seat),
            SelectionTarget::Primary => clear_primary_selection(&self.display, &self.seat),
        }
    }

    fn disconnected(&mut self, _xwm: XwmId) {
        retire_xwm(&mut self.xwm, &mut self.retired_xwm);
        // A selection mirrored from an X11 owner is compositor-owned and points at a dead owner, so a
        // Wayland paste would hit a dropped fd. Clear only those: a Wayland client's selection is
        // client-owned (no compositor user data), and kept text re-published by the compositor still
        // has bytes in its slot. Cleared after `xwm` is None so the handler does not re-enter the XWM.
        if current_data_device_selection_userdata(&self.seat).is_some()
            && self
                .compat
                .clipboard
                .slot(SelectionTarget::Clipboard)
                .offers()
                .is_empty()
        {
            clear_data_device_selection(&self.display, &self.seat);
        }
        if current_primary_selection_userdata(&self.seat).is_some()
            && self
                .compat
                .clipboard
                .slot(SelectionTarget::Primary)
                .offers()
                .is_empty()
        {
            clear_primary_selection(&self.display, &self.seat);
        }
        // XWayland is gone, so no later spawn may inherit a DISPLAY that points at a dead server;
        // `None` is the documented native-Wayland child case.
        self.display_number = None;
        // Destroy/unmap events no longer arrive for the managed X11 clients, so forget each one the
        // same way `destroyed_window` would. Collect clones first: `forget_x11` mutates `self.x11`.
        // Override-redirect and dock entries die with the server too: left behind they would keep
        // their struts reserved and stay in the scene.
        let dead: Vec<X11Surface> = self
            .x11
            .iter()
            .map(|(_, window)| window.clone())
            .chain(self.unmanaged.iter().map(|entry| entry.surface.clone()))
            .collect();
        for window in &dead {
            self.forget_x11(window);
        }
        // The duplicated calloop fd observes peer closure and removes its source; dropping Props
        // here also prevents a late queued property event from mutating state after XWayland ends.
        self.props = None;
        self.xdnd = None;
        // The shell, the desktop and most applications were X11 clients of that server: staying up
        // leaves a black screen with a pointer. Ending the session returns to the login screen.
        flamewm_api::diag_eprintln!("flamewm-wayland: XWayland is gone; ending the session");
        self.loop_signal.stop();
    }
}

/// Whether an X11 client may read a Wayland-owned selection. Smithay asks this for every X11 read of
/// a selection proxied from Wayland (`CLIPBOARD` and `PRIMARY`, both bridged above). Smithay 0.7 does
/// not pass the requesting X window, so the gate uses the only identity available: the keyboard
/// focus. Reads are allowed only while an X11 surface holds keyboard focus. Selections owned by an X
/// client never reach this callback: X server routes those reads directly between X clients.
const fn x11_may_read_selection(selection: SelectionTarget, focused_x11: bool) -> bool {
    matches!(
        selection,
        SelectionTarget::Clipboard | SelectionTarget::Primary
    ) && focused_x11
}

/// Edge flags for an XWM `_NET_WM_MOVERESIZE` resize request.
fn xwm_edge(edge: ResizeEdge) -> Edge {
    let (left, right, top, bottom) = match edge {
        ResizeEdge::Top => (false, false, true, false),
        ResizeEdge::Bottom => (false, false, false, true),
        ResizeEdge::Left => (true, false, false, false),
        ResizeEdge::Right => (false, true, false, false),
        ResizeEdge::TopLeft => (true, false, true, false),
        ResizeEdge::TopRight => (false, true, true, false),
        ResizeEdge::BottomLeft => (true, false, false, true),
        ResizeEdge::BottomRight => (false, true, false, true),
    };
    Edge {
        left,
        right,
        top,
        bottom,
    }
}

#[cfg(test)]
mod selection_tests {
    use super::x11_may_read_selection;
    use smithay::wayland::selection::SelectionTarget;

    #[test]
    fn x11_reads_need_an_x11_focused_surface_for_clipboard_and_primary() {
        for selection in [SelectionTarget::Clipboard, SelectionTarget::Primary] {
            assert!(
                x11_may_read_selection(selection, true),
                "{selection:?} focused X11 read"
            );
            assert!(
                !x11_may_read_selection(selection, false),
                "{selection:?} unfocused read"
            );
        }
    }
}

#[cfg(test)]
mod dock_poll_tests {
    use super::{DOCK_POLL_INTERVAL, dock_poll_due};
    use std::time::{Duration, Instant};

    #[test]
    fn first_polling_read_is_always_due() {
        assert!(dock_poll_due(None, Instant::now(), DOCK_POLL_INTERVAL));
    }

    #[test]
    fn polling_reads_are_spaced_by_the_interval() {
        let start = Instant::now();
        let interval = Duration::from_millis(250);
        assert!(!dock_poll_due(
            Some(start),
            start + Duration::from_millis(249),
            interval
        ));
        assert!(dock_poll_due(Some(start), start + interval, interval));
        assert_eq!(DOCK_POLL_INTERVAL, interval);
    }
}

#[cfg(test)]
mod window_material_tests {
    use super::parse_window_material;

    #[test]
    fn missing_or_malformed_material_uses_defaults() {
        assert_eq!(parse_window_material(&[]), (100, 0));
        assert_eq!(parse_window_material(&[50]), (100, 0));
    }

    #[test]
    fn material_values_are_clamped_independently() {
        assert_eq!(parse_window_material(&[140, 25]), (100, 25));
        assert_eq!(parse_window_material(&[0, u32::MAX]), (0, 100));
    }
}

#[cfg(test)]
mod stacking_tests {
    use super::{is_strut_property, replace_strut, x11_stacking_order};
    use crate::model::{Mode, Rect, WindowModel};
    use crate::state::refit_model_placements;
    use flamewm_window_core::SnapTarget;

    #[test]
    #[allow(clippy::assert_is_empty)]
    fn adding_and_removing_dock_strut_reflows_snapped_geometry() {
        let output = Rect::new(0, 0, 1350, 641);
        let floating = Rect::new(80, 80, 600, 400);
        let mut model = WindowModel::new(1);
        model.configure(false, 0);
        model.add(1, floating, 0);
        model.snap_to(1, SnapTarget::BottomRightQuarter, output, floating, (0, 0));
        assert_eq!(
            model.get(1).unwrap().rect.y + model.get(1).unwrap().rect.h,
            641
        );

        let mut cached = None;
        assert!(replace_strut(&mut cached, Some([0, 0, 0, 48])));
        let work = crate::state::reserve_struts(output, cached.into_iter());
        assert_eq!(
            refit_model_placements(&mut model, output, work, |_| true),
            [1]
        );
        let snapped_area = work;
        let unchanged = model.get(1).unwrap().clone();
        assert!(
            refit_model_placements(&mut model, snapped_area, snapped_area, |_| true).is_empty()
        );
        assert_eq!(model.get(1), Some(&unchanged));
        let snapped = model.get(1).unwrap();
        assert_eq!(snapped.mode, Mode::Snapped(SnapTarget::BottomRightQuarter));
        assert_eq!(snapped.rect.y + snapped.rect.h, 593);
        assert_eq!(snapped.restore, floating);

        assert!(replace_strut(&mut cached, None));
        let work = crate::state::reserve_struts(output, cached.into_iter());
        assert_eq!(work, output);
        assert_eq!(
            refit_model_placements(&mut model, snapped_area, work, |_| true),
            [1]
        );
        let snapped = model.get(1).unwrap();
        assert_eq!(snapped.mode, Mode::Snapped(SnapTarget::BottomRightQuarter));
        assert_eq!(snapped.rect.y + snapped.rect.h, output.y + output.h);
        assert_eq!(snapped.restore, floating);
    }

    #[test]
    fn layer_bottom_zone_change_refits_placed_geometry() {
        let output = Rect::new(0, 0, 1350, 641);
        let start = Rect::new(80, 80, 600, 400);
        let layer_work = Rect::new(0, 0, output.w, output.h - 48);
        let mut model = WindowModel::new(1);
        model.configure(false, 0);
        model.add(1, start, 0);
        model.snap_to(1, SnapTarget::BottomRightQuarter, output, start, (0, 0));

        assert_eq!(
            refit_model_placements(&mut model, output, layer_work, |_| true),
            [1]
        );
        let placed = model.get(1).unwrap();
        assert_eq!(placed.mode, Mode::Snapped(SnapTarget::BottomRightQuarter));
        assert_eq!(placed.rect.y + placed.rect.h, layer_work.y + layer_work.h);
        assert_eq!(placed.restore, start);
    }

    #[test]
    fn only_strut_property_atoms_trigger_dock_refresh() {
        let strut = 10;
        let strut_partial = 11;
        assert!(is_strut_property(strut, strut, strut_partial));
        assert!(is_strut_property(strut_partial, strut, strut_partial));
        assert!(!is_strut_property(12, strut, strut_partial));
    }

    #[test]
    fn cached_dock_strut_replacement_reports_only_real_changes() {
        let initial = Some([0, 0, 0, 48]);
        let mut cached = initial;
        assert!(!replace_strut(&mut cached, initial));
        assert_eq!(cached, initial);

        let updated = Some([0, 0, 0, 52]);
        assert!(replace_strut(&mut cached, updated));
        assert_eq!(cached, updated);
        assert!(replace_strut(&mut cached, None));
        assert_eq!(cached, None);
    }

    #[test]
    fn docks_are_restacked_above_desktops_and_managed_x11_windows() {
        let order: Vec<u32> = x11_stacking_order([5], [10], [20, 21], [30]).collect();
        assert_eq!(order, [5, 10, 20, 21, 30]);
        assert_eq!(
            order.last(),
            Some(&30),
            "the foreground panel must be the top X11 input target"
        );
    }

    #[test]
    fn clearing_visible_stack_and_unmapping_windows_rebuilds_remaining_order() {
        // A cleared/empty visible model stack leaves managed windows hidden below the desktop;
        // it must not leave a formerly visible X11 window above the desktop.
        let cleared: Vec<u32> = x11_stacking_order([5, 6], [10], [], [30]).collect();
        assert_eq!(cleared, [5, 6, 10, 30]);

        // An unmapped managed or unmanaged surface is absent on the next complete restack.
        let after_unmap: Vec<u32> = x11_stacking_order([5], [10], [20], []).collect();
        assert_eq!(after_unmap, [5, 10, 20]);
        assert!(!after_unmap.contains(&30));
    }

    #[test]
    fn a_dock_hidden_under_a_fullscreen_cover_stacks_beneath_the_game() {
        // The Dock under an active fullscreen cover goes in the beneath group (ids 10 below, 11 hidden dock,
        // 12 unfocused game), so the visible game 20 is above it. Only the unhidden Dock 30 stays above.
        let order: Vec<u32> = x11_stacking_order([], [10, 11, 12], [20], [30]).collect();
        assert_eq!(order, [10, 11, 12, 20, 30]);
        let game_pos = order.iter().position(|&xid| xid == 20).unwrap();
        let hidden_dock_pos = order.iter().position(|&xid| xid == 11).unwrap();
        assert!(
            hidden_dock_pos < game_pos,
            "a Dock under the fullscreen game must not be the X11 pointer target over it"
        );
    }
}

#[cfg(test)]
mod request_dedup_tests {
    use super::{
        STRUT_EVENT_BUDGET, drain_budget_done, focus_request_needed, forget_indexed_id,
        same_geometry, title_from_values,
    };
    use smithay::utils::{Logical, Rectangle};
    use std::collections::HashMap;

    #[test]
    fn repeated_x11_focus_target_is_dropped_but_a_change_is_sent() {
        assert!(!focus_request_needed(Some(0x20), 0x20, false));
        assert!(focus_request_needed(None, 0x20, false));
        assert!(focus_request_needed(Some(0x20), 0x21, false));
    }

    #[test]
    fn explicit_activation_always_sends_x_input_focus() {
        // Focus can move behind the latch (popup map or unmap, other clients), so an activation
        // must reach X even when the latch still names the target.
        assert!(focus_request_needed(Some(0x20), 0x20, true));
        assert!(focus_request_needed(None, 0x20, true));
        assert!(focus_request_needed(Some(0x21), 0x20, true));
    }

    #[test]
    fn title_prefers_net_wm_name_and_falls_back_to_legacy_name() {
        assert_eq!(
            title_from_values(&[b"UTF8\0".to_vec(), b"Legacy".to_vec()]).as_deref(),
            Some("UTF8")
        );
        assert_eq!(
            title_from_values(&[Vec::new(), b"  Legacy\0extra".to_vec()]).as_deref(),
            Some("Legacy")
        );
        assert_eq!(title_from_values(&[b"\0".to_vec(), b"\n".to_vec()]), None);
    }

    #[test]
    fn late_unmap_does_not_erase_a_reused_xid_index_entry() {
        let mut index = HashMap::new();
        index.insert(0x30, 7_u64);
        assert!(forget_indexed_id(&mut index, 0x30, 7));
        assert_eq!(index.len(), 0);

        // Remap reuses the XID with a new internal id; an old unmap for XID 0x30 must not clear it.
        index.insert(0x30, 8);
        assert!(!forget_indexed_id(&mut index, 0x30, 7));
        assert_eq!(index.get(&0x30), Some(&8));
        assert!(forget_indexed_id(&mut index, 0x30, 8));
    }

    #[test]
    fn placement_reread_skipped_only_when_placed_and_unchanged() {
        use super::placement_reread_needed;
        use crate::model::Rect;
        let probe = Rect::new(0, 0, 1920, 1080);
        let output = Rect::new(0, 0, 1920, 1080);
        let key = Some((probe, output));
        // Placed and identical to the last evaluation: no property read.
        assert!(!placement_reread_needed(key, probe, output, true));
        // Unplaced windows always re-evaluate, even with an identical key.
        assert!(placement_reread_needed(key, probe, output, false));
        // First evaluation, or a changed probe or output, must re-read.
        assert!(placement_reread_needed(None, probe, output, true));
        let moved = Rect::new(10, 0, 1920, 1080);
        assert!(placement_reread_needed(key, moved, output, true));
        let other_output = Rect::new(0, 0, 2560, 1440);
        assert!(placement_reread_needed(key, probe, other_output, true));
    }

    #[test]
    fn property_event_drain_is_bounded() {
        assert!(!drain_budget_done(0));
        assert!(!drain_budget_done(STRUT_EVENT_BUDGET - 1));
        assert!(drain_budget_done(STRUT_EVENT_BUDGET));
        assert!(drain_budget_done(STRUT_EVENT_BUDGET + 1));
    }

    #[test]
    fn identical_configure_geometry_is_a_noop() {
        let current = Rectangle::<i32, Logical>::new((10, 20).into(), (300, 200).into());
        assert!(same_geometry(
            current,
            Rectangle::new((10, 20).into(), (300, 200).into())
        ));
        assert!(!same_geometry(
            current,
            Rectangle::new((10, 20).into(), (301, 200).into())
        ));
        assert!(!same_geometry(
            current,
            Rectangle::new((11, 20).into(), (300, 200).into())
        ));
    }
}

#[cfg(test)]
mod rootless_lifecycle_tests {
    use super::{
        SurfaceLifecycle, SurfaceLifecycleEvent, configure_is_noop, focus_after_non_x11,
        focus_after_remove, focus_request_needed, lifecycle_transition,
    };
    use smithay::utils::{Logical, Rectangle};

    #[test]
    fn map_associate_unmap_and_xid_reuse_are_one_transition_each() {
        let (state, changed) =
            lifecycle_transition(SurfaceLifecycle::New, SurfaceLifecycleEvent::Map);
        assert_eq!(state, SurfaceLifecycle::Mapped);
        assert!(changed);

        assert_eq!(
            lifecycle_transition(state, SurfaceLifecycleEvent::Map),
            (SurfaceLifecycle::Mapped, false),
            "a repeated map request must not regrant or duplicate the window"
        );
        let (state, changed) = lifecycle_transition(state, SurfaceLifecycleEvent::Associate);
        assert_eq!(state, SurfaceLifecycle::Associated);
        assert!(changed);
        assert_eq!(
            lifecycle_transition(state, SurfaceLifecycleEvent::Associate),
            (SurfaceLifecycle::Associated, false),
            "a repeated associate must not reissue focus, restack or hit test"
        );

        let (state, changed) = lifecycle_transition(state, SurfaceLifecycleEvent::Remove);
        assert_eq!(state, SurfaceLifecycle::New);
        assert!(changed);
        assert_eq!(
            lifecycle_transition(state, SurfaceLifecycleEvent::Remove),
            (SurfaceLifecycle::New, false),
            "destroy after unmap is stale"
        );
        assert_eq!(
            lifecycle_transition(state, SurfaceLifecycleEvent::Map),
            (SurfaceLifecycle::Mapped, true),
            "a reused XID must map from scratch"
        );
    }

    #[test]
    fn association_before_map_is_ignored() {
        assert_eq!(
            lifecycle_transition(SurfaceLifecycle::New, SurfaceLifecycleEvent::Associate),
            (SurfaceLifecycle::New, false)
        );
    }

    #[test]
    fn unmap_remap_refocus_reasserts_x_input_focus() {
        let mut last_focus = Some(0x20_u32);
        assert!(!focus_request_needed(last_focus, 0x20, false));
        // Unmap clears the latch so the same XID can take focus after it maps again.
        last_focus = focus_after_remove(last_focus, 0x20);
        assert_eq!(last_focus, None);
        assert!(focus_request_needed(last_focus, 0x20, false));
        // Once the refocus is applied, ordinary non-activation repeats are still suppressed.
        last_focus = Some(0x20);
        assert!(!focus_request_needed(last_focus, 0x20, false));
    }

    #[test]
    fn focus_leaving_x11_invalidates_the_latch() {
        assert_eq!(focus_after_non_x11(Some(0x20), Some(0x20)), Some(0x20));
        assert_eq!(focus_after_non_x11(Some(0x20), None), None);
        assert_eq!(focus_after_non_x11(Some(0x20), Some(0x21)), None);
        assert_eq!(focus_after_non_x11(None, None), None);
    }

    #[test]
    fn cached_configure_geometry_suppresses_repeat_but_bbox_does_not() {
        let requested = Rectangle::<i32, Logical>::new((80, 100).into(), (640, 480).into());
        let applied = Rectangle::new((80, 100).into(), (640, 480).into());
        assert!(configure_is_noop(Some(applied), requested));
        assert!(!configure_is_noop(None, requested));
        assert!(
            !configure_is_noop(
                Some(Rectangle::new((0, 0).into(), (640, 480).into())),
                requested
            ),
            "a zero-origin buffer bbox is not the applied window rect"
        );
        assert!(
            !configure_is_noop(
                Some(Rectangle::new((81, 100).into(), (640, 480).into())),
                requested
            ),
            "a moved rect must still be configured"
        );
    }
}

#[cfg(test)]
mod compositor_claim_tests {
    use super::{CompositorClaim, compositor_claim_message, owner_xid};

    #[test]
    fn zero_owner_is_no_owner() {
        assert_eq!(owner_xid(0), None);
        assert_eq!(owner_xid(0x42), Some(0x42));
    }

    #[test]
    fn displacing_a_foreign_owner_is_reported_as_displacement_not_refusal() {
        let message = compositor_claim_message(CompositorClaim::Owned {
            displaced: Some(0x77),
        });
        assert!(message.contains("active"));
        assert!(message.contains("displaced foreign owner 0x77"));
        assert!(!message.contains("refused"));
    }

    #[test]
    fn refused_claim_names_the_kept_owner_and_never_claims_active() {
        let message = compositor_claim_message(CompositorClaim::Refused { owner: Some(0x99) });
        assert!(message.contains("refused"));
        assert!(message.contains("kept owner 0x99"));
        assert!(!message.contains("active"));
        assert_eq!(
            compositor_claim_message(CompositorClaim::Refused { owner: None }),
            "XWayland ARGB compositor selection refused; X server kept owner none"
        );
    }

    #[test]
    fn clean_claim_is_active_without_displacement_text() {
        assert_eq!(
            compositor_claim_message(CompositorClaim::Owned { displaced: None }),
            "XWayland ARGB compositor selection active"
        );
    }
}

#[cfg(test)]
mod xwayland_failure_decision_tests {
    use super::{XWAYLAND_START_LIMIT, xwayland_failure_decision};

    #[test]
    fn missing_binary_crash_or_exit_keeps_wayland_only_with_one_report_and_no_restart() {
        // One failed start consumed the budget; nothing has been reported yet. Every failure
        // cause (missing binary, crash, early exit) funnels through this same decision.
        let decision = xwayland_failure_decision(XWAYLAND_START_LIMIT, false);
        assert!(decision.continue_wayland_only);
        assert!(decision.report_failure);
        assert!(!decision.restart);
    }

    #[test]
    fn a_failure_is_never_reported_twice() {
        let decision = xwayland_failure_decision(XWAYLAND_START_LIMIT, true);
        assert!(!decision.report_failure);
        assert!(decision.continue_wayland_only);
        assert!(!decision.restart);
    }

    #[test]
    fn restart_budget_is_bounded_for_any_attempt_count() {
        assert!(xwayland_failure_decision(0, false).restart);
        for attempts in [XWAYLAND_START_LIMIT, XWAYLAND_START_LIMIT + 1, u32::MAX] {
            assert!(!xwayland_failure_decision(attempts, false).restart);
        }
    }
}

#[cfg(test)]
mod x11_request_counter_tests {
    use super::{
        CONFIGURE_WINDOW, EVENT_MASK_SELECTIONS, PROPERTY_READS, PROPERTY_WRITES,
        READ32_MANY_GROUPS, RESTACKS, SET_INPUT_FOCUS, X11Counter, raise_sends_configure,
    };

    #[test]
    fn counters_are_opt_in_and_count_exactly() {
        let counters: &[&X11Counter] = &[
            &PROPERTY_READS,
            &PROPERTY_WRITES,
            &SET_INPUT_FOCUS,
            &CONFIGURE_WINDOW,
            &RESTACKS,
            &EVENT_MASK_SELECTIONS,
            &READ32_MANY_GROUPS,
        ];
        for counter in counters {
            if !flamewm_profiler::enabled() {
                // Exercise the production entry points through the disabled branch.
                counter.hit();
                counter.add(7);
            }
            counter.hit_when(false);
            counter.add_when(false, 7);
            assert!(
                counter.slot.get().is_none(),
                "{} initialized while profiling off",
                counter.label
            );
            assert_eq!(counter.observed(), 0, "{} counted while off", counter.label);
        }
        for counter in counters {
            counter.hit_when(true);
            counter.add_when(true, 4);
            assert_eq!(counter.observed(), 5, "{} count mismatch", counter.label);
            assert!(
                counter.slot.get().is_some(),
                "{} not initialized while profiling on",
                counter.label
            );
        }
        if flamewm_profiler::enabled() {
            let start = PROPERTY_READS.observed();
            PROPERTY_READS.hit();
            PROPERTY_READS.add(2);
            assert_eq!(PROPERTY_READS.observed(), start + 3);
        }
    }

    #[test]
    fn raise_top_noop_does_not_count_a_configure_window() {
        let xid = 0x1234;
        assert!(!raise_sends_configure(Some(xid), xid));
        assert!(raise_sends_configure(None, xid));
        assert!(raise_sends_configure(Some(0x5678), xid));
    }
}

#[cfg(test)]
mod retired_xwm_tests {
    use super::{live_or_retired, retire_xwm, strut_from_values};

    #[test]
    fn hook_prefers_live_manager_then_falls_back_to_retired() {
        let (mut live, mut retired) = (Some(1_u8), Some(2_u8));
        assert_eq!(
            live_or_retired(live.as_mut(), retired.as_mut()),
            Some(&mut 1)
        );
        let mut none: Option<u8> = None;
        assert_eq!(
            live_or_retired(none.as_mut(), retired.as_mut()),
            Some(&mut 2)
        );
        assert_eq!(live_or_retired(none.as_mut(), None::<&mut u8>), None);
    }

    #[test]
    fn disconnect_retires_manager_and_keeps_hook_answerable() {
        let (mut live, mut retired) = (Some(7_u8), None);
        retire_xwm(&mut live, &mut retired);
        assert_eq!(live, None);
        assert_eq!(retired, Some(7));
        // A second disconnect with no live manager keeps the retired one.
        retire_xwm(&mut live, &mut retired);
        assert_eq!(retired, Some(7));
        // A new XWayland start clears the slot, as `start` does with `retired_xwm = None`.
        retired = None;
        assert_eq!(live_or_retired(live.as_mut(), retired.as_mut()), None);
    }

    #[test]
    fn oversized_strut_values_clamp_instead_of_wrapping_negative() {
        assert_eq!(
            strut_from_values(&[u32::MAX, 0, 40, 0], &[]),
            Some([i32::MAX, 0, 40, 0])
        );
    }
}

#[cfg(test)]
mod stack_compare_tests {
    use super::{order_matches, x11_stacking_order};

    #[test]
    fn unchanged_order_matches_without_collecting() {
        let last = [5u32, 10, 20, 30];
        assert!(order_matches(
            &last,
            x11_stacking_order([5], [10], [20], [30])
        ));
    }

    #[test]
    fn any_difference_in_length_or_value_is_a_change() {
        let last = [5u32, 10, 20, 30];
        assert!(!order_matches(
            &last,
            x11_stacking_order([5], [10], [20], [])
        ));
        assert!(!order_matches(
            &last,
            x11_stacking_order([5], [10], [21], [30])
        ));
        assert!(!order_matches(
            &last,
            x11_stacking_order([5], [10], [20, 30, 40], [])
        ));
        assert!(!order_matches(&[], x11_stacking_order([5], [], [], [])));
        assert!(order_matches(&[], std::iter::empty::<u32>()));
    }
}
