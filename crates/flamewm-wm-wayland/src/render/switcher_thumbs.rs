//! Alt+Tab preview producer. While the switcher is open, the render path draws each queued window
//! offscreen at its thumbnail size and hands the pixels to the switcher cache (`control/switcher.rs`).
//! The GPU does the downscale, so the readback is thumbnail-sized only.
//!
//! Precedent: `.vendor/vela-main` `shell/src/windowcapture.cpp:251-385` (capture starts only when the
//! Alt-Tab UI asks, and the stored thumbnail is downscaled). The per-frame budget follows the X11 path
//! (`SWITCHER_CAPTURES_PER_TURN`, docs/backlog/alttab.md section 7). Screencopy precedent:
//! `screencopy.rs` (`PendingCopy`, `render::with_offscreen_pixels`).

use super::*;
use flamewm_api::switcher::SwitcherThumb;
use smithay::backend::renderer::gles::GlesMapping;
use smithay::backend::renderer::sync::SyncPoint;

/// Previews rendered per frame. One offscreen pass per frame keeps a switcher with many windows
/// from stalling the frame loop; the rest wait for the next frame.
const CAPTURES_PER_FRAME: usize = 1;

/// A readback whose fence has not signalled after this long is dropped, so it cannot block the queue.
const READBACK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

/// One preview drawn and copied on the GPU, not yet mapped. Mapping before `sync` signals would block
/// the event loop behind all queued GPU work (same pattern as `backdrop.rs` `ReducedReadback`).
struct InFlight {
    id: WindowId,
    width: u32,
    height: u32,
    mapping: GlesMapping,
    sync: SyncPoint,
    issued: std::time::Instant,
    /// A tooltip picture: emitted on its own, never cached for the switcher.
    tooltip: bool,
}

thread_local! {
    /// At most one readback is in flight; the next capture starts once it has been mapped.
    static IN_FLIGHT: std::cell::RefCell<Option<InFlight>> =
        const { std::cell::RefCell::new(None) };
}

/// Forgets the readback in flight (lock, or the renderer was replaced on resume).
pub(super) fn drop_in_flight() {
    let _ = IN_FLIGHT.try_with(|slot| slot.borrow_mut().take());
}

/// Maps the readback in flight once its fence has signalled. True while it is still pending.
fn collect_in_flight(
    renderer: &mut GlowRenderer,
    store: impl FnOnce(WindowId, SwitcherThumb, bool),
) -> bool {
    let Some(flight) = IN_FLIGHT.take() else {
        return false;
    };
    if flight.issued.elapsed() >= READBACK_TIMEOUT {
        return false;
    }
    if !flight.sync.is_reached() {
        IN_FLIGHT.set(Some(flight));
        return true;
    }
    match renderer.map_texture(&flight.mapping) {
        Ok(pixels) => store(
            flight.id,
            SwitcherThumb {
                width: flight.width,
                height: flight.height,
                generation: 0,
                rgba: std::sync::Arc::new(pixels.to_vec()),
            },
            flight.tooltip,
        ),
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-wayland: switcher preview failed: {error}");
        }
    }
    false
}

/// Largest preview box in pixels. Matches the X11 path (`THUMB_MAX_W` / `THUMB_MAX_H`).
const THUMB_MAX_W: u32 = 160;
const THUMB_MAX_H: u32 = 100;

/// Tooltip picture box: the card is wider than a switcher cell.
const TOOLTIP_MAX_W: u32 = 288;
const TOOLTIP_MAX_H: u32 = 160;

/// Re-check cadence while a preview refresh waits out `MIN_REFRESH` (`control/switcher.rs`). One
/// reactor timer per wait replaces a redraw requested on every frame until the refresh comes due.
const REFRESH_RECHECK: std::time::Duration = std::time::Duration::from_millis(200);

