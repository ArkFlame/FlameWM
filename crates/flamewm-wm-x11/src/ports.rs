//! Window, workspace, input, application, session and shortcut ports plus the
//! window-snapshot responsibility for the X11 desktop adapter.
//!
//! Split from `lib.rs`: the facade keeps connection state, the shared property
//! helpers, and the pure derivation functions its tests exercise. `use super::*`
//! keeps the existing `X11Desktop` helpers and imports in scope; no behaviour or
//! visual result changes. This mirrors the facade pattern in
//! `.vendor/smithay-master/src/desktop/wayland/popup/mod.rs`
//! (`mod grab; mod manager; pub use grab::*; pub use manager::*;`).

use super::*;
use x11rb::cookie::Cookie;
use x11rb::errors::ReplyError;
use x11rb::protocol::ErrorKind;
use x11rb::protocol::xproto::{GetGeometryReply, GetPropertyReply, QueryTreeReply};

/// Longest window title kept from a client, in bytes.
const MAX_TITLE_BYTES: usize = 1024;

/// Longest client-owned window property read, in 32-bit units (16 KiB). A client can store a
/// property of hundreds of MiB; reading it whole per snapshot would allocate that much in the WM.
pub(crate) const MAX_CLIENT_PROPERTY_LONGS: u32 = 4096;

/// A window-snapshot stage failure. `Skip` is an X request that raced a window the
/// client destroyed (`BadWindow` and friends); `Fatal` is everything else, including a
/// dead connection, and must reach the caller.
enum WindowSnapshotError {
    Skip(FlameError),
    Fatal(FlameError),
}

impl WindowSnapshotError {
    fn into_error(self) -> FlameError {
        match self {
            Self::Skip(error) | Self::Fatal(error) => error,
        }
    }
}

impl From<FlameError> for WindowSnapshotError {
    fn from(error: FlameError) -> Self {
        Self::Fatal(error)
    }
}

impl From<WindowSnapshotError> for FlameError {
    fn from(error: WindowSnapshotError) -> Self {
        error.into_error()
    }
}

/// Error kinds a request raises when its target was destroyed or unmapped first.
fn is_destroyed_window_kind(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::Window | ErrorKind::Drawable | ErrorKind::Pixmap | ErrorKind::Match
    )
}

/// Classifies a failed X request: a destroyed-window race is skipped, everything else
/// (notably `ConnectionError`, a dead X connection) is fatal.
fn classify_reply_error(error: impl Into<ReplyError>) -> WindowSnapshotError {
    let error: ReplyError = error.into();
    let raced = matches!(
        &error,
        ReplyError::X11Error(x11) if is_destroyed_window_kind(x11.error_kind)
    );
    let error = FlameError::io(error);
    if raced {
        WindowSnapshotError::Skip(error)
    } else {
        WindowSnapshotError::Fatal(error)
    }
}

/// One managed window's property requests, sent but not yet awaited.
struct WindowPropRequests<'a> {
    states: Cookie<'a, Rc<RustConnection>, GetPropertyReply>,
    types: Cookie<'a, Rc<RustConnection>, GetPropertyReply>,
    desktop: Cookie<'a, Rc<RustConnection>, GetPropertyReply>,
    name: Option<Cookie<'a, Rc<RustConnection>, GetPropertyReply>>,
    legacy_name: Cookie<'a, Rc<RustConnection>, GetPropertyReply>,
    class: Cookie<'a, Rc<RustConnection>, GetPropertyReply>,
}

/// Stage 1 of a window snapshot: tree and property requests are on the wire.
struct QueriedWindow<'a> {
    window: Window,
    tree: Cookie<'a, Rc<RustConnection>, QueryTreeReply>,
    props: WindowPropRequests<'a>,
}

/// Stage 2: the tree reply resolved the geometry target and its request is on the wire.
struct LocatedWindow<'a> {
    window: Window,
    props: WindowPropRequests<'a>,
    geometry: Cookie<'a, Rc<RustConnection>, GetGeometryReply>,
}

