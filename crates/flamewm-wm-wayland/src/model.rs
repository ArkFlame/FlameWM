//! Pure window-management model for the Wayland compositor.
//!
//! No smithay types live here, so stacking, workspaces, hit testing, shortcut parsing and
//! maximize/fullscreen geometry are unit-testable without a display. Workspace topology and
//! the shortcut action names come from `flamewm-api` / `flamewm-platform` (shared with X11).

use std::collections::BTreeMap;

use flamewm_api::shortcuts::KeyBinding;
use flamewm_api::workspace::{GridDirection, MAX_WORKSPACES, workspace_neighbor};
use flamewm_window_core::edge_resize::{Axis, move_shared_edge};
use flamewm_window_core::keyboard_tile::Direction;
use flamewm_window_core::resize_chrome::SCALE_MIN_PCT;
use flamewm_window_core::{SnapTarget, apply_window_margin, snap_geometry};

#[cfg(test)]
mod bench_model;
mod geometry;
mod hit_index;
pub mod occlusion;
mod shortcuts;
use geometry::*;
pub use geometry::{Grips, ResizeEdge, ResizeGrid, resize_edge_at};
#[cfg(test)]
use shortcuts::{Chord, parse_chord};
pub use shortcuts::{Mods, Shortcuts};

pub const TITLEBAR_HEIGHT: i32 = flamewm_skin::recipes::window_chrome::WINDOW_CHROME
    .metrics
    .titlebar as i32;
pub const BUTTON_SIZE: i32 = flamewm_skin::recipes::window_chrome::WINDOW_CHROME
    .metrics
    .button_width as i32;
pub const BUTTON_GAP: i32 = 0;
/// Logical resize band on the left, top and bottom at 100 %: Breeze `Normal`
/// (`flamewm_window_core::resize_chrome::resize_chrome(100).band_logical()`). Live hit tests read
/// the band of their output's scale through [`Grips`]; this is the 100 % reference.
#[cfg(test)]
pub const RESIZE_GRIP: i32 = 4;
/// Client pixels a right or bottom handle may take. Scrollbars occupy the last client pixels, so
/// these handles reach only this far inside the client and the rest of their reach lies outside.
pub const RESIZE_EDGE_RB: i32 = 2;
/// Outside reach of the right and bottom handles past the client rect. `KWin`'s `Normal` border has
/// no resize-only borders (`.vendor/breeze-main/kdecoration/breezedecoration.cpp:429-441`), so
/// the handles stay inside the frame.
pub const RESIZE_OUTSIDE: i32 = 0;
/// Logical corner zone length at 100 %: `2 * gridUnit` (`.vendor/kdecoration-master/src/decoration.cpp:215`).
/// Live corners use [`Grips::corner`] for the output scale. A corner is the side band meeting the
/// top or bottom band; it never spans the titlebar buttons, and [`Model::hit`] tests the buttons
/// before any corner.
#[cfg(test)]
pub const CORNER_GRIP: i32 = 20;
pub const MIN_CLIENT_W: i32 = 120;
pub const MIN_CLIENT_H: i32 = 80;
const DEFAULT_W: i32 = 640;
const DEFAULT_H: i32 = 420;

/// `titlebars` default, matching `flamewm_platform::settings::ProductSettings::default()`.
pub const DEFAULT_TITLEBARS: bool = true;
/// Margin a model built by [`WindowModel::new`] starts with: none, so an unconfigured model lays
/// windows out exactly as it did before `windowMargin` was honoured (the regression baseline).
///
/// The saved product default is `ProductSettings::default().window_margin` (2 px); the caller
/// delivers it through [`WindowModel::configure`], which is what makes a maximized frame sit in the
/// work area inset by the margin like X11's `apply_window_margin`.
pub const DEFAULT_WINDOW_MARGIN: i32 = 0;

pub type WindowId = u64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    /// Half-open containment test, so adjacent rectangles never both claim a pixel.
    pub fn contains(self, px: f64, py: f64) -> bool {
        px >= f64::from(self.x)
            && px < f64::from(self.x + self.w)
            && py >= f64::from(self.y)
            && py < f64::from(self.y + self.h)
    }

    /// Pixels shared by `self` and `other`; zero when they do not overlap. Edge sums are taken in
    /// i64, so a client placing a rect near `i32::MAX` cannot wrap it.
    #[must_use]
    pub fn overlap_area(self, other: Self) -> i64 {
        let (ax, ay) = (i64::from(self.x), i64::from(self.y));
        let (bx, by) = (i64::from(other.x), i64::from(other.y));
        let w = (ax + i64::from(self.w)).min(bx + i64::from(other.w)) - ax.max(bx);
        let h = (ay + i64::from(self.h)).min(by + i64::from(other.h)) - ay.max(by);
        if w <= 0 || h <= 0 { 0 } else { w * h }
    }

    /// True when `inner` lies entirely within `self`, edges included. Empty rectangles are never
    /// covered. Edge sums are taken in i64, as in [`Rect::overlap_area`].
    #[must_use]
    pub fn covers(self, inner: Self) -> bool {
        let (ox, oy) = (i64::from(self.x), i64::from(self.y));
        let (ix, iy) = (i64::from(inner.x), i64::from(inner.y));
        inner.w > 0
            && inner.h > 0
            && ix >= ox
            && iy >= oy
            && ix + i64::from(inner.w) <= ox + i64::from(self.w)
            && iy + i64::from(inner.h) <= oy + i64::from(self.h)
    }

    /// The decorated frame: the client rectangle plus the titlebar above it.
    pub const fn frame(self) -> Self {
        Self {
            x: self.x,
            y: self.y - TITLEBAR_HEIGHT,
            w: self.w,
            h: self.h + TITLEBAR_HEIGHT,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Button {
    Minimize,
    Maximize,
    Close,
}

/// What a pointer position hits, topmost window first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Button(WindowId, Button),
    Titlebar(WindowId),
    Resize(WindowId),
    Client(WindowId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Snapped(SnapTarget),
    Maximized,
    Fullscreen,
}

impl Mode {
    /// Whether the window takes the configured corner radius: only a floating (`Normal`) window
    /// does. Every layout state (snapped, maximized, fullscreen) is square. Single owner of that
    /// policy for the compositor: the titlebar arc, the client clip radii and the outline ring all
    /// derive their radius from it.
    #[must_use]
    pub const fn rounded_frame(self) -> bool {
        matches!(self, Self::Normal)
    }
}

/// Protocol lifecycle of fullscreen around the placement that [`Mode::Fullscreen`] records.
///
/// `Managed::mode` says where the window is laid out; this says where the request stands, so a late
/// ack, a lost output or a drag can be told apart from a settled state. Only the model moves it, and
/// nothing draws from it: every transition is a bookkeeping change, never a placement change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FullscreenPhase {
    /// Not fullscreen; no fullscreen restore or owner is in force.
    #[default]
    Windowed,
    /// Fullscreen geometry was sent and waits for the client ack (bounded by the geometry timeout).
    Pending,
    /// Fullscreen geometry is live: acknowledged, or settled by the timeout with the last valid rect.
    Effective,
    /// The owning output went away. The window keeps its last valid rect and restore state, and it
    /// is re-requested when that output comes back.
    Suspended,
    /// Leaving fullscreen: the restore geometry is applied and waits for the client ack.
    RestorePending,
}

/// Why an output-covering placement exists. An explicit request (advertised to the client as xdg
/// `fullscreen`) is not the same as a borderless intent, which covers the output without that
/// state and stays a movable, resizable `Normal` window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FullscreenIntent {
    #[default]
    Requested,
    Borderless,
}

/// The placement fields a titlebar move can change while it is live, captured at the press so a
/// move that ends as a click can put them back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MovePlacement {
    pub rect: Rect,
    pub mode: Mode,
    pub restore: Rect,
    pub maximize_restore_mode: Mode,
    pub maximize_restore_rect: Rect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Managed {
    pub id: WindowId,
    /// Client rectangle in compositor coordinates (titlebar excluded unless fullscreen).
    pub rect: Rect,
    pub workspace: usize,
    pub minimized: bool,
    pub mode: Mode,
    /// Opacity and blur percentages published by X11 clients.
    pub material: (u8, u8),
    /// `titlebars` as last applied by [`WindowModel::configure`]; false removes the band.
    pub titlebars: bool,
    /// The client negotiated client-side decoration (`xdg-decoration` `client_side`). Such a
    /// window draws its own frame, so no Flame band is added above the client rectangle.
    pub client_side: bool,
    /// Un-margined tile frame of a snapped window; edge-tile resize moves this, then re-applies margin.
    pub snap_frame: flamewm_api::Rect,
    /// An exact tile a snapped window was placed on by tile-workspace or edge-tile resize, as
    /// `(work area, un-margined tile)`. Reflow reuses it instead of the canonical snap target, so
    /// the arrangement survives a margin, titlebar or work-area change. `snap_to` clears it.
    pub snap_tile: Option<(flamewm_api::Rect, flamewm_api::Rect)>,
    /// The client's declared `(min_w, min_h)` size limit, `(0, 0)` when it declares none. Every
    /// snapped rebuild reads it, so no reflow can configure a tile below it. Kept current by
    /// [`WindowModel::set_client_min`] and by each snap or edge resize.
    pub client_min: (i32, i32),
    /// Floating client rectangle retained across snapped/maximized/fullscreen placements.
    pub restore: Rect,
    /// Placement under maximize; keeping mode and rect separate preserves snapped resume state.
    pub maximize_restore_mode: Mode,
    pub maximize_restore_rect: Rect,
    /// Preserve the placement under fullscreen, so exiting restores the prior layout.
    pub fullscreen_restore_mode: Mode,
    /// Geometry before fullscreen, independently of normal/maximized restore geometry.
    pub fullscreen_restore_rect: Rect,
    /// Work area of the output this window was last laid out in; `configure` reflows against it.
    pub work: Option<Rect>,
    /// Lifecycle of the fullscreen request, see [`FullscreenPhase`].
    pub fullscreen_phase: FullscreenPhase,
    /// Request versus borderless intent, see [`FullscreenIntent`].
    pub fullscreen_intent: FullscreenIntent,
    /// Name of the output whose full rect this window fills; `None` when it is not fullscreen or
    /// the request named no known output.
    pub fullscreen_owner: Option<String>,
    /// A borderless window detached from fullscreen by a Super grab, or an inferred output cover.
    /// It stays a floating `Normal` placement without a server-side band; see
    /// [`Self::borderless_detached`]. Cleared when fullscreen is requested again, or when the
    /// window is maximized or snapped, so the later exit to `Normal` restores the decorated placement.
    pub detached_borderless: bool,
    /// Whether fullscreen was entered from a borderless cover (`detached_borderless` was set). Written
    /// on every fullscreen entry, read on exit: the exit restores the cover, band-free, instead of a
    /// decorated `Normal` window. Cleared with the other fullscreen state.
    pub fullscreen_restore_borderless: bool,
    /// Placement of the borderless cover at the moment it entered fullscreen through Alt+Return.
    /// Kept apart from `fullscreen_restore_*`, which holds the layout underneath the cover, so
    /// leaving fullscreen returns the cover itself rather than the pre-cover snapped or floating rect.
    pub cover_restore_mode: Mode,
    pub cover_restore_rect: Rect,
    /// The client has ever asked for fullscreen (xdg `set_fullscreen`, or X11
    /// `_NET_WM_STATE_FULLSCREEN` add). Set only by client requests, never by a compositor toggle,
    /// and cleared only when the window is removed on unmap. Alt+Return reads it to admit a windowed
    /// window into fullscreen.
    pub fullscreen_requested: bool,
    /// The window asked for attention: an activation request it made was refused, and it did not
    /// hold focus. Published as the snapshot's `attention`; cleared when the window takes focus.
    pub urgent: bool,
}

