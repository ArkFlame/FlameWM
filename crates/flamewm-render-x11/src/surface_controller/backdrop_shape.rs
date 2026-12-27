use super::*;
use crate::backdrop::LiveSurfaceFrame;

/// How long a read of the published wallpaper layout is reused before the root property is
/// queried again. Layout changes reach the desktop within this window.
const WALLPAPER_OUTPUTS_TTL: std::time::Duration = std::time::Duration::from_secs(1);

/// Device-px corner radius of a popup, the same value the retained shape mask uses
/// (`app::render::backdrop_corner_radius_px`, duplicated here because that module is private).
pub(super) fn popup_backdrop_radius_px(document: &RuntimeDocument, width: u32, height: u32) -> u32 {
    let radius = flamewm_render_core::paint::root_corner_radius(
        document,
        flamewm_render_core::InteractionState::default(),
    );
    flamewm_render_core::paint::surface_shape_pixels(width, height, radius * document.ui_scale()).2
}

/// Anti-aliased coverage (0..=1) of pixel `(px, py)` inside a `width` x `height` rounded rect.
/// Pixel centres are sampled, so the arc has a one-pixel ramp rather than a hard edge.
pub(super) fn rounded_coverage(px: u32, py: u32, width: u32, height: u32, radius: u32) -> f32 {
    if radius == 0 {
        return 1.0;
    }
    let (w, h) = (width as f32, height as f32);
    let r = (radius as f32).min(w / 2.0).min(h / 2.0);
    let lx = px as f32 + 0.5;
    let ly = py as f32 + 0.5;
    let cx = lx.clamp(r, w - r);
    let cy = ly.clamp(r, h - r);
    let dist = ((lx - cx).powi(2) + (ly - cy).powi(2)).sqrt();
    (r + 0.5 - dist).clamp(0.0, 1.0)
}

/// Masks an opaque ARGB snapshot (0xAARRGGBB, row-major) to the rounded shape, writing
/// premultiplied words so corners outside the arc are transparent in every channel.
pub(super) fn round_backdrop_words(words: &mut [u32], width: u32, height: u32, radius: u32) {
    if width == 0 || radius == 0 {
        return;
    }
    // The clamped arc radius is at most `radius`, so a pixel whose centre is at least `margin`
    // pixels inside every edge has coverage 1. Skipping those keeps the result exact and avoids the
    // square root for the interior.
    let margin = radius.min(width).min(height).saturating_add(2);
    for (index, word) in words.iter_mut().enumerate() {
        let index = index as u32;
        let (x, y) = (index % width, index / width);
        if x >= margin && x + margin < width && y >= margin && y + margin < height {
            continue;
        }
        let coverage = rounded_coverage(x, y, width, height, radius);
        if coverage >= 1.0 {
            continue;
        }
        let alpha = (coverage * 255.0).round() as u32;
        let premul = |shift: u32| ((*word >> shift) & 0xff) * alpha / 255;
        *word = (alpha << 24) | (premul(16) << 16) | (premul(8) << 8) | premul(0);
    }
}

/// Whether `rect` lies fully inside the root. A read outside the root would make `XGetImage`
/// fail; the caller then keeps the desktop-layer fallback.
pub(super) fn rect_inside_root(rect: (i32, i32, u32, u32), root: (u32, u32)) -> bool {
    let (x, y, width, height) = rect;
    width > 0
        && height > 0
        && x >= 0
        && y >= 0
        && i64::from(x) + i64::from(width) <= i64::from(root.0)
        && i64::from(y) + i64::from(height) <= i64::from(root.1)
}

/// Choose the popup backdrop source. The live composition of the redirected frames beneath the
/// popup wins: it holds the windows the popup covers, as the Dock's backdrop does. A root capture
/// holds only what the server paints on the root, so it is the second choice; the desktop layer is
/// the last resort. Pure so the selection is testable without X.
pub(super) fn popup_backdrop_words(
    live: Option<LiveSurfaceFrame>,
    capture: Option<crate::backdrop::BackdropCapture>,
    fallback: impl FnOnce() -> Option<Vec<u32>>,
    opacity: u8,
    blur: u8,
) -> Option<Vec<u32>> {
    if let Some(LiveSurfaceFrame::Pixels(words)) = live {
        return Some(words);
    }
    match capture {
        Some(capture) => Some(crate::backdrop::blurred_argb_words(
            capture.width,
            capture.height,
            capture.pixels,
            opacity,
            blur,
        )),
        None => fallback(),
    }
}

