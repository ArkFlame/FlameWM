//! Pseudo-transparency backdrop for a surface (taskbar, Start popup).
//!
//! No compositing manager exists, so a translucent scene pixel cannot blend with
//! the live desktop. The owner supplies a static ARGB snapshot of what is behind the
//! surface; it is laid into the scene first, and the translucent fills then blend
//! over it. The snapshot is not live: the owner refreshes it on show, move, resize
//! or wallpaper change. Without a backdrop the scene keeps its transparent clear.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use crate::xlib::*;
use crate::xlib_ext::XTranslateCoordinates;

use flamewm_render_core::lower::node_backdrop_clip;

use super::X11App;
use super::window_backdrop::{MirrorFill, MirrorKey};

/// One patch upload: destination top-left, size, and the pixels.
type MirrorPatch = ((i32, i32), (u32, u32), Vec<u32>);

/// Upload work for the retained mirrored fill: only the strips a grow added, or the whole key area.
enum MirrorPlan {
    Patches(Vec<MirrorPatch>),
    Full(Vec<u32>),
}

/// Debug trace for backdrop painting, enabled by `FLAMEWM_DEBUG_BACKDROP=1` (stderr).
/// The message is built only when tracing is enabled, so disabled tracing allocates nothing.
fn trace_paint(message: impl FnOnce() -> String) {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ENABLED.get_or_init(|| std::env::var_os("FLAMEWM_DEBUG_BACKDROP").is_some_and(|v| v == "1"))
    {
        eprintln!("debug backdrop paint {}", message());
    }
}

/// `[r, g, b, a]` bytes per pixel of ARGB words: the layout kept in [`SurfaceBackdrop::rgba`].
pub(crate) fn argb_to_rgba(argb: &[u32]) -> Vec<u8> {
    let mut rgba = vec![0u8; argb.len() * 4];
    for (dst, &w) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(argb) {
        dst.copy_from_slice(&[(w >> 16) as u8, (w >> 8) as u8, w as u8, (w >> 24) as u8]);
    }
    rgba
}

/// The installed pixmap to re-upload into, when it already spans the new snapshot's size.
///
/// A refresh of the same surface keeps its size, so the retained pixmap is reused instead of
/// allocating and freeing a XID per frame. A size change returns `None` and allocates.
pub(crate) fn reusable_pixmap(
    installed: Option<&SurfaceBackdrop>,
    width: u32,
    height: u32,
) -> Option<Pixmap> {
    installed
        .filter(|installed| installed.width == width && installed.height == height)
        .map(|installed| installed.pixmap)
}

