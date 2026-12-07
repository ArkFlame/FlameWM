//! Desktop-layer capture: the blurred backdrop that translucent chrome blends over.

use super::*;

use smithay::backend::renderer::utils::RendererSurfaceStateUserData;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::{TraversalAction, with_surface_tree_downward};

/// Masks a straight-RGBA popup tile to the popup's rounded silhouette: every pixel outside the arc
/// gets alpha 0 and the antialiased ring gets partial alpha, so the live scene beneath (windows
/// included) shows through the corners. `radius` is in the tile's own pixels. Radius 0 is a no-op.
pub(super) fn round_popup_rgba(rgba: &mut [u8], width: usize, height: usize, radius: u32) {
    if radius == 0 || width == 0 || height == 0 {
        return;
    }
    let (w, h) = (width as f32, height as f32);
    let r = (radius as f32).min(w / 2.0).min(h / 2.0);
    for (index, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (index % width, index / width);
        let (lx, ly) = (x as f32 + 0.5, y as f32 + 0.5);
        let cx = lx.clamp(r, w - r);
        let cy = ly.clamp(r, h - r);
        let dist = ((lx - cx).powi(2) + (ly - cy).powi(2)).sqrt();
        let coverage = (r + 0.5 - dist).clamp(0.0, 1.0);
        if coverage < 1.0 {
            px[3] = (px[3] as f32 * coverage).round() as u8;
        }
    }
}

/// What the compositor draws beneath one unmanaged (XWayland override-redirect) surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BackdropTile {
    /// Nothing: the surface's own pixels composite over the real scene (windows included).
    None,
    /// A Dock: the captured scene beneath its strut, clipped by the dock's pill.
    Dock,
    /// A translucent popup's blurred-desktop tile, masked to this corner radius (device px).
    Popup(u8),
}

/// Decides the tile under an unmanaged surface. A popup gets a tile only when it publishes a corner
/// radius, which is the signal that it carries a translucent backdrop. The tile is masked to that
/// radius, so its corners are transparent and show the scene beneath. A popup without a radius (an
/// opaque one, or one whose backdrop the shell supplies in its own pixels) gets no tile: an opaque
/// desktop tile under it would show the wallpaper where the popup's own corners are transparent.
pub(super) fn unmanaged_backdrop_tile(
    below: bool,
    capture: bool,
    flat: bool,
    strut: bool,
    radius: u8,
) -> BackdropTile {
    if below || capture || flat {
        BackdropTile::None
    } else if strut {
        BackdropTile::Dock
    } else if radius > 0 {
        BackdropTile::Popup(radius)
    } else {
        BackdropTile::None
    }
}

/// A popup's client surface with its declared opaque region ignored. A client may mark its whole
/// rectangle opaque while its corners are transparent. The renderer then skips redrawing what lies
/// beneath that rectangle, and the stale framebuffer shows the desktop through the corners. A popup
/// is translucent by design, so it promises no opaque area and the windows beneath always composite.
pub struct TranslucentPopupElement {
    inner: smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<GlowRenderer>,
}

impl TranslucentPopupElement {
    pub fn new(
        inner: smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<
            GlowRenderer,
        >,
    ) -> Self {
        Self { inner }
    }
}

impl smithay::backend::renderer::element::Element for TranslucentPopupElement {
    fn id(&self) -> &smithay::backend::renderer::element::Id {
        self.inner.id()
    }

    fn current_commit(&self) -> smithay::backend::renderer::utils::CommitCounter {
        self.inner.current_commit()
    }

    fn geometry(&self, scale: smithay::utils::Scale<f64>) -> Rectangle<i32, Physical> {
        self.inner.geometry(scale)
    }

    fn src(&self) -> Rectangle<f64, smithay::utils::Buffer> {
        self.inner.src()
    }

    fn transform(&self) -> smithay::utils::Transform {
        self.inner.transform()
    }

    fn damage_since(
        &self,
        scale: smithay::utils::Scale<f64>,
        commit: Option<smithay::backend::renderer::utils::CommitCounter>,
    ) -> smithay::backend::renderer::utils::DamageSet<i32, Physical> {
        self.inner.damage_since(scale, commit)
    }

    fn opaque_regions(
        &self,
        _scale: smithay::utils::Scale<f64>,
    ) -> smithay::backend::renderer::utils::OpaqueRegions<i32, Physical> {
        smithay::backend::renderer::utils::OpaqueRegions::default()
    }

    fn alpha(&self) -> f32 {
        self.inner.alpha()
    }

    fn kind(&self) -> smithay::backend::renderer::element::Kind {
        self.inner.kind()
    }
}

