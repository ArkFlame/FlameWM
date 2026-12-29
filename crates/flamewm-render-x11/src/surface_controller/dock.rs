use super::*;
use crate::panel_band::{band_rect, bounding_spans, entry_rects, input_spans};

pub(super) struct SurfaceInstance {
    pub(super) app: X11App,
    pub(super) document: RuntimeDocument,
    pub(super) role: SurfaceRole,
    pub(super) input: SurfaceInputMode,
    /// Retained native window origin (root-space device pixels). Set at
    /// create, updated by move_resize; never recomputed from layout.
    pub(super) origin: (i32, i32),
    /// Opt-in presentation for the next show/hide; `None` is the immediate path.
    pub(super) slide: Option<SlideConfig>,
    /// Whether the window is mapped from the controller's point of view (slide bookkeeping).
    pub(super) shown: bool,
    /// Native origin last written by slide motion; skips a repeat move to the same pixel.
    pub(super) slide_drawn: Option<(i32, i32)>,
    /// Fade or Magic Lamp transition in flight, with the transition that drives its progress.
    /// The real window stays unmapped while it runs.
    pub(super) overlay: Option<(PopupTransition, WarpOverlay)>,
    /// A pointer grab requested while the real window is still unmapped behind an opening
    /// overlay: taken when the flight lands so the popup is mapped before it takes focus.
    pub(super) grab_pending: bool,
    /// Root edge this dock reserves (floating docks touch no edge). `None` infers from the rect.
    pub(super) dock_edge: Option<DockEdge>,
    /// Bar thickness (window px) on `dock_edge`; `None` reserves the whole window rect.
    pub(super) dock_bar: Option<u32>,
    /// Corner radius (window px) last published by `set_dock_frame`; zero means rectangular.
    pub(super) dock_radius: u32,
    /// `(opacity, blur)` percents for the desktop-layer backdrop installed before each first map.
    pub(super) popup_backdrop: Option<(u8, u8)>,
}

/// Pure mask decision for a dock window: keep the current shape, round it to `radius`, or
/// reset it to the full rectangle after floating. `prev_radius` is the radius last published.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DockMask {
    Keep,
    Round(u32),
    Reset,
}

pub(crate) fn dock_mask_plan(prev_radius: u32, radius: u32) -> DockMask {
    match (prev_radius, radius) {
        (_, r) if r > 0 => DockMask::Round(r),
        (p, 0) if p > 0 => DockMask::Reset,
        _ => DockMask::Keep,
    }
}

/// Mask decision for a dock whose window rect changed. A previous shape was applied against the
/// old size, so it must be refreshed even when the radius did not change: `Reset` publishes the
/// full rectangle for a classic dock (dropping a stale floating mask that would clip a bar grown
/// to the screen edge), and `Round` re-rounds a floating one at the new size.
pub(crate) fn dock_resize_mask_plan(radius: u32) -> DockMask {
    if radius > 0 {
        DockMask::Round(radius)
    } else {
        DockMask::Reset
    }
}

/// Applies the dock corner mask for `instance` at window size `w` x `h`. `Keep` with a zero
/// radius is a no-op; a classic dock only touches XShape when a resize has to drop a stale mask
/// (`Reset`), which publishes the full rectangle at the new size.
pub(super) fn apply_dock_mask(instance: &SurfaceInstance, w: u32, h: u32, mask: DockMask) {
    if let Some((edge, thickness)) = instance.app.dock_band {
        // A floating taskbar is shaped by its band even when the radius is zero: the strip must
        // be clipped on every resize, not only when the radius changes.
        let radius = match mask {
            DockMask::Keep => instance.dock_radius,
            DockMask::Round(radius) => radius,
            DockMask::Reset => 0,
        };
        apply_panel_shape(instance, edge, thickness, w, h, radius);
        return;
    }
    let radius = match mask {
        DockMask::Keep if instance.dock_radius == 0 => return,
        DockMask::Keep => instance.dock_radius,
        DockMask::Round(radius) => radius,
        DockMask::Reset => 0,
    };
    let spans = crate::xshape::rounded_mask_spans(w, h, radius);
    if let Some(bridge) = instance.app.xshape.as_ref()
        && let Err(error) = unsafe { bridge.apply_rounded_mask(instance.app.window, &spans) }
    {
        eprintln!("FLAMEWM_DOCK_SHAPE degraded reason={error}");
    }
}

