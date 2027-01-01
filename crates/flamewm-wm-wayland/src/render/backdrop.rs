//! Desktop-layer capture: the blurred backdrop that translucent chrome blends over.

use super::*;

use smithay::backend::renderer::element::utils::{Relocate, RelocateRenderElement};
use smithay::backend::renderer::gles::GlesMapping;
use smithay::backend::renderer::sync::SyncPoint;
use smithay::backend::renderer::utils::{
    DamageSnapshot, RendererSurfaceStateUserData, SurfaceView,
};
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Physical, Point, Rectangle};
use smithay::wayland::compositor::{TraversalAction, with_states, with_surface_tree_downward};

use super::backdrop_tiles::{TileEntry, TilePlan, TileRect, compose_tiles, miss_tiles, plan_tiles};

/// Masks a straight-RGBA popup tile to the popup's rounded silhouette: every pixel outside the arc
/// gets alpha 0 and the antialiased ring gets partial alpha, so the live scene beneath (windows
/// included) shows through the corners. `radius` is in the tile's own pixels. Radius 0 is a no-op.
pub(super) fn round_popup_rgba(rgba: &mut [u8], width: usize, height: usize, radius: u32) {
    if radius == 0 || width == 0 || height == 0 {
        return;
    }
    let (w, h) = (width as f32, height as f32);
    let r = (radius as f32).min(w / 2.0).min(h / 2.0);
    // Only the four corner squares can have coverage below 1: everywhere else the distance to the
    // inner rect is at most `r - 0.5`.
    let n = r.ceil() as usize;
    let pixels = rgba.as_chunks_mut::<4>().0;
    for y in (0..n.min(height)).chain(height.saturating_sub(n).max(n)..height) {
        for x in (0..n.min(width)).chain(width.saturating_sub(n).max(n)..width) {
            let Some(px) = pixels.get_mut(y * width + x) else {
                return;
            };
            let (lx, ly) = (x as f32 + 0.5, y as f32 + 0.5);
            let cx = lx.clamp(r, w - r);
            let cy = ly.clamp(r, h - r);
            let dist = ((lx - cx).powi(2) + (ly - cy).powi(2)).sqrt();
            let coverage = (r + 0.5 - dist).clamp(0.0, 1.0);
            if coverage < 1.0 {
                px[3] = (f32::from(px[3]) * coverage).round() as u8;
            }
        }
    }
}

/// What the compositor draws beneath one unmanaged (`XWayland` override-redirect) surface.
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

/// Everything [`skip_translucent_wrapper`] reads, gathered by the call sites in `render/mod.rs`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct WrapperSkip {
    /// The window is fullscreen: `Mode::Fullscreen` (managed) or a stretched placement (override-redirect).
    pub fullscreen: bool,
    /// The element's alpha. Only exactly opaque (1.0) qualifies.
    pub alpha: f32,
    /// No clip program is active: no corner radius and no dock band.
    pub unclipped: bool,
    /// `buffer_has_alpha` of the surface's current buffer. Only `Some(false)` is provably opaque.
    pub buffer_has_alpha: Option<bool>,
    /// One declared opaque rectangle covers the whole element geometry.
    pub opaque_covers_geometry: bool,
    /// The element geometry covers the output it is shown on.
    pub covers_output: bool,
    /// No element is stacked above this one on the output (the list is front to back).
    pub nothing_above: bool,
}

/// Whether a surface element may be drawn without its [`TranslucentPopupElement`] wrapper.
///
/// The wrapper exists because a client's declared opaque region can cover pixels with alpha 0
/// (rounded corners), which would then paint black. That cannot happen when the buffer carries no
/// alpha channel: every sampled pixel is then opaque, so the wrapper's empty opaque claim protects
/// nothing and dropping it leaves the composited pixels unchanged. Dropping it lets the DRM
/// compositor see an opaque, output-covering element and consider the primary plane for scanout.
///
/// Pure: every input is precomputed, so the rule is testable on the host.
pub(super) fn skip_translucent_wrapper(skip: WrapperSkip) -> bool {
    skip.fullscreen
        && skip.alpha >= 1.0
        && skip.unclipped
        && skip.buffer_has_alpha == Some(false)
        && skip.opaque_covers_geometry
        && skip.covers_output
        && skip.nothing_above
}

/// Whether one declared opaque rectangle covers `geometry` on its own. Conservative: a region made
/// of several rectangles that together cover it reports `false`, which only keeps the wrapper.
pub(super) fn opaque_covers(
    opaque: &[Rectangle<i32, Physical>],
    geometry: Rectangle<i32, Physical>,
) -> bool {
    let geometry = super::physical_rect(geometry);
    opaque
        .iter()
        .any(|rect| super::physical_rect(*rect).covers(geometry))
}

/// Whether the surface's current buffer is provably opaque. Returns `Some(false)` only for a `wl_shm`
/// X format (`Xrgb8888`, `Xbgr8888`) that the code below recognises. Everything else returns `None`:
/// no buffer, dmabuf, single-pixel, EGL, and every unlisted format. smithay's own `buffer_has_alpha`
/// is NOT used because it maps any unrecognised shm or dmabuf format to `Some(false)`.
pub(super) fn surface_buffer_has_alpha(surface: &WlSurface) -> Option<bool> {
    with_states(surface, |states| {
        let data = states.data_map.get::<RendererSurfaceStateUserData>()?;
        let state = data.lock().ok()?;
        let buffer = state.buffer()?;
        shm_x_format_opaque(buffer)
    })
}

/// `Some(false)` only when `buffer` is a `wl_shm` buffer in an X (no-alpha) format this module knows.
/// dmabuf buffers fail `with_buffer_contents` and fall through to `None`.
fn shm_x_format_opaque(
    buffer: &smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer,
) -> Option<bool> {
    use smithay::reexports::wayland_server::protocol::wl_shm::Format;
    let format =
        smithay::wayland::shm::with_buffer_contents(buffer, |_, _, data| data.format).ok()?;
    match format {
        Format::Xrgb8888 | Format::Xbgr8888 => Some(false),
        _ => None,
    }
}

/// Classifies a dmabuf fourcc. `Some(false)` only for the explicit allow-list of X (no-alpha) formats
/// below. Alpha-capable formats (`Argb*`, `Abgr*`), the multi-plane `*_a8` variants, and every
/// unknown or unlisted code return `None`. Pure, so the classification is testable on the host.
///
/// Not wired into [`surface_buffer_has_alpha`] yet: smithay's GLES import only forces alpha to 1.0
/// (its `NO_ALPHA` shader variant) when the dmabuf format is in the renderer's `dmabuf_render_formats`
/// (see `gles/mod.rs`, `is_external = !dmabuf_render_formats().contains(..)`). Otherwise it samples
/// `EXTERNAL` and does not force alpha. That check needs the renderer, which this module does not have.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn dmabuf_fourcc_opaque(code: Fourcc) -> Option<bool> {
    match code {
        Fourcc::Xrgb8888
        | Fourcc::Xbgr8888
        | Fourcc::Rgbx8888
        | Fourcc::Bgrx8888
        | Fourcc::Xrgb2101010
        | Fourcc::Xbgr2101010
        | Fourcc::Rgb888
        | Fourcc::Bgr888
        | Fourcc::Rgb565
        | Fourcc::Bgr565 => Some(false),
        _ => None,
    }
}

/// `opaque` (element-local) minus a `corner`-sided square at each corner of `size`, so rounded
/// corners a client wrongly declares opaque are still blended.
pub(super) fn without_corners(
    opaque: &[Rectangle<i32, Physical>],
    size: smithay::utils::Size<i32, Physical>,
    corner: i32,
) -> Vec<Rectangle<i32, Physical>> {
    let (right, bottom) = ((size.w - corner).max(0), (size.h - corner).max(0));
    let corners = [(0, 0), (right, 0), (0, bottom), (right, bottom)]
        .map(|at| Rectangle::new(at.into(), (corner, corner).into()));
    opaque
        .iter()
        .flat_map(|rect| rect.subtract_rects(corners))
        .collect()
}

/// A popup's client surface with its declared opaque region ignored. A client may mark its whole
/// rectangle opaque while its corners are transparent. The renderer then skips redrawing what lies
/// beneath that rectangle, and the stale framebuffer shows the desktop through the corners. A popup
/// is translucent by design, so it promises no opaque area and the windows beneath always composite.
pub struct TranslucentPopupElement {
    inner: smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<GlowRenderer>,
    /// Set for a client-decorated window: its declared opaque region counts, minus a square of this
    /// side at each corner. `None` (popups) claims nothing.
    corner: Option<i32>,
}

impl TranslucentPopupElement {
    pub fn new(
        inner: smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<
            GlowRenderer,
        >,
    ) -> Self {
        Self {
            inner,
            corner: None,
        }
    }

    /// A window that draws its own decorations, such as Firefox: opaque except its corners.
    pub fn window(
        inner: smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<
            GlowRenderer,
        >,
        corner: i32,
    ) -> Self {
        Self {
            inner,
            corner: Some(corner),
        }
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
        scale: smithay::utils::Scale<f64>,
    ) -> smithay::backend::renderer::utils::OpaqueRegions<i32, Physical> {
        let Some(corner) = self.corner else {
            return Default::default();
        };
        without_corners(
            &self.inner.opaque_regions(scale),
            self.inner.geometry(scale).size,
            corner,
        )
        .into_iter()
        .collect()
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

/// Physical rect of one stamp entry, `(x, y, w, h)`.
pub(super) type StampRect = (i32, i32, i32, i32);

/// One entry of a backdrop's scene stamp: a physical rect and the commit counter it had when
/// the backdrop was captured.
pub(super) type StampEntry = (StampRect, CommitCounter);

/// What an element changed since the commit a cached stamp recorded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum StampDamage {
    /// No commit, or a commit that changed no pixels.
    None,
    /// Physical damage, already in output coordinates.
    Rects(Vec<Rectangle<i32, Physical>>),
    /// The commit is older than the retained damage history: recapture.
    Unknown,
}

/// Outcome of a stamp that still matches.
pub(super) struct StampMatch {
    /// Damage that missed every region and was therefore ignored. A later consumer covering it
    /// must recapture. Only the tests read it; the renderer needs the match alone.
    #[cfg(test)]
    pub(super) ignored: Vec<Rectangle<i32, Physical>>,
}

impl StampMatch {
    #[cfg(test)]
    fn from_matched(matched: SampledMatch) -> Self {
        Self {
            ignored: matched.ignored.into_iter().map(|(rect, _)| rect).collect(),
        }
    }

    #[cfg(not(test))]
    fn from_matched(_: SampledMatch) -> Self {
        Self {}
    }
}

/// The rectangle described by a [`StampRect`].
fn stamp_rectangle((x, y, w, h): StampRect) -> Rectangle<i32, Physical> {
    Rectangle::new((x, y).into(), (w, h).into())
}

/// Whether `region` touches either the old or the new rect of a moved entry. A move that touches
/// no region changes no sampled pixel, so it is ignored (and both rects are reported) instead of
/// forcing a recapture.
fn move_touches(region: Rectangle<i32, Physical>, from: StampRect, to: StampRect) -> bool {
    region.overlaps(stamp_rectangle(from)) || region.overlaps(stamp_rectangle(to))
}

/// Whether `current` still matches `cached` for `regions`, refreshing each advanced cached
/// commit in place. `None` means the backdrop must be recaptured.
///
/// A commit whose damage misses every region changes no pixel the backdrop shows, so it still
/// matches: only the cached commit advances, which keeps smithay's bounded damage history
/// recent. A moved entry whose old and new rects both miss every region is treated the same way:
/// its two rects join the ignored damage, so a consumer region that later covers them still
/// forces the recapture. `damage_since` runs only for an entry whose commit advanced and receives
/// its index and cached commit; a commit too old for the history reports
/// [`StampDamage::Unknown`].
pub(super) fn stamp_matches_damage(
    regions: &[Rectangle<i32, Physical>],
    cached: &mut [StampEntry],
    current: impl Iterator<Item = (StampRect, CommitCounter)>,
    damage_since: impl FnMut(usize, CommitCounter) -> StampDamage,
) -> Option<StampMatch> {
    // Every entry and region at one position: the plain-region form, where all of them reach each other.
    let samplers: Vec<Sampler> = regions
        .iter()
        .map(|rect| Sampler { rect: *rect, z: 0 })
        .collect();
    let matched = match_samplers(
        &samplers,
        cached,
        current.map(|(rect, commit)| (rect, commit, 0)),
        damage_since,
    )?;
    Some(StampMatch::from_matched(matched))
}

/// A region the desktop capture is read in, and the scene position of the surface that reads it.
/// Position 0 is the top of the stack; a larger position lies further beneath.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Sampler {
    pub(super) rect: Rectangle<i32, Physical>,
    pub(super) z: u32,
}

/// Whether a change at scene position `entry_z` can reach pixels a sampler at `sampler_z` shows. The
/// capture holds what lies beneath the sampler and the sampler's own surface (the same position). A
/// surface above the sampler is not in what it reads, so its commits cannot change its pixels.
pub(super) fn reaches(entry_z: u32, sampler_z: u32) -> bool {
    entry_z >= sampler_z
}

/// The ignored damage of a stamp match, each rect with the scene position it came from.
pub(super) struct SampledMatch {
    pub(super) ignored: Vec<(Rectangle<i32, Physical>, u32)>,
}

/// [`stamp_matches_damage`] with scene positions: an entry's commit or move forces a recapture only
/// when it reaches a sampler (see [`reaches`]). Damage above a sampler is ignored and stored.
pub(super) fn match_samplers(
    samplers: &[Sampler],
    cached: &mut [StampEntry],
    current: impl Iterator<Item = (StampRect, CommitCounter, u32)>,
    mut damage_since: impl FnMut(usize, CommitCounter) -> StampDamage,
) -> Option<SampledMatch> {
    let damage_reaches = |z: u32, damage: Rectangle<i32, Physical>| {
        samplers
            .iter()
            .any(|s| reaches(z, s.z) && s.rect.overlaps(damage))
    };
    let mut seen = 0;
    let mut ignored = Vec::new();
    for (rect, commit, z) in current {
        let entry = cached.get_mut(seen)?;
        if entry.0 != rect {
            if samplers
                .iter()
                .any(|s| reaches(z, s.z) && move_touches(s.rect, entry.0, rect))
            {
                return None;
            }
            ignored.push((stamp_rectangle(entry.0), z));
            ignored.push((stamp_rectangle(rect), z));
            entry.0 = rect;
            entry.1 = commit;
            seen += 1;
            continue;
        }
        if entry.1 != commit {
            match damage_since(seen, entry.1) {
                StampDamage::None => {}
                StampDamage::Rects(rects) => {
                    if rects.iter().any(|damage| damage_reaches(z, *damage)) {
                        return None;
                    }
                    ignored.extend(rects.into_iter().map(|damage| (damage, z)));
                }
                StampDamage::Unknown => return None,
            }
            entry.1 = commit;
        }
        seen += 1;
    }
    (seen == cached.len()).then_some(SampledMatch { ignored })
}

/// Smallest rect covering both, for accumulating ignored damage.
pub(super) fn union_rect(
    a: Rectangle<i32, Physical>,
    b: Rectangle<i32, Physical>,
) -> Rectangle<i32, Physical> {
    Rectangle::<i32, Physical>::from_extremities(
        Point::<i32, Physical>::from((a.loc.x.min(b.loc.x), a.loc.y.min(b.loc.y))),
        Point::<i32, Physical>::from((
            (a.loc.x + a.size.w).max(b.loc.x + b.size.w),
            (a.loc.y + a.size.h).max(b.loc.y + b.size.h),
        )),
    )
}

/// Maximum exact ignored-damage rects a capture keeps before falling back to their bounding box.
pub(super) const MAX_PENDING_DAMAGE_RECTS: usize = 16;

/// Capture-affecting settings whose values are baked into the stored desktop pixels. Kept with
/// the pending damage because both are per-capture metadata reset when the capture is replaced.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CaptureKey {
    /// `f64::to_bits` so the key stays `Eq`; equal settings produce equal bits.
    scale_bits: u64,
    blur_percent: u8,
}

impl CaptureKey {
    fn new(scale: f64, blur_percent: u8) -> Self {
        Self {
            scale_bits: scale.to_bits(),
            blur_percent,
        }
    }
}