impl SurfaceController {
    /// Sets (or clears with `None`) the `(opacity, blur)` percents of the backdrop installed for
    /// the popup's next opening. Opaque popups (`opacity >= 100`) install none.
    pub fn set_popup_backdrop(
        &mut self,
        id: SurfaceId,
        percents: Option<(u8, u8)>,
    ) -> Result<(), String> {
        self.instance_mut(id)?.popup_backdrop = percents;
        if percents.is_none_or(|(opacity, _)| opacity >= 100) {
            self.release_popup_live(id);
        }
        Ok(())
    }

    /// Sets what the desktop layer is made of (`None`: translucent surfaces stay solid). An
    /// unchanged source keeps the canvas already built.
    pub fn set_desktop_source(&mut self, source: Option<crate::backdrop::DesktopSource>) {
        if self
            .desktop
            .as_ref()
            .map(crate::backdrop::DesktopLayer::source)
            != source.as_ref()
        {
            self.desktop = source.map(crate::backdrop::DesktopLayer::new);
        }
    }

    /// Opaque ARGB32 words of the desktop layer under the root-space `rect` for a surface at
    /// `opacity` and `blur` percent. `None` without a desktop source.
    pub fn desktop_backdrop(
        &mut self,
        rect: (i32, i32, u32, u32),
        opacity: u8,
        blur: u8,
    ) -> Option<Vec<u32>> {
        let root = self.root_geometry();
        self.desktop_backdrop_in_root(root, rect, opacity, blur)
    }

    /// `desktop_backdrop` for a caller that already read the root size this show or tick.
    fn desktop_backdrop_in_root(
        &mut self,
        root: (u32, u32),
        rect: (i32, i32, u32, u32),
        opacity: u8,
        blur: u8,
    ) -> Option<Vec<u32>> {
        let desktop = self.desktop.as_mut()?;
        // SAFETY: the controller owns a live display.
        let now = std::time::Instant::now();
        let fresh = self
            .wallpaper_outputs_cache
            .as_ref()
            .is_some_and(|(read_at, _)| now.duration_since(*read_at) < WALLPAPER_OUTPUTS_TTL);
        if !fresh {
            // SAFETY: the controller owns a live display.
            let outputs = unsafe { crate::backdrop::published_wallpaper_outputs(self.display) };
            self.wallpaper_outputs_cache = Some((now, outputs));
        }
        let outputs = self
            .wallpaper_outputs_cache
            .as_ref()
            .map_or(&[][..], |(_, outputs)| outputs.as_slice());
        Some(desktop.crop(root, outputs, rect, opacity, blur))
    }

    /// When the desktop layer drops its held wallpaper composition for being idle; `None` while it
    /// holds none, so the loop sleeps without a periodic wake-up.
    pub(super) fn desktop_release_deadline(&self) -> Option<std::time::Instant> {
        self.desktop
            .as_ref()?
            .idle_release_deadline(crate::backdrop::DESKTOP_SOURCE_IDLE)
    }

    /// Drops the desktop composition once it has gone unused for `DESKTOP_SOURCE_IDLE`.
    pub(super) fn release_idle_desktop(&mut self, now: std::time::Instant) {
        if let Some(desktop) = self.desktop.as_mut() {
            desktop.release_idle_source(now, crate::backdrop::DESKTOP_SOURCE_IDLE);
        }
    }

    /// Drops the shared live-composition key so the next `live_backdrop` resends pixels.
    pub(super) fn forget_live_composition(&mut self) {
        if let Some(Some(scene)) = self.live_scene.as_mut() {
            scene.forget_composed();
        }
    }