impl smithay::backend::renderer::element::RenderElement<GlowRenderer> for TranslucentPopupElement {
    fn underlying_storage(
        &self,
        renderer: &mut GlowRenderer,
    ) -> Option<smithay::backend::renderer::element::UnderlyingStorage<'_>> {
        self.inner.underlying_storage(renderer)
    }

    fn draw(
        &self,
        frame: &mut smithay::backend::renderer::glow::GlowFrame<'_, '_>,
        src: Rectangle<f64, smithay::utils::Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), smithay::backend::renderer::gles::GlesError> {
        self.inner.draw(frame, src, dst, damage, opaque_regions)
    }
}

/// and a rubber-band drag commits the desktop surface on every motion; the trailing wake
/// ([`schedule_desktop_wake`]) recaptures the final state once the burst settles.
pub(super) const DESKTOP_RECAPTURE_INTERVAL: Duration = Duration::from_millis(100);

/// The blurred desktop is kept at 1/`DESKTOP_SCALE` linear size. It only shows as a soft tint under
/// chrome, so the quarter-size copy is visually equivalent at 1/16 of the resident bytes.
pub(super) const DESKTOP_SCALE: usize = 4;
/// Output rows read back and box-averaged per step, so the full-output readback is never resident.
/// Must be a multiple of `DESKTOP_SCALE` so each strip covers whole stored rows.
pub(super) const DESKTOP_STRIP_ROWS: usize = 32;

/// Stored (downscaled) size of a `size` output capture.
pub(super) fn stored_size(size: (usize, usize)) -> (usize, usize) {
    (
        size.0.div_ceil(DESKTOP_SCALE).max(1),
        size.1.div_ceil(DESKTOP_SCALE).max(1),
    )
}

/// Whether `FLAMEWM_BACKDROP_PROFILE` is set. Read once; every profiling path checks it first.
fn profile_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("FLAMEWM_BACKDROP_PROFILE").is_some())
}

/// Per-phase wall time of one recapture, printed as one stderr line when profiling is enabled.
/// Disabled, it holds no clock and no buckets, so each `split` is a single branch.
pub(super) struct PhaseClock {
    last: Option<Instant>,
    start: Option<Instant>,
    phases: Vec<(&'static str, Duration)>,
}

impl PhaseClock {
    pub(super) fn start() -> Self {
        let now = profile_enabled().then(Instant::now);
        Self {
            last: now,
            start: now,
            phases: Vec::new(),
        }
    }

    /// Adds the time since the previous split to the `name` bucket. Repeated names accumulate.
    pub(super) fn split(&mut self, name: &'static str) {
        let Some(last) = self.last else { return };
        let now = Instant::now();
        let elapsed = now - last;
        self.last = Some(now);
        match self.phases.iter_mut().find(|(phase, _)| *phase == name) {
            Some((_, total)) => *total += elapsed,
            None => self.phases.push((name, elapsed)),
        }
    }

    /// Profiling only: closes the `render` bucket, then blocks until the GPU has finished the queued scene so
    /// the wait lands in `gpu_wait` and `copy`/`map` measure the readback alone. A disabled clock returns at
    /// once and the pipeline is never stalled.
    pub(super) fn gpu_wait(&mut self, sync: &smithay::backend::renderer::sync::SyncPoint) {
        if self.last.is_none() {
            return;
        }
        self.split("render");
        let _ = sync.wait();
        self.split("gpu_wait");
    }