/// Damage ignored since a capture because it missed every consumer region. A consumer region that
/// later covers any of it forces the recapture.
///
/// The rects stay exact so a consumer in the undamaged gap between two of them does not trigger a
/// recapture. Past [`MAX_PENDING_DAMAGE_RECTS`] the set is replaced by its bounding box, which can
/// only over-approximate: a recapture it triggers is wasted, never a missed one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct PendingDamage {
    /// Ignored damage rects, each with the highest scene position it came from.
    rects: Vec<(Rectangle<i32, Physical>, u32)>,
    /// Bounding box of every rect once the exact set overflowed, and the highest position among them.
    bounds: Option<Rectangle<i32, Physical>>,
    bounds_z: u32,
    /// Settings that produced the current pixels; `None` until a capture records them.
    capture_key: Option<CaptureKey>,
}

impl PendingDamage {
    /// Adds ignored damage at scene position 0, which every sampler reaches.
    #[cfg(test)]
    pub(super) fn add(&mut self, damage: Rectangle<i32, Physical>) {
        self.add_at(damage, 0);
    }

    /// Adds ignored damage from scene position `z`, keeping the set exact until it overflows. A merged
    /// rect keeps the highest position it absorbed: higher positions reach more samplers, so the merge
    /// never reaches fewer than its parts did.
    pub(super) fn add_at(&mut self, damage: Rectangle<i32, Physical>, z: u32) {
        if damage.size.w <= 0 || damage.size.h <= 0 {
            return;
        }
        if let Some(bounds) = self.bounds.as_mut() {
            *bounds = union_rect(*bounds, damage);
            self.bounds_z = self.bounds_z.max(z);
            return;
        }
        // Covered damage adds nothing, and damage covering a stored rect subsumes it, so repeats
        // and nested commits do not consume the exact budget.
        let damage_rect = physical_rect(damage);
        if self
            .rects
            .iter()
            .any(|(rect, rect_z)| *rect_z >= z && physical_rect(*rect).covers(damage_rect))
        {
            return;
        }
        let mut merged_z = z;
        self.rects.retain(|(rect, rect_z)| {
            let absorbed = damage_rect.covers(physical_rect(*rect));
            if absorbed {
                merged_z = merged_z.max(*rect_z);
            }
            !absorbed
        });
        if self.rects.len() < MAX_PENDING_DAMAGE_RECTS {
            self.rects.push((damage, merged_z));
        } else {
            let mut bounds_z = merged_z;
            let bounds = self.rects.drain(..).fold(damage, |acc, (rect, rect_z)| {
                bounds_z = bounds_z.max(rect_z);
                union_rect(acc, rect)
            });
            self.bounds = Some(bounds);
            self.bounds_z = bounds_z;
        }
    }

    /// Whether pending damage from a position that reaches `sampler_z` intersects `region`.
    pub(super) fn overlaps_at(&self, region: Rectangle<i32, Physical>, sampler_z: u32) -> bool {
        match self.bounds {
            Some(bounds) => reaches(self.bounds_z, sampler_z) && bounds.overlaps(region),
            None => self
                .rects
                .iter()
                .any(|(rect, z)| reaches(*z, sampler_z) && rect.overlaps(region)),
        }
    }

    /// Whether pending damage that a sampler can see intersects its region.
    pub(super) fn overlaps_samplers(&self, samplers: &[Sampler]) -> bool {
        samplers
            .iter()
            .any(|sampler| self.overlaps_at(sampler.rect, sampler.z))
    }

    /// Whether any pending damage intersects `region`, as a plain region (every position reaches).
    #[cfg(test)]
    pub(super) fn overlaps(&self, region: Rectangle<i32, Physical>) -> bool {
        self.overlaps_at(region, 0)
    }

    /// Whether any pending damage intersects any of `regions`, as plain regions.
    #[cfg(test)]
    pub(super) fn overlaps_any(&self, regions: &[Rectangle<i32, Physical>]) -> bool {
        regions.iter().any(|region| self.overlaps(*region))
    }

    /// Records the settings the new capture was made with.
    pub(super) fn set_capture_key(&mut self, scale: f64, blur_percent: u8) {
        self.capture_key = Some(CaptureKey::new(scale, blur_percent));
    }

    /// Whether the capture was made with these settings.
    pub(super) fn capture_key_matches(&self, scale: f64, blur_percent: u8) -> bool {
        self.capture_key == Some(CaptureKey::new(scale, blur_percent))
    }
}

/// One surface in the desktop capture's stamp: where it is, how its buffer maps and its damage
/// history. Enough to decide whether a later commit touched a region the capture is sampled in.
pub(super) struct DesktopStampEntry {
    pub(super) rect: StampRect,
    pub(super) commit: CommitCounter,
    /// The surface itself. Commit counters start at zero per surface, so rect and commit alone can
    /// name two different surfaces; the tile cache keys on this too.
    pub(super) surface: ObjectId,
    /// Scene position of the item this surface belongs to; see [`reaches`].
    pub(super) z: u32,
    /// Surface origin in output physical pixels.
    location: Point<f64, Physical>,
    buffer_size: Size<i32, Buffer>,
    buffer_scale: i32,
    buffer_transform: Transform,
    view: Option<SurfaceView>,
    damage: DamageSnapshot<i32, Buffer>,
}

/// Maps one buffer-space damage rect of a desktop surface to output physical coordinates.
/// The transform, buffer scale and viewport are applied exactly as the surface element does;
/// `location` is the surface origin. `None` when the viewport crops the damage away.
fn map_surface_damage(
    rect: Rectangle<i32, Buffer>,
    buffer_size: Size<i32, Buffer>,
    buffer_scale: i32,
    buffer_transform: Transform,
    view: Option<SurfaceView>,
    location: Point<f64, Physical>,
    output_scale: f64,
) -> Option<Rectangle<i32, Physical>> {
    let mut logical = rect.to_f64().to_logical(
        f64::from(buffer_scale),
        buffer_transform,
        &buffer_size.to_f64(),
    );
    if let Some(view) = view {
        logical = logical.intersection(view.src)?;
        if view.src.size.w <= 0.0 || view.src.size.h <= 0.0 {
            return None;
        }
        let scale = smithay::utils::Scale::from((
            f64::from(view.dst.w) / view.src.size.w,
            f64::from(view.dst.h) / view.src.size.h,
        ));
        logical.loc -= view.src.loc;
        logical = logical.upscale(scale);
    }
    let physical = logical.to_physical(output_scale);
    let mapped = Rectangle::new(physical.loc + location, physical.size).to_i32_up();
    (mapped.size.w > 0 && mapped.size.h > 0).then_some(mapped)
}

/// Physical damage a desktop surface committed since `cached`, in output coordinates.
fn desktop_damage(
    entry: &DesktopStampEntry,
    cached: CommitCounter,
    output_scale: f64,
    samplers: &[Sampler],
) -> StampDamage {
    let Some(damage) = entry.damage.damage_since(Some(cached)) else {
        return StampDamage::Unknown;
    };
    let mut ignored = Vec::new();
    for rect in damage.iter().filter_map(|rect| {
        map_surface_damage(
            *rect,
            entry.buffer_size,
            entry.buffer_scale,
            entry.buffer_transform,
            entry.view,
            entry.location,
            output_scale,
        )
    }) {
        if samplers
            .iter()
            .any(|s| reaches(entry.z, s.z) && s.rect.overlaps(rect))
        {
            return StampDamage::Unknown;
        }
        ignored.push(rect);
    }
    StampDamage::Rects(ignored)
}

/// The blurred desktop is kept at 1/`DESKTOP_SCALE` linear size. It only shows as a soft tint under
/// chrome, so the quarter-size copy is visually equivalent at 1/16 of the resident bytes.
pub(super) const DESKTOP_SCALE: usize = 4;

/// A reduced GPU capture needs at least one complete block in each dimension.
fn can_reduce_gpu(dims: (usize, usize)) -> bool {
    dims.0 >= DESKTOP_SCALE && dims.1 >= DESKTOP_SCALE
}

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
        flamewm_api::diag_eprintln!("{line}");
    }
}

pub(super) struct DesktopBackdrop {
    /// Output size the capture stands for; the pixels are stored at [`stored_size`] of it.
    pub(super) width: usize,
    pub(super) height: usize,
    /// Layout-space physical origin of the captured output: texel (0,0) is this device point.
    pub(super) origin: Point<i32, Physical>,
    /// Stamp of every surface the capture drew (a superset: see `collect_desktop_stamp`).
    /// Each entry is the surface's physical rect and its commit at capture time. A wallpaper
    /// repaint, a surface added or removed, or damage that reaches a consumer region changes
    /// this and triggers a recapture; a commit whose damage misses every consumer region only
    /// advances the stored commit.
    pub(super) commits: Vec<StampEntry>,
    /// Damage ignored since the capture because it missed every consumer region. Kept as exact
    /// rects (bounded by [`MAX_PENDING_DAMAGE_RECTS`], then their bounding box). A consumer region
    /// that later covers any of it forces the recapture.
    pub(super) pending_damage: PendingDamage,
    pub(super) pixels: Vec<u8>,
    /// The blurred capture on the GPU ([`gpu_blur`]); `pixels` is then empty.
    pub(super) gpu: Option<gpu_blur::GpuTexture>,
    /// Bumped by every capture, so a titlebar knows its uploaded copy is stale.
    pub(super) generation: u64,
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
    let mut out = vec![0_u8; w * h * 4];
    CROP_SCRATCH.with_borrow_mut(|scratch| {
        let CropScratch {
            key,
            columns,
            blended,
        } = scratch;
        // Per column: byte offsets of the two source pixels and the horizontal weight. The table
        // depends only on the source width, the crop's x origin, its width and the scale, so a
        // titlebar that did not move reuses the table built for its previous frame.
        let wanted = (src.0, origin.0, w, scale.to_bits());
        if *key != Some(wanted) {
            columns.clear();
            columns.extend((0..w).map(|x| {
                let ox =
                    ((origin.0 + x as i32) as f32 * scale).clamp(0.0, (src.0 as i32 - 1) as f32);
                let fx = ((ox + 0.5) / stored_scale - 0.5).clamp(0.0, (sw - 1) as f32);
                let x0 = fx as usize;
                (
                    x0 * 4,
                    (x0 + 1).min(sw - 1) * 4,
                    ((fx - x0 as f32) * 1024.0 + 0.5) as u32,
                )
            }));
            *key = Some(wanted);
        }
        // Only the stored columns the output samples are blended: a narrow bar on a wide output
        // otherwise blended the whole stored row per row. Column offsets are monotonic in x.
        let base = columns.first().map_or(0, |column| column.0.min(column.1));
        let end = columns
            .last()
            .map_or(base, |column| column.0.max(column.1) + 4);
        // The two source rows of an output row blended vertically, one value per sampled column.
        blended.clear();
        blended.resize(end - base, 0);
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
            for (pixel, &(i0, i1, tx)) in pixels4.iter_mut().zip(columns.iter()) {
                for (c, value) in pixel.iter_mut().enumerate() {
                    let sample = blended[i0 - base + c] * (1024 - tx) + blended[i1 - base + c] * tx;
                    *value = ((sample + (1 << 19)) >> 20) as u8;
                }
            }
        }
    });
    out
}

/// Column table and vertical-blend row of the last [`crop_capture`], reused across calls so a
/// titlebar frame allocates neither. `key` names the inputs the columns were built for.
#[derive(Default)]
struct CropScratch {
    key: Option<(usize, i32, usize, u32)>,
    columns: Vec<(usize, usize, u32)>,
    blended: Vec<u32>,
}

