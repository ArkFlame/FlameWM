use super::*;

/// Only shapes independent of paint commands may skip coverage reconstruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StaticShapeKey {
    Dock {
        size: (u32, u32),
        radius: u32,
    },
    /// A desktop whose wallpaper image covers the whole surface: the silhouette is the full rect
    /// whatever the marquee, icons or labels paint above it.
    Covered {
        size: (u32, u32),
    },
    /// A retained backdrop masks the surface to one rounded rect: fixed by geometry and radius.
    Backdrop {
        size: (u32, u32),
        radius: u32,
    },
}

pub(super) fn fixed_shape_unchanged(
    last: Option<StaticShapeKey>,
    current: Option<StaticShapeKey>,
    server_shape_valid: bool,
) -> bool {
    current.is_some() && last == current && server_shape_valid
}

pub(super) fn static_shape_key(
    width: u32,
    height: u32,
    dock_radius: u32,
) -> Option<StaticShapeKey> {
    if dock_radius > 0 {
        Some(StaticShapeKey::Dock {
            size: (width, height),
            radius: dock_radius,
        })
    } else {
        None
    }
}

impl X11App {
    /// Single source of the popup mask spans for the settled and slide paths: a retained
    /// backdrop uses the rounded rect of `backdrop_radius`, otherwise paint coverage.
    pub(super) fn mask_spans(
        &self,
        commands: &[PaintCommand],
        scale: f32,
        backdrop_radius: u32,
    ) -> Vec<(u32, u32, u32)> {
        popup_mask_spans(
            commands,
            self.width,
            self.height,
            scale,
            self.surface_backdrop.is_some().then_some(backdrop_radius),
        )
    }

