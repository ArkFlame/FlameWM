//! `StatusNotifier` tray host for the panel `#tray-group`.
//!
//! Owns one `flamewm_tray::TrayWatcher` on the shell reactor (no thread, no timer). Items
//! project into `SLOT_COUNT` fixed template buttons (`tray-sni-1..N`). When more items than
//! fit exist, one slot is reserved for the chevron (`tray-sni-overflow`), which pages through
//! the list. Clicks forward to the item: primary = `Activate`, middle = `SecondaryActivate`,
//! secondary = `ContextMenu`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use flamewm_api::Point;
use flamewm_dbus_reactor::BusWatch;
use flamewm_tray::{
    menu_rows, parse_layout, plan_overflow, IconCacheKey, IconPixmap, ItemAction, ItemKey,
    ItemProps, LayoutReply, Status, TrayMenuRow, TrayRowKind, TrayWatcher,
};
use flamewm_ui_x11::{
    ActionPhase, PointerButton, RuntimeImage, SurfaceEvent, SurfaceHandle, SurfaceRuntime,
    UiDocumentAccess, UiDocumentView,
};

use crate::async_projection::schedule_visible_reporting_cache;
use crate::icon_loader::{IconLoader, IconTarget};
use crate::projection::project_tray_button;
use crate::taskbar_scale;

/// Fixed item buttons in the panel markup. With more items, one slot is the chevron's.
pub const SLOT_COUNT: usize = 6;
/// Action prefix of the item buttons: `tray.sni.<slot>`.
pub const SLOT_ACTION_PREFIX: &str = "tray.sni.";
/// Action of the overflow chevron.
pub const OVERFLOW_ACTION: &str = "tray.sni.overflow";
/// Rows one dbusmenu popup level can show; the task-menu markup carries this many `tray.menu.<n>`.
/// A level with more rows shows only its first `TRAY_MENU_ROWS`; scrolling is not implemented.
/// Sized for real apps (Steam's menu is 11 rows); keep in step with `ui/shell/task-menu.html`.
pub const TRAY_MENU_ROWS: usize = 32;
/// Action prefix of the dbusmenu popup rows.
pub const TRAY_MENU_ACTION_PREFIX: &str = "tray.menu.";
/// Tray image edge in CSS px (`.tray-button img`).
const ICON_CSS_PX: f32 = 17.0;
/// Generic glyph for an item with neither a name nor a pixmap.
const FALLBACK_ICON: &str = "application-x-executable";

/// Which items the panel shows on one page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrayWindow {
    /// Index of the first shown item in registry order.
    pub first: usize,
    /// Number of items shown on this page.
    pub shown: usize,
    /// Number of pages (1 when everything fits).
    pub pages: usize,
    /// True when the chevron is visible.
    pub chevron: bool,
}

/// Next page after `page`, wrapping to page 0 after the last of `pages` pages.
#[must_use]
pub const fn next_page(page: usize, pages: usize) -> usize {
    let pages = if pages == 0 { 1 } else { pages };
    (page % pages + 1) % pages
}

/// Pure paging policy: everything fits in `SLOT_COUNT`, or one slot goes to the chevron and
/// the list pages `SLOT_COUNT - 1` items at a time. `page` wraps modulo the page count.
#[must_use]
pub fn tray_window(total: usize, page: usize) -> TrayWindow {
    let plan = plan_overflow(total, SLOT_COUNT);
    if !plan.chevron {
        return TrayWindow {
            first: 0,
            shown: total,
            pages: 1,
            chevron: false,
        };
    }
    let per_page = plan.visible;
    let pages = total.div_ceil(per_page);
    let first = (page % pages) * per_page;
    TrayWindow {
        first,
        shown: per_page.min(total - first),
        pages,
        chevron: true,
    }
}

/// Device-px edge of a tray icon request (`ICON_CSS_PX` scaled by `scale`).
///
/// Panel projections pass the owning document's UI scale, so a tray icon
/// raster matches the device pixels its fixed CSS box occupies on that output.
/// The scale is already validated by the document (`set_ui_scale` clamps it),
/// so this only guards the raster edge against a degenerate result.
#[must_use]
pub fn icon_device_px(scale: f32) -> u32 {
    (ICON_CSS_PX * scale).round().max(1.0) as u32
}

/// Key of the pixmap closest to the target edge from above, else the largest one.
/// Item snapshots carry keys only; the bytes live in the watcher's bounded cache.
#[must_use]
pub fn best_pixmap(keys: &[IconCacheKey], edge: u32) -> Option<&IconCacheKey> {
    keys.iter()
        .filter(|key| key.width >= edge && key.height >= edge)
        .min_by_key(|key| key.width.max(key.height))
        .or_else(|| {
            keys.iter()
                .max_by_key(|key| u64::from(key.width) * u64::from(key.height))
        })
}

/// Row index named by a popup action (`tray.menu.<n>`); `None` for other actions and rows past the
/// projected popup.
fn menu_row_index(action: &str) -> Option<usize> {
    action
        .strip_prefix(TRAY_MENU_ACTION_PREFIX)?
        .parse::<usize>()
        .ok()
        .filter(|index| *index < TRAY_MENU_ROWS)
}

/// Dbusmenu popup row `action` (`tray.menu.<n>`) of an open tray menu, as the `Event` target.
/// `None` for other menus, other actions, out-of-range rows, disabled rows, dividers, submenu
/// parents and the `Back` row: those are handled by [`drill_tray_menu`].
#[must_use]
pub fn menu_row_target(
    kind: &crate::ContextMenuKind,
    action: &str,
) -> Option<(ItemKey, String, i32)> {
    let crate::ContextMenuKind::TrayItem {
        key,
        menu_path,
        rows,
        ..
    } = kind
    else {
        return None;
    };
    let row = rows
        .get(menu_row_index(action)?)
        .filter(|row| row.enabled)?;
    matches!(row.kind, TrayRowKind::Action | TrayRowKind::Toggle(_))
        .then(|| (key.clone(), menu_path.clone(), row.id))
}

/// The popup after a submenu row or the `Back` row of an open tray menu is pressed. `None` when the
/// action is not such a row, the row is disabled, or there is no level to return to.
#[must_use]
pub fn drill_tray_menu(
    kind: &crate::ContextMenuKind,
    action: &str,
) -> Option<crate::ContextMenuKind> {
    let crate::ContextMenuKind::TrayItem {
        key,
        menu_path,
        rows,
        trail,
    } = kind
    else {
        return None;
    };
    let (rows, trail) = match rows.get(menu_row_index(action)?)? {
        TrayMenuRow {
            kind: TrayRowKind::Submenu(children),
            enabled: true,
            ..
        } => {
            let level = std::iter::once(TrayMenuRow::back())
                .chain(children.iter().cloned())
                .collect::<Vec<TrayMenuRow>>();
            let mut trail = trail.clone();
            trail.push(rows.clone());
            (level, trail)
        }
        TrayMenuRow {
            kind: TrayRowKind::Back,
            ..
        } => {
            let mut trail = trail.clone();
            let previous = trail.pop()?;
            (previous, trail)
        }
        _ => return None,
    };
    Some(crate::ContextMenuKind::TrayItem {
        key: key.clone(),
        menu_path: menu_path.clone(),
        rows,
        trail,
    })
}