/// Whether `installed` already holds exactly these pixels (`rgba`, from [`argb_to_rgba`]) at this size.
pub(crate) fn snapshot_matches(
    installed: &SurfaceBackdrop,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> bool {
    installed.width == width
        && installed.height == height
        && installed.rgba.as_deref() == Some(rgba)
}

/// Retained server pixmap holding one ARGB32 backdrop snapshot.
#[derive(Debug, Clone)]
pub(crate) struct SurfaceBackdrop {
    pub(crate) pixmap: Pixmap,
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Premultiplied RGBA8 copy of the snapshot for the GPU frame, which composites the same
    /// pixels the XRender blit does. `None` when the snapshot has no byte copy.
    pub(crate) rgba: Option<Vec<u8>>,
}

/// Crop geometry: source origin, destination origin, width and height of the copied strip.
type BackdropCrop = ((i32, i32), (i32, i32), u32, u32);

/// Source and destination sub-rect of a retained backdrop that a region restore must copy.
///
/// A region repaint sets the destination clip to the strip before restoring the backdrop, so
/// anything outside it is discarded by the server anyway; copying only the strip keeps the
/// CompositePicture request region-sized instead of spanning the whole surface once per strip.
/// Returns `None` when the region misses the backdrop extent.
fn backdrop_region_crop(
    backdrop: (u32, u32),
    region: super::damage_plan::PixelRegion,
) -> Option<BackdropCrop> {
    let x0 = region.x.max(0);
    let y0 = region.y.max(0);
    let x1 = region
        .x
        .saturating_add(region.width as i32)
        .min(backdrop.0 as i32);
    let y1 = region
        .y
        .saturating_add(region.height as i32)
        .min(backdrop.1 as i32);
    (x1 > x0 && y1 > y0).then_some(((x0, y0), (x0, y0), (x1 - x0) as u32, (y1 - y0) as u32))
}

impl X11App {
    /// Replaces the retained backdrop with `argb` (row-major 0xAARRGGBB, `width * height`
    /// words). The previous pixmap is freed only after the replacement is uploaded. Identical
    /// pixels at the same size keep the retained pixmap and upload nothing. A changed snapshot of
    /// the same size re-uploads into the retained pixmap, so a live refresh keeps its XID and the
    /// source picture cached for it; only a size change allocates a new pixmap and frees the old
    /// one after the upload. Returns whether the retained backdrop changed.
    ///
    /// # Safety
    ///
    /// The app's display must be live and this app must own its drawables.
    pub(crate) unsafe fn set_surface_backdrop(
        &mut self,
        argb: &[u32],
        width: u32,
        height: u32,
    ) -> Result<bool, String> {
        if width == 0 || height == 0 || argb.len() != width as usize * height as usize {
            return Err("surface backdrop: pixel count does not match size".to_string());
        }
        let rgba = argb_to_rgba(argb);
        if self
            .surface_backdrop
            .as_ref()
            .is_some_and(|installed| snapshot_matches(installed, width, height, &rgba))
        {
            return Ok(false);
        }
        if let Some(pixmap) = reusable_pixmap(self.surface_backdrop.as_ref(), width, height) {
            // A failed upload leaves the pixmap untouched, so the retained snapshot stays whole.
            unsafe { self.upload_argb_into_pixmap(pixmap, argb, width, height)? };
            if let Some(installed) = self.surface_backdrop.as_mut() {
                installed.rgba = Some(rgba);
            }
            // The pixmap id is unchanged, so the paint latch cannot prove the backbuffer holds
            // these pixels; clearing it makes the next frame repaint them.
            self.surface_backdrop_painted = None;
            return Ok(true);
        }
        let pixmap = unsafe { self.upload_argb_pixmap(argb, width, height)? };
        self.clear_surface_backdrop();

        self.surface_backdrop = Some(SurfaceBackdrop {
            pixmap,
            width,
            height,
            rgba: Some(rgba),
        });
        Ok(true)
    }

    /// Uploads `argb` (0xAARRGGBB words, `width * height`) into a new 32-bit server pixmap.
    ///
    /// # Safety
    ///
    /// The app's display must be live and this app must own its drawables.
    pub(crate) unsafe fn upload_argb_pixmap(
        &mut self,
        argb: &[u32],
        width: u32,
        height: u32,
    ) -> Result<Pixmap, String> {
        let visual = self.backdrop_argb_visual()?;
        let root = unsafe { XRootWindow(self.display, self.screen) };
        let pixmap = unsafe { XCreatePixmap(self.display, root, width, height, 32) };
        if pixmap == 0 {
            return Err("backdrop: XCreatePixmap failed".to_string());
        }
        if let Err(error) = unsafe { self.upload_argb32_words(pixmap, visual, argb, width, height) }
        {
            unsafe { crate::native::xresource::free_pixmap_raw(self.display, pixmap) };
            return Err(error);
        }
        Ok(pixmap)
    }

    /// Re-uploads `argb` into an existing 32-bit pixmap of `width` x `height`.
    ///
    /// # Safety
    ///
    /// `pixmap` must be a live 32-bit pixmap on this app's display.
    pub(crate) unsafe fn upload_argb_into_pixmap(
        &mut self,
        pixmap: Pixmap,
        argb: &[u32],
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        let visual = self.backdrop_argb_visual()?;
        unsafe { self.upload_argb32_words(pixmap, visual, argb, width, height) }
    }

    /// Like [`Self::upload_argb_pixmap`], but allocates a `capacity`-sized pixmap and uploads only
    /// the `width` x `height` top-left region. The mirrored fill grows inside one allocation.
    ///
    /// # Safety
    ///
    /// The app's display must be live and this app must own its drawables.
    pub(crate) unsafe fn upload_argb_pixmap_sized(
        &mut self,
        argb: &[u32],
        width: u32,
        height: u32,
        capacity: (u32, u32),
    ) -> Result<Pixmap, String> {
        let visual = self.backdrop_argb_visual()?;
        let root = unsafe { XRootWindow(self.display, self.screen) };
        let (cap_w, cap_h) = (capacity.0.max(width).max(1), capacity.1.max(height).max(1));
        let pixmap = unsafe { XCreatePixmap(self.display, root, cap_w, cap_h, 32) };
        if pixmap == 0 {
            return Err("backdrop: XCreatePixmap failed".to_string());
        }
        if let Err(error) = unsafe { self.upload_argb32_words(pixmap, visual, argb, width, height) }
        {
            unsafe { crate::native::xresource::free_pixmap_raw(self.display, pixmap) };
            return Err(error);
        }
        Ok(pixmap)
    }

    /// The ARGB visual the app resolved once at startup. The server's visual set is immutable for
    /// a display, so matching it again on every backdrop upload only costs a round trip.
    pub(crate) fn backdrop_argb_visual(&self) -> Result<*mut Visual, String> {
        self.argb_visual
            .ok_or_else(|| "backdrop: no 32-bit TrueColor visual".to_string())
    }

    /// Frees the retained backdrop, if any. Surfaces without backdrop keep the transparent clear.
    pub(crate) fn clear_surface_backdrop(&mut self) {
        if let Some(backdrop) = self.surface_backdrop.take() {
            unsafe { crate::native::xresource::free_pixmap_raw(self.display, backdrop.pixmap) };
        }
    }

    /// Resized window: fills the whole scene from the last captured snapshot, mirror-extended
    /// from where it sits in root coordinates, so the grown strip continues the existing content
    /// instead of showing the cleared (black) scene.
    ///
    /// One pixmap is retained per origin and capacity. A repaint with the same key blits it; a
    /// grow-only drag uploads just the strips it added, because the mirror of a pixel depends on
    /// its own coordinates and the origin alone, never on the canvas size.
    ///
    /// When `region` is given, the mirror is built exactly as for a full restore but the final
    /// blit copies only that strip, matching the destination clip of a region repaint.
    ///
    /// # Safety
    ///
    /// Must run on the app's display thread.
    unsafe fn paint_mirrored_window_backdrop(
        &mut self,
        region: Option<super::damage_plan::PixelRegion>,
    ) -> Result<(), String> {
        let root = unsafe { XRootWindow(self.display, self.screen) };
        // The desktop publish already caches this translation. Any move arrives as a
        // ConfigureNotify (which clears the cache), and pending events force a fresh query so a
        // queued move is never missed. Mirroring then reuses the same root origin for the repaint.
        let pending = unsafe { XEventsQueued(self.display, QUEUED_AFTER_READING) } > 0;
        let (rx, ry) = match super::render::root_origin_reuse(self.root_origin, pending) {
            Some(origin) => origin,
            None => {
                let (mut x, mut y, mut child) = (0, 0, 0);
                unsafe {
                    XTranslateCoordinates(
                        self.display,
                        self.window,
                        root,
                        0,
                        0,
                        &mut x,
                        &mut y,
                        &mut child,
                    )
                };
                self.root_origin = Some((x, y));
                (x, y)
            }
        };
        let (width, height) = (self.width, self.height);
        let Some(captured_root) = self
            .window_backdrop
            .as_ref()
            .and_then(|s| s.captured.as_ref())
            .map(|captured| captured.root)
        else {
            return Ok(());
        };
        let key = MirrorKey {
            width,
            height,
            origin: (
                i64::from(captured_root.0) - i64::from(rx),
                i64::from(captured_root.1) - i64::from(ry),
            ),
        };
        let retained = self
            .window_backdrop
            .as_ref()
            .and_then(|s| s.mirror.as_ref())
            .map(|fill| (fill.key, fill.capacity, fill.filled, fill.pixmap));
        if let Some((old, _, _, pixmap)) = retained
            && old == key
        {
            return unsafe { self.blit_mirror(pixmap, width, height, region) };
        }
        let plan = {
            let Some(captured) = self
                .window_backdrop
                .as_ref()
                .and_then(|s| s.captured.as_ref())
            else {
                return Ok(());
            };
            let src = (&captured.words, captured.width, captured.height);
            match retained {
                Some((old, capacity, filled, _))
                    if old.origin == key.origin
                        && capacity.0 >= key.width
                        && capacity.1 >= key.height
                        && key.width >= filled.0
                        && key.height >= filled.1 =>
                {
                    // At most the right strip and the bottom strip.
                    let mut strips = Vec::with_capacity(2);
                    if key.width > filled.0 && filled.1 > 0 {
                        let strip_h = filled.1.min(key.height);
                        let w = key.width - filled.0;
                        let words = crate::backdrop::mirror_extend_argb_rect(
                            src.0,
                            src.1,
                            src.2,
                            key.origin,
                            (filled.0, 0, w, strip_h),
                        );
                        strips.push(((filled.0 as i32, 0), (w, strip_h), words));
                    }
                    if key.height > filled.1 {
                        let h = key.height - filled.1;
                        let words = crate::backdrop::mirror_extend_argb_rect(
                            src.0,
                            src.1,
                            src.2,
                            key.origin,
                            (0, filled.1, key.width, h),
                        );
                        strips.push(((0, filled.1 as i32), (key.width, h), words));
                    }
                    MirrorPlan::Patches(strips)
                }
                _ => MirrorPlan::Full(crate::backdrop::mirror_extend_argb(
                    src.0,
                    src.1,
                    src.2,
                    (width, height),
                    key.origin,
                )),
            }
        };
        let visual = self.backdrop_argb_visual()?;
        let (pixmap, capacity, filled) = match (retained, plan) {
            (Some((_, capacity, _, pixmap)), MirrorPlan::Patches(strips)) => {
                for (at, (w, h), words) in strips {
                    unsafe {
                        self.upload_argb32_words_at(pixmap, visual, &words, w, h, at)?;
                    }
                }
                (pixmap, capacity, (width, height))
            }
            (retained, MirrorPlan::Full(words)) => {
                let reuse = retained.filter(|(_, cap, _, _)| cap.0 >= width && cap.1 >= height);
                match reuse {
                    Some((_, capacity, _, pixmap)) => {
                        unsafe {
                            self.upload_argb32_words_at(
                                pixmap,
                                visual,
                                &words,
                                width,
                                height,
                                (0, 0),
                            )?;
                        }
                        (pixmap, capacity, (width, height))
                    }
                    None => {
                        let capacity = super::window_backdrop::mirror_capacity((width, height));
                        let pixmap = unsafe {
                            self.upload_argb_pixmap_sized(&words, width, height, capacity)
                        }?;
                        (pixmap, capacity, (width, height))
                    }
                }
            }
            (None, MirrorPlan::Patches(_)) => {
                return Err("window backdrop: mirror patch without a retained pixmap".to_string());
            }
        };
        self.store_mirror_fill(MirrorFill {
            key,
            capacity,
            filled,
            pixmap,
        });
        unsafe { self.blit_mirror(pixmap, width, height, region) }
    }

    /// Blits a retained mirrored pixmap at its key size, or only `region` of it.
    ///
    /// # Safety
    ///
    /// `pixmap` must be a live depth-32 pixmap on this app's display.
    unsafe fn blit_mirror(
        &mut self,
        pixmap: Pixmap,
        width: u32,
        height: u32,
        region: Option<super::damage_plan::PixelRegion>,
    ) -> Result<(), String> {
        match self.xrender.as_mut() {
            Some(xrender) => {
                match region.and_then(|region| backdrop_region_crop((width, height), region)) {
                    Some((src, dst, width, height)) => unsafe {
                        xrender.blit_argb32_over_from(pixmap, src, dst, width, height)
                    },
                    None if region.is_some() => Ok(()),
                    None => unsafe { xrender.blit_argb32_over(pixmap, 0, 0, width, height) },
                }
            }
            None => Ok(()),
        }
    }

    /// Lays the retained backdrop over the freshly cleared scene (opaque OVER copy), so the
    /// translucent fills painted afterwards blend over the snapshot. No-op without backdrop
    /// or when the scene size no longer matches the snapshot.
    ///
    /// # Safety
    ///
    /// Must run on the app's display thread after `clear_scene`.
    pub(crate) unsafe fn paint_surface_backdrop(&mut self) -> Result<(), String> {
        unsafe { self.paint_surface_backdrop_in(None) }
    }

    /// [`Self::paint_surface_backdrop`] limited to `region` when one is given: a region repaint
    /// restores only the strip it replays instead of compositing the whole surface per strip.
    ///
    /// # Safety
    ///
    /// Must run on the app's display thread after the region's clear, with the destination clip
    /// set to `region`.
    pub(crate) unsafe fn paint_surface_backdrop_in(
        &mut self,
        region: Option<super::damage_plan::PixelRegion>,
    ) -> Result<(), String> {
        let Some(backdrop) = self
            .surface_backdrop
            .as_ref()
            .or(self.window_backdrop_pixmap.as_ref())
        else {
            trace_paint(|| "no-backdrop".to_string());
            return Ok(());
        };
        if backdrop.width != self.width || backdrop.height != self.height {
            trace_paint(|| {
                format!(
                    "size-mismatch backdrop={}x{} scene={}x{}",
                    backdrop.width, backdrop.height, self.width, self.height
                )
            });
            // A resized window keeps the last snapshot where it still covers the scene (until the
            // settled capture lands), so the translucent fill never shows raw transparent pixels.
            let is_window = self.surface_backdrop.is_none();
            if is_window {
                return unsafe { self.paint_mirrored_window_backdrop(region) };
            }
            return Ok(());
        }
        let Some(xrender) = self.xrender.as_mut() else {
            trace_paint(|| "no-xrender".to_string());
            return Ok(());
        };
        match region
            .and_then(|region| backdrop_region_crop((backdrop.width, backdrop.height), region))
        {
            Some((src, dst, width, height)) => {
                trace_paint(|| format!("region-blit {width}x{height}"));
                unsafe { xrender.blit_argb32_over_from(backdrop.pixmap, src, dst, width, height) }
            }
            None if region.is_some() => Ok(()),
            None => {
                trace_paint(|| format!("blit {}x{}", backdrop.width, backdrop.height));
                unsafe {
                    xrender.blit_argb32_over(backdrop.pixmap, 0, 0, backdrop.width, backdrop.height)
                }
            }
        }
    }
}

/// Geometry, blur and effective alpha that shape a node backdrop. The pixels beneath are compared separately, so
/// the cache never depends on the document revision: text edits keep the same backdrop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NodeBackdropKey {
    pub(crate) rect: (i32, i32, u32, u32),
    /// Clipped capture size (w, h); changes with the scene size, so a resize misses.
    pub(crate) clip: (u32, u32),
    pub(crate) radius: u32,
    pub(crate) blur_percent: u8,
    /// Blurred layer opacity. A change must invalidate the cached premultiplied pixmap.
    pub(crate) opacity: u8,
}

