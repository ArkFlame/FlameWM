//! One shared popup transaction owner for the shell.
//!
//! Reusable orchestration over EXISTING mechanisms only: retained
//! `SurfaceRuntime` anchors/measure plus `flamewm-shell-core::popup`
//! placement math. No new native surface backend, no new placement
//! engine. Missing semantic nodes are hard errors; there is no
//! root-measure fallback and no `(0, 0)` fallback.

use crate::popup_role::PopupRole;
use crate::quick_controls::QuickControlKind;
use flamewm_api::{PanelEdge, Rect, Size};
use flamewm_shell_core::popup::{
    bounded_start_placement, fitted_start_placement, measured_popup_rect, PopupRefusal,
    StartPlacement,
};
use flamewm_ui_core::popover::{PopoverAlign, PopoverEdge};
use flamewm_ui_x11::{SurfaceHandle, SurfaceRuntime};

/// Shared shell popup gap (px) between a popup and its panel anchor.
pub(crate) const POPUP_GAP: i32 = 8;

/// Reusable popup open descriptor. Raw HTML ids, never `'#...'`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PopupSpec {
    pub role: PopupRole,
    pub node_id: &'static str,
    pub source_node_id: &'static str,
    pub alignment: PopoverAlign,
    pub helper_kind: Option<QuickControlKind>,
}

impl PopupSpec {
    #[must_use]
    pub const fn from_role(role: PopupRole, alignment: PopoverAlign) -> Self {
        Self {
            role,
            node_id: role.intrinsic_node_id(),
            source_node_id: role.source_node_id(),
            alignment,
            helper_kind: role.quick_control_kind(),
        }
    }
}

/// Narrow typed transaction errors. No stringly fallbacks at call sites.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PopupError {
    MissingSemanticNode(String),
    PendingLayout,
    NoSourceAnchor,
    OutOfWorkArea,
    InvalidSize(i32),
    GrabRefused,
    Surface(String),
}

impl std::fmt::Display for PopupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingSemanticNode(id) => {
                write!(f, "missing semantic node '{id}'")
            }
            Self::PendingLayout => write!(f, "popup layout pending measurement"),
            Self::NoSourceAnchor => write!(f, "popup anchor pending resolution"),
            Self::OutOfWorkArea => write!(f, "popup placement outside work area"),
            Self::InvalidSize(value) => write!(f, "invalid popup size {value}"),
            Self::GrabRefused => write!(f, "popup pointer grab refused"),
            Self::Surface(message) => write!(f, "{message}"),
        }
    }
}

impl From<PopupRefusal> for PopupError {
    fn from(refusal: PopupRefusal) -> Self {
        match refusal {
            PopupRefusal::PendingLayout => Self::PendingLayout,
            PopupRefusal::PendingAnchor => Self::NoSourceAnchor,
            PopupRefusal::PointerGrabRefused => Self::GrabRefused,
        }
    }
}

/// Pure anchor gate: `None` or degenerate rects refuse, never `(0, 0)`.
pub fn resolve_anchor(anchor: Option<Rect>) -> Result<Rect, PopupError> {
    let anchor = anchor.ok_or(PopupError::NoSourceAnchor)?;
    if anchor.width <= 0 || anchor.height <= 0 {
        return Err(PopupError::NoSourceAnchor);
    }
    Ok(anchor)
}

/// Pure intrinsic gate: `None` or degenerate sizes refuse measurement.
pub fn measure_intrinsic(size: Option<Size>) -> Result<Size, PopupError> {
    let size = size.ok_or(PopupError::PendingLayout)?;
    if size.width <= 0 || size.height <= 0 {
        return Err(PopupError::PendingLayout);
    }
    Ok(size)
}

/// Pure fit: aligned placement clamped to `work_area` via the existing
/// `measured_popup_rect` engine. Refuses instead of falling back.
pub fn fit_popup(
    anchor: Rect,
    intrinsic: Size,
    edge: PopoverEdge,
    align: PopoverAlign,
    work_area: Rect,
    gap: i32,
) -> Result<Rect, PopupError> {
    let anchor = resolve_anchor(Some(anchor))?;
    let size = measure_intrinsic(Some(intrinsic))?;
    let rect = measured_popup_rect(Some(anchor), Some(size), edge, align, work_area, gap)?;
    if rect.width <= 0 || rect.height <= 0 {
        return Err(PopupError::PendingLayout);
    }
    if rect.x < work_area.x
        || rect.y < work_area.y
        || rect.right() > work_area.right()
        || rect.bottom() > work_area.bottom()
    {
        return Err(PopupError::OutOfWorkArea);
    }
    Ok(rect)
}