    /// Emits the breakdown and restarts the clock, so time spent outside the split calls is not hidden.
    pub(super) fn report(&self, rows: usize) {
        let Some(start) = self.start else { return };
        let mut line = format!(
            "BACKDROP_PHASE total_us={} rows={rows}",
            start.elapsed().as_micros()
        );
        for (name, elapsed) in &self.phases {
            line.push_str(&format!(" {name}_us={}", elapsed.as_micros()));
        }
        eprintln!("{line}");
    }
}

pub(super) struct DesktopBackdrop {
    /// Output size the capture stands for; the pixels are stored at [`stored_size`] of it.
    pub(super) width: usize,
    pub(super) height: usize,
    /// Commit fingerprint of every surface the capture drew (a superset: see
    /// `collect_desktop_commits`). A wallpaper repaint is a new commit on its surface, so it
    /// changes this and triggers a recapture.
    pub(super) commits: Vec<CommitCounter>,
    pub(super) pixels: Vec<u8>,
    /// Bumped by every capture, so a titlebar knows its uploaded copy is stale.
    pub(super) generation: u64,
    pub(super) captured_at: Instant,
}

/// Samples a reduced capture of a `src` physical-pixel region into a `w` x `h` logical buffer. The
/// logical `origin` and size map to physical pixels at `scale`, clamped to the region's edges.
/// Bilinear in stored-pixel space, clamped to the edges. The column indices and weights depend only
/// on `x`, so they are computed once instead of once per row, and each row's two source rows and
/// weight are hoisted out of the pixel loop, and the vertical blend is done once per row, so a pixel
/// costs one horizontal lerp per channel. Fixed-point (10-bit weights). Matches the per-pixel reference to within 1 per byte
/// (float rounding order).
pub(super) fn crop_capture(
    pixels: &[u8],
    src: (usize, usize),
    origin: (i32, i32),
    w: usize,
    h: usize,
    scale: f64,
) -> Vec<u8> {
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let (sw, sh) = stored_size(src);
    let stored_scale = DESKTOP_SCALE as f32;
    let scale = scale as f32;
    // Per column: byte offsets of the two source pixels and the horizontal weight.
    let columns: Vec<(usize, usize, u32)> = (0..w)
        .map(|x| {
            let ox = ((origin.0 + x as i32) as f32 * scale).clamp(0.0, (src.0 as i32 - 1) as f32);
            let fx = ((ox + 0.5) / stored_scale - 0.5).clamp(0.0, (sw - 1) as f32);
            let x0 = fx as usize;
            (
                x0 * 4,
                (x0 + 1).min(sw - 1) * 4,
                ((fx - x0 as f32) * 1024.0 + 0.5) as u32,
            )
        })
        .collect();
    let mut out = vec![0_u8; w * h * 4];
    // Only the stored columns the output samples are blended: a narrow bar on a wide output
    // otherwise blended the whole stored row per row. Column offsets are monotonic in x.
    let base = columns.first().map_or(0, |column| column.0.min(column.1));
    let end = columns
        .last()
        .map_or(base, |column| column.0.max(column.1) + 4);
    // The two source rows of an output row blended vertically, one value per sampled column.
    let mut blended = vec![0_u32; end - base];
    for (y, out_row) in out.chunks_exact_mut(w * 4).enumerate() {
        // Output pixel centre mapped into stored space, clamped to the output edges.
        let oy = ((origin.1 + y as i32) as f32 * scale).clamp(0.0, (src.1 as i32 - 1) as f32);
        let fy = ((oy + 0.5) / stored_scale - 0.5).clamp(0.0, (sh - 1) as f32);
        let y0 = fy as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let ty = ((fy - y0 as f32) * 1024.0 + 0.5) as u32;
        let top_row = &pixels[y0 * sw * 4..(y0 + 1) * sw * 4];
        let bottom_row = &pixels[y1 * sw * 4..(y1 + 1) * sw * 4];
        // 10-bit fixed point: a blended sample is at most 255 << 10, so the horizontal blend
        // (<= 255 << 20) fits u32 and one shift rounds it.
        for ((value, &top), &bottom) in blended
            .iter_mut()
            .zip(&top_row[base..end])
            .zip(&bottom_row[base..end])
        {
            *value = u32::from(top) * (1024 - ty) + u32::from(bottom) * ty;
        }
        let (pixels4, _) = out_row.as_chunks_mut::<4>();
        for (pixel, &(i0, i1, tx)) in pixels4.iter_mut().zip(&columns) {
            for (c, value) in pixel.iter_mut().enumerate() {
                let sample = blended[i0 - base + c] * (1024 - tx) + blended[i1 - base + c] * tx;
                *value = ((sample + (1 << 19)) >> 20) as u8;
            }
        }
    }
    out
}

/// The original per-pixel formulation, kept as the reference `crop_capture` must match exactly.
#[cfg(test)]
fn crop_capture_reference(
    pixels: &[u8],
    src: (usize, usize),
    origin: (i32, i32),
    w: usize,
    h: usize,
    scale: f64,
) -> Vec<u8> {
    let (sw, sh) = stored_size(src);
    let stored_scale = DESKTOP_SCALE as f32;
    let scale = scale as f32;
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let oy = ((origin.1 + y as i32) as f32 * scale).clamp(0.0, (src.1 as i32 - 1) as f32);
        let fy = ((oy + 0.5) / stored_scale - 0.5).clamp(0.0, (sh - 1) as f32);
        for x in 0..w {
            let ox = ((origin.0 + x as i32) as f32 * scale).clamp(0.0, (src.0 as i32 - 1) as f32);
            let fx = ((ox + 0.5) / stored_scale - 0.5).clamp(0.0, (sw - 1) as f32);
            let (x0, y0) = (fx as usize, fy as usize);
            let (x1, y1) = ((x0 + 1).min(sw - 1), (y0 + 1).min(sh - 1));
            let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
            let at = |x: usize, y: usize, c: usize| f32::from(pixels[(y * sw + x) * 4 + c]);
            for c in 0..4 {
                let top = at(x0, y0, c) + (at(x1, y0, c) - at(x0, y0, c)) * tx;
                let bottom = at(x0, y1, c) + (at(x1, y1, c) - at(x0, y1, c)) * tx;
                out.push((top + (bottom - top) * ty).round().clamp(0.0, 255.0) as u8);
            }
        }
    }
    out
}