/// Fixed-size fingerprint of a captured backdrop source: its byte length and two independent 64-bit
/// lanes over the bytes. The cache keeps this instead of the capture itself, so a retained node costs
/// a few dozen bytes rather than a full-screen RGBA copy. The lanes use different multipliers and
/// rotations, so a false hit needs both to collide on the same length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SourceDigest {
    len: usize,
    lanes: [u64; 2],
}

impl SourceDigest {
    /// Digest of the captured `bytes`. Each 32-byte block feeds four independent multiply chains per
    /// lane, so the multiplies pipeline instead of queueing behind one latency-bound chain; the trailing
    /// bytes fold into the first chain one at a time. Each chain is a bijection of its state for a fixed
    /// input, and the final `mix64` folds keep that, so any single changed byte changes the digest.
    pub(crate) fn of(bytes: &[u8]) -> Self {
        // Lane 0: FNV-1a 64 prime. Lane 1: golden-ratio multiplier with a rotation after each step.
        const PRIME_A: u64 = 0x0000_0100_0000_01b3;
        const PRIME_B: u64 = 0x9e37_79b9_7f4a_7c15;
        let (blocks, tail) = bytes.as_chunks::<32>();
        let mut a = [0xcbf2_9ce4_8422_2325_u64; 4];
        let mut b = [0x243f_6a88_85a3_08d3_u64; 4];
        for block in blocks {
            for (i, chunk) in block.as_chunks::<8>().0.iter().enumerate() {
                let word = u64::from_le_bytes(*chunk);
                a[i] = (a[i] ^ word).wrapping_mul(PRIME_A);
                b[i] = (b[i] ^ word).wrapping_mul(PRIME_B).rotate_left(29);
            }
        }
        for &byte in tail {
            a[0] = (a[0] ^ u64::from(byte)).wrapping_mul(PRIME_A);
            b[0] = (b[0] ^ u64::from(byte))
                .wrapping_mul(PRIME_B)
                .rotate_left(29);
        }
        Self {
            len: bytes.len(),
            lanes: [
                a.into_iter().fold(0, |h, s| mix64(h ^ s)),
                b.into_iter().fold(0, |h, s| mix64(h ^ s)),
            ],
        }
    }
}

