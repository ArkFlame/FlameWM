//! Shared front-to-back scene order for painting and pointer picking.
//!
//! This is deliberately a small traversal over the compositor's existing owners, not a second
//! scene graph. `render` paints these entries in order and `input` stops at the first hit.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;

use smithay::desktop::{LayerSurface, PopupManager, layer_map_for_output};
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point};
use smithay::wayland::shell::wlr_layer::Layer;

use smithay::output::Output;

#[cfg(feature = "drm")]
use crate::model::Managed;
use crate::model::{Mode, Rect, WindowId};
use crate::state::State;
use crate::xwayland::Kind;

#[path = "xwayland_occlusion.rs"]
mod xwayland_occlusion;

/// Sentinel for the compositor's own output (`State::output`); layout indices start at zero.
/// wlroots (`wlr_scene.c:486-497`) and Sway (`output.c:152`) assign a surface to the output holding
/// most of it, so frame callbacks are gated to that one output instead of every one a surface
/// touches.
pub(crate) const PRIMARY_OUTPUT: usize = usize::MAX;

/// Cap on cached surface homes. A normal session has well under a hundred live surfaces; the cap
/// keeps a long session that repeatedly maps and destroys ids from growing without bound.
const MAX_PRIMARY_OUTPUTS: usize = 256;

/// Output layout: `(logical rect, name)` per driven output, in `State::pointer_layout` order.
pub(crate) type OutputLayout = [(Rect, String)];

/// One surface's cached home. Its geometry and the layout stamp invalidate the answer.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PrimaryHome {
    output: usize,
    geometry: Rect,
    last_used: u64,
}

/// Bounded LRU cache of surface -> primary output. An output layout change clears every entry; a
/// moved surface only recomputes its own entry. Generic over the key so the policy is testable
/// without a Wayland server.
///
/// Layout validity is a stamp, not a slice compare: the caller bumps it whenever the layout
/// contents change, and equal stamps promise an equal layout. That keeps the per-window check at
/// one integer compare instead of a string compare over every output.
#[derive(Debug)]
pub(crate) struct PrimaryOutputs<K> {
    homes: HashMap<K, PrimaryHome>,
    /// Stamp of the layout the cached homes were computed against; `None` before the first call.
    layout_stamp: Option<u64>,
    seq: u64,
}

impl<K> Default for PrimaryOutputs<K> {
    fn default() -> Self {
        Self {
            homes: HashMap::new(),
            layout_stamp: None,
            seq: 0,
        }
    }
}

impl<K: Eq + Hash + Clone> PrimaryOutputs<K> {
    /// Primary output index for `key` at `geometry`, recomputed only when the geometry or the
    /// output layout changed. `stamp` must change whenever the contents of `layout` change.
    pub(crate) fn index_for(
        &mut self,
        key: K,
        stamp: u64,
        layout: &OutputLayout,
        geometry: Rect,
    ) -> usize {
        if self.layout_stamp != Some(stamp) {
            // Outputs were added, removed or moved: every cached largest-overlap answer is stale.
            self.homes.clear();
            self.layout_stamp = Some(stamp);
        }
        self.seq += 1;
        let seq = self.seq;
        if let Some(home) = self.homes.get_mut(&key) {
            home.last_used = seq;
            if home.geometry != geometry {
                home.geometry = geometry;
                home.output = primary_output_index(layout, geometry);
            }
            return home.output;
        }
        let output = primary_output_index(layout, geometry);
        self.homes.insert(
            key,
            PrimaryHome {
                output,
                geometry,
                last_used: seq,
            },
        );
        if self.homes.len() > MAX_PRIMARY_OUTPUTS {
            // The map is past the bound, so a minimum exists; if it somehow did not, the cache
            // simply keeps one extra entry until the next insert instead of panicking.
            if let Some(lru) = self
                .homes
                .iter()
                .min_by_key(|(_, home)| home.last_used)
                .map(|(key, _)| key.clone())
            {
                self.homes.remove(&lru);
            }
        }
        output
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.homes.len()
    }

    #[cfg(test)]
    fn contains(&self, key: &K) -> bool {
        self.homes.contains_key(key)
    }
}

thread_local! {
    /// The compositor walks surfaces on one thread, as the scene cache in `render` does.
    static PRIMARY_OUTPUTS: RefCell<PrimaryOutputs<ObjectId>> =
        RefCell::new(PrimaryOutputs::default());
}

/// Cached primary output for one surface. `layout` and its `stamp` are built once per frame by the
/// caller; the stamp changes only when the layout contents change.
pub(crate) fn primary_output_for(
    key: ObjectId,
    stamp: u64,
    layout: &OutputLayout,
    geometry: Rect,
) -> usize {
    PRIMARY_OUTPUTS.with(|cache| cache.borrow_mut().index_for(key, stamp, layout, geometry))
}

/// Output whose rect overlaps most of `rect`, with ties going to the lower index (the rule already
/// used for window homes in `output_layout::output_for_rect`). `PRIMARY_OUTPUT` when nothing overlaps.
pub(crate) fn primary_output_index(outputs: &OutputLayout, rect: Rect) -> usize {
    outputs
        .iter()
        .enumerate()
        .map(|(index, (output, _))| (index, output.overlap_area(rect)))
        .filter(|(_, area)| *area > 0)
        .max_by(|(ia, a), (ib, b)| a.cmp(b).then(ib.cmp(ia)))
        .map_or(PRIMARY_OUTPUT, |(index, _)| index)
}