impl Managed {
    /// Whether the client ever asked for fullscreen; see [`Self::fullscreen_requested`].
    pub const fn asked_fullscreen(&self) -> bool {
        self.fullscreen_requested
    }

    /// Borderless floating window: no band is drawn while it stays `Normal`. It is either a
    /// fullscreen window detached by a Super grab or an inferred output cover.
    pub const fn borderless_detached(&self) -> bool {
        self.detached_borderless && matches!(self.mode, Mode::Normal)
    }

    /// Inferred borderless cover: a `Normal` placement that fills an output without a fullscreen
    /// request and without a band. Unlike [`Mode::Fullscreen`] it stays movable and resizable.
    pub const fn borderless_cover(&self) -> bool {
        self.borderless_detached() && matches!(self.fullscreen_intent, FullscreenIntent::Borderless)
    }

    /// Whether the client must be told it is fullscreen (xdg `fullscreen` state). A borderless
    /// placement covers the output without it, so the client keeps its own presentation rules.
    pub const fn fullscreen_advertised(&self) -> bool {
        matches!(self.mode, Mode::Fullscreen)
            && matches!(self.fullscreen_intent, FullscreenIntent::Requested)
    }

    /// Drops every fullscreen field: the window is a plain windowed placement again, with no owner,
    /// no pending phase and no stale restore state from a previous fullscreen.
    fn clear_fullscreen_state(&mut self) {
        self.fullscreen_phase = FullscreenPhase::Windowed;
        self.fullscreen_intent = FullscreenIntent::Requested;
        self.fullscreen_owner = None;
        self.fullscreen_restore_mode = Mode::Normal;
        self.fullscreen_restore_rect = self.restore;
        self.fullscreen_restore_borderless = false;
        self.cover_restore_mode = Mode::Normal;
        self.cover_restore_rect = self.restore;
    }

    /// Frame rectangle as drawn: no band when the window is fullscreen or titlebars are off.
    pub fn frame(&self) -> Rect {
        if self.decorated() {
            self.rect.frame()
        } else {
            self.rect
        }
    }

    /// The titlebar band is part of this window's frame geometry: titlebars are on and the client
    /// did not negotiate its own decorations. Unlike [`Self::decorated`] this ignores fullscreen,
    /// because it sizes the maximize and snap rects the window returns to.
    pub(crate) const fn band_drawn(&self) -> bool {
        self.titlebars && !self.client_side
    }

    /// Server-side titlebar band present: `titlebars` is on, the client did not negotiate its own
    /// decoration, and the window is not fullscreen. Single predicate for every frame consumer.
    pub const fn decorated(&self) -> bool {
        self.titlebars
            && !self.client_side
            && !matches!(self.mode, Mode::Fullscreen)
            && !self.borderless_detached()
    }
}

/// Client-side default for an xdg toplevel, by whether it has bound an `xdg-decoration` object.
///
/// Mirrors `KWin`'s `ClientPreference` policy (`.vendor/kwin-master` `XdgToplevelWindow::
/// preferredDecorationMode`): a toplevel that never creates a decoration object draws its own
/// frame, so Flame adds no band. GTK3 (Firefox) never binds `zxdg_decoration` and draws its own CSD.
/// A created object with no request resolves to server-side (`KWin` `Undefined` -> `Server`).
#[must_use]
pub(crate) const fn xdg_client_side(decoration_object_bound: bool) -> bool {
    !decoration_object_bound
}

/// Client-side decision for an X11 (`XWayland`) window from its Motif and GTK hints.
///
/// Mirrors `flamewm-wm-x11` `decoration_policy` and `KWin` `X11Window::isClientSideDecorated`:
/// `_MOTIF_WM_HINTS` with `decorations == 0`, or the presence of `_GTK_FRAME_EXTENTS`, means the
/// client owns the frame. GTK keeps the property while zeroing its extents when maximized.
#[must_use]
pub(crate) const fn x11_client_side(motif_no_frame: bool, gtk_frame_extents_present: bool) -> bool {
    motif_no_frame || gtk_frame_extents_present
}

/// Stacking order is `windows` bottom to top; `current` is the visible workspace.
#[derive(Debug)]
pub struct WindowModel {
    windows: Vec<Managed>,
    current: usize,
    count: usize,
    show_desktop_hidden: Vec<WindowId>,
    /// `titlebars` (`DEFAULT_TITLEBARS` until [`WindowModel::configure`] says otherwise).
    titlebars: bool,
    /// `windowMargin` (`DEFAULT_WINDOW_MARGIN` until [`WindowModel::configure`] says otherwise).
    window_margin: i32,
    /// `edgeSnap.enabled` and `edgeSnap.thresholdPx`; the defaults match X11 `live_settings`.
    edge_snap: bool,
    edge_snap_px: i32,
    /// Last-known work area per output name, reported by the shell from its output layout. The
    /// entry for `primary_output` answers [`WindowModel::work_area`].
    work_areas: std::collections::BTreeMap<String, Rect>,
    /// Logical rect and scale percent per output, as the shell last reported them. Resize grips
    /// follow the output a window is homed on; with no report every window is at 100 %.
    outputs: std::collections::BTreeMap<String, (Rect, u32)>,
    /// Output name the primary accessor reads; empty until the shell names it.
    primary_output: String,
    /// Monotonic token for every accepted stacking, geometry, workspace and decoration change.
    /// Consumers cache derived state keyed by it.
    revision: u64,
    /// Pointer spatial index, rebuilt lazily. Every mutable window access marks it stale.
    index: std::cell::RefCell<hit_index::HitIndex>,
}

impl Default for WindowModel {
    fn default() -> Self {
        Self::new(2)
    }
}

impl WindowModel {
    pub fn new(workspace_count: usize) -> Self {
        Self {
            windows: Vec::new(),
            current: 0,
            count: workspace_count.clamp(1, MAX_WORKSPACES),
            show_desktop_hidden: Vec::new(),
            titlebars: DEFAULT_TITLEBARS,
            window_margin: DEFAULT_WINDOW_MARGIN,
            edge_snap: true,
            edge_snap_px: flamewm_window_core::EDGE_THRESHOLD,
            work_areas: std::collections::BTreeMap::new(),
            outputs: std::collections::BTreeMap::new(),
            primary_output: String::new(),
            revision: 0,
            index: std::cell::RefCell::default(),
        }
    }