/// Pure Start fit via the existing `fitted_start_placement` engine.
///
/// A12-2: the placement result is returned whole, so `content_was_capped` is no
/// longer discarded. When the fitted engine refuses because the work area
/// leaves no room for the gap (a 320x240 or 520x420 work area does), the
/// bounded fallback keeps Start on output instead of leaving it unmapped.
pub fn fit_start(
    anchor: Rect,
    intrinsic: Size,
    panel_edge: PanelEdge,
    work_area: Rect,
    gap: i32,
) -> Result<StartPlacement, PopupError> {
    let anchor = resolve_anchor(Some(anchor))?;
    let size = measure_intrinsic(Some(intrinsic))?;
    match fitted_start_placement(anchor, size, panel_edge, work_area, gap) {
        Ok(placement) => Ok(placement),
        Err(PopupRefusal::PendingLayout) => Ok(bounded_start_placement(
            anchor, size, panel_edge, work_area, gap,
        )),
        Err(refusal) => Err(refusal.into()),
    }
}

/// A12-2: one-line report when the Start placement had to shrink below the
/// measured intrinsic. Logged only (no new state owner), so the open path can
/// stay a pure rect transaction.
pub fn report_start_placement(placement: StartPlacement) {
    if placement.content_was_capped {
        flamewm_api::diag_eprintln!(
            "flamewm-shell: start popup capped to {}x{} at ({}, {}); work area limited the real intrinsic",
            placement.rect.width,
            placement.rect.height,
            placement.rect.x,
            placement.rect.y
        );
    }
}

/// Logical (desktop-layout) anchor for a raw panel source node id. The node rect is root-space
/// X pixels; `retained_source_rect` converts it by the device scale, the same space as the work
/// area. Hard `NoSourceAnchor` when no retained layout exists.
pub fn resolve_source_rect(
    runtime: &SurfaceRuntime,
    panel: SurfaceHandle,
    source_id: &str,
) -> Result<Rect, PopupError> {
    crate::runtime::retained_source_rect(runtime, panel, source_id)
        .ok_or(PopupError::NoSourceAnchor)
}

/// Existing `SurfaceRuntime` node measure under a work-area device
/// constraint. Missing semantic nodes map to `MissingSemanticNode`
/// (hard error, no root fallback); other failures are `PendingLayout`.
pub fn measure_node(
    runtime: &mut SurfaceRuntime,
    popup: SurfaceHandle,
    node_id: &str,
    work_area: Rect,
) -> Result<Size, PopupError> {
    // The document lays out in device pixels (css x ui x device, issue #501), while the work area and
    // the popup size are logical. The constraint goes in as device pixels and the result comes back
    // as logical, so a popup is sized once by the device scale, not twice.
    let device = flamewm_ui_x11::device_scale() as f32;
    let max_w = work_area.width.max(1) as f32 * device;
    let max_h = work_area.height.max(1) as f32 * device;
    let measured = runtime
        .measure_node_outer_intrinsic_device_size_by_id(popup, node_id, max_w, max_h)
        .map_err(|error| {
            let message = format!("{error:?}");
            if message.contains("missing semantic node") {
                PopupError::MissingSemanticNode(node_id.to_owned())
            } else {
                PopupError::PendingLayout
            }
        })?;
    enclosing_logical_size((measured.0 / device, measured.1 / device))
}

fn enclosing_logical_size(measured: (f32, f32)) -> Result<Size, PopupError> {
    if !measured.0.is_finite() || !measured.1.is_finite() {
        return Err(PopupError::PendingLayout);
    }
    // The native surface must contain the full measured extent, including partial edge pixels.
    Ok(Size::new(
        measured.0.ceil().max(1.0) as i32,
        measured.1.ceil().max(1.0) as i32,
    ))
}

fn usage_measure_area(anchor: Rect, work_area: Rect, edge: PopoverEdge, gap: i32) -> Rect {
    let available = match edge {
        PopoverEdge::Above => anchor.y - gap - work_area.y,
        PopoverEdge::Below => work_area.bottom() - anchor.bottom() - gap,
        PopoverEdge::Left => anchor.x - gap - work_area.x,
        PopoverEdge::Right => work_area.right() - anchor.right() - gap,
    };
    let mut area = work_area;
    if available > 0 {
        match edge {
            PopoverEdge::Above | PopoverEdge::Below => area.height = area.height.min(available),
            PopoverEdge::Left | PopoverEdge::Right => area.width = area.width.min(available),
        }
    }
    area
}