#[cfg(test)]
mod crop_tests {
    use super::*;

    fn noise(len: usize) -> Vec<u8> {
        let mut state = 0x9E37_79B9_u32;
        (0..len)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 24) as u8
            })
            .collect()
    }

    #[test]
    fn crop_capture_matches_the_per_pixel_reference() {
        for (src, origin, w, h, scale) in [
            ((203, 117), (0, 0), 203, 117, 1.0),
            ((203, 117), (-5, -3), 190, 110, 1.0),
            ((200, 120), (7, 9), 61, 44, 1.5),
            ((64, 64), (0, 0), 1, 1, 1.0),
            ((1, 1), (0, 0), 7, 5, 2.0),
            ((257, 31), (250, 20), 40, 30, 1.25),
        ] {
            let (sw, sh) = stored_size(src);
            let pixels = noise(sw * sh * 4);
            let fast = crop_capture(&pixels, src, origin, w, h, scale);
            let slow = crop_capture_reference(&pixels, src, origin, w, h, scale);
            assert_eq!(fast.len(), slow.len(), "{src:?} {w}x{h}");
            let worst = fast
                .iter()
                .zip(&slow)
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap_or(0);
            assert!(
                worst <= 1,
                "src {src:?} origin {origin:?} {w}x{h} scale {scale}: off by {worst}"
            );
        }
    }

    #[test]
    fn empty_output_is_empty() {
        let pixels = noise(4 * 4 * 4);
        assert_eq!(
            crop_capture(&pixels, (16, 16), (0, 0), 0, 5, 1.0),
            Vec::<u8>::new()
        );
        assert_eq!(
            crop_capture(&pixels, (16, 16), (0, 0), 5, 0, 1.0),
            Vec::<u8>::new()
        );
    }
}

/// Half- and quarter-size render targets for the GPU downscale, reused while the capture size is unchanged.
struct ReduceTargets {
    dims: (usize, usize),
    half: GlesTexture,
    quarter: GlesTexture,
}

thread_local! {
    static REDUCE_TARGETS: std::cell::RefCell<Option<ReduceTargets>> = const { std::cell::RefCell::new(None) };
}

/// Draws `source` into `target` at exactly half size. Linear filtering samples the midpoint of every 2x2
/// block, which is that block's box average; texels past `source_size` clamp to the edge.
fn halve(
    renderer: &mut GlowRenderer,
    source: &GlesTexture,
    source_size: (usize, usize),
    target: &mut GlesTexture,
    target_size: (usize, usize),
) -> Result<(), Box<dyn Error>> {
    use smithay::backend::renderer::{Frame as _, Renderer as _};
    let size = Size::<i32, Physical>::from((target_size.0 as i32, target_size.1 as i32));
    let mut bound = renderer.bind(target)?;
    let mut frame = renderer.render(&mut bound, size, Transform::Normal)?;
    let dst = Rectangle::<i32, Physical>::from_size(size);
    let src = Rectangle::<f64, Buffer>::from_size(Size::from((
        source_size.0 as f64,
        source_size.1 as f64,
    )));
    frame.render_texture_from_to(source, src, dst, &[dst], &[], Transform::Normal, 1.0)?;
    // Same GL context as the readback that follows, so the fence need not be waited on.
    let _ = frame.finish()?;
    Ok(())
}