#[derive(Clone)]
pub(crate) enum SceneItem {
    Layer {
        surface: LayerSurface,
        origin: Point<i32, Logical>,
    },
    /// Index into `State::unmanaged`; keeping the owner in State avoids duplicating X11 handles.
    Unmanaged(usize),
    Popup {
        surface: WlSurface,
        origin: Point<i32, Logical>,
    },
    /// Includes the managed client surface and its non-overlapping compositor decoration band.
    Managed(WindowId),
}

/// Compose scene owners in the canonical front-to-back order. Kept separate from Smithay handles
/// so ordering regressions can be tested without a compositor/backend fixture. Test-only: the live
/// traversal appends into one buffer so it allocates nothing per owner, and the order below is the
/// reference this helper must keep matching.
#[cfg(test)]
pub(crate) fn compose_front_to_back<T>(
    overlay_top: impl IntoIterator<Item = T>,
    unmanaged_above: impl IntoIterator<Item = T>,
    managed: impl IntoIterator<Item = T>,
    bottom_background: impl IntoIterator<Item = T>,
    unmanaged_below: impl IntoIterator<Item = T>,
) -> Vec<T> {
    overlay_top
        .into_iter()
        .chain(unmanaged_above)
        .chain(managed)
        .chain(bottom_background)
        .chain(unmanaged_below)
        .collect()
}

/// Visit scene owners in the same front-to-back order used for both drawing and input. `visit`
/// sees each owner in order and the walk ends at the first `Some` it returns, so a pointer hit
/// neither allocates nor visits the owners below it.
///
/// The layer-map guard is held while `visit` runs. `visit` must not call `layer_map_for_output` on
/// the same output, or it would deadlock on the map lock.
pub(crate) fn walk_front_to_back<T>(
    state: &State,
    visit: impl FnMut(SceneItem) -> Option<T>,
) -> Option<T> {
    walk_front_to_back_on(state, &state.output, visit)
}

/// Same traversal, but anchored on a specific output. The DRM presentation gate must use the
/// order that output actually paints: a window fullscreen on another connector cannot make this
/// one eligible for plane scanout.
pub(crate) fn walk_front_to_back_on<T>(
    state: &State,
    output: &Output,
    visit: impl FnMut(SceneItem) -> Option<T>,
) -> Option<T> {
    front_to_back_feed_with(|emit| walk_scene_on(state, output, emit), visit)
}

/// One traversal core for the early-stopping visitor and `front_to_back_on`'s full collect. Both
/// drivers therefore see the same items in the same order; tests feed this core a synthetic scene.
fn front_to_back_feed_with<T>(
    feed: impl FnOnce(&mut dyn FnMut(SceneItem) -> bool),
    mut visit: impl FnMut(SceneItem) -> Option<T>,
) -> Option<T> {
    let mut found = None;
    feed(&mut |item| match visit(item) {
        Some(value) => {
            found = Some(value);
            true
        }
        None => false,
    });
    found
}

/// The topmost visible managed window that covers `output` in fullscreen, if any. A fullscreen window
/// takes its output's full layout rect (`State::output_rect_of`), so the rect comparison is the
/// per-output decision: a game on another connector returns `None` here. Minimised and other-workspace
/// windows cover nothing.
pub(crate) fn covering_fullscreen(state: &State, output: &Output) -> Option<WindowId> {
    xwayland_occlusion::update(state);
    fullscreen_cover_on(state, output)
}

/// `covering_fullscreen` without the `xwayland_occlusion::update` side effect: pure, allocation-free, and
/// safe to call per output, per layer or inside a `RefCell` borrow. Same predicate as the walk's cover.
pub(crate) fn fullscreen_cover_on(state: &State, output: &Output) -> Option<WindowId> {
    // The handle lookup avoids `Output::name`'s `String` clone on this per-walk path.
    let output_rect = state.output_rect_of_handle(output);
    // One pass over the stack, topmost first, with the same visibility filter as
    // `visible_top_first_iter` (not minimised, current workspace). Reading the window it already
    // holds avoids the per-id `get` scan, which made this O(windows^2) on every pointer motion.
    let current = state.model.current_workspace();
    fullscreen_cover_in_stack(
        state
            .model
            .managed()
            .iter()
            .rev()
            .filter(|window| !window.minimized && window.workspace == current)
            .map(|window| (window.id, window.mode, window.rect)),
        output_rect,
    )
}

/// The first managed window touching this output decides whether its panels yield.
fn fullscreen_cover_in_stack(
    windows: impl IntoIterator<Item = (WindowId, Mode, Rect)>,
    output: Rect,
) -> Option<WindowId> {
    let (id, mode, rect) = windows
        .into_iter()
        .find(|(_, _, rect)| rect.overlap_area(output) > 0)?;
    (mode == Mode::Fullscreen && rect_covers_output(rect, output)).then_some(id)
}