/// A dbusmenu layout that is ready to show as the popup's top level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMenuOpen {
    pub key: ItemKey,
    pub menu_path: String,
    pub rows: Vec<TrayMenuRow>,
    /// Root-coordinate device pixels of the click.
    pub pointer: Point,
}

/// How long a right-click waits for its item's `GetLayout` reply before falling back to the
/// item's own `ContextMenu` call. An item that never answers must not swallow the click.
pub const MENU_LAYOUT_DEADLINE: Duration = Duration::from_secs(2);

/// Whether a press of `button` opens the item's dbusmenu instead of calling the item. A secondary
/// press always does. An `ItemIsMenu` item is menu-only: its primary press opens the menu too, and
/// the item's `Activate` is never sent.
#[must_use]
pub fn opens_item_menu(button: PointerButton, item_is_menu: bool) -> bool {
    match button {
        PointerButton::Secondary => true,
        PointerButton::Primary => item_is_menu,
        _ => false,
    }
}

/// Pure deadline policy: `true` once a pending layout has waited at least `MENU_LAYOUT_DEADLINE`.
#[must_use]
pub fn layout_wait_expired(elapsed: Duration) -> bool {
    elapsed >= MENU_LAYOUT_DEADLINE
}

/// Slack past `MENU_LAYOUT_DEADLINE` so the one-shot wake lands strictly after the deadline.
pub const MENU_LAYOUT_WAKE_MARGIN: Duration = Duration::from_millis(10);

/// Pure next-wake policy: no pending layout means no wake (zero idle wakeups); a pending layout
/// wakes the loop once, just after its deadline, so a silent item expires without any D-Bus event.
#[must_use]
pub fn next_layout_wake(pending_since: Option<Instant>) -> Option<Instant> {
    pending_since?.checked_add(MENU_LAYOUT_DEADLINE + MENU_LAYOUT_WAKE_MARGIN)
}

/// Pure projection policy: repaint the panels only for a pending tray change, and never while
/// game mode is active. A gated change stays pending (coalesced) and projects on the first tick
/// after game mode exits, so the panel shows the current items without per-change repaints.
#[must_use]
pub const fn tray_projection_due(dirty: bool, game_mode_active: bool) -> bool {
    dirty && !game_mode_active
}

/// Pure menu-open policy: a pending tray menu never opens while game mode is active. Unlike a
/// tray projection, which stays pending and coalesces until exit, a menu request is not
/// deferred: its pointer and layout were captured before the game took focus and are stale by
/// exit, so the gated path drops the request instead of queueing a stale popup.
#[must_use]
pub const fn tray_menu_due(game_mode_active: bool) -> bool {
    !game_mode_active
}

/// The items the tray shows. A `Passive` item asks the host to hide it (`StatusNotifierItem`
/// spec), so it gets no slot; it returns once its status changes, which
/// `projection_visible_changed` sees as a changed entry.
fn visible_entries(entries: Vec<(ItemKey, ItemProps)>) -> Vec<(ItemKey, ItemProps)> {
    entries
        .into_iter()
        .filter(|(_, props)| props.status != Status::Passive)
        .collect()
}

/// The application name of a tray slot: the SNI `Title` first, then the `ToolTip` title. The
/// panel's native title tooltip supplies the standard hover delay without introducing another
/// overlay timer or changing tray input behavior.
fn tooltip_text(props: &ItemProps) -> &str {
    let title = props.title.trim();
    if title.is_empty() {
        props.tooltip_title.trim()
    } else {
        title
    }
}

/// True when two item snapshots differ in a field `TrayHost::project_into` paints. The
/// projection reads item order/count, the shown icon (`ItemProps::shown_icon`, which depends on
/// `status`), the hover text (`tooltip_text`, written as the slot's `title`) and the per-panel
/// scale. `menu_path` and `item_is_menu` feed the popup and hit-testing only, so a change to them
/// does not re-project every panel. Extend this if `project_into` starts reading another field.
fn projection_visible_changed(old: &[(ItemKey, ItemProps)], new: &[(ItemKey, ItemProps)]) -> bool {
    old.len() != new.len()
        || old
            .iter()
            .zip(new)
            .any(|((old_key, old_props), (new_key, new_props))| {
                old_key != new_key
                    || old_props.status != new_props.status
                    || old_props.icon_name != new_props.icon_name
                    || old_props.icon_pixmaps != new_props.icon_pixmaps
                    || old_props.attention_icon_name != new_props.attention_icon_name
                    || old_props.attention_icon_pixmaps != new_props.attention_icon_pixmaps
                    || tooltip_text(old_props) != tooltip_text(new_props)
            })
}

/// A right-click waiting for its item's `GetLayout` reply.
struct MenuRequest {
    key: ItemKey,
    menu_path: String,
    pointer: Point,
    requested_at: Instant,
}

/// The item a panel slot held on an inside press. A release carries the pressed node's slot
/// action, but the registry may have changed between the two events, so the slot can now hold a
/// different item. The release acts only when the slot still holds this key.
struct PressedSlot {
    slot: usize,
    key: ItemKey,
    /// Button that pressed. The backend emits a press only for the primary button, so a
    /// remembered press must never gate a middle/secondary release, which has no press of
    /// its own and may arrive after a lost primary release left this entry stale.
    button: PointerButton,
}

/// Converts one `ARGB32` (network order) pixmap to straight RGBA8 for the UI document.
/// The identity comes from the cache key, computed once at decode time, so repeated
/// projections do not re-hash the whole buffer and identical icons share one source.
#[must_use]
pub fn pixmap_to_image(pixmap: &IconPixmap, key: &IconCacheKey) -> RuntimeImage {
    // Sized up front: a `flat_map` reports no exact length, so `collect` would regrow the buffer.
    let mut pixels: Vec<u8> = Vec::with_capacity(pixmap.argb.len());
    pixels.extend(
        pixmap
            .argb
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|argb| [argb[1], argb[2], argb[3], argb[0]]),
    );
    RuntimeImage {
        source: format!(
            "tray-sni-{:016x}-{}x{}",
            key.fingerprint, pixmap.width, pixmap.height
        ),
        width: pixmap.width,
        height: pixmap.height,
        pixels,
    }
}

/// One panel slot's remembered conversion: the cache key it was built from and the RGBA image.
type SlotImage = Option<(IconCacheKey, RuntimeImage)>;

/// The slot's RGBA image. A matching key reuses the remembered conversion, so a re-projection of
/// an unchanged icon skips the ARGB->RGBA pass and the source-string format. A new key converts
/// once and replaces the slot's entry.
fn slot_image(slot: &mut SlotImage, pixmap: &IconPixmap, key: &IconCacheKey) -> RuntimeImage {
    if let Some((cached_key, image)) = slot.as_ref() {
        if cached_key == key {
            return image.clone();
        }
    }
    let image = pixmap_to_image(pixmap, key);
    *slot = Some((*key, image.clone()));
    image
}