/// Shapes a floating taskbar window: the bounding shape is the rounded bar band, and the input
/// shape is the band plus every actionable entry column extended through the strip. Window px.
fn apply_panel_shape(
    instance: &SurfaceInstance,
    edge: DockEdge,
    thickness: u32,
    w: u32,
    h: u32,
    radius: u32,
) {
    let Some(bridge) = instance.app.xshape.as_ref() else {
        return;
    };
    let band = band_rect(edge, w, h, thickness);
    publish_dock_band(&instance.app, instance.shown, Some(band));
    let bounding = bounding_spans(band, radius, crate::xshape::rounded_mask_spans);
    let entries = entry_rects(instance.app.layout.as_ref(), &instance.document);
    let input = input_spans(edge, w, h, band, &entries);
    if let Err(error) = unsafe { bridge.apply_rounded_mask(instance.app.window, &bounding) } {
        eprintln!("FLAMEWM_DOCK_SHAPE degraded reason={error}");
    }
    if let Err(error) = unsafe { bridge.apply_input_mask(instance.app.window, &input) } {
        eprintln!("FLAMEWM_DOCK_INPUT degraded reason={error}");
    }
    // This is a separate writer of the input shape: invalidate the skip latch.
    instance.app.input_applied.set(None);
}

/// Input spans covering the whole `w` x `h` window: the input shape of a window that is no longer
/// a floating panel.
fn full_window_input_spans(w: u32, h: u32) -> Vec<(u32, u32, u32)> {
    (0..h).map(|row| (row, 0, w)).collect()
}

/// Publishes the floating taskbar band (window px `x, y, w, h`) as `_FLAMEWM_DOCK_BAND`. The Wayland
/// compositor clips the dock surface and its backdrop to this rect: an XShape bounding mask does not
/// reach its output. `None` removes the property, which restores a whole-window dock.
///
/// The last value sent is retained in `dock_band_published` and an identical band sends no request:
/// a corner-radius or resize change that leaves the bar rect alone is free. The latch is trusted
/// and recorded only while `mapped`, so the first publish after an unmap/remap always sends; a
/// deletion or a failed request clears it too. No other process writes this property (the WM only
/// reads it), so the client's own last value is authoritative while mapped.
pub(super) fn publish_dock_band(
    app: &crate::app::X11App,
    mapped: bool,
    band: Option<(u32, u32, u32, u32)>,
) {
    if mapped
        && let Some(value) = band
        && app.dock_band_published.get() == Some(value)
    {
        return;
    }
    let atom = crate::app::intern_cached(app.display, "_FLAMEWM_DOCK_BAND", false);
    // SAFETY: the value buffer holds four 32-bit units, matching format 32 with four items.
    unsafe {
        match band {
            None => {
                let status = crate::xlib::XDeleteProperty(app.display, app.window, atom);
                app.dock_band_published.set(None);
                if status == 0 {
                    crate::xlib::mark_x_error_seen();
                }
            }
            Some((x, y, w, h)) => {
                let value: [std::os::raw::c_long; 4] = [
                    x as std::os::raw::c_long,
                    y as std::os::raw::c_long,
                    w as std::os::raw::c_long,
                    h as std::os::raw::c_long,
                ];
                let status = XChangeProperty(
                    app.display,
                    app.window,
                    atom,
                    XA_CARDINAL,
                    32,
                    PROP_MODE_REPLACE,
                    value.as_ptr().cast(),
                    4,
                );
                if status == 0 {
                    crate::xlib::mark_x_error_seen();
                    app.dock_band_published.set(None);
                } else if mapped {
                    app.dock_band_published.set(Some((x, y, w, h)));
                } else {
                    // An unmapped window is never trusted: the next publish after the remap
                    // must send unconditionally.
                    app.dock_band_published.set(None);
                }
            }
        }
    }
}

/// Publishes the stadium corner radius (device px) as `_FLAMEWM_DOCK_CORNER_RADIUS` on the window.
/// The compositor clips the pill with it: an XShape mask does not reach the composited output, and
/// the client's XRGB buffer has no alpha for the corners.
pub(super) fn publish_dock_corner_radius(display: *mut Display, window: Window, radius: u32) {
    let atom = crate::app::intern_cached(display, "_FLAMEWM_DOCK_CORNER_RADIUS", false);
    // SAFETY: the buffer holds one 32-bit property unit, matching format 32 (c_long items).
    unsafe {
        let value: [std::os::raw::c_long; 1] = [radius as std::os::raw::c_long];
        XChangeProperty(
            display,
            window,
            atom,
            XA_CARDINAL,
            32,
            PROP_MODE_REPLACE,
            value.as_ptr().cast(),
            1,
        );
    }
}

