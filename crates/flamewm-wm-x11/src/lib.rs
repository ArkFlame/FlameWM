//! X11 desktop ports backed by the live X server and EWMH/RandR.

mod animation;
mod atoms;
mod blue_light;
mod chrome;
mod classifier;
mod client;
pub(crate) mod decoration;
pub mod dependencies;
mod display;
mod display_off;
mod display_topology;
pub mod event_pump;
mod frame;
mod geometry;
mod idle;
mod live_settings;
mod outline_tune;
pub mod output_scale;
mod pointer_input;
mod resource_emit;
pub mod resource_snapshot;
mod runtime;
mod size_hints;
pub(crate) mod snap_preview;
pub mod startup_failure;
pub mod startup_safety;
mod window_config;
mod wm;
mod xres_identity;
mod zoom;
mod zoom_transform;

pub use flamewm_render_x11::{apply_cursor_appearance, apply_cursor_theme};
pub use runtime::{
    SettingsObserver, SettingsWake, persisted_appearance, persisted_cursor_theme, run,
    run_with_settings_observer,
};
pub use wm::WmConfig;

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use flamewm_api::applications::ApplicationLaunchOptions;
use flamewm_api::display::{DisplayMode, DisplaySnapshot, OutputSnapshot};
use flamewm_api::input::PointerPosition;
use flamewm_api::ports::*;
use flamewm_api::session::{SessionAction, SessionCapabilities};
use flamewm_api::shortcuts::KeyBinding;
use flamewm_api::wm_features::{FeatureAction, WindowFeature, WindowFeatureSnapshot};
use flamewm_api::workspace::{WorkspacePlan, WorkspacePlanKind, WorkspaceSnapshot};
use flamewm_api::{
    DesktopAppId, ErrorCode, FlameError, FlameResult, ModeId, OutputId, Point, Rect, Size,
    WindowRef, WorkspaceRef,
};
use flamewm_applications::{ApplicationCatalog, WindowApplicationIdentity};
use flamewm_x11_desktop::shared::{self, PendingMode};
use flamewm_x11_desktop::shortcuts::{ShortcutGrabs, XGrabBackend, read_keyboard_table};
use x11rb::CURRENT_TIME;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{self, Atom, AtomEnum, ConnectionExt, Window};
use x11rb::rust_connection::RustConnection;

/// Process-wide workspace topology revision fence. `Wm` advances it on count
/// or desktop-name changes; `X11Desktop` is recreated whenever the platform host is
/// rebuilt, so the counter must not live on the instance.
static WORKSPACE_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Cap on `_NET_WM_WINDOW_TYPE` atoms read per client when filtering docks, in 32-bit
/// units. Normal clients set at most a few types; a multi-MB property is never fetched.
const MAX_WINDOW_TYPE_ATOMS: u32 = 16;

/// Advances the workspace topology fence when `_NET_NUMBER_OF_DESKTOPS` or
/// `_NET_DESKTOP_NAMES` change. Switching the active desktop preserves indices.
pub(crate) fn bump_workspace_generation() -> u64 {
    WORKSPACE_GENERATION
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_add(1)
}

fn workspace_generation() -> u64 {
    WORKSPACE_GENERATION.load(Ordering::Relaxed)
}

pub struct X11Desktop {
    conn: Rc<RustConnection>,
    screen: usize,
    root: Window,
    catalog: std::sync::Arc<ApplicationCatalog>,
    atoms: BTreeMap<String, Atom>,
    next_transaction: u64,
    pending_mode: Option<PendingMode>,
    pending_topology: Option<display_topology::PendingTopology>,
    /// Outputs the user changed through `DisplayPort::apply_mode`; drained by the WM each turn.
    user_mode_outputs: Vec<String>,
    generations: RefCell<BTreeMap<Window, u64>>,
    next_generation: Cell<u64>,
    /// Last `WM_CLASS` (instance, class) seen per window id. The server
    /// reuses window ids and a client may set `WM_CLASS` after mapping, so
    /// a differing identity must start a new generation instead of
    /// inheriting the previous window's reference.
    window_classes: RefCell<BTreeMap<Window, (String, String)>>,
    /// Clients that missed their `_NET_WM_PING`, shared with the WM loop.
    unresponsive: crate::wm::UnresponsiveClients,
}