/// splitmix64 finaliser: moves the well-mixed high bits of a lane into the low bits.
fn mix64(mut h: u64) -> u64 {
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^ (h >> 31)
}

/// One retained backdrop: the geometry it was blurred with, the digest of the captured pixels beneath
/// it, and the blurred pixmap.
#[derive(Debug)]
struct NodeBackdropEntry {
    key: NodeBackdropKey,
    source: SourceDigest,
    pixmap: Pixmap,
}

/// Retained blurred backdrops per node index, freed when a frame stops painting them.
#[derive(Debug, Default)]
pub(crate) struct NodeBackdropCache {
    entries: HashMap<u32, NodeBackdropEntry>,
    used: HashSet<u32>,
    /// Scratch for pixmaps freed by the last `finish_frame` / `drain`; reused across frames.
    freed: Vec<Pixmap>,
    /// Capture buffer for `paint_node_backdrop`: each check refills it, and it is kept between frames.
    scratch: Vec<u8>,
    /// Set by the planner for one full paint whose command diff proves the backdrops unchanged
    /// (`node_backdrops_proven`). Cleared when that paint ends.
    pub(crate) reuse: bool,
}

impl NodeBackdropCache {
    /// Pixmap for `node` when its entry was blurred from exactly `key` and from pixels whose digest is
    /// `source`.
    pub(crate) fn hit(
        &mut self,
        node: u32,
        key: NodeBackdropKey,
        source: SourceDigest,
    ) -> Option<Pixmap> {
        self.used.insert(node);
        self.entries
            .get(&node)
            .filter(|entry| entry.key == key && entry.source == source)
            .map(|entry| entry.pixmap)
    }