impl X11Desktop {
    /// Stage 1 of a snapshot: sends one window's tree and property requests without awaiting
    /// any reply. `snapshot()` runs this for every window before any reply is read.
    fn query_window(&self, window: Window) -> Result<QueriedWindow<'_>, WindowSnapshotError> {
        let tree = self.conn.query_tree(window).map_err(classify_reply_error)?;
        let props = self.request_window_props(window)?;
        Ok(QueriedWindow {
            window,
            tree,
            props,
        })
    }

    fn request_window_props(
        &self,
        window: Window,
    ) -> Result<WindowPropRequests<'_>, WindowSnapshotError> {
        let states = self
            .conn
            .get_property(
                false,
                window,
                self.atom("_NET_WM_STATE"),
                AtomEnum::ANY,
                0,
                MAX_CLIENT_PROPERTY_LONGS,
            )
            .map_err(classify_reply_error)?;
        let types = self
            .conn
            .get_property(
                false,
                window,
                self.atom("_NET_WM_WINDOW_TYPE"),
                AtomEnum::ATOM,
                0,
                MAX_CLIENT_PROPERTY_LONGS,
            )
            .map_err(classify_reply_error)?;
        let desktop = self
            .conn
            .get_property(
                false,
                window,
                self.atom("_NET_WM_DESKTOP"),
                AtomEnum::ANY,
                0,
                MAX_CLIENT_PROPERTY_LONGS,
            )
            .map_err(classify_reply_error)?;
        let name = self
            .conn
            .get_property(
                false,
                window,
                self.atom("_NET_WM_NAME"),
                AtomEnum::ANY,
                0,
                MAX_CLIENT_PROPERTY_LONGS,
            )
            .ok();
        let legacy_name = self
            .conn
            .get_property(
                false,
                window,
                AtomEnum::WM_NAME,
                AtomEnum::STRING,
                0,
                MAX_CLIENT_PROPERTY_LONGS,
            )
            .map_err(classify_reply_error)?;
        let class = self
            .conn
            .get_property(
                false,
                window,
                self.atom("WM_CLASS"),
                AtomEnum::ANY,
                0,
                MAX_CLIENT_PROPERTY_LONGS,
            )
            .map_err(classify_reply_error)?;
        Ok(WindowPropRequests {
            states,
            types,
            desktop,
            name,
            legacy_name,
            class,
        })
    }

    /// Stage 2 of a snapshot: awaits the tree reply (a round trip only the first time it is
    /// read in a batch) and sends the geometry request for the frame or the client itself.
    fn locate_window<'a>(
        &'a self,
        queried: QueriedWindow<'a>,
    ) -> Result<LocatedWindow<'a>, WindowSnapshotError> {
        let parent = queried.tree.reply().map_err(classify_reply_error)?.parent;
        let geometry_window = if parent == self.root {
            queried.window
        } else {
            parent
        };
        let geometry = self
            .conn
            .get_geometry(geometry_window)
            .map_err(classify_reply_error)?;
        Ok(LocatedWindow {
            window: queried.window,
            props: queried.props,
            geometry,
        })
    }

    /// Stage 3 of a snapshot: awaits the remaining replies and builds the window snapshot.
    /// The caller supplies the root-level context (display, workspace, focused window) so a
    /// batch reads it once.
    fn finish_window(
        &self,
        located: LocatedWindow<'_>,
        display: &DisplaySnapshot,
        workspace: &WorkspaceSnapshot,
        active: Option<Window>,
    ) -> Result<flamewm_api::window::WindowSnapshot, WindowSnapshotError> {
        let window = located.window;
        let WindowPropRequests {
            states: states_cookie,
            types: types_cookie,
            desktop: desktop_cookie,
            name: name_cookie,
            legacy_name: legacy_name_cookie,
            class: class_cookie,
        } = located.props;
        let geometry_cookie = located.geometry;
        let states: Vec<u32> = states_cookie
            .reply()
            .map_err(classify_reply_error)?
            .value32()
            .map_or_else(Vec::new, Iterator::collect);
        let types: Vec<u32> = types_cookie
            .reply()
            .map_err(classify_reply_error)?
            .value32()
            .map_or_else(Vec::new, Iterator::collect);
        let desktop = desktop_cookie
            .reply()
            .map_err(classify_reply_error)?
            .value32()
            .and_then(|mut values| values.next())
            .unwrap_or(0);
        let title_bytes = match name_cookie
            .and_then(|cookie| cookie.reply().ok())
            .map(|reply| reply.value)
            .filter(|bytes| !bytes.is_empty())
        {
            Some(bytes) => bytes,
            None => {
                legacy_name_cookie
                    .reply()
                    .map_err(classify_reply_error)?
                    .value
            }
        };
        let mut title = shared::text_from_bytes(&title_bytes);
        // A client picks its own title length; every row ellipsizes it on each layout, so bound the
        // work at the source. 1 KiB is far past any visible title.
        if title.len() > MAX_TITLE_BYTES {
            let mut end = MAX_TITLE_BYTES;
            while !title.is_char_boundary(end) {
                end -= 1;
            }
            title.truncate(end);
        }
        let wm_class_bytes = class_cookie.reply().map_err(classify_reply_error)?.value;
        let (wm_instance, wm_class) = parse_wm_class(&wm_class_bytes);
        let geometry = geometry_cookie.reply().map_err(classify_reply_error)?;
        let outer = Rect::new(
            i32::from(geometry.x),
            i32::from(geometry.y),
            i32::from(geometry.width),
            i32::from(geometry.height),
        );
        let output = output_for_window_rect(&display.outputs, outer)
            .unwrap_or_else(|| OutputId::new("default"));
        let has = |name: &str| states.contains(&self.atom(name));
        // Utility, dock and splash windows are never tasks, whatever their state says.
        let untasked_type = [
            "_NET_WM_WINDOW_TYPE_DOCK",
            "_NET_WM_WINDOW_TYPE_UTILITY",
            "_NET_WM_WINDOW_TYPE_SPLASH",
        ]
        .iter()
        .any(|name| types.contains(&self.atom(name)));
        let state = if has("_NET_WM_STATE_FULLSCREEN") {
            flamewm_api::window::WindowState::Fullscreen
        } else if has("_NET_WM_STATE_HIDDEN") {
            flamewm_api::window::WindowState::Minimized
        } else if has("_NET_WM_STATE_MAXIMIZED_VERT") && has("_NET_WM_STATE_MAXIMIZED_HORZ") {
            flamewm_api::window::WindowState::Maximized
        } else {
            flamewm_api::window::WindowState::Normal
        };
        Ok(flamewm_api::window::WindowSnapshot {
            reference: WindowRef::new(
                u64::from(window),
                self.ensure_generation(window, wm_instance.as_ref(), wm_class.as_ref()),
            ),
            title,
            app_id: window_application_id(&self.catalog, wm_instance.as_ref(), wm_class.as_ref()),
            outer_geometry: outer,
            restore_geometry: outer,
            state,
            sticky: has("_NET_WM_STATE_STICKY"),
            focused: active == Some(window),
            workspace: WorkspaceRef::new(signed(desktop), workspace.revision),
            output,
            state_generation: self.generation_of(window),
            unresponsive: self.unresponsive.borrow().contains(&window),
            skip_taskbar: has("_NET_WM_STATE_SKIP_TASKBAR") || untasked_type,
            attention: has("_NET_WM_STATE_DEMANDS_ATTENTION"),
        })
    }
}