/// The fullscreen window whose cover the scene walk reaches on `output`. `walk_scene_on` emits the cover
/// only when it has a `wl_surface` and a model entry (it `continue`s past anything else), so a cover
/// without either hides nothing beneath it. Pure, like `fullscreen_cover_on`.
pub(crate) fn walk_cover_on(state: &State, output: &Output) -> Option<WindowId> {
    live_cover(fullscreen_cover_on(state, output), |id| {
        state.window_wl_surface(id).is_some() && state.model.get(id).is_some()
    })
}

/// Keeps `covering` only when `live` confirms the walk would emit it (a surface and a model entry).
/// The walk skips any other window, so a cover it cannot emit hides nothing beneath it. Pure, so the
/// rule is testable without a `State`.
pub(crate) fn live_cover(
    covering: Option<WindowId>,
    live: impl FnOnce(WindowId) -> bool,
) -> Option<WindowId> {
    covering.filter(|&id| live(id))
}

/// The cover on `output` that also holds that output's Top layers and docks back. A fullscreen window
/// that is not active (see `cover_active_on`) still hides everything beneath it through `walk_cover_on`,
/// but its panels paint above it, so only this active cover yields them.
pub(crate) fn walk_active_cover_on(state: &State, output: &Output) -> Option<WindowId> {
    walk_cover_on(state, output).filter(|&id| cover_active_on(state, output, id))
}

/// Whether `cover` on `output` is the active fullscreen window. Mirrors KWin's
/// `Window::isActiveFullScreen` (`.vendor/kwin-master/src/window.cpp:2366`): the cover holds the
/// keyboard, or it is a main window of the focused window, or the focused window is on another output.
/// Keyboard focus is the seat's, so a layer surface, popup or on-screen keyboard that takes it leaves
/// the game inactive and its panels return above it.
pub(crate) fn cover_active_on(state: &State, output: &Output, cover: WindowId) -> bool {
    let holds_keyboard = state
        .window_wl_surface(cover)
        .is_some_and(|surface| state.keyboard_on(&surface));
    let focus = state.focused;
    let focus_is_child = focus.is_some_and(|id| is_transient_child_of(state, id, cover));
    let focus_on_other_output = focus
        .and_then(|id| state.model.get(id))
        .is_some_and(|window| {
            state.output_rect_for_rect(window.rect) != state.output_rect_of_handle(output)
        });
    cover_is_active(holds_keyboard, focus_is_child, focus_on_other_output)
}

/// KWin's active-fullscreen rule as a pure decision, so it is testable without a `State`.
fn cover_is_active(
    holds_keyboard: bool,
    focus_is_child: bool,
    focus_on_other_output: bool,
) -> bool {
    holds_keyboard || focus_is_child || focus_on_other_output
}

/// Whether `child` is a transient of `parent`. A Wayland toplevel answers with the parent it recorded
/// through `xdg_toplevel.set_parent`; an X11 window answers with its `WM_TRANSIENT_FOR`.
fn is_transient_child_of(state: &State, child: WindowId, parent: WindowId) -> bool {
    if let Some(recorded) = state
        .window_wl_surface(child)
        .and_then(|surface| crate::handlers::transient_parent_of(&surface))
    {
        return recorded == parent;
    }
    match (state.x11_window(child), state.x11_window(parent)) {
        (Some(x11_child), Some(x11_parent)) => {
            x11_child.is_transient_for() == Some(x11_parent.window_id())
        }
        _ => false,
    }
}

/// Whether every output has a walk cover, so an entry the walk drops beneath any cover (a below-window)
/// is off screen everywhere. One uncovered output keeps it on screen.
pub(crate) fn covered_on_every_output(state: &State) -> bool {
    every_output_covered_by(state, walk_cover_on)
}

/// `covered_on_every_output` for Docks, which the walk drops only under the active cover.
pub(crate) fn docks_covered_on_every_output(state: &State) -> bool {
    every_output_covered_by(state, walk_active_cover_on)
}

/// Output indexing matches `State::cover_flipped`: one slot for the primary when `output_handles` is empty.
fn every_output_covered_by(
    state: &State,
    cover_of: impl Fn(&State, &Output) -> Option<WindowId>,
) -> bool {
    let outputs = state.output_handles.len().max(1);
    (0..outputs).all(|index| {
        let output = state.output_handles.get(index).unwrap_or(&state.output);
        cover_of(state, output).is_some()
    })
}

/// Whether a fullscreen window's `window` rect lies over the whole of `output`. Containment rather
/// than equality: a rect that is still one pixel short, or larger than the output, still paints every
/// pixel of it, so the desktop and dock beneath it are not visible there. An empty output is never
/// covered.
fn rect_covers_output(window: Rect, output: Rect) -> bool {
    output.w > 0
        && output.h > 0
        && window.x <= output.x
        && window.y <= output.y
        && window.x + window.w >= output.x + output.w
        && window.y + window.h >= output.y + output.h
}

/// Whether the managed item at the walk's current position hides everything below it on its output:
/// a fullscreen window that covers the whole output is opaque to the stack beneath it, so the Top and
/// Bottom layers, docks, desktop and lower windows (and their popups) are not walked at all.
fn hides_everything_below(covering: Option<WindowId>, id: WindowId) -> bool {
    covering == Some(id)
}

