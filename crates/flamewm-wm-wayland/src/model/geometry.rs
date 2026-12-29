use super::*;
use flamewm_window_core::resize_chrome::resize_chrome;

/// Logical resize band and corner length for one output scale: the Breeze/KWin table in
/// `flamewm_window_core::resize_chrome`, read at the scale of the output a window is homed on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grips {
    /// Side and top band, and the outside ring of a frame-less window.
    pub band: i32,
    /// Corner square length along each side.
    pub corner: i32,
}

impl Grips {
    /// Grips at `scale_pct` percent (snapped to the supported 5 % steps).
    pub fn at_scale_pct(scale_pct: u32) -> Self {
        let chrome = resize_chrome(scale_pct);
        Self {
            band: chrome.band_logical(),
            corner: chrome.corner_logical(),
        }
    }

    /// The 100 % grips, the reference every test expects unless it sets a scale.
    pub const UNIT: Self = Self {
        band: RESIZE_GRIP,
        corner: CORNER_GRIP,
    };
}

/// Rectangle centre, the anchor the X11 directional search compares window positions by.
pub(super) fn centre(rect: Rect) -> (i32, i32) {
    (rect.x + rect.w / 2, rect.y + rect.h / 2)
}

/// Converts one shared frame rectangle to the model's client rectangle exactly once.
pub(super) fn client_from_frame(frame: flamewm_api::Rect, titlebars: bool) -> Rect {
    let band = if titlebars { TITLEBAR_HEIGHT } else { 0 };
    // A work area shorter than the titlebar band (a large exclusive zone) must leave at least
    // one pixel of client height: a negative size would reach `xdg_toplevel.configure`.
    let band = band.min((frame.height - 1).max(0));
    Rect::new(frame.x, frame.y + band, frame.width, frame.height - band)
}

/// Moves `rect` fully inside `output`, shrinking it only when it is larger than the output.
///
/// A zero or negative output has no usable area, so the rect is returned unchanged rather than
/// clamped into an empty range.
pub(super) fn clamp_into_output(rect: Rect, output: Rect) -> Rect {
    if output.w <= 0 || output.h <= 0 {
        return rect;
    }
    let fitted = flamewm_window_core::fit_into(api_rect(rect), api_rect(output), 0);
    Rect::new(fitted.x, fitted.y, fitted.width, fitted.height)
}

/// Start of a `len`-long span wanted at `start`, kept inside `[lo, lo + extent)`.
///
/// A span longer than the extent anchors to `lo`, so its controls stay reachable. This is the rule
/// X11's initial map uses (`clamp_span`), so both backends place a new window the same way.
pub(super) fn fit_span(start: i32, len: i32, lo: i32, extent: i32) -> i32 {
    start.clamp(lo, lo.saturating_add(extent.saturating_sub(len).max(0)))
}

/// Keeps a pointer position on the last pixel row and column of `output`.
///
/// An output with no usable area leaves the point unchanged, like `clamp_into_output`.
#[cfg(test)]
pub(crate) fn clamp_point_into(x: f64, y: f64, output: Rect) -> (f64, f64) {
    if output.w <= 0 || output.h <= 0 {
        return (x, y);
    }
    let (min_x, min_y) = (f64::from(output.x), f64::from(output.y));
    let max_x = f64::from(output.x + output.w - 1);
    let max_y = f64::from(output.y + output.h - 1);
    (x.clamp(min_x, max_x), y.clamp(min_y, max_y))
}

/// Client rect of a window maximized into `work`: the frame fills the shared-margin work area.
pub(super) fn maximized_client(work: Rect, titlebars: bool, margin: i32) -> Rect {
    let work = api_rect(work);
    let tile = snap_geometry(
        SnapTarget::Maximize,
        work,
        flamewm_api::Size::new(work.width, work.height),
    );
    client_from_frame(apply_window_margin(tile, work, margin), titlebars)
}