/// Append one diagnostics failure record when the `StatusNotifier` watcher cannot start. The tray
/// is the only lost capability: the shell, panel, dock and window management keep running.
fn record_tray_unavailable(cause: impl std::fmt::Display) {
    use flamewm_session_core::diagnostics::{
        append_record, current_user_fallback_log_path, session_log_path, BlastRadius, FailureCode,
        FailureRecord,
    };
    let fallback = current_user_fallback_log_path();
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let log = session_log_path(
        std::env::var_os("XDG_STATE_HOME").as_deref(),
        home.as_deref(),
        &fallback,
    );
    let record = FailureRecord::at_now(
        "tray",
        FailureCode::SubsystemError,
        cause.to_string(),
        BlastRadius::new(
            ["session", "shell", "wm", "panel", "dock"],
            ["tray", "status_notifier"],
        ),
        true,
    );
    if let Err(error) = append_record(&log, &record) {
        flamewm_api::diag_eprintln!("flamewm-shell: tray failure record write failed: {error}");
    }
}

/// Pure snapshot of the watcher startup handshake. No bus, timer or reactor resource is held,
/// so the degrade decision can be tested without a session bus.
#[derive(Clone, Debug, PartialEq, Eq)]
enum TrayStartup {
    /// Watcher name, host name and matches installed: keep the tray host.
    Connected,
    /// No session bus, watcher name taken, host name taken, or match install failed.
    WatcherUnavailable(String),
}

/// The one startup decision: `None` keeps the host; `Some(cause)` is the single notice to record
/// before degrading to `None`. Only a connected watcher continues; every other outcome degrades,
/// so a missing watcher never aborts the shell, WM, panel or dock.
fn tray_degrade_cause(startup: &TrayStartup) -> Option<String> {
    match startup {
        TrayStartup::Connected => None,
        TrayStartup::WatcherUnavailable(message) => {
            Some(format!("StatusNotifier watcher unavailable: {message}"))
        }
    }
}

pub struct TrayHost {
    watcher: TrayWatcher,
    entries: Vec<(ItemKey, ItemProps)>,
    revision: Option<u64>,
    page: usize,
    dirty: bool,
    menu_request: Option<MenuRequest>,
    /// Item captured by the last inside tray press, cleared by the next tray release.
    pressed: Option<PressedSlot>,
    /// Converted RGBA image per panel slot, indexed by slot. Evicted when the slot empties or its
    /// icon bytes leave the watcher cache, so it holds at most one image per slot.
    slot_images: RefCell<[SlotImage; SLOT_COUNT]>,
    /// Applied tray state per panel document. Dropped on panel resync (`forget_panel_documents`).
    paints: RefCell<HashMap<SurfaceHandle, PanelTrayPaint>>,
}

impl TrayHost {
    /// Claims the `StatusNotifier` watcher name, or joins the watcher another process holds. `None`
    /// only when the session dial or the claim fails; the shell then runs without a tray.
    #[must_use]
    pub fn connect() -> Option<Self> {
        // Covers the StatusNotifier name claims and AddMatch round trips (blocking, bus-bound).
        let scope = flamewm_profiler::ProfilePoint::new("shell.tray.connect");
        let _s = scope.start();
        Self::from_opened(flamewm_dbus_reactor::BusPump::connect(
            flamewm_dbus_reactor::BusKind::Session,
        ))
    }