    /// Bumped only by mutators that actually changed model state. A repeated no-op request keeps
    /// the revision and the hit index.
    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.index.get_mut().invalidate();
    }

    /// Revision of this model. Consumers cache derived state keyed by this value.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Applies `edgeSnap.enabled` and `edgeSnap.thresholdPx` (already validated to 4..=64).
    pub fn configure_edge_snap(&mut self, enabled: bool, threshold_px: i32) {
        if self.edge_snap == enabled && self.edge_snap_px == threshold_px {
            return;
        }
        self.edge_snap = enabled;
        self.edge_snap_px = threshold_px;
        self.bump_revision();
    }

    /// `(edgeSnap.enabled, edgeSnap.thresholdPx)` currently applied to pointer snap zones.
    pub const fn edge_snap(&self) -> (bool, i32) {
        (self.edge_snap, self.edge_snap_px)
    }

    /// Applies the `titlebars` and `windowMargin` settings, the two the compositor reads instead
    /// of guessing. Call it once with the saved product values:
    /// `model.configure(settings.titlebars, i32::from(settings.window_margin))`.
    ///
    /// A negative margin means "no margin", exactly as
    /// [`flamewm_window_core::apply_window_margin`] treats it. Every window picks the titlebar mode
    /// up immediately because [`Managed::frame`] and [`WindowModel::hit`] derive the band from it.
    ///
    /// Floating windows keep their client rect; only the band above them appears or disappears,
    /// which is X11 `reflow_titlebars`. A maximized window is reflowed at once into the last known
    /// work area, so a setting change does not wait for the next maximize keypress the way X11's
    /// `reconcile_work_area` would.
    pub fn configure(&mut self, titlebars: bool, margin: i32) {
        let margin = margin.max(0);
        // Re-applying the same settings would walk every window and reflow it for nothing.
        if self.titlebars == titlebars && self.window_margin == margin {
            return;
        }
        self.titlebars = titlebars;
        self.window_margin = margin;
        self.bump_revision();
        let primary = self.work_area();
        for window in &mut self.windows {
            window.titlebars = titlebars;
            let titlebars = window.band_drawn();
            // Each window reflows inside the area of its own output, never another output's.
            if let Some(work) = window.work.or(primary) {
                match window.mode {
                    Mode::Maximized => {
                        window.rect = maximized_client(work, titlebars, self.window_margin);
                    }
                    Mode::Snapped(target) => {
                        relayout_snapped(window, target, work, self.window_margin);
                    }
                    Mode::Normal | Mode::Fullscreen => {}
                }
                if window.mode == Mode::Maximized
                    || (window.mode == Mode::Fullscreen
                        && window.fullscreen_restore_mode == Mode::Maximized)
                {
                    window.maximize_restore_rect = layout_rect(
                        window.maximize_restore_mode,
                        window.maximize_restore_rect,
                        window.restore,
                        work,
                        titlebars,
                        self.window_margin,
                        window.client_min,
                    );
                }
                if window.mode == Mode::Fullscreen {
                    window.fullscreen_restore_rect = layout_rect(
                        window.fullscreen_restore_mode,
                        window.fullscreen_restore_rect,
                        window.restore,
                        work,
                        titlebars,
                        self.window_margin,
                        window.client_min,
                    );
                }
            }
        }
    }

    /// Records the work area of output `output` as last reported by the shell.
    pub fn record_work_area(&mut self, output: &str, work: Rect) {
        // Reflow reports every output on every layout event; an unchanged area must not
        // allocate a name copy and churn the map.
        if self.work_areas.get(output) == Some(&work) {
            return;
        }
        self.work_areas.insert(output.to_owned(), work);
        self.bump_revision();
    }

    /// Drops cached work areas for outputs no longer in `live`. Without this sweep a
    /// hot-plugged output keeps its entry forever; `live` always includes the primary
    /// output, so [`WindowModel::work_area`] keeps answering.
    ///
    /// A fullscreen window whose owning output left `live` is suspended, not moved: it keeps its last
    /// valid rect and restore state until that output returns or the window is re-requested.
    pub fn retain_work_areas(&mut self, live: &[String]) {
        let before = self.work_areas.len() + self.outputs.len();
        self.work_areas.retain(|output, _| live.contains(output));
        self.outputs.retain(|output, _| live.contains(output));
        if self.work_areas.len() + self.outputs.len() != before {
            self.bump_revision();
        }
        for window in &mut self.windows {
            let Some(owner) = window.fullscreen_owner.as_deref() else {
                continue;
            };
            if window.mode == Mode::Fullscreen
                && window.fullscreen_phase != FullscreenPhase::Suspended
                && !live.iter().any(|name| name == owner)
            {
                window.fullscreen_phase = FullscreenPhase::Suspended;
            }
        }
    }

    /// Records the logical rect and scale percent of output `output` as last reported by the shell.
    pub fn record_output(&mut self, output: &str, rect: Rect, scale_pct: u32) {
        if self.outputs.get(output) == Some(&(rect, scale_pct)) {
            return;
        }
        self.outputs.insert(output.to_owned(), (rect, scale_pct));
        self.bump_revision();
    }

    /// Grips of a window whose client rect is `rect`: the scale of the output holding its centre,
    /// else of the primary output, else 100 %.
    pub(crate) fn grips_for_rect(&self, rect: Rect) -> Grips {
        let cx = f64::from(rect.x) + f64::from(rect.w) / 2.0;
        let cy = f64::from(rect.y) + f64::from(rect.h) / 2.0;
        let pct = self
            .outputs
            .values()
            .find(|(area, _)| area.contains(cx, cy))
            .or_else(|| self.outputs.get(&self.primary_output))
            .map_or(SCALE_MIN_PCT, |(_, pct)| *pct);
        Grips::at_scale_pct(pct)
    }

    /// Names the output whose work area the primary accessor reads.
    pub fn set_primary_output(&mut self, output: &str) {
        if self.primary_output == output {
            return;
        }
        output.clone_into(&mut self.primary_output);
        self.bump_revision();
    }

    /// Last-known work area of output `output`, `None` until the shell reports it.
    pub fn work_area_on(&self, output: &str) -> Option<Rect> {
        self.work_areas.get(output).copied()
    }

    /// Last-known work area of the primary output; `None` until the shell reports one.
    pub fn work_area(&self) -> Option<Rect> {
        self.work_area_on(&self.primary_output)
    }

    /// Whether server-side titlebars are currently drawn.
    pub const fn titlebars(&self) -> bool {
        self.titlebars
    }

    /// The margin currently inset from a maximized work area.
    pub const fn window_margin(&self) -> i32 {
        self.window_margin
    }

    pub fn current_workspace(&self) -> usize {
        self.current
    }

    pub fn workspace_count(&self) -> usize {
        self.count
    }

    /// Reassigns a window to another workspace; out-of-range targets are ignored.
    pub fn move_to_workspace(&mut self, id: WindowId, target: usize) {
        if target >= self.count {
            return;
        }
        if self
            .get(id)
            .is_some_and(|window| window.workspace != target)
        {
            if let Some(window) = self.get_mut(id) {
                window.workspace = target;
            }
            self.bump_revision();
        }
    }

    /// Applies a workspace topology change from a validated [`flamewm_api::workspace::WorkspacePlan`].
    ///
    /// `old_to_new` is the plan's own mapping and is what carries windows across an insertion or a
    /// removal, so a window on a removed workspace lands where the plan says instead of being
    /// orphaned on an index that no longer exists. Returns whether the visible workspace moved, so
    /// the caller can refocus.
    pub fn apply_workspace_plan(&mut self, plan: &flamewm_api::workspace::WorkspacePlan) -> bool {
        let previous = self.current;
        let active = plan
            .old_to_new
            .get(previous)
            .copied()
            .unwrap_or(plan.new_active);
        self.count = plan.new_count.clamp(1, MAX_WORKSPACES);
        for window in &mut self.windows {
            if let Some(target) = plan.old_to_new.get(window.workspace).copied() {
                window.workspace = target.min(self.count - 1);
            } else {
                // A window on a removed workspace migrates to the plan's new active one, which is
                // where the X11 side parks it too.
                window.workspace = plan.new_active.min(self.count - 1);
            }
        }
        // The active workspace may have changed after the plan was constructed.
        self.current = active.min(self.count - 1);
        self.bump_revision();
        self.current != previous
    }

    /// Applies a live workspace count from `workspaces.count` without a topology plan.
    ///
    /// Clamps exactly like [`Self::apply_workspace_plan`]: the new count stays inside
    /// `1..=MAX_WORKSPACES`, windows on a workspace that disappears land on the new last one, and the
    /// visible workspace follows the same clamp so it can never point outside the topology.
    /// Returns whether the visible workspace moved, so the caller can refocus.
    pub fn set_count(&mut self, requested: usize) -> bool {
        let count = requested.clamp(1, MAX_WORKSPACES);
        if count == self.count {
            return false;
        }
        if count > self.count {
            // Growing cannot push a window or the visible workspace out of range.
            self.count = count;
            self.bump_revision();
            return false;
        }
        self.count = count;
        for window in &mut self.windows {
            window.workspace = window.workspace.min(count - 1);
        }
        let previous = self.current;
        self.current = self.current.min(count - 1);
        self.bump_revision();
        self.current != previous
    }

    /// Every managed window, bottom to top.
    pub fn managed(&self) -> &[Managed] {
        &self.windows
    }

    pub fn get(&self, id: WindowId) -> Option<&Managed> {
        // Ids are unique, so scanning from the top is the same answer and ends early for the
        // focused and raised windows that lookups mostly ask about.
        self.windows.iter().rev().find(|w| w.id == id)
    }

    pub(crate) fn get_mut(&mut self, id: WindowId) -> Option<&mut Managed> {
        self.index.get_mut().invalidate();
        self.windows.iter_mut().rev().find(|w| w.id == id)
    }

    /// Default placement: cascade per workspace inside `area`, the work area of the output the new
    /// window opens on, so new windows do not stack exactly and never start off that output.
    pub fn cascade_rect(&self, workspace: usize, area: Rect) -> Rect {
        self.cascade_rect_sized(workspace, area, DEFAULT_W, DEFAULT_H)
    }

    /// [`Self::cascade_rect`] for a client rect of `w` x `h`, for clients that size themselves.
    ///
    /// The cascade step is a frame origin, offset from `area`'s origin; the client rect sits below
    /// it by the titlebar band, so the band is only reserved when the model draws one. The frame is
    /// then kept inside `area` with the X11 initial-map rule: an oversize frame anchors top-left.
    pub fn cascade_rect_sized(&self, workspace: usize, area: Rect, w: i32, h: i32) -> Rect {
        let n = self
            .windows
            .iter()
            .filter(|window| window.workspace == workspace)
            .count() as i32;
        let step = 30 * (n % 10);
        let band = if self.titlebars { TITLEBAR_HEIGHT } else { 0 };
        let frame_x = fit_span(area.x.saturating_add(60 + step), w, area.x, area.w);
        let frame_y = fit_span(
            area.y.saturating_add(60 + step),
            h.saturating_add(band),
            area.y,
            area.h,
        );
        Rect::new(frame_x, frame_y.saturating_add(band), w, h)
    }

    pub fn add(&mut self, id: WindowId, rect: Rect, workspace: usize) {
        let workspace = workspace.min(self.count - 1);
        self.windows.push(Managed {
            id,
            rect,
            workspace,
            minimized: false,
            mode: Mode::Normal,
            material: (100, 0),
            titlebars: self.titlebars,
            client_side: false,
            snap_frame: flamewm_api::Rect::new(rect.x, rect.y, rect.w, rect.h),
            snap_tile: None,
            client_min: (0, 0),
            restore: rect,
            maximize_restore_mode: Mode::Normal,
            maximize_restore_rect: rect,
            fullscreen_restore_mode: Mode::Normal,
            fullscreen_restore_rect: rect,
            work: None,
            fullscreen_phase: FullscreenPhase::Windowed,
            fullscreen_intent: FullscreenIntent::Requested,
            fullscreen_owner: None,
            detached_borderless: false,
            fullscreen_restore_borderless: false,
            cover_restore_mode: Mode::Normal,
            cover_restore_rect: rect,
            fullscreen_requested: false,
            urgent: false,
        });
        self.bump_revision();
    }

    /// Records that a client asked for fullscreen. Sticky: nothing but removal clears it.
    pub(crate) fn note_fullscreen_requested(&mut self, id: WindowId) {
        if let Some(window) = self.get_mut(id) {
            window.fullscreen_requested = true;
        }
    }

    /// Sets or clears the window's attention request. A change bumps the model revision.
    pub(crate) fn set_urgent(&mut self, id: WindowId, urgent: bool) {
        let Some(window) = self.get_mut(id) else {
            return;
        };
        if window.urgent != urgent {
            window.urgent = urgent;
            self.bump_revision();
        }
    }

    /// Records the client's decoration negotiation. Returns true when the frame changed, so the
    /// caller re-applies geometry. A floating client keeps its rectangle; a maximized or snapped one is refitted.
    pub fn set_client_side(&mut self, id: WindowId, client_side: bool) -> bool {
        // The work area lookup is only needed when the band actually changes; repeated
        // decoration requests for the granted mode are common and must stay cheap.
        if self
            .get(id)
            .is_some_and(|window| window.client_side == client_side)
        {
            return false;
        }
        let (primary, margin) = (self.work_area(), self.window_margin);
        let Some(window) = self.get_mut(id) else {
            return false;
        };
        window.client_side = client_side;
        // A maximized or snapped client fills the frame minus the band, so the band appearing or
        // going resizes it: a client that draws its own titlebar must not keep the reserved strip.
        if let Some(work) = window.work.or(primary) {
            let band = window.band_drawn();
            match window.mode {
                Mode::Maximized => window.rect = maximized_client(work, band, margin),
                Mode::Snapped(target) => relayout_snapped(window, target, work, margin),
                Mode::Normal | Mode::Fullscreen => {}
            }
        }
        self.bump_revision();
        true
    }

    /// Records the client's declared `(min_w, min_h)` size limit. A snapped window is re-laid out at
    /// once, so its tile grows to the new minimum. Returns whether the limit changed.
    pub fn set_client_min(&mut self, id: WindowId, client_min: (i32, i32)) -> bool {
        // Every toplevel commit lands here. Compare before `get_mut`, which drops the hit index
        // and would force pointer motion back to the linear walk while any window is updating.
        if self
            .get(id)
            .is_none_or(|window| window.client_min == client_min)
        {
            return false;
        }
        let (primary, margin) = (self.work_area(), self.window_margin);
        let Some(window) = self.get_mut(id) else {
            return false;
        };
        window.client_min = client_min;
        if let Mode::Snapped(target) = window.mode
            && let Some(work) = window.work.or(primary)
        {
            relayout_snapped(window, target, work, margin);
        }
        self.bump_revision();
        true
    }

    pub fn remove(&mut self, id: WindowId) -> Option<Managed> {
        let index = self.windows.iter().rposition(|w| w.id == id)?;
        self.show_desktop_hidden.retain(|hidden| *hidden != id);
        let removed = self.windows.remove(index);
        self.bump_revision();
        Some(removed)
    }

    pub fn raise(&mut self, id: WindowId) {
        let Some(index) = self.windows.iter().rposition(|w| w.id == id) else {
            return;
        };
        // Raising a window already on top changes neither pixels nor hit classification.
        if index + 1 == self.windows.len() {
            return;
        }
        self.windows[index..].rotate_left(1);
        self.bump_revision();
    }

    /// Visible (current workspace, not minimized) windows, topmost first.
    // Retained API; no non-test caller yet.
    #[allow(dead_code)]
    pub fn visible_top_first(&self) -> Vec<WindowId> {
        self.visible_top_first_iter().collect()
    }

    /// [`Self::visible_top_first`] without the id list: the scene traversal runs on every painted
    /// frame and every pointer motion, so it borrows the stacking order instead of allocating.
    ///
    /// The predicate reads the window it already holds. Calling `is_hidden(id)` here looked the id
    /// back up in this same vector, which made every painted frame and every pointer motion an
    /// O(windows²) walk.
    pub fn visible_top_first_iter(&self) -> impl DoubleEndedIterator<Item = WindowId> + '_ {
        self.visible_top_first_windows().map(|w| w.id)
    }

    /// [`Self::visible_top_first_iter`] yielding the records, so a walk does not look each id up.
    pub fn visible_top_first_windows(&self) -> impl DoubleEndedIterator<Item = &Managed> + '_ {
        self.windows
            .iter()
            .rev()
            .filter(|w| !w.minimized && w.workspace == self.current)
    }

    /// Alt+Tab order (most recently stacked first), limited to the current workspace unless
    /// `all_workspaces` (`switcherAllWorkspaces`). Minimised windows stay listed, and so do windows
    /// on other workspaces when the setting is on, so their last frame can be shown, as in `KWin`'s
    /// `TabBox`. The model has no sticky state yet, so no window is sticky here; the shared
    /// predicate still takes the term, ready for when it does.
    pub fn switcher_order_in_scope(&self, all_workspaces: bool) -> Vec<WindowId> {
        // Sized once: the filtered iterator has no lower bound, so `collect` would regrow the list.
        let mut order = Vec::with_capacity(self.windows.len());
        order.extend(
            self.windows
                .iter()
                .rev()
                .filter(|w| {
                    flamewm_api::switcher::in_switcher_scope(
                        all_workspaces,
                        self.current,
                        w.workspace,
                        false,
                    )
                })
                .map(|w| w.id),
        );
        order
    }

    /// True when `id` is minimised or on another workspace, so nothing of it is on screen.
    pub fn is_hidden(&self, id: WindowId) -> bool {
        self.get(id)
            .is_some_and(|w| w.minimized || w.workspace != self.current)
    }

    /// Whether `id` can take keys now: a managed window that is neither minimised nor on another
    /// workspace. Unlike [`Self::is_hidden`], an id the model does not hold is not shown, so a focus
    /// request that outlived its window is refused instead of becoming stale focus.
    pub fn is_shown(&self, id: WindowId) -> bool {
        self.get(id)
            .is_some_and(|w| !w.minimized && w.workspace == self.current)
    }

    /// Brings `id` on screen for focus: switches to its workspace, restores it if minimised and
    /// raises it. False when the window is unknown.
    pub fn reveal(&mut self, id: WindowId) -> bool {
        let Some(workspace) = self.get(id).map(|w| w.workspace) else {
            return false;
        };
        self.switch_workspace(workspace);
        self.restore(id);
        true
    }

    /// Classifies a point against the visible stack, topmost first. A stable model answers from
    /// the spatial index; lookups soon after a change walk the stack, so a live drag that
    /// mutates on every event never pays for a rebuild.
    pub fn hit(&self, px: f64, py: f64) -> Option<Hit> {
        let mut index = self.index.borrow_mut();
        if index.prepare(self) {
            index
                .candidates(px, py)
                .iter()
                .find_map(|&at| self.hit_window(&self.windows[at as usize], px, py))
        } else {
            self.hit_linear(px, py)
        }
    }

    fn hit_linear(&self, px: f64, py: f64) -> Option<Hit> {
        self.windows
            .iter()
            .rev()
            .filter(|window| window.workspace == self.current && !window.minimized)
            .find_map(|window| self.hit_window(window, px, py))
    }

    /// What `window` alone answers at the point; `None` lets the windows beneath answer.
    fn hit_window(&self, window: &Managed, px: f64, py: f64) -> Option<Hit> {
        // Grip depths follow the scale of the output the window is on.
        let grips = self.grips_for_rect(window.rect);
        // A maximized or fullscreen window cannot be resized from its edges, so its frame
        // corners, handles and client-edge grips are not resize zones: the press falls
        // through to the client or to whatever lies beneath (#547).
        let resizable = !matches!(window.mode, Mode::Maximized | Mode::Fullscreen);
        // A client-side window (CSD or no-frame hint) draws its own controls. Its content is
        // never a resize zone, so the client's own corners, scrollbars and buttons get the
        // press; resize starts only on the outside ring around the client rect.
        if window.client_side {
            if window.rect.contains(px, py) {
                return Some(Hit::Client(window.id));
            }
            if resizable && geometry::ring_edge_at(window.rect, grips, px, py).is_some() {
                return Some(Hit::Resize(window.id));
            }
            return None;
        }
        let frame = window.frame();
        if !geometry::handle_reach(frame).contains(px, py) {
            return None;
        }
        // Titlebar buttons win over every resize zone (KWin tests the titlebar before any border:
        // `.vendor/kdecoration-master/src/decoration.cpp:209-212`).
        if window.decorated()
            && let Some(button) = button_at(frame, px, py)
        {
            return Some(Hit::Button(window.id, button));
        }
        // A frame corner resizes: it wins over the titlebar drag. The reach was just checked,
        // so the corner test does not repeat it.
        if resizable && geometry::corner_at_reached(frame, grips, px, py).is_some() {
            return Some(Hit::Resize(window.id));
        }
        // Right and bottom handles reach outside the frame; the client never covers them.
        if !frame.contains(px, py) {
            if resizable {
                return Some(Hit::Resize(window.id));
            }
            return None;
        }
        if window.decorated() && !window.rect.contains(px, py) {
            return Some(match button_at(frame, px, py) {
                Some(button) => Hit::Button(window.id, button),
                // The top band of the titlebar resizes; the rest of the bar drags.
                None if resizable && geometry::in_top_grip(frame, grips, px, py) => {
                    Hit::Resize(window.id)
                }
                None => Hit::Titlebar(window.id),
            });
        }
        if resizable && in_resize_grip(window.rect, grips, window.decorated(), px, py) {
            return Some(Hit::Resize(window.id));
        }
        Some(Hit::Client(window.id))
    }

    /// Alt+Tab: raise the second-topmost visible window and return it.
    pub fn cycle_focus(&mut self) -> Option<WindowId> {
        let target = self.visible_top_first_iter().nth(1)?;
        self.raise(target);
        Some(target)
    }

    /// `Super+K`: the step before [`Self::cycle_focus`] in stack order — the focused window is the
    /// topmost one (focus raises), so the previous window is the bottom of the stack. With a single
    /// visible window that window is returned unchanged, as X11 `cycle_window(-1)` does.
    pub fn cycle_focus_prev(&mut self) -> Option<WindowId> {
        let target = self.visible_top_first_iter().last()?;
        self.raise(target);
        Some(target)
    }

    /// Nearest visible window to `from` on the `direction` side, scored like the X11
    /// `directional_target` search: the distance along the axis costs four times the drift across
    /// it, and windows that do not lie on that side are skipped.
    pub fn focus_direction(&self, from: WindowId, direction: GridDirection) -> Option<WindowId> {
        let origin = self.get(from)?.frame();
        let (origin_x, origin_y) = centre(origin);
        let mut best: Option<(i64, WindowId)> = None;
        for window in &self.windows {
            if window.id == from || window.workspace != self.current || window.minimized {
                continue;
            }
            let (x, y) = centre(window.frame());
            let (dx, dy) = (
                i64::from(x) - i64::from(origin_x),
                i64::from(y) - i64::from(origin_y),
            );
            let (along, across) = match direction {
                GridDirection::Left => (-dx, dy.abs()),
                GridDirection::Right => (dx, dy.abs()),
                GridDirection::Up => (-dy, dx.abs()),
                GridDirection::Down => (dy, dx.abs()),
            };
            if along <= 0 {
                continue;
            }
            let score = along * 4 + across;
            if best.is_none_or(|(best_score, _)| score < best_score) {
                best = Some((score, window.id));
            }
        }
        best.map(|(_, id)| id)
    }

    /// `Super+equal` / `Super+minus`: the keyboard resize step of X11 `resize_active`, which only
    /// moves a floating window and floors it at 160x96.
    pub fn resize_step(&mut self, id: WindowId, grow: bool) {
        const STEP_W: i32 = 40;
        const STEP_H: i32 = 30;
        const FLOOR_W: i32 = 160;
        const FLOOR_H: i32 = 96;
        let Some(window) = self
            .get_mut(id)
            .filter(|window| window.mode == Mode::Normal)
        else {
            return;
        };
        window.rect.w = if grow {
            window.rect.w.saturating_add(STEP_W)
        } else {
            window.rect.w.saturating_sub(STEP_W).max(FLOOR_W)
        };
        window.rect.h = if grow {
            window.rect.h.saturating_add(STEP_H)
        } else {
            window.rect.h.saturating_sub(STEP_H).max(FLOOR_H)
        };
        self.bump_revision();
    }

    /// `Super+Shift+arrows`: the keyboard nudge of X11 `move_active`, 40 px per press, which only
    /// moves a floating window.
    pub fn nudge(&mut self, id: WindowId, direction: GridDirection) {
        const STEP: i32 = 40;
        let (dx, dy) = match direction {
            GridDirection::Left => (-STEP, 0),
            GridDirection::Right => (STEP, 0),
            GridDirection::Up => (0, -STEP),
            GridDirection::Down => (0, STEP),
        };
        let Some(window) = self
            .get_mut(id)
            .filter(|window| window.mode == Mode::Normal)
        else {
            return;
        };
        window.rect.x = window.rect.x.saturating_add(dx);
        window.rect.y = window.rect.y.saturating_add(dy);
        self.bump_revision();
    }

    /// `Super+V`: a floating window fills the work area, anything else returns to the remembered
    /// floating rect. There is no tiling engine to toggle against, so this is X11 `toggle_float`;
    /// leaving fullscreen also drops the maximize the window was fullscreened over.
    pub fn toggle_float(&mut self, id: WindowId, work: Rect, output: Rect) {
        match self.get(id).map(|window| window.mode) {
            Some(Mode::Fullscreen) => {
                self.set_fullscreen(id, output, false);
                if self
                    .get(id)
                    .is_some_and(|window| window.mode == Mode::Maximized)
                {
                    self.toggle_maximize(id, work);
                }
            }
            Some(Mode::Normal | Mode::Snapped(_) | Mode::Maximized) => {
                self.toggle_maximize(id, work);
            }
            None => {}
        }
    }

    /// Workspace neighbour in the shared two-row grid; `wrap` is the `workspaceWrap` setting.
    /// `None` is a deliberate no-op when the edge stops the move.
    pub fn workspace_step(&self, direction: GridDirection, wrap: bool) -> Option<usize> {
        workspace_neighbor(self.current, self.count, direction, wrap)
    }

    /// Switch workspace; returns `false` when the target is invalid or already current.
    pub fn switch_workspace(&mut self, target: usize) -> bool {
        if target >= self.count || target == self.current {
            return false;
        }
        self.current = target;
        self.bump_revision();
        true
    }

    pub fn minimize(&mut self, id: WindowId) {
        if self.get(id).is_some_and(|window| !window.minimized) {
            if let Some(window) = self.get_mut(id) {
                window.minimized = true;
            }
            self.bump_revision();
        }
    }

    pub fn restore(&mut self, id: WindowId) {
        let was_minimized = self.get(id).is_some_and(|window| window.minimized);
        if was_minimized {
            if let Some(window) = self.get_mut(id) {
                window.minimized = false;
            }
            self.bump_revision();
        }
        // A window already on top needs no remove-and-push churn in the stack vector.
        if self.windows.last().is_none_or(|window| window.id != id) {
            self.raise(id);
        }
    }

    /// True while show-desktop hides windows, so the next toggle restores them.
    pub fn show_desktop_shown(&self) -> bool {
        !self.show_desktop_hidden.is_empty()
    }

    /// Show desktop: minimize every visible window, or restore exactly those it hid.
    pub fn toggle_show_desktop(&mut self) {
        if self.show_desktop_hidden.is_empty() {
            // One pass over the stack hides every visible window; a per-id `minimize` would
            // rescan the same list for each one.
            let mut visible = Vec::new();
            for window in &mut self.windows {
                if window.workspace == self.current && !window.minimized {
                    window.minimized = true;
                    visible.push(window.id);
                }
            }
            let changed = !visible.is_empty();
            self.show_desktop_hidden = visible;
            if changed {
                self.bump_revision();
            }
        } else {
            // `hidden` is bottom to top, so raising in that order rebuilds the stack. One pass pulls
            // the hidden windows out and appends them; a `restore` per id rescans the stack each time.
            let hidden = std::mem::take(&mut self.show_desktop_hidden);
            let rank: std::collections::HashMap<WindowId, usize> =
                hidden.iter().copied().zip(0..).collect();
            let mut restored: Vec<(usize, Managed)> = Vec::with_capacity(hidden.len());
            let mut moved = false;
            for mut window in std::mem::take(&mut self.windows) {
                if let Some(&at) = rank.get(&window.id) {
                    moved |= window.minimized;
                    window.minimized = false;
                    restored.push((at, window));
                } else {
                    moved |= !restored.is_empty();
                    self.windows.push(window);
                }
            }
            moved |= !restored.is_sorted_by_key(|(at, _)| *at);
            restored.sort_unstable_by_key(|(at, _)| *at);
            self.windows
                .extend(restored.into_iter().map(|(_, window)| window));
            if moved {
                self.bump_revision();
            }
        }
    }

    /// Puts back the placement a live move changed, for a move that ended as a click. Returns
    /// whether the window changed, so the caller can reconfigure its client.
    pub fn revert_move(&mut self, id: WindowId, placement: MovePlacement) -> bool {
        let Some(window) = self.get_mut(id) else {
            return false;
        };
        let changed = window.rect != placement.rect
            || window.mode != placement.mode
            || window.restore != placement.restore
            || window.maximize_restore_mode != placement.maximize_restore_mode
            || window.maximize_restore_rect != placement.maximize_restore_rect;
        if changed {
            window.rect = placement.rect;
            window.mode = placement.mode;
            window.restore = placement.restore;
            window.maximize_restore_mode = placement.maximize_restore_mode;
            window.maximize_restore_rect = placement.maximize_restore_rect;
            self.bump_revision();
        }
        changed
    }

    /// Sets a managed window from its outer (frame) rect: the titlebar band, when drawn, sits above
    /// the client rect, so the client is the frame minus that band.
    pub fn set_outer_rect(&mut self, id: WindowId, frame: Rect) {
        let Some(decorated) = self.get(id).map(Managed::decorated) else {
            return;
        };
        let band = if decorated { TITLEBAR_HEIGHT } else { 0 };
        // Same floor as `client_from_frame`: a frame shorter than the band keeps one client pixel.
        let band = band.min((frame.h - 1).max(0));
        self.set_rect(
            id,
            Rect::new(frame.x, frame.y + band, frame.w, frame.h - band),
        );
    }

    /// Sets the client rect (origin and size) of a managed window.
    pub fn set_rect(&mut self, id: WindowId, rect: Rect) {
        // The live move path calls this on every sub-pixel step; an unchanged rect must not churn
        // the revision, or every event would discard the hit index.
        if !self
            .get(id)
            .is_some_and(|window| window.rect != rect || matches!(window.mode, Mode::Snapped(_)))
        {
            return;
        }
        if let Some(window) = self.get_mut(id) {
            if matches!(window.mode, Mode::Snapped(_)) {
                window.mode = Mode::Normal;
                window.maximize_restore_mode = Mode::Normal;
                window.maximize_restore_rect = rect;
            }
            window.rect = rect;
            if window.mode == Mode::Normal {
                window.restore = rect;
            }
        }
        self.bump_revision();
    }

    /// Move a window with its output during a scale reflow. An output can shrink
    /// without moving, so fit the window and its saved placements as well. Returns whether
    /// the output changed and the window was reflowed.
    pub fn reflow_with_output(&mut self, id: WindowId, old: Rect, new: Rect) -> bool {
        if old == new || new.w <= 0 || new.h <= 0 {
            return false;
        }
        let (dx, dy) = (new.x.saturating_sub(old.x), new.y.saturating_sub(old.y));
        let shift = |rect: Rect| {
            Rect::new(
                rect.x.saturating_add(dx),
                rect.y.saturating_add(dy),
                rect.w,
                rect.h,
            )
        };
        let Some(window) = self.get_mut(id) else {
            return false;
        };
        let fit = |rect: Rect, band: i32| {
            let rect = shift(rect);
            let frame = Rect::new(
                rect.x,
                rect.y.saturating_sub(band),
                rect.w,
                rect.h.saturating_add(band),
            );
            let frame = clamp_into_output(frame, new);
            Rect::new(
                frame.x,
                frame.y.saturating_add(band),
                frame.w,
                frame.h.saturating_sub(band).max(1),
            )
        };
        let band = if window.band_drawn() {
            TITLEBAR_HEIGHT
        } else {
            0
        };
        window.rect = if window.mode == Mode::Fullscreen || window.borderless_cover() {
            new
        } else {
            fit(window.rect, if window.decorated() { band } else { 0 })
        };
        window.restore = fit(window.restore, band);
        window.maximize_restore_rect = fit(window.maximize_restore_rect, band);
        window.fullscreen_restore_rect = fit(
            window.fullscreen_restore_rect,
            if window.fullscreen_restore_borderless {
                0
            } else {
                band
            },
        );
        // A cover is stored band-free (`set_fullscreen_on` saves its client rect as drawn), so it
        // fits without a band; fitting it with one would shift it down by a titlebar.
        window.cover_restore_rect = fit(window.cover_restore_rect, 0);
        window.snap_frame = flamewm_api::Rect::new(
            window.snap_frame.x.saturating_add(dx),
            window.snap_frame.y.saturating_add(dy),
            window.snap_frame.width,
            window.snap_frame.height,
        );
        self.bump_revision();
        true
    }

    /// Puts a floating window back at the rect and restore rect it had when a cancelled pointer
    /// grab began, undoing a live move that may already have committed a snap.
    pub fn restore_grab_start(&mut self, id: WindowId, rect: Rect, restore: Rect) {
        if let Some(window) = self.get_mut(id) {
            window.mode = Mode::Normal;
            window.rect = rect;
            window.restore = restore;
            window.maximize_restore_mode = Mode::Normal;
            window.maximize_restore_rect = rect;
            self.bump_revision();
        }
    }

    /// Geometry for a snap preview. This uses the same frame-to-client conversion as commit, so
    /// `client_min` (the window's declared `(min_w, min_h)`, `(0, 0)` for none) grows the preview
    /// exactly as the commit would.
    pub fn snap_client_geometry(
        &self,
        id: WindowId,
        target: SnapTarget,
        work: Rect,
        client_min: (i32, i32),
    ) -> Option<Rect> {
        let window = self.get(id)?;
        Some(if target == SnapTarget::Maximize {
            maximized_client(work, window.band_drawn(), self.window_margin)
        } else {
            snapped_placement(
                target,
                work,
                window.restore,
                window.band_drawn(),
                self.window_margin,
                client_min,
            )
            .1
        })
    }

    /// Commits an activated move, restoring floating geometry when it left a layout.
    ///
    /// A fullscreen window takes the same path: its fullscreen request, owner and restore state are
    /// dropped, so the result is an ordinary floating window with no residual fullscreen.
    pub fn commit_move(&mut self, id: WindowId, rect: Rect) {
        let known = self.get(id).is_some();
        if let Some(window) = self.get_mut(id) {
            if window.mode == Mode::Fullscreen {
                window.clear_fullscreen_state();
            }
            window.mode = Mode::Normal;
            window.rect = rect;
            window.restore = rect;
            window.maximize_restore_mode = Mode::Normal;
            window.maximize_restore_rect = rect;
        }
        if known {
            self.bump_revision();
        }
    }

    /// Commits one snapped layout while retaining its floating restore geometry.
    /// Leaves a snapped layout for the floating rect it was snapped from (keyboard tiling Down).
    pub fn restore_floating(&mut self, id: WindowId) {
        let snapped = matches!(
            self.get(id).map(|window| window.mode),
            Some(Mode::Snapped(_))
        );
        if snapped {
            if let Some(window) = self.get_mut(id) {
                window.mode = Mode::Normal;
                window.rect = window.restore;
            }
            self.bump_revision();
        }
    }

    /// Commits one snapped layout while retaining its floating restore geometry. `client_min` is
    /// the window's declared `(min_w, min_h)` client minimum (`(0, 0)` for none): a tile too small
    /// for it is grown to fit, so the client is never configured below its minimum.
    pub fn snap_to(
        &mut self,
        id: WindowId,
        target: SnapTarget,
        work: Rect,
        restore: Rect,
        client_min: (i32, i32),
    ) {
        let margin = self.window_margin;
        let Some(window) = self.get_mut(id) else {
            return;
        };
        window.work = Some(work);
        if window.mode == Mode::Fullscreen {
            window.clear_fullscreen_state();
        }
        window.restore = restore;
        window.detached_borderless = false;
        window.mode = Mode::Snapped(target);
        window.client_min = client_min;
        window.snap_tile = None;
        relayout_snapped(window, target, work, margin);
        self.bump_revision();
    }

    /// Places a snapped window on an exact `tile` (un-margined, in `work`) under the `target` mode,
    /// as tile-workspace does. The tile is kept only when the client's declared minimum fits it;
    /// otherwise the window keeps the canonical placement [`Self::snap_to`] gave it.
    pub fn snap_to_tile(
        &mut self,
        id: WindowId,
        target: SnapTarget,
        tile: flamewm_api::Rect,
        work: Rect,
        restore: Rect,
        client_min: (i32, i32),
    ) {
        self.snap_to(id, target, work, restore, client_min);
        let margin = self.window_margin;
        let area = api_rect(work);
        let Some(window) = self.get_mut(id) else {
            return;
        };
        let client =
            client_from_frame(apply_window_margin(tile, area, margin), window.band_drawn());
        if client.w < client_min.0 || client.h < client_min.1 {
            return;
        }
        window.snap_tile = Some((area, tile));
        window.snap_frame = tile;
        window.rect = client;
        self.bump_revision();
    }

    /// Moves the edge the focused snapped tile shares with its neighbour one `step` toward
    /// `direction`, by the same amount on both sides. Both tiles stay `Mode::Snapped`; the next
    /// Super+arrow tile step re-snaps to the canonical half or quarter. Returns the partner's id,
    /// or `None` when no snapped neighbour shares that seam, the move would collapse a tile, or a
    /// tile's client would shrink below its declared minimum. `client_min` gives each window's
    /// `(min_w, min_h)` client size limit (`(0, 0)` when it declares none).
    pub fn resize_snapped_edge(
        &mut self,
        id: WindowId,
        direction: Direction,
        step: i32,
        work: Rect,
        client_min: impl Fn(WindowId) -> (i32, i32),
    ) -> Option<WindowId> {
        const MIN_TILE_EXTENT: i32 = 120;
        let margin = self.window_margin;
        let focused = self.get(id)?;
        if !matches!(focused.mode, Mode::Snapped(_)) {
            return None;
        }
        let (frame, workspace, own_work, own_band) = (
            focused.snap_frame,
            focused.workspace,
            focused.work,
            focused.band_drawn(),
        );
        let vertical = matches!(direction, Direction::Left | Direction::Right);
        let forward = matches!(direction, Direction::Right | Direction::Down);
        let axis = if vertical {
            Axis::Vertical
        } else {
            Axis::Horizontal
        };
        let shared = match (vertical, forward) {
            (true, true) => frame.x + frame.width,
            (true, false) => frame.x,
            (false, true) => frame.y + frame.height,
            (false, false) => frame.y,
        };
        let edge = shared + if forward { step } else { -step };
        let work = api_rect(work);
        let found = self.windows.iter().find_map(|w| {
            // A seam joins tiles on one output only: a snapped window on another work area is not a
            // neighbour, as on the X11 engine (`snapped_tile_of` work-area check).
            if w.id == id
                || w.workspace != workspace
                || w.work != own_work
                || !matches!(w.mode, Mode::Snapped(_))
            {
                return None;
            }
            let other = w.id;
            let (first, second, ids) = if forward {
                (frame, w.snap_frame, (id, other))
            } else {
                (w.snap_frame, frame, (other, id))
            };
            let (a, b) = move_shared_edge(first, second, axis, edge, MIN_TILE_EXTENT)?;
            // The client's declared minimum binds too: a step that would hold either tile's client
            // below it is refused here, so the tile never reaches the client under its minimum.
            let other_band = w.band_drawn();
            let band_of = |wid: WindowId| if wid == id { own_band } else { other_band };
            let fits = |wid: WindowId, tile: flamewm_api::Rect| {
                let (min_w, min_h) = client_min(wid);
                let client =
                    client_from_frame(apply_window_margin(tile, work, margin), band_of(wid));
                client.w >= min_w && client.h >= min_h
            };
            if !(fits(ids.0, a) && fits(ids.1, b)) {
                return None;
            }
            Some((other, ids, a, b))
        });
        let (other, ids, a, b) = found?;
        for (wid, tile) in [(ids.0, a), (ids.1, b)] {
            let min = client_min(wid);
            if let Some(window) = self.get_mut(wid) {
                window.snap_frame = tile;
                window.snap_tile = Some((work, tile));
                window.client_min = min;
                window.rect =
                    client_from_frame(apply_window_margin(tile, work, margin), window.band_drawn());
            }
        }
        self.bump_revision();
        Some(other)
    }

    /// Commits the top-center snap target as maximize, preserving its floating restore.
    pub fn maximize_to(&mut self, id: WindowId, work: Rect, restore: Rect) {
        let margin = self.window_margin;
        let Some(window) = self.get_mut(id) else {
            return;
        };
        window.work = Some(work);
        let titlebars = window.band_drawn();
        if window.mode == Mode::Fullscreen {
            window.clear_fullscreen_state();
        }
        window.restore = restore;
        window.maximize_restore_mode = Mode::Normal;
        window.maximize_restore_rect = restore;
        window.detached_borderless = false;
        window.mode = Mode::Maximized;
        window.rect = maximized_client(work, titlebars, margin);
        self.bump_revision();
    }

    #[cfg(test)]
    pub fn resize_to(&mut self, id: WindowId, w: i32, h: i32) {
        let known = self.get(id).is_some();
        if let Some(window) = self.get_mut(id) {
            window.rect.w = w.max(MIN_CLIENT_W);
            window.rect.h = h.max(MIN_CLIENT_H);
        }
        if known {
            self.bump_revision();
        }
    }

    /// Leaves maximize for the placement it replaced: the floating or snapped rect it had before.
    fn leave_maximize(window: &mut Managed) {
        window.mode = window.maximize_restore_mode;
        window.rect = if window.mode == Mode::Normal {
            window.restore
        } else {
            window.maximize_restore_rect
        };
    }

    /// Leaves maximize without toggling it back on, so a resize that starts on a maximized window
    /// works from the placement it returns to. Returns `true` when the window was maximized.
    pub fn detach_maximized(&mut self, id: WindowId) -> bool {
        let detached = match self.get_mut(id) {
            Some(window) if window.mode == Mode::Maximized => {
                Self::leave_maximize(window);
                true
            }
            _ => false,
        };
        if detached {
            self.bump_revision();
        }
        detached
    }

    /// Toggle maximize into `work` (the usable area; the frame fills it, inset by `windowMargin`).
    pub fn toggle_maximize(&mut self, id: WindowId, work: Rect) {
        let margin = self.window_margin;
        let Some(window) = self.get_mut(id) else {
            return;
        };
        window.work = Some(work);
        let titlebars = window.band_drawn();
        match window.mode {
            Mode::Maximized => Self::leave_maximize(window),
            Mode::Normal | Mode::Snapped(_) => {
                window.maximize_restore_mode = window.mode;
                window.maximize_restore_rect = window.rect;
                if window.mode == Mode::Normal {
                    window.restore = window.rect;
                }
                window.detached_borderless = false;
                window.mode = Mode::Maximized;
                window.rect = maximized_client(work, titlebars, margin);
            }
            Mode::Fullscreen => {}
        }
        self.bump_revision();
    }

    /// Pulls floating windows whose frame left `output` (an unplugged or shrunk output) back inside
    /// it. Returns the ids that moved so the caller can send them a configure.
    #[cfg(test)]
    pub fn clamp_floating_into(&mut self, output: Rect) -> Vec<WindowId> {
        let mut moved = Vec::new();
        for window in self
            .windows
            .iter_mut()
            .filter(|window| window.mode == Mode::Normal)
        {
            if Self::clamp_window_into(window, output) {
                moved.push(window.id);
            }
        }
        if !moved.is_empty() {
            self.bump_revision();
        }
        moved
    }

    /// Pulls one floating window back inside `output`; `true` when it moved.
    pub fn clamp_floating_window_into(&mut self, id: WindowId, output: Rect) -> bool {
        let moved = match self.get_mut(id) {
            Some(window) if window.mode == Mode::Normal => Self::clamp_window_into(window, output),
            _ => false,
        };
        if moved {
            self.bump_revision();
        }
        moved
    }

    /// Moves a floating frame fully inside `output`, keeping the titlebar band above the client rect.
    fn clamp_window_into(window: &mut Managed, output: Rect) -> bool {
        // The client rect sits below the titlebar band, so the frame starts `band` pixels above it.
        let band = if window.decorated() {
            TITLEBAR_HEIGHT
        } else {
            0
        };
        let frame = Rect::new(
            window.rect.x,
            window.rect.y - band,
            window.rect.w,
            window.rect.h + band,
        );
        let fitted = clamp_into_output(frame, output);
        if fitted == frame {
            return false;
        }
        window.rect = Rect::new(
            fitted.x,
            fitted.y + band,
            fitted.w,
            (fitted.h - band).max(0),
        );
        true
    }

    /// Refit work-area-sized placements without overwriting a floating window's restore geometry.
    /// Fullscreen fills the work area like maximize, so the taskbar stays visible.
    pub fn refit_output(&mut self, id: WindowId, work: Rect) {
        let margin = self.window_margin;
        let Some(window) = self.get_mut(id) else {
            return;
        };
        window.work = Some(work);
        let titlebars = window.band_drawn();
        match window.mode {
            Mode::Fullscreen => {
                // Fullscreen is the whole output, not the work area: its rect is owned by the caller
                // (`State::refit_work_areas` sets it from the output). Only the restore geometry,
                // which is laid out inside the work area, follows the work area here.
                if window.fullscreen_restore_mode == Mode::Maximized {
                    window.maximize_restore_rect = layout_rect(
                        window.maximize_restore_mode,
                        window.maximize_restore_rect,
                        window.restore,
                        work,
                        titlebars,
                        margin,
                        window.client_min,
                    );
                }
                window.fullscreen_restore_rect = layout_rect(
                    window.fullscreen_restore_mode,
                    window.fullscreen_restore_rect,
                    window.restore,
                    work,
                    titlebars,
                    margin,
                    window.client_min,
                );
            }
            Mode::Maximized => {
                window.rect = maximized_client(work, titlebars, margin);
                window.maximize_restore_rect = layout_rect(
                    window.maximize_restore_mode,
                    window.maximize_restore_rect,
                    window.restore,
                    work,
                    titlebars,
                    margin,
                    window.client_min,
                );
            }
            // `snap_frame` is the seam source for `resize_snapped_edge`: the shared rebuild sets it
            // from the same measurement as the client rect, so the next edge resize starts from the
            // tile that is configured.
            Mode::Snapped(target) => relayout_snapped(window, target, work, margin),
            Mode::Normal => {}
        }
        self.bump_revision();
    }

    /// Explicit fullscreen on/off for a window with no named output; see [`Self::set_fullscreen_on`].
    /// Keeps the owner the window already has, so a host resize of a fullscreen window keeps it.
    pub fn set_fullscreen(&mut self, id: WindowId, output: Rect, on: bool) -> bool {
        self.set_fullscreen_on(id, None, output, on, FullscreenIntent::Requested)
    }

    /// Explicit fullscreen on/off, idempotent. `output` is the full rect of the owning output
    /// `owner`; `None` keeps the owner a fullscreen window already has. Returns whether the
    /// placement or its request state changed, so the caller can skip re-reading struts and
    /// re-sending a configure for a no-op request.
    ///
    /// Ownership is per window: only `id` changes, so a fullscreen window on another output, on
    /// another workspace or behind the active window keeps its own state. A zero-sized output has
    /// no valid fullscreen geometry, so the request is refused and the last valid placement stays.
    pub fn set_fullscreen_on(
        &mut self,
        id: WindowId,
        owner: Option<&str>,
        output: Rect,
        on: bool,
        intent: FullscreenIntent,
    ) -> bool {
        if on && (output.w <= 0 || output.h <= 0) {
            return false;
        }
        let Some(window) = self.get_mut(id) else {
            return false;
        };
        let changed = match (window.mode, on) {
            (Mode::Fullscreen, false) => {
                // A cover entered fullscreen through Alt+Return: leaving it returns the cover, with no
                // band and no client fullscreen state (no ack to wait for, so the phase is settled).
                let back_to_cover = window.fullscreen_restore_borderless;
                if back_to_cover {
                    window.mode = window.cover_restore_mode;
                    window.rect = window.cover_restore_rect;
                } else {
                    window.mode = window.fullscreen_restore_mode;
                    // The rect captured at fullscreen entry is the exact pre-fullscreen placement for
                    // every restore mode. `restore` is only refreshed on maximize, so it can be stale
                    // for a Normal window that was moved or resized before going fullscreen.
                    window.rect = window.fullscreen_restore_rect;
                }
                window.detached_borderless = back_to_cover;
                window.fullscreen_restore_borderless = false;
                window.fullscreen_phase = if back_to_cover {
                    FullscreenPhase::Effective
                } else {
                    FullscreenPhase::RestorePending
                };
                window.fullscreen_owner = None;
                window.fullscreen_intent = if back_to_cover {
                    FullscreenIntent::Borderless
                } else {
                    FullscreenIntent::Requested
                };
                true
            }
            // An inferred borderless cover is a floating placement, not a fullscreen request: it
            // keeps `Normal` mode so it stays movable and resizable, fills the output and draws no
            // band. Restating it only moves the rect; a real request upgrades it to fullscreen.
            (Mode::Normal, true) if window.borderless_cover() => {
                if intent == FullscreenIntent::Borderless {
                    let new_owner = owner.map(str::to_owned);
                    let retarget = owner.is_some() && window.fullscreen_owner != new_owner;
                    if retarget {
                        window.fullscreen_owner = new_owner;
                    }
                    let rect_changed = window.rect != output;
                    if rect_changed {
                        window.rect = output;
                    }
                    retarget || rect_changed
                } else {
                    // Entering from a cover remembers the cover placement itself for the exit. The
                    // `fullscreen_restore_*` pair still holds the layout underneath the cover.
                    window.fullscreen_restore_borderless = true;
                    window.cover_restore_mode = window.mode;
                    window.cover_restore_rect = window.rect;
                    window.detached_borderless = false;
                    window.mode = Mode::Fullscreen;
                    window.rect = output;
                    window.fullscreen_phase = FullscreenPhase::Pending;
                    window.fullscreen_intent = FullscreenIntent::Requested;
                    window.fullscreen_owner = owner.map(str::to_owned);
                    true
                }
            }
            // The client left a fullscreen state the cover never advertised: restore what was
            // underneath it, exactly like leaving a real fullscreen.
            (Mode::Normal, false) if window.borderless_cover() => {
                window.rect = window.fullscreen_restore_rect;
                window.mode = window.fullscreen_restore_mode;
                window.clear_fullscreen_state();
                window.detached_borderless = false;
                true
            }
            (Mode::Normal | Mode::Snapped(_) | Mode::Maximized, true)
                if intent == FullscreenIntent::Borderless =>
            {
                window.fullscreen_restore_mode = window.mode;
                window.fullscreen_restore_rect = window.rect;
                window.fullscreen_restore_borderless = false;
                window.mode = Mode::Normal;
                window.rect = output;
                window.detached_borderless = true;
                window.fullscreen_phase = FullscreenPhase::Effective;
                window.fullscreen_intent = FullscreenIntent::Borderless;
                window.fullscreen_owner = owner.map(str::to_owned);
                true
            }
            (Mode::Normal | Mode::Snapped(_) | Mode::Maximized, true) => {
                window.fullscreen_restore_mode = window.mode;
                // Floating restore remains independent of the placement under fullscreen.
                window.fullscreen_restore_rect = window.rect;
                // A Super-detached or decorated window leaves fullscreen decorated, never borderless.
                window.fullscreen_restore_borderless = false;
                window.detached_borderless = false;
                window.mode = Mode::Fullscreen;
                window.rect = output;
                window.fullscreen_phase = FullscreenPhase::Pending;
                window.fullscreen_intent = intent;
                window.fullscreen_owner = owner.map(str::to_owned);
                true
            }
            // A host/output resize, a new owner, a borderless change or a request against a
            // suspended window re-states the same placement. Each is a change only if it differs.
            (Mode::Fullscreen, true) => {
                let new_owner = owner.map(str::to_owned);
                let retarget = owner.is_some() && window.fullscreen_owner != new_owner;
                if retarget {
                    window.fullscreen_owner = new_owner;
                }
                let was_suspended = window.fullscreen_phase == FullscreenPhase::Suspended;
                if was_suspended {
                    window.fullscreen_phase = FullscreenPhase::Pending;
                }
                let intent_changed = window.fullscreen_intent != intent;
                window.fullscreen_intent = intent;
                let rect_changed = window.rect != output;
                if rect_changed {
                    window.rect = output;
                }
                retarget || was_suspended || intent_changed || rect_changed
            }
            _ => false,
        };
        if changed {
            self.bump_revision();
        }
        changed
    }

    /// A Super grab of a fullscreen window detaches it: it becomes a floating `Normal` window with
    /// the borderless flag, sized to its pre-fullscreen restore size and centred under `anchor`
    /// (clamped into the output it filled). Fullscreen state is dropped, so no stretch or fullscreen
    /// optimisation follows the window. Returns whether it detached; a non-fullscreen window is untouched.
    pub fn detach_fullscreen_borderless(&mut self, id: WindowId, anchor: (i32, i32)) -> bool {
        let Some(window) = self.get_mut(id) else {
            return false;
        };
        if window.mode != Mode::Fullscreen {
            return false;
        }
        let output = window.rect;
        let size = window.fullscreen_restore_rect;
        let (w, h) = if size.w > 0 && size.h > 0 {
            (size.w, size.h)
        } else {
            (output.w, output.h)
        };
        let x = (anchor.0 - w / 2)
            .max(output.x)
            .min((output.x + output.w - w).max(output.x));
        let y = (anchor.1 - h / 2)
            .max(output.y)
            .min((output.y + output.h - h).max(output.y));
        let rect = Rect::new(x, y, w, h);
        window.mode = Mode::Normal;
        window.rect = rect;
        window.restore = rect;
        window.clear_fullscreen_state();
        // The detached rect is the placement a later fullscreen exit must return to, not the
        // stale entry rect that the cleared fullscreen state would otherwise leave behind.
        window.fullscreen_restore_mode = Mode::Normal;
        window.fullscreen_restore_rect = rect;
        window.detached_borderless = true;
        self.bump_revision();
        true
    }

    /// Visible fullscreen windows on the current workspace, for the fast-path coverage check.
    /// A minimised or other-workspace fullscreen window does not cover the screen and must not
    /// block the game fast path.
    pub fn fullscreen_windows(&self) -> impl Iterator<Item = &Managed> {
        self.windows.iter().filter(|window| {
            window.mode == Mode::Fullscreen && window.workspace == self.current && !window.minimized
        })
    }

    /// Acknowledgement (or bounded-timeout settlement) of the outstanding geometry configure for
    /// `id`: a pending fullscreen becomes effective, a leaving fullscreen becomes windowed. Only the
    /// phase moves; the placement already holds the last valid geometry.
    pub fn settle_fullscreen(&mut self, id: WindowId) {
        if let Some(window) = self.get_mut(id) {
            window.fullscreen_phase = match window.fullscreen_phase {
                FullscreenPhase::Pending => FullscreenPhase::Effective,
                FullscreenPhase::RestorePending => FullscreenPhase::Windowed,
                other => other,
            };
        }
    }

    /// Topmost fullscreen window that fills `output` among the windows of `workspace`, if any.
    /// Minimised and suspended windows do not own their output. Two outputs answer independently.
    // Retained API; no non-test caller yet.
    #[allow(dead_code)]
    pub fn fullscreen_owner_on(&self, output: &str, workspace: usize) -> Option<WindowId> {
        self.windows
            .iter()
            .rev()
            .find(|window| {
                window.mode == Mode::Fullscreen
                    && window.workspace == workspace
                    && !window.minimized
                    && window.fullscreen_phase != FullscreenPhase::Suspended
                    && window.fullscreen_owner.as_deref() == Some(output)
            })
            .map(|window| window.id)
    }

    /// Windows whose fullscreen owner is `output` and that are suspended, so the caller can
    /// re-request them with the output's full rect once it is back.
    pub fn suspended_fullscreen_on(&self, output: &str) -> Vec<WindowId> {
        self.windows
            .iter()
            .filter(|window| {
                window.fullscreen_phase == FullscreenPhase::Suspended
                    && window.fullscreen_owner.as_deref() == Some(output)
            })
            .map(|window| window.id)
            .collect()
    }
}

