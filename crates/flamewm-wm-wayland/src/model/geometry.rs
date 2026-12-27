use super::*;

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

/// Client rect for a snapped placement. Preview and commit both call this one conversion path.
pub(super) fn snapped_client(
    target: SnapTarget,
    work: Rect,
    floating_restore: Rect,
    titlebars: bool,
    margin: i32,
) -> Rect {
    let tile = snapped_frame(target, work, floating_restore);
    client_from_frame(apply_window_margin(tile, api_rect(work), margin), titlebars)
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

pub(super) fn layout_rect(
    mode: Mode,
    saved_rect: Rect,
    floating_restore: Rect,
    work: Rect,
    titlebars: bool,
    margin: i32,
) -> Rect {
    match mode {
        Mode::Normal | Mode::Fullscreen => saved_rect,
        Mode::Snapped(target) => snapped_client(target, work, floating_restore, titlebars, margin),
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
pub(super) fn in_resize_grip(rect: Rect, decorated: bool, px: f64, py: f64) -> bool {
    if !rect.contains(px, py) {
        return false;
    }
    let mut edge = ResizeEdge::at(rect, px, py);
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
pub fn corner_at(frame: Rect, px: f64, py: f64) -> Option<ResizeEdge> {
    if !handle_reach(frame).contains(px, py) {
        return None;
    }
    corner_at_reached(frame, px, py)
}

/// [`corner_at`] for a point the caller already proved lies inside [`handle_reach`].
pub(super) fn corner_at_reached(frame: Rect, px: f64, py: f64) -> Option<ResizeEdge> {
    let grip = f64::from(CORNER_GRIP);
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

/// The frame's top handle: the first `RESIZE_GRIP` rows of the frame, which sit in the titlebar
/// band above the client rect. The rest of the titlebar drags. Same depth as the left handle.
pub(super) fn in_top_grip(frame: Rect, px: f64, py: f64) -> bool {
    frame.contains(px, py) && py < f64::from(frame.y + RESIZE_GRIP)
}

/// Edges of a frame-less window's outside resize ring around `rect` that holds `(px, py)`.
/// `None` inside the client rect (the client owns it) and beyond [`FRAMELESS_RING`].
pub(super) fn ring_edge_at(rect: Rect, px: f64, py: f64) -> Option<ResizeEdge> {
    let ring = f64::from(FRAMELESS_RING);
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
/// A frame-less window (`frame == rect`) resizes only from its outside ring, never its content.
pub fn resize_edge_at(frame: Rect, rect: Rect, px: f64, py: f64) -> ResizeEdge {
    if frame == rect {
        return ring_edge_at(rect, px, py).unwrap_or(ResizeEdge {
            left: false,
            right: false,
            top: false,
            bottom: false,
        });
    }
    corner_at(frame, px, py).unwrap_or_else(|| {
        let mut edge = ResizeEdge::at(rect, px, py);
        // The band under a titlebar is not a top handle; only the titlebar's own top rows are.
        if frame.y < rect.y {
            edge.top = false;
        }
        edge.top |= in_top_grip(frame, px, py);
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

impl ResizeEdge {
    /// Edges under `(px, py)` inside the grip band of `rect`; right and bottom bands are
    /// [`RESIZE_EDGE_RB`] deep and also reach outside the rect.
    pub fn at(rect: Rect, px: f64, py: f64) -> Self {
        let grip = f64::from(RESIZE_GRIP);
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