/// Measure and apply anchored geometry without changing mapping or grabs.
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_popup(
    runtime: &mut SurfaceRuntime,
    panel: SurfaceHandle,
    popup: SurfaceHandle,
    spec: PopupSpec,
    work_area: Rect,
    edge: PopoverEdge,
    panel_edge: PanelEdge,
    gap: i32,
) -> Result<Rect, PopupError> {
    let anchor = resolve_source_rect(runtime, panel, spec.source_node_id)?;
    let limits = if spec.role == PopupRole::Usage {
        usage_measure_area(anchor, work_area, edge, gap)
    } else {
        work_area
    };
    let intrinsic = measure_node(runtime, popup, spec.node_id, limits)?;
    let rect = if spec.role == PopupRole::Start {
        let placement = fit_start(anchor, intrinsic, panel_edge, work_area, gap)?;
        // A12-2: consume the capped flag instead of discarding it.
        report_start_placement(placement);
        placement.rect
    } else {
        fit_popup(anchor, intrinsic, edge, spec.alignment, work_area, gap)?
    };
    let width = u32::try_from(rect.width).map_err(|_| PopupError::InvalidSize(rect.width))?;
    let height = u32::try_from(rect.height).map_err(|_| PopupError::InvalidSize(rect.height))?;
    runtime
        .move_resize(popup, rect.x, rect.y, width, height)
        .map_err(|error| PopupError::Surface(format!("{error:?}")))?;
    Ok(rect)
}

/// Prepare geometry, present the popup, and take the pointer grab.
#[allow(clippy::too_many_arguments)]
pub fn open_popup(
    runtime: &mut SurfaceRuntime,
    panel: SurfaceHandle,
    popup: SurfaceHandle,
    spec: PopupSpec,
    work_area: Rect,
    edge: PopoverEdge,
    panel_edge: PanelEdge,
    gap: i32,
) -> Result<Rect, PopupError> {
    let rect = prepare_popup(
        runtime, panel, popup, spec, work_area, edge, panel_edge, gap,
    )?;
    // Reopen must paint every pixel: a popup closed through `hide` can keep a same-size retained
    // backbuffer (the close releases only an oversized one), and the document is clean, so `show`
    // would map the stale frame.
    runtime
        .mark_full(popup)
        .map_err(|error| PopupError::Surface(format!("{error:?}")))?;
    runtime
        .show(popup)
        .map_err(|error| PopupError::Surface(format!("{error:?}")))?;
    if runtime.grab_pointer(popup).is_err() {
        // Callers record the popup as open only on success, so a mapped popup with a refused
        // grab would be orphaned: unmap it at once and report the refusal.
        let _ = runtime.hide_now(popup);
        return Err(PopupError::GrabRefused);
    }
    Ok(rect)
}

/// Reports whether a configured slide animates the close. Informational only: `close_popup`
/// always closes through `hide`, which unmaps at once when no slide is configured.
#[must_use]
pub const fn dismiss_animates(slide_configured: bool) -> bool {
    slide_configured
}

