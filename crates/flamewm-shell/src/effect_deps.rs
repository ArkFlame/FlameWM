//! Shell-side effect dependency tracking and cached widget setters.
//!
//! Translucent shell surfaces sample the desktop layer through a blur. A pointer
//! event does not change that layer, so no capture or blur is needed until the
//! underlying content generation, the material, or the sampled rect changes.
//! The helpers here keep that decision local to the shell and avoid re-writing
//! document values that are already present.

use flamewm_ui_x11::UiDocumentAccess;

/// Root-space device rect `(x, y, width, height)`.
pub type EffectRect = (i32, i32, u32, u32);

/// Radius the blur samples past the surface edge, in device pixels. The canonical
/// `flamewm_render_core::lower::blur_radius_px` is `blur% / 100 * 24` (f32); this
/// integer form takes its ceiling, so a non-multiple percent expands the traced
/// region by at most one extra pixel. That conservative reach is trace-only and
/// never changes the painted blur. Kept integer-only so pointer events do not format.
#[must_use]
pub fn blur_radius_px(opacity_percent: u8, blur_percent: u8) -> u32 {
    if opacity_percent >= 100 {
        return 0;
    }
    let numerator = u32::from(blur_percent.min(100)) * 24;
    numerator / 100 + u32::from(numerator % 100 != 0)
}

/// Region whose pixels can influence a blurred surface: its rect expanded by
/// the blur radius and clamped to the output. `None` for an empty rect.
#[must_use]
pub fn blur_affected_rect(
    rect: EffectRect,
    opacity_percent: u8,
    blur_percent: u8,
    output: (u32, u32),
) -> Option<EffectRect> {
    if rect.2 == 0 || rect.3 == 0 {
        return None;
    }
    let radius = i32::try_from(blur_radius_px(opacity_percent, blur_percent))
        .unwrap_or(i32::MAX)
        .min(i32::MAX / 4);
    let left = rect.0.saturating_sub(radius).max(0);
    let top = rect.1.saturating_sub(radius).max(0);
    let right = (i32::try_from(rect.2).unwrap_or(i32::MAX))
        .saturating_add(rect.0)
        .saturating_add(radius)
        .min(i32::try_from(output.0).unwrap_or(i32::MAX));
    let bottom = (i32::try_from(rect.3).unwrap_or(i32::MAX))
        .saturating_add(rect.1)
        .saturating_add(radius)
        .min(i32::try_from(output.1).unwrap_or(i32::MAX));
    (right > left && bottom > top)
        .then(|| (left, top, (right - left) as u32, (bottom - top) as u32))
}

/// Inputs that can invalidate an installed backdrop. The generation is bumped
/// only when root-child content actually changed; a hover or a slide does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackdropKey {
    pub rect: EffectRect,
    pub opacity: u8,
    pub blur: u8,
    pub generation: u64,
    /// Live window-backed composition versus the static desktop layer.
    pub live: bool,
}

/// One surface's last installed backdrop. A repeated key costs one comparison.
#[derive(Debug, Default, Clone, Copy)]
pub struct BackdropCache {
    last: Option<BackdropKey>,
}

impl BackdropCache {
    #[must_use]
    pub fn needs_recompose(&self, key: BackdropKey) -> bool {
        // Delegate to the render path's canonical policy. The key carries a root
        // change as a generation bump, and only the live path samples root children.
        let root_changed = self
            .last
            .is_some_and(|old| old.generation != key.generation);
        flamewm_ui_x11::backdrop::recompose_needed(self.last.as_ref(), &key, root_changed, key.live)
    }

    pub fn mark(&mut self, key: BackdropKey) {
        self.last = Some(key);
    }

    #[must_use]
    pub fn installed(&self) -> bool {
        self.last.is_some()
    }

    #[must_use]
    pub fn last_key(&self) -> Option<BackdropKey> {
        self.last
    }

    pub fn clear(&mut self) {
        self.last = None;
    }
}