    /// Builds the tray over the session connection a worker dialed. The watcher's name claims still
    /// run here, so call it from the reactor's dial callback, never before the first frame. `None`
    /// when the dial or the name claims fail; the shell then runs without a tray.
    #[must_use]
    pub fn from_opened(
        opened: flamewm_api::FlameResult<flamewm_dbus_reactor::BusPump>,
    ) -> Option<Self> {
        match opened.and_then(Self::from_pump) {
            Ok(host) => {
                // The connected decision emits no notice; the host stays live.
                debug_assert!(tray_degrade_cause(&TrayStartup::Connected).is_none());
                Some(host)
            }
            Err(error) => {
                let startup = TrayStartup::WatcherUnavailable(error.message);
                if let Some(cause) = tray_degrade_cause(&startup) {
                    record_tray_unavailable(&cause);
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: StatusNotifier tray disabled (no tray items): {cause}"
                    );
                }
                None
            }
        }
    }

    /// [`TrayHost::connect`] over a session connection that is already open. The shell's reconnect
    /// dials on a worker thread and hands the connection here, so the reactor only claims the names.
    pub fn from_pump(pump: flamewm_dbus_reactor::BusPump) -> flamewm_api::FlameResult<Self> {
        TrayWatcher::from_pump(pump).map(Self::from_watcher)
    }

    /// Gives up the watcher and host names this host's connection holds. A replacement host calls
    /// it before its own claim, so the old connection cannot keep the name it is about to drop.
    pub fn release_names(&self) -> Result<(), String> {
        self.watcher.release_names().map_err(|error| error.message)
    }

    fn from_watcher(watcher: TrayWatcher) -> Self {
        Self {
            watcher,
            entries: Vec::new(),
            revision: None,
            page: 0,
            dirty: true,
            menu_request: None,
            pressed: None,
            slot_images: RefCell::new(std::array::from_fn(|_| None)),
            paints: RefCell::new(HashMap::new()),
        }
    }

    #[must_use]
    pub fn watch(&self) -> BusWatch {
        self.watcher.watch()
    }

    /// Drains bus traffic and refreshes the snapshot when the watcher revision moved.
    /// Projection happens later in the shell tick, which reads `take_dirty`.
    pub fn on_ready(&mut self) -> Result<(), String> {
        self.watcher.on_ready().map_err(|error| error.message)?;
        let revision = self.watcher.revision();
        if self.revision != Some(revision) {
            self.revision = Some(revision);
            let entries = visible_entries(self.watcher.entries());
            // The watcher revision moves on any registry change, but the panel only paints the
            // projection inputs. A menu-path-only change still updates the snapshot for
            // hit-testing and menu routing, yet must not force a full re-projection of every
            // panel. A hover-text change does re-project, since it is painted as the slot title.
            if entries != self.entries {
                if projection_visible_changed(&self.entries, &entries) {
                    self.dirty = true;
                }
                self.entries = entries;
            }
        }
        Ok(())
    }

    /// True once after any change that the panel must show.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// Peeks the pending projection flag without consuming it, so a gated tick leaves the change
    /// pending for the next ungated tick.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// True while the watcher still lists `key`; an open popup of a vanished item is closed on it.
    #[must_use]
    pub fn has_item(&self, key: &ItemKey) -> bool {
        self.entries.iter().any(|(entry, _)| entry == key)
    }

    /// Re-arms projection after a failed panel update.
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    fn window(&self) -> TrayWindow {
        tray_window(self.entries.len(), self.page)
    }

    fn item_for_slot(&self, slot: usize) -> Option<&(ItemKey, ItemProps)> {
        let window = self.window();
        (slot < window.shown)
            .then(|| self.entries.get(window.first + slot))
            .flatten()
    }

    fn cycle_page(&mut self) {
        self.page = next_page(self.page, self.window().pages);
        self.dirty = true;
    }

    /// When the loop must next run, or `None` when nothing is pending. Covers a pending right-click
    /// layout and any watcher request that has to time out, so a silent item settles without bus
    /// traffic. The shell tick arms its one-shot reactor wake from this value and calls
    /// [`Self::expire_timeouts`] when it fires.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        self.menu_deadline()
            .into_iter()
            .chain(self.watcher.next_expiry())
            .min()
    }

    /// Game-mode-gated variant of [`Self::next_deadline`]: while game mode is active no menu wake is
    /// armed, so a silent item cannot fall back to its own `ContextMenu` over the game. The pending
    /// request is dropped by [`Self::take_menu_ready_gated`], not deferred. Request timeouts still
    /// wake the loop, because settling them opens no popup.
    #[must_use]
    pub fn next_deadline_gated(&self, game_mode_active: bool) -> Option<Instant> {
        tray_menu_due(game_mode_active)
            .then(|| self.menu_deadline())
            .flatten()
            .into_iter()
            .chain(self.watcher.next_expiry())
            .min()
    }

    /// Settles the watcher requests that timed out. The shell calls it on the wake that
    /// [`Self::next_deadline`] armed, so the request is cleared in the same turn.
    pub fn expire_timeouts(&mut self) {
        self.watcher.expire_timeouts();
    }

    /// Wake for a pending right-click layout: its deadline plus a small margin.
    fn menu_deadline(&self) -> Option<Instant> {
        next_layout_wake(
            self.menu_request
                .as_ref()
                .map(|request| request.requested_at),
        )
    }

    /// Game-mode-gated variant of [`Self::take_menu_ready`]: during game mode a pending
    /// request -- whether its layout reply just arrived or its wait just expired -- is
    /// cancelled and discarded, mirroring the vanished-entry path, instead of opening a
    /// popup (or invoking the item's `ContextMenu` at the stale pre-game pointer) over the
    /// fullscreen game. The user can right-click again after game mode exits.
    pub fn take_menu_ready_gated(&mut self, game_mode_active: bool) -> Option<TrayMenuOpen> {
        if tray_menu_due(game_mode_active) {
            return self.take_menu_ready();
        }
        if let Some(request) = self.menu_request.take() {
            self.watcher.cancel_layout(&request.key);
        }
        None
    }

    /// Takes the layout of a pending right-click. A malformed or empty layout, a failed
    /// `GetLayout`, or a layout still missing after `MENU_LAYOUT_DEADLINE` falls back to the
    /// item's own `ContextMenu` call.
    pub fn take_menu_ready(&mut self) -> Option<TrayMenuOpen> {
        let key = self.menu_request.as_ref()?.key.clone();
        if !self.entries.iter().any(|(item, _)| item == &key) {
            self.menu_request.take();
            self.watcher.cancel_layout(&key);
            return None;
        }
        let request = self.menu_request.as_ref()?;
        let reply = match self.watcher.take_layout(&request.key) {
            Some(reply) => reply,
            None if layout_wait_expired(request.requested_at.elapsed()) => {
                // The item stayed silent: forget its request so a late reply is discarded.
                self.watcher.cancel_layout(&request.key);
                LayoutReply::Failed
            }
            None => return None,
        };
        let request = self.menu_request.take()?;
        let rows = match reply {
            LayoutReply::Menu(node) => menu_rows(&parse_layout(&node)),
            LayoutReply::Failed => Vec::new(),
        };
        if rows.is_empty() {
            self.invoke_context_menu(&request.key, request.pointer);
            return None;
        }
        Some(TrayMenuOpen {
            key: request.key,
            menu_path: request.menu_path,
            rows,
            pointer: request.pointer,
        })
    }

    /// Sends the dbusmenu `clicked` event for an open popup row, nonfatal on bus failure.
    pub fn send_menu_event(&self, key: &ItemKey, menu_path: &str, id: i32) {
        if let Err(error) = self.watcher.send_menu_event(key, menu_path, id) {
            crate::log_limit::emit(
                "tray menu event failed",
                format_args!("flamewm-shell: tray menu event failed: {}", error.message),
            );
        }
    }

    fn invoke_context_menu(&self, key: &ItemKey, pointer: Point) {
        if let Err(error) = self
            .watcher
            .invoke(key, ItemAction::ContextMenu, pointer.x, pointer.y)
        {
            crate::log_limit::emit(
                "tray item call failed",
                format_args!("flamewm-shell: tray item call failed: {}", error.message),
            );
        }
    }

    /// Routes a tray button press or release. Returns `true` when the event belongs to the tray
    /// and must not reach the panel router. Only inside releases act; an inside press remembers
    /// which item the slot held, so a registry change cannot retarget the release.
    pub fn handle_event(&mut self, event: &SurfaceEvent, runtime: &mut SurfaceRuntime) -> bool {
        let action = event.action.action.as_str();
        if !action.starts_with(SLOT_ACTION_PREFIX) {
            return false;
        }
        // A wheel tick over an item is a `Scroll` step, not a press. The native layer delivers each
        // tick once, as a `Motion` event carrying the wheel button (render-x11 `node_wheel_targets`).
        // Every phase of a wheel button is consumed here, so a wheel never sets the pressed slot or
        // activates the item.
        let wheel = match PointerButton::from_raw_x(event.action.button) {
            PointerButton::WheelUp => Some(-1),
            PointerButton::WheelDown => Some(1),
            _ => None,
        };
        if let Some(delta) = wheel {
            if event.action.phase == ActionPhase::Motion && event.action.inside {
                let slot = action
                    .strip_prefix(SLOT_ACTION_PREFIX)
                    .and_then(|value| value.parse::<usize>().ok())
                    .filter(|slot| *slot < SLOT_COUNT);
                if let Some((key, _)) = slot.and_then(|slot| self.item_for_slot(slot)) {
                    if let Err(error) = self.watcher.scroll(key, delta) {
                        flamewm_api::diag_eprintln!("flamewm-shell: tray scroll failed: {error}");
                    }
                }
            }
            return true;
        }
        if event.action.phase == ActionPhase::Press {
            let pressed = if event.action.inside {
                action
                    .strip_prefix(SLOT_ACTION_PREFIX)
                    .and_then(|value| value.parse::<usize>().ok())
                    .filter(|slot| *slot < SLOT_COUNT)
                    .and_then(|slot| {
                        self.item_for_slot(slot).map(|(key, _)| PressedSlot {
                            slot,
                            key: key.clone(),
                            button: PointerButton::from_raw_x(event.action.button),
                        })
                    })
            } else {
                None
            };
            self.pressed = pressed;
            return false;
        }
        if event.action.phase != ActionPhase::Release {
            return false;
        }
        let pressed = self.pressed.take();
        if !event.action.inside {
            return false;
        }
        if action == OVERFLOW_ACTION {
            self.cycle_page();
            return true;
        }
        let Some(slot) = action
            .strip_prefix(SLOT_ACTION_PREFIX)
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|slot| *slot < SLOT_COUNT)
        else {
            return false;
        };
        let button = PointerButton::from_raw_x(event.action.button);
        let method = match button {
            PointerButton::Primary => ItemAction::Activate,
            PointerButton::Middle => ItemAction::SecondaryActivate,
            PointerButton::Secondary => ItemAction::ContextMenu,
            _ => return true,
        };
        let Some((key, props)) = self.item_for_slot(slot) else {
            return true;
        };
        // The registry can change while the button is held: an item may exit or reorder, so the
        // slot now holds a different item than the one pressed. Consume the release without
        // acting on the replacement. Only a release of the button that pressed counts: a
        // middle/secondary release has no press of its own, so a stale primary press (its
        // release lost) must not suppress it, and a press on another slot must not retarget
        // this release onto that slot's replacement.
        if let Some(pressed) = pressed {
            if pressed.button == button && (pressed.slot != slot || &pressed.key != key) {
                return true;
            }
        }
        let key = key.clone();
        let menu_path = props.menu_path.clone();
        let opens_menu = opens_item_menu(button, props.item_is_menu);
        // A menu-opening press that cannot show the layout falls back to the item's own
        // ContextMenu, never to Activate (an ItemIsMenu item has no meaningful Activate).
        let method = if opens_menu {
            ItemAction::ContextMenu
        } else {
            method
        };
        let Ok(origin) = runtime.surface_device_rect(event.surface) else {
            return true;
        };
        // Root-space logical point, the same space as the menu anchor and the item call.
        let ui_scale = runtime.surface_ui_scale(event.surface).unwrap_or(1.0);
        let root = crate::runtime::surface_root_point(
            (origin.x, origin.y),
            (event.action.x, event.action.y),
            ui_scale,
        );
        let (x, y) = (root.x, root.y);
        // An item with a dbusmenu object shows its entries in the panel popup; its own
        // ContextMenu call is the fallback when the layout is unavailable.
        if let (true, Some(path)) = (opens_menu, menu_path) {
            if self
                .menu_request
                .as_ref()
                .is_some_and(|request| request.key == key && request.menu_path == path)
            {
                // A second click on the same item while GetLayout is pending must not replace
                // the request whose reply the existing deadline is already tracking.
                return true;
            }
            if let Some(request) = self.menu_request.take() {
                // Only one layout request is tracked. Cancel its watcher state before routing a
                // new item, or a late reply could be mistaken for the replacement request.
                self.watcher.cancel_layout(&request.key);
            }
            match self.watcher.request_layout(&key, &path) {
                Ok(()) => {
                    self.menu_request = Some(MenuRequest {
                        key,
                        menu_path: path,
                        pointer: Point { x, y },
                        requested_at: Instant::now(),
                    });
                    return true;
                }
                Err(error) => {
                    crate::log_limit::emit(
                        "tray layout request failed",
                        format_args!(
                            "flamewm-shell: tray layout request failed: {}",
                            error.message
                        ),
                    );
                }
            }
        }
        if let Err(error) = self.watcher.invoke(&key, method, x, y) {
            crate::log_limit::emit(
                "tray item call failed",
                format_args!("flamewm-shell: tray item call failed: {}", error.message),
            );
        }
        true
    }

    /// Projects visible item slots and the chevron into one panel document. Unkeyed: nothing is
    /// remembered, so every slot and the chevron are written. Panel callers use `project_panel`.
    pub fn project(
        &self,
        document: &mut impl UiDocumentAccess,
        loader: Option<&mut IconLoader>,
    ) -> Result<(), String> {
        self.project_into(
            &mut PanelTrayPaint::default(),
            document,
            loader,
            icon_device_px(taskbar_scale::factor()),
        )
    }

    /// Projects into one panel document, writing only the slots and chevron whose applied state
    /// changed since this panel's last projection. A first projection, a changed UI scale, or a
    /// forgotten document (`forget_panel_documents`) starts from the default state and writes all.
    pub fn project_panel(
        &self,
        panel: SurfaceHandle,
        document: &mut UiDocumentView<'_>,
        loader: Option<&mut IconLoader>,
    ) -> Result<(), String> {
        // The panel document owns its output's UI scale (applied at surface
        // creation and re-synced on every scale change), so this is the
        // per-panel scale, not one process-global factor.
        let scale = document.runtime_document().ui_scale();
        let mut paints = self.paints.borrow_mut();
        let paint = paints.entry(panel).or_default();
        if paint.scale != Some(scale.to_bits()) {
            *paint = PanelTrayPaint {
                scale: Some(scale.to_bits()),
                ..PanelTrayPaint::default()
            };
        }
        self.project_into(paint, document, loader, icon_device_px(scale))
    }

    /// Drops the applied-state record of every panel `live` rejects, so a removed panel's entry
    /// does not outlive it. Call after a full pass over the live panels.
    pub fn retain_panels(&self, mut live: impl FnMut(SurfaceHandle) -> bool) {
        self.paints.borrow_mut().retain(|panel, _| live(*panel));
    }

    /// Drops every panel's applied-state record. Call when panel documents are rebuilt from the
    /// template (resync), so the next projection rewrites every slot.
    pub fn forget_panel_documents(&self) {
        self.paints.borrow_mut().clear();
    }

    /// Demotes one panel's `NamedCached` record for one tray slot to `Named`. Call after a
    /// completion or cached repaint wrote that slot's node in this panel: the node then shows the
    /// raster the binding named at that moment, which the record may no longer match. `Named` is
    /// never skipped, so the next projection of the panel re-runs the named path for the slot.
    /// Other record states are left as they are.
    pub fn forget_named_slot_record(&self, panel: SurfaceHandle, slot: usize) {
        let mut paints = self.paints.borrow_mut();
        if let Some(record) = paints
            .get_mut(&panel)
            .and_then(|paint| paint.slots.get_mut(slot))
        {
            if matches!(record, Some(SlotPaint::NamedCached { .. })) {
                *record = Some(SlotPaint::Named);
            }
        }
    }

    /// Demotes every panel's `NamedCached` record, for all tray slots, to `Named`. Call when the
    /// icon index changes what a name resolves to: the cached rasters are then stale for a name
    /// whose key and generation did not move, so each slot must re-run the named path.
    pub fn forget_named_cached_records(&self) {
        for paint in self.paints.borrow_mut().values_mut() {
            for record in &mut paint.slots {
                if matches!(record, Some(SlotPaint::NamedCached { .. })) {
                    *record = Some(SlotPaint::Named);
                }
            }
        }
    }

    fn project_into(
        &self,
        paint: &mut PanelTrayPaint,
        document: &mut impl UiDocumentAccess,
        loader: Option<&mut IconLoader>,
        edge: u32,
    ) -> Result<(), String> {
        let mut loader = loader;
        // One window for the whole projection: the slots, the chevron flag and the
        // capsule visibility all read the same paging state.
        let window = self.window();
        SNI_SHOWN.store(window.shown > 0, std::sync::atomic::Ordering::Relaxed);
        SNI_SHOWN_COUNT.store(window.shown, std::sync::atomic::Ordering::Relaxed);
        // The per-slot image cache is a `RefCell` borrowed only for the length of this call.
        let mut slot_images = self.slot_images.borrow_mut();
        // Fixed node ids per slot: reuse two buffers instead of allocating a fresh
        // `String` pair for every slot on every tray projection.
        let mut slot_id = String::with_capacity(16);
        let mut icon_id = String::with_capacity(21);
        for slot in 0..SLOT_COUNT {
            slot_id.clear();
            let _ = write!(slot_id, "tray-sni-{}", slot + 1);
            icon_id.clear();
            let _ = write!(icon_id, "{slot_id}-icon");
            let Some((_, props)) = (slot < window.shown)
                .then(|| self.entries.get(window.first + slot))
                .flatten()
            else {
                // An emptied slot drops its image: the next item in it converts fresh.
                slot_images[slot] = None;
                if paint.slots[slot] != Some(SlotPaint::Hidden) {
                    document.visible(&slot_id, false)?;
                    project_tray_button(document, &slot_id, false)?;
                    paint.slots[slot] = Some(SlotPaint::Hidden);
                }
                paint.tips[slot] = None;
                continue;
            };
            if !matches!(
                paint.slots[slot],
                Some(SlotPaint::Pixmap(_) | SlotPaint::Named | SlotPaint::NamedCached { .. })
            ) {
                document.visible(&slot_id, true)?;
                project_tray_button(document, &slot_id, true)?;
            }
            // The hover text is the item's ToolTip title (or its title). Written only when it
            // changes, so a re-projection with the same text touches no node.
            let tip = tooltip_text(props);
            if paint.tips[slot].as_deref() != Some(tip) {
                document.attribute(&slot_id, "title", tip)?;
                paint.tips[slot] = Some(tip.to_owned());
            }
            let (icon_name, icon_pixmaps) = props.shown_icon();
            if let Some(key) = best_pixmap(icon_pixmaps, edge) {
                if let Some(pixmap) = self.watcher.cached_pixmap(key) {
                    // The node already shows this exact pixmap: nothing to convert or write.
                    if paint.slots[slot] != Some(SlotPaint::Pixmap(*key)) {
                        // A placeholder raster still in flight for this slot must not land on top.
                        crate::async_projection::forget_target_bindings(IconTarget::TraySlot(
                            slot as u8,
                        ));
                        let image = slot_image(&mut slot_images[slot], pixmap, key);
                        document.image_rgba8(&icon_id, image)?;
                        paint.slots[slot] = Some(SlotPaint::Pixmap(*key));
                    }
                    continue;
                }
                // A key whose bytes were LRU-evicted falls through to the item's
                // named icon (or the fallback glyph), never to a fresh buffer copy.
                slot_images[slot] = None;
            }
            let name = if icon_name.is_empty() {
                FALLBACK_ICON
            } else {
                icon_name
            };
            // A slot that already shows this cached raster for the same name, edge and loader
            // generation is not repainted: the node holds that exact image. A theme change bumps
            // the generation and so re-runs the path. A placeholder is never recorded as cached,
            // so a raster that arrives later is still picked up on the next projection. The live
            // binding must still name this key: another panel's projection or a late completion
            // can rebind the shared tray target and repaint this panel's node.
            let generation = loader.as_deref().map(IconLoader::generation);
            // `schedule_visible_reporting_cache` validates the live binding once
            // (`refresh_binding`) and already skips pending placeholders, so do not
            // re-check `shows_key` first: one validation per paint.
            let cached = schedule_visible_reporting_cache(
                document,
                &icon_id,
                &mut loader.as_deref_mut(),
                IconTarget::TraySlot(slot as u8),
                name,
                edge,
                edge,
            )?;
            if cached {
                let unchanged = matches!(
                    &paint.slots[slot],
                    Some(SlotPaint::NamedCached {
                        name: shown,
                        edge: shown_edge,
                        generation: shown_generation,
                    }) if shown.as_str() == name
                        && *shown_edge == edge
                        && *shown_generation == generation
                );
                if !unchanged {
                    paint.slots[slot] = Some(SlotPaint::NamedCached {
                        name: name.to_owned(),
                        edge,
                        generation,
                    });
                }
            } else if paint.slots[slot] != Some(SlotPaint::Named) {
                paint.slots[slot] = Some(SlotPaint::Named);
            }
        }
        let chevron = window.chevron;
        if paint.chevron != Some(chevron) {
            document.visible("tray-sni-overflow", chevron)?;
            project_tray_button(document, "tray-sni-overflow", chevron)?;
            paint.chevron = Some(chevron);
        }
        Ok(())
    }
}