    /// Pixmap for `node` when its entry was blurred from exactly `key`, without comparing pixels.
    /// Region replay uses it: it cannot capture the intermediate scene a blur samples, so the planner
    /// proves that scene unchanged instead (`node_backdrops_replayable`).
    pub(crate) fn cached(&self, node: u32, key: NodeBackdropKey) -> Option<Pixmap> {
        self.entries
            .get(&node)
            .filter(|entry| entry.key == key)
            .map(|entry| entry.pixmap)
    }

    /// Pixmap for `node` on a full paint the planner proved (`reuse`) to sample an unchanged scene,
    /// so the backbuffer capture is skipped. `None` when not proven or no entry matches `key`; the
    /// caller then captures. Marks the node used so `finish_frame` keeps the entry.
    pub(crate) fn reused(&mut self, node: u32, key: NodeBackdropKey) -> Option<Pixmap> {
        if !self.reuse {
            return None;
        }
        self.used.insert(node);
        self.cached(node, key)
    }

    /// Stores `pixmap` for `node` with the digest of the source it was blurred from; returns the
    /// replaced pixmap for the caller to free.
    pub(crate) fn store(
        &mut self,
        node: u32,
        key: NodeBackdropKey,
        source: SourceDigest,
        pixmap: Pixmap,
    ) -> Option<Pixmap> {
        self.used.insert(node);
        self.entries
            .insert(
                node,
                NodeBackdropEntry {
                    key,
                    source,
                    pixmap,
                },
            )
            .map(|old| old.pixmap)
    }

    /// Ends a frame: removes entries not touched this frame and returns their pixmaps to free.
    /// The returned slice is reused storage, valid until the next call.
    pub(crate) fn finish_frame(&mut self) -> &[Pixmap] {
        self.freed.clear();
        let used = &self.used;
        let freed = &mut self.freed;
        self.entries.retain(|node, entry| {
            let keep = used.contains(node);
            if !keep {
                freed.push(entry.pixmap);
            }
            keep
        });
        self.used.clear();
        &self.freed
    }

    /// Removes every entry and returns the pixmaps to free. The returned slice is reused storage.
    pub(crate) fn drain(&mut self) -> &[Pixmap] {
        self.used.clear();
        self.freed.clear();
        let freed = &mut self.freed;
        freed.extend(self.entries.drain().map(|(_, entry)| entry.pixmap));
        &self.freed
    }
}

/// The device rect a node backdrop is painted under: its scaled rect, rounded to whole pixels, at
/// least one pixel wide and high. Shared by the XRender and GPU painters.
pub(crate) fn node_device_rect(
    rect: flamewm_render_core::Rect,
    scale: f32,
) -> (i32, i32, u32, u32) {
    let rect = super::primitives::scale_rect(rect, scale);
    (
        rect.x.round() as i32,
        rect.y.round() as i32,
        rect.width.round().max(1.0) as u32,
        rect.height.round().max(1.0) as u32,
    )
}

/// Whether pixel `(px, py)` (device px) lies inside the node's rounded rect `node`.
fn inside_rounded(px: i32, py: i32, node: (i32, i32, u32, u32), radius: u32) -> bool {
    flamewm_render_core::pixels::inside_node_shape(px, py, node, radius)
}

/// Key of a node mask: clip size, the node rect relative to the clip origin, and the corner radius.
/// The relative rect is part of the key because the shape test depends on where the node sits
/// inside the clip, not only on the clip size.
type MaskKey = (u32, u32, (i32, i32, u32, u32), u32);

thread_local! {
    /// The last node mask built on the display thread. A recompute with an equal key reuses it.
    static NODE_MASK: RefCell<Option<(MaskKey, Vec<bool>)>> = const { RefCell::new(None) };
}

/// Row-major inside-shape flags for every clip pixel. Pixel `(col, row)` of the clip sits at
/// device `(cx + col, cy + row)`, which tests identically against the node rebased to the clip
/// origin, so the mask is a pure function of its key.
fn node_mask(key: MaskKey) -> Vec<bool> {
    let (width, height, node, radius) = key;
    let mut bits = Vec::with_capacity(width as usize * height as usize);
    for row in 0..height as i32 {
        for col in 0..width as i32 {
            bits.push(inside_rounded(col, row, node, radius));
        }
    }
    bits
}

/// Blurred ARGB words for the clipped capture `rgba` (`clip` size), masked by the node's rounded
/// rect: opaque (0xFF alpha) inside the shape, all zero outside it. `opacity` is not applied here;
/// the caller's translucent fill supplies it. `None` for blur 0 or zero opacity.
pub(crate) fn node_backdrop_words(
    rgba: &[u8],
    clip: (i32, i32, u32, u32),
    node: (i32, i32, u32, u32),
    radius: u32,
    blur_percent: u8,
    opacity: u8,
) -> Option<Vec<u32>> {
    if blur_percent == 0 || opacity == 0 {
        return None;
    }
    let (cx, cy, width, height) = clip;
    let mut words =
        crate::backdrop::blurred_argb_words_borrowed(width, height, rgba, 0, blur_percent);
    let key: MaskKey = (
        width,
        height,
        (node.0 - cx, node.1 - cy, node.2, node.3),
        radius,
    );
    NODE_MASK.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.as_ref().is_none_or(|(cached, _)| *cached != key) {
            *cache = Some((key, node_mask(key)));
        }
        if let Some((_, bits)) = cache.as_ref() {
            for (word, &inside) in words.iter_mut().zip(bits) {
                // The blurred wallpaper is opaque inside the rounded shape. The node's translucent
                // fill (`opacity` is its alpha) is painted over it by the caller, so scaling the
                // blur by that alpha too would weight the blur by alpha squared and leave the glass
                // visually unblurred.
                *word = if inside {
                    0xff00_0000 | (*word & 0x00ff_ffff)
                } else {
                    0
                };
            }
        }
    });
    Some(words)
}