/// Root-level desktop context shared by every window snapshot in one WM turn.
struct RootContext {
    display: DisplaySnapshot,
    workspace: WorkspaceSnapshot,
    active: Option<u32>,
}

thread_local! {
    // The WM loop is single-threaded, so one slot per thread is the whole cache. It is
    // cleared at every turn start and by every desktop mutation, so a read can only be
    // reused by window queries made within the same turn and before the next change.
    // Shared by `Rc` so a cache hit hands out a pointer instead of copying the snapshots.
    static ROOT_CONTEXT: RefCell<Option<Rc<RootContext>>> = const { RefCell::new(None) };
}

/// Drops the cached root context. Called once per reactor turn by the WM loop.
pub(crate) fn begin_root_turn() {
    invalidate_root_context();
}

fn invalidate_root_context() {
    ROOT_CONTEXT.with(|slot| slot.borrow_mut().take());
}

fn cached_root_context() -> Option<Rc<RootContext>> {
    ROOT_CONTEXT.with(|slot| slot.borrow().clone())
}

fn store_root_context(context: Rc<RootContext>) {
    ROOT_CONTEXT.with(|slot| *slot.borrow_mut() = Some(context));
}

impl X11Desktop {
    /// Reads display, workspace and active window from the root: the only root round trips.
    fn read_root_context(&self) -> FlameResult<RootContext> {
        Ok(RootContext {
            display: self.display_snapshot()?,
            workspace: self.workspace_snapshot()?,
            active: self.property32_first(self.root, "_NET_ACTIVE_WINDOW")?,
        })
    }

    /// Returns the root context, reusing this turn's cached read when one exists.
    fn root_context(&self) -> FlameResult<Rc<RootContext>> {
        if let Some(context) = cached_root_context() {
            return Ok(context);
        }
        let context = Rc::new(self.read_root_context()?);
        store_root_context(Rc::clone(&context));
        Ok(context)
    }
}