impl SurfaceController {
    /// Publishes the dock frame: `Some(edge)` reserves that root edge and clips the window to
    /// `corner_radius` (window px). `bar` is the bar thickness on that edge (window px); `None`
    /// reserves the whole window rect. `None` edge is classic: legacy strut inference and a full
    /// rectangle mask, restored only if this surface was previously floating.
    pub fn set_dock_frame(
        &mut self,
        id: SurfaceId,
        edge: Option<DockEdge>,
        corner_radius: u32,
        bar: Option<u32>,
    ) -> Result<(), String> {
        let (display, screen) = (self.display, self.screen);
        let instance = self.instance_mut(id)?;
        if instance.role != SurfaceRole::Dock {
            return Err("set_dock_frame requires a dock surface".to_string());
        }
        if instance.dock_edge == edge
            && instance.dock_radius == corner_radius
            && instance.dock_bar == bar
        {
            return Ok(());
        }
        // The strut is published in device pixels, like the window size and the bar thickness, and the
        // WM divides it by the XWayland client scale. Root and origin must be device too: the logical
        // `root_geometry()` with a device-sized window under-reserved every bar by the scale factor.
        // Read only when the frame changes: an unchanged call costs no server round trip.
        let (root_w, root_h) = crate::app::display_extent(display, screen);
        let mask = dock_mask_plan(instance.dock_radius, corner_radius);
        instance.dock_edge = edge;
        instance.dock_bar = bar;
        instance.dock_radius = corner_radius;
        instance.app.dock_corner_radius = corner_radius;
        publish_dock_corner_radius(display, instance.app.window, corner_radius);
        let (x, y) = instance.origin;
        let (x, y) = (crate::device_scale::to_x(x), crate::device_scale::to_x(y));
        let (w, h) = (instance.app.width, instance.app.height);
        crate::app::apply_dock_strut(
            instance.app.display,
            instance.app.window,
            root_w,
            root_h,
            edge,
            bar,
            x,
            y,
            w,
            h,
        );
        apply_dock_mask(instance, w, h, mask);
        unsafe { XFlush(display) };
        Ok(())
    }

    /// Root rect (x, y, width, height) of the dock panel: this controller's own Dock surface,
    /// else the rect published by `set_external_dock`.
    pub(super) fn dock_rect(&self) -> Option<(i32, i32, u32, u32)> {
        let local = self
            .surfaces
            .values()
            .find(|instance| instance.role == SurfaceRole::Dock)
            .map(|instance| {
                (
                    super::pump::x_origin(instance.origin).0,
                    super::pump::x_origin(instance.origin).1,
                    instance.app.width,
                    instance.app.height,
                )
            });
        resolve_dock(local, self.external_dock)
    }

    /// Publishes the root rect of a dock owned by another process (`None` clears it). Only
    /// consulted when no local Dock surface exists, as in quick-control helpers.
    pub fn set_external_dock(&mut self, rect: Option<(i32, i32, u32, u32)>) {
        self.external_dock = rect;
    }

    /// Publishes the floating taskbar band on a dock window: `Some((edge, thickness))` shapes the
    /// window to its bar and routes strip pointers to the entries under it (window px). `None`
    /// restores the whole-window shape.
    pub fn set_panel_band(
        &mut self,
        id: SurfaceId,
        band: Option<(DockEdge, u32)>,
    ) -> Result<(), String> {
        let display = self.display;
        let instance = self.instance_mut(id)?;
        if instance.role != SurfaceRole::Dock {
            return Err("set_panel_band requires a dock surface".to_string());
        }
        if instance.app.dock_band == band {
            return Ok(());
        }
        let was_banded = instance.app.dock_band.is_some();
        instance.app.dock_band = band;
        let (w, h) = (instance.app.width, instance.app.height);
        if band.is_some() {
            let mask = dock_resize_mask_plan(instance.dock_radius);
            apply_dock_mask(instance, w, h, mask);
        } else if was_banded {
            // Back to a whole-window panel: restore the full input region, then the full bounds.
            publish_dock_band(&instance.app, instance.shown, None);
            if let Some(bridge) = instance.app.xshape.as_ref() {
                let spans = full_window_input_spans(w, h);
                if let Err(error) = unsafe { bridge.apply_input_mask(instance.app.window, &spans) }
                {
                    eprintln!("FLAMEWM_DOCK_INPUT degraded reason={error}");
                }
            }
            // This is a separate writer of the input shape: invalidate the skip latch.
            instance.app.input_applied.set(None);
            apply_dock_mask(instance, w, h, dock_resize_mask_plan(instance.dock_radius));
        }
        unsafe { XFlush(display) };
        Ok(())
    }
}

/// Dock rect for slide clipping: a local Dock surface wins over a published one.
pub(super) fn resolve_dock(
    local: Option<(i32, i32, u32, u32)>,
    external: Option<(i32, i32, u32, u32)>,
) -> Option<(i32, i32, u32, u32)> {
    local.or(external)
}

#[cfg(test)]
mod dock_corner_tests {
    use crate::xshape::rounded_mask_spans;

    /// A pixel is in the mask when some span of its row covers its column.
    fn covered(spans: &[(u32, u32, u32)], x: u32, y: u32) -> bool {
        spans
            .iter()
            .any(|&(row, start, end)| row == y && x >= start && x < end)
    }

    #[test]
    fn rounded_dock_pill_leaves_corner_pixels_outside_the_radius_empty() {
        let (w, h, r) = (40, 20, 10);
        let spans = rounded_mask_spans(w, h, r);
        for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
            assert!(!covered(&spans, x, y), "corner ({x},{y}) must be clipped");
        }
        for (x, y) in [
            (w / 2, 0),
            (0, h / 2),
            (w - 1, h / 2),
            (w / 2, h - 1),
            (w / 2, h / 2),
        ] {
            assert!(covered(&spans, x, y), "edge/centre ({x},{y}) must stay");
        }
    }
}