/// Runs trace-detail work only while the debug gate is open, so a normal dirty tick
/// skips the blur-reach computation without changing the emitted debug message.
#[must_use]
pub fn trace_details<T>(enabled: bool, compute: impl FnOnce() -> T) -> Option<T> {
    enabled.then(compute)
}

/// Borrowed text writer: an unchanged value performs no document mutation and
/// allocates no `String` when the document supports `text_ref`.
#[derive(Debug, Default)]
pub struct TextCache {
    last: Option<String>,
}

impl TextCache {
    /// Returns `true` when the document was written and needs a repaint.
    pub fn set(
        &mut self,
        document: &mut impl UiDocumentAccess,
        id: &str,
        text: &str,
    ) -> Result<bool, String> {
        if self.last.as_deref() == Some(text) {
            return Ok(false);
        }
        document.text_ref(id, text)?;
        self.last = Some(text.to_owned());
        Ok(true)
    }

    pub fn clear(&mut self) {
        self.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_radius_is_bounded_and_zero_for_opaque() {
        assert_eq!(blur_radius_px(100, 100), 0);
        assert_eq!(blur_radius_px(80, 0), 0);
        assert_eq!(blur_radius_px(80, 100), 24);
        assert_eq!(blur_radius_px(80, 80), 20);
    }

    #[test]
    fn blur_radius_is_the_canonical_f32_ceiling() {
        // Canonical: flamewm_render_core::lower::blur_radius_px = blur%/100 * 24.
        for blur in 0..=100u8 {
            let canonical = f32::from(blur) / 100.0 * 24.0;
            assert_eq!(blur_radius_px(80, blur), canonical.ceil() as u32);
        }
        assert_eq!(blur_radius_px(100, 100), 0);
    }

    #[test]
    fn blur_region_expands_and_clamps_to_the_output() {
        assert_eq!(
            blur_affected_rect((-4, 10, 20, 30), 80, 100, (200, 100)),
            Some((0, 0, 40, 64))
        );
        assert_eq!(
            blur_affected_rect((10, 10, 20, 30), 100, 100, (200, 100)),
            Some((10, 10, 20, 30))
        );
        assert_eq!(blur_affected_rect((0, 0, 0, 0), 80, 100, (200, 100)), None);
    }

    #[test]
    fn backdrop_cache_ignores_hover_and_reacts_to_content_or_material() {
        let key = BackdropKey {
            rect: (0, 0, 80, 32),
            opacity: 80,
            blur: 50,
            generation: 3,
            live: false,
        };
        let mut cache = BackdropCache::default();
        assert_eq!(cache.last_key(), None);
        assert!(cache.needs_recompose(key));
        cache.mark(key);
        assert_eq!(cache.last_key(), Some(key));
        assert!(!cache.needs_recompose(key));
        assert!(!cache.needs_recompose(BackdropKey {
            rect: key.rect,
            ..key
        }));
        assert!(cache.needs_recompose(BackdropKey {
            generation: 4,
            ..key
        }));
        assert!(cache.needs_recompose(BackdropKey { blur: 51, ..key }));
        assert!(cache.needs_recompose(BackdropKey { live: true, ..key }));
        cache.clear();
        assert_eq!(cache.last_key(), None);
        assert!(cache.needs_recompose(key));
    }

    #[test]
    fn backdrop_cache_matches_canonical_recompose_policy() {
        use flamewm_ui_x11::backdrop::recompose_needed;
        let base = BackdropKey {
            rect: (0, 0, 80, 32),
            opacity: 80,
            blur: 40,
            generation: 0,
            live: false,
        };
        let mut cache = BackdropCache::default();
        assert_eq!(
            cache.needs_recompose(base),
            recompose_needed(None, &base, false, false)
        );
        for live in [false, true] {
            for generation in 0..=3u64 {
                let key = BackdropKey {
                    live,
                    generation: if live { generation } else { 0 },
                    ..base
                };
                for previous_live in [false, true] {
                    for previous_generation in 0..=3u64 {
                        let previous = BackdropKey {
                            live: previous_live,
                            generation: if previous_live {
                                previous_generation
                            } else {
                                0
                            },
                            ..base
                        };
                        cache.mark(previous);
                        let root_changed = previous.generation != key.generation;
                        assert_eq!(
                            cache.needs_recompose(key),
                            recompose_needed(Some(&previous), &key, root_changed, key.live),
                            "{previous:?} -> {key:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn trace_details_compute_only_when_enabled() {
        let mut calls = 0;
        assert_eq!(
            trace_details(false, || {
                calls += 1;
                7
            }),
            None
        );
        assert_eq!(calls, 0);
        assert_eq!(
            trace_details(true, || {
                calls += 1;
                7
            }),
            Some(7)
        );
        assert_eq!(calls, 1);
    }

    #[derive(Default)]
    struct CountDoc {
        writes: usize,
        borrowed: usize,
        last: String,
    }

    impl UiDocumentAccess for CountDoc {
        fn text(&mut self, id: &str, text: String) -> Result<(), String> {
            let _ = id;
            self.writes += 1;
            self.last = text;
            Ok(())
        }

        fn text_ref(&mut self, id: &str, text: &str) -> Result<(), String> {
            self.borrowed += 1;
            self.text(id, text.to_owned())
        }

        fn image_rgb8(
            &mut self,
            _id: &str,
            _image: flamewm_ui_x11::RuntimeImage,
        ) -> Result<(), String> {
            Ok(())
        }

        fn image_rgba8(
            &mut self,
            _id: &str,
            _image: flamewm_ui_x11::RuntimeImage,
        ) -> Result<(), String> {
            Ok(())
        }

        fn visible(&mut self, _id: &str, _visible: bool) -> Result<(), String> {
            Ok(())
        }

        fn toggle(
            &mut self,
            _track_id: &str,
            _knob_id: &str,
            _checked: bool,
        ) -> Result<(), String> {
            Ok(())
        }

        fn position(&mut self, _id: &str, _left: f32, _top: f32) -> Result<(), String> {
            Ok(())
        }

        fn size(&mut self, _id: &str, _width: f32, _height: f32) -> Result<(), String> {
            Ok(())
        }

        fn background(&mut self, _id: &str, _color: flamewm_ui_x11::UiColor) -> Result<(), String> {
            Ok(())
        }

        fn border(&mut self, _id: &str, _color: flamewm_ui_x11::UiColor) -> Result<(), String> {
            Ok(())
        }

        fn foreground(&mut self, _id: &str, _color: flamewm_ui_x11::UiColor) -> Result<(), String> {
            Ok(())
        }

        fn background_clear(&mut self, _id: &str) -> Result<(), String> {
            Ok(())
        }

        fn border_clear(&mut self, _id: &str) -> Result<(), String> {
            Ok(())
        }

        fn foreground_clear(&mut self, _id: &str) -> Result<(), String> {
            Ok(())
        }

        fn font_size(&mut self, _id: &str, _size_px: f32) -> Result<(), String> {
            Ok(())
        }

        fn font_weight(&mut self, _id: &str, _weight: u16) -> Result<(), String> {
            Ok(())
        }

        fn overflow(
            &mut self,
            _id: &str,
            _x: flamewm_ui_x11::Overflow,
            _y: flamewm_ui_x11::Overflow,
        ) -> Result<(), String> {
            Ok(())
        }

        fn layer(
            &mut self,
            _id: &str,
            _layer: flamewm_ui_core::style::UiLayer,
        ) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn text_cache_writes_only_changed_values() {
        let mut doc = CountDoc::default();
        let mut cache = TextCache::default();
        assert!(cache.set(&mut doc, "clock-time", "12:00").unwrap());
        assert!(!cache.set(&mut doc, "clock-time", "12:00").unwrap());
        assert_eq!(doc.writes, 1);
        assert_eq!(doc.borrowed, 1);
        cache.set(&mut doc, "clock-time", "12:01").unwrap();
        assert_eq!(doc.writes, 2);
        cache.clear();
        cache.set(&mut doc, "clock-time", "12:01").unwrap();
        assert_eq!(doc.writes, 3);
        assert_eq!(doc.last, "12:01");
    }
}