/// Decision behind `backdrop_hidden_by_cover`, pure so it is testable without a live `State`. The
/// cover is opaque only when it is the first painted owner: `top` is the first managed item of the
/// front-to-back walk, with `true` when anything (overlay layer, menu, popup) is painted above it.
fn opaque_cover_on<T: PartialEq>(covering: Option<T>, top: Option<(T, bool)>) -> bool {
    match (covering, top) {
        (Some(cover), Some((first, false))) => cover == first,
        _ => false,
    }
}

/// [`backdrop_hidden_by_cover_on`] for the primary output.
pub(crate) fn backdrop_hidden_by_cover(state: &State) -> bool {
    backdrop_hidden_by_cover_on(state, &state.output)
}

/// Whether nothing on `output` reads the desktop layer or the Dock beneath it: an opaque fullscreen
/// window covers the whole output with nothing painted above it, and the lock client and the switcher
/// are not on screen. Those two always keep the backdrop, as does any overlay.
pub(crate) fn backdrop_hidden_by_cover_on(state: &State, output: &Output) -> bool {
    if state.session_locked
        || state
            .control
            .as_ref()
            .is_some_and(|control| control.switcher_open())
    {
        return false;
    }
    let covering = covering_fullscreen(state, output);
    let mut above = false;
    let mut top = None;
    walk_front_to_back_on(state, output, |item| {
        if let SceneItem::Managed(id) = item {
            top = Some(id);
            Some(())
        } else {
            above = true;
            None
        }
    });
    opaque_cover_on(covering, top.map(|id| (id, above)))
}

/// A placed fullscreen override-redirect window (an XWayland game) that does not hold the keyboard.
/// It is still drawn, beneath the managed windows and the Docks (step 3c), and `pointer_target` gives
/// it no input, so a game left behind by Alt+Tab cannot cover the taskbar or take desktop clicks.
pub(crate) fn unmanaged_unfocused_fullscreen(
    state: &State,
    entry: &crate::xwayland::Unmanaged,
) -> bool {
    entry.kind == Kind::Other
        && !entry.below
        && entry.placed.is_some()
        && !entry
            .surface
            .wl_surface()
            .is_some_and(|surface| state.keyboard_on(&surface))
}

/// A Dock that `walk_scene_on` draws beneath the managed windows (step 3b): the output its rect sits on
/// has an active fullscreen cover. XWayland routes pointer buttons by X stacking, so the X stack must put
/// such a Dock beneath the game as well, or the hidden Dock takes the click where the game is drawn.
pub(crate) fn dock_under_active_cover(state: &State, entry: &crate::xwayland::Unmanaged) -> bool {
    if entry.kind != Kind::Dock || entry.below {
        return false;
    }
    let geometry = entry.placed_geometry();
    let dock = Rect::new(
        geometry.loc.x,
        geometry.loc.y,
        geometry.size.w,
        geometry.size.h,
    );
    // A Dock may span several outputs (one row-wide panel), so every output its rect touches is checked:
    // an active cover on any of them hides the part of the Dock it draws over.
    // The primary is `state.output` (no entry in `output_handles` on the nested backend, where the
    // virtual outputs are the handles), so both lists are walked, as screencopy does.
    std::iter::once(&state.output)
        .chain(state.output_handles.iter())
        .any(|output| {
            let out = state.output_rect_of_handle(output);
            let touches = dock.x < out.x + out.w
                && out.x < dock.x + dock.w
                && dock.y < out.y + out.h
                && out.y < dock.y + dock.h;
            touches
                && walk_cover_on(state, output).is_some_and(|id| cover_active_on(state, output, id))
        })
}