    /// Live pseudo-transparency for surface `id` under root `rect`: the desktop and every redirected
    /// frame stacked below its window, composed on the server. `Ok(None)` when the WM publishes no
    /// redirected frames, so the caller keeps the desktop-only backdrop.
    pub fn live_backdrop(
        &mut self,
        id: SurfaceId,
        rect: (i32, i32, u32, u32),
        blur: u8,
    ) -> Result<Option<LiveSurfaceFrame>, String> {
        // Popups and overlays need an independent composition cache. Sharing
        // the dock's scene makes each surface invalidate the other's target.
        if self.instance_ref(id)?.role != SurfaceRole::Dock {
            return self.popup_live_backdrop(id, rect, blur);
        }
        let window = self.instance_mut(id)?.app.window;
        let (display, screen) = (self.display, self.screen);
        if self.live_scene.is_none() {
            // SAFETY: the controller owns a live display. The scene's root events are a claim on the
            // shared root mask, so the root watch (`take_root_changed`) keeps its events.
            let scene = unsafe { crate::app::live_backdrop::LiveScene::new(display, screen) };
            self.live_scene = Some(scene);
        }
        let Some(Some(scene)) = self.live_scene.as_mut() else {
            self.live_in_use = false;
            return Ok(None);
        };
        // SAFETY: the display is live and `window` is this controller's surface window on it.
        let frame = unsafe { scene.compose(display, screen, window, rect, blur) };
        self.live_in_use = frame.is_some();
        Ok(frame.map(|frame| match frame {
            crate::app::live_backdrop::LiveFrame::Unchanged => LiveSurfaceFrame::Unchanged,
            crate::app::live_backdrop::LiveFrame::Pixels(words) => LiveSurfaceFrame::Pixels(words),
        }))
    }

    /// Whether the last live backdrop request was composed from the redirected frames.
    #[must_use]
    pub fn live_backdrop_in_use(&self) -> bool {
        self.live_in_use
    }

    /// One root readback of the popup rect, only on first show. `capture_drawable_rect` allocates
    /// exactly `width * height * 4` RGBA bytes; `blurred_argb_words` consumes that buffer (and any
    /// downscaled copy) and returns the ARGB words uploaded by `set_surface_backdrop`. The words
    /// are dropped after the upload, so neither buffer outlives this call.
    fn capture_popup_rect(
        &self,
        root: (u32, u32),
        rect: (i32, i32, u32, u32),
    ) -> Option<crate::backdrop::BackdropCapture> {
        if !rect_inside_root(rect, root) {
            return None;
        }
        // The controller owns a live display and the rect is fully inside the root.
        crate::backdrop::capture_drawable_rect(self.display, u64::from(self.root_window()), rect)
            .ok()
    }

    /// Scene under the popup, blurred like the desktop layer: the live composition of the redirected
    /// frames first (windows included, as the Dock uses), then a root capture, then the desktop layer.
    /// The live path takes the blur percent only, the same as the Dock's call.
    fn popup_backdrop_for(
        &mut self,
        id: SurfaceId,
        rect: (i32, i32, u32, u32),
        opacity: u8,
        blur: u8,
    ) -> Option<Vec<u32>> {
        let instance = self.surfaces.get(&id)?;
        let can_capture_root = !instance.shown && instance.overlay.is_none();
        // A presentation may run before queued root events invalidate the old stack, geometry
        // and pixmaps. Start from current X state; visible refreshes still use the damage cache.
        self.release_popup_live(id);
        let live = self.popup_live_backdrop(id, rect, blur).ok().flatten();
        if matches!(live, Some(LiveSurfaceFrame::Unchanged)) {
            return None;
        }
        // The root capture is window-inclusive only when nothing is redirected: then the windows
        // beneath are painted on the root. With redirected frames the live composition above is used,
        // so a capture never stands in for the real stack.
        // One root-size read per show: the capture and the desktop fallback both need it.
        let mut root = None;
        let capture = if live.is_none() && can_capture_root {
            let size = self.root_geometry();
            root = Some(size);
            self.capture_popup_rect(size, rect)
        } else {
            None
        };
        popup_backdrop_words(
            live,
            capture,
            || {
                let size = root.unwrap_or_else(|| self.root_geometry());
                self.desktop_backdrop_in_root(size, rect, opacity, blur)
            },
            opacity,
            blur,
        )
    }