impl X11App {
    /// Paints the blurred root pixels under a translucent node's rect at the node's effective
    /// alpha, clipped to its rounded shape. The source is the scene painted so far; each frame
    /// captures the pixels beneath; the blur is reused when they and the geometry are unchanged, so
    /// a text edit above a translucent surface does not re-blur it. Capture failure keeps the plain fill.
    ///
    /// # Safety
    ///
    /// Must run on the app's display thread between `clear_scene` and `present_scene`.
    pub(crate) unsafe fn paint_node_backdrop(
        &mut self,
        node: u32,
        rect: (i32, i32, u32, u32),
        radius: u32,
        blur_percent: u8,
        opacity: u8,
    ) -> Result<(), String> {
        if opacity == 0 || self.xrender.is_none() {
            return Ok(());
        }
        let Some(clip) = node_backdrop_clip(rect, (self.width, self.height)) else {
            return Ok(());
        };
        let key = NodeBackdropKey {
            rect,
            clip: (clip.2, clip.3),
            radius,
            blur_percent,
            opacity,
        };
        // A full paint the planner proved unchanged under this node reuses the stored blur without
        // reading the backbuffer back; otherwise capture and compare the pixels as before.
        let pixmap = match self.node_backdrops.reused(node, key) {
            Some(pixmap) => pixmap,
            None => {
                // The readback lands in the cache's scratch buffer, so a check on an unchanged backdrop
                // allocates nothing and pays only the readback and the digest.
                if crate::backdrop::capture_drawable_rect_into(
                    self.display,
                    u64::from(self.backbuffer),
                    clip,
                    &mut self.node_backdrops.scratch,
                )
                .is_err()
                {
                    return Ok(());
                }
                let source = SourceDigest::of(&self.node_backdrops.scratch);
                match self.node_backdrops.hit(node, key, source) {
                    Some(pixmap) => pixmap,
                    None => {
                        let Some(words) = node_backdrop_words(
                            &self.node_backdrops.scratch,
                            clip,
                            rect,
                            radius,
                            blur_percent,
                            opacity,
                        ) else {
                            return Ok(());
                        };
                        let pixmap = unsafe { self.upload_argb_pixmap(&words, clip.2, clip.3)? };
                        if let Some(old) = self.node_backdrops.store(node, key, source, pixmap) {
                            unsafe { crate::native::xresource::free_pixmap_raw(self.display, old) };
                        }
                        pixmap
                    }
                }
            }
        };
        let Some(xrender) = self.xrender.as_mut() else {
            return Ok(());
        };
        unsafe { xrender.blit_argb32_over(pixmap, clip.0, clip.1, clip.2, clip.3) }
    }

    /// Clip origin and cache key that `paint_node_backdrop` uses for these device parameters, or
    /// `None` when the full paint draws nothing for them (no XRender, zero opacity or blur, or the
    /// rect misses the scene). Mirrors the early returns of `paint_node_backdrop`.
    pub(crate) fn node_backdrop_cache_key(
        &self,
        rect: (i32, i32, u32, u32),
        radius: u32,
        blur_percent: u8,
        opacity: u8,
    ) -> Option<((i32, i32), NodeBackdropKey)> {
        if opacity == 0 || blur_percent == 0 || self.xrender.is_none() {
            return None;
        }
        let clip = node_backdrop_clip(rect, (self.width, self.height))?;
        Some((
            (clip.0, clip.1),
            NodeBackdropKey {
                rect,
                clip: (clip.2, clip.3),
                radius,
                blur_percent,
                opacity,
            },
        ))
    }

    /// Region replay of a node backdrop: blits the blur that the last full paint stored for `node`.
    /// It does not capture the backbuffer, because a region replay holds the final previous frame
    /// there, not the state the blur samples. The planner proves that state unchanged
    /// (`node_backdrops_replayable`), and the key pins rect, radius, blur and opacity. The blit goes
    /// through the destination clip the region sets, so it writes only the region's pixels.
    ///
    /// # Safety
    ///
    /// Same as `paint_node_backdrop`: display thread, between `clear_scene` and `present_scene`.
    pub(crate) unsafe fn paint_node_backdrop_cached(
        &mut self,
        node: u32,
        rect: (i32, i32, u32, u32),
        radius: u32,
        blur_percent: u8,
        opacity: u8,
    ) -> Result<(), String> {
        let Some((origin, key)) = self.node_backdrop_cache_key(rect, radius, blur_percent, opacity)
        else {
            return Ok(());
        };
        let Some(pixmap) = self.node_backdrops.cached(node, key) else {
            return Err("node backdrop has no cached blur".to_owned());
        };
        let Some(xrender) = self.xrender.as_mut() else {
            return Ok(());
        };
        unsafe { xrender.blit_argb32_over(pixmap, origin.0, origin.1, key.clip.0, key.clip.1) }
    }

    /// Frees node backdrops that the finished frame did not paint.
    pub(crate) fn finish_node_backdrops(&mut self) {
        for &pixmap in self.node_backdrops.finish_frame() {
            unsafe { crate::native::xresource::free_pixmap_raw(self.display, pixmap) };
        }
    }

