//! Ribbons screensaver frames for the lock background: the animation is rendered
//! on the CPU and returned as straight RGBA8 for the image replace path.
//!
//! Spans the whole lock surface (the root window), which covers every `RandR` output.
//! Per-output independent ribbons are not implemented.
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flamewm_ribbons::{Config, Quality, Rasterizer, Rect, Ribbons};
use flamewm_ui_document::RuntimeImage;

use crate::settings::SaverConfig;

/// Bound the CPU raster size independently of the full-size output buffer.
const HALF_RES_LIMIT: u64 = 1280 * 800;
const FAST_PIXELS: u64 = 1920 * 1080;
/// Default frame interval, approximately 60 Hz.
pub const FRAME_INTERVAL: Duration = Duration::from_nanos(16_666_667);

/// Large or multi-output desktops use a lower cadence to bound raster and upload work.
#[must_use]
pub fn frame_interval(pixels: u64) -> Duration {
    if pixels > FAST_PIXELS {
        FRAME_INTERVAL * 2
    } else {
        FRAME_INTERVAL
    }
}

fn session_seed() -> u64 {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    time ^ SEQUENCE
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

pub struct RibbonFrames {
    ribbons: Ribbons,
    rasterizer: Rasterizer,
    width: u32,
    height: u32,
    started: Instant,
    /// Render targets reused across frames (ping-pong). A slot is reused only when its strong
    /// count is 1, i.e. the pool is the sole owner: every frame handed to a caller is still
    /// readable by that caller, and `Arc::make_mut` clones instead of writing if it is shared.
    /// `render_rgba` overwrites every output pixel, so a reused slot never needs zero-filling.
    pool: Vec<Arc<Vec<u8>>>,
    /// Simulation generation and pool slot of the frame rendered last. Only that slot can hold a
    /// frame that is still current, so a call that finds the generation unchanged returns it
    /// without rasterising again. Several outputs of one size share this renderer, so each
    /// extra output in a tick costs a handle clone instead of a full frame.
    rendered: Option<(u64, usize)>,
}

/// Source name the lock background image is registered under.
pub const SOURCE: &str = "lock-ribbons";

impl RibbonFrames {
    #[must_use]
    pub fn new(width: u32, height: u32, saver: &SaverConfig, now: Instant) -> Self {
        Self::with_seed(width, height, saver, now, session_seed())
    }

    fn with_seed(width: u32, height: u32, saver: &SaverConfig, now: Instant, seed: u64) -> Self {
        let quality = if u64::from(width) * u64::from(height) > HALF_RES_LIMIT {
            Quality::Quarter
        } else {
            Quality::Half
        };
        let config = Config {
            num: saver.num_ribbons,
            width_px: f64::from(saver.ribbon_width_tenths) / 10.0,
            span_rects: vec![Rect {
                x: 0,
                y: 0,
                w: width,
                h: height,
            }],
            seed,
        };
        Self {
            ribbons: Ribbons::new_fluid_style(config, 0.0),
            rasterizer: Rasterizer::new(quality),
            width,
            height,
            started: now,
            pool: vec![Arc::new(vec![0u8; width as usize * height as usize * 4])],
            rendered: None,
        }
    }

    /// Lock-surface size `(width, height)` in pixels, the size every `frame_shared` buffer has.
    #[must_use]
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Renders the animation at `now` into a pooled buffer and returns it shared. No pixel copy
    /// is made: the caller holds an `Arc` to the pooled buffer, and the buffer is rendered into
    /// again only after the caller has dropped its handle. Pair with
    /// `RuntimeDocument::replace_image_for_node_shared` (via `image_rgba8_shared`) so the document
    /// keeps the same allocation instead of copying it.
    pub fn frame_shared(&mut self, now: Instant) -> Arc<Vec<u8>> {
        let t = now.saturating_duration_since(self.started).as_secs_f64();
        self.ribbons.step_to(t);
        let generation = self.ribbons.generation();
        if let Some((drawn, slot)) = self.rendered
            && drawn == generation
        {
            return Arc::clone(&self.pool[slot]);
        }
        let len = self.width as usize * self.height as usize * 4;
        let slot = if let Some(slot) = self.pool.iter().position(|buf| Arc::strong_count(buf) == 1)
        {
            slot
        } else {
            self.pool.push(Arc::new(Vec::new()));
            self.pool.len() - 1
        };
        // Sole owner: `make_mut` returns the buffer in place. Only a shared slot would be cloned,
        // and the slot selection above rules that out, so no held frame is ever written to.
        // The cache is cleared first: if the raster panics, a half-written slot is never reused.
        self.rendered = None;
        let buf = Arc::make_mut(&mut self.pool[slot]);
        buf.resize(len, 0);
        self.rasterizer.render_rgba(&self.ribbons, buf);
        self.rendered = Some((generation, slot));
        Arc::clone(&self.pool[slot])
    }

    /// Renders the animation at `now` as an opaque RGBA image of the lock surface size.
    /// Owned-buffer form for `RuntimeImage` consumers: one copy out of the pooled raster.
    pub fn frame(&mut self, now: Instant) -> RuntimeImage {
        let pixels = Vec::clone(&self.frame_shared(now));
        RuntimeImage {
            source: SOURCE.to_string(),
            width: self.width,
            height: self.height,
            pixels,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn saver() -> SaverConfig {
        SaverConfig::default()
    }

    #[test]
    fn frame_cadence_is_bounded_for_large_desktops() {
        assert_eq!(frame_interval(1920 * 1080), FRAME_INTERVAL);
        assert_eq!(frame_interval(3840 * 2160), FRAME_INTERVAL * 2);
    }

    #[test]
    fn frame_has_surface_size_and_opaque_alpha() {
        let now = Instant::now();
        let mut frames = RibbonFrames::new(160, 90, &saver(), now);
        let image = frames.frame(now + Duration::from_secs(2));
        assert_eq!((image.width, image.height), (160, 90));
        assert_eq!(image.pixels.len(), 160 * 90 * 4);
        assert!(image.pixels.chunks(4).all(|p| p[3] == 255));
    }

    /// The Ribbons frame is the whole background: opaque black with ribbons only. Any
    /// wallpaper, blur or dim would show as a non-black corner or sample on the first frame.
    #[test]
    fn first_frame_is_opaque_black_with_no_wallpaper_or_dim() {
        let now = Instant::now();
        let (w, h) = (160u32, 90u32);
        let mut frames = RibbonFrames::new(w, h, &saver(), now);
        let image = frames.frame(now);
        let at = |x: u32, y: u32| {
            let i = (y as usize * w as usize + x as usize) * 4;
            [
                image.pixels[i],
                image.pixels[i + 1],
                image.pixels[i + 2],
                image.pixels[i + 3],
            ]
        };
        for (x, y) in [
            (0, 0),
            (w - 1, 0),
            (0, h - 1),
            (w - 1, h - 1),
            (w / 2, h / 2),
        ] {
            assert_eq!(
                at(x, y),
                [0, 0, 0, 255],
                "pixel ({x}, {y}) is not opaque black"
            );
        }
    }

    /// Every frame after the first must stay fully opaque: a transparent gap would let the
    /// lock-root colour or a stale wallpaper show through the Ribbons screensaver.
    #[test]
    fn every_animated_frame_pixel_is_opaque() {
        let now = Instant::now();
        let mut frames = RibbonFrames::new(160, 90, &saver(), now);
        for secs in [1u64, 2, 5, 13, 40] {
            let image = frames.frame(now + Duration::from_secs(secs));
            let transparent = image.pixels.chunks(4).filter(|p| p[3] != 255).count();
            assert_eq!(
                transparent, 0,
                "frame at {secs}s has {transparent} non-opaque pixels"
            );
        }
    }

    #[test]
    fn frames_change_as_time_advances() {
        let now = Instant::now();
        let mut frames = RibbonFrames::new(320, 180, &saver(), now);
        let first = frames.frame(now + Duration::from_secs(1));
        let second = frames.frame(now + Duration::from_secs(3));
        assert_ne!(
            first.pixels, second.pixels,
            "ribbons must animate between frames"
        );
    }

    #[test]
    fn big_outputs_use_quarter_resolution() {
        let now = Instant::now();
        assert_eq!(
            RibbonFrames::new(1280, 800, &saver(), now)
                .rasterizer
                .quality(),
            Quality::Half
        );
        assert_eq!(
            RibbonFrames::new(3840, 2160, &saver(), now)
                .rasterizer
                .quality(),
            Quality::Quarter
        );
    }

    /// The render target is allocated once and reused for every frame; a 30 fps screensaver must
    /// not allocate or zero-fill a full-surface raster each tick.
    /// Frames the caller drops before the next tick reuse one raster: no new allocation per frame.
    #[test]
    fn the_raster_pool_is_reused_across_frames() {
        let now = Instant::now();
        let mut frames = RibbonFrames::new(160, 90, &saver(), now);
        let slot = Arc::as_ptr(&frames.pool[0]);
        for secs in [1u64, 2, 3, 4, 5, 10, 20] {
            let image = frames.frame_shared(now + Duration::from_secs(secs));
            assert_eq!(image.len(), 160 * 90 * 4);
            drop(image);
            assert_eq!(frames.pool.len(), 1, "pool grew");
            assert_eq!(Arc::as_ptr(&frames.pool[0]), slot, "raster was reallocated");
        }
    }

    /// Pixels from the shared path are byte-identical to the owned path at the same instant.
    #[test]
    fn shared_and_owned_frames_are_identical() {
        let now = Instant::now();
        let mut shared = RibbonFrames::with_seed(160, 90, &saver(), now, 42);
        let mut owned = RibbonFrames::with_seed(160, 90, &saver(), now, 42);
        for secs in [1u64, 2, 7, 40] {
            let at = now + Duration::from_secs(secs);
            let a = shared.frame_shared(at);
            let b = owned.frame(at);
            assert_eq!(*a, b.pixels, "frame at {secs}s differs");
        }
    }

    /// A second request at an instant that moves no simulation step returns the same frame without
    /// rasterising again, which is what a multi-output tick asks for.
    #[test]
    fn an_unchanged_simulation_reuses_the_last_frame() {
        let now = Instant::now();
        let mut frames = RibbonFrames::new(160, 90, &saver(), now);
        let at = now + Duration::from_secs(1);
        let first = frames.frame_shared(at);
        let again = frames.frame_shared(at);
        assert!(
            Arc::ptr_eq(&first, &again),
            "unchanged state was rasterised again"
        );
        assert_eq!(frames.pool.len(), 1);
    }

    /// A frame the caller still holds is never rendered over, even after later ticks.
    #[test]
    fn a_held_frame_is_never_overwritten() {
        let now = Instant::now();
        let mut frames = RibbonFrames::new(160, 90, &saver(), now);
        let held = frames.frame_shared(now + Duration::from_secs(1));
        let snapshot = Vec::clone(&held);
        let later = frames.frame_shared(now + Duration::from_secs(9));
        assert!(
            !Arc::ptr_eq(&held, &later),
            "held frame's buffer was reused"
        );
        assert_eq!(*held, snapshot, "held frame changed under the caller");
        assert_ne!(*later, snapshot, "ribbons must animate between frames");
    }

    /// The owned `frame()` output does not alias the pool, so mutating it cannot change later frames.
    #[test]
    fn the_handoff_image_does_not_alias_the_pool() {
        let now = Instant::now();
        let mut frames = RibbonFrames::new(160, 90, &saver(), now);
        let first = frames.frame(now + Duration::from_secs(1));
        assert_ne!(first.pixels.as_ptr(), frames.pool[0].as_ptr());
        let mut mutated = first;
        mutated.pixels.fill(0);
        let second = frames.frame(now + Duration::from_secs(2));
        assert_ne!(
            second.pixels, mutated.pixels,
            "a handed-off image must not alias the reusable raster"
        );
    }
}