/// What one slot's node was last written to show. A slot whose state already matches its new
/// projection is not written again.
#[derive(Clone, Debug, PartialEq, Eq)]
enum SlotPaint {
    /// Collapsed: hidden and zero-width.
    Hidden,
    /// Shown with the converted pixmap of this cache key.
    Pixmap(IconCacheKey),
    /// Shown through the named or fallback icon path (placeholder or pending).
    Named,
    /// Shown through the named path with the cached raster of `name` at `edge`, under this loader
    /// generation (`None` without a loader). Identical bindings are not rewritten.
    NamedCached {
        name: String,
        edge: u32,
        generation: Option<u64>,
    },
}

/// One panel document's applied tray state. `scale` is the UI factor the sizes were written with.
#[derive(Default)]
struct PanelTrayPaint {
    scale: Option<u32>,
    slots: [Option<SlotPaint>; SLOT_COUNT],
    /// The hover text last written to each slot's `title`.
    tips: [Option<String>; SLOT_COUNT],
    chevron: Option<bool>,
}

/// Whether any `StatusNotifier` item is projected; keeps the tray capsule painted.
static SNI_SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn sni_shown() -> bool {
    SNI_SHOWN.load(std::sync::atomic::Ordering::Relaxed)
}

/// Number of `StatusNotifier` items projected into tray slots: the same `window.shown` count that
/// drives the slot visibility, so the taskbar's tray budget matches the buttons on screen.
static SNI_SHOWN_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(crate) fn sni_shown_count() -> usize {
    SNI_SHOWN_COUNT.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_only_items_open_their_menu_on_primary_press() {
        // An ItemIsMenu item: primary opens the menu instead of Activate.
        assert!(opens_item_menu(PointerButton::Primary, true));
        // An ordinary item: primary still activates.
        assert!(!opens_item_menu(PointerButton::Primary, false));
        // Secondary always opens the menu; middle never does.
        assert!(opens_item_menu(PointerButton::Secondary, false));
        assert!(!opens_item_menu(PointerButton::Middle, true));
    }

    #[test]
    fn dbusmenu_level_keeps_every_row_a_real_app_sends() {
        // Steam's menu is 11 rows (games, separator, Store, Library, Community, separator, Exit):
        // the last row must still have a markup slot and a row action.
        const { assert!(TRAY_MENU_ROWS >= 11) };
        assert_eq!(menu_row_index("tray.menu.10"), Some(10));
        let last = TRAY_MENU_ROWS - 1;
        assert_eq!(menu_row_index(&format!("tray.menu.{last}")), Some(last));
        assert_eq!(menu_row_index(&format!("tray.menu.{TRAY_MENU_ROWS}")), None);
    }

    #[test]
    fn everything_fits_without_chevron_or_paging() {
        for total in 0..=SLOT_COUNT {
            let window = tray_window(total, 3);
            assert_eq!(
                window,
                TrayWindow {
                    first: 0,
                    shown: total,
                    pages: 1,
                    chevron: false
                }
            );
        }
    }

    #[test]
    fn overflow_pages_through_all_items_and_wraps() {
        // 13 items: one chevron slot, 5 items per page -> 3 pages (5, 5, 3).
        let pages: Vec<TrayWindow> = (0..4).map(|page| tray_window(13, page)).collect();
        assert_eq!(pages[0].first, 0);
        assert_eq!(pages[0].shown, 5);
        assert_eq!(pages[1].first, 5);
        assert_eq!(pages[2].first, 10);
        assert_eq!(pages[2].shown, 3);
        assert!(pages
            .iter()
            .all(|window| window.chevron && window.pages == 3));
        assert_eq!(pages[3].first, 0, "page wraps to the first page");
    }

    #[test]
    fn page_cycle_wraps_back_to_the_first_page() {
        let mut page = 0;
        let mut visited = Vec::new();
        for _ in 0..4 {
            visited.push(tray_window(13, page).first);
            page = next_page(page, tray_window(13, page).pages);
        }
        assert_eq!(visited, vec![0, 5, 10, 0], "three pages, then page 1 again");
        assert_eq!(next_page(0, 0), 0, "no pages stays on page 0");
    }

    #[test]
    fn tray_projection_is_gated_off_during_game_mode_and_coalesces_until_exit() {
        // Idle: nothing pending, nothing to project.
        assert!(!tray_projection_due(false, false));
        assert!(!tray_projection_due(false, true));
        // A pending change projects outside game mode.
        assert!(tray_projection_due(true, false));
        // Game mode suppresses the repaint, and the change stays pending across ticks.
        let mut dirty = true;
        for _ in 0..1000 {
            assert!(!tray_projection_due(dirty, true));
        }
        assert!(dirty, "a gated tick must not consume the pending change");
        // First tick after exit projects exactly once, then goes quiet.
        assert!(tray_projection_due(dirty, false));
        dirty = false;
        assert!(!tray_projection_due(dirty, false));
    }

    #[test]
    fn menu_row_target_resolves_only_enabled_rows_of_tray_menus() {
        let key = ItemKey::new(":1.9", "/StatusNotifierItem").expect("key");
        let kind = crate::ContextMenuKind::TrayItem {
            key: key.clone(),
            menu_path: "/MenuBar".to_owned(),
            rows: vec![
                TrayMenuRow {
                    id: 4,
                    label: "Open".into(),
                    enabled: true,
                    kind: TrayRowKind::Action,
                },
                TrayMenuRow {
                    id: 5,
                    label: "Quit".into(),
                    enabled: false,
                    kind: TrayRowKind::Action,
                },
            ],
            trail: Vec::new(),
        };
        assert_eq!(
            menu_row_target(&kind, "tray.menu.0"),
            Some((key, "/MenuBar".to_owned(), 4))
        );
        assert_eq!(menu_row_target(&kind, "tray.menu.1"), None, "disabled");
        assert_eq!(menu_row_target(&kind, "tray.menu.2"), None, "no such row");
        assert_eq!(menu_row_target(&kind, "tray.menu.x"), None, "not an index");
        assert_eq!(menu_row_target(&kind, "tray.sni.1"), None, "other prefix");
        let other = crate::ContextMenuKind::Taskbar;
        assert_eq!(menu_row_target(&other, "tray.menu.0"), None, "other menu");
    }

    #[test]
    fn submenu_rows_drill_down_and_back_up_without_an_event() {
        let key = ItemKey::new(":1.9", "/StatusNotifierItem").expect("key");
        let child = |id: i32, label: &str| TrayMenuRow {
            id,
            label: label.into(),
            enabled: true,
            kind: TrayRowKind::Action,
        };
        let root = crate::ContextMenuKind::TrayItem {
            key: key.clone(),
            menu_path: "/MenuBar".to_owned(),
            rows: vec![
                TrayMenuRow {
                    id: 10,
                    label: "Steam".into(),
                    enabled: true,
                    kind: TrayRowKind::Submenu(vec![child(11, "Library")]),
                },
                TrayMenuRow {
                    id: 12,
                    label: "Off".into(),
                    enabled: false,
                    kind: TrayRowKind::Submenu(vec![child(13, "Hidden")]),
                },
            ],
            trail: Vec::new(),
        };
        // A submenu parent is never an event target; a disabled one does not open.
        assert_eq!(menu_row_target(&root, "tray.menu.0"), None);
        assert_eq!(drill_tray_menu(&root, "tray.menu.1"), None, "disabled");

        let inside = drill_tray_menu(&root, "tray.menu.0").expect("submenu opens");
        let crate::ContextMenuKind::TrayItem { rows, trail, .. } = &inside else {
            panic!("drilled popup stays a tray menu");
        };
        assert_eq!(rows[0].kind, TrayRowKind::Back);
        assert_eq!(rows[1].label, "Library");
        assert_eq!(trail.len(), 1);
        assert_eq!(
            menu_row_target(&inside, "tray.menu.1"),
            Some((key.clone(), "/MenuBar".to_owned(), 11))
        );
        assert_eq!(
            menu_row_target(&inside, "tray.menu.0"),
            None,
            "Back is no event"
        );

        let back = drill_tray_menu(&inside, "tray.menu.0").expect("back returns");
        assert_eq!(back, root, "Back restores the level above exactly");
        // A Back row with nothing above it cannot pop.
        let stray = crate::ContextMenuKind::TrayItem {
            key,
            menu_path: "/MenuBar".to_owned(),
            rows: vec![TrayMenuRow::back()],
            trail: Vec::new(),
        };
        assert_eq!(drill_tray_menu(&stray, "tray.menu.0"), None);
    }

    #[test]
    fn tray_tooltip_prefers_trimmed_application_title_and_falls_back_to_tooltip_title() {
        assert_eq!(
            tooltip_text(&ItemProps {
                title: "  Steam  ".into(),
                tooltip_title: "Steam status".into(),
                ..ItemProps::default()
            }),
            "Steam"
        );
        assert_eq!(
            tooltip_text(&ItemProps {
                title: "  ".into(),
                tooltip_title: "  Mail  ".into(),
                ..ItemProps::default()
            }),
            "Mail"
        );
        assert_eq!(tooltip_text(&ItemProps::default()), "");
    }

    #[test]
    fn attention_status_and_hover_text_reproject_but_menu_path_does_not() {
        let key = ItemKey::new(":1.9", "/StatusNotifierItem").expect("key");
        let idle = ItemProps {
            icon_name: "chat".into(),
            ..ItemProps::default()
        };
        let attention = ItemProps {
            status: Status::NeedsAttention,
            ..idle.clone()
        };
        assert!(projection_visible_changed(
            &[(key.clone(), idle.clone())],
            &[(key.clone(), attention)]
        ));
        assert!(!projection_visible_changed(
            &[(key.clone(), idle.clone())],
            &[(key.clone(), idle.clone())]
        ));
        // The item name is the preferred native-title tooltip; ToolTip title is the fallback.
        let retitled = ItemProps {
            title: "Other".into(),
            ..idle.clone()
        };
        assert!(projection_visible_changed(
            &[(key.clone(), idle.clone())],
            &[(key.clone(), retitled.clone())]
        ));
        let tipped = ItemProps {
            tooltip_title: "Tip".into(),
            ..idle.clone()
        };
        assert!(projection_visible_changed(
            &[(key.clone(), idle.clone())],
            &[(key.clone(), tipped.clone())]
        ));
        let tipped_retitled = ItemProps {
            title: "Other".into(),
            ..tipped.clone()
        };
        assert!(projection_visible_changed(
            &[(key.clone(), tipped)],
            &[(key.clone(), tipped_retitled)]
        ));
        // The menu path feeds the popup and hit-testing only.
        let remenu = ItemProps {
            menu_path: Some("/Other".into()),
            ..idle.clone()
        };
        assert!(!projection_visible_changed(
            &[(key.clone(), idle)],
            &[(key, remenu)]
        ));
    }

    #[test]
    fn passive_items_get_no_slot_but_attention_items_do() {
        let item = |id: &str, status: Status| {
            (
                ItemKey::new(":1.9", "/StatusNotifierItem").expect("key"),
                ItemProps {
                    id: id.into(),
                    status,
                    ..ItemProps::default()
                },
            )
        };
        let shown = visible_entries(vec![
            item("idle", Status::Passive),
            item("chat", Status::NeedsAttention),
            item("app", Status::Active),
        ]);
        let ids: Vec<&str> = shown.iter().map(|(_, props)| props.id.as_str()).collect();
        assert_eq!(ids, ["chat", "app"]);
    }

    #[test]
    fn best_pixmap_prefers_smallest_size_at_or_above_edge() {
        let make = |edge: u32| IconCacheKey {
            width: edge,
            height: edge,
            fingerprint: 0,
        };
        let keys = [make(16), make(32), make(24)];
        assert_eq!(best_pixmap(&keys, 17).map(|key| key.width), Some(24));
        assert_eq!(best_pixmap(&keys, 40).map(|key| key.width), Some(32));
        assert_eq!(best_pixmap(&[], 17), None);
    }

    #[test]
    fn pixmap_conversion_rotates_argb_to_rgba_and_uses_stable_cache_source() {
        let pixmap = IconPixmap {
            width: 1,
            height: 1,
            argb: vec![0x80, 0x11, 0x22, 0x33],
        };
        let key = IconCacheKey::for_pixmap(&pixmap);
        let image = pixmap_to_image(&pixmap, &key);
        assert_eq!(image.pixels, vec![0x11, 0x22, 0x33, 0x80]);
        assert_eq!((image.width, image.height), (1, 1));
        assert_eq!(image.source, pixmap_to_image(&pixmap, &key).source);
        assert!(image.source.contains(&format!("{:016x}", key.fingerprint)));
    }

    #[test]
    fn slot_image_reuses_its_conversion_for_the_same_key_and_replaces_on_a_new_key() {
        let first = IconPixmap {
            width: 1,
            height: 1,
            argb: vec![0x80, 0x11, 0x22, 0x33],
        };
        let second = IconPixmap {
            width: 1,
            height: 1,
            argb: vec![0xff, 0x44, 0x55, 0x66],
        };
        let first_key = IconCacheKey::for_pixmap(&first);
        let second_key = IconCacheKey::for_pixmap(&second);
        let mut slot: SlotImage = None;

        let converted = slot_image(&mut slot, &first, &first_key);
        assert_eq!(converted.pixels, vec![0x11, 0x22, 0x33, 0x80]);
        assert_eq!(slot.as_ref().map(|(key, _)| *key), Some(first_key));

        // The key is the identity: the same key returns the remembered conversion, so the
        // pixmap passed alongside it is not converted again.
        let reused = slot_image(&mut slot, &second, &first_key);
        assert_eq!(reused.pixels, converted.pixels);
        assert_eq!(reused.source, converted.source);

        // A new key converts once and replaces the remembered entry.
        let replaced = slot_image(&mut slot, &second, &second_key);
        assert_eq!(replaced.pixels, vec![0x44, 0x55, 0x66, 0xff]);
        assert_eq!(slot.as_ref().map(|(key, _)| *key), Some(second_key));

        // Emptying the slot evicts the image.
        slot = None;
        assert!(slot.is_none());
    }
}