thread_local! {
    /// One recheck timer at a time: a commit that arrives while one is armed adds nothing.
    static REFRESH_RECHECK_ARMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Arms the one-shot refresh recheck. Its callback redraws, which runs `serve_switcher_thumbs`
/// again to promote the refresh that came due. No input is needed to reach that frame.
fn arm_refresh_recheck(state: &State) {
    if REFRESH_RECHECK_ARMED.replace(true) {
        return;
    }
    let armed = state.loop_handle.insert_source(
        smithay::reexports::calloop::timer::Timer::from_duration(REFRESH_RECHECK),
        |_, (), state: &mut State| {
            REFRESH_RECHECK_ARMED.set(false);
            state.request_redraw();
            smithay::reexports::calloop::timer::TimeoutAction::Drop
        },
    );
    if armed.is_err() {
        REFRESH_RECHECK_ARMED.set(false);
    }
}

/// A held lock covers every window: no preview may be read back or published.
const fn previews_allowed(session_locked: bool) -> bool {
    !session_locked
}

/// Renders queued switcher previews, at most `CAPTURES_PER_FRAME` per call. Does nothing when no
/// switcher is open, so an idle compositor does no extra GPU work. A locked session reads no pixels.
/// A refresh that is not yet due arms one timer for its due time; it does not redraw every frame.
pub fn serve_switcher_thumbs(state: &mut State, renderer: &mut GlowRenderer) {
    if !previews_allowed(state.session_locked) {
        drop_in_flight();
        return;
    }
    let Some(service) = state.control.clone() else {
        return;
    };
    let refreshes_waiting = service.promote_switcher_refreshes(std::time::Instant::now());
    if collect_in_flight(renderer, |id, thumb, tooltip| {
        if tooltip {
            service.emit_window_preview(id, thumb)
        } else {
            service.store_switcher_thumb(id, thumb)
        }
    }) {
        // The fence has not signalled: look again on the next frame.
        state.request_redraw();
        return;
    }
    let mut issued = false;
    for _ in 0..CAPTURES_PER_FRAME {
        let Some(id) = service.next_switcher_capture() else {
            break;
        };
        match capture_window(state, renderer, id, (THUMB_MAX_W, THUMB_MAX_H)) {
            Ok(Some(flight)) => {
                IN_FLIGHT.set(Some(flight));
                issued = true;
            }
            Ok(None) => {}
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-wayland: switcher preview failed: {error}");
            }
        }
    }
    if !issued && let Some(id) = service.take_window_preview() {
        match capture_window(state, renderer, id, (TOOLTIP_MAX_W, TOOLTIP_MAX_H)) {
            Ok(Some(flight)) => {
                IN_FLIGHT.set(Some(InFlight {
                    tooltip: true,
                    ..flight
                }));
                issued = true;
            }
            Ok(None) => {}
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-wayland: tooltip preview failed: {error}");
            }
        }
    }
    // One publish for every preview stored in this pass.
    service.flush_switcher_thumbs();
    if issued || service.switcher_captures_pending() {
        // The next frame maps this readback and starts the next queued capture.
        state.request_redraw();
    } else if refreshes_waiting {
        arm_refresh_recheck(state);
    }
}

/// Renders one window's surface tree scaled into its thumbnail box. `None` when the window is gone,
/// has no usable size, or has no drawable surface yet, so the switcher keeps the title row.
fn capture_window(
    state: &State,
    renderer: &mut GlowRenderer,
    id: WindowId,
    max: (u32, u32),
) -> Result<Option<InFlight>, Box<dyn std::error::Error>> {
    // A hidden window keeps the frame it had when last visible (control/switcher.rs ThumbCache).
    if state.model.is_hidden(id) {
        return Ok(None);
    }
    let Some((rect_w, rect_h)) = state.model.get(id).map(|m| (m.rect.w, m.rect.h)) else {
        return Ok(None);
    };
    let (Ok(src_w), Ok(src_h)) = (u32::try_from(rect_w), u32::try_from(rect_h)) else {
        return Ok(None);
    };
    let Some((width, height)) = fit_in(src_w, src_h, max) else {
        return Ok(None);
    };
    let scale = f64::from(width) / f64::from(src_w);
    // Native toplevels first, then XWayland windows, whose buffers are in client-scale pixels.
    let mut draw_scale = scale;
    let elements = if let Some((_, top)) = state.toplevels.iter().find(|(known, _)| *known == id) {
        surface_elements(renderer, top.wl_surface(), 0, 0, scale)
    } else if let Some(surface) = state
        .x11
        .iter()
        .find(|(known, _)| *known == id)
        .and_then(|(_, window)| window.wl_surface())
    {
        x11_surface_elements(
            renderer,
            &surface,
            0,
            0,
            scale,
            state.xwayland_client_scale(),
        )
    } else {
        return Ok(None);
    };
    if elements.is_empty() {
        return Ok(None);
    }
    let size = Size::from((width as i32, height as i32));
    let (mapping, sync) = issue_thumb_readback(renderer, &elements, size, draw_scale)?;
    Ok(Some(InFlight {
        id,
        width,
        height,
        mapping,
        sync,
        issued: std::time::Instant::now(),
        tooltip: false,
    }))
}