    /// Installs the current scene under a popup's translucent fills, rounded to its shape.
    /// Root readback is a fallback only when neither the popup nor its transition is visible.
    pub(super) fn install_popup_backdrop(&mut self, id: SurfaceId) -> Result<(), String> {
        let Some((opacity, blur)) = self.instance_mut(id)?.popup_backdrop else {
            self.release_popup_live(id);
            return Ok(());
        };
        let rect = self.surface_device_rect(id)?;
        let (width, height) = (rect.width as u32, rect.height as u32);
        if self.instance_mut(id)?.app.compositor_backdrop && opacity < 100 {
            self.release_popup_live(id);
            // The compositor owns the scene behind the popup and composites its translucent pixels
            // over the real windows. A snapshot baked here can only hold the wallpaper (the server
            // root has no windows), which is what showed through the rounded corners. Publish the
            // corner radius so the compositor masks its own tile, and keep the buffer transparent.
            let instance = self.instance_mut(id)?;
            // A non-zero radius is also the compositor's "this popup has a blurred tile" signal
            // (`unmanaged_backdrop_tile`), so a popup whose root is square still publishes 1.
            let radius = popup_backdrop_radius_px(&instance.document, width, height).max(1);
            instance.app.clear_surface_backdrop();
            // Without a retained backdrop the X shape mask would fall back to paint coverage, which
            // leaves the corners to whatever the fills cover (black on some servers). The exact
            // rounded rect is the one silhouette every popup shares with the compositor's tile.
            instance.app.dock_corner_radius = radius;
            super::dock::publish_dock_corner_radius(
                instance.app.display,
                instance.app.window,
                radius,
            );
            return self.redraw(id);
        }
        let words = if opacity < 100 && width > 0 && height > 0 {
            self.popup_backdrop_for(
                id,
                (rect.x as i32, rect.y as i32, width, height),
                opacity,
                blur,
            )
        } else {
            None
        };
        let instance = self.instance_mut(id)?;
        let Some(mut words) = words else {
            instance.app.clear_surface_backdrop();
            // No tile: the popup publishes no corner radius, so the compositor masks nothing.
            super::dock::publish_dock_corner_radius(instance.app.display, instance.app.window, 0);
            return Ok(());
        };
        let radius = popup_backdrop_radius_px(&instance.document, width, height);
        // Published before the first map, so the compositor masks the tile to the same silhouette
        // the popup's own corners use (see XWayland's corner-radius read).
        super::dock::publish_dock_corner_radius(instance.app.display, instance.app.window, radius);
        round_backdrop_words(&mut words, width, height, radius);
        // SAFETY: the popup's display and backbuffer are live.
        let installed = unsafe { instance.app.set_surface_backdrop(&words, width, height) };
        if installed.is_err() {
            instance.app.clear_surface_backdrop();
        }
        if installed? {
            instance.app.mark_dirty(SurfaceDamage::Full);
        }
        // A reversing slide paints and restores its clip in repaint_moving_popup.
        if instance.shown {
            return Ok(());
        }
        self.redraw(id)
    }

    /// Installs a static ARGB snapshot (row-major 0xAARRGGBB) under the surface's translucent
    /// fills, then repaints. `None` removes it.
    pub fn set_surface_backdrop(
        &mut self,
        id: SurfaceId,
        backdrop: Option<(&[u32], u32, u32)>,
    ) -> Result<(), String> {
        {
            let instance = self.instance_mut(id)?;
            match backdrop {
                Some((argb, width, height)) => {
                    // Identical pixels: the retained backdrop already paints this scene.
                    let changed =
                        unsafe { instance.app.set_surface_backdrop(argb, width, height)? };
                    if !changed {
                        return Ok(());
                    }
                }
                None => {
                    if instance.app.surface_backdrop.is_none() {
                        return Ok(());
                    }
                    instance.app.clear_surface_backdrop();
                    self.forget_live_composition();
                    self.forget_popup_composition(id);
                }
            }
        }
        self.redraw(id)
    }
}

#[cfg(test)]
mod popup_corner_tests {
    use super::*;

    const TILE: u32 = 0xff33_6699;

    #[test]
    fn rounded_corners_are_transparent_while_the_interior_and_edges_are_untouched() {
        let (w, h, r) = (40_u32, 30_u32, 8_u32);
        let mut words = vec![TILE; (w * h) as usize];
        round_backdrop_words(&mut words, w, h, r);
        let last = words.len() - 1;
        for corner in [0, (w - 1) as usize, (w * (h - 1)) as usize, last] {
            assert_eq!(words[corner] >> 24, 0, "corner {corner} has alpha 0");
            assert_eq!(words[corner], 0, "corner {corner} is premultiplied zero");
        }
        assert_eq!(words[(w / 2) as usize], TILE, "top edge midpoint is opaque");
        assert_eq!(
            words[((h / 2) * w + w / 2) as usize],
            TILE,
            "centre is untouched"
        );
    }