/// Un-margined tile frame of a snapped placement; the margin is applied on top of it.
pub(super) fn snapped_frame(
    target: SnapTarget,
    work: Rect,
    floating_restore: Rect,
) -> flamewm_api::Rect {
    snap_geometry(
        target,
        api_rect(work),
        flamewm_api::Size::new(floating_restore.w, floating_restore.h),
    )
}

/// Un-margined tile frame and client rect of a snapped placement, with the tile grown just enough
/// that the client's declared minimum fits. A tile flush with the work area's right or bottom edge
/// grows toward the start of the work area so it stays on screen; any other tile grows away from
/// its origin. `client_min` is `(0, 0)` when the client declares none, which leaves the tile as
/// `snapped_frame` made it. The tile and the client come from one measurement, so the seam
/// bookkeeping (`snap_frame`) always matches what the client is configured to.
pub(super) fn snapped_placement(
    target: SnapTarget,
    work: Rect,
    floating_restore: Rect,
    titlebars: bool,
    margin: i32,
    client_min: (i32, i32),
) -> (flamewm_api::Rect, Rect) {
    let area = api_rect(work);
    let mut tile = snapped_frame(target, work, floating_restore);
    let mut client = client_from_frame(apply_window_margin(tile, area, margin), titlebars);
    // A minimum wider or taller than any output would wrap the edge sums below.
    let (min_w, min_h) = (
        client_min.0.min(MAX_CLIENT_EXTENT),
        client_min.1.min(MAX_CLIENT_EXTENT),
    );
    // The margin inset changes once a tile leaves an output edge, so each growth is re-measured.
    for _ in 0..3 {
        let (grow_w, grow_h) = ((min_w - client.w).max(0), (min_h - client.h).max(0));
        if grow_w == 0 && grow_h == 0 {
            break;
        }
        if grow_w > 0 {
            if tile.right() >= area.right() && tile.x > area.x {
                // Never past the output's left edge when the minimum exceeds the work area.
                tile.x = (tile.x - grow_w).max(area.x);
            }
            tile.width += grow_w;
        }
        if grow_h > 0 {
            if tile.bottom() >= area.bottom() && tile.y > area.y {
                tile.y = (tile.y - grow_h).max(area.y);
            }
            tile.height += grow_h;
        }
        client = client_from_frame(apply_window_margin(tile, area, margin), titlebars);
    }
    (tile, client)
}

/// Rebuilds a snapped window's tile and client rect in `work`, from its stored `client_min`. Every
/// reflow path (work area, titlebar band, margin, client minimum) goes through here, so the seam
/// bookkeeping (`snap_frame`) and the configured client rect come from one measurement.
///
/// A window with an exact `snap_tile` keeps that tile: it is rescaled from the work area it was laid
/// out in, so a tile-workspace arrangement survives a reflow. It falls back to the canonical target
/// when the client's minimum no longer fits the rescaled tile.
pub(super) fn relayout_snapped(window: &mut Managed, target: SnapTarget, work: Rect, margin: i32) {
    let area = api_rect(work);
    if let Some((from, tile)) = window.snap_tile {
        let tile = flamewm_window_core::tiling::rescale_tile(tile, from, area);
        let client =
            client_from_frame(apply_window_margin(tile, area, margin), window.band_drawn());
        if client.w >= window.client_min.0 && client.h >= window.client_min.1 {
            window.snap_tile = Some((area, tile));
            window.snap_frame = tile;
            window.rect = client;
            return;
        }
    }
    let (tile, client) = snapped_placement(
        target,
        work,
        window.restore,
        window.band_drawn(),
        margin,
        window.client_min,
    );
    window.snap_frame = tile;
    window.rect = client;
}

/// Client rect a saved placement lays out to in `work`. A snapped placement honours `client_min`,
/// the same minimum [`relayout_snapped`] uses, so a restore never lands below it.
pub(super) fn layout_rect(
    mode: Mode,
    saved_rect: Rect,
    floating_restore: Rect,
    work: Rect,
    titlebars: bool,
    margin: i32,
    client_min: (i32, i32),
) -> Rect {
    match mode {
        Mode::Normal | Mode::Fullscreen => saved_rect,
        Mode::Snapped(target) => {
            snapped_placement(
                target,
                work,
                floating_restore,
                titlebars,
                margin,
                client_min,
            )
            .1
        }
        Mode::Maximized => maximized_client(work, titlebars, margin),
    }
}