#[cfg(test)]
mod rect_overflow_tests {
    use super::Rect;

    #[test]
    fn overlap_and_cover_hold_at_the_i32_max_edge() {
        let max = i32::MAX;
        // Two rects that end exactly at i32::MAX: the shared area is 10 x 10, and their edge sums
        // would wrap in i32.
        let a = Rect::new(max - 20, max - 20, 20, 20);
        let b = Rect::new(max - 10, max - 10, 10, 10);
        assert_eq!(a.overlap_area(b), 100);
        assert_eq!(b.overlap_area(a), 100);
        assert!(a.covers(b));
        assert!(!b.covers(a));
        // A rect whose right edge would exceed i32::MAX must not wrap into a false cover.
        let wide = Rect::new(max - 5, 0, 10, 10);
        assert_eq!(a.overlap_area(wide), 0);
        assert!(!a.covers(wide));
        assert!(!Rect::new(0, 0, max, max).covers(Rect::new(1, 1, max, 1)));
        // Full-range rect against itself: w * h stays inside i64.
        let full = Rect::new(i32::MIN, i32::MIN, max, max);
        assert_eq!(full.overlap_area(full), i64::from(max) * i64::from(max));
        assert!(full.covers(full));
        // Empty rects overlap nothing and cover nothing, even at the edge.
        assert_eq!(a.overlap_area(Rect::new(max, max, 0, 0)), 0);
        assert!(!a.covers(Rect::new(max - 10, max - 10, 0, 0)));
    }
}