fn walk_scene_on(state: &State, output: &Output, mut visit: impl FnMut(SceneItem) -> bool) {
    macro_rules! emit {
        ($item:expr) => {
            if visit($item) {
                return;
            }
        };
    }
    // A fullscreen window covering THIS output hides everything beneath it (desktop, lower windows).
    // Its panels (Top layers and docks) yield only while it is the active fullscreen (KWin
    // `isActiveFullScreen`): an unfocused game keeps them painted above it. Only that output is affected.
    // Same occlusion update `covering_fullscreen` runs. The cover is the one `walk_cover_on` accepts, so a
    // fullscreen window the walk skips (no surface yet, or no model entry) does not push the Top layers
    // and docks beneath every managed window on this output.
    xwayland_occlusion::update(state);
    let covering = walk_cover_on(state, output);
    let fullscreen_top = covering.is_some_and(|id| cover_active_on(state, output, id));
    // 1. Overlay layer surfaces always lead; Top layer surfaces follow unless fullscreen covers them.
    {
        let map = layer_map_for_output(output);
        let groups: &[Layer] = if fullscreen_top {
            &[Layer::Overlay]
        } else {
            &[Layer::Overlay, Layer::Top]
        };
        for group in groups {
            for surface in map.layers().rev().filter(|layer| layer.layer() == *group) {
                if let Some(geometry) = map.layer_geometry(surface) {
                    emit!(SceneItem::Layer {
                        surface: surface.clone(),
                        origin: geometry.loc,
                    });
                }
            }
        }
    }
    // The Present Windows overview replaces every window on its output with a thumbnail (`render::overview_paint`),
    // so pointer hits and the scanout gate must not see the hidden windows beneath it. Layers above stay.
    if state.overview_covers(output) {
        return;
    }
    // 2. Override-redirect windows drawn above managed ones (docks, menus, tooltips). Docks yield to
    // a fullscreen top window, so only their non-dock siblings (menus, tooltips) stay above it. A
    // fullscreen game that lost the keyboard is not here: it is drawn in step 3c.
    for item in state
        .unmanaged
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, entry)| !entry.below)
        .filter(|(_, entry)| !fullscreen_top || entry.kind != Kind::Dock)
        .filter(|(_, entry)| !unmanaged_unfocused_fullscreen(state, entry))
        .map(|(index, _)| SceneItem::Unmanaged(index))
    {
        emit!(item);
    }
    // 3. Managed windows, each preceded by its popup tree.
    for id in state.model.visible_top_first_iter() {
        let Some(surface) = state.window_wl_surface(id) else {
            continue;
        };
        let Some(managed) = state.model.get(id) else {
            continue;
        };
        // The popup offset is in client units. Under a stretched fullscreen parent the client is drawn
        // scaled, so the offset scales with it (identity when the parent is not stretched).
        let (sx, sy) = state.window_stretch(id).unwrap_or((1.0, 1.0));
        // A fitted client sits at its fit origin (centred for fit and integer), not the rect's corner.
        let (client_x, client_y) = state
            .client_origin(id)
            .map_or((managed.rect.x, managed.rect.y), |(x, y)| {
                (x.round() as i32, y.round() as i32)
            });
        for (popup, offset) in PopupManager::popups_for_surface(&surface) {
            let dx = (f64::from(offset.x) * sx).round() as i32;
            let dy = (f64::from(offset.y) * sy).round() as i32;
            emit!(SceneItem::Popup {
                surface: popup.wl_surface().clone(),
                origin: Point::from((client_x + dx, client_y + dy)),
            });
        }
        emit!(SceneItem::Managed(id));
        if hides_everything_below(covering, id)
            || (managed.mode == Mode::Fullscreen
                && rect_covers_output(managed.rect, state.output_rect_of_handle(output)))
        {
            // The walk is front to back: the rest of this output's stack is hidden beneath an opaque
            // fullscreen cover, so it is neither built, painted nor hit-tested (FULLSCREEN-HIDDEN).
            return;
        }
    }
    // 3c. A fullscreen override-redirect window that lost the keyboard (a game left behind by Alt+Tab)
    // is drawn beneath the managed windows and the Docks. `pointer_target` skips it for input, so it
    // never takes a click from the taskbar or the desktop.
    for item in state
        .unmanaged
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, entry)| unmanaged_unfocused_fullscreen(state, entry))
        .map(|(index, _)| SceneItem::Unmanaged(index))
    {
        emit!(item);
    }
    // 3b. Under a fullscreen top window, the Top layers and docks that were held back.
    if fullscreen_top {
        {
            let map = layer_map_for_output(output);
            for surface in map
                .layers()
                .rev()
                .filter(|layer| layer.layer() == Layer::Top)
            {
                if let Some(geometry) = map.layer_geometry(surface) {
                    emit!(SceneItem::Layer {
                        surface: surface.clone(),
                        origin: geometry.loc,
                    });
                }
            }
        }
        for item in state
            .unmanaged
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, entry)| !entry.below && entry.kind == Kind::Dock)
            .map(|(index, _)| SceneItem::Unmanaged(index))
        {
            emit!(item);
        }
    }
    // 4. Background and Bottom layer surfaces, then 5. the desktop and other below windows.
    {
        let map = layer_map_for_output(output);
        for surface in map
            .layers()
            .rev()
            .filter(|layer| matches!(layer.layer(), Layer::Bottom | Layer::Background))
        {
            if let Some(geometry) = map.layer_geometry(surface) {
                emit!(SceneItem::Layer {
                    surface: surface.clone(),
                    origin: geometry.loc,
                });
            }
        }
    }
    for item in state
        .unmanaged
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, entry)| entry.below)
        .map(|(index, _)| SceneItem::Unmanaged(index))
    {
        emit!(item);
    }
}

/// Test-only oracle for the DRM visitor path: collect the walk into an owned Vec of scene items.
/// No production caller after the multi-GPU visitor migration; keep this to check order and filter.
/// The equivalence test drives the shared core with a synthetic scene because it has no live State.
#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn front_to_back_on(state: &State, output: &Output) -> Vec<SceneItem> {
    let mut out = Vec::new();
    front_to_back_feed_with::<()>(
        |emit| walk_scene_on(state, output, emit),
        |item| {
            out.push(item);
            None
        },
    );
    out
}

/// The first managed owner on `output` when it is fullscreen, plus whether anything at all is
/// painted above it. Overlay layers, unmanaged menus and tooltips, and popup trees all count: a
/// fullscreen window on another connector is invisible here, so it cannot make this output
/// eligible. Owned here because stack order is this module's contract.
#[cfg(feature = "drm")]
pub(crate) struct FullscreenTop<'a> {
    pub id: WindowId,
    pub window: &'a Managed,
    pub occluded: bool,
}