impl WindowPort for X11Desktop {
    fn get(&self, reference: WindowRef) -> FlameResult<flamewm_api::window::WindowSnapshot> {
        let window = self.check_window(reference)?;
        let context = self.root_context()?;
        let queried = self.query_window(window)?;
        let located = self.locate_window(queried)?;
        self.finish_window(
            located,
            &context.display,
            &context.workspace,
            context.active,
        )
        .map_err(WindowSnapshotError::into_error)
    }
    fn snapshot(&self) -> FlameResult<Vec<flamewm_api::window::WindowSnapshot>> {
        let windows = self.managed_windows()?;
        // Root-level context is read once per snapshot, not once per window (the old
        // per-window get() re-scanned managed_windows and re-read the root each time).
        // A snapshot is always a fresh read, so it refreshes the turn cache for get().
        let context = Rc::new(self.read_root_context()?);
        store_root_context(Rc::clone(&context));
        // Batched across windows: every window's tree and property requests are sent before
        // the first tree reply is read (stage 1 collects fully), and every geometry request
        // is sent before the first geometry reply. A snapshot costs about two round trips
        // in total instead of two per window.
        let queried: Vec<_> = windows
            .into_iter()
            .map(|window| self.query_window(window))
            .collect();
        let located: Vec<_> = queried
            .into_iter()
            .map(|queried| queried.and_then(|queried| self.locate_window(queried)))
            .collect();
        let mut snapshots = Vec::with_capacity(located.len());
        for located in located {
            let located = match located {
                Ok(located) => located,
                // A window destroyed mid-read is skipped; a dead connection is not.
                Err(WindowSnapshotError::Skip(_)) => continue,
                Err(error) => return Err(error.into_error()),
            };
            match self.finish_window(
                located,
                &context.display,
                &context.workspace,
                context.active,
            ) {
                Ok(snapshot) => snapshots.push(snapshot),
                Err(WindowSnapshotError::Skip(_)) => {}
                Err(error) => return Err(error.into_error()),
            }
        }
        // Window ids are reused by the server. Forget the generation of
        // windows that no longer exist, so a recycled id starts a new
        // lifetime instead of inheriting the previous window's reference
        // (task entries and icon geometry key on it).
        let live: std::collections::BTreeSet<u32> = snapshots
            .iter()
            .filter_map(|snapshot| u32::try_from(snapshot.reference.id).ok())
            .collect();
        self.generations
            .borrow_mut()
            .retain(|window, _| live.contains(window));
        self.window_classes
            .borrow_mut()
            .retain(|window, _| live.contains(window));
        Ok(snapshots)
    }
    fn activate(&mut self, w: WindowRef) -> FlameResult<()> {
        let window = self.check_window(w)?;
        self.bump_generation(window);
        invalidate_root_context();
        self.client_message(window, "_NET_ACTIVE_WINDOW", [2, CURRENT_TIME, 0, 0, 0])
    }
    fn minimize(&mut self, w: WindowRef) -> FlameResult<()> {
        // EWMH state route: ADD _NET_WM_STATE_HIDDEN so the in-WM minimize
        // path runs with ignore_unmap protection and stays managed. Raw
        // unmap would trigger handle_unmap -> unmanage (self-destruction).
        let window = self.check_window(w)?;
        self.bump_generation(window);
        invalidate_root_context();
        self.send_state(
            window,
            self.atom("_NET_WM_STATE_HIDDEN"),
            FeatureAction::Add,
        )
    }
    fn maximize(&mut self, w: WindowRef) -> FlameResult<()> {
        let window = self.check_window(w)?;
        self.bump_generation(window);
        invalidate_root_context();
        for name in [
            "_NET_WM_STATE_MAXIMIZED_VERT",
            "_NET_WM_STATE_MAXIMIZED_HORZ",
        ] {
            self.send_state(window, self.atom(name), FeatureAction::Add)?;
        }
        Ok(())
    }
    fn restore(&mut self, w: WindowRef) -> FlameResult<()> {
        let window = self.check_window(w)?;
        self.bump_generation(window);
        invalidate_root_context();
        // Restore means unminimize. Maximize is an independent placement and must survive a
        // minimize/restore cycle: removing the MAXIMIZED atoms here would return the window
        // demaximized (taskbar click on a minimized maximized window).
        for name in RESTORE_REMOVED_STATES {
            self.send_state(window, self.atom(name), FeatureAction::Remove)?;
        }
        Ok(())
    }
    fn close(&mut self, w: WindowRef) -> FlameResult<()> {
        let window = self.check_window(w)?;
        self.bump_generation(window);
        invalidate_root_context();
        self.generations.borrow_mut().remove(&window);
        self.client_message(window, "_NET_CLOSE_WINDOW", [CURRENT_TIME, 2, 0, 0, 0])
    }
    fn set_outer_geometry(&mut self, w: WindowRef, geometry: Rect) -> FlameResult<()> {
        let geometry = shared::window_geometry_aux(geometry)?;
        let window = self.check_window(w)?;
        self.bump_generation(window);
        invalidate_root_context();
        self.conn
            .configure_window(window, &geometry)
            .map_err(FlameError::io)?
            .check()
            .map_err(FlameError::io)?;
        self.flush()
    }
    fn move_window_to_output(&mut self, w: WindowRef, output: &OutputId) -> FlameResult<()> {
        let snapshot = self.get(w)?;
        let areas = self.base_work_areas()?;
        let moved = flamewm_window_core::monitor::move_to_output(
            snapshot.outer_geometry,
            snapshot.state == flamewm_api::window::WindowState::Maximized,
            &areas,
            &snapshot.output,
            output,
        )
        .ok_or_else(|| FlameError::invalid("output is not connected"))?;
        self.set_outer_geometry(w, moved)
    }
    fn work_area(&self, _w: WindowRef) -> FlameResult<Rect> {
        self.root_work_area()
    }
    fn output(&self, w: WindowRef) -> FlameResult<OutputId> {
        // Only the output needs the display list and the window rect. The full `get()` also
        // reads the workspace, focus and every property, so it cost about ten round trips.
        let window = self.check_window(w)?;
        let display = self.display_snapshot()?;
        let parent = self
            .conn
            .query_tree(window)
            .map_err(FlameError::io)?
            .reply()
            .map_err(FlameError::io)?
            .parent;
        let geometry_window = if parent == self.root { window } else { parent };
        let geometry = self
            .conn
            .get_geometry(geometry_window)
            .map_err(FlameError::io)?
            .reply()
            .map_err(FlameError::io)?;
        let outer = Rect::new(
            i32::from(geometry.x),
            i32::from(geometry.y),
            i32::from(geometry.width),
            i32::from(geometry.height),
        );
        Ok(output_for_window_rect(&display.outputs, outer)
            .unwrap_or_else(|| OutputId::new("default")))
    }
    fn feature_snapshot(&self, w: WindowRef) -> FlameResult<WindowFeatureSnapshot> {
        let states = self.property32(self.check_window(w)?, "_NET_WM_STATE")?;
        Ok(shared::feature_snapshot(&states, |name| self.atom(name)))
    }
    fn apply_window_feature(
        &mut self,
        w: WindowRef,
        feature: WindowFeature,
        action: FeatureAction,
    ) -> FlameResult<()> {
        let atom = shared::window_feature_atom(feature);
        let window = self.check_window(w)?;
        self.bump_generation(window);
        invalidate_root_context();
        self.send_state(window, self.atom(atom), action)
    }
}