#[cfg(test)]
mod rect_cover_tests {
    use super::Rect;

    #[test]
    fn two_snapped_halves_do_not_cover_each_other() {
        let left = Rect::new(2, 33, 765, 774);
        let right = Rect::new(769, 33, 765, 774);
        assert!(!left.covers(right));
        assert!(!right.covers(left));
    }

    #[test]
    fn maximized_frame_covers_both_snapped_client_rects() {
        let maximized = Rect::new(2, 2, 1532, 805);
        assert!(maximized.covers(Rect::new(2, 33, 765, 774)));
        assert!(maximized.covers(Rect::new(769, 33, 765, 774)));
    }

    #[test]
    fn a_rect_one_pixel_past_any_edge_is_not_covered() {
        let maximized = Rect::new(2, 2, 1532, 805);
        // Right edge: x + w = 1535 > 1534.
        assert!(!maximized.covers(Rect::new(2, 2, 1533, 805)));
        // Bottom edge: y + h = 808 > 807.
        assert!(!maximized.covers(Rect::new(2, 2, 1532, 806)));
        // Left edge: x = 1 < 2.
        assert!(!maximized.covers(Rect::new(1, 2, 1532, 805)));
        // Top edge: y = 1 < 2.
        assert!(!maximized.covers(Rect::new(2, 1, 1532, 805)));
    }
}

