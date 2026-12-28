//! Lock surface construction: overlay configs, shown-and-raised surfaces and per-surface background updates.

use super::*;

/// Config of the full-screen overlay surface shared by the lock and its previews.
/// The saved UI scale, read once per lock (issue #501). Surfaces are created at logical rects, and
/// their documents lay out in css pixels (logical / ui) that rasterise at ui x device.
pub(super) fn lock_ui_scale() -> f32 {
    static UI_SCALE: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *UI_SCALE.get_or_init(crate::session::output_ui_scale)
}

/// The UI scale a lock surface at `rect` lays out at: the saved scale of the output whose
/// geometry holds the rect's origin, so a 100% and a 125% monitor each show the lock at their own
/// scale. The output table is read once per lock. A rect outside every output (display service
/// down, or a full-root fallback) uses [`lock_ui_scale`].
pub(super) fn lock_ui_scale_at(rect: Rect) -> f32 {
    static OUTPUT_UI_SCALES: std::sync::OnceLock<Vec<(Rect, f32)>> = std::sync::OnceLock::new();
    let outputs = OUTPUT_UI_SCALES.get_or_init(|| {
        crate::session::within(crate::session::SERVICE_BUDGET, crate::session::fetch_displays)
            .map(|displays| {
                displays
                    .outputs
                    .iter()
                    .filter(|output| output.connected && output.geometry.is_valid())
                    .map(|output| {
                        let ui = f32::from(output.shell_scale_percent) / 100.0;
                        let ui = if (0.5..=4.0).contains(&ui) { ui } else { 1.0 };
                        (output.geometry, ui)
                    })
                    .collect()
            })
            .unwrap_or_default()
    });
    let origin = flamewm_api::Point::new(rect.x, rect.y);
    outputs
        .iter()
        .find(|(geometry, _)| geometry.contains(origin))
        .map_or_else(lock_ui_scale, |(_, ui)| *ui)
}

/// The css size a logical rect lays out at under `ui`.
pub(super) fn document_size(rect: Rect, ui: f32) -> (u32, u32) {
    let width = (rect.width.max(1) as f32 / ui).round().max(1.0) as u32;
    let height = (rect.height.max(1) as f32 / ui).round().max(1.0) as u32;
    (width, height)
}

/// `WM_CLASS` of the real lock windows. The settings preview has its own identity.
pub(super) fn lock_window_identity() -> X11WindowIdentity {
    X11WindowIdentity {
        instance: "flamewm-lock".to_owned(),
        class: "flamewm-lock".to_owned(),
    }
}

pub(super) fn overlay_config(
    width: u32,
    height: u32,
    title: &str,
    identity: X11WindowIdentity,
) -> SurfaceConfig {
    overlay_at(
        Rect::new(0, 0, width as i32, height as i32),
        title,
        SurfaceInputMode::Interactive,
        identity,
    )
}

pub(super) fn overlay_at(
    rect: Rect,
    title: &str,
    input: SurfaceInputMode,
    identity: X11WindowIdentity,
) -> SurfaceConfig {
    SurfaceConfig {
        width: rect.width.max(1) as u32,
        height: rect.height.max(1) as u32,
        title: title.to_string(),
        role: SurfaceRole::Overlay,
        input,
        initially_visible: false,
        x: rect.x,
        y: rect.y,
        identity: Some(identity),
    }
}

/// Shows and raises `surface`; `what` names it in the error.
pub(super) fn show_raised(
    runtime: &mut SurfaceRuntime,
    surface: SurfaceHandle,
    what: &str,
) -> Result<(), String> {
    runtime
        .show(surface)
        .map_err(|error| format!("show {what} surface: {error:?}"))?;
    runtime
        .raise(surface)
        .map_err(|error| format!("raise {what} surface: {error:?}"))
}

pub(super) fn update_animated_backgrounds(
    runtime: &mut SurfaceRuntime,
    surfaces: &[LockSurface],
    frames: &mut [RibbonFrames],
    now: Instant,
) -> Result<(), String> {
    for (surface, frame) in surfaces.iter().zip(frames) {
        let (width, height) = frame.size();
        let pixels = frame.frame_shared(now);
        runtime
            .with_document(surface.handle, |view| {
                document::set_background_shared(view, crate::ribbons::SOURCE, width, height, pixels)
            })
            .map_err(|error| format!("update lock background: {error:?}"))?;
        runtime
            .redraw(surface.handle)
            .map_err(|error| format!("redraw lock surface: {error:?}"))?;
    }
    Ok(())
}