impl WorkspacePort for X11Desktop {
    fn workspace_snapshot(&self) -> FlameResult<WorkspaceSnapshot> {
        // Count, current index and names are sent together: one round trip for the snapshot.
        let count_cookie = self
            .conn
            .get_property(
                false,
                self.root,
                self.atom("_NET_NUMBER_OF_DESKTOPS"),
                AtomEnum::ANY,
                0,
                u32::MAX,
            )
            .map_err(FlameError::io)?;
        let active_cookie = self
            .conn
            .get_property(
                false,
                self.root,
                self.atom("_NET_CURRENT_DESKTOP"),
                AtomEnum::ANY,
                0,
                u32::MAX,
            )
            .map_err(FlameError::io)?;
        let names_cookie = self
            .conn
            .get_property(
                false,
                self.root,
                self.atom("_NET_DESKTOP_NAMES"),
                AtomEnum::ANY,
                0,
                u32::MAX,
            )
            .map_err(FlameError::io)?;
        let count = count_cookie
            .reply()
            .map_err(FlameError::io)?
            .value32()
            .and_then(|mut values| values.next())
            .unwrap_or(1) as usize;
        let active_index = active_cookie
            .reply()
            .map_err(FlameError::io)?
            .value32()
            .and_then(|mut values| values.next())
            .unwrap_or(0) as usize;
        let bytes = names_cookie.reply().map_err(FlameError::io)?.value;
        Ok(shared::workspace_snapshot(
            count,
            active_index,
            &bytes,
            workspace_generation(),
        ))
    }
    fn activate_workspace(&mut self, index: usize, expected_revision: u64) -> FlameResult<()> {
        // Only the desktop count is needed here; reading the full snapshot
        // costs three blocking GetProperty round trips. The revision is checked
        // against the workspace generation counter, not a second snapshot fetch.
        let count = self
            .property32_first(self.root, "_NET_NUMBER_OF_DESKTOPS")?
            .unwrap_or(1)
            .max(1) as usize;
        if expected_revision != workspace_generation() {
            return Err(FlameError::stale("workspace revision changed"));
        }
        if index >= count {
            return Err(FlameError::invalid("workspace index is outside topology"));
        }
        invalidate_root_context();
        self.client_message(
            self.root,
            "_NET_CURRENT_DESKTOP",
            [index as u32, CURRENT_TIME, 0, 0, 0],
        )?;
        Ok(())
    }
    fn move_window_to_workspace(&mut self, w: WindowRef, target: usize) -> FlameResult<()> {
        // Only the count is needed; the full snapshot also read the active index and names.
        let count = self
            .property32_first(self.root, "_NET_NUMBER_OF_DESKTOPS")?
            .unwrap_or(1)
            .max(1) as usize;
        if target >= count {
            return Err(FlameError::invalid("workspace index is outside topology"));
        }
        let window = self.check_window(w)?;
        self.bump_generation(window);
        invalidate_root_context();
        self.client_message(
            window,
            "_NET_WM_DESKTOP",
            [target as u32, CURRENT_TIME, 0, 0, 0],
        )
    }
    fn switch_workspace_with_window(
        &mut self,
        _w: WindowRef,
        _target: usize,
        _revision: u64,
    ) -> FlameResult<()> {
        Err(unsupported(
            "X11 EWMH has no atomic workspace-and-window transaction",
        ))
    }
    fn apply_workspace_plan(&mut self, plan: &WorkspacePlan) -> FlameResult<()> {
        plan.validate()?;
        if plan.expected_revision != workspace_generation() {
            return Err(FlameError::stale("workspace topology changed"));
        }
        if matches!(plan.kind, WorkspacePlanKind::Activate) {
            return self.activate_workspace(plan.new_active, plan.expected_revision);
        }
        // The WM observes these root writes as an external change and adopts the
        // topology, bumping the workspace generation once (see events.rs).
        invalidate_root_context();
        flamewm_x11_desktop::apply_workspace_plan_to_root(&self.conn, self.root, plan)?;
        // Fence subsequent requests immediately, before the WM processes the root
        // PropertyNotify and adopts the new count. Adoption may advance it again.
        crate::bump_workspace_generation();
        Ok(())
    }
}