/// Offscreen textures kept between thumbnail readbacks, keyed by size. Each preview used to allocate
/// a fresh GL texture; the cache reuses one per thumbnail size. Bounded, so window-size churn cannot
/// grow it without limit (the oldest entry is evicted first).
const THUMB_TEXTURE_SLOTS: usize = 8;

thread_local! {
    static THUMB_TEXTURES: std::cell::RefCell<Vec<((i32, i32), GlesTexture)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Takes the kept value for exactly `size`, if there is one.
fn take_sized<T>(slots: &mut Vec<((i32, i32), T)>, size: (i32, i32)) -> Option<T> {
    let index = slots.iter().position(|(kept, _)| *kept == size)?;
    Some(slots.remove(index).1)
}

/// Keeps `value` under `size`, evicting the oldest entry once the cache is full.
fn keep_sized<T>(slots: &mut Vec<((i32, i32), T)>, size: (i32, i32), value: T) {
    if slots.len() >= THUMB_TEXTURE_SLOTS {
        slots.remove(0);
    }
    slots.push((size, value));
}

/// Draws `elements` into a `size` texture and queues its readback without waiting.
/// The damage tracker is sized to the thumbnail,
/// not the output: `OutputDamageTracker::from_output` sets the GL viewport to the output mode, which
/// squeezes a thumbnail-sized draw into a corner of the texture (the preview came back background only).
/// Precedent for the sized tracker: `render/dock_backdrop.rs`. The texture is reused across captures
/// of the same size; the fresh tracker has no prior damage, so the clear covers every pixel of it.
fn issue_thumb_readback(
    renderer: &mut GlowRenderer,
    elements: &[Elem],
    size: Size<i32, Physical>,
    scale: f64,
) -> Result<(GlesMapping, SyncPoint), Box<dyn std::error::Error>> {
    use smithay::backend::renderer::{Frame as _, Renderer as _};
    let buffer_size: Size<i32, Buffer> = Size::from((size.w, size.h));
    let key = (size.w, size.h);
    let mut texture: GlesTexture =
        match THUMB_TEXTURES.with_borrow_mut(|slots| take_sized(slots, key)) {
            Some(texture) => texture,
            None => renderer.create_buffer(Fourcc::Abgr8888, buffer_size)?,
        };
    let mut tracker = OutputDamageTracker::new(size, scale, Transform::Normal);
    // One bind serves both the draw and the readback of the same framebuffer.
    let mut target = renderer.bind(&mut texture)?;
    tracker.render_output(renderer, &mut target, 0, elements, CLEAR)?;
    let mapping =
        renderer.copy_framebuffer(&target, Rectangle::from_size(buffer_size), Fourcc::Abgr8888)?;
    // The fence goes last (no draw calls), so it signals only after the copy above.
    let sync = renderer
        .render(&mut target, size, Transform::Normal)?
        .finish()?;
    drop(target);
    THUMB_TEXTURES.with_borrow_mut(|slots| keep_sized(slots, key, texture));
    Ok((mapping, sync))
}

/// The switcher box (tests).
#[cfg(test)]
fn thumb_fit(src_w: u32, src_h: u32) -> Option<(u32, u32)> {
    fit_in(src_w, src_h, (THUMB_MAX_W, THUMB_MAX_H))
}

/// Aspect-fit a source size into the preview box. Never upscales: a source smaller than the box
/// keeps its size. `None` for an empty source.
fn fit_in(src_w: u32, src_h: u32, (max_w, max_h): (u32, u32)) -> Option<(u32, u32)> {
    if src_w == 0 || src_h == 0 {
        return None;
    }
    if src_w <= max_w && src_h <= max_h {
        return Some((src_w, src_h));
    }
    let scale_w = u64::from(max_w) * u64::from(src_h);
    let scale_h = u64::from(max_h) * u64::from(src_w);
    if scale_w <= scale_h {
        let h = (u64::from(src_h) * u64::from(max_w) / u64::from(src_w)).max(1);
        Some((max_w, u32::try_from(h).unwrap_or(max_h)))
    } else {
        let w = (u64::from(src_w) * u64::from(max_h) / u64::from(src_h)).max(1);
        Some((u32::try_from(w).unwrap_or(max_w), max_h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locked_sessions_capture_no_thumbnails() {
        assert!(!previews_allowed(true));
        assert!(previews_allowed(false));
    }

    // Budget: one capture per frame, each at most one thumbnail box of RGBA8. A fullscreen game is
    // scaled on the GPU first, so the readback never grows with the source resolution.
    #[test]
    fn preview_readback_budget_is_one_thumbnail_per_frame() {
        assert_eq!(CAPTURES_PER_FRAME, 1);
        let bytes_per_frame = CAPTURES_PER_FRAME * THUMB_MAX_W as usize * THUMB_MAX_H as usize * 4;
        assert_eq!(bytes_per_frame, 160 * 100 * 4);
        assert!(bytes_per_frame <= 64 * 1024);
        assert_eq!(
            thumb_fit(3840, 2160),
            Some((160, 90)),
            "a 4K source fits the box"
        );
    }

    // The refresh recheck is a bounded one-shot wait, not a per-frame poll. It is at most the
    // refresh gap, so a waiting refresh still comes due promptly.
    #[test]
    fn refresh_recheck_is_a_bounded_one_shot_wait() {
        assert!(REFRESH_RECHECK <= std::time::Duration::from_millis(200));
        assert!(REFRESH_RECHECK >= std::time::Duration::from_millis(50));
    }

    #[test]
    fn thumb_fit_never_upscales_and_keeps_aspect() {
        assert_eq!(thumb_fit(0, 10), None);
        assert_eq!(thumb_fit(100, 50), Some((100, 50)));
        assert_eq!(thumb_fit(640, 400), Some((160, 100)));
        assert_eq!(thumb_fit(300, 200), Some((150, 100)));
        assert_eq!(thumb_fit(1000, 100), Some((160, 16)));
    }

    #[test]
    fn kept_textures_are_taken_only_for_their_exact_size() {
        let mut slots = Vec::new();
        keep_sized(&mut slots, (160, 100), "wide");
        keep_sized(&mut slots, (80, 100), "narrow");
        assert_eq!(take_sized(&mut slots, (120, 100)), None);
        assert_eq!(take_sized(&mut slots, (80, 100)), Some("narrow"));
        // A taken entry is gone: the next capture of that size allocates again.
        assert_eq!(take_sized(&mut slots, (80, 100)), None);
        assert_eq!(take_sized(&mut slots, (160, 100)), Some("wide"));
    }

    #[test]
    fn kept_textures_are_bounded_and_evict_the_oldest() {
        let mut slots = Vec::new();
        for width in 0..THUMB_TEXTURE_SLOTS as i32 {
            keep_sized(&mut slots, (width, 1), width);
        }
        keep_sized(&mut slots, (100, 1), 100);
        assert_eq!(slots.len(), THUMB_TEXTURE_SLOTS);
        assert_eq!(take_sized(&mut slots, (0, 1)), None, "oldest evicted");
        assert_eq!(take_sized(&mut slots, (1, 1)), Some(1));
        assert_eq!(take_sized(&mut slots, (100, 1)), Some(100));
    }
}

impl State {
    /// One tooltip picture on the next frame. A locked session asks for nothing.
    pub(crate) fn request_window_preview(&mut self, id: WindowId) {
        if !previews_allowed(self.session_locked) {
            return;
        }
        if let Some(service) = &self.control {
            service.want_window_preview(id);
            self.request_redraw();
        }
    }
}