/// Preserve opaque root coverage without a second full-screen animation.
pub(super) fn set_saver_coverage(
    runtime: &mut SurfaceRuntime,
    fallback: Option<&LockSurface>,
) -> Result<(), String> {
    let Some(surface) = fallback else {
        return Ok(());
    };
    let (width, height) = (
        surface.rect.width.max(1) as u32,
        surface.rect.height.max(1) as u32,
    );
    let pixels = std::sync::Arc::new(crate::background::flat(width, height, [0, 0, 0]));
    runtime
        .with_document(surface.handle, |view| {
            document::set_background_shared(view, crate::ribbons::SOURCE, width, height, pixels)
        })
        .map_err(|error| format!("set fallback lock background: {error:?}"))?;
    runtime
        .redraw(surface.handle)
        .map_err(|error| format!("redraw fallback lock surface: {error:?}"))
}

pub(super) fn restore_surface_backgrounds(
    runtime: &mut SurfaceRuntime,
    surfaces: &[LockSurface],
    fallback: Option<&LockSurface>,
) -> Result<(), String> {
    for surface in surfaces.iter().chain(fallback) {
        let base = &surface.base_background;
        runtime
            .with_document(surface.handle, |view| {
                document::set_background_base(view, base)
            })
            .map_err(|error| format!("restore lock background: {error:?}"))?;
    }
    Ok(())
}

/// Creates a lock surface with a solid theme fill instead of the wallpaper.
///
/// Used for the first secure frame so no image decode or cover-scale runs before the
/// lock is visible. `sync_live_settings` applies the real background immediately after.
pub(super) fn create_lock_surface_cheap(
    runtime: &mut SurfaceRuntime,
    settings: &LockSettings,
    rect: Rect,
    title: &str,
) -> Result<LockSurface, String> {
    let template = document::template()?;
    let width = rect.width.max(1) as u32;
    let height = rect.height.max(1) as u32;
    let background = document::SharedBackground::from(RuntimeImage {
        source: "lock-background-first-frame".to_string(),
        width,
        height,
        pixels: crate::background::flat(width, height, settings.background_color),
    });
    let handle = runtime
        .create_surface(
            template,
            overlay_at(
                rect,
                title,
                SurfaceInputMode::Interactive,
                lock_window_identity(),
            ),
        )
        .map_err(|error| format!("create {title} surface: {error:?}"))?;
    let ui = lock_ui_scale_at(rect);
    runtime
        .apply_output_scale(handle, ui)
        .map_err(|error| format!("scale {title} surface: {error:?}"))?;
    let (css_width, css_height) = document_size(rect, ui);
    runtime
        .with_document(handle, |view| {
            document::apply_document(view, settings, css_width, css_height, &background)
        })
        .map_err(|error| format!("theme {title} surface: {error:?}"))?;
    Ok(LockSurface {
        handle,
        rect,
        base_background: background,
    })
}

pub(super) fn create_lock_surface(
    runtime: &mut SurfaceRuntime,
    settings: &LockSettings,
    root: Rect,
    canvas: Option<&document::SharedBackground>,
    rect: Rect,
    title: &str,
) -> Result<LockSurface, String> {
    let template = document::template()?;
    let background = document::background_for_output(settings, root, rect, canvas);
    let handle = runtime
        .create_surface(
            template,
            overlay_at(
                rect,
                title,
                SurfaceInputMode::Interactive,
                lock_window_identity(),
            ),
        )
        .map_err(|error| format!("create {title} surface: {error:?}"))?;
    let ui = lock_ui_scale_at(rect);
    runtime
        .apply_output_scale(handle, ui)
        .map_err(|error| format!("scale {title} surface: {error:?}"))?;
    let (css_width, css_height) = document_size(rect, ui);
    runtime
        .with_document(handle, |view| {
            document::apply_document(view, settings, css_width, css_height, &background)
        })
        .map_err(|error| format!("theme {title} surface: {error:?}"))?;
    Ok(LockSurface {
        handle,
        rect,
        base_background: background,
    })
}