impl InputPort for X11Desktop {
    fn root_pointer(&self) -> FlameResult<PointerPosition> {
        shared::root_pointer(&self.conn, self.root, || self.display_snapshot())
    }
}

impl ApplicationPort for X11Desktop {
    fn launch(
        &mut self,
        app: &DesktopAppId,
        options: &ApplicationLaunchOptions,
    ) -> FlameResult<()> {
        // Resolution and duplicate-activation checks stay synchronous, so the caller still gets
        // unknown-app and invalid-argv errors. A locked KWallet makes the browser probe sleep
        // for up to ~2 s before the spawn, and this call arrives inside the control D-Bus fd
        // callback on the reactor, so only that slow job goes to a worker. A failure there is
        // logged and sent to the user as a notification.
        match flamewm_applications::prepare_application_launch(app, options)? {
            Some(job) => flamewm_applications::run_launch_in_background(job),
            None => Ok(()),
        }
    }
    fn launch_uri(&mut self, uri: &str) -> FlameResult<()> {
        let target = guarded_open_target(uri)
            .ok_or_else(|| FlameError::invalid("refused empty or NUL-containing URI"))?;
        flamewm_applications::spawn_reaped(Command::new("xdg-open").arg(target)).map(|_| ())
    }
}

/// The argument handed to `xdg-open`, or `None` when the URI must be refused. A value starting
/// with `-` can never be a `scheme:` URI, so it becomes a `./` path and the handler cannot read it
/// as an option (same rule as `flamewm_applications` `guard_uri_arg`, copied: no new dependency).
fn guarded_open_target(uri: &str) -> Option<String> {
    if uri.is_empty() || uri.contains('\0') {
        return None;
    }
    if uri.starts_with('-') {
        Some(format!("./{uri}"))
    } else {
        Some(uri.to_owned())
    }
}

impl SessionPort for X11Desktop {
    fn session_capabilities(&self) -> SessionCapabilities {
        SessionCapabilities {
            lock: flamewm_x11_desktop::lock_action_available(),
            logout: flamewm_x11_desktop::session_logout_supported(),
            suspend: flamewm_api::session::power_command(flamewm_api::session::PowerVerb::Suspend)
                .is_some(),
            hibernate: flamewm_x11_desktop::hibernate_supported(),
            reboot: flamewm_api::session::power_command(flamewm_api::session::PowerVerb::Reboot)
                .is_some(),
            shutdown: flamewm_api::session::power_command(
                flamewm_api::session::PowerVerb::Poweroff,
            )
            .is_some(),
        }
    }
    fn perform_session_action(&mut self, action: SessionAction) -> FlameResult<()> {
        let verb = match action {
            SessionAction::Lock => return flamewm_x11_desktop::start_lock_screen(),
            SessionAction::LockPreview => return flamewm_x11_desktop::start_lock_preview(),
            SessionAction::ScreensaverPreview => {
                return flamewm_x11_desktop::start_screensaver_preview();
            }
            SessionAction::Logout => {
                if !flamewm_x11_desktop::session_logout_supported() {
                    return Err(FlameError::new(
                        ErrorCode::Unavailable,
                        "logout requires a managed FlameWM session",
                    ));
                }
                flamewm_x11_desktop::request_session_logout();
                return Ok(());
            }
            SessionAction::Suspend => flamewm_api::session::PowerVerb::Suspend,
            SessionAction::Hibernate => flamewm_api::session::PowerVerb::Hibernate,
            SessionAction::Reboot => flamewm_api::session::PowerVerb::Reboot,
            SessionAction::Shutdown => flamewm_api::session::PowerVerb::Poweroff,
        };
        // `systemctl suspend|reboot|poweroff` can block for the whole power transition, so it
        // runs reaped and off the WM loop; only a spawn failure is reported to the caller.
        let plan = flamewm_api::session::power_command(verb).ok_or_else(|| {
            FlameError::new(
                ErrorCode::Unavailable,
                "no power command is available on this system",
            )
        })?;
        // Restart and shut down ask the application windows to close first, then run from the WM loop
        // (exit_flow), which reports a logind refusal. Suspend and hibernate start at once, through the
        // same reaper, so a refused sleep (an inhibitor is held) shows a notice instead of failing silently.
        if matches!(
            verb,
            flamewm_api::session::PowerVerb::Reboot | flamewm_api::session::PowerVerb::Poweroff
        ) {
            flamewm_x11_desktop::request_session_power(verb);
            return Ok(());
        }
        let mut command = Command::new(&plan.program);
        command.args(&plan.args);
        flamewm_applications::session_exit::spawn_power_command(
            &mut command,
            flamewm_applications::session_exit::ExitAction::Power(verb),
        )
    }
}