/// Bridges the model rectangle to the shared geometry type the window-core policy speaks.
pub(super) const fn api_rect(rect: Rect) -> flamewm_api::Rect {
    flamewm_api::Rect::new(rect.x, rect.y, rect.w, rect.h)
}

/// Titlebar button rectangle, right-aligned inside the frame: close, maximize, minimize.
pub fn button_rect(frame: Rect, button: Button) -> Rect {
    let slot = BUTTON_SIZE + BUTTON_GAP;
    let right = frame.x + frame.w - BUTTON_GAP;
    let x = match button {
        Button::Close => right - slot,
        Button::Maximize => right - 2 * slot,
        Button::Minimize => right - 3 * slot,
    };
    Rect::new(x, frame.y, BUTTON_SIZE, TITLEBAR_HEIGHT)
}

pub(super) fn button_at(frame: Rect, px: f64, py: f64) -> Option<Button> {
    [Button::Close, Button::Maximize, Button::Minimize]
        .into_iter()
        .find(|button| button_rect(frame, *button).contains(px, py))
}

/// Client rect inside a grip band along any edge starts a resize. The right and bottom bands are
/// only [`RESIZE_EDGE_RB`] deep, so client scrollbars keep their clicks.
pub(super) fn in_resize_grip(rect: Rect, grips: Grips, decorated: bool, px: f64, py: f64) -> bool {
    if !rect.contains(px, py) {
        return false;
    }
    let mut edge = ResizeEdge::at(rect, grips, px, py);
    // A decorated window resizes from the top of its titlebar only, never from the first rows of
    // the client area under the bar.
    if decorated {
        edge.top = false;
    }
    edge.any()
}

/// The frame plus the outside reach of the right and bottom handles.
pub(super) fn handle_reach(frame: Rect) -> Rect {
    Rect::new(
        frame.x,
        frame.y,
        frame.w + RESIZE_OUTSIDE,
        frame.h + RESIZE_OUTSIDE,
    )
}

/// Two-axis resize edges when `(px, py)` is in a corner square at a `frame` corner.
///
/// The square belongs to the frame, not the client: a decorated window's top corners are in the
/// titlebar band, outside the client rect [`in_resize_grip`] inspects. The close button starts at
/// the same frame corner, so only the square it shares with that handle resizes. Bottom corners
/// reach only [`RESIZE_EDGE_RB`] into the client, so the client's scrollbar arrows stay clickable.
pub fn corner_at(frame: Rect, grips: Grips, px: f64, py: f64) -> Option<ResizeEdge> {
    if !handle_reach(frame).contains(px, py) {
        return None;
    }
    corner_at_reached(frame, grips, px, py)
}

/// [`corner_at`] for a point the caller already proved lies inside [`handle_reach`].
pub(super) fn corner_at_reached(
    frame: Rect,
    grips: Grips,
    px: f64,
    py: f64,
) -> Option<ResizeEdge> {
    let grip = f64::from(grips.corner);
    let edge = f64::from(RESIZE_EDGE_RB);
    let bottom = py >= f64::from(frame.y + frame.h) - edge;
    let left = px < f64::from(frame.x) + grip;
    let right_depth = if bottom { edge } else { grip };
    let right = px >= f64::from(frame.x + frame.w) - right_depth;
    let top = py < f64::from(frame.y) + grip;
    ((left || right) && (top || bottom)).then_some(ResizeEdge {
        left,
        right,
        top,
        bottom,
    })
}

/// The frame's top handle: the first `grips.band` rows of the frame, which sit in the titlebar
/// band above the client rect. The rest of the titlebar drags. Same depth as the left handle.
pub(super) fn in_top_grip(frame: Rect, grips: Grips, px: f64, py: f64) -> bool {
    frame.contains(px, py) && py < f64::from(frame.y + grips.band)
}