/// Box-averages `texture` to the stored size. The whole 4x4 blocks are averaged on the GPU (two exact 2x2
/// halvings, so no sample ever leaves the texture) and only the quarter-size result is read back: 16x fewer
/// bytes cross to the CPU than the strip readback. A partial last column or row (at most 3 pixels, absent when
/// the size is divisible by 4) is averaged on the CPU from a tiny readback with the same rounding.
fn read_reduced_gpu(
    renderer: &mut GlowRenderer,
    texture: &mut GlesTexture,
    dims: (usize, usize),
    clock: &mut PhaseClock,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let (sw, sh) = stored_size(dims);
    let (fw, fh) = (dims.0 / DESKTOP_SCALE, dims.1 / DESKTOP_SCALE);
    if fw == 0 || fh == 0 {
        return Err("capture smaller than one block".into());
    }
    let mut targets = match REDUCE_TARGETS.take() {
        Some(targets) if targets.dims == dims => targets,
        _ => {
            let mut make = |w: usize, h: usize| {
                renderer.create_buffer(
                    Fourcc::Abgr8888,
                    Size::<i32, Buffer>::from((w as i32, h as i32)),
                )
            };
            ReduceTargets {
                dims,
                half: make(2 * fw, 2 * fh)?,
                quarter: make(fw, fh)?,
            }
        }
    };
    halve(
        renderer,
        texture,
        (4 * fw, 4 * fh),
        &mut targets.half,
        (2 * fw, 2 * fh),
    )?;
    halve(
        renderer,
        &targets.half,
        (2 * fw, 2 * fh),
        &mut targets.quarter,
        (fw, fh),
    )?;
    clock.split("gpu_downscale");
    let mut stored = vec![0u8; sw * sh * 4];
    {
        let target = renderer.bind(&mut targets.quarter)?;
        let region =
            Rectangle::<i32, Buffer>::new(Point::from((0, 0)), Size::from((fw as i32, fh as i32)));
        // Same `Argb8888` request as the CPU path (see `read_reduced_cpu`): straight RGBA bytes.
        let mapping = renderer.copy_framebuffer(&target, region, Fourcc::Argb8888)?;
        clock.split("copy");
        let bytes = renderer.map_texture(&mapping)?;
        clock.split("map");
        if bytes.len() != fw * fh * 4 {
            return Err("quarter readback has an unexpected size".into());
        }
        for (row, source) in bytes.chunks_exact(fw * 4).enumerate() {
            stored[row * sw * 4..][..fw * 4].copy_from_slice(source);
        }
    }
    let target = renderer.bind(texture)?;
    let rest_rows = dims.1 - 4 * fh;
    if rest_rows > 0 {
        // Bottom rows, full width: one stored row, including the corner block.
        let region = Rectangle::<i32, Buffer>::new(
            Point::from((0, (4 * fh) as i32)),
            Size::from((dims.0 as i32, rest_rows as i32)),
        );
        let mapping = renderer.copy_framebuffer(&target, region, Fourcc::Argb8888)?;
        let strip = renderer.map_texture(&mapping)?;
        downscale_strip(strip, (dims.0, 4 * fh, rest_rows), &mut stored, (sw, sh));
    }
    let rest_cols = dims.0 - 4 * fw;
    if rest_cols > 0 {
        // Right columns above the bottom remainder: one stored column of whole 4-row blocks.
        let region = Rectangle::<i32, Buffer>::new(
            Point::from((4 * fw as i32, 0)),
            Size::from((rest_cols as i32, (4 * fh) as i32)),
        );
        let mapping = renderer.copy_framebuffer(&target, region, Fourcc::Argb8888)?;
        let strip = renderer.map_texture(&mapping)?;
        let count = (DESKTOP_SCALE * rest_cols) as u32;
        for sy in 0..fh {
            let mut sum = [0u32; 4];
            for y in sy * DESKTOP_SCALE..(sy + 1) * DESKTOP_SCALE {
                let row = &strip[y * rest_cols * 4..(y + 1) * rest_cols * 4];
                for pixel in row.as_chunks::<4>().0 {
                    for (total, byte) in sum.iter_mut().zip(pixel) {
                        *total += u32::from(*byte);
                    }
                }
            }
            let at = (sy * sw + fw) * 4;
            for (out, total) in stored[at..at + 4].iter_mut().zip(sum) {
                *out = ((total + count / 2) / count) as u8;
            }
        }
    }
    clock.split("remainder");
    drop(target);
    REDUCE_TARGETS.set(Some(targets));
    Ok(stored)
}

/// Reduced copy of `texture` for the blur: GPU downscale, falling back to the CPU strip path on any error.
pub(super) fn read_reduced(
    renderer: &mut GlowRenderer,
    texture: &mut GlesTexture,
    dims: (usize, usize),
    clock: &mut PhaseClock,
) -> Result<Vec<u8>, Box<dyn Error>> {
    // Measured against the CPU path on 55 live captures (1180x641 and 1350x641): at most 1 level per byte
    // apart, from rounding twice, and no byte off by more than 2.
    match read_reduced_gpu(renderer, texture, dims, clock) {
        Ok(stored) => Ok(stored),
        Err(_) => read_reduced_cpu(renderer, texture, dims, clock),
    }
}