/// Folds a front-to-back stream until its first managed owner. `feed` calls `emit` in order and
/// stops as soon as `emit` returns `true`. No allocation and no visit below the first managed owner.
#[cfg(any(feature = "drm", test))]
fn first_managed_owner(
    feed: impl FnOnce(&mut dyn FnMut(SceneItem) -> bool),
) -> Option<(WindowId, bool)> {
    let mut found = None;
    let mut above = false;
    feed(&mut |item| {
        if let SceneItem::Managed(id) = item {
            found = Some((id, above));
            true
        } else {
            above = true;
            false
        }
    });
    found
}

/// Topmost managed fullscreen owner on `output` that may scan out directly. Borderless covers
/// are returned to the DRM cover path (drm/mod.rs `covers_output`) but are inert for scanout
/// while `FLAMEWM_SCANOUT_BORDERLESS_COVER` is off, because `scanout_candidate` rejects them.
#[cfg(feature = "drm")]
pub(crate) fn fullscreen_top_on<'a>(
    state: &'a State,
    output: &Output,
) -> Option<FullscreenTop<'a>> {
    // This runs per pending syncobj source on the DRM paint hot path, so walk the scene directly
    // instead of materialising `front_to_back_on`'s Vec of cloned surface handles. Same decision:
    // the first managed owner decides, and anything above it marks the fullscreen window occluded.
    let (id, occluded) = first_managed_owner(|emit| {
        walk_front_to_back_on(state, output, |item| emit(item).then_some(()));
    })?;
    let window = state.model.get(id)?;
    // Default: only a requested fullscreen is a scanout candidate. A borderless (implied-cover)
    // placement is admitted only behind FLAMEWM_SCANOUT_BORDERLESS_COVER, when its rect equals the
    // output and no move/resize grab is active. The decision lives in scanout_overlay_veto.
    // Handle lookup: no `Output::name` allocation on the DRM paint hot path.
    let output_rect = state.output_rect_of_handle(output);
    crate::scanout_overlay_veto::scanout_candidate(
        crate::scanout_overlay_veto::borderless_cover_opt_in(),
        window.mode,
        window.fullscreen_intent,
        window.rect,
        output_rect,
        occluded,
        state.grab.is_some(),
    )
    .then_some(FullscreenTop {
        id,
        window,
        occluded,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        PRIMARY_OUTPUT, PrimaryOutputs, SceneItem, compose_front_to_back, first_managed_owner,
        front_to_back_feed_with, primary_output_index,
    };
    use crate::model::{Mode, Rect, WindowId};

    #[test]
    fn a_cover_is_opaque_only_when_it_is_the_first_painted_owner() {
        use super::opaque_cover_on;
        // The fullscreen window is the first managed owner with nothing above it: opaque.
        assert!(opaque_cover_on(Some(7u32), Some((7, false))));
        // An overlay layer, menu, tooltip or popup above it (`above == true`) keeps the backdrop.
        assert!(!opaque_cover_on(Some(7u32), Some((7, true))));
        // A managed window stacked above the fullscreen one (a dialog) is not the cover.
        assert!(!opaque_cover_on(Some(7u32), Some((9, false))));
        // No fullscreen window on this output, or nothing managed at all: no cover.
        assert!(!opaque_cover_on(None, Some((7, false))));
        assert!(!opaque_cover_on(Some(7u32), None));
    }

    fn layout() -> Vec<(Rect, String)> {
        vec![
            (Rect::new(0, 0, 100, 100), "left".into()),
            (Rect::new(100, 0, 100, 100), "right".into()),
        ]
    }

    #[test]
    fn the_output_with_the_largest_overlap_wins_and_ties_go_to_the_first() {
        let outputs = layout();
        // This frame spans x=60..160: 40 px (4000 sq px) on "left", 60 px (6000 sq px) on
        // "right", so the larger overlap wins. An 80 px frame here would overlap both by 40 px
        // and be a tie, correctly won by the lower index.
        assert_eq!(
            primary_output_index(&outputs, Rect::new(60, 0, 100, 100)),
            1
        );
        // Equal overlap: the lower layout index, matching `output_layout::output_for_rect`.
        assert_eq!(
            primary_output_index(&outputs, Rect::new(50, 0, 100, 100)),
            0
        );
        assert_eq!(
            primary_output_index(&outputs, Rect::new(500, 500, 10, 10)),
            PRIMARY_OUTPUT
        );
    }

    #[test]
    fn moving_a_surface_recomputes_only_its_own_home() {
        let outputs = layout();
        let mut cache = PrimaryOutputs::<u32>::default();
        assert_eq!(cache.index_for(1, 1, &outputs, Rect::new(0, 0, 80, 80)), 0);
        assert_eq!(
            cache.index_for(2, 1, &outputs, Rect::new(120, 0, 80, 80)),
            1
        );
        // The same surface moved to the other output: its entry follows the new geometry.
        assert_eq!(
            cache.index_for(1, 1, &outputs, Rect::new(120, 0, 80, 80)),
            1
        );
        assert!(cache.contains(&2));
    }

    #[test]
    fn changing_the_output_layout_invalidates_every_cached_home() {
        let outputs = layout();
        let mut cache = PrimaryOutputs::<u32>::default();
        // x=60..160 overlaps "right" by 60 px against 40 px on "left": home index 1.
        assert_eq!(
            cache.index_for(1, 1, &outputs, Rect::new(60, 0, 100, 100)),
            1
        );
        assert_eq!(
            cache.index_for(2, 1, &outputs, Rect::new(10, 0, 80, 100)),
            0
        );
        // "right" moves away, so both frames lose their layout overlap and fall back to primary.
        // The layout changed, so its stamp did too.
        let moved = vec![(Rect::new(200, 0, 100, 100), "right".into())];
        assert_eq!(
            cache.index_for(1, 2, &moved, Rect::new(60, 0, 100, 100)),
            PRIMARY_OUTPUT
        );
        assert_eq!(
            cache.index_for(2, 2, &moved, Rect::new(10, 0, 80, 100)),
            PRIMARY_OUTPUT
        );
    }

    #[test]
    fn an_unchanged_stamp_keeps_cached_homes_without_comparing_the_layout() {
        let outputs = layout();
        let mut cache = PrimaryOutputs::<u32>::default();
        assert_eq!(
            cache.index_for(1, 5, &outputs, Rect::new(60, 0, 100, 100)),
            1
        );
        // Same stamp: the home is served from the cache, which is the contract the caller keeps.
        assert_eq!(
            cache.index_for(1, 5, &outputs, Rect::new(60, 0, 100, 100)),
            1
        );
        assert!(cache.contains(&1));
    }

    #[test]
    fn the_surface_output_cache_is_bounded_and_keeps_recent_homes() {
        let outputs = layout();
        let mut cache = PrimaryOutputs::<u32>::default();
        for id in 0..300 {
            cache.index_for(id, 1, &outputs, Rect::new(0, 0, 80, 80));
        }
        assert!(cache.len() <= 256, "one eviction per insert over the bound");
        assert!(cache.contains(&299));
        assert!(!cache.contains(&0));
    }

    #[test]
    fn fullscreen_top_query_matches_the_vec_walk_across_layered_and_fullscreen_scenes() {
        // Reference: the old `front_to_back_on` + fold. Everything before the first managed owner
        // counts as above it; a missing mode entry made the old query return None.
        fn from_vec(
            items: impl IntoIterator<Item = SceneItem>,
            mode: impl Fn(WindowId) -> Option<Mode>,
        ) -> Option<(WindowId, bool, bool)> {
            let mut above = false;
            for item in items {
                if let SceneItem::Managed(id) = item {
                    return mode(id).map(|m| (id, above, m == Mode::Fullscreen));
                }
                above = true;
            }
            None
        }
        let mode = |id: WindowId| match id {
            1 | 3 => Some(Mode::Fullscreen),
            2 => Some(Mode::Normal),
            _ => None,
        };
        let scenes: Vec<Vec<SceneItem>> = vec![
            vec![],
            vec![SceneItem::Unmanaged(0)],
            vec![SceneItem::Managed(1)],
            vec![SceneItem::Unmanaged(0), SceneItem::Managed(1)],
            vec![
                SceneItem::Unmanaged(0),
                SceneItem::Unmanaged(1),
                SceneItem::Managed(2),
            ],
            vec![SceneItem::Managed(1), SceneItem::Unmanaged(0)],
            vec![
                SceneItem::Unmanaged(0),
                SceneItem::Managed(2),
                SceneItem::Managed(1),
            ],
            vec![SceneItem::Managed(9)],
        ];
        for (index, scene) in scenes.iter().enumerate() {
            let old = from_vec(scene.iter().cloned(), mode);
            // New path: the same early-stop fold the production query feeds from the scene walk.
            // A synthetic Vec stands in for the walk here; production allocates no Vec. A direct
            // no-allocation assertion would need a global allocator counting the whole test binary
            // (including harness noise), so the non-allocating path is guaranteed by construction:
            // `fullscreen_top_on` calls `walk_front_to_back_on` and `first_managed_owner` only.
            let direct = first_managed_owner(|emit| {
                for item in scene {
                    if emit(item.clone()) {
                        break;
                    }
                }
            })
            .and_then(|(id, occluded)| mode(id).map(|m| (id, occluded, m == Mode::Fullscreen)));
            assert_eq!(old, direct, "scene {index}");
        }
    }

    #[test]
    fn scene_stack_places_docks_popups_and_layers_above_the_surfaces_they_cover() {
        let order = compose_front_to_back(
            ["overlay", "top"],
            ["dock", "menu"],
            ["popup", "managed"],
            ["bottom", "background"],
            ["desktop"],
        );
        assert_eq!(
            order,
            [
                "overlay",
                "top",
                "dock",
                "menu",
                "popup",
                "managed",
                "bottom",
                "background",
                "desktop",
            ]
        );
        let dock = order.iter().position(|owner| *owner == "dock").unwrap();
        let desktop = order.iter().position(|owner| *owner == "desktop").unwrap();
        assert!(dock < desktop, "foreground dock must receive the first hit");
        let popup = order.iter().position(|owner| *owner == "popup").unwrap();
        let managed = order.iter().position(|owner| *owner == "managed").unwrap();
        assert!(
            popup < managed,
            "popup tree must win over its managed parent"
        );
        let top = order.iter().position(|owner| *owner == "top").unwrap();
        let bottom = order.iter().position(|owner| *owner == "bottom").unwrap();
        assert!(top < bottom, "Top layer must win over Bottom layer");
    }

    #[test]
    fn direct_visitor_and_front_to_back_collect_keep_the_same_filtered_order() {
        fn label(item: &SceneItem) -> String {
            match item {
                SceneItem::Unmanaged(index) => format!("unmanaged-{index}"),
                SceneItem::Managed(id) => format!("managed-{id}"),
                _ => String::from("other"),
            }
        }
        fn feed_scene(scene: &[SceneItem], emit: &mut dyn FnMut(SceneItem) -> bool) {
            for item in scene.iter().cloned() {
                if emit(item) {
                    break;
                }
            }
        }
        // `offload_elements` now feeds `walk_front_to_back_on` into one append closure instead of
        // collecting `front_to_back_on`'s Vec first. Both drivers share `front_to_back_feed_with`;
        // drive that core with a representative scene to prove order and filter match. Layer and
        // Popup handles need a live compositor; their order is covered by the test above.
        let scene = vec![
            SceneItem::Unmanaged(0),
            SceneItem::Managed(3),
            SceneItem::Unmanaged(1),
            SceneItem::Managed(7),
            SceneItem::Unmanaged(4),
        ];
        let keep = |item: &SceneItem| match item {
            SceneItem::Managed(_) => true,
            SceneItem::Unmanaged(index) => *index < 2,
            _ => false,
        };

        // Vec path, as `front_to_back_on` does: collect first, filter afterwards.
        let mut collected = Vec::new();
        front_to_back_feed_with::<()>(
            |emit| feed_scene(&scene, emit),
            |item| {
                collected.push(item);
                None
            },
        );
        let via_vec: Vec<String> = collected
            .iter()
            .filter(|item| keep(item))
            .map(label)
            .collect();

        // Visitor path, as `offload_elements` does: filter inside the walk, no item Vec.
        let mut via_visit = Vec::new();
        front_to_back_feed_with::<()>(
            |emit| feed_scene(&scene, emit),
            |item| {
                if keep(&item) {
                    via_visit.push(label(&item));
                }
                None
            },
        );

        assert_eq!(via_vec, via_visit);
        assert_eq!(
            via_visit,
            vec!["unmanaged-0", "managed-3", "unmanaged-1", "managed-7"]
        );
    }
}