    #[test]
    fn zero_radius_leaves_the_tile_unchanged() {
        let mut words = vec![TILE; 12 * 9];
        let before = words.clone();
        round_backdrop_words(&mut words, 12, 9, 0);
        assert_eq!(words, before);
    }

    #[test]
    fn a_masked_corner_is_a_no_op_under_premultiplied_over() {
        // Premultiplied "over": out = src + dst * (255 - src_alpha) / 255. A zero corner leaves the
        // scene beneath (the window) exactly as it was.
        let mut words = vec![TILE; 16 * 16];
        round_backdrop_words(&mut words, 16, 16, 6);
        let window = 0xff10_2030_u32;
        let src = words[0];
        let src_a = src >> 24;
        let over = |shift: u32| {
            let s = (src >> shift) & 0xff;
            let d = (window >> shift) & 0xff;
            s + d * (255 - src_a) / 255
        };
        let out = (over(24) << 24) | (over(16) << 16) | (over(8) << 8) | over(0);
        assert_eq!(out, window, "the window pixel shows through the corner");
    }

    #[test]
    fn a_live_frame_wins_over_the_capture_and_the_desktop() {
        let live = Some(LiveSurfaceFrame::Pixels(vec![7]));
        let words = popup_backdrop_words(live, None, || Some(vec![9]), 50, 20);
        assert_eq!(words, Some(vec![7]));
    }

    /// A popup over a window: the live composition holds the window's red, the desktop layer holds
    /// wallpaper green. After rounding, the corners must be transparent so the real stack beneath
    /// shows through, and the interior must be the window-inclusive red, never the wallpaper.
    #[test]
    fn a_popup_over_a_window_keeps_corners_transparent_and_interior_window_coloured() {
        let (w, h, r) = (40_u32, 30_u32, 8_u32);
        let red = 0xffff_0000_u32;
        let green = 0xff00_ff00_u32;
        let live = Some(LiveSurfaceFrame::Pixels(vec![red; (w * h) as usize]));
        let mut words =
            popup_backdrop_words(live, None, || Some(vec![green; (w * h) as usize]), 50, 20)
                .expect("live pixels");
        round_backdrop_words(&mut words, w, h, r);
        for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
            let word = words[(y * w + x) as usize];
            assert_eq!(word >> 24, 0, "corner ({x},{y}) is transparent");
            assert_ne!(
                word & 0x00ff_ffff,
                0x00ff00,
                "corner ({x},{y}) never takes wallpaper"
            );
        }
        let centre = words[((h / 2) * w + w / 2) as usize];
        assert_eq!(centre, red, "interior uses the window-inclusive source");
    }

    #[test]
    fn an_unchanged_live_frame_falls_back_to_the_desktop_layer() {
        let words = popup_backdrop_words(
            Some(LiveSurfaceFrame::Unchanged),
            None,
            || Some(vec![9]),
            50,
            20,
        );
        assert_eq!(words, Some(vec![9]));
    }
}

#[cfg(test)]
mod round_backdrop_tests {
    use super::*;

    /// The pre-optimisation per-pixel rounding, kept as the reference.
    fn round_reference(words: &mut [u32], width: u32, height: u32, radius: u32) {
        if width == 0 {
            return;
        }
        for (index, word) in words.iter_mut().enumerate() {
            let index = index as u32;
            let coverage = rounded_coverage(index % width, index / width, width, height, radius);
            if coverage >= 1.0 {
                continue;
            }
            let alpha = (coverage * 255.0).round() as u32;
            let premul = |shift: u32| ((*word >> shift) & 0xff) * alpha / 255;
            *word = (alpha << 24) | (premul(16) << 16) | (premul(8) << 8) | premul(0);
        }
    }

    #[test]
    fn interior_skip_matches_the_per_pixel_rounding_exactly() {
        for (width, height, radius) in [
            (300u32, 320u32, 14u32),
            (301, 133, 9),
            (7, 5, 3),
            (1, 40, 12),
            (40, 1, 12),
            (61, 61, 200),
            (120, 44, 0),
        ] {
            let source: Vec<u32> = (0..width * height)
                .map(|i| 0xff00_0000 | (i.wrapping_mul(2_654_435) & 0x00ff_ffff))
                .collect();
            let mut fast = source.clone();
            let mut reference = source;
            round_backdrop_words(&mut fast, width, height, radius);
            round_reference(&mut reference, width, height, radius);
            assert_eq!(fast, reference, "{width}x{height} r={radius}");
        }
    }
}