/// CPU fallback: reads the `dims` region of `texture` back in [`DESKTOP_STRIP_ROWS`] strips and box-averages
/// each into the reduced image, so only one strip of full-size pixels is ever resident.
fn read_reduced_cpu(
    renderer: &mut GlowRenderer,
    texture: &mut GlesTexture,
    dims: (usize, usize),
    clock: &mut PhaseClock,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let (sw, sh) = stored_size(dims);
    let mut stored = vec![0u8; sw * sh * 4];
    let target = renderer.bind(texture)?;
    let mut y0 = 0;
    while y0 < dims.1 {
        let rows = DESKTOP_STRIP_ROWS.min(dims.1 - y0);
        let region = Rectangle::<i32, Buffer>::new(
            Point::from((0, y0 as i32)),
            Size::from((dims.0 as i32, rows as i32)),
        );
        // The readback is requested as `Argb8888` (BGRA_EXT). The `Abgr8888` request returned
        // blue-first bytes on this stack (desktop top-left read as [0,0,255] for a red wallpaper),
        // which tinted every translucent titlebar with R and B swapped. `downscale_strip` and the
        // RGBA consumers below expect straight RGBA, so keep this format in step with them.
        let mapping = renderer.copy_framebuffer(&target, region, Fourcc::Argb8888)?;
        clock.split("copy");
        let strip = renderer.map_texture(&mapping)?;
        clock.split("map");
        downscale_strip(strip, (dims.0, y0, rows), &mut stored, (sw, sh));
        clock.split("downscale");
        y0 += rows;
    }
    drop(target);
    Ok(stored)
}

thread_local! {
    /// Float work buffers reused by every capture blur on the render thread, so a burst of captures
    /// (a window drag) does not reallocate them each time.
    static BLUR_SCRATCH: std::cell::RefCell<BlurScratch> = std::cell::RefCell::new(BlurScratch::new());
}

/// Blurs a reduced capture by `blur_percent` of the surface blur radius. 100% is
/// [`MAX_BLUR_RADIUS_PX`] at 1x, scaled to the reduced image.
pub(super) fn blur_reduced(stored: Vec<u8>, (sw, sh): (usize, usize), blur_percent: u8) -> Vec<u8> {
    let radius = MAX_BLUR_RADIUS_PX * f32::from(blur_percent) / 100.0 / DESKTOP_SCALE as f32;
    if radius < 0.5 {
        // Below the blur's minimum radius the frosted pass is only a full-image copy of the
        // crop with no tint, which is the stored pixels themselves. Return them without the
        // extra allocation and copy; the output is byte-identical.
        return stored;
    }
    let source = RgbaImage {
        width: sw as u32,
        height: sh as u32,
        pixels: stored,
    };
    BLUR_SCRATCH
        .with_borrow_mut(|scratch| {
            frosted_backdrop_with(
                scratch,
                &source,
                ImageRect {
                    x: 0,
                    y: 0,
                    width: sw as u32,
                    height: sh as u32,
                },
                radius,
                None,
            )
        })
        .pixels
}