    /// Frees every node backdrop pixmap (teardown).
    pub(crate) fn clear_node_backdrops(&mut self) {
        for &pixmap in self.node_backdrops.drain() {
            unsafe { crate::native::xresource::free_pixmap_raw(self.display, pixmap) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(blur: u8) -> NodeBackdropKey {
        NodeBackdropKey {
            rect: (10, 20, 40, 30),
            clip: (40, 30),
            radius: 6,
            blur_percent: blur,
            opacity: 255,
        }
    }

    #[test]
    fn blur_zero_is_no_backdrop() {
        let rgba = [0x40, 0x80, 0xc0, 255].repeat(16 * 16);
        assert!(node_backdrop_words(&rgba, (0, 0, 16, 16), (0, 0, 16, 16), 0, 0, 255).is_none());
    }

    #[test]
    fn clip_crops_rect_to_scene_and_drops_offscreen() {
        assert_eq!(
            node_backdrop_clip((-5, -3, 20, 10), (100, 100)),
            Some((0, 0, 15, 7))
        );
        assert_eq!(
            node_backdrop_clip((95, 90, 20, 20), (100, 100)),
            Some((95, 90, 5, 10))
        );
        assert_eq!(node_backdrop_clip((100, 0, 5, 5), (100, 100)), None);
        assert_eq!(node_backdrop_clip((0, 0, 0, 5), (100, 100)), None);
    }

    #[test]
    fn node_mask_matches_the_per_pixel_shape_test_across_radii() {
        // Clip-relative masks must equal the device-space per-pixel test they replace.
        let clips = [(0, 0, 40, 30), (-7, 5, 33, 21), (100, 60, 1, 1)];
        let nodes = [
            (0, 0, 40, 30),
            (3, -2, 20, 40),
            (-4, 1, 60, 9),
            (110, 62, 1, 1),
        ];
        for &(cx, cy, w, h) in &clips {
            for &node in &nodes {
                for radius in [0_u32, 1, 2, 3, 6, 10, 15, 40] {
                    let key: MaskKey = (w, h, (node.0 - cx, node.1 - cy, node.2, node.3), radius);
                    let mask = node_mask(key);
                    let mut expected = Vec::new();
                    for row in 0..h as i32 {
                        for col in 0..w as i32 {
                            expected.push(inside_rounded(cx + col, cy + row, node, radius));
                        }
                    }
                    assert_eq!(
                        mask,
                        expected,
                        "clip {:?} node {node:?} radius {radius}",
                        (cx, cy, w, h)
                    );
                }
            }
        }
    }

    #[test]
    fn cached_mask_gives_the_same_words_as_a_fresh_build() {
        let rgba = [0x40, 0x80, 0xc0, 255].repeat(12 * 12);
        let first = node_backdrop_words(&rgba, (0, 0, 12, 12), (0, 0, 12, 12), 6, 50, 255);
        // Same key: served from the cache. A different key in between must rebuild, not reuse.
        let other = node_backdrop_words(&rgba, (0, 0, 12, 12), (2, 2, 8, 8), 3, 50, 255);
        assert_ne!(first, other);
        let again = node_backdrop_words(&rgba, (0, 0, 12, 12), (0, 0, 12, 12), 6, 50, 255);
        assert_eq!(first, again);
    }

    #[test]
    fn rounded_corners_stay_transparent_and_interior_opaque() {
        let rgba = [0x40, 0x80, 0xc0, 255].repeat(12 * 12);
        let words = node_backdrop_words(&rgba, (0, 0, 12, 12), (0, 0, 12, 12), 6, 50, 255)
            .expect("blur on");
        // Premultiplied ARGB: a masked corner must be zero in every channel, not only alpha.
        for corner in [0, 11, 11 * 12, 11 * 12 + 11] {
            assert_eq!(
                words[corner], 0x0000_0000,
                "corner {corner} fully transparent"
            );
        }
        assert_eq!(words[6 * 12 + 6] >> 24, 0xff, "centre kept");
        for word in &words {
            let alpha = word >> 24;
            for shift in [0, 8, 16] {
                assert!(
                    ((word >> shift) & 0xff) <= alpha,
                    "premultiplied: {word:#010x}"
                );
            }
        }
        let square = [0x40, 0x80, 0xc0, 255].repeat(12 * 12);
        let words = node_backdrop_words(&square, (0, 0, 12, 12), (0, 0, 12, 12), 0, 50, 255)
            .expect("blur on");
        assert!(
            words.iter().all(|word| word >> 24 == 0xff),
            "radius 0 is full rect"
        );
    }

    #[test]
    fn translucent_node_blur_is_opaque_under_its_fill() {
        // The node's fill alpha is composited separately, so the blurred layer stays opaque
        // inside the shape at any node opacity. Scaling it here weights the blur by alpha squared.
        let rgba = [0x40, 0x80, 0xc0, 255].repeat(12 * 12);
        let rect = (0, 0, 12, 12);
        assert!(node_backdrop_words(&rgba, rect, rect, 0, 50, 0).is_none());
        for opacity in [13, 41, 255] {
            let words = node_backdrop_words(&rgba, rect, rect, 0, 50, opacity).unwrap();
            assert!(
                words.iter().all(|word| word >> 24 == 255),
                "opacity {opacity}"
            );
            assert_eq!(words[0], 0xff_40_80_c0, "opacity {opacity}");
        }
    }

    #[test]
    fn opacity_change_invalidates_node_backdrop_pixmap() {
        let mut cache = NodeBackdropCache::default();
        let source = vec![1_u8; 16];
        let mut low = key(50);
        low.opacity = 13;
        let mut high = low;
        high.opacity = 128;
        cache.store(3, low, SourceDigest::of(&source), 7);
        assert_eq!(cache.hit(3, high, SourceDigest::of(&source)), None);
        assert_eq!(cache.hit(3, low, SourceDigest::of(&source)), Some(7));
    }

    #[test]
    fn cache_hits_only_on_identical_key_and_source() {
        let mut cache = NodeBackdropCache::default();
        let source = SourceDigest::of(&[1_u8; 16]);
        assert_eq!(cache.store(3, key(80), source, 7), None);
        assert_eq!(
            cache.hit(3, key(80), source),
            Some(7),
            "same geometry and pixels reuse the blur"
        );
        assert_eq!(
            cache.hit(3, key(80), SourceDigest::of(&[2_u8; 16])),
            None,
            "changed pixels beneath miss"
        );
        assert_eq!(cache.hit(3, key(40), source), None, "blur change misses");
        assert_eq!(
            cache.store(3, key(40), source, 8),
            Some(7),
            "replaced pixmap returned"
        );
    }

    #[test]
    fn cache_misses_when_clip_size_changes() {
        let mut cache = NodeBackdropCache::default();
        let source = SourceDigest::of(&[1_u8; 16]);
        let mut resized = key(80);
        resized.clip = (30, 30);
        assert_eq!(cache.store(3, key(80), source, 7), None);
        assert_eq!(
            cache.hit(3, resized, source),
            None,
            "scene resize with same rect misses"
        );
    }

    #[test]
    fn unpainted_nodes_are_pruned_per_frame() {
        let mut cache = NodeBackdropCache::default();
        let zero = SourceDigest::of(&[0]);
        cache.store(1, key(80), zero, 11);
        cache.store(2, key(80), zero, 12);
        cache.finish_frame();
        assert_eq!(cache.hit(1, key(80), zero), Some(11));
        assert_eq!(cache.finish_frame(), &[12]);
        assert_eq!(cache.hit(2, key(80), zero), None);
    }

    #[test]
    fn source_digest_separates_length_and_any_single_byte_change() {
        // Two lanes plus length: a one-byte change, a changed tail byte and a length change must all
        // give different digests, and identical bytes must give identical ones. The indices reach each
        // of the four sub-chains of the first block, the block boundaries, a middle block and the tail.
        let base: Vec<u8> = (0..1000_u32).map(|i| (i * 31 % 251) as u8).collect();
        let digest = SourceDigest::of(&base);
        assert_eq!(digest, SourceDigest::of(&base));
        for index in [0, 7, 8, 16, 24, 31, 32, 500, 991, 999] {
            let mut changed = base.clone();
            changed[index] ^= 0x01;
            assert_ne!(digest, SourceDigest::of(&changed), "byte {index} changed");
        }
        assert_ne!(digest, SourceDigest::of(&base[..999]), "shorter input");
        assert_ne!(
            SourceDigest::of(&[]),
            SourceDigest::of(&[0]),
            "empty vs zero byte"
        );
        assert!(
            std::mem::size_of::<SourceDigest>() <= 32,
            "fixed-size digest"
        );
    }

    fn installed(argb: &[u32], width: u32, height: u32) -> SurfaceBackdrop {
        SurfaceBackdrop {
            pixmap: 1,
            width,
            height,
            rgba: Some(argb_to_rgba(argb)),
        }
    }

    #[test]
    fn argb_to_rgba_keeps_channel_order_and_alpha() {
        assert_eq!(argb_to_rgba(&[0x80_11_22_33]), vec![0x11, 0x22, 0x33, 0x80]);
    }

    #[test]
    fn same_size_snapshot_reuses_installed_pixmap() {
        let argb = [0xff_10_20_30, 0x80_40_50_60, 0xff_00_00_00, 0x00_00_00_00];
        let kept = installed(&argb, 2, 2);
        assert_eq!(reusable_pixmap(Some(&kept), 2, 2), Some(1));
        assert_eq!(
            reusable_pixmap(Some(&kept), 1, 4),
            None,
            "a size change allocates"
        );
        assert_eq!(reusable_pixmap(None, 2, 2), None, "no install allocates");
    }

    #[test]
    fn identical_snapshot_matches_and_any_change_does_not() {
        let argb = [0xff_10_20_30, 0x80_40_50_60, 0xff_00_00_00, 0x00_00_00_00];
        let kept = installed(&argb, 2, 2);
        let same = argb_to_rgba(&argb);
        assert!(
            snapshot_matches(&kept, 2, 2, &same),
            "repeat installs nothing"
        );

        let mut one_pixel = argb;
        one_pixel[3] = 0x01_00_00_00;
        assert!(!snapshot_matches(&kept, 2, 2, &argb_to_rgba(&one_pixel)));
        assert!(
            !snapshot_matches(&kept, 4, 1, &same),
            "size change installs"
        );
        assert!(!snapshot_matches(
            &SurfaceBackdrop { rgba: None, ..kept },
            2,
            2,
            &same
        ));
    }

    /// Scripted sequence of backdrop requests for one surface: each request either repeats the
    /// installed pixels or changes them. Counts the installs (pixmap uploads) it performs.
    #[test]
    fn repeated_backdrop_requests_install_once_per_change() {
        let frames: [[u32; 4]; 6] = [
            [1, 2, 3, 4],
            [1, 2, 3, 4],
            [1, 2, 3, 4],
            [9, 2, 3, 4],
            [9, 2, 3, 4],
            [1, 2, 3, 4],
        ];
        let mut retained: Option<SurfaceBackdrop> = None;
        let mut installs = 0;
        for words in frames {
            let rgba = argb_to_rgba(&words);
            let unchanged = retained
                .as_ref()
                .is_some_and(|kept| snapshot_matches(kept, 2, 2, &rgba));
            if !unchanged {
                installs += 1;
                retained = Some(installed(&words, 2, 2));
            }
        }
        assert_eq!(installs, 3, "one install per distinct consecutive snapshot");
    }
}