#[cfg(test)]
mod fullscreen_restore_tests {
    use super::*;

    #[test]
    fn unfullscreen_restores_the_rect_held_at_entry_not_the_stale_restore() {
        let mut model = WindowModel::new(2);
        model.add(1, Rect::new(0, 100, 600, 400), 0);
        // Moved and resized as a floating window; `restore` still holds the add-time rect.
        model.set_rect(1, Rect::new(20, 120, 700, 500));
        let floating = Rect::new(20, 120, 700, 500);
        assert!(model.set_fullscreen(1, Rect::new(0, 0, 1920, 1080), true));
        assert!(model.set_fullscreen(1, Rect::new(0, 0, 1920, 1080), false));
        let window = model.get(1).expect("window");
        assert_eq!(window.mode, Mode::Normal);
        assert_eq!(window.rect, floating, "exit restores the entry placement");
    }

    #[test]
    fn detached_borderless_rect_is_the_restore_target_for_a_later_fullscreen_exit() {
        let output = Rect::new(0, 0, 1920, 1080);
        let mut model = WindowModel::new(2);
        model.add(1, Rect::new(0, 100, 600, 400), 0);
        assert!(model.set_fullscreen(1, output, true));
        assert!(model.detach_fullscreen_borderless(1, (960, 540)));
        let detached = model.get(1).expect("window").rect;
        let window = model.get(1).expect("window");
        assert_eq!(window.fullscreen_restore_rect, detached);
        assert_eq!(window.fullscreen_restore_mode, Mode::Normal);
        // Fullscreen again and out: the exit lands on the detached rect, not the original entry.
        assert!(model.set_fullscreen(1, output, true));
        assert!(model.set_fullscreen(1, output, false));
        let window = model.get(1).expect("window");
        assert_eq!(window.mode, Mode::Normal);
        assert_eq!(window.rect, detached);
    }