impl X11Desktop {
    pub(crate) fn from_connection(
        conn: Rc<RustConnection>,
        screen: usize,
        catalog: std::sync::Arc<ApplicationCatalog>,
        unresponsive: crate::wm::UnresponsiveClients,
    ) -> FlameResult<Self> {
        let root = conn.setup().roots[screen].root;
        let names = [
            "_NET_ACTIVE_WINDOW",
            "_NET_CLIENT_LIST",
            "_NET_CURRENT_DESKTOP",
            "_NET_NUMBER_OF_DESKTOPS",
            "_NET_DESKTOP_NAMES",
            "_NET_WORKAREA",
            "_NET_SHOWING_DESKTOP",
            "_NET_WM_DESKTOP",
            "_NET_WM_STATE",
            "_NET_WM_STATE_HIDDEN",
            "_NET_WM_STATE_MAXIMIZED_VERT",
            "_NET_WM_STATE_MAXIMIZED_HORZ",
            "_NET_WM_STATE_FULLSCREEN",
            "_NET_WM_STATE_STICKY",
            "_NET_WM_STATE_MODAL",
            "_NET_WM_STATE_SHADED",
            "_NET_WM_STATE_SKIP_TASKBAR",
            "_NET_WM_STATE_SKIP_PAGER",
            "_NET_WM_STATE_ABOVE",
            "_NET_WM_STATE_BELOW",
            "_NET_WM_STATE_DEMANDS_ATTENTION",
            "_NET_WM_WINDOW_TYPE",
            "_NET_WM_WINDOW_TYPE_DOCK",
            "_NET_WM_WINDOW_TYPE_UTILITY",
            "_NET_WM_WINDOW_TYPE_SPLASH",
            "_NET_CLOSE_WINDOW",
            "_NET_WM_NAME",
            "_NET_WM_STRUT",
            "_NET_WM_STRUT_PARTIAL",
            "UTF8_STRING",
            "WM_NAME",
            "WM_CLASS",
            "WM_PROTOCOLS",
            "WM_DELETE_WINDOW",
            "_NET_SUPPORTING_WM_CHECK",
        ];
        // Send every InternAtom before reading any reply: one round trip, not one per name.
        let cookies = names
            .iter()
            .map(|name| conn.intern_atom(false, name.as_bytes()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(FlameError::io)?;
        let mut atoms = BTreeMap::new();
        for (name, cookie) in names.into_iter().zip(cookies) {
            let atom = cookie.reply().map_err(FlameError::io)?.atom;
            atoms.insert(name.to_owned(), atom);
        }
        Ok(Self {
            conn,
            screen,
            root,
            catalog,
            atoms,
            next_transaction: 0,
            pending_mode: None,
            pending_topology: None,
            user_mode_outputs: Vec::new(),
            generations: RefCell::new(BTreeMap::new()),
            next_generation: Cell::new(1),
            window_classes: RefCell::new(BTreeMap::new()),
            unresponsive,
        })
    }

    fn atom(&self, name: &str) -> Atom {
        self.atoms[name]
    }

    fn flush(&self) -> FlameResult<()> {
        self.conn.flush().map_err(FlameError::io)
    }
    fn fetch_property(&self, window: Window, name: &str) -> FlameResult<xproto::GetPropertyReply> {
        self.conn
            .get_property(
                false,
                window,
                self.atom(name),
                AtomEnum::ANY,
                0,
                ports::MAX_CLIENT_PROPERTY_LONGS,
            )
            .map_err(FlameError::io)?
            .reply()
            .map_err(FlameError::io)
    }
    fn property32(&self, window: Window, name: &str) -> FlameResult<Vec<u32>> {
        Ok(self
            .fetch_property(window, name)?
            .value32()
            .map_or_else(Vec::new, Iterator::collect))
    }
    /// First 32-bit card of a property: scalar EWMH values (`_NET_ACTIVE_WINDOW`,
    /// desktop count/index) read without collecting the whole reply into a `Vec`.
    fn property32_first(&self, window: Window, name: &str) -> FlameResult<Option<u32>> {
        Ok(self
            .fetch_property(window, name)?
            .value32()
            .and_then(|mut values| values.next()))
    }
    fn managed_windows(&self) -> FlameResult<Vec<Window>> {
        // Pipelined: both root reads are sent before either reply is awaited.
        let support_cookie = self
            .conn
            .get_property(
                false,
                self.root,
                self.atom("_NET_SUPPORTING_WM_CHECK"),
                AtomEnum::ANY,
                0,
                u32::MAX,
            )
            .map_err(FlameError::io)?;
        let list_cookie = self
            .conn
            .get_property(
                false,
                self.root,
                self.atom("_NET_CLIENT_LIST"),
                AtomEnum::ANY,
                0,
                u32::MAX,
            )
            .map_err(FlameError::io)?;
        let support_window = support_cookie
            .reply()
            .map_err(FlameError::io)?
            .value32()
            .and_then(|mut values| values.next());
        let clients: Vec<Window> = list_cookie
            .reply()
            .map_err(FlameError::io)?
            .value32()
            .map_or_else(Vec::new, Iterator::collect);
        let candidates: Vec<Window> = clients
            .into_iter()
            .filter(|&window| Some(window) != support_window)
            .collect();
        // Send every per-window type read before waiting on any reply, so the
        // dock check costs one round trip total instead of one per client.
        let type_atom = self.atom("_NET_WM_WINDOW_TYPE");
        let dock_atom = self.atom("_NET_WM_WINDOW_TYPE_DOCK");
        let type_cookies: Vec<_> = candidates
            .iter()
            .map(|&window| {
                self.conn
                    .get_property(
                        false,
                        window,
                        type_atom,
                        AtomEnum::ANY,
                        0,
                        MAX_WINDOW_TYPE_ATOMS,
                    )
                    .ok()
            })
            .collect();
        Ok(candidates
            .into_iter()
            .zip(type_cookies)
            .filter_map(|(window, cookie)| {
                // Membership check without collecting the whole atom list per window.
                let is_dock = cookie
                    .and_then(|cookie| cookie.reply().ok())
                    .is_some_and(|reply| {
                        reply
                            .value32()
                            .is_some_and(|mut atoms| atoms.any(|atom| atom == dock_atom))
                    });
                // Identity is advisory, not a liveness gate: a freshly
                // mapped client may not have set WM_CLASS/_NET_WM_NAME yet,
                // and a dead window must not linger. Liveness is proven by
                // the window still existing on the server.
                (!is_dock && self.conn.get_geometry(window).is_ok()).then_some(window)
            })
            .collect())
    }
    fn client_message(&self, window: Window, name: &str, data: [u32; 5]) -> FlameResult<()> {
        shared::client_message(&self.conn, self.root, window, self.atom(name), data)
    }
    fn bump_generation(&self, window: Window) -> u64 {
        let next = self.next_generation.get().max(1);
        self.next_generation.set(next.saturating_add(1).max(1));
        self.generations.borrow_mut().insert(window, next);
        next
    }
    fn generation_of(&self, window: Window) -> u64 {
        *self.generations.borrow().get(&window).unwrap_or(&0)
    }
    fn ensure_generation(&self, window: Window, wm_instance: &str, wm_class: &str) -> u64 {
        // A changed `WM_CLASS` means a different application on this id (the
        // server reuses ids) or the same client's identity arriving late.
        // Both must not reuse the previous generation: task entries, icon
        // geometry and bindings are keyed by it. Steady state only compares.
        let identity_changed = {
            let mut classes = self.window_classes.borrow_mut();
            if let Some((instance, class)) = classes.get_mut(&window) {
                if instance.as_str() == wm_instance && class.as_str() == wm_class {
                    false
                } else {
                    instance.clear();
                    instance.push_str(wm_instance);
                    class.clear();
                    class.push_str(wm_class);
                    true
                }
            } else {
                classes.insert(window, (wm_instance.to_owned(), wm_class.to_owned()));
                false
            }
        };
        if identity_changed {
            return self.bump_generation(window);
        }
        let current = self.generation_of(window);
        if current != 0 {
            return current;
        }
        self.bump_generation(window)
    }
    fn check_window(&self, reference: WindowRef) -> FlameResult<Window> {
        if !reference.is_valid() {
            return Err(FlameError::invalid("window reference is invalid"));
        }
        let window = self
            .managed_windows()?
            .into_iter()
            .find(|&window| u64::from(window) == reference.id)
            .ok_or_else(|| FlameError::not_found("window is not managed by X server"))?;
        if reference.generation != 0 && reference.generation != self.generation_of(window) {
            return Err(FlameError::new(
                ErrorCode::StaleRevision,
                "X11 backend has no matching window generation",
            ));
        }
        Ok(window)
    }
    fn root_work_area(&self) -> FlameResult<Rect> {
        shared::root_work_area(|name| self.property32(self.root, name))
    }
    fn send_state(&self, window: Window, atom: Atom, action: FeatureAction) -> FlameResult<()> {
        shared::send_state(
            &self.conn,
            self.root,
            self.atom("_NET_WM_STATE"),
            window,
            atom,
            action,
        )
    }
    fn root_size(&self) -> Size {
        let root = &self.conn.setup().roots[self.screen];
        Size::new(
            i32::from(root.width_in_pixels),
            i32::from(root.height_in_pixels),
        )
    }
}

/// EWMH states removed by the control plane's `RestoreWindow`.
///
/// Restore is unminimize only; a maximized window stays maximized. Unmaximize has its own
/// placement transition and must not be folded into restore.
pub(crate) const RESTORE_REMOVED_STATES: [&str; 1] = ["_NET_WM_STATE_HIDDEN"];
fn unsupported(message: &'static str) -> FlameError {
    FlameError::new(ErrorCode::Unsupported, message)
}
fn signed(value: u32) -> i32 {
    value as i32
}

fn window_application_id(
    catalog: &ApplicationCatalog,
    wm_instance: &str,
    wm_class: &str,
) -> DesktopAppId {
    let identity = WindowApplicationIdentity::new(wm_instance, wm_class, "");
    catalog.find_by_window_identity(&identity).map_or_else(
        || {
            let fallback = [wm_class, wm_instance]
                .into_iter()
                .map(str::trim)
                .find(|value| !value.is_empty())
                .map_or_else(|| "unknown".to_owned(), str::to_ascii_lowercase);
            DesktopAppId::new(fallback)
        },
        |entry| entry.id.clone(),
    )
}

/// Split a raw `WM_CLASS` property (two NUL-separated tokens: instance first,
/// class second) into whitespace-trimmed `(instance, class)`. Missing tokens
/// map to empty strings; excess trailing bytes are ignored.
///
/// Borrowed when the token is valid UTF-8 (the common case), so a window
/// snapshot does not allocate two `String`s just to look up an app id. A NUL
/// byte can never be part of an invalid UTF-8 sequence, so splitting the raw
/// bytes and decoding each token is lossy-equivalent to decoding then splitting.
fn parse_wm_class(raw: &[u8]) -> (Cow<'_, str>, Cow<'_, str>) {
    fn token(part: Option<&[u8]>) -> Cow<'_, str> {
        match part {
            Some(bytes) => match std::str::from_utf8(bytes) {
                Ok(text) => Cow::Borrowed(text.trim()),
                Err(_) => Cow::Owned(String::from_utf8_lossy(bytes).trim().to_owned()),
            },
            None => Cow::Borrowed(""),
        }
    }
    let mut parts = raw.split(|byte| *byte == b'\0');
    (token(parts.next()), token(parts.next()))
}

/// Output owning a window rect: centre containment, else largest overlap, else
/// primary. Same rule as `wm.rs::select_output_for_rect` (not importable here).
fn output_for_window_rect(outputs: &[OutputSnapshot], rect: Rect) -> Option<OutputId> {
    let centre = Point::new(
        rect.x.saturating_add(rect.width / 2),
        rect.y.saturating_add(rect.height / 2),
    );
    if let Some(output) = outputs
        .iter()
        .find(|output| output.geometry.contains(centre))
    {
        return Some(output.id.clone());
    }
    let mut best: Option<(&OutputSnapshot, u64)> = None;
    for output in outputs {
        let width = rect
            .right()
            .min(output.geometry.right())
            .saturating_sub(rect.x.max(output.geometry.x));
        let height = rect
            .bottom()
            .min(output.geometry.bottom())
            .saturating_sub(rect.y.max(output.geometry.y));
        let area = u64::try_from(width)
            .unwrap_or(0)
            .saturating_mul(u64::try_from(height).unwrap_or(0));
        if area > 0 && best.is_none_or(|(_, score)| area > score) {
            best = Some((output, area));
        }
    }
    best.map(|(output, _)| output.id.clone()).or_else(|| {
        outputs
            .iter()
            .find(|output| output.primary)
            .map(|output| output.id.clone())
    })
}

// Window/workspace/input/application/session/shortcut ports and window snapshots
// live in the `ports` sibling module; the facade keeps connection state, the
// shared property helpers, and the pure derivation functions its tests exercise.
// This mirrors the facade pattern in
// `.vendor/smithay-master/src/desktop/wayland/popup/mod.rs`
// (`mod grab; mod manager; pub use grab::*; pub use manager::*;`).
mod ports;
pub(crate) use ports::{log_committed_startup_shortcuts, shortcut_action_for_key};

// Only a single RandR output may use the drawable root as a fallback.
// Disabled outputs on multi-monitor hardware must remain geometryless.
fn single_output_root_geometry(
    single_output: bool,
    root_size: Size,
    modes: &[DisplayMode],
) -> (Rect, ModeId) {
    if !single_output || !root_size.is_valid() {
        return (Rect::default(), ModeId(0));
    }
    let mode = modes
        .iter()
        .find(|mode| mode.resolution == root_size)
        .map_or(ModeId(0), |mode| mode.id);
    (Rect::from_parts(Point::new(0, 0), root_size), mode)
}
#[cfg(test)]
mod application_identity_tests;
#[cfg(test)]
mod output_derivation_tests;
#[cfg(test)]
mod restore_state_tests;