/// Shared close transaction. Always through `hide`: a configured slide slides out, and without one
/// `hide` unmaps at once while running the full close cleanup (backdrop clear, backbuffer shrink,
/// live composition forget) that `close_surface` skips and that leaves a ghost on reopen.
pub fn close_popup(runtime: &mut SurfaceRuntime, popup: SurfaceHandle) -> Result<(), PopupError> {
    runtime
        .hide(popup)
        .map_err(|error| PopupError::Surface(format!("{error:?}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_shell_core::popup::START_ACTION_ROW_HEIGHT;

    #[test]
    fn popup_size_encloses_fractional_extents() {
        for (scale, width, height) in [(1.0, 255, 253), (1.25, 319, 317), (1.5, 383, 380)] {
            assert_eq!(
                enclosing_logical_size((255.0 * scale, 253.0 * scale)),
                Ok(Size::new(width, height)),
                "scale {scale}",
            );
        }
        assert_eq!(enclosing_logical_size((0.0, 0.5)), Ok(Size::new(1, 1)));
        for measured in [(f32::NAN, 1.0), (1.0, f32::INFINITY)] {
            assert_eq!(
                enclosing_logical_size(measured),
                Err(PopupError::PendingLayout)
            );
        }
    }

    #[test]
    fn usage_projection_grows_caps_scroll_and_shrinks_on_its_output() {
        use flamewm_usage::{ProviderSnapshot, ProviderState, UsageProvider};

        let mut document = flamewm_ui_x11::decode_document(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/flamewm-usage.rwr"
        )))
        .unwrap();
        let providers = UsageProvider::ALL.map(|provider| ProviderSnapshot {
            provider,
            state: ProviderState::Failed("Fixture"),
            updated_at: None,
        });
        let work_area = Rect::new(-800, 40, 800, 160);
        let bottom_anchor = Rect::new(-40, work_area.bottom(), 30, 30);
        let top_anchor = Rect::new(-40, work_area.y - 30, 30, 30);
        let limits = usage_measure_area(bottom_anchor, work_area, PopoverEdge::Above, POPUP_GAP);
        assert_eq!(
            usage_measure_area(top_anchor, work_area, PopoverEdge::Below, POPUP_GAP),
            limits
        );
        let node = PopupRole::Usage.intrinsic_node_id();

        for scale in [1.0, 1.25, 1.5] {
            let viewport = (limits.width as f32 / scale, limits.height as f32 / scale);
            let [short, tall, short_again] = [0, providers.len(), 0].map(|count| {
                crate::projection::project_usage(&mut document, &providers[..count], 0).unwrap();
                let (_, _, width, height) = document.layout_box_by_id(node, viewport).unwrap();
                let size = Size::new(
                    (width * scale).ceil() as i32,
                    (height * scale).ceil() as i32,
                );
                let bottom = fit_popup(
                    bottom_anchor,
                    size,
                    PopoverEdge::Above,
                    PopoverAlign::End,
                    work_area,
                    POPUP_GAP,
                )
                .unwrap();
                let top = fit_popup(
                    top_anchor,
                    size,
                    PopoverEdge::Below,
                    PopoverAlign::End,
                    work_area,
                    POPUP_GAP,
                )
                .unwrap();
                assert_eq!(bottom.bottom(), bottom_anchor.y - POPUP_GAP);
                assert_eq!(top.y, top_anchor.bottom() + POPUP_GAP);
                assert_eq!(bottom.right(), bottom_anchor.right());
                assert_eq!(top.right(), top_anchor.right());
                assert_eq!(top.height, bottom.height);
                bottom.height
            });
            assert!(short < tall);
            assert_eq!(tall, limits.height);
            assert_eq!(short, short_again);
        }
        assert!(!document.has_node("usage-close"));
        crate::projection::project_usage(&mut document, &providers, 0).unwrap();
        let (document, ..) = document.into_parts();
        let index = document.node_by_id(node).unwrap();
        for (height, scrolls) in [(400.0, false), (152.0, true)] {
            let layout = document.cached_layout((300.0, height));
            assert_eq!(
                layout.content_extent(index).height > layout.boxes[index as usize].rect.height,
                scrolls
            );
        }
    }

    #[test]
    fn dismiss_animates_only_when_a_slide_is_configured() {
        assert!(
            dismiss_animates(true),
            "configured slide must slide out via hide"
        );
        assert!(
            !dismiss_animates(false),
            "animation off must keep the immediate unmap"
        );
    }

    // REGRESSION (A12-2): a 320x240 or 520x420 work area is smaller than a
    // large Start intrinsic (550x420), so `content_was_capped` must reach the
    // caller instead of being discarded, and the surface must stay on output
    // with the bottom-pinned action row reachable.
    #[test]
    fn fit_start_reports_the_capped_flag_at_small_work_areas() {
        for (w, h) in [(320, 240), (520, 420)] {
            let area = Rect::new(0, 0, w, h);
            let anchor = Rect::new(0, h, 43, 44);
            let placement = fit_start(
                anchor,
                Size::new(550, 420),
                PanelEdge::Bottom,
                area,
                POPUP_GAP,
            )
            .expect("small work area must still place Start");
            assert!(placement.content_was_capped, "{w}x{h}");
            assert_eq!(placement.rect.bottom(), h - POPUP_GAP, "{w}x{h}");
            assert!(
                placement.rect.x >= area.x && placement.rect.right() <= area.right(),
                "{w}x{h}: {:?} must stay on output",
                placement.rect
            );
            assert!(
                placement.rect.y >= area.y && placement.rect.bottom() <= area.bottom(),
                "{w}x{h}: {:?} must stay inside the work area",
                placement.rect
            );
            assert!(
                placement.rect.height >= START_ACTION_ROW_HEIGHT.min(h),
                "{w}x{h}: action row unreachable in {:?}",
                placement.rect
            );
        }
    }

    // Second monitor at a nonzero logical origin, with the XWayland device scale either uniform
    // (device == ui) or 1.0 when the monitor scales differ. Panel nodes and pointers arrive in X
    // pixels; the anchor, the pointer and the work area must all reach the placement math in
    // logical space, or the popup lands offset from the click.
    #[test]
    fn secondary_monitor_anchor_pointer_and_menus_are_logical_at_each_scale() {
        use crate::runtime::{device_rect_to_logical, surface_root_point_at};
        // (device scale, secondary UI scale)
        for (device, ui) in [
            (1.0_f32, 1.0_f32),
            (1.25, 1.25),
            (1.5, 1.5),
            (1.0, 1.25),
            (1.0, 1.5),
        ] {
            let output = Rect::new(1920, 0, 1280, 1024);
            let panel_geometry = Rect::new(1920, 980, 1280, 44);
            let work_area = flamewm_shell_core::popup::work_area_for_panel(
                output,
                panel_geometry,
                PanelEdge::Bottom,
            );
            assert_eq!(work_area, Rect::new(1920, 0, 1280, 980), "device {device}");

            // A status node 60 x 44 css px at the bar's top-left: logical size scales by UI only, and
            // the retained X-pixel rect is that logical rect times the device scale.
            let node_logical = (1920.0 + 1000.0, 980.0, 60.0 * ui, 44.0 * ui);
            let node_device = (
                node_logical.0 * device,
                node_logical.1 * device,
                node_logical.2 * device,
                node_logical.3 * device,
            );
            let anchor = device_rect_to_logical(node_device, device);
            assert_eq!(
                anchor,
                Rect::new(
                    node_logical.0 as i32,
                    node_logical.1 as i32,
                    node_logical.2 as i32,
                    node_logical.3 as i32,
                ),
                "device {device} ui {ui}"
            );

            // A popup of 200 x 300 logical px above the anchor, aligned to its end.
            let popup = fit_popup(
                anchor,
                Size::new(200, 300),
                PopoverEdge::Above,
                PopoverAlign::End,
                work_area,
                POPUP_GAP,
            )
            .unwrap_or_else(|error| panic!("device {device} ui {ui}: {error:?}"));
            assert_eq!(popup.bottom(), anchor.y - POPUP_GAP, "device {device}");
            assert_eq!(popup.right(), anchor.right(), "device {device}");
            assert!(popup.x >= work_area.x && popup.right() <= work_area.right());

            // A pointer at device-local (80, 40) inside the secondary panel. The event position
            // arrives divided by the UI scale; the surface origin is the panel's X-pixel origin.
            let origin_device = (1920.0 * device, 980.0 * device);
            let local = (80.0 / ui, 40.0 / ui);
            let pointer = surface_root_point_at(origin_device, local, ui, device);
            let expected = (
                (1920.0 + 80.0 / device).round() as i32,
                (980.0 + 40.0 / device).round() as i32,
            );
            assert_eq!((pointer.x, pointer.y), expected, "device {device} ui {ui}");

            // The context menu stays inside the work area and contains the pointer's logical point.
            let size = Size::new(308, 180);
            let menu = flamewm_shell_core::popup::context_menu_rect(work_area, Some(pointer), size);
            assert!(menu.x >= work_area.x && menu.right() <= work_area.right());
            assert!(menu.y >= work_area.y && menu.bottom() <= work_area.bottom());
        }
    }

    // REGRESSION (A12-2): no room for the gap used to refuse (PendingLayout)
    // and leave Start unmapped. The bounded fallback keeps it on output.
    #[test]
    fn fit_start_falls_back_at_small_work_areas_with_no_gap_room() {
        for (w, h) in [(320, 240), (520, 420)] {
            let area = Rect::new(0, 0, w, h);
            let anchor = Rect::new(0, area.y, 43, 44);
            let placement = fit_start(
                anchor,
                Size::new(550, 420),
                PanelEdge::Bottom,
                area,
                POPUP_GAP,
            )
            .expect("bounded fallback must not refuse");
            assert!(placement.content_was_capped, "{w}x{h}");
            assert!(
                placement.rect.x >= area.x && placement.rect.right() <= area.right(),
                "{w}x{h}: {:?} must stay on output",
                placement.rect
            );
            assert!(
                placement.rect.y >= area.y && placement.rect.bottom() <= area.bottom(),
                "{w}x{h}: {:?} must stay inside the work area",
                placement.rect
            );
            assert!(
                placement.rect.height >= START_ACTION_ROW_HEIGHT.min(h),
                "{w}x{h}: action row unreachable in {:?}",
                placement.rect
            );
        }
    }
}