    #[test]
    fn fullscreen_refuses_zero_sized_output_and_keeps_the_placement() {
        let mut model = WindowModel::new(2);
        model.add(1, Rect::new(0, 100, 600, 400), 0);
        assert!(!model.set_fullscreen(1, Rect::new(0, 0, 0, 1080), true));
        let window = model.get(1).expect("window");
        assert_eq!(window.mode, Mode::Normal);
        assert_eq!(window.rect, Rect::new(0, 100, 600, 400));
    }
}

#[cfg(test)]
mod revision_tests {
    use super::*;

    #[test]
    fn attention_request_is_per_window_and_only_a_change_bumps_the_revision() {
        let mut model = WindowModel::new(2);
        model.add(1, Rect::new(0, 100, 600, 400), 0);
        model.add(2, Rect::new(0, 100, 600, 400), 0);
        assert!(!model.managed()[0].urgent, "a new window asks for nothing");
        let before = model.revision();
        model.set_urgent(1, true);
        assert!(model.get(1).is_some_and(|window| window.urgent));
        assert!(!model.get(2).is_some_and(|window| window.urgent));
        assert_ne!(model.revision(), before, "raising a request bumps");
        let raised = model.revision();
        model.set_urgent(1, true);
        assert_eq!(model.revision(), raised, "a repeated request is a no-op");
        model.set_urgent(1, false);
        assert!(!model.get(1).is_some_and(|window| window.urgent));
        let cleared = model.revision();
        assert_ne!(cleared, raised, "clearing a request bumps");
        model.set_urgent(99, true);
        assert_eq!(
            model.revision(),
            cleared,
            "an unknown window changes nothing"
        );
    }