#[cfg(test)]
mod tray_menu_deadline_tests {
    use super::*;

    #[test]
    fn layout_wait_gives_up_exactly_at_the_deadline() {
        assert!(!layout_wait_expired(Duration::ZERO));
        assert!(!layout_wait_expired(
            MENU_LAYOUT_DEADLINE
                .checked_sub(Duration::from_millis(1))
                .expect("deadline exceeds 1 ms")
        ));
        assert!(layout_wait_expired(MENU_LAYOUT_DEADLINE));
        assert!(layout_wait_expired(
            MENU_LAYOUT_DEADLINE + Duration::from_secs(60)
        ));
        assert_eq!(MENU_LAYOUT_DEADLINE, Duration::from_secs(2));
    }

    #[test]
    fn idle_tray_arms_no_wake() {
        assert_eq!(next_layout_wake(None), None);
    }

    #[test]
    fn pending_layout_wakes_once_just_after_its_deadline() {
        let requested = Instant::now();
        let wake = next_layout_wake(Some(requested)).expect("wake for pending layout");
        let delay = wake.duration_since(requested);
        assert_eq!(delay, MENU_LAYOUT_DEADLINE + MENU_LAYOUT_WAKE_MARGIN);
        // The wake itself must satisfy the expiry policy, or the loop would wake without expiring.
        assert!(layout_wait_expired(delay));
        assert!(!layout_wait_expired(
            delay
                .checked_sub(MENU_LAYOUT_WAKE_MARGIN)
                .and_then(|remaining| remaining.checked_sub(Duration::from_millis(1)))
                .expect("delay exceeds margin and 1 ms")
        ));
    }
}

#[cfg(test)]
mod tray_startup_tests {
    use super::*;

    #[test]
    fn only_connected_watcher_keeps_the_host_and_unavailable_degrades_with_one_notice() {
        // The success path emits no notice and keeps the host.
        assert_eq!(tray_degrade_cause(&TrayStartup::Connected), None);

        // A missing watcher degrades with exactly one notice and never an abort path.
        let cause = tray_degrade_cause(&TrayStartup::WatcherUnavailable(
            "no session bus".to_owned(),
        ));
        assert_eq!(
            cause.as_deref(),
            Some("StatusNotifier watcher unavailable: no session bus")
        );
    }
}