#[cfg(test)]
mod cover_tests {
    use super::{
        fullscreen_cover_in_stack, hides_everything_below, live_cover, rect_covers_output,
    };
    use crate::model::Mode;
    use crate::model::Rect;

    #[test]
    fn only_the_covering_fullscreen_window_hides_the_stack_beneath_it() {
        assert!(hides_everything_below(Some(7), 7));
        assert!(!hides_everything_below(Some(7), 3));
        assert!(!hides_everything_below(None, 7));
    }

    #[test]
    fn a_cover_the_walk_cannot_emit_hides_nothing() {
        assert_eq!(live_cover(Some(7), |id| id == 7), Some(7));
        assert_eq!(live_cover(Some(7), |_| false), None);
        assert_eq!(live_cover(None, |_| true), None);
    }

    #[test]
    fn exact_and_larger_rects_cover_the_output_but_smaller_ones_do_not() {
        let output = Rect::new(0, 0, 1366, 768);
        assert!(rect_covers_output(Rect::new(0, 0, 1366, 768), output));
        assert!(rect_covers_output(Rect::new(-10, -10, 1400, 800), output));
        assert!(!rect_covers_output(Rect::new(0, 0, 1365, 768), output));
        assert!(!rect_covers_output(Rect::new(0, 0, 1366, 767), output));
        assert!(!rect_covers_output(Rect::new(1366, 0, 1366, 768), output));
        assert!(!rect_covers_output(
            Rect::new(0, 0, 0, 0),
            Rect::new(0, 0, 0, 0)
        ));
    }

    #[test]
    fn panels_return_when_a_normal_window_is_raised_on_the_same_output() {
        let output = Rect::new(0, 0, 1280, 800);
        let fullscreen = (1, Mode::Fullscreen, output);
        let normal = (2, Mode::Normal, Rect::new(50, 50, 400, 300));
        let other_output = (3, Mode::Normal, Rect::new(1280, 0, 400, 300));
        assert_eq!(
            fullscreen_cover_in_stack([fullscreen, normal], output),
            Some(1)
        );
        assert_eq!(
            fullscreen_cover_in_stack([normal, fullscreen], output),
            None
        );
        assert_eq!(
            fullscreen_cover_in_stack([other_output, fullscreen], output),
            Some(1)
        );
    }

    #[test]
    fn a_cover_is_active_when_it_holds_focus_its_child_holds_it_or_focus_is_on_another_output() {
        use super::cover_is_active;
        // KWin `isActiveFullScreen`: nothing holds focus means the cover is not active, so panels show.
        assert!(!cover_is_active(false, false, false));
        assert!(cover_is_active(true, false, false));
        assert!(cover_is_active(false, true, false));
        assert!(cover_is_active(false, false, true));
    }
}