    #[test]
    fn canonical_mutators_bump_revision_and_no_ops_do_not() {
        let mut model = WindowModel::new(2);
        model.add(1, Rect::new(0, 100, 600, 400), 0);
        let before = model.revision();
        model.set_rect(1, Rect::new(0, 100, 600, 400));
        assert_eq!(model.revision(), before, "an unchanged rect is a no-op");
        model.raise(1);
        assert_eq!(
            model.revision(),
            before,
            "raising the top window is a no-op"
        );

        model.set_rect(1, Rect::new(20, 120, 600, 400));
        assert_ne!(model.revision(), before, "geometry bumps");
        let before = model.revision();
        model.minimize(1);
        assert_ne!(model.revision(), before, "unmap bumps");
        let before = model.revision();
        model.restore(1);
        assert_ne!(model.revision(), before, "map bumps");
        let before = model.revision();
        model.set_client_side(1, true);
        assert_ne!(model.revision(), before, "decoration bumps");
        let before = model.revision();
        model.configure(false, 0);
        assert_ne!(model.revision(), before, "global decoration change bumps");
        let before = model.revision();
        assert!(model.switch_workspace(1));
        assert_ne!(model.revision(), before, "workspace change bumps");
        let before = model.revision();
        model.remove(1);
        assert_ne!(model.revision(), before, "destroy bumps");
    }
}

#[cfg(test)]
mod tests;