/// Process-wide passive-grab state for Settings hotkeys. `X11Desktop` is
/// rebuilt per event, so the grab set must not live on the instance.
static SHORTCUT_GRABS: Mutex<ShortcutGrabs> = Mutex::new(ShortcutGrabs::new());

fn shortcut_grabs() -> MutexGuard<'static, ShortcutGrabs> {
    SHORTCUT_GRABS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Resolves a `KeyPress` (keycode and modifier state) to the active action id.
pub(crate) fn shortcut_action_for_key(keycode: u8, state: u16) -> Option<String> {
    let matched = shortcut_grabs()
        .action_for_key(keycode, state)
        .map(str::to_owned);
    if wm::key_diag_enabled() {
        // Same masking as ShortcutGrabs::action_for_key: NumLock/CapsLock ignored.
        let lock_bits =
            flamewm_x11_desktop::shortcuts::MOD_LOCK | flamewm_x11_desktop::shortcuts::MOD_NUM_LOCK;
        eprintln!(
            "flamewm: shortcut lookup keycode={} masked_state={:04x} grab_matched={} action={}",
            keycode,
            state & !lock_bits,
            matched.is_some(),
            matched.as_deref().unwrap_or("none")
        );
    }
    matched
}

/// Generation of the active shortcut grab set. A lookup result cached under one generation is
/// only reusable while this value is unchanged.
pub(crate) fn shortcut_grab_generation() -> u64 {
    shortcut_grabs().generation()
}

/// Re-resolves the active hotkeys after the server's keyboard mapping changed. Grabs hold keycodes
/// that were looked up from keysyms at prepare time, so a keymap change leaves them on the keys that
/// no longer produce the bound keysym. Does nothing before any hotkey set was prepared. A failure is
/// logged and the previous grabs stay active.
pub(crate) fn refresh_shortcut_keycodes<C: Connection>(conn: &C, root: Window) {
    let table = match read_keyboard_table(conn) {
        Ok(table) => table,
        Err(error) => {
            eprintln!(
                "flamewm: keymap changed; shortcuts not refreshed: {}",
                error.message
            );
            return;
        }
    };
    let mut grabs = shortcut_grabs();
    match grabs.reresolve(&table) {
        Ok(true) => {}
        Ok(false) => return,
        Err(error) => {
            eprintln!(
                "flamewm: keymap changed; shortcuts not refreshed: {}",
                error.message
            );
            return;
        }
    }
    let mut backend = XGrabBackend::new(conn, root);
    if let Err(error) = grabs.commit(&mut backend) {
        grabs.rollback(&mut backend);
        eprintln!(
            "flamewm: keymap changed; shortcut refresh failed: {}",
            error.message
        );
    }
}

impl ShortcutPort for X11Desktop {
    fn prepare_shortcuts(&mut self, desired: &BTreeMap<String, KeyBinding>) -> FlameResult<()> {
        let table = read_keyboard_table(&*self.conn)?;
        shortcut_grabs().prepare(desired, &table)
    }
    fn commit_shortcuts(&mut self) -> FlameResult<()> {
        let mut backend = XGrabBackend::new(&*self.conn, self.root);
        shortcut_grabs().commit(&mut backend)
    }
    fn rollback_shortcuts(&mut self) {
        let mut backend = XGrabBackend::new(&*self.conn, self.root);
        shortcut_grabs().rollback(&mut backend);
    }
}