/// Edges of a frame-less window's outside resize ring around `rect` that holds `(px, py)`.
/// `None` inside the client rect (the client owns it) and beyond the band depth.
pub(super) fn ring_edge_at(rect: Rect, grips: Grips, px: f64, py: f64) -> Option<ResizeEdge> {
    let ring = f64::from(grips.band);
    let (x0, y0) = (f64::from(rect.x), f64::from(rect.y));
    let (x1, y1) = (x0 + f64::from(rect.w), y0 + f64::from(rect.h));
    if px < x0 - ring || px >= x1 + ring || py < y0 - ring || py >= y1 + ring {
        return None;
    }
    let edge = ResizeEdge {
        left: px < x0,
        right: px >= x1,
        top: py < y0,
        bottom: py >= y1,
    };
    edge.any().then_some(edge)
}

/// Resize edges for a press on `frame`, whose client rect is `rect`: a frame corner square wins
/// over the client grip band, so a corner drag from the titlebar resizes both axes. The top
/// handle lives in the titlebar band, so it is read from the frame, not the client rect.
pub fn resize_edge_at(frame: Rect, rect: Rect, grips: Grips, px: f64, py: f64) -> ResizeEdge {
    if frame == rect
        && let Some(edge) = ring_edge_at(rect, grips, px, py)
    {
        return edge;
    }
    corner_at(frame, grips, px, py).unwrap_or_else(|| {
        let mut edge = ResizeEdge::at(rect, grips, px, py);
        // The band under a titlebar is not a top handle; only the titlebar's own top rows are.
        if frame.y < rect.y {
            edge.top = false;
        }
        edge.top |= in_top_grip(frame, grips, px, py);
        edge
    })
}

/// Edges a resize grab moves: `left`/`top` move the origin, `right`/`bottom` move the far side.
/// A corner sets two flags. X11 parity: edge handles and Ctrl+Super+right use the same edges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResizeEdge {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

/// Largest client-declared minimum honoured on one axis (far beyond any output).
const MAX_CLIENT_EXTENT: i32 = 1 << 15;

/// A client's resize grid, in client pixels: its `WM_NORMAL_HINTS` base and increment, and the
/// logical-to-client `scale`. A client draws whole steps of its grid, so a resize that keeps a
/// remainder leaves an undrawn strip at the edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResizeGrid {
    pub base: (i32, i32),
    pub inc: (i32, i32),
    pub scale: f64,
}

/// Floors one client-pixel extent onto the grid `base + k * inc`. An increment of 1 or less is no
/// grid; an extent at or below the base snaps to the base.
fn floor_to_grid(extent: i32, base: i32, inc: i32) -> i32 {
    if inc <= 1 {
        extent
    } else if extent <= base {
        base
    } else {
        base + (extent - base) / inc * inc
    }
}

impl ResizeEdge {
    /// Edges under `(px, py)` inside the grip band of `rect`; right and bottom bands are
    /// [`RESIZE_EDGE_RB`] deep and also reach outside the rect.
    pub fn at(rect: Rect, grips: Grips, px: f64, py: f64) -> Self {
        let grip = f64::from(grips.band);
        let edge = f64::from(RESIZE_EDGE_RB);
        Self {
            left: px < f64::from(rect.x) + grip,
            right: px >= f64::from(rect.x + rect.w) - edge,
            top: py < f64::from(rect.y) + grip,
            bottom: py >= f64::from(rect.y + rect.h) - edge,
        }
    }

    /// True when any edge or corner flag is set.
    pub fn any(self) -> bool {
        self.left || self.right || self.top || self.bottom
    }

    /// Quadrant of `rect` holding `(px, py)`: Ctrl+Super+right resizes the corner nearest the grab.
    pub fn quadrant(rect: Rect, px: f64, py: f64) -> Self {
        let left = px < f64::from(rect.x) + f64::from(rect.w) / 2.0;
        let top = py < f64::from(rect.y) + f64::from(rect.h) / 2.0;
        Self {
            left,
            right: !left,
            top,
            bottom: !top,
        }
    }