thread_local! {
    /// Accumulator row reused by every strip downscale on the render thread, so a capture's
    /// strips do not allocate one `sw * 4` buffer each.
    static DOWNSCALE_SUMS: std::cell::RefCell<Vec<u32>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Box-averages `rows` full-width readback rows starting at output row `y0` into the stored image.
/// `y0` and the strip height are multiples of `DESKTOP_SCALE` except at the output bottom.
pub(super) fn downscale_strip(
    strip: &[u8],
    (width, y0, rows): (usize, usize, usize),
    stored: &mut [u8],
    (sw, sh): (usize, usize),
) {
    let end = y0 + rows;
    // One accumulator row per stored row: each source row is read once, front to back, and the
    // division happens once per stored pixel instead of once per channel of a nested block walk.
    let mut sums = DOWNSCALE_SUMS.with_borrow_mut(std::mem::take);
    sums.resize(sw * 4, 0);
    for sy in (y0 / DESKTOP_SCALE)..end.div_ceil(DESKTOP_SCALE).min(sh) {
        sums.fill(0);
        let source_rows = (sy * DESKTOP_SCALE).max(y0)..((sy + 1) * DESKTOP_SCALE).min(end);
        let row_count = source_rows.len() as u32;
        for y in source_rows {
            let row = &strip[(y - y0) * width * 4..(y - y0 + 1) * width * 4];
            let blocks = row.as_chunks::<4>().0.chunks(DESKTOP_SCALE);
            for (pixels, sum) in blocks.zip(sums.as_chunks_mut::<4>().0) {
                for pixel in pixels {
                    for (total, byte) in sum.iter_mut().zip(pixel) {
                        *total += u32::from(*byte);
                    }
                }
            }
        }
        for (sx, sum) in sums.as_chunks::<4>().0.iter().enumerate() {
            let columns = width.saturating_sub(sx * DESKTOP_SCALE).min(DESKTOP_SCALE) as u32;
            let count = (row_count * columns).max(1);
            let at = (sy * sw + sx) * 4;
            for (out, total) in stored[at..at + 4].iter_mut().zip(sum) {
                *out = ((total + count / 2) / count) as u8;
            }
        }
    }
    DOWNSCALE_SUMS.with_borrow_mut(|slot| *slot = sums);
}

pub(super) fn desktop_elements(state: &State, renderer: &mut GlowRenderer) -> Vec<Elem> {
    use crate::scene::SceneItem;

    crate::scene::front_to_back(state)
        .into_iter()
        .filter_map(|item| match item {
            SceneItem::Layer { surface, .. }
                if matches!(surface.layer(), Layer::Bottom | Layer::Background) =>
            {
                Some(layer_elements(state, renderer, &surface))
            }
            SceneItem::Unmanaged(index)
                if state.unmanaged.get(index).is_some_and(|entry| entry.below) =>
            {
                let entry = &state.unmanaged[index];
                entry.surface.wl_surface().map(|surface| {
                    let geometry = entry.surface.geometry();
                    surface_elements(
                        renderer,
                        &surface,
                        geometry.loc.x,
                        geometry.loc.y,
                        state.output_scale(),
                    )
                })
            }
            _ => None,
        })
        .flatten()
        .collect()
}

/// Takes the cached capture texture when it matches `dims`. A mismatched slot is cleared, so a
/// resize frees the old texture here instead of keeping it alongside the new one.
pub(super) fn take_scratch<T>(
    slot: &mut Option<((usize, usize), T)>,
    dims: (usize, usize),
) -> Option<T> {
    match slot.take() {
        Some((size, texture)) if size == dims => Some(texture),
        _ => None,
    }
}

/// Arms one calloop timer that requests a redraw when the recapture throttle reopens. Idempotent
/// while armed, so a burst of throttled frames costs one timer.
pub(super) fn schedule_desktop_wake(state: &State, wait: Duration) {
    {
        let mut decorations = state.decorations.borrow_mut();
        if decorations.desktop_wake_armed {
            return;
        }
        decorations.desktop_wake_armed = true;
    }
    let armed = state.loop_handle.insert_source(
        smithay::reexports::calloop::timer::Timer::from_duration(wait),
        |_, (), state| {
            state.decorations.borrow_mut().desktop_wake_armed = false;
            state.request_redraw();
            smithay::reexports::calloop::timer::TimeoutAction::Drop
        },
    );
    if armed.is_err() {
        state.decorations.borrow_mut().desktop_wake_armed = false;
    }
}

/// Commit counters of every surface under the desktop layers and below-unmanaged windows,
/// in scene order, read straight from surface state. A render element reports the same
/// counter, so this checks the desktop cache without importing textures or building
/// elements. It is a superset of the captured elements (a surface without a view is
/// included too): an extra counter only costs one recapture, never a stale capture.
fn collect_desktop_commits(state: &State, out: &mut Vec<CommitCounter>) {
    use crate::scene::SceneItem;
    crate::scene::walk_front_to_back::<()>(state, |item| {
        match item {
            SceneItem::Layer { surface, .. }
                if matches!(surface.layer(), Layer::Bottom | Layer::Background) =>
            {
                collect_tree_commits(surface.wl_surface(), out);
            }
            SceneItem::Unmanaged(index)
                if state.unmanaged.get(index).is_some_and(|entry| entry.below) =>
            {
                if let Some(surface) = state.unmanaged[index].surface.wl_surface() {
                    collect_tree_commits(&surface, out);
                }
            }
            _ => {}
        }
        None
    });
}

/// Appends the current commit counter of every surface in `surface`'s subtree that has
/// renderer state, parents first: the order `render_elements_from_surface_tree` emits in.
fn collect_tree_commits(surface: &WlSurface, out: &mut Vec<CommitCounter>) {
    with_surface_tree_downward(
        surface,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |_, states, _| {
            if let Some(data) = states.data_map.get::<RendererSurfaceStateUserData>()
                && let Ok(data) = data.lock()
            {
                out.push(data.current_commit());
            }
        },
        |_, _, _| true,
    );
}

thread_local! {
    /// Commit fingerprint of the desktop scene, reused by every cache check so a steady frame
    /// allocates nothing. Only the copy stored in `DesktopBackdrop` outlives the frame.
    static DESKTOP_COMMITS: std::cell::RefCell<Vec<CommitCounter>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// The desktop capture's damage tracker, kept across captures. With age 0 it always
    /// damages the whole output, so no damage state carries between captures; only its
    /// buffers are reused. Keyed by output and size so a hotplug or resize starts clean.
    static DESKTOP_TRACKER: std::cell::RefCell<
        Option<((usize, usize), smithay::output::Output, OutputDamageTracker)>,
    > = const { std::cell::RefCell::new(None) };
}

/// Captures and blurs the desktop layer when the cached capture is missing, the output changed
/// size, or any desktop-layer element committed (a wallpaper repaint, a surface added or removed).
/// Steady-state frames read nothing back; they only compare commit counters. Called by both the
/// winit and DRM render paths before they build the frame.
pub(crate) fn refresh_desktop_backdrop(
    state: &State,
    renderer: &mut GlowRenderer,
    size: Size<i32, Physical>,
) -> Result<(), Box<dyn Error>> {
    // The blur only shows under window chrome and override-redirect surfaces. Desktop-kind X11
    // windows are `below` entries that never read it, so an idle desktop (or one with only its own
    // menus open) must not recapture on every desktop commit: drop the capture instead. Only a
    // window that the scene actually paints consumes it: a minimized window or one on another
    // workspace has no titlebar on screen.
    let consumer = state.model.visible_top_first_iter().next().is_some()
        || state.unmanaged.iter().any(|entry| !entry.below);
    // Flat (`reduceTransparency`, the default) no material is translucent: nothing reads the blur,
    // so the capture, its readback and the blur are skipped entirely. The lock client owns the
    // screen, so nothing behind it reads the capture either.
    if !consumer || state.session_locked || glass_flat() {
        state.decorations.borrow_mut().drop_desktop();
        return Ok(());
    }
    let mut clock = PhaseClock::start();
    let dims = (size.w.max(1) as usize, size.h.max(1) as usize);
    // The cache check comes first: building elements imports textures and allocates, and a
    // steady frame only needs to know whether any desktop surface committed.
    let cached = DESKTOP_COMMITS.with(|slot| {
        let mut commits = slot.borrow_mut();
        commits.clear();
        collect_desktop_commits(state, &mut commits);
        state.decorations.borrow().desktop_current(dims, &commits)
    });
    clock.split("commits");
    if cached {
        return Ok(());
    }
    // Throttled: keep the stale capture and wake once the window reopens, so the final state lands.
    let wait = state
        .decorations
        .borrow()
        .recapture_wait(dims, Instant::now());
    if let Some(wait) = wait {
        schedule_desktop_wake(state, wait);
        return Ok(());
    }
    let elements = desktop_elements(state, renderer);
    clock.split("elements");
    let buffer_size: Size<i32, Buffer> = Size::from((size.w, size.h));
    let reused = take_scratch(&mut state.decorations.borrow_mut().scratch, dims);
    let mut texture: GlesTexture = match reused {
        Some(texture) => texture,
        None => renderer.create_buffer(Fourcc::Abgr8888, buffer_size)?,
    };
    clock.split("texture");
    let mut tracker = DESKTOP_TRACKER.with(|slot| {
        let mut slot = slot.borrow_mut();
        match slot.take() {
            Some((tracked, output, tracker)) if tracked == dims && output == state.output => {
                tracker
            }
            _ => OutputDamageTracker::from_output(&state.output),
        }
    });
    {
        let mut target = renderer.bind(&mut texture)?;
        let rendered = tracker.render_output(renderer, &mut target, 0, &elements, CLEAR)?;
        clock.gpu_wait(&rendered.sync);
    }
    clock.split("render");
    let stored = read_reduced(renderer, &mut texture, dims, &mut clock)?;
    state.decorations.borrow_mut().scratch = Some((dims, texture));
    let blurred = blur_reduced(
        stored,
        stored_size(dims),
        DESKTOP_BLUR_PERCENT.load(std::sync::atomic::Ordering::Relaxed),
    );
    clock.split("blur");
    // Move the fingerprint into the capture: the next cache check clears and refills the
    // thread-local, so copying it here was a wasted allocation and memcpy per capture.
    let commits = DESKTOP_COMMITS.with(|slot| std::mem::take(&mut *slot.borrow_mut()));
    state
        .decorations
        .borrow_mut()
        .set_desktop(dims, commits, blurred);
    DESKTOP_TRACKER.with(|slot| {
        *slot.borrow_mut() = Some((dims, state.output.clone(), tracker));
    });
    clock.split("store");
    clock.report(dims.1);
    Ok(())
}

#[cfg(test)]
mod scratch_tests {
    use super::take_scratch;

    #[test]
    fn scratch_is_reused_only_for_the_same_output_size() {
        let mut slot = Some(((4, 3), 7u32));
        assert_eq!(take_scratch(&mut slot, (4, 3)), Some(7));
        assert!(
            slot.is_none(),
            "a taken texture leaves the slot empty until it is put back"
        );

        let mut slot = Some(((4, 3), 7u32));
        assert_eq!(take_scratch(&mut slot, (8, 3)), None);
        assert!(
            slot.is_none(),
            "a resize drops the old texture instead of keeping it"
        );

        let mut slot: Option<((usize, usize), u32)> = None;
        assert_eq!(take_scratch(&mut slot, (4, 3)), None);
    }
}