    /// Canonical surface shape shared by full presentation and slide clipping.
    /// A dock corner mask (or border ring) must never disappear while closing.
    ///
    /// An installed alpha silhouette is borrowed rather than copied: it can carry one span per
    /// row and is refreshed on every changed frame.
    pub(super) fn base_shape_spans<'a>(
        &'a self,
        commands: &[PaintCommand],
        scale: f32,
        backdrop_radius: u32,
    ) -> std::borrow::Cow<'a, [(u32, u32, u32)]> {
        if let Some(spans) = &self.shape_override {
            return std::borrow::Cow::Borrowed(spans.as_slice());
        }
        if self.dock_corner_radius > 0 {
            std::borrow::Cow::Owned(crate::xshape::rounded_mask_spans(
                self.width,
                self.height,
                self.dock_corner_radius,
            ))
        } else {
            std::borrow::Cow::Owned(self.mask_spans(commands, scale, backdrop_radius))
        }
    }

    /// Desktop role only: an unscaled image command spanning the surface makes the shape the full
    /// rect, so per-frame coverage over every command is skipped.
    fn covered_shape_key(&self, commands: &[PaintCommand]) -> Option<StaticShapeKey> {
        if self.role != X11WindowRole::Desktop || self.shape_override.is_some() {
            return None;
        }
        let (w, h) = (self.width as f32, self.height as f32);
        commands
            .iter()
            .any(|c| {
                matches!(c, PaintCommand::Image { rect, .. }
                    if rect.x <= 0.0 && rect.y <= 0.0 && rect.width >= w && rect.height >= h)
            })
            .then_some(StaticShapeKey::Covered {
                size: (self.width, self.height),
            })
    }

    /// A retained backdrop replaces per-command coverage with one rounded rect, so its spans
    /// depend only on the surface size and corner radius.
    fn backdrop_shape_key(&self, backdrop_radius: u32) -> Option<StaticShapeKey> {
        (self.shape_override.is_none()
            && self.dock_corner_radius == 0
            && self.surface_backdrop.is_some())
        .then_some(StaticShapeKey::Backdrop {
            size: (self.width, self.height),
            radius: backdrop_radius,
        })
    }

    /// A fixed ring/dock silhouette depends on geometry and radius, never on paint commands.
    /// Coverage-based shapes and caller-supplied alpha silhouettes deliberately bypass the cache.
    /// A clipped slide invalidates `shape_applied`, which forces the next fixed mask to re-apply.
    pub(crate) fn static_shape_key(&self) -> Option<StaticShapeKey> {
        if self.shape_override.is_some() {
            return None;
        }
        static_shape_key(self.width, self.height, self.dock_corner_radius)
    }

    /// Whether the coverage-derived mask is unchanged since it was last applied: exact inputs
    /// (geometry, alpha, clips, surface extent) compare equal and the server still holds them.
    fn coverage_mask_unchanged(&self, commands: &[PaintCommand], scale: f32) -> bool {
        if self.shape_override.is_some()
            || self.dock_corner_radius > 0
            || self.surface_backdrop.is_some()
        {
            return false;
        }
        self.coverage_mask.borrow().matches(
            commands,
            self.width,
            self.height,
            scale,
            self.shape_applied.get(),
        )
    }

    /// Records the inputs of the spans just latched by `shape_needs_apply`.
    fn store_coverage_mask(&self, commands: &[PaintCommand], scale: f32) {
        let Some(applied) = self.shape_applied.get() else {
            return;
        };
        if self.shape_override.is_some()
            || self.dock_corner_radius > 0
            || self.surface_backdrop.is_some()
        {
            return;
        }
        self.coverage_mask
            .borrow_mut()
            .store(commands, self.width, self.height, scale, applied);
    }

    /// Scale-aware shape refresh: coverage matches the paint path for
    /// rect/radius/stroke/clip in device pixels; text stays skipped.
    /// `backdrop_radius` (device px) rounds the retained-backdrop mask.
    pub(crate) unsafe fn refresh_shape_mask_from_coverage_scaled(
        &self,
        commands: &[PaintCommand],
        scale: f32,
        backdrop_radius: u32,
    ) {
        // The new-size mask must not clip the old-size window; `commit_geometry` applies it.
        if self.defer_window_output {
            return;
        }
        let Some(bridge) = self.xshape.as_ref() else {
            return;
        };
        let static_key = self
            .static_shape_key()
            .or_else(|| self.covered_shape_key(commands))
            .or_else(|| self.backdrop_shape_key(backdrop_radius));
        if fixed_shape_unchanged(
            self.static_shape_applied.get(),
            static_key,
            self.shape_applied.get().is_some(),
        ) {
            return;
        }
        // Hover rebuilds the command list but rarely its coverage geometry: identical
        // coverage inputs mean the applied mask is still exact, so skip raster and request.
        if self.coverage_mask_unchanged(commands, scale) {
            return;
        }
        // A retained backdrop is composited under translucent fills, so the snapshot must stay
        // visible across the whole rounded shape; coverage would drop the translucent area and
        // show the live desktop (unblurred) instead. Corners outside the radius stay transparent.
        let spans = self.base_shape_spans(commands, scale, backdrop_radius);
        if spans.is_empty() {
            return;
        }
        // Identical spans leave the server-side bounding region unchanged; skip the XShape request.
        if !shape_needs_apply(&self.shape_applied, self.window, spans.as_ref()) {
            self.static_shape_applied.set(static_key);
            self.store_coverage_mask(commands, scale);
            return;
        }
        if let Err(error) = unsafe { bridge.apply_rounded_mask(self.window, spans.as_ref()) } {
            self.shape_applied.set(None);
            self.static_shape_applied.set(None);
            eprintln!("FLAMEWM_RENDER_SHAPE_BACKEND degraded reason={error}");
        } else {
            // The frame was copied to the window before this shape ran, and nothing else flushes
            // the request. Unflushed, the new bounding region waits for the next pointer event.
            unsafe { XFlush(self.display) };
            self.static_shape_applied.set(static_key);
            self.store_coverage_mask(commands, scale);
        }
    }

    /// Re-derives a floating taskbar's input shape from its current entry rects. Called by every
    /// shape refresh so the entry columns that reach through the strip follow the layout.
    pub(crate) fn refresh_panel_input(&self, document: &RuntimeDocument) {
        let Some((edge, thickness)) = self.dock_band else {
            return;
        };
        let Some(bridge) = self.xshape.as_ref() else {
            return;
        };
        let band = crate::panel_band::band_rect(edge, self.width, self.height, thickness);
        let entries = crate::panel_band::entry_rects(self.layout.as_ref(), document);
        let spans = crate::panel_band::input_spans(edge, self.width, self.height, band, &entries);
        // Identical spans leave the server-side input region unchanged; skip the XShape request.
        if !shape_needs_apply(&self.input_applied, self.window, &spans) {
            return;
        }
        // SAFETY: the window is live on the bridge's display for the app's lifetime.
        if let Err(error) = unsafe { bridge.apply_input_mask(self.window, &spans) } {
            self.input_applied.set(None);
            eprintln!("FLAMEWM_DOCK_INPUT degraded reason={error}");
        }
    }

    /// Rounded popup mask intersected with `clip` (window-local). Used while a slide keeps the
    /// popup on the screen side of the panel edge; the base mask is restored with
    /// `refresh_shape_mask` once the slide lands.
    pub(crate) unsafe fn refresh_shape_mask_clipped(
        &self,
        document: &RuntimeDocument,
        clip: ClipRect,
    ) {
        // A floating taskbar's input shape follows its entries even while the bounding mask is
        // clipped: the clipped mask replaces only the bounding region, never the input region.
        self.refresh_panel_input(document);
        let (Some(cached), Some(bridge)) = (self.cached_paint.as_ref(), self.xshape.as_ref())
        else {
            return;
        };
        let backdrop_radius = backdrop_corner_radius_px(document, self.width, self.height);
        let spans = self.base_shape_spans(&cached.commands, document.ui_scale(), backdrop_radius);
        // The clipped mask replaces the base mask, so the next base refresh must re-apply it.
        self.shape_applied.set(None);
        if let Err(error) = unsafe { bridge.apply_clipped_mask(self.window, spans.as_ref(), clip) }
        {
            self.shape_applied.set(None);
            self.static_shape_applied.set(None);
            eprintln!("FLAMEWM_RENDER_SHAPE_BACKEND degraded reason={error}");
        }
    }
}

/// Latch for the base bounding shape: true when `spans` for `window` differ from what was last
/// applied (and records them). Any other writer of the bounding shape must reset the latch.
pub(crate) fn shape_needs_apply(
    applied: &std::cell::Cell<Option<u64>>,
    window: Window,
    spans: &[(u32, u32, u32)],
) -> bool {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    window.hash(&mut hasher);
    spans.hash(&mut hasher);
    let key = hasher.finish();
    if applied.get() == Some(key) {
        return false;
    }
    applied.set(Some(key));
    true
}