    /// Geometry after moving this edge by `(dx, dy)` from `start`, never below the minimum size.
    /// A left or top edge that hits the minimum stays on the opposite side (the origin follows).
    pub fn resized(self, start: Rect, dx: i32, dy: i32) -> Rect {
        let (mut x, mut y, mut w, mut h) = (start.x, start.y, start.w, start.h);
        if self.left {
            x = start.x + dx;
            w = start.w - dx;
        } else if self.right {
            w = start.w + dx;
        }
        if self.top {
            y = start.y + dy;
            h = start.h - dy;
        } else if self.bottom {
            h = start.h + dy;
        }
        if w < MIN_CLIENT_W {
            if self.left {
                x = start.x + start.w - MIN_CLIENT_W;
            }
            w = MIN_CLIENT_W;
        }
        if h < MIN_CLIENT_H {
            if self.top {
                y = start.y + start.h - MIN_CLIENT_H;
            }
            h = MIN_CLIENT_H;
        }
        Rect::new(x, y, w, h)
    }

    /// `rect` (from [`Self::resized`]) with each size floored onto the client's resize grid. The
    /// opposite edge stays put, as in [`Self::limited`]. The grid is in client pixels, so at a
    /// fractional scale the logical size is the nearest one whose client size is a whole step.
    pub fn snapped_to_grid(self, start: Rect, rect: Rect, grid: ResizeGrid) -> Rect {
        let axis = |logical: i32, base: i32, inc: i32| {
            let client = (f64::from(logical) * grid.scale).round() as i32;
            let snapped = floor_to_grid(client, base, inc);
            ((f64::from(snapped) / grid.scale).round() as i32).max(1)
        };
        let w = axis(rect.w, grid.base.0, grid.inc.0);
        let h = axis(rect.h, grid.base.1, grid.inc.1);
        let x = if self.left {
            start.x.saturating_add(start.w).saturating_sub(w)
        } else {
            rect.x
        };
        let y = if self.top {
            start.y.saturating_add(start.h).saturating_sub(h)
        } else {
            rect.y
        };
        Rect::new(x, y, w, h)
    }

    /// `rect` (from [`Self::resized`]) held inside the client's declared size limits. A limit of 0
    /// on an axis means unconstrained; the built-in minimum still applies, and it wins over a
    /// client maximum below it. A left or top edge keeps the opposite side fixed, as in `resized`.
    pub fn limited(self, start: Rect, rect: Rect, min: (i32, i32), max: (i32, i32)) -> Rect {
        let axis = |size: i32, lo: i32, hi: i32, floor: i32| {
            let capped = if hi > 0 { size.min(hi) } else { size };
            // A client minimum above any real screen would wrap the edge sums below.
            capped.max(lo.min(MAX_CLIENT_EXTENT).max(floor))
        };
        let w = axis(rect.w, min.0, max.0, MIN_CLIENT_W);
        let h = axis(rect.h, min.1, max.1, MIN_CLIENT_H);
        let x = if self.left {
            start.x.saturating_add(start.w).saturating_sub(w)
        } else {
            rect.x
        };
        let y = if self.top {
            start.y.saturating_add(start.h).saturating_sub(h)
        } else {
            rect.y
        };
        Rect::new(x, y, w, h)
    }
}

#[cfg(test)]
mod fit_vector_tests {
    use super::*;

    /// Same vector as the X11 `fit_restore_rect` pin: a 1300x900 origin slides back into 1280x800.
    #[test]
    fn clamp_into_output_matches_shared_window_core_vector() {
        let output = Rect::new(0, 0, 1280, 800);
        assert_eq!(
            clamp_into_output(Rect::new(1300, 900, 500, 400), output),
            Rect::new(780, 400, 500, 400)
        );
        assert_eq!(
            clamp_into_output(Rect::new(10, 10, 0, 0), output),
            Rect::new(10, 10, 0, 0)
        );
        // An output with no usable area leaves the rect unchanged.
        assert_eq!(
            clamp_into_output(Rect::new(5, 6, 7, 8), Rect::new(0, 0, 0, 0)),
            Rect::new(5, 6, 7, 8)
        );
    }
}