thread_local! {
    static DESKTOP_CONSUMERS: std::cell::RefCell<Vec<Sampler>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static CROP_SCRATCH: std::cell::RefCell<CropScratch> =
        std::cell::RefCell::new(CropScratch::default());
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

/// The reduced capture still on the GPU: asynchronous readbacks of its quarter-size image and of the
/// remainder rows and columns, plus a fence that signals once every one of them has been copied out.
/// Mapping before `sync` has signalled would block the render thread on the whole queued scene.
pub(super) struct ReducedReadback {
    sync: SyncPoint,
    issued: Instant,
    quarter: GlesMapping,
    /// Full-width rows left below the last whole 4-row block (output height not divisible by 4).
    bottom: Option<GlesMapping>,
    /// Columns right of the last whole 4-column block, above the bottom rows (width not divisible by 4).
    right: Option<GlesMapping>,
}

impl ReducedReadback {
    /// Whether every queued copy has landed, so [`read_back_reduced`] returns without waiting.
    pub(super) fn ready(&self) -> bool {
        self.sync.is_reached()
    }

    /// A stalled fence must not keep the compositor polling indefinitely.
    pub(super) fn poll_state(&self, now: Instant) -> ReadbackState {
        readback_state(self.issued, now, || self.ready())
    }
}

fn readback_state(issued: Instant, now: Instant, ready: impl FnOnce() -> bool) -> ReadbackState {
    if now.saturating_duration_since(issued) >= READBACK_TIMEOUT {
        ReadbackState::Expired
    } else if ready() {
        ReadbackState::Ready
    } else {
        ReadbackState::Pending
    }
}

#[cfg(test)]
mod readback_deadline_tests {
    use super::{DESKTOP_SCALE, READBACK_TIMEOUT, ReadbackState, can_reduce_gpu, readback_state};
    use std::time::{Duration, Instant};

    #[test]
    fn reduction_requires_a_complete_block_on_each_axis() {
        assert!(!can_reduce_gpu((0, DESKTOP_SCALE)));
        assert!(!can_reduce_gpu((DESKTOP_SCALE, DESKTOP_SCALE - 1)));
        assert!(can_reduce_gpu((DESKTOP_SCALE, DESKTOP_SCALE)));
        assert!(can_reduce_gpu((DESKTOP_SCALE + 1, DESKTOP_SCALE + 2)));
    }

    #[test]
    fn ready_and_pending_fences_are_distinguished_before_deadline() {
        let issued = Instant::now();
        assert_eq!(
            readback_state(issued, issued, || true),
            ReadbackState::Ready
        );
        assert_eq!(
            readback_state(issued, issued, || false),
            ReadbackState::Pending
        );
    }

    #[test]
    fn stalled_fence_expires_without_querying_the_driver_again() {
        let issued = Instant::now();
        assert_eq!(
            readback_state(issued, issued + READBACK_TIMEOUT, || panic!(
                "expired fence queried"
            )),
            ReadbackState::Expired
        );
        assert_eq!(
            readback_state(
                issued,
                (issued + READBACK_TIMEOUT)
                    .checked_sub(Duration::from_nanos(1))
                    .expect("deadline is after the previous nanosecond"),
                || false
            ),
            ReadbackState::Pending
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReadbackState {
    Pending,
    Ready,
    Expired,
}

/// CPU copies of the readbacks, in the layout [`assemble_reduced`] reads.
pub(super) struct ReducedBytes {
    quarter: Vec<u8>,
    bottom: Vec<u8>,
    right: Vec<u8>,
}

/// Readback format of the capture: GL `RGBA`, so the mapped bytes are R, G, B, A as every consumer
/// (`dock_buffer`, the titlebar and popup crops) assumes. `Argb8888` is `BGRA_EXT` and maps blue
/// first, which turned a yellow wallpaper blue behind window backdrops.
const READBACK_FOURCC: Fourcc = Fourcc::Abgr8888;

/// Queues the reduced copy of `texture` and returns without waiting for the GPU: two exact halvings,
/// then one asynchronous pixel-buffer readback per region, then a fence after the last of them.
/// GL executes commands in order, so the readbacks see the rendered scene and `texture` may be reused
/// as soon as this returns.
pub(super) fn issue_reduced_gpu(
    renderer: &mut GlowRenderer,
    texture: &mut GlesTexture,
    dims: (usize, usize),
) -> Result<ReducedReadback, Box<dyn Error>> {
    use smithay::backend::renderer::{Frame as _, Renderer as _};
    let (fw, fh) = (dims.0 / DESKTOP_SCALE, dims.1 / DESKTOP_SCALE);
    if !can_reduce_gpu(dims) {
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
    let quarter = {
        let target = renderer.bind(&mut targets.quarter)?;
        let region =
            Rectangle::<i32, Buffer>::new(Point::from((0, 0)), Size::from((fw as i32, fh as i32)));
        // Straight RGBA bytes for the CPU blur and display path.
        renderer.copy_framebuffer(&target, region, READBACK_FOURCC)?
    };
    let rest_rows = dims.1 - 4 * fh;
    let rest_cols = dims.0 - 4 * fw;
    let (bottom, right) = {
        let target = renderer.bind(texture)?;
        let bottom = if rest_rows > 0 {
            // Bottom rows, full width: one stored row, including the corner block.
            let region = Rectangle::<i32, Buffer>::new(
                Point::from((0, (4 * fh) as i32)),
                Size::from((dims.0 as i32, rest_rows as i32)),
            );
            Some(renderer.copy_framebuffer(&target, region, READBACK_FOURCC)?)
        } else {
            None
        };
        let right = if rest_cols > 0 {
            // Right columns above the bottom remainder: one stored column of whole 4-row blocks.
            let region = Rectangle::<i32, Buffer>::new(
                Point::from((4 * fw as i32, 0)),
                Size::from((rest_cols as i32, (4 * fh) as i32)),
            );
            Some(renderer.copy_framebuffer(&target, region, READBACK_FOURCC)?)
        } else {
            None
        };
        (bottom, right)
    };
    // The fence goes last, so it signals only after every copy above. Same GL context, no draw calls.
    let sync = {
        let mut target = renderer.bind(&mut targets.quarter)?;
        let frame = renderer.render(
            &mut target,
            Size::<i32, Physical>::from((fw as i32, fh as i32)),
            Transform::Normal,
        )?;
        frame.finish()?
    };
    REDUCE_TARGETS.set(Some(targets));
    Ok(ReducedReadback {
        sync,
        issued: Instant::now(),
        quarter,
        bottom,
        right,
    })
}

/// Copies a ready [`ReducedReadback`] into CPU memory. Call only once `ready()` holds: each mapping then
/// returns at once instead of waiting for the GPU.
pub(super) fn read_back_reduced(
    renderer: &mut GlowRenderer,
    readback: &ReducedReadback,
) -> Result<ReducedBytes, Box<dyn Error>> {
    let quarter = renderer.map_texture(&readback.quarter)?.to_vec();
    let bottom = match &readback.bottom {
        Some(mapping) => renderer.map_texture(mapping)?.to_vec(),
        None => Vec::new(),
    };
    let right = match &readback.right {
        Some(mapping) => renderer.map_texture(mapping)?.to_vec(),
        None => Vec::new(),
    };
    Ok(ReducedBytes {
        quarter,
        bottom,
        right,
    })
}

/// Builds the stored (1/[`DESKTOP_SCALE`] linear) capture from the readback bytes: the quarter image of
/// whole 4x4 blocks, then the bottom rows and right columns of an output whose size is not a multiple of
/// 4, box-averaged on the CPU. Pure, so the host tests check it against the CPU reference.
fn assemble_reduced(dims: (usize, usize), parts: &ReducedBytes) -> Result<Vec<u8>, Box<dyn Error>> {
    let (sw, sh) = stored_size(dims);
    let (fw, fh) = (dims.0 / DESKTOP_SCALE, dims.1 / DESKTOP_SCALE);
    if fw == 0 || fh == 0 {
        return Err("capture smaller than one block".into());
    }
    let rest_rows = dims.1 - 4 * fh;
    let rest_cols = dims.0 - 4 * fw;
    let bottom_len = if rest_rows > 0 {
        rest_rows * dims.0 * 4
    } else {
        0
    };
    let right_len = if rest_cols > 0 {
        4 * fh * rest_cols * 4
    } else {
        0
    };
    if parts.quarter.len() != fw * fh * 4
        || parts.bottom.len() != bottom_len
        || parts.right.len() != right_len
    {
        return Err("readback has an unexpected size".into());
    }
    // With no leftover rows or columns the quarter image is the whole capture.
    if (sw, sh) == (fw, fh) {
        return Ok(parts.quarter.clone());
    }
    let mut stored = vec![0u8; sw * sh * 4];
    for (row, source) in parts.quarter.chunks_exact(fw * 4).enumerate() {
        stored[row * sw * 4..][..fw * 4].copy_from_slice(source);
    }
    if rest_rows > 0 {
        downscale_strip(
            &parts.bottom,
            (dims.0, 4 * fh, rest_rows),
            &mut stored,
            (sw, sh),
        );
    }
    if rest_cols > 0 {
        let count = (DESKTOP_SCALE * rest_cols) as u32;
        for sy in 0..fh {
            let mut sum = [0u32; 4];
            for y in sy * DESKTOP_SCALE..(sy + 1) * DESKTOP_SCALE {
                let row = &parts.right[y * rest_cols * 4..(y + 1) * rest_cols * 4];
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
    Ok(stored)
}

/// One blur on the worker thread: the readback bytes in, the blurred capture out on `reply`.
struct BlurJob {
    dims: (usize, usize),
    scale: f64,
    blur_percent: u8,
    parts: ReducedBytes,
    /// The output and its desktop tiles that missed the cache, or `None` to blur the whole capture
    /// (the dock).
    misses: Option<(String, Vec<TileRect>)>,
    reply: std::sync::mpsc::Sender<Vec<u8>>,
    ping: smithay::reexports::calloop::ping::Ping,
}

/// The blur worker's queue, or `None` when no thread could be spawned (the capture then blurs inline).
/// The worker pings the render loop after every job. A job that fails drops its `reply`, so the waiting
/// capture sees the channel disconnect rather than hanging.
fn blur_worker() -> Option<&'static std::sync::mpsc::Sender<BlurJob>> {
    static WORKER: std::sync::OnceLock<Option<std::sync::mpsc::Sender<BlurJob>>> =
        std::sync::OnceLock::new();
    WORKER
        .get_or_init(|| {
            let (tx, rx) = std::sync::mpsc::channel::<BlurJob>();
            let spawned = std::thread::Builder::new()
                .name("flamewm-backdrop-blur".into())
                .spawn(move || {
                    let mut histories = BlurHistories::new();
                    for job in rx {
                        if let Ok(blurred) = blur_job(
                            job.dims,
                            &job.parts,
                            job.scale,
                            job.blur_percent,
                            job.misses.as_ref(),
                            &mut histories,
                        ) {
                            let _ = job.reply.send(blurred);
                        }
                        job.ping.ping();
                    }
                });
            spawned.ok().map(|_| tx)
        })
        .as_ref()
}

/// Settings and bookkeeping of one capture, kept while it is in flight and installed when it lands.
struct CaptureMeta {
    /// Output the capture stands for; its name keys the slot the capture is installed into.
    name: String,
    output: smithay::output::Output,
    workspace: usize,
    dims: (usize, usize),
    scale: f64,
    /// Layout-space physical origin the capture was rendered from (`capture_origin`).
    origin: Point<i32, Physical>,
    blur_percent: u8,
    /// Stamp of the scene the capture drew, so a later commit that changed it still forces a recapture.
    commits: Vec<StampEntry>,
    /// Every tile of the capture, with its key and the blurred pixels the cache already held. Stays on
    /// the render thread: only the tiles without pixels travel to the blur worker.
    tiles: Vec<TilePlan>,
    /// The scene changed while this capture was in flight, so the frame that installs it must also
    /// capture again, whether or not the installed pixels differ.
    superseded: bool,
}

/// A capture in flight, one per output. The desktop it replaces stays on screen until it is installed.
enum PendingCapture {
    /// Queued GPU readback, not yet mapped.
    Readback {
        readback: ReducedReadback,
        meta: CaptureMeta,
    },
    /// Blur running on the worker thread.
    Blur {
        result: std::sync::mpsc::Receiver<Vec<u8>>,
        meta: CaptureMeta,
    },
}

impl PendingCapture {
    fn meta(&self) -> &CaptureMeta {
        match self {
            Self::Readback { meta, .. } | Self::Blur { meta, .. } => meta,
        }
    }
}

thread_local! {
    static PENDING_CAPTURE: std::cell::RefCell<Vec<PendingCapture>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// The calloop ping the blur worker wakes the render loop with. Registered on first use.
    static CAPTURE_PING: std::cell::RefCell<Option<smithay::reexports::calloop::ping::Ping>> =
        const { std::cell::RefCell::new(None) };
    /// Whether a fence-poll timer is armed, so a pending readback has at most one.
    static FENCE_POLL_ARMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Poll a queued readback's fence at this interval, so it maps as soon as the GPU has finished. Nothing
/// waits on the timer once the fence has signalled.
const FENCE_POLL_INTERVAL: Duration = Duration::from_millis(8);
/// Hang safety only: a readback whose fence has not signalled by then is abandoned, never waited on.
const READBACK_TIMEOUT: Duration = Duration::from_secs(1);

/// Failed captures in a row that still arm a redraw. Past it nothing is armed until the next damage.
const CAPTURE_RETRY_LIMIT: u8 = 3;

thread_local! {
    /// Consecutive failed captures since the last one installed. Reset by `install_capture` only, so a
    /// retry is armed at most `CAPTURE_RETRY_LIMIT` times per run of failures, whatever the other outputs do.
    static CAPTURE_FAILURES: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// A failed capture keeps the previous backing on screen and costs one log line. The first
/// `CAPTURE_RETRY_LIMIT` failures in a row also arm one redraw, so an idle desktop captures again instead
/// of waiting for unrelated damage. The bound stops a persistent failure from redrawing every frame.
fn defer_failed_desktop_capture(state: &State, error: impl std::fmt::Display) {
    flamewm_api::diag_eprintln!("flamewm-wayland: desktop backdrop capture failed: {error}");
    let failures = CAPTURE_FAILURES.get().saturating_add(1);
    CAPTURE_FAILURES.set(failures);
    if failures <= CAPTURE_RETRY_LIMIT {
        state.request_redraw();
    }
}

/// Whether the desktop capture of `output` may be taken and shown at all right now.
fn capture_permitted(state: &State, output: &smithay::output::Output) -> bool {
    let covered = !state.session_locked
        && !glass_flat()
        && crate::scene::backdrop_hidden_by_cover_on(state, output);
    desktop_capture_allowed(state.session_locked, glass_flat(), covered)
}

/// Whether a capture is in flight for the output `name`.
fn pending_for(name: &str) -> bool {
    PENDING_CAPTURE.with_borrow(|slots| slots.iter().any(|slot| slot.meta().name == name))
}

/// A workspace switch makes an in-flight capture obsolete. Do not let its readback/blur delay
/// the capture of the newly visible desktop.
fn cancel_pending_workspace_capture(name: &str, workspace: usize) -> bool {
    PENDING_CAPTURE.with_borrow_mut(|slots| {
        let stale = slots
            .iter()
            .any(|slot| slot.meta().name == name && slot.meta().workspace != workspace);
        if stale {
            slots.retain(|slot| slot.meta().name != name);
        }
        stale
    })
}

/// Whether a capture drew the scene `stamp` describes now: the same surfaces at the same rects and
/// commits, in the same order. A moved, committed, added or removed surface makes the capture stale.
fn stamp_describes(recorded: &[StampEntry], stamp: &[DesktopStampEntry]) -> bool {
    recorded.len() == stamp.len()
        && recorded
            .iter()
            .zip(stamp)
            .all(|(&(rect, commit), entry)| rect == entry.rect && commit == entry.commit)
}

/// Notes that the scene has moved past the capture in flight for `name`, so installing it owes a frame.
fn mark_superseded(name: &str, stamp: &[DesktopStampEntry]) {
    PENDING_CAPTURE.with_borrow_mut(|slots| {
        for slot in slots {
            let (PendingCapture::Readback { meta, .. } | PendingCapture::Blur { meta, .. }) = slot;
            if meta.name == name && !stamp_describes(&meta.commits, stamp) {
                meta.superseded = true;
            }
        }
    });
}

/// Drops the capture in flight for the output `name`. A queued readback's mapping is released by its own
/// `Drop`, and a blur still running finds its reply channel closed and discards its result.
fn cancel_pending_capture(name: &str) {
    PENDING_CAPTURE.with_borrow_mut(|slots| slots.retain(|slot| slot.meta().name != name));
}

/// Replaces the desktop capture of the meta's output with a finished one and records the settings it
/// was made with. Returns whether what is on screen changes: a capture equal to the installed one
/// (a commit that redrew the same texels) keeps the installed generation, so nothing re-uploads.
fn install_capture(state: &State, meta: CaptureMeta, pixels: Vec<u8>) -> bool {
    CAPTURE_FAILURES.set(0);
    let mut decorations = state.decorations.borrow_mut();
    let same = decorations.desktops.get(&meta.name).is_some_and(|desktop| {
        (desktop.width, desktop.height) == meta.dims
            && desktop.origin == meta.origin
            && desktop.pixels == pixels
    });
    if let Some(desktop) = decorations.desktops.get_mut(&meta.name).filter(|_| same) {
        desktop.commits = meta.commits;
        desktop.pending_damage = PendingDamage::default();
    } else {
        decorations.set_desktop(&meta.name, meta.dims, meta.origin, meta.commits, pixels);
    }
    if let Some(desktop) = decorations.desktops.get_mut(&meta.name) {
        desktop
            .pending_damage
            .set_capture_key(meta.scale, meta.blur_percent);
    }
    !same
}

/// The calloop ping for worker results, registered on first use. `None` only if the loop refuses it.
fn capture_ping(state: &State) -> Option<smithay::reexports::calloop::ping::Ping> {
    CAPTURE_PING.with_borrow_mut(|slot| {
        if slot.is_none() {
            let (ping, source) = smithay::reexports::calloop::ping::make_ping().ok()?;
            state
                .loop_handle
                .insert_source(source, |(), (), state| {
                    finish_pending_capture(state);
                    super::dock_backdrop::finish_pending_dock(state);
                })
                .ok()?;
            *slot = Some(ping);
        }
        slot.clone()
    })
}

/// Installs a blur the worker has finished. Runs on the render loop. A result that the lock, flat glass
/// or an opaque cover no longer allows is dropped, so a locked session never shows the old desktop.
fn finish_pending_capture(state: &mut State) {
    let mut landed = Vec::new();
    let mut lost = false;
    PENDING_CAPTURE.with_borrow_mut(|slots| {
        let mut index = 0;
        while index < slots.len() {
            let received = match &slots[index] {
                PendingCapture::Blur { result, .. } => result.try_recv(),
                PendingCapture::Readback { .. } => {
                    index += 1;
                    continue;
                }
            };
            match received {
                Ok(pixels) => {
                    if let PendingCapture::Blur { meta, .. } = slots.swap_remove(index) {
                        landed.push((meta, pixels));
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => index += 1,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    slots.swap_remove(index);
                    lost = true;
                }
            }
        }
    });
    // A consumed slot changes the screen only when its pixels differ from what is shown, or when the
    // scene moved on while it was in flight and has to be captured again. A ping that found this
    // output's blur still running (the dock's result woke the loop) needs no frame from here.
    for (meta, blurred) in landed {
        let output = meta.output.clone();
        let superseded = meta.superseded;
        let changed = !capture_permitted(state, &output) || land_capture(state, meta, &blurred);
        if changed || superseded {
            paint_output(state, &output);
        }
    }
    if lost {
        defer_failed_desktop_capture(state, "blur worker disconnected");
        state.request_paint();
    }
}

/// Repaints one output for its backdrop. The capture is no part of the shell mirror, so this asks
/// for pixels only, and it leaves the other outputs alone.
fn paint_output(state: &State, output: &smithay::output::Output) {
    let rect = state.output_rect_of_handle(output);
    state.request_paint_in((rect.x, rect.y, rect.w, rect.h));
}

/// Arms the fence-poll timer while a readback is queued. It wakes the render loop once the fence has
/// signalled, so the readback is mapped even on an idle desktop with no other frames.
pub(super) fn schedule_fence_poll(state: &State) {
    if FENCE_POLL_ARMED.get() {
        return;
    }
    FENCE_POLL_ARMED.set(true);
    let armed = state.loop_handle.insert_source(
        smithay::reexports::calloop::timer::Timer::from_duration(FENCE_POLL_INTERVAL),
        |_, (), state| {
            let now = Instant::now();
            // Every queued readback is one pending capture (one per output).
            let mut mappable = Vec::new();
            let desktop_any = PENDING_CAPTURE.with_borrow(|slots| {
                slots.iter().fold(false, |any, slot| match slot {
                    PendingCapture::Readback { readback, meta } => {
                        if readback.poll_state(now) != ReadbackState::Pending {
                            mappable.push(meta.output.clone());
                        }
                        true
                    }
                    PendingCapture::Blur { .. } => any,
                })
            });
            let dock = super::dock_backdrop::dock_readback_state(now);
            let dock_actionable = dock.is_some_and(|status| status != ReadbackState::Pending);
            let actionable = !mappable.is_empty() || dock_actionable;
            if !actionable && (desktop_any || dock.is_some()) {
                return smithay::reexports::calloop::timer::TimeoutAction::ToDuration(
                    FENCE_POLL_INTERVAL,
                );
            }
            FENCE_POLL_ARMED.set(false);
            if dock_actionable {
                super::dock_backdrop::paint_dock_readback(state);
            }
            for output in &mappable {
                paint_output(state, output);
            }
            smithay::reexports::calloop::timer::TimeoutAction::Drop
        },
    );
    if armed.is_err() {
        FENCE_POLL_ARMED.set(false);
    }
}

/// Maps a queued readback whose fence has signalled and hands its bytes to the blur worker. The desktop
/// it replaces stays on screen until the worker's result is installed.
fn advance_readback(renderer: &mut GlowRenderer, state: &State, name: &str) {
    let now = Instant::now();
    // The readback this output has in flight, if any: its fence state decides what happens next.
    let status = PENDING_CAPTURE.with_borrow(|slots| {
        slots.iter().find_map(|slot| match slot {
            PendingCapture::Readback { readback, meta } if meta.name == name => {
                Some(readback.poll_state(now))
            }
            _ => None,
        })
    });
    match status {
        None => return,
        Some(ReadbackState::Expired) => {
            // GlesMapping releases its PBO through Smithay's renderer cleanup queue on drop.
            cancel_pending_capture(name);
            defer_failed_desktop_capture(state, "readback fence expired");
            return;
        }
        Some(ReadbackState::Pending) => {
            schedule_fence_poll(state);
            return;
        }
        Some(ReadbackState::Ready) => {}
    }
    let taken = PENDING_CAPTURE.with_borrow_mut(|slots| {
        let index = slots.iter().position(
            |slot| matches!(slot, PendingCapture::Readback { meta, .. } if meta.name == name),
        )?;
        Some(slots.swap_remove(index))
    });
    let Some(PendingCapture::Readback { readback, meta }) = taken else {
        return;
    };
    let parts = read_back_reduced(renderer, &readback);
    drop(readback);
    // Only the tiles the cache did not hold are blurred; the rest were copied at capture time.
    let misses = miss_tiles(&meta.tiles);
    let slot = meta.name.clone();
    let outcome = parts.and_then(|parts| {
        start_blur(
            state,
            meta.dims,
            meta.scale,
            meta.blur_percent,
            parts,
            Some((slot, misses)),
        )
    });
    match outcome {
        // Inside a paint that has yet to build its elements, so no further frame is owed.
        Ok(BlurOutcome::Done(blurred)) => {
            land_capture(state, meta, &blurred);
        }
        Ok(BlurOutcome::Queued(result)) => {
            PENDING_CAPTURE
                .with_borrow_mut(|slots| slots.push(PendingCapture::Blur { result, meta }));
        }
        Err(error) => defer_failed_desktop_capture(state, error),
    }
}

/// Installs a finished desktop capture: `blurred` holds the tiles that missed the cache, in plan
/// order, and the cached tiles are assembled around them. A capture the tiles cannot assemble is
/// dropped, and the previous desktop stays on screen.
fn land_capture(state: &State, mut meta: CaptureMeta, blurred: &[u8]) -> bool {
    let plans = std::mem::take(&mut meta.tiles);
    match compose_tiles(stored_size(meta.dims), plans, blurred) {
        Ok(pixels) => install_capture(state, meta, pixels),
        Err(error) => {
            defer_failed_desktop_capture(state, error);
            false
        }
    }
}

/// Where a readback's blur runs: on the worker, whose result arrives on the receiver, or inline when no
/// worker thread exists.
pub(super) enum BlurOutcome {
    Done(Vec<u8>),
    Queued(std::sync::mpsc::Receiver<Vec<u8>>),
}

/// Hands mapped readback bytes to the blur worker. The worker pings the render loop when the result is
/// ready, and both pending captures (desktop and dock) check their own slot on that ping.
///
/// `misses` selects what is blurred: `None` is the whole capture (the dock), `Some` names an output and its
/// tiles that missed the cache. A `Some` list with nothing in it finishes at once, with no worker.
pub(super) fn start_blur(
    state: &State,
    dims: (usize, usize),
    scale: f64,
    blur_percent: u8,
    parts: ReducedBytes,
    misses: Option<(String, Vec<TileRect>)>,
) -> Result<BlurOutcome, Box<dyn Error>> {
    if misses.as_ref().is_some_and(|(_, tiles)| tiles.is_empty()) {
        return Ok(BlurOutcome::Done(Vec::new()));
    }
    let Some(worker) = blur_worker() else {
        let blurred = blur_job(
            dims,
            &parts,
            scale,
            blur_percent,
            misses.as_ref(),
            &mut BlurHistories::new(),
        )?;
        return Ok(BlurOutcome::Done(blurred));
    };
    let Some(ping) = capture_ping(state) else {
        return Err("could not register the blur result ping".into());
    };
    let (reply, result) = std::sync::mpsc::channel();
    let job = BlurJob {
        dims,
        scale,
        blur_percent,
        parts,
        misses,
        reply,
        ping,
    };
    if worker.send(job).is_err() {
        return Err("blur worker stopped".into());
    }
    Ok(BlurOutcome::Queued(result))
}

/// The bytes one blur produces: the whole blurred capture when `misses` is `None`, or the blurred tiles
/// named by `misses`, concatenated in that order. Runs on the worker, or inline when no worker exists.
/// `misses` names the output too, which keys its entry in `histories`.
fn blur_job(
    dims: (usize, usize),
    parts: &ReducedBytes,
    scale: f64,
    blur_percent: u8,
    misses: Option<&(String, Vec<TileRect>)>,
    histories: &mut BlurHistories,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let stored = assemble_reduced(dims, parts)?;
    match misses {
        None => Ok(blur_reduced(stored, stored_size(dims), scale, blur_percent)),
        Some((name, tiles)) => {
            let radius = desktop_blur_radius(blur_percent, scale);
            let (out, history) = blur_tiles(
                histories.remove(name),
                stored,
                stored_size(dims),
                radius,
                tiles,
            )?;
            histories.insert(name.clone(), history);
            Ok(out)
        }
    }
}

/// Per output, held by the thread that blurs.
type BlurHistories = std::collections::HashMap<String, BlurHistory>;

/// The unblurred capture of one output as last blurred, and the blurred tiles that still match it.
#[cfg_attr(test, derive(Clone))]
struct BlurHistory {
    size: (usize, usize),
    radius_bits: u32,
    stored: Vec<u8>,
    tiles: Vec<(TileRect, Vec<u8>)>,
}

/// Whether the texels a tile's blur reads are equal in both stored images: the tile grown by the
/// kernel padding `pad` and cut to the image. Samples beyond the image repeat its edge texels, which
/// lie inside that window.
fn window_unchanged(
    old: &[u8],
    new: &[u8],
    (sw, sh): (usize, usize),
    tile: TileRect,
    pad: usize,
) -> bool {
    let start = tile.x.saturating_sub(pad) * 4;
    let end = (tile.x + tile.w + pad).min(sw) * 4;
    (tile.y.saturating_sub(pad)..(tile.y + tile.h + pad).min(sh)).all(|row| {
        let range = row * sw * 4 + start..row * sw * 4 + end;
        old[range.clone()] == new[range]
    })
}

/// Blurs the `tiles` of the stored capture. Each tile is blurred from the whole stored image, so the
/// blur reads the same texels, and clamps at the same image edges, as a whole-image blur would: the
/// result is that blur, cut to the tile. A radius below the blur minimum copies the stored texels, as
/// [`blur_reduced`] returns them unchanged.
///
/// A commit changes a tile's key even when its texels near that tile stayed the same (a terminal
/// line under a maximized window). Such a tile is copied from `history` instead of blurred again.
fn blur_tiles(
    history: Option<BlurHistory>,
    stored: Vec<u8>,
    (sw, sh): (usize, usize),
    radius: f32,
    tiles: &[TileRect],
) -> Result<(Vec<u8>, BlurHistory), Box<dyn Error>> {
    // The padding `frosted_backdrop_append` reads around its crop.
    let pad = if radius < 0.5 {
        0
    } else {
        (2.0 * radius).ceil() as usize
    };
    let history = history.filter(|history| {
        history.size == (sw, sh)
            && history.radius_bits == radius.to_bits()
            && history.stored.len() == stored.len()
    });
    let total: usize = tiles.iter().map(|tile| tile.w * tile.h * 4).sum();
    let source = RgbaImage {
        width: sw as u32,
        height: sh as u32,
        pixels: stored,
    };
    let mut out = Vec::with_capacity(total);
    BLUR_SCRATCH.with_borrow_mut(|scratch| {
        for tile in tiles {
            let kept = history.as_ref().and_then(|old| {
                old.tiles
                    .iter()
                    .find(|(rect, _)| rect == tile)
                    .filter(|_| window_unchanged(&old.stored, &source.pixels, (sw, sh), *tile, pad))
            });
            if let Some((_, pixels)) = kept {
                out.extend_from_slice(pixels);
            } else if radius < 0.5 {
                for row in tile.y..tile.y + tile.h {
                    let start = (row * sw + tile.x) * 4;
                    out.extend_from_slice(&source.pixels[start..start + tile.w * 4]);
                }
            } else {
                frosted_backdrop_append(
                    scratch,
                    &source,
                    ImageRect {
                        x: tile.x as i32,
                        y: tile.y as i32,
                        width: tile.w as u32,
                        height: tile.h as u32,
                    },
                    radius,
                    &mut out,
                );
            }
        }
        // After the tiles are done, so a one-off large capture does not stay resident.
        scratch.release_if_over_budget(BLUR_SCRATCH_RETAIN_BUDGET_BYTES);
    });
    if out.len() != total {
        return Err("a backdrop tile blur produced the wrong size".into());
    }
    // Keep the older tiles this job did not ask for while they still match the new image.
    let mut kept: Vec<(TileRect, Vec<u8>)> = Vec::new();
    // Buffers of dropped tiles, refilled below instead of allocating one per blurred tile.
    let mut spare: Vec<Vec<u8>> = Vec::new();
    if let Some(old) = history {
        for (rect, pixels) in old.tiles {
            if !tiles.contains(&rect)
                && window_unchanged(&old.stored, &source.pixels, (sw, sh), rect, pad)
            {
                kept.push((rect, pixels));
            } else {
                spare.push(pixels);
            }
        }
    }
    let mut rest = out.as_slice();
    for tile in tiles {
        let (pixels, tail) = rest.split_at(tile.w * tile.h * 4);
        let mut buffer = spare.pop().unwrap_or_default();
        buffer.clear();
        buffer.extend_from_slice(pixels);
        kept.push((*tile, buffer));
        rest = tail;
    }
    let history = BlurHistory {
        size: (sw, sh),
        radius_bits: radius.to_bits(),
        stored: source.pixels,
        tiles: kept,
    };
    Ok((out, history))
}

/// Largest scratch the capture blur keeps between captures. Larger buffers are dropped after each blur,
/// so one oversized capture does not stay resident. Estimate, not measured: the stored capture's float
/// work buffers at 1080p are about 2 MiB each.
const BLUR_SCRATCH_RETAIN_BUDGET_BYTES: usize = 8 * 1024 * 1024;

thread_local! {
    /// Float work buffers reused by every capture blur on each thread that blurs (the blur worker, or the
    /// render thread when no worker exists), so a burst of captures does not reallocate them each time.
    static BLUR_SCRATCH: std::cell::RefCell<BlurScratch> = std::cell::RefCell::new(BlurScratch::new());
}

/// Blur radius in stored (1/[`DESKTOP_SCALE`]) texels for `blur_percent` on an output at `scale`.
/// 100% is [`MAX_BLUR_RADIUS_PX`] logical px, so the blur covers the same logical extent on every
/// output instead of half as much at 200%.
pub(super) fn desktop_blur_radius(blur_percent: u8, scale: f64) -> f32 {
    MAX_BLUR_RADIUS_PX * scale as f32 * f32::from(blur_percent) / 100.0 / DESKTOP_SCALE as f32
}

/// Blurs a reduced capture by `blur_percent` of the surface blur radius, at the output's `scale`.
pub(super) fn blur_reduced(
    stored: Vec<u8>,
    (sw, sh): (usize, usize),
    scale: f64,
    blur_percent: u8,
) -> Vec<u8> {
    let radius = desktop_blur_radius(blur_percent, scale);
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
    let mut out = Vec::with_capacity(source.pixels.len());
    BLUR_SCRATCH.with_borrow_mut(|scratch| {
        frosted_backdrop_append(
            scratch,
            &source,
            ImageRect {
                x: 0,
                y: 0,
                width: sw as u32,
                height: sh as u32,
            },
            radius,
            &mut out,
        );
        // After the output is complete, so a one-off large capture does not stay resident.
        scratch.release_if_over_budget(BLUR_SCRATCH_RETAIN_BUDGET_BYTES);
    });
    out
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

/// What a scene item is to the shared desktop capture that translucent consumers (titlebars,
/// popups, menus) blur. Pure, so the selection rule is unit-tested without a `State`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CaptureRole {
    /// Desktop-layer surfaces: always captured.
    Desktop,
    /// A managed window: captured, so a titlebar blurs the windows beneath it.
    Window,
    /// A Dock (strut) above the desktop: captured. It is a blend target, not a desktop consumer.
    Dock,
    /// A translucent consumer (popup, top or overlay layer, override-redirect menu) or a surface with
    /// no `wl_surface`. Never captured, so a consumer never blurs its own pixels.
    Consumer,
}

/// Whether an item with `role` is drawn into the desktop capture.
pub(super) fn captures_for_desktop(role: CaptureRole) -> bool {
    !matches!(role, CaptureRole::Consumer)
}

/// Role of a layer surface: only the Bottom and Background layers are desktop.
pub(super) fn layer_role(desktop_layer: bool) -> CaptureRole {
    if desktop_layer {
        CaptureRole::Desktop
    } else {
        CaptureRole::Consumer
    }
}

/// Role of an unmanaged (X11 or override-redirect) surface. A below surface is desktop; an
/// above surface with a strut is a Dock; any other above surface is a menu or tooltip consumer.
pub(super) fn unmanaged_role(below: bool, strut: bool, has_surface: bool) -> CaptureRole {
    match (has_surface, below, strut) {
        (false, _, _) => CaptureRole::Consumer,
        (true, true, _) => CaptureRole::Desktop,
        (true, false, true) => CaptureRole::Dock,
        (true, false, false) => CaptureRole::Consumer,
    }
}

fn capture_role(state: &State, item: &crate::scene::SceneItem) -> CaptureRole {
    use crate::scene::SceneItem;
    match item {
        SceneItem::Layer { surface, .. } => {
            layer_role(matches!(surface.layer(), Layer::Bottom | Layer::Background))
        }
        SceneItem::Unmanaged(index) => match state.unmanaged.get(*index) {
            Some(entry) => unmanaged_role(
                entry.below,
                entry.strut.is_some(),
                entry.surface.wl_surface().is_some(),
            ),
            None => CaptureRole::Consumer,
        },
        SceneItem::Managed(_) => CaptureRole::Window,
        SceneItem::Popup { .. } => CaptureRole::Consumer,
    }
}

/// Whether the desktop capture may be taken at all. A locked session, flat glass or an opaque
/// cover hides every translucent consumer, so nothing reads the capture.
pub(super) fn desktop_capture_allowed(session_locked: bool, flat: bool, covered: bool) -> bool {
    !session_locked && !flat && !covered
}

/// Elements of the lower-z scene that translucent consumers blur, front to back: desktop layers,
/// below-unmanaged surfaces, managed windows and Docks. Built in capture mode (no backdrops), so
/// the capture never samples another capture. Consumers and the cursor are not in the list.
pub(super) fn desktop_elements(
    state: &State,
    renderer: &mut GlowRenderer,
    decorations: &mut Decorations,
    target: &CaptureTarget,
) -> Vec<Elem> {
    let mut out: Vec<Elem> = Vec::new();
    let scene_target = (!target.primary).then_some((&target.output, target.rect, target.scale));
    // Filtered lazily: the intermediate `items` Vec is gone, one allocation per capture build.
    scene_elements_with(
        state,
        renderer,
        decorations,
        true,
        &mut out,
        scene_target,
        |append| {
            walk_target::<()>(state, target, |item| {
                if captures_for_desktop(capture_role(state, &item)) {
                    append(item);
                }
                None
            });
        },
    );
    out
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

/// Buffer age of a desktop capture. 1 (repaint only what changed, pixel-identical to a full repaint)
/// needs both the texture holding the previous capture and the tracker that drew it; anything else
/// repaints the whole output.
fn capture_buffer_age(texture_kept: bool, tracker_kept: bool) -> usize {
    usize::from(texture_kept && tracker_kept)
}

/// One stamp entry per mapped surface under the desktop layers and below-unmanaged windows,
/// in scene order, read straight from surface state. A render element reports the same rect
/// and commit, so this checks the desktop cache without importing textures or building
/// elements. It is a superset of the captured elements: an extra entry only costs one
/// recapture, never a stale capture.
fn collect_desktop_stamp(state: &State, target: &CaptureTarget, out: &mut Vec<DesktopStampEntry>) {
    use crate::scene::SceneItem;
    let scale = target.scale;
    // Positions count every scene item, consumers included, so they match the consumer walk.
    let mut z = 0u32;
    walk_target::<()>(state, target, |item| {
        let this = z;
        z += 1;
        if !captures_for_desktop(capture_role(state, &item)) {
            return None;
        }
        match item {
            // The walk already reports the layer's layout origin (its geometry on this output).
            SceneItem::Layer { surface, origin } => {
                let origin = physical_point(origin.x, origin.y, scale);
                collect_tree_stamp(surface.wl_surface(), origin.to_f64(), scale, this, out);
            }
            SceneItem::Unmanaged(index) => {
                if let Some(surface) = state.unmanaged[index].surface.wl_surface() {
                    let geometry = state.unmanaged[index].surface.geometry();
                    let origin = physical_point(geometry.loc.x, geometry.loc.y, scale);
                    collect_tree_stamp(&surface, origin.to_f64(), scale, this, out);
                }
            }
            // A window's location moves with its frame, so a move changes its stamp rect. Its
            // client tree is stamped; its decorations are redrawn with the frame at the same rect.
            SceneItem::Managed(id) => {
                let (Some(managed), Some(surface)) =
                    (state.model.get(id), state.window_wl_surface(id))
                else {
                    return None;
                };
                let origin = {
                    let (gx, gy) = crate::handlers::xdg_window_geometry_offset(&surface);
                    physical_point(managed.rect.x - gx, managed.rect.y - gy, scale)
                };
                collect_tree_stamp(&surface, origin.to_f64(), scale, this, out);
            }
            SceneItem::Popup { .. } => {}
        }
        None
    });
}

/// Appends one entry per mapped surface in `surface`'s subtree, parents first, at `location`
/// (output physical px): the order `render_elements_from_surface_tree` emits in.
fn collect_tree_stamp(
    surface: &WlSurface,
    location: Point<f64, Physical>,
    scale: f64,
    z: u32,
    out: &mut Vec<DesktopStampEntry>,
) {
    with_surface_tree_downward(
        surface,
        location,
        |_, states, location| {
            let Some(data) = states.data_map.get::<RendererSurfaceStateUserData>() else {
                return TraversalAction::SkipChildren;
            };
            let Ok(data) = data.lock() else {
                return TraversalAction::SkipChildren;
            };
            match data.view() {
                Some(view) => {
                    let mut location = *location;
                    location += view.offset.to_f64().to_physical(scale);
                    TraversalAction::DoChildren(location)
                }
                None => TraversalAction::SkipChildren,
            }
        },
        |surface, states, location| {
            let Some(data) = states.data_map.get::<RendererSurfaceStateUserData>() else {
                return;
            };
            let Ok(data) = data.lock() else { return };
            let Some(view) = data.view() else { return };
            if data.buffer().is_none() {
                return;
            }
            let Some(logical_size) = data.buffer_size() else {
                return;
            };
            let buffer_scale = data.buffer_scale();
            let buffer_transform = data.buffer_transform();
            let mut location = *location;
            location += view.offset.to_f64().to_physical(scale);
            let rect =
                Rectangle::new(location, view.dst.to_f64().to_physical(scale)).to_i32_round();
            out.push(DesktopStampEntry {
                rect: physical_rect_key(rect),
                commit: data.current_commit(),
                surface: smithay::reexports::wayland_server::Resource::id(surface),
                z,
                location,
                buffer_size: logical_size.to_buffer(buffer_scale, buffer_transform),
                buffer_scale,
                buffer_transform,
                view: Some(view),
                damage: data.damage(),
            });
        },
        |_, _, _| true,
    );
}

/// `StampRect` for an already physical rectangle.
fn physical_rect_key(rect: Rectangle<i32, Physical>) -> StampRect {
    (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h)
}

/// A capture's damage tracker, reused only while the output, its size, scale and transform hold: a
/// tracker built before the scale applied keeps drawing the scene at the old scale.
type DesktopTracker = (
    dock_backdrop::TrackerKey,
    smithay::output::Output,
    OutputDamageTracker,
);

thread_local! {
    /// Stamp of the desktop scene, reused by every cache check so a steady frame allocates
    /// nothing. Only the rect and commit of each entry outlive the frame in `DesktopBackdrop`.
    static DESKTOP_STAMP: std::cell::RefCell<Vec<DesktopStampEntry>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// The desktop captures' damage trackers, one per output, kept across captures. Paired with the kept
    /// capture texture, each redraws only what changed since the previous capture (see
    /// `capture_buffer_age`).
    /// Keyed by output and size so a hotplug or resize starts clean.
    static DESKTOP_TRACKER: std::cell::RefCell<HashMap<String, DesktopTracker>> =
        std::cell::RefCell::new(HashMap::new());
}

/// The output a desktop capture stands for: its layout rect, scale and physical mode size, and the
/// scene it is drawn from. The primary keeps the shared scene walk; a secondary walks its own output
/// and lifts its layer origins, as its own scene build does, so its capture matches what it shows.
pub(super) struct CaptureTarget {
    output: smithay::output::Output,
    name: String,
    rect: Rect,
    scale: f64,
    size: Size<i32, Physical>,
    primary: bool,
}

impl CaptureTarget {
    /// The primary output, captured at the physical `size` the caller renders it at.
    fn primary(state: &State, size: Size<i32, Physical>) -> Self {
        Self {
            output: state.output.clone(),
            name: state.output.name(),
            rect: state.output_rect(),
            scale: state.output_scale(),
            size,
            primary: true,
        }
    }

    /// A secondary output (or the primary, when it is the one named), at its own scale and mode size.
    fn on(state: &State, output: &smithay::output::Output) -> Self {
        Self {
            output: output.clone(),
            name: output.name(),
            rect: state.output_rect_of_handle(output),
            scale: output.current_scale().fractional_scale(),
            size: output
                .current_mode()
                .map_or_else(|| state.physical_output_size(), |mode| mode.size),
            primary: *output == state.output,
        }
    }

    /// Layout-space physical origin of the capture: texel (0, 0) of its stored pixels.
    fn origin(&self) -> Point<i32, Physical> {
        capture_origin(self.rect, self.scale)
    }
}

/// Visits the scene items a capture of `target` is drawn from, front to back. The primary uses the
/// shared walk. A secondary walks its own output with layer origins lifted to layout space, the same
/// lift `build_elements_on_output` applies to that output's scene.
fn walk_target<T>(
    state: &State,
    target: &CaptureTarget,
    mut visit: impl FnMut(crate::scene::SceneItem) -> Option<T>,
) -> Option<T> {
    if target.primary {
        return crate::scene::walk_front_to_back(state, visit);
    }
    let rect = target.rect;
    crate::scene::walk_front_to_back_on(state, &target.output, move |item| {
        let item = match item {
            crate::scene::SceneItem::Layer { surface, origin } => crate::scene::SceneItem::Layer {
                surface,
                origin: layer_origin_on_layout(origin, rect),
            },
            other => other,
        };
        visit(item)
    })
}

/// Blur kernel reach in output physical pixels on an output at `scale`, for the largest blur (100%).
/// The capture is stored at 1/`DESKTOP_SCALE` (4) and blurred by a three-box Gaussian approximation:
/// at radius `r` stored texels the box radii sum to about `ceil(r) + 1`, so a stored sample reads
/// that many texels away. Each stored texel averages a 4x4 source block, and the crop rounds one
/// texel outward. At scale 1 (`r` = 6, box radii 2, 2, 3) this is `4 * (7 + 1) + 4 = 36`. The radius
/// grows with the output scale, so the margin does too. A lower-scene change within this distance of
/// a sampled rect can change the sampled pixels.
pub(super) fn desktop_blur_margin_px(scale: f64) -> i32 {
    let max_radius = desktop_blur_radius(100, scale).ceil() as i32;
    DESKTOP_SCALE as i32 * (max_radius + 3)
}

/// One stderr line when a popup's blurred tile is skipped, enabled by `FLAMEWM_DEBUG_BACKDROP=1` (the switch
/// the shell's `backdrop_trace` reads). A skipped tile is the visible symptom of an untiled menu.
pub(super) fn popup_tile_miss(name: &str, reason: &str) {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ENABLED.get_or_init(|| std::env::var_os("FLAMEWM_DEBUG_BACKDROP").is_some_and(|v| v == "1"))
    {
        flamewm_api::diag_eprintln!("flamewm-wayland: popup backdrop skipped on {name}: {reason}");
    }
}

/// Whether an unmanaged entry samples the desktop capture. Only an above, strutless, mapped
/// surface (a menu or tooltip tile) does: a Dock blends its own `dock_backdrop` capture, a below
/// surface is part of the captured scene rather than a reader, and an unmapped one draws nothing.
fn unmanaged_reads_desktop(below: bool, strut: bool, has_surface: bool) -> bool {
    // Without a wl_surface the entry draws nothing, so it must not widen the sampled region:
    // `unmanaged_role` still labels it a consumer for the scene-side predicates.
    has_surface && unmanaged_role(below, strut, has_surface) == CaptureRole::Consumer
}

/// A rect the blurred desktop is read at, grown by the blur kernel reach on every side.
fn sampled_region(rect: Rectangle<i32, Physical>, scale: f64) -> Rectangle<i32, Physical> {
    let margin = desktop_blur_margin_px(scale);
    Rectangle::new(
        (rect.loc.x - margin, rect.loc.y - margin).into(),
        (rect.size.w + 2 * margin, rect.size.h + 2 * margin).into(),
    )
}

/// Whether the shared titlebar fill is see-through and so reads the desktop capture. An opaque fill
/// (alpha 255) or flat glass covers what lies beneath, so no titlebar samples the capture.
pub(super) fn titlebar_reads_desktop(alpha: u8, flat: bool) -> bool {
    !flat && alpha < u8::MAX
}

/// Largest override-redirect surface (device px) treated as a transient reader: the taskbar
/// hover card (300x30 CSS, 36 000 px even at 200%) and surfaces of that size.
const TRANSIENT_CONSUMER_MAX_PX: i64 = 64 * 1024;

fn transient_consumer(size: Size<i32, Physical>) -> bool {
    i64::from(size.w) * i64::from(size.h) <= TRANSIENT_CONSUMER_MAX_PX
}

/// A transient reader never widens the sampled set when another reader already keeps a capture
/// alive: mapping a hover card would otherwise recapture and reblur the whole output (and keep
/// doing so while it covers an animating window). It crops the capture already held, which the
/// blur makes hard to tell from a fresh one. Alone, it is listed so that a capture exists.
fn add_transient_samplers(
    regions: &mut Vec<Sampler>,
    transient: &[(Rect, u32)],
    mut push: impl FnMut(Rect, u32, &mut Vec<Sampler>),
) {
    if regions.is_empty() {
        for &(rect, z) in transient {
            push(rect, z, regions);
        }
    }
}

/// Rects where the desktop capture is sampled, physical, widened by the blur kernel reach.
///
/// Only three things read this capture: a decorated window's titlebar (cropped at the bar rect), an
/// override-redirect menu/tooltip tile (`surface_backdrop`, cropped at its visible rect) and a translucent
/// native `xdg_popup` (cropped at its window geometry). A Dock
/// is captured into the scene but reads its own `dock_backdrop` capture instead, so listing it here
/// made its own hover damage invalidate the desktop capture on every commit. A managed window's
/// client area is likewise not sampled by its titlebar, which sits above it, so only the bar rect
/// is listed. A desktop commit outside all these regions changes no pixel any consumer shows.
fn desktop_consumer_regions(state: &State, target: &CaptureTarget, regions: &mut Vec<Sampler>) {
    use crate::scene::SceneItem;
    let scale = target.scale;
    // The capture is one texture covering its own output. A sampled rect wholly outside it is never
    // read, so listing it only turned unrelated damage there into a false recapture. Layout-space: the
    // output sits at its own origin, not at (0, 0).
    let output = capture_bounds(target.rect, scale, target.size);
    let push_sampled = |rect: Rect, z: u32, regions: &mut Vec<Sampler>| {
        if let Some(clipped) =
            sampled_region(client_backdrop_rect(rect, scale), scale).intersection(output)
            && clipped.size.w > 0
            && clipped.size.h > 0
        {
            regions.push(Sampler { rect: clipped, z });
        }
    };
    // An opaque or flat titlebar paints over whatever lies beneath it, so it reads nothing here.
    let (_, alpha) = titlebar_fill();
    let titlebars_read_desktop = titlebar_reads_desktop(alpha, glass_flat());
    // Each reader carries its scene position, from the same front-to-back walk the stamp uses, so a
    // surface above a reader can never dirty what the reader shows.
    let mut z = 0u32;
    let mut transient = Vec::new();
    walk_target::<()>(state, target, |item| {
        let this = z;
        z += 1;
        match item {
            SceneItem::Managed(id) if titlebars_read_desktop => {
                let managed = state.model.get(id)?;
                if managed.decorated() {
                    let frame = managed.frame();
                    push_sampled(
                        Rect::new(frame.x, frame.y, frame.w, TITLEBAR_HEIGHT),
                        this,
                        regions,
                    );
                }
            }
            SceneItem::Unmanaged(index) => {
                let entry = state.unmanaged.get(index)?;
                if unmanaged_reads_desktop(
                    entry.below,
                    entry.strut.is_some(),
                    entry.surface.wl_surface().is_some(),
                ) {
                    let rect = entry.visible_rect();
                    let rect = Rect::new(rect.loc.x, rect.loc.y, rect.size.w, rect.size.h);
                    if transient_consumer(client_backdrop_rect(rect, scale).size) {
                        transient.push((rect, this));
                    } else {
                        push_sampled(rect, this, regions);
                    }
                }
            }
            // A native xdg_popup reads the capture only while translucent, the same test its tile uses in
            // `render/mod.rs`. Unlisted, a lone popup left the list empty: the capture was dropped and the
            // popup never blurred, and damage under it was ignored, so its tile could show stale pixels.
            SceneItem::Popup { surface, origin }
                if !glass_flat() && surface_buffer_has_alpha(&surface) != Some(false) =>
            {
                push_sampled(native_popup_rect(&surface, origin), this, regions);
            }
            _ => {}
        }
        None
    });
    add_transient_samplers(regions, &transient, push_sampled);
}

/// Captures and blurs the desktop layer when the cached capture is missing, the output changed
/// size, or desktop-layer damage reaches a region a consumer shows. A commit whose damage misses
/// every consumer region (the marquee line moving across empty desktop) only advances the stored
/// commits, so a rubber-band drag costs no readback or blur. Steady-state frames read nothing back.
///
/// The render thread never waits for the GPU here. A recapture queues the scene render and an
/// asynchronous readback, maps that readback once its fence has signalled, and blurs on a worker
/// thread. Until the new capture is installed the previous desktop stays on screen. Called by both
/// the winit and DRM render paths before they build the frame.
pub(crate) fn refresh_desktop_backdrop(
    state: &State,
    renderer: &mut GlowRenderer,
    size: Size<i32, Physical>,
) -> Result<(), Box<dyn Error>> {
    refresh_capture(state, renderer, &CaptureTarget::primary(state, size))
}

/// [`refresh_desktop_backdrop`] for a secondary output: its own capture, rendered from its own scene at
/// its own scale. An output with no translucent reader keeps no capture and costs nothing here.
pub(crate) fn refresh_output_backdrop(
    state: &State,
    renderer: &mut GlowRenderer,
    output: &smithay::output::Output,
) -> Result<(), Box<dyn Error>> {
    refresh_capture(state, renderer, &CaptureTarget::on(state, output))
}

/// Captures and blurs the desktop of one output when its cached capture is missing, its size changed, or
/// desktop-layer damage reaches a region one of its consumers shows. Each output has its own capture slot,
/// its own readback and its own consumers, so a secondary output never reads the primary's pixels.
fn refresh_capture(
    state: &State,
    renderer: &mut GlowRenderer,
    target: &CaptureTarget,
) -> Result<(), Box<dyn Error>> {
    let name = target.name.as_str();
    // The blur only shows under window chrome and override-redirect surfaces, so a desktop with no
    // such reader drops the capture instead of recapturing. A locked session, flat glass (no
    // translucent material) and an opaque fullscreen cover all leave the capture without a reader.
    if !capture_permitted(state, &target.output) {
        cancel_pending_capture(name);
        state.decorations.borrow_mut().drop_desktop(name);
        return Ok(());
    }
    let mut clock = PhaseClock::start();
    let dims = (target.size.w.max(1) as usize, target.size.h.max(1) as usize);
    if !can_reduce_gpu(dims) {
        // There is no complete reduction block. Drop a differently sized backing and
        // let the normal unblurred surface render until the output grows again.
        cancel_pending_capture(name);
        state.decorations.borrow_mut().drop_desktop(name);
        return Ok(());
    }
    let scale = target.scale;
    let origin = target.origin();
    let blur_percent = DESKTOP_BLUR_PERCENT.load(std::sync::atomic::Ordering::Relaxed);
    // A capture in flight for another size or setting would not fit the output: drop it.
    let stale = PENDING_CAPTURE.with_borrow(|slots| {
        slots.iter().any(|pending| {
            let meta = pending.meta();
            meta.name == name
                && (meta.dims != dims
                    || meta.origin != origin
                    || meta.scale.to_bits() != scale.to_bits()
                    || meta.blur_percent != blur_percent)
        })
    });
    if stale {
        cancel_pending_capture(name);
    }
    advance_readback(renderer, state, name);
    // The cache check comes first: building elements imports textures and allocates, and a
    // steady frame only needs to compare a stamp.
    let cached = DESKTOP_CONSUMERS.with(|consumers| {
        let mut consumer_regions = consumers.borrow_mut();
        consumer_regions.clear();
        desktop_consumer_regions(state, target, &mut consumer_regions);
        let cached = if consumer_regions.is_empty() {
            None
        } else {
            Some(DESKTOP_STAMP.with(|slot| {
                let mut stamp = slot.borrow_mut();
                stamp.clear();
                collect_desktop_stamp(state, target, &mut stamp);
                let mut decorations = state.decorations.borrow_mut();
                let Some(desktop) = decorations.desktops.get_mut(name) else {
                    return false;
                };
                // A GPU capture does not survive a new GL context (resume).
                if desktop.gpu.as_ref().is_some_and(|gpu| !gpu.live(renderer)) {
                    return false;
                }
                if (desktop.width, desktop.height) != dims
                    || desktop.origin != origin
                    || !desktop
                        .pending_damage
                        .capture_key_matches(scale, blur_percent)
                {
                    return false;
                }
                match match_samplers(
                    &consumer_regions,
                    &mut desktop.commits,
                    stamp
                        .iter()
                        .map(|entry| (entry.rect, entry.commit, entry.z)),
                    |index, cached| desktop_damage(&stamp[index], cached, scale, &consumer_regions),
                ) {
                    Some(matched) => {
                        for (damage, z) in matched.ignored {
                            desktop.pending_damage.add_at(damage, z);
                        }
                        // A reader that now sees ignored damage from beneath it needs fresh pixels.
                        !desktop.pending_damage.overlaps_samplers(&consumer_regions)
                    }
                    // Also the damage-reaching-a-consumer case: keep the full capture. A local
                    // update (intersecting damage expanded by the blur radius) is not safe while
                    // the readback and blur are whole-texture and the previous blur radius and
                    // unblurred pixels are not kept.
                    None => false,
                }
            }))
        };
        consumer_regions.clear();
        if consumer_regions.capacity() > 4096 {
            consumer_regions.shrink_to(4096);
        }
        cached
    });
    let Some(cached) = cached else {
        cancel_pending_capture(name);
        state.decorations.borrow_mut().drop_desktop(name);
        return Ok(());
    };
    clock.split("commits");
    if cached {
        // The desktop on screen matches the scene again, so a capture still in flight would only
        // replace it with an older picture.
        cancel_pending_capture(name);
        return Ok(());
    }
    // A capture is already in flight for this output. It is never restarted here: a burst of scene
    // changes would otherwise render the whole scene synchronously on every
    // frame. The previous desktop stays on screen; the in-flight result installs when its fence
    // and blur finish, and that install requests a redraw. The next frame then captures the scene
    // as it stands, once, if it still differs.
    if cancel_pending_workspace_capture(name, state.model.current_workspace()) {
        // Workspace changes are discrete scene replacements, not a burst of ordinary damage. The
        // old workspace's GPU readback or blur must not serialize the new workspace's backdrop.
    } else if pending_for(name) {
        DESKTOP_STAMP.with(|slot| mark_superseded(name, &slot.borrow()));
        return Ok(());
    }
    if let Err(error) = start_capture(renderer, state, target, dims, blur_percent, &mut clock) {
        defer_failed_desktop_capture(state, error);
    }
    clock.report(dims.1);
    Ok(())
}

/// Renders the desktop scene into the capture texture and queues its readback. On failure,
/// preserve the previous backing and retry later without blocking the compositor on a CPU readback.
fn start_capture(
    renderer: &mut GlowRenderer,
    state: &State,
    target: &CaptureTarget,
    dims: (usize, usize),
    blur_percent: u8,
    clock: &mut PhaseClock,
) -> Result<(), Box<dyn Error>> {
    let name = target.name.as_str();
    // The scene is in layout space, so it is shifted by the output's origin: the texture is that output,
    // and texel (0, 0) is its top-left. Same relocation the DRM path applies per output.
    let origin = target.origin();
    let elements: Vec<RelocateRenderElement<Elem>> = {
        let mut decorations = state.decorations.borrow_mut();
        desktop_elements(state, renderer, &mut decorations, target)
    }
    .into_iter()
    .map(|element| {
        RelocateRenderElement::from_element(element, (-origin.x, -origin.y), Relocate::Relative)
    })
    .collect();
    clock.split("elements");
    let size = target.size;
    let buffer_size: Size<i32, Buffer> = Size::from((size.w, size.h));
    let mut scratch = state.decorations.borrow_mut().scratch.remove(name);
    let reused = take_scratch(&mut scratch, dims);
    let texture_kept = reused.is_some();
    let mut texture: GlesTexture = match reused {
        Some(texture) => texture,
        None => renderer.create_buffer(Fourcc::Abgr8888, buffer_size)?,
    };
    clock.split("texture");
    let tracker_key = dock_backdrop::tracker_key(
        (size.w, size.h),
        target.output.current_scale().fractional_scale(),
        target.output.current_transform(),
    );
    let (mut tracker, tracker_kept) = DESKTOP_TRACKER.with(|slots| {
        let mut slots = slots.borrow_mut();
        match slots.remove(name) {
            Some((tracked, output, tracker))
                if tracked == tracker_key && output == target.output =>
            {
                (tracker, true)
            }
            // Sized to the bound texture (`size`), not the output mode, so the whole target repaints.
            _ => (
                OutputDamageTracker::new(
                    size,
                    target.output.current_scale().fractional_scale(),
                    target.output.current_transform(),
                ),
                false,
            ),
        }
    });
    {
        let mut bound = renderer.bind(&mut texture)?;
        let age = capture_buffer_age(texture_kept, tracker_kept);
        let rendered = tracker.render_output(renderer, &mut bound, age, &elements, CLEAR)?;
        clock.gpu_wait(&rendered.sync);
    }
    clock.split("render");
    if gpu_blur::enabled() {
        let spare = state
            .decorations
            .borrow()
            .desktops
            .get(name)
            .and_then(|desktop| desktop.gpu.clone());
        if let Some(gpu) =
            gpu_blur::blur(renderer, &texture, dims, target.scale, blur_percent, spare)
        {
            // Blurred on the GPU: installed at once, with no readback, worker or tile cache.
            let commits: Vec<StampEntry> = DESKTOP_STAMP.with(|slot| {
                slot.borrow()
                    .iter()
                    .map(|entry| (entry.rect, entry.commit))
                    .collect()
            });
            DESKTOP_TRACKER.with(|slots| {
                slots.borrow_mut().insert(
                    name.to_owned(),
                    (tracker_key, target.output.clone(), tracker),
                );
            });
            {
                let mut decorations = state.decorations.borrow_mut();
                decorations.scratch.insert(name.to_owned(), (dims, texture));
                decorations.set_desktop_gpu(name, dims, origin, commits, gpu);
                if let Some(desktop) = decorations.desktops.get_mut(name) {
                    desktop
                        .pending_damage
                        .set_capture_key(target.scale, blur_percent);
                }
            }
            CAPTURE_FAILURES.set(0);
            // This frame's elements are not built yet, but another output may already be painted.
            if state.layout_outputs.len() > 1 {
                paint_output(state, &target.output);
            }
            clock.split("store");
            return Ok(());
        }
    }
    // The stamp was collected by this frame's cache check, so it describes the scene drawn above. Each
    // tile is keyed by the surfaces that reach it: a tile another workspace or window already blurred
    // with the same neighbourhood is copied from the cache instead of being blurred again.
    let (commits, tiles) = DESKTOP_STAMP.with(|slot| {
        let stamp = slot.borrow();
        let commits: Vec<StampEntry> = stamp
            .iter()
            .map(|entry| (entry.rect, entry.commit))
            .collect();
        let entries: Vec<TileEntry> = stamp
            .iter()
            .map(|entry| TileEntry {
                surface: entry.surface.clone(),
                rect: entry.rect,
                commit: entry.commit,
            })
            .collect();
        let tiles = plan_tiles(
            stored_size(dims),
            (origin.x, origin.y),
            desktop_blur_margin_px(target.scale),
            desktop_blur_radius(blur_percent, target.scale).to_bits(),
            &entries,
        );
        (commits, tiles)
    });
    DESKTOP_TRACKER.with(|slots| {
        slots.borrow_mut().insert(
            name.to_owned(),
            (tracker_key, target.output.clone(), tracker),
        );
    });
    let meta = CaptureMeta {
        name: name.to_owned(),
        output: target.output.clone(),
        workspace: state.model.current_workspace(),
        dims,
        scale: target.scale,
        origin,
        blur_percent,
        commits,
        tiles,
        superseded: false,
    };
    let readback = issue_reduced_gpu(renderer, &mut texture, dims);
    // GL orders queued readbacks ahead of later renders into this texture.
    state
        .decorations
        .borrow_mut()
        .scratch
        .insert(name.to_owned(), (dims, texture));
    match readback {
        Ok(readback) => {
            let ready = readback.ready();
            PENDING_CAPTURE.with_borrow_mut(|slots| {
                slots.push(PendingCapture::Readback { readback, meta });
            });
            if ready {
                advance_readback(renderer, state, name);
            } else {
                schedule_fence_poll(state);
            }
        }
        Err(error) => {
            defer_failed_desktop_capture(state, error);
        }
    }
    clock.split("store");
    Ok(())
}

#[cfg(test)]
mod capture_selection_tests {
    use super::*;

    fn committed(times: usize) -> CommitCounter {
        let mut commit = CommitCounter::default();
        for _ in 0..times {
            commit.increment();
        }
        commit
    }

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Physical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn desktop_layers_and_below_unmanaged_are_desktop() {
        assert_eq!(layer_role(true), CaptureRole::Desktop);
        assert_eq!(unmanaged_role(true, false, true), CaptureRole::Desktop);
        assert_eq!(unmanaged_role(true, true, true), CaptureRole::Desktop);
    }

    #[test]
    fn top_layers_and_popups_never_capture() {
        assert_eq!(layer_role(false), CaptureRole::Consumer);
        assert!(!captures_for_desktop(layer_role(false)));
        // An above-desktop menu is a consumer: it must not blur its own pixels.
        assert_eq!(unmanaged_role(false, false, true), CaptureRole::Consumer);
        assert!(!captures_for_desktop(unmanaged_role(false, false, true)));
    }

    #[test]
    fn docks_and_windows_are_captured_but_surfaceless_entries_are_not() {
        assert_eq!(unmanaged_role(false, true, true), CaptureRole::Dock);
        assert!(captures_for_desktop(CaptureRole::Dock));
        assert!(captures_for_desktop(CaptureRole::Window));
        assert!(captures_for_desktop(CaptureRole::Desktop));
        assert_eq!(unmanaged_role(true, true, false), CaptureRole::Consumer);
        assert_eq!(unmanaged_role(false, true, false), CaptureRole::Consumer);
    }

    #[test]
    fn locked_flat_or_covered_output_takes_no_capture() {
        assert!(desktop_capture_allowed(false, false, false));
        assert!(
            !desktop_capture_allowed(true, false, false),
            "locked session"
        );
        assert!(!desktop_capture_allowed(false, true, false), "flat glass");
        assert!(!desktop_capture_allowed(false, false, true), "opaque cover");
    }

    #[test]
    fn a_moved_window_invalidates_the_stamp() {
        let regions = [rect(0, 0, 400, 300)];
        // Cached at (100, 40); the window then moves to (160, 40).
        let mut cached = vec![((100, 40, 200, 150), committed(3))];
        assert!(
            stamp_matches_damage(
                &regions,
                &mut cached,
                std::iter::once(((160, 40, 200, 150), committed(3))),
                |_, _| StampDamage::None,
            )
            .is_none(),
            "a window move changes its stamp rect and must recapture"
        );
    }

    #[test]
    fn an_unchanged_stamp_does_not_recapture() {
        let regions = [rect(0, 0, 400, 300)];
        let mut cached = vec![((100, 40, 200, 150), committed(3))];
        let outcome = stamp_matches_damage(
            &regions,
            &mut cached,
            std::iter::once(((100, 40, 200, 150), committed(3))),
            |_, _| StampDamage::None,
        )
        .expect("an identical stamp keeps the capture");
        assert_eq!(outcome.ignored.len(), 0);
    }

    #[test]
    fn an_in_flight_capture_of_an_older_scene_is_superseded_on_move() {
        let entry = |x: i32, commit: usize| DesktopStampEntry {
            rect: (x, 40, 200, 150),
            commit: committed(commit),
            surface: ObjectId::null(),
            z: 3,
            // Only rect, commit and z decide the stamp; the rest is inert here.
            location: smithay::utils::Point::<f64, Physical>::from((0.0, 0.0)),
            buffer_size: smithay::utils::Size::<i32, smithay::utils::Buffer>::from((200, 150)),
            buffer_scale: 1,
            buffer_transform: smithay::utils::Transform::Normal,
            view: None,
            damage: smithay::backend::renderer::utils::DamageSnapshot::empty(),
        };
        // Captured at (100, 40); the scene then moved to (160, 40) while the capture was in flight.
        let recorded = vec![((100, 40, 200, 150), committed(3))];
        assert!(
            stamp_describes(&recorded, &[entry(100, 3)]),
            "an unchanged scene keeps the in-flight capture"
        );
        assert!(
            !stamp_describes(&recorded, &[entry(160, 3)]),
            "a moved window supersedes the in-flight capture"
        );
        assert!(
            !stamp_describes(&recorded, &[entry(100, 4)]),
            "a committed window supersedes the in-flight capture"
        );
        assert!(
            !stamp_describes(&recorded, &[entry(100, 3), entry(0, 1)]),
            "an added window supersedes the in-flight capture"
        );
    }
}

#[cfg(test)]
mod pending_damage_tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Physical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn exact_rects_leave_the_gap_between_them_a_miss() {
        let mut pending = PendingDamage::default();
        pending.add(rect(0, 0, 10, 10));
        pending.add(rect(30, 0, 10, 10));
        assert!(!pending.overlaps(rect(10, 0, 20, 10)), "undamaged gap");
        assert!(pending.overlaps(rect(5, 5, 1, 1)));
        assert!(pending.overlaps(rect(25, 5, 10, 1)));
        assert!(!pending.overlaps_any(&[rect(10, 0, 20, 10)]));
        assert!(pending.overlaps_any(&[rect(0, 0, 1, 1), rect(25, 5, 1, 1)]));
    }

    #[test]
    fn overflow_falls_back_to_the_conservative_bounding_box() {
        let mut pending = PendingDamage::default();
        for i in 0..MAX_PENDING_DAMAGE_RECTS as i32 {
            pending.add(rect(i * 10, 0, 5, 5));
        }
        assert_eq!(pending.bounds, None, "still exact at the bound");
        pending.add(rect(1000, 0, 5, 5));
        assert_eq!(pending.bounds, Some(rect(0, 0, 1005, 5)));
        assert_eq!(pending.rects.len(), 0);
        // The box covers the gap, so this recaptures although no exact rect is hit: it can only
        // over-approximate, never miss the new damage.
        assert!(pending.overlaps(rect(500, 0, 1, 1)));
        assert!(pending.overlaps(rect(1000, 0, 5, 5)));
    }

    #[test]
    fn nested_and_repeated_damage_does_not_consume_the_exact_budget() {
        let mut pending = PendingDamage::default();
        pending.add(rect(10, 10, 20, 20));
        pending.add(rect(12, 12, 5, 5));
        assert_eq!(
            pending.rects.iter().map(|(r, _)| *r).collect::<Vec<_>>(),
            vec![rect(10, 10, 20, 20)]
        );
        pending.add(rect(0, 0, 100, 100));
        assert_eq!(
            pending.rects.iter().map(|(r, _)| *r).collect::<Vec<_>>(),
            vec![rect(0, 0, 100, 100)]
        );
    }

    #[test]
    fn empty_damage_is_ignored() {
        let mut pending = PendingDamage::default();
        pending.add(rect(5, 5, 0, 10));
        pending.add(rect(5, 5, 10, 0));
        assert_eq!(pending, PendingDamage::default());
        assert!(!pending.overlaps(rect(0, 0, 10, 10)));
    }
}

#[cfg(test)]
mod scratch_tests {
    use super::{capture_buffer_age, take_scratch};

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

    #[test]
    fn partial_capture_needs_both_the_old_texture_and_its_tracker() {
        assert_eq!(capture_buffer_age(true, true), 1);
        assert_eq!(capture_buffer_age(true, false), 0);
        assert_eq!(capture_buffer_age(false, true), 0);
        assert_eq!(capture_buffer_age(false, false), 0);
    }
}

#[cfg(test)]
mod marquee_tests {
    use super::*;

    fn committed(times: usize) -> CommitCounter {
        let mut commit = CommitCounter::default();
        for _ in 0..times {
            commit.increment();
        }
        commit
    }

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Physical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    fn buffer_rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Buffer> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn a_commit_damaging_outside_every_region_is_ignored_and_stored() {
        let regions = [rect(0, 0, 100, 50)];
        let mut cached = vec![((0, 0, 100, 100), committed(1))];
        let outcome = stamp_matches_damage(
            &regions,
            &mut cached,
            std::iter::once(((0, 0, 100, 100), committed(2))),
            |_, _| StampDamage::Rects(vec![rect(150, 10, 10, 10)]),
        )
        .expect("damage outside the region keeps the backdrop");
        assert_eq!(
            cached[0].1,
            committed(2),
            "the cached commit advances so the damage history stays recent"
        );
        assert_eq!(outcome.ignored, vec![rect(150, 10, 10, 10)]);
    }

    #[test]
    fn a_commit_damaging_inside_a_region_recaptures() {
        let regions = [rect(0, 0, 100, 50)];
        let mut cached = vec![((0, 0, 100, 100), committed(1))];
        assert!(
            stamp_matches_damage(
                &regions,
                &mut cached,
                std::iter::once(((0, 0, 100, 100), committed(2))),
                |_, _| StampDamage::Rects(vec![rect(40, 10, 10, 10)]),
            )
            .is_none()
        );
    }

    #[test]
    fn an_unknown_commit_history_recaptures() {
        let regions = [rect(0, 0, 100, 50)];
        let mut cached = vec![((0, 0, 100, 100), committed(1))];
        assert!(
            stamp_matches_damage(
                &regions,
                &mut cached,
                std::iter::once(((0, 0, 100, 100), committed(2))),
                |_, _| StampDamage::Unknown,
            )
            .is_none()
        );
    }

    #[test]
    fn a_commit_without_pixel_damage_matches() {
        let regions = [rect(0, 0, 100, 50)];
        let mut cached = vec![((0, 0, 100, 100), committed(1))];
        let outcome = stamp_matches_damage(
            &regions,
            &mut cached,
            std::iter::once(((0, 0, 100, 100), committed(2))),
            |_, _| StampDamage::None,
        )
        .expect("a frame-callback-only commit changes nothing");
        assert_eq!(outcome.ignored.len(), 0);
        assert_eq!(cached[0].1, committed(2));
    }

    #[test]
    fn added_removed_or_reordered_entries_recapture() {
        let regions = [rect(0, 0, 100, 50)];
        let mut cached = vec![
            ((0, 0, 10, 10), committed(1)),
            ((20, 0, 10, 10), committed(2)),
        ];
        // Extra entry.
        assert!(
            stamp_matches_damage(
                &regions,
                &mut cached,
                [
                    ((0, 0, 10, 10), committed(1)),
                    ((20, 0, 10, 10), committed(2)),
                    ((40, 0, 10, 10), committed(3)),
                ]
                .into_iter(),
                |_, _| StampDamage::None,
            )
            .is_none()
        );
        // Missing entry.
        assert!(
            stamp_matches_damage(
                &regions,
                &mut cached,
                std::iter::once(((0, 0, 10, 10), committed(1))),
                |_, _| StampDamage::None,
            )
            .is_none()
        );
        // Restacked entries: the same elements in another order.
        assert!(
            stamp_matches_damage(
                &regions,
                &mut cached,
                [
                    ((20, 0, 10, 10), committed(2)),
                    ((0, 0, 10, 10), committed(1)),
                ]
                .into_iter(),
                |_, _| StampDamage::None,
            )
            .is_none()
        );
    }

    #[test]
    fn buffer_damage_maps_to_output_physical_coordinates() {
        // A 2x buffer on a 2x output: buffer pixels equal output physical pixels.
        let mapped = map_surface_damage(
            buffer_rect(10, 20, 5, 5),
            (200, 200).into(),
            2,
            Transform::Normal,
            None,
            (100.0, 50.0).into(),
            2.0,
        )
        .expect("mapped damage");
        assert_eq!(mapped, rect(110, 70, 5, 5));
    }

    #[test]
    fn buffer_damage_maps_through_the_viewport() {
        let view = SurfaceView {
            src: Rectangle::from_size((50.0, 50.0).into()),
            dst: (100, 100).into(),
            offset: (0, 0).into(),
        };
        // The viewport doubles the surface: 10 logical px become 20 output px.
        let mapped = map_surface_damage(
            buffer_rect(10, 10, 10, 10),
            (50, 50).into(),
            1,
            Transform::Normal,
            Some(view),
            (5.0, 5.0).into(),
            1.0,
        )
        .expect("mapped damage");
        assert_eq!(mapped, rect(25, 25, 20, 20));
    }

    #[test]
    fn damage_cropped_away_by_the_viewport_maps_to_nothing() {
        let view = SurfaceView {
            src: Rectangle::new((10.0, 10.0).into(), (20.0, 20.0).into()),
            dst: (40, 40).into(),
            offset: (0, 0).into(),
        };
        assert_eq!(
            map_surface_damage(
                buffer_rect(0, 0, 5, 5),
                (50, 50).into(),
                1,
                Transform::Normal,
                Some(view),
                (0.0, 0.0).into(),
                1.0,
            ),
            None
        );
    }

    #[test]
    fn union_rect_covers_both_inputs() {
        let a = rect(10, 10, 10, 10);
        let b = rect(30, 5, 5, 20);
        assert_eq!(union_rect(a, b), rect(10, 5, 25, 20));
        assert_eq!(union_rect(b, a), rect(10, 5, 25, 20));
    }
}

#[cfg(test)]
mod wrapper_skip_tests {
    use super::*;

    fn all_true() -> WrapperSkip {
        WrapperSkip {
            fullscreen: true,
            alpha: 1.0,
            unclipped: true,
            buffer_has_alpha: Some(false),
            opaque_covers_geometry: true,
            covers_output: true,
            nothing_above: true,
        }
    }

    fn output() -> Rectangle<i32, Physical> {
        Rectangle::new((0, 0).into(), (1920, 1080).into())
    }

    #[test]
    fn fullscreen_opaque_unclipped_uncovered_root_skips_the_wrapper() {
        assert!(skip_translucent_wrapper(all_true()));
    }

    #[test]
    fn each_required_condition_keeps_the_wrapper() {
        type SkipCase = (&'static str, fn(&mut WrapperSkip));
        let cases: [SkipCase; 7] = [
            ("not fullscreen", |s| s.fullscreen = false),
            ("translucent alpha", |s| s.alpha = 0.99),
            ("clip program active", |s| s.unclipped = false),
            ("buffer has alpha", |s| s.buffer_has_alpha = Some(true)),
            ("buffer opacity unknown", |s| s.buffer_has_alpha = None),
            ("opaque region short of geometry", |s| {
                s.opaque_covers_geometry = false;
            }),
            ("geometry short of output", |s| s.covers_output = false),
        ];
        for (name, tweak) in cases {
            let mut skip = all_true();
            tweak(&mut skip);
            assert!(
                !skip_translucent_wrapper(skip),
                "{name} must keep the wrapper"
            );
        }
        let mut stacked = all_true();
        stacked.nothing_above = false;
        assert!(
            !skip_translucent_wrapper(stacked),
            "an element above must keep the wrapper"
        );
    }

    #[test]
    fn opaque_covers_needs_one_rectangle_over_the_whole_geometry() {
        let geometry = Rectangle::new((0, 0).into(), (1920, 1080).into());
        assert!(opaque_covers(&[output()], geometry));
        assert!(!opaque_covers(&[], geometry));
        let half = Rectangle::new((0, 0).into(), (960, 1080).into());
        assert!(!opaque_covers(&[half], geometry));
    }
}

#[cfg(test)]
mod dmabuf_fourcc_tests {
    use super::*;

    #[test]
    fn x_formats_are_opaque() {
        for code in [
            Fourcc::Xrgb8888,
            Fourcc::Xbgr8888,
            Fourcc::Rgbx8888,
            Fourcc::Bgrx8888,
            Fourcc::Xrgb2101010,
            Fourcc::Xbgr2101010,
            Fourcc::Rgb888,
            Fourcc::Bgr888,
            Fourcc::Rgb565,
            Fourcc::Bgr565,
        ] {
            assert_eq!(dmabuf_fourcc_opaque(code), Some(false), "{code:?}");
        }
    }

    #[test]
    fn alpha_capable_and_unknown_formats_are_none() {
        for code in [
            Fourcc::Argb8888,
            Fourcc::Abgr8888,
            Fourcc::Argb2101010,
            Fourcc::Abgr2101010,
            Fourcc::Xrgb8888_a8,
            Fourcc::Xbgr8888_a8,
            Fourcc::Yuyv,
        ] {
            assert_eq!(dmabuf_fourcc_opaque(code), None, "{code:?}");
        }
    }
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
    fn cached_column_table_never_leaks_between_crops() {
        // Each call sees the previous call's cached column table (or a miss). Interleave repeats,
        // a same-origin crop of another source width, and a size change, and require every result
        // to equal the per-pixel reference computed from scratch.
        let calls = [
            ((200, 120), (7, 9), 61, 44, 1.5),
            ((200, 120), (7, 9), 61, 44, 1.5),
            ((201, 120), (7, 9), 61, 44, 1.5),
            ((203, 117), (-5, -3), 190, 110, 1.0),
            ((200, 120), (7, 9), 61, 44, 1.5),
            ((64, 64), (0, 0), 1, 1, 1.0),
            ((200, 120), (7, 9), 33, 20, 1.5),
            ((257, 31), (250, 20), 40, 30, 1.25),
        ];
        for (src, origin, w, h, scale) in calls {
            let (sw, sh) = stored_size(src);
            let pixels = noise(sw * sh * 4);
            let fast = crop_capture(&pixels, src, origin, w, h, scale);
            let slow = crop_capture_reference(&pixels, src, origin, w, h, scale);
            let worst = fast
                .iter()
                .zip(&slow)
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap_or(0);
            assert!(
                worst <= 1,
                "cached crop src {src:?} origin {origin:?} {w}x{h} scale {scale}: off by {worst}"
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

#[cfg(test)]
mod consumer_region_tests {
    use super::{
        Physical, Rectangle, desktop_blur_margin_px, desktop_blur_radius, sampled_region,
        unmanaged_reads_desktop,
    };

    #[test]
    fn only_a_mapped_above_menu_reads_the_desktop_capture() {
        assert!(unmanaged_reads_desktop(false, false, true));
        assert!(
            !unmanaged_reads_desktop(false, true, true),
            "a Dock blends its own capture"
        );
        assert!(
            !unmanaged_reads_desktop(true, false, true),
            "a below surface is captured"
        );
        assert!(
            !unmanaged_reads_desktop(false, false, false),
            "unmapped draws nothing"
        );
    }

    #[test]
    fn a_sampled_rect_grows_by_the_blur_kernel_reach_on_every_side() {
        let rect = Rectangle::<i32, Physical>::new((100, 200).into(), (50, 20).into());
        for scale in [1.0, 1.25, 2.0] {
            let margin = desktop_blur_margin_px(scale);
            let grown = sampled_region(rect, scale);
            assert_eq!(grown.loc.x, 100 - margin);
            assert_eq!(grown.loc.y, 200 - margin);
            assert_eq!(grown.size.w, 50 + 2 * margin);
            assert_eq!(grown.size.h, 20 + 2 * margin);
        }
    }

    #[test]
    fn scale_one_keeps_the_reach_derived_for_the_largest_radius() {
        // 100% blur is 24 logical px = 6 stored texels at scale 1: reach 7 texels + 1 crop texel,
        // 4 physical px each, plus the 4 px outward crop -> 36.
        assert_eq!(desktop_blur_margin_px(1.0), 36);
    }

    #[test]
    fn blur_radius_and_reach_scale_with_the_output() {
        // The same logical blur covers the same logical extent at 200% as at 100%.
        let at_one = desktop_blur_radius(100, 1.0);
        assert_eq!(at_one, 6.0);
        assert_eq!(desktop_blur_radius(100, 2.0), 2.0 * at_one);
        assert_eq!(desktop_blur_radius(50, 2.0), at_one);
        assert!(desktop_blur_margin_px(2.0) > desktop_blur_margin_px(1.0));
        assert!(desktop_blur_margin_px(1.25) > desktop_blur_margin_px(1.0));
    }
}

#[cfg(test)]
mod async_readback_tests {
    use super::*;

    /// Deterministic RGBA test image, every byte different enough to expose a misplaced block.
    fn image((w, h): (usize, usize)) -> Vec<u8> {
        (0..w * h * 4)
            .map(|i| ((i * 37 + i / 7 * 11) % 251) as u8)
            .collect()
    }

    /// The readback the GPU would deliver: whole 4x4 blocks box-averaged (rounded as the CPU strip
    /// path rounds), the remainder rows and columns as raw pixels.
    fn readback_parts(full: &[u8], (w, h): (usize, usize)) -> ReducedBytes {
        let (fw, fh) = (w / DESKTOP_SCALE, h / DESKTOP_SCALE);
        let px = |x: usize, y: usize| (y * w + x) * 4;
        let mut quarter = Vec::with_capacity(fw * fh * 4);
        for sy in 0..fh {
            for sx in 0..fw {
                let mut sum = [0u32; 4];
                for y in 0..DESKTOP_SCALE {
                    for x in 0..DESKTOP_SCALE {
                        for (total, byte) in
                            sum.iter_mut().zip(&full[px(sx * 4 + x, sy * 4 + y)..][..4])
                        {
                            *total += u32::from(*byte);
                        }
                    }
                }
                quarter.extend(sum.map(|total| ((total + 8) / 16) as u8));
            }
        }
        let rest_rows = h - 4 * fh;
        let bottom = if rest_rows > 0 {
            full[px(0, 4 * fh)..px(0, h)].to_vec()
        } else {
            Vec::new()
        };
        let rest_cols = w - 4 * fw;
        let mut right = Vec::new();
        if rest_cols > 0 {
            for y in 0..4 * fh {
                right.extend_from_slice(&full[px(4 * fw, y)..px(w, y)]);
            }
        }
        ReducedBytes {
            quarter,
            bottom,
            right,
        }
    }

    #[test]
    fn assembled_readback_matches_the_cpu_box_average() {
        // Multiples of 4, and sizes with a remainder row, a remainder column, or both.
        for dims in [(16, 12), (13, 10), (17, 8), (9, 11), (1180, 641)] {
            let full = image(dims);
            let mut reference = vec![0u8; stored_size(dims).0 * stored_size(dims).1 * 4];
            downscale_strip(
                &full,
                (dims.0, 0, dims.1),
                &mut reference,
                stored_size(dims),
            );
            let parts = readback_parts(&full, dims);
            let assembled = assemble_reduced(dims, &parts).expect("well-sized readback");
            assert_eq!(assembled, reference, "dims {dims:?}");
        }
    }

    #[test]
    fn a_short_readback_is_rejected_not_indexed() {
        let dims = (13, 10);
        let mut parts = readback_parts(&image(dims), dims);
        parts.bottom.pop();
        assert!(assemble_reduced(dims, &parts).is_err());
        let mut parts = readback_parts(&image(dims), dims);
        parts.quarter.truncate(3);
        assert!(assemble_reduced(dims, &parts).is_err());
    }

    #[test]
    fn a_capture_smaller_than_one_block_is_rejected() {
        let parts = ReducedBytes {
            quarter: Vec::new(),
            bottom: Vec::new(),
            right: Vec::new(),
        };
        assert!(assemble_reduced((3, 40), &parts).is_err());
    }
}

/// Scoped benchmark of one component: the render-thread cost of one desktop recapture. A synthetic
/// scene of [`LAYERS`] full-output texture draws stands in for the element list, so the GPU has real
/// work to queue. It is not the scene's content that is measured but the readback path around it.
#[cfg(all(test, feature = "drm"))]
mod recapture_bench {
    use super::*;
    use smithay::backend::allocator::gbm::GbmDevice;
    use smithay::backend::egl::{EGLContext, EGLDisplay};
    use smithay::backend::renderer::glow::GlowRenderer;
    use smithay::backend::renderer::{Color32F, Frame as _, Renderer as _};

    const WARMUP: usize = 5;
    const SAMPLES: usize = 40;
    const LAYERS: usize = 120;
    const DIMS: (usize, usize) = (1920, 1080);

    /// Headless GLES over a render node, as the DRM backend builds its renderer. `None` when this
    /// machine has no usable render node, so the benchmark skips instead of failing.
    #[allow(
        unsafe_code,
        reason = "test-only: EGL display and renderer creation are unsafe in smithay"
    )]
    fn open_renderer() -> Option<(EGLDisplay, GlowRenderer)> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/dri/renderD128")
            .ok()?;
        let gbm = GbmDevice::new(file).ok()?;
        // SAFETY: the display is kept alive for the whole benchmark, next to the renderer built on it.
        let egl = unsafe { EGLDisplay::new(gbm) }.ok()?;
        let context = EGLContext::new(&egl).ok()?;
        // SAFETY: the renderer is the only user of this context and runs on this thread.
        let renderer = unsafe { GlowRenderer::new(context) }.ok()?;
        Some((egl, renderer))
    }

    fn draw_scene(
        renderer: &mut GlowRenderer,
        target: &mut GlesTexture,
        source: &GlesTexture,
    ) -> Result<(), Box<dyn Error>> {
        let size = Size::<i32, Physical>::from((DIMS.0 as i32, DIMS.1 as i32));
        let dst = Rectangle::<i32, Physical>::from_size(size);
        let src = Rectangle::<f64, Buffer>::from_size(Size::from((DIMS.0 as f64, DIMS.1 as f64)));
        let mut bound = renderer.bind(target)?;
        let mut frame = renderer.render(&mut bound, size, Transform::Normal)?;
        frame.clear(Color32F::new(0.0, 0.0, 0.0, 1.0), &[dst])?;
        for _ in 0..LAYERS {
            frame.render_texture_from_to(source, src, dst, &[dst], &[], Transform::Normal, 1.0)?;
        }
        let _ = frame.finish()?;
        Ok(())
    }

    /// Mean per-phase time of [`SAMPLES`] recaptures, phases: scene, issue, wait, readback, cpu (assemble +
    /// blur). The caller decides which phases the render thread pays for in each order (see the test).
    fn sample(
        renderer: &mut GlowRenderer,
        texture: &mut GlesTexture,
        source: &GlesTexture,
    ) -> [Duration; 5] {
        let mut totals = [Duration::ZERO; 5];
        for index in 0..WARMUP + SAMPLES {
            let mut phase = [Duration::ZERO; 5];
            let started = Instant::now();
            draw_scene(renderer, texture, source).expect("scene draws");
            phase[0] = started.elapsed();
            let started = Instant::now();
            let readback = issue_reduced_gpu(renderer, texture, DIMS).expect("readback issues");
            phase[1] = started.elapsed();
            let started = Instant::now();
            let _ = readback.sync.wait();
            phase[2] = started.elapsed();
            let started = Instant::now();
            let parts = read_back_reduced(renderer, &readback).expect("readback maps");
            phase[3] = started.elapsed();
            drop(readback);
            let started = Instant::now();
            let stored = assemble_reduced(DIMS, &parts).expect("assembles");
            let blurred = blur_reduced(stored, stored_size(DIMS), 1.0, 100);
            std::hint::black_box(blurred);
            phase[4] = started.elapsed();
            if index >= WARMUP {
                for (total, time) in totals.iter_mut().zip(phase) {
                    *total += time;
                }
            }
        }
        totals.map(|time| time / SAMPLES as u32)
    }

    /// A yellow scene must come back yellow (R, G, B, A), in the quarter image and in the
    /// remainder strips alike. Swapped channels would read cyan.
    #[test]
    #[ignore = "needs /dev/dri/renderD128; run with --ignored"]
    fn reduced_readback_keeps_rgb_order() {
        let Some((_egl, mut renderer)) = open_renderer() else {
            flamewm_api::diag_eprintln!("readback order test skipped: no GLES render node");
            return;
        };
        // Not divisible by 4, so both remainder strips are read back too.
        let dims = (66usize, 66usize);
        let size = Size::<i32, Physical>::from((dims.0 as i32, dims.1 as i32));
        let mut texture: GlesTexture = renderer
            .create_buffer(
                Fourcc::Abgr8888,
                Size::<i32, Buffer>::from((size.w, size.h)),
            )
            .expect("capture texture");
        {
            let mut bound = renderer.bind(&mut texture).expect("bind");
            let mut frame = renderer
                .render(&mut bound, size, Transform::Normal)
                .expect("frame");
            frame
                .clear(
                    Color32F::new(1.0, 1.0, 0.0, 1.0),
                    &[Rectangle::from_size(size)],
                )
                .expect("clear");
            let _ = frame.finish().expect("finish");
        }
        let readback = issue_reduced_gpu(&mut renderer, &mut texture, dims).expect("issues");
        let _ = readback.sync.wait();
        let parts = read_back_reduced(&mut renderer, &readback).expect("maps");
        let stored = assemble_reduced(dims, &parts).expect("assembles");
        for pixel in stored.as_chunks::<4>().0 {
            assert_eq!(pixel, &[255, 255, 0, 255]);
        }
    }

    #[test]
    #[ignore = "scoped GPU benchmark: needs /dev/dri/renderD128; run with --ignored --nocapture"]
    fn recapture_render_thread_composition() {
        let Some((_egl, mut renderer)) = open_renderer() else {
            flamewm_api::diag_eprintln!("RECAPTURE_BENCH skipped: no GLES render node");
            return;
        };
        let size: Size<i32, Buffer> = Size::from((DIMS.0 as i32, DIMS.1 as i32));
        let mut texture = renderer
            .create_buffer(Fourcc::Abgr8888, size)
            .expect("capture texture");
        let source = renderer
            .create_buffer(Fourcc::Abgr8888, size)
            .expect("source texture");
        let names = ["scene", "issue", "gpu_wait", "readback", "cpu_blur"];
        // One run, two accountings. Before: every phase runs on the render thread (the GPU wait inside
        // the readback, the blur inline). After: the wait is a fence a later frame polls, the blur runs on
        // the worker, so only scene, issue and the readback copy (issued once the fence signalled) remain.
        let phase = sample(&mut renderer, &mut texture, &source);
        let before: Duration = phase.iter().sum();
        let after = phase[0] + phase[1] + phase[3];
        let mut line = String::from("RECAPTURE_BENCH");
        for (name, time) in names.iter().zip(phase) {
            line.push_str(&format!(" {name}_ms={:.3}", time.as_secs_f64() * 1e3));
        }
        line.push_str(&format!(
            " render_thread_before_ms={:.3} render_thread_after_ms={:.3} samples={SAMPLES} layers={LAYERS} dims={}x{}",
            before.as_secs_f64() * 1e3,
            after.as_secs_f64() * 1e3,
            DIMS.0,
            DIMS.1
        ));
        flamewm_api::diag_eprintln!("{line}");
    }
}

#[cfg(test)]
mod titlebar_gate_tests {
    use super::*;

    #[test]
    fn only_a_see_through_titlebar_outside_flat_glass_reads_the_desktop() {
        assert!(titlebar_reads_desktop(0, false));
        assert!(titlebar_reads_desktop(254, false));
        assert!(!titlebar_reads_desktop(u8::MAX, false));
        assert!(!titlebar_reads_desktop(0, true));
        assert!(!titlebar_reads_desktop(254, true));
    }
}

/// Decision-level capture counters: a match that returns `None` is a recapture, anything else keeps the
/// desktop capture. Each case drives one commit through [`match_samplers`] and counts the captures.
#[cfg(test)]
mod sampler_reach_tests {
    use super::*;

    fn bar() -> Rectangle<i32, Physical> {
        rect(0, 0, 100, 30)
    }

    fn committed(counter: usize) -> CommitCounter {
        // Smithay commit counters only compare for equality here, so a counter built from a fresh
        // commit is enough. Mirrors the helper the plain-region tests use.
        let mut counter_value = CommitCounter::default();
        for _ in 0..counter {
            counter_value.increment();
        }
        counter_value
    }

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Physical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    /// Captures one commit (damage `damage` at scene position `z`) against a sampler at `sampler_z`.
    /// Returns 1 when the commit forces a recapture, 0 when the capture is kept.
    fn captures_for_commit(
        sampler_z: u32,
        z: u32,
        damage: Rectangle<i32, Physical>,
        moved_to: Option<StampRect>,
    ) -> u32 {
        let samplers = [Sampler {
            rect: bar(),
            z: sampler_z,
        }];
        let stored = (0, 0, 100, 100);
        let mut cached = vec![(stored, committed(1))];
        let current = moved_to.unwrap_or(stored);
        let outcome = match_samplers(
            &samplers,
            &mut cached,
            std::iter::once((current, committed(2), z)),
            |_, _| StampDamage::Rects(vec![damage]),
        );
        u32::from(outcome.is_none())
    }

    #[test]
    fn a_window_above_the_sampler_never_captures() {
        // Sampler at scene position 5; a commit from position 2 (above it) that overlaps its bar.
        assert_eq!(captures_for_commit(5, 2, rect(10, 10, 20, 10), None), 0);
    }

    #[test]
    fn a_window_beneath_the_sampler_captures_when_it_overlaps() {
        assert_eq!(captures_for_commit(5, 7, rect(10, 10, 20, 10), None), 1);
    }

    #[test]
    fn the_samplers_own_surface_captures_when_it_overlaps() {
        // Same position: the sampler's own client sits under its titlebar.
        assert_eq!(captures_for_commit(5, 5, rect(10, 10, 20, 10), None), 1);
    }

    #[test]
    fn a_beneath_commit_outside_the_bar_does_not_capture() {
        assert_eq!(captures_for_commit(5, 7, rect(300, 10, 20, 10), None), 0);
    }

    #[test]
    fn a_window_above_that_moves_under_the_bar_never_captures() {
        // The entry moves from far away onto the bar; it sits above the sampler.
        let moved = Some((5, 5, 40, 20));
        assert_eq!(captures_for_commit(5, 2, rect(0, 0, 0, 0), moved), 0);
    }

    #[test]
    fn a_window_beneath_that_moves_under_the_bar_captures() {
        let moved = Some((5, 5, 40, 20));
        assert_eq!(captures_for_commit(5, 7, rect(0, 0, 0, 0), moved), 1);
    }

    #[test]
    fn with_no_sampler_nothing_captures() {
        let samplers: [Sampler; 0] = [];
        let mut cached = vec![((0, 0, 100, 100), committed(1))];
        let outcome = match_samplers(
            &samplers,
            &mut cached,
            std::iter::once(((0, 0, 100, 100), committed(2), 7)),
            |_, _| StampDamage::Rects(vec![rect(10, 10, 20, 10)]),
        );
        assert!(outcome.is_some());
    }

    #[test]
    fn ignored_damage_keeps_its_position_and_only_beneath_damage_reaches_a_sampler() {
        let mut pending = PendingDamage::default();
        pending.add_at(rect(10, 10, 20, 10), 2);
        let above = [Sampler { rect: bar(), z: 5 }];
        assert!(
            !pending.overlaps_samplers(&above),
            "damage above the sampler"
        );
        pending.add_at(rect(10, 10, 20, 10), 7);
        assert!(
            pending.overlaps_samplers(&above),
            "damage beneath the sampler"
        );
    }

    #[test]
    fn a_merged_rect_keeps_the_highest_position_so_it_never_reaches_fewer() {
        let mut pending = PendingDamage::default();
        pending.add_at(rect(10, 10, 20, 10), 2);
        // A beneath commit covering the stored rect absorbs it; the merge must keep position 7.
        pending.add_at(rect(0, 0, 60, 40), 7);
        assert!(pending.overlaps_samplers(&[Sampler { rect: bar(), z: 5 }]));
    }
}

#[cfg(test)]
mod tiled_blur_tests {
    use super::*;
    use flamewm_image_core::blur::frosted_backdrop_with;

    fn noise_image(width: u32, height: u32) -> RgbaImage {
        let mut state = 0x9e37_79b9_u32;
        let pixels = (0..width as usize * height as usize * 4)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state >> 24) as u8
            })
            .collect();
        RgbaImage {
            width,
            height,
            pixels,
        }
    }

    /// A tile blurred on its own reads the whole source with the same clamping, so it matches the
    /// whole-image blur cut to the tile. Tile origins are multiples of the downsample factor, so the
    /// downsampled grid lines up too. The float running sums start at each tile's own buffer, so a
    /// value may differ by one.
    #[test]
    fn a_tile_blur_matches_the_whole_image_blur_cut_to_the_tile() {
        let (w, h) = (37_usize, 23_usize);
        let source = noise_image(w as u32, h as u32);
        for radius in [0.6_f32, 2.5, 6.0, 9.0] {
            let mut scratch = BlurScratch::new();
            let whole = frosted_backdrop_with(
                &mut scratch,
                &source,
                ImageRect {
                    x: 0,
                    y: 0,
                    width: w as u32,
                    height: h as u32,
                },
                radius,
                None,
            );
            for y in (0..h).step_by(16) {
                for x in (0..w).step_by(16) {
                    let (tw, th) = (16.min(w - x), 16.min(h - y));
                    let tile = frosted_backdrop_with(
                        &mut scratch,
                        &source,
                        ImageRect {
                            x: x as i32,
                            y: y as i32,
                            width: tw as u32,
                            height: th as u32,
                        },
                        radius,
                        None,
                    );
                    for row in 0..th {
                        let got = &tile.pixels[row * tw * 4..][..tw * 4];
                        let want = &whole.pixels[((y + row) * w + x) * 4..][..tw * 4];
                        for (a, b) in got.iter().zip(want) {
                            assert!(
                                a.abs_diff(*b) <= 1,
                                "radius {radius} tile ({x},{y}) row {row}: {a} vs {b}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "bench_backdrop.rs"]
mod bench_backdrop;

#[cfg(test)]
#[path = "bench_popup_tile.rs"]
mod bench_popup_tile;

#[cfg(test)]
mod transient_consumer_tests {
    use super::*;

    #[test]
    fn hover_card_is_transient_and_a_menu_is_not() {
        assert!(transient_consumer(Size::from((375, 38))));
        assert!(transient_consumer(Size::from((600, 60))));
        assert!(!transient_consumer(Size::from((400, 530))));
    }

    #[test]
    fn transient_reader_is_listed_only_when_alone() {
        let card = [(Rect::new(0, 0, 300, 30), 0)];
        let push = |rect: Rect, z: u32, regions: &mut Vec<Sampler>| {
            regions.push(Sampler {
                rect: client_backdrop_rect(rect, 1.0),
                z,
            });
        };
        let mut regions = Vec::new();
        add_transient_samplers(&mut regions, &card, push);
        assert_eq!(regions.len(), 1);
        add_transient_samplers(&mut regions, &card, push);
        assert_eq!(regions.len(), 1);
    }
}

#[cfg(test)]
mod corner_tests {
    use super::*;

    #[test]
    fn a_client_window_stays_opaque_except_its_corners() {
        let all = Rectangle::new((0, 0).into(), (100, 80).into());
        let kept = without_corners(&[all], (100, 80).into(), 10);
        let area: i32 = kept.iter().map(|rect| rect.size.w * rect.size.h).sum();
        assert_eq!(area, 100 * 80 - 4 * 100);
        assert!(kept.iter().all(|rect| !rect.contains((0, 0))));
        assert_eq!(without_corners(&[], (100, 80).into(), 10).len(), 0);
    }
}