/// Diagnostic only (`FLAMEWM_KEY_DIAG=1)`: one line per committed startup binding
/// (the effective set, persisted hotkeys over defaults) with the keysym and
/// every keycode the server maps that keysym to. The grab itself is performed by
/// `PlatformHost::commit_startup_shortcuts` through `ShortcutPort`.
pub(crate) fn log_committed_startup_shortcuts(
    port: &X11Desktop,
    bindings: &BTreeMap<String, KeyBinding>,
) {
    if !wm::key_diag_enabled() {
        return;
    }
    let table = match read_keyboard_table(&*port.conn) {
        Ok(table) => table,
        Err(error) => {
            eprintln!(
                "flamewm: shortcut commit diag: keyboard table unreadable: {}",
                error.message
            );
            return;
        }
    };
    for (action, binding) in bindings {
        let Some(value) = binding.0.as_deref() else {
            eprintln!("flamewm: shortcut committed action={action} binding=unbound");
            continue;
        };
        match flamewm_x11_desktop::shortcuts::parse_binding(value) {
            Ok(chord) => {
                let keycodes = flamewm_x11_desktop::shortcuts::KeycodeLookup::keycodes_for(
                    &table,
                    chord.keysym,
                );
                eprintln!(
                    "flamewm: shortcut committed action={action} binding={value} keysym=0x{:04x} keycodes={keycodes:?}",
                    chord.keysym
                );
            }
            Err(error) => eprintln!(
                "flamewm: shortcut committed action={action} binding={value} parse_error={}",
                error.message
            ),
        }
    }
}

#[cfg(test)]
mod root_context_cache_tests {
    use super::*;

    fn context(active: Option<u32>) -> RootContext {
        RootContext {
            display: DisplaySnapshot {
                generation: 1,
                outputs: Vec::new(),
                pending: None,
            },
            workspace: WorkspaceSnapshot {
                revision: 1,
                count: 2,
                active_index: 0,
                last_index: None,
                occupancy: Vec::new(),
                names: Vec::new(),
            },
            active,
        }
    }

    fn clear() {
        invalidate_root_context();
    }

    #[test]
    fn stored_context_is_reused_until_invalidated() {
        clear();
        assert!(cached_root_context().is_none());
        store_root_context(Rc::new(context(Some(7))));
        assert_eq!(cached_root_context().map(|c| c.active), Some(Some(7)));
        invalidate_root_context();
        assert!(cached_root_context().is_none());
    }

    #[test]
    fn turn_start_drops_the_previous_turn_read() {
        clear();
        store_root_context(Rc::new(context(Some(3))));
        begin_root_turn();
        assert!(cached_root_context().is_none());
    }

    #[test]
    fn latest_store_wins_within_a_turn() {
        clear();
        store_root_context(Rc::new(context(Some(1))));
        store_root_context(Rc::new(context(Some(2))));
        assert_eq!(cached_root_context().map(|c| c.active), Some(Some(2)));
        clear();
    }
}

#[cfg(test)]
mod snapshot_error_tests {
    use super::*;
    use x11rb::x11_utils::X11Error;

    fn x11_error(kind: ErrorKind) -> ReplyError {
        ReplyError::X11Error(X11Error {
            error_kind: kind,
            error_code: 3,
            sequence: 1,
            bad_value: 0,
            minor_opcode: 0,
            major_opcode: 20,
            extension_name: None,
            request_name: Some("GetProperty"),
        })
    }

    fn is_skip(error: ReplyError) -> bool {
        matches!(classify_reply_error(error), WindowSnapshotError::Skip(_))
    }

    #[test]
    fn destroyed_window_races_are_skipped() {
        assert!(is_skip(x11_error(ErrorKind::Window)));
        assert!(is_skip(x11_error(ErrorKind::Drawable)));
        assert!(is_skip(x11_error(ErrorKind::Pixmap)));
        assert!(is_skip(x11_error(ErrorKind::Match)));
    }

    #[test]
    fn other_x_errors_and_dead_connections_propagate() {
        assert!(!is_skip(x11_error(ErrorKind::Access)));
        assert!(!is_skip(ReplyError::ConnectionError(
            x11rb::errors::ConnectionError::UnknownError
        )));
    }
}

#[cfg(test)]
mod guarded_open_target_tests {
    use super::guarded_open_target;

    #[test]
    fn option_like_values_become_paths() {
        assert_eq!(guarded_open_target("--help").as_deref(), Some("./--help"));
        assert_eq!(guarded_open_target("-rf").as_deref(), Some("./-rf"));
    }

    #[test]
    fn uris_and_plain_paths_pass_through() {
        assert_eq!(
            guarded_open_target("https://example.org/a").as_deref(),
            Some("https://example.org/a")
        );
        assert_eq!(
            guarded_open_target("mailto:a@b").as_deref(),
            Some("mailto:a@b")
        );
        assert_eq!(
            guarded_open_target("/home/u/x").as_deref(),
            Some("/home/u/x")
        );
    }

    #[test]
    fn empty_and_nul_values_are_refused() {
        assert_eq!(guarded_open_target(""), None);
        assert_eq!(guarded_open_target("https://a\0b"), None);
    }
}
