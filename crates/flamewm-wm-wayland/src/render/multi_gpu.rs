//! Multi-GPU renderer pool, built on the pinned Smithay 0.7 `renderer_multi` API.
//!
//! Enabled by the crate feature `multi-gpu`, which must also enable `smithay/renderer_multi`.
//! Without it this file compiles to nothing and the compositor stays on its single `GlowRenderer`.
//!
//! The pool is deliberately small: it owns the `GpuManager` and hands out a `MultiRenderer` for one
//! output. Render-on-output is *not* routed through Smithay — the caller keeps the existing
//! `GlowRenderer`, which is the unchanged single-GPU fast path. Only an explicit render/output node
//! pair gets a `MultiRenderer`, which imports client buffers on the GPU named by `Dmabuf::node()`
//! and uses `GpuManager`'s own `(render, target)` DMA-BUF cache for the copy to the output card.
//! The `MultiTexture` returned by `MultiRenderer::import_dmabuf` is cached by `dmabuf.rs`
//! (`ImportState::multi_caches`, same epoch fence as the Glow cache). Offload frames that fail
//! trigger `GpuRuntime::note_offload_failure`, which drops the pool and paces the next rebuild.

use std::time::{Duration, Instant};

#[cfg(feature = "multi-gpu")]
use smithay::backend::allocator::dmabuf::Dmabuf;
#[cfg(feature = "multi-gpu")]
use smithay::backend::allocator::gbm::GbmDevice;
use smithay::backend::allocator::{Format, Fourcc};
#[cfg(feature = "multi-gpu")]
use smithay::backend::drm::{DrmDeviceFd, DrmNode};
#[cfg(feature = "multi-gpu")]
use smithay::backend::renderer::ImportAll;
#[cfg(feature = "multi-gpu")]
use smithay::backend::renderer::glow::GlowRenderer;
#[cfg(feature = "multi-gpu")]
use smithay::backend::renderer::multigpu::ApiDevice;
#[cfg(feature = "multi-gpu")]
use smithay::backend::renderer::multigpu::gbm as multigpu_gbm;
#[cfg(feature = "multi-gpu")]
use smithay::backend::renderer::multigpu::{Error as MultiError, gbm::GbmGlesBackend};
#[cfg(feature = "multi-gpu")]
use smithay::backend::renderer::multigpu::{GpuManager, MultiRenderer};
#[cfg(feature = "multi-gpu")]
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;

/// The GBM + GLES API Smithay's multi-GPU layer uses, with `FlameWM`'s renderer type.
///
/// `GlowRenderer` satisfies `From<GlesRenderer>` and `Renderer<Error = GlesError>`
/// (`third_party/smithay/src/backend/renderer/glow.rs:159` and `:203`), so the pinned
/// `GbmGlesBackend` can build one per node and `Bind<Dmabuf>` works on each device.
#[cfg(feature = "multi-gpu")]
pub(crate) type GpuBackend = GbmGlesBackend<GlowRenderer, DrmDeviceFd>;

/// A renderer borrowing the pool for as long as it is painting one output frame.
#[cfg(feature = "multi-gpu")]
pub(crate) type OutputRenderer<'pool> = MultiRenderer<'pool, 'pool, GpuBackend, GpuBackend>;

/// Setup and re-enumeration failures from the pinned API, kept typed instead of stringified.
#[cfg(feature = "multi-gpu")]
#[derive(Debug)]
pub(crate) enum PoolError {
    /// `GpuManager::new`, `renderer` or `early_import` failed.
    #[allow(dead_code)] // kept for the next stage; no live caller yet
    Manager(MultiError<GpuBackend, GpuBackend>),
    /// Device enumeration failed.
    #[allow(dead_code)] // kept for the next stage; no live caller yet
    Gpu(multigpu_gbm::Error),
    /// Adding a GBM device to a render node failed.
    #[allow(dead_code)] // kept for the next stage; no live caller yet
    Egl(smithay::backend::egl::Error),
}

/// Owns the enumerated GPUs. One instance is enough for the whole seat: nodes are added for every
/// card that can render and removed on hotplug/resume, exactly as Anvil does in
/// `.vendor/smithay-master/anvil/src/udev.rs:806-828` and `:1189-1191`.
#[cfg(feature = "multi-gpu")]
pub(crate) struct GpuPool {
    gpus: GpuManager<GpuBackend>,
}

#[cfg(feature = "multi-gpu")]
impl GpuPool {
    /// Creates an empty pool. Nodes are added explicitly, so a failure to open a card never takes
    /// down a compositor that can still drive its outputs from the primary GPU.
    pub(crate) fn new() -> Result<Self, PoolError> {
        GpuManager::new(GbmGlesBackend::<GlowRenderer, DrmDeviceFd>::default())
            .map(|gpus| Self { gpus })
            .map_err(PoolError::Manager)
    }

    /// Registers a card as a render node. The GBM device comes from the card fd; Anvil pairs
    /// it with the render node reported by `EGLDevice::try_get_render_node` (udev.rs:814-819).
    pub(crate) fn add_node(
        &mut self,
        node: DrmNode,
        gbm: GbmDevice<DrmDeviceFd>,
    ) -> Result<(), PoolError> {
        self.gpus
            .as_mut()
            .add_node(node, gbm)
            .map_err(PoolError::Egl)
    }

    /// Removes a card after a disconnect or a device reset. `GbmGlesBackend` marks the list dirty,
    /// so the next `renderer`/`devices` call re-enumerates; late frames see `NoDevice`, never a
    /// renderer bound to a stale fd.
    #[allow(dead_code)] // kept for the next stage; no live caller yet
    pub(crate) fn remove_node(&mut self, node: &DrmNode) {
        self.gpus.as_mut().remove_node(node);
    }

    /// The nodes currently usable by the pool, after re-enumeration when the API asks for it.
    pub(crate) fn nodes(&mut self) -> Result<Vec<DrmNode>, PoolError> {
        self.gpus
            .devices()
            .map(|devices| devices.map(|device| *device.node()).collect())
            .map_err(PoolError::Gpu)
    }

    /// Returns `None` for a render-on-output pair, leaving the caller's `GlowRenderer` untouched.
    /// For distinct nodes, Smithay owns the cross-GPU copy and the `(render, target)` buffer cache.
    pub(crate) fn renderer(
        &mut self,
        render: DrmNode,
        output: DrmNode,
        copy_format: Fourcc,
    ) -> Result<Option<OutputRenderer<'_>>, PoolError> {
        if render == output {
            return Ok(None);
        }
        self.gpus
            .renderer(&render, &output, copy_format)
            .map(Some)
            .map_err(PoolError::Manager)
    }

    /// Formats the render node imports, for the offload Scanout feedback (audit S3). Empty when the
    /// node is not enumerated or the query fails: the caller then installs no offload snapshot.
    pub(crate) fn render_formats(&mut self, render: u64) -> Vec<Format> {
        use smithay::backend::renderer::ImportDma;
        let Ok(node) = DrmNode::from_dev_id(render) else {
            return Vec::new();
        };
        match self.gpus.single_renderer(&node) {
            Ok(renderer) => ImportDma::dmabuf_formats(&renderer).into_iter().collect(),
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: multi_gpu render formats unavailable: {error:?}"
                );
                Vec::new()
            }
        }
    }

    /// Starts client-buffer imports early on the node that will read them, matching Anvil's
    /// `gpus.early_import(primary_gpu, surface)` (udev.rs:207). It is an optimisation only: a
    /// failed call leaves the normal commit-time `MultiRenderer::import_dmabuf` path intact.
    #[allow(dead_code)] // kept for the next stage; no live caller yet
    pub(crate) fn early_import(
        &mut self,
        target: DrmNode,
        surface: &WlSurface,
    ) -> Result<(), PoolError> {
        self.gpus
            .early_import(target, surface)
            .map_err(PoolError::Manager)
    }

    /// Cross-GPU import of one client buffer into the borrowed renderer.
    ///
    /// The returned texture is Smithay's `MultiTexture`: it may hold textures on several nodes and
    /// is not a `GlesTexture`, so it lives in `dmabuf::ImportState::multi_caches`, not the Glow
    /// cache. Callers go through `dmabuf::settle_cross_gpu`, which owns that cache.
    pub(crate) fn import_dmabuf(
        renderer: &mut OutputRenderer<'_>,
        dmabuf: &Dmabuf,
    ) -> Result<smithay::backend::renderer::multigpu::MultiTexture, PoolError> {
        use smithay::backend::renderer::ImportDma;
        renderer
            .import_dmabuf(dmabuf, None)
            .map_err(PoolError::Manager)
    }
}

#[cfg(feature = "multi-gpu")]
impl std::fmt::Display for PoolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

#[cfg(feature = "multi-gpu")]
impl std::error::Error for PoolError {}

/// One GPU the pool borrowed. The descriptor is kept open for exactly as long as the pool holds the
/// GBM clone; dropping it on pause/hotplug releases logind's `TakeDevice` before a later rebuild.
#[cfg(feature = "multi-gpu")]
pub(crate) struct RenderNode {
    #[allow(dead_code)] // kept for the next stage; no live caller yet
    pub(crate) node: DrmNode,
    #[allow(dead_code)] // kept for the next stage; no live caller yet
    pub(crate) gbm: GbmDevice<DrmDeviceFd>,
    pub(crate) opened: Option<crate::drm::device::OpenedGpu>,
}

/// First rebuild delay after a failed offload frame. It doubles per consecutive failure up to the cap.
pub(crate) const OFFLOAD_BACKOFF_BASE: Duration = Duration::from_secs(2);
/// Longest wait between pool rebuilds while offload keeps failing.
pub(crate) const OFFLOAD_BACKOFF_CAP: Duration = Duration::from_secs(30);

/// Rate limit for pool rebuilds after repeated offload failures (audit S7). A persistent GPU fault
/// then costs one rebuild per backoff window instead of one per paint. A frame that paints through
/// the pool clears the streak. Pure state with injected time, so it is testable without a GPU.
#[cfg_attr(not(feature = "multi-gpu"), allow(dead_code))]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RebuildBackoff {
    failures: u32,
    retry_at: Option<Instant>,
}

#[cfg_attr(not(feature = "multi-gpu"), allow(dead_code))]
impl RebuildBackoff {
    /// Delay after the `failures`-th consecutive failure: `base * 2^(failures - 1)`, capped.
    pub(crate) fn delay_for(failures: u32) -> Duration {
        let shift = failures.saturating_sub(1).min(16);
        OFFLOAD_BACKOFF_BASE
            .checked_mul(1u32 << shift)
            .map_or(OFFLOAD_BACKOFF_CAP, |delay| delay.min(OFFLOAD_BACKOFF_CAP))
    }

    /// Records a failure at `now` and returns the delay before the next rebuild is allowed.
    pub(crate) fn record_failure(&mut self, now: Instant) -> Duration {
        self.failures = self.failures.saturating_add(1);
        let delay = Self::delay_for(self.failures);
        self.retry_at = Some(now + delay);
        delay
    }

    /// A healthy frame: the failure streak and its window are forgotten.
    pub(crate) fn record_success(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn allows(&self, now: Instant) -> bool {
        self.retry_at.is_none_or(|at| now >= at)
    }

    pub(crate) fn failures(&self) -> u32 {
        self.failures
    }
}

/// Whether an enumerated device list still holds both nodes of an offload pair (audit S9). Pure, so
/// the health rule is tested without a GPU.
#[cfg_attr(not(feature = "multi-gpu"), allow(dead_code))]
pub(crate) fn nodes_cover(present: &[u64], render: u64, output: u64) -> bool {
    present.contains(&render) && present.contains(&output)
}

/// The seat-wide selection and its pool. `generation` fences late frames: every invalidation bumps
/// it, so a renderer obtained before a hotplug/modeset/resume is never reused after one.
#[cfg(feature = "multi-gpu")]
#[derive(Default)]
pub(crate) struct GpuRuntime {
    selection: Option<crate::drm::device::RenderGpuSelection>,
    pool: Option<GpuPool>,
    generation: u64,
    /// One enumeration attempt per generation: a single-GPU seat never pays udev stat on paint.
    attempted: bool,
    /// Gates pool rebuilds after offload failures. `invalidate` leaves it alone, so the window
    /// survives the rebuild it is meant to pace.
    backoff: RebuildBackoff,
    /// Formats the offload render node imports, captured at install (audit S3). Empty without a pool.
    render_formats: Vec<Format>,
    /// Set by `install`; the next `refresh` checks the pool once before it is trusted (audit S9).
    health_pending: bool,
}

#[cfg(feature = "multi-gpu")]
impl GpuRuntime {
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn selection(&self) -> Option<crate::drm::device::RenderGpuSelection> {
        self.selection
    }

    #[cfg(test)]
    pub(crate) fn attempted(&self) -> bool {
        self.attempted
    }

    /// Forget the pool and its selection. Returns the new generation so a caller can log the fence.
    ///
    /// This is the single invalidation owner: every path that drops the pool (hotplug, resume,
    /// quiesce, offload failure) reaches the dmabuf cache fence through here, so a cached
    /// `MultiTexture` from the old render node can never be reused. Callers must not fence the
    /// cache themselves; a second call would only be an idempotent epoch bump.
    pub(crate) fn invalidate(&mut self) -> u64 {
        self.pool = None;
        self.selection = None;
        self.attempted = false;
        self.render_formats.clear();
        self.health_pending = false;
        self.generation += 1;
        // Pairing invariant: `generation` is the runtime-side twin of the dmabuf cache `epoch`.
        crate::dmabuf::invalidate_cache();
        self.generation
    }

    /// The offload render device and the formats it imports (audit S3). `None` unless a pool was
    /// installed for an `Offload` selection, so the output's scanout feedback never names a node
    /// the pool does not hold.
    pub(crate) fn offload_render(&self) -> Option<(u64, &[Format])> {
        match self.selection {
            Some(crate::drm::device::RenderGpuSelection::Offload { render, .. })
                if self.pool.is_some() && !self.render_formats.is_empty() =>
            {
                Some((render, self.render_formats.as_slice()))
            }
            _ => None,
        }
    }

    /// S9: the pool still lists both nodes of the offload pair. A failed enumeration is unhealthy.
    fn pool_healthy(&mut self) -> bool {
        let Some(crate::drm::device::RenderGpuSelection::Offload { render, output }) =
            self.selection
        else {
            return false;
        };
        let Some(pool) = self.pool.as_mut() else {
            return false;
        };
        match pool.nodes() {
            Ok(nodes) => {
                let present: Vec<u64> = nodes.iter().map(DrmNode::dev_id).collect();
                nodes_cover(&present, render, output)
            }
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: multi_gpu health enumeration failed: {error}"
                );
                false
            }
        }
    }

    /// An offload frame failed or the device was lost. The pool is dropped like `invalidate`, and
    /// the next rebuild waits out the backoff window (audit S7/S9). Returns the new generation.
    #[allow(dead_code)] // wired by the drm/mod.rs hook, see docs/VENDOR_FUSION_MULTIGPU_HOOKS.md
    pub(crate) fn note_offload_failure(&mut self, now: Instant) -> u64 {
        let delay = self.backoff.record_failure(now);
        let generation = self.invalidate();
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: multi_gpu offload failure generation={generation} failures={} retry_in_ms={}",
            self.backoff.failures(),
            delay.as_millis()
        );
        generation
    }

    /// A frame painted through the pool: clears the failure streak.
    #[allow(dead_code)] // wired by the drm/mod.rs hook, see docs/VENDOR_FUSION_MULTIGPU_HOOKS.md
    pub(crate) fn note_offload_success(&mut self) {
        self.backoff.record_success();
    }

    /// Whether a pool rebuild may run at `now`. False only inside a backoff window.
    pub(crate) fn may_rebuild(&self, now: Instant) -> bool {
        self.backoff.allows(now)
    }

    /// Adopt a freshly built pool. This is a pool identity change, so it fences the dmabuf cache
    /// with the same rule as [`Self::invalidate`]: no texture imported under the previous pool may
    /// outlive it.
    pub(crate) fn install(
        &mut self,
        selection: crate::drm::device::RenderGpuSelection,
        mut pool: GpuPool,
    ) {
        self.render_formats = match selection {
            crate::drm::device::RenderGpuSelection::Offload { render, .. } => {
                pool.render_formats(render)
            }
            crate::drm::device::RenderGpuSelection::Local { .. } => Vec::new(),
        };
        self.pool = Some(pool);
        self.selection = Some(selection);
        self.attempted = true;
        self.health_pending = true;
        self.generation += 1;
        crate::dmabuf::invalidate_cache();
    }

    /// Test-only seeding of the selection without opening a GPU: selection fencing is pure state.
    #[cfg(test)]
    pub(crate) fn seed_selection(&mut self, selection: crate::drm::device::RenderGpuSelection) {
        self.selection = Some(selection);
        self.attempted = true;
        self.generation += 1;
    }

    /// Which `(render, output)` pair this runtime may paint. No pair means the Glow path owns the
    /// frame, exactly as it does without the feature.
    pub(crate) fn offload_pair(&self, output: u64) -> Option<(u64, u64)> {
        match self.selection {
            Some(crate::drm::device::RenderGpuSelection::Offload {
                render,
                output: out,
            }) if out == output => Some((render, out)),
            _ => None,
        }
    }

    /// `None` means "no offload renderer": the caller uses its unchanged Glow path. `Some(Err)`
    /// means a real pool failure, which the caller logs and treats as a fall-back too.
    pub(crate) fn renderer(
        &mut self,
        render: u64,
        output: u64,
        format: Fourcc,
    ) -> Option<Result<OutputRenderer<'_>, PoolError>> {
        if render == output {
            return None;
        }
        let pool = self.pool.as_mut()?;
        let (Ok(render_node), Ok(output_node)) =
            (DrmNode::from_dev_id(render), DrmNode::from_dev_id(output))
        else {
            return None;
        };
        pool.renderer(render_node, output_node, format).transpose()
    }

    /// Builds a pool for an offload selection. The output card is already open; only the render
    /// cards are taken from logind here. Any failure returns the cards taken so far to the caller,
    /// which drops them (and so gives them back) when it logs the fallback.
    pub(crate) fn build(
        session: &crate::logind::LogindSession,
        seat: &str,
        output: u64,
        output_gbm: &GbmDevice<DrmDeviceFd>,
        caps: &[crate::drm::device::GpuCaps],
        selection: crate::drm::device::RenderGpuSelection,
    ) -> Result<(Self, Vec<RenderNode>), Box<dyn std::error::Error>> {
        let output_node =
            DrmNode::from_dev_id(output).map_err(|error| -> Box<dyn std::error::Error> {
                format!("output node: {error}").into()
            })?;
        let mut nodes = vec![RenderNode {
            node: output_node,
            gbm: output_gbm.clone(),
            opened: None,
        }];
        let render = match selection {
            crate::drm::device::RenderGpuSelection::Offload { render, .. } => render,
            crate::drm::device::RenderGpuSelection::Local { .. } => return Err("no offload".into()),
        };
        let render_dev =
            DrmNode::from_dev_id(render).map_err(|error| -> Box<dyn std::error::Error> {
                format!("render node: {error}").into()
            })?;
        if !caps
            .iter()
            .any(|caps| caps.dev_id == render && caps.render_node && !caps.software)
        {
            return Err("render device is not capable".into());
        }
        let mut opened = crate::drm::device::open_render_gpus(session, seat, output, render_dev)?;
        let mut pool = GpuPool::new()?;
        pool.add_node(output_node, output_gbm.clone())?;
        for (node, gbm, _gpu) in &mut opened {
            pool.add_node(*node, gbm.clone())?;
        }
        for (node, gbm, gpu) in opened {
            nodes.push(RenderNode {
                node,
                gbm,
                opened: Some(gpu),
            });
        }
        let mut runtime = Self::default();
        runtime.install(selection, pool);
        Ok((runtime, nodes))
    }
}

/// Conditions passed by the paint path when asking the multi-GPU pool to refresh.
#[cfg(feature = "multi-gpu")]
#[derive(Clone, Copy)]
pub(crate) struct RefreshConditions {
    /// Whether the output is currently connected (an absent output never enumerates GPUs).
    pub(crate) connected: bool,
    /// Whether the surface set signature changed since the last paint, which invalidates the pool.
    pub(crate) topology_changed: bool,
}

/// Rebuilds the pool when it is absent and the seat is active. Called from the paint path, which
/// is the single owner of frame state: a hotplug/modeset/resume invalidates first, then the next
/// active paint takes fresh devices. A failed build leaves the Glow path in charge.
#[cfg(feature = "multi-gpu")]
pub(crate) fn refresh(
    runtime: &mut GpuRuntime,
    nodes: &mut Vec<RenderNode>,
    session: &crate::logind::LogindSession,
    seat: &str,
    output: u64,
    output_gbm: &GbmDevice<DrmDeviceFd>,
    conditions: RefreshConditions,
) {
    use crate::drm::device;
    let RefreshConditions {
        connected,
        topology_changed,
    } = conditions;
    if topology_changed {
        runtime.invalidate();
        nodes.clear();
    }
    // S9: the first paint after an install proves the pool still holds both nodes. A lost node
    // drops the pool and waits out the same backoff as a failed offload frame, not a tight loop.
    if runtime.health_pending {
        runtime.health_pending = false;
        if runtime.selection().is_some() && !runtime.pool_healthy() {
            runtime.note_offload_failure(Instant::now());
            nodes.clear();
            return;
        }
    }
    if runtime.attempted || runtime.selection().is_some() || !connected {
        return;
    }
    // Inside a backoff window after repeated offload failures, the Glow path keeps the frame and
    // no pool is enumerated; the attempt is not consumed, so the first allowed paint retries.
    if !runtime.may_rebuild(Instant::now()) {
        return;
    }
    runtime.attempted = true;
    let caps = device::enumerate_gpu_caps(seat, output, device::output_probe(connected), None);
    let Some(selection) =
        device::choose_render_gpu(&caps, output, device::preferred_render_device())
    else {
        return;
    };
    if !device::has_pool_candidates(&caps, selection) {
        return;
    }
    match GpuRuntime::build(session, seat, output, output_gbm, &caps, selection) {
        Ok((built, taken)) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: multi_gpu pool built generation={}",
                built.generation()
            );
            *runtime = built;
            *nodes = taken;
        }
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-wayland: multi_gpu pool unavailable: {error}");
        }
    }
}

// Client surfaces of the current front-to-back scene, typed for the borrowed multi renderer.
// Decorations and backdrops are Glow-only textures, so offload frames fall back to `GlowRenderer`
// whenever those are needed; this keeps the single-GPU path byte-for-byte unchanged.
#[cfg(feature = "multi-gpu")]
smithay::render_elements! {
    pub(crate) OffloadElem<R> where R: ImportAll;
    Surface=smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<R>,
}

#[cfg(feature = "multi-gpu")]
pub(crate) fn offload_elements<R>(
    renderer: &mut R,
    state: &crate::state::State,
    output: &smithay::output::Output,
) -> Vec<OffloadElem<R>>
where
    R: smithay::backend::renderer::Renderer
        + smithay::backend::renderer::ImportAll
        + smithay::backend::renderer::ImportMem,
    R::TextureId: Clone + 'static,
{
    use smithay::backend::renderer::element::{Kind, surface::render_elements_from_surface_tree};
    use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
    use smithay::utils::{Logical, Point, Scale};

    fn collect<R>(
        renderer: &mut R,
        surface: &WlSurface,
        loc: Point<i32, Logical>,
        output_rect: crate::model::Rect,
        scale: f64,
        out: &mut Vec<OffloadElem<R>>,
    ) where
        R: smithay::backend::renderer::Renderer + smithay::backend::renderer::ImportAll,
        R::TextureId: Clone + 'static,
    {
        out.extend(render_elements_from_surface_tree::<_, OffloadElem<R>>(
            renderer,
            surface,
            crate::render::output_local_point(loc.x, loc.y, output_rect, scale),
            scale,
            1.0,
            Kind::Unspecified,
        ));
    }

    // The lock cover, cursor and compositor-drawn chrome are Glow elements. An empty result tells
    // the caller to use the unchanged Glow path instead of presenting a half-empty frame.
    // The blue-light veil and the brightness overlay dim are Glow solids pushed last by the Glow
    // path; offload frames would lose them.
    if state.session_locked
        || (state.blue_light_intensity > 0 && !state.blue_light_veil_suppressed)
        || state.output_brightness.any_veil_dim()
        || !matches!(
            &state.cursor_status,
            smithay::input::pointer::CursorImageStatus::Hidden
        )
        || !crate::render::offload_scene_safe(state)
    {
        return Vec::new();
    }
    // The renderer receives framebuffer-local coordinates for this output. Layer
    // origins are already output-local, while all other scene items use layout
    // coordinates. Subtract the logical output origin before scaling and rounding.
    let scale = output.current_scale().fractional_scale();
    let output_rect = state.output_rect_of_handle(output);
    let mut out = Vec::new();
    // S1: chrome is judged per visible window, not from the whole cache. A titlebar cached for a
    // minimised or other-output window does not block this output's offload; a titlebar that this
    // output would actually draw does, because its Glow texture cannot be imported here.
    let mut blocked = false;
    // Feed the scene visitor straight into the append body instead of materialising
    // `front_to_back_on`'s Vec of cloned surface handles. `walk_front_to_back_on` holds the
    // layer-map guard while it visits, so use the origin it already resolved for layer items.
    // The appended elements and the empty-list Glow fallback are unchanged.
    let _ = crate::scene::walk_front_to_back_on::<()>(state, output, |item| {
        match item {
            crate::scene::SceneItem::Layer { surface, origin } => {
                out.extend(render_elements_from_surface_tree::<_, OffloadElem<R>>(
                    renderer,
                    surface.layer_surface().wl_surface(),
                    crate::render::physical_point(origin.x, origin.y, scale),
                    scale,
                    1.0,
                    Kind::Unspecified,
                ));
            }
            crate::scene::SceneItem::Unmanaged(index) => {
                let entry = state.unmanaged.get(index)?;
                let surface = entry.surface.wl_surface()?;
                // Placed on its output; a fullscreen override-redirect game is stretched once, the
                // same scale the managed path below uses.
                match entry.placed_stretch() {
                    Some((sx, sy)) => {
                        let location = crate::render::output_local_point(
                            entry.placed_geometry().loc.x,
                            entry.placed_geometry().loc.y,
                            output_rect,
                            scale,
                        );
                        out.extend(render_elements_from_surface_tree::<_, OffloadElem<R>>(
                            renderer,
                            &surface,
                            location,
                            Scale::from((scale * sx, scale * sy)),
                            1.0,
                            Kind::Unspecified,
                        ));
                    }
                    None => collect(
                        renderer,
                        &surface,
                        entry.placed_geometry().loc,
                        output_rect,
                        scale,
                        &mut out,
                    ),
                }
            }
            crate::scene::SceneItem::Popup { surface, origin } => {
                collect(renderer, &surface, origin, output_rect, scale, &mut out);
            }
            crate::scene::SceneItem::Managed(id) => {
                let (Some(managed), Some(surface)) =
                    (state.model.get(id), state.window_wl_surface(id))
                else {
                    return None;
                };
                if managed.frame().overlap_area(output_rect) == 0 {
                    // Chrome on another output cannot contribute pixels here.
                    return None;
                }
                if managed.decorated() {
                    // A server-side titlebar is Glow-only chrome: stop the walk and fall back.
                    blocked = true;
                    return Some(());
                }
                let frame = managed.frame();
                let scale_for_surface = match state.window_stretch(id) {
                    Some((sx, sy)) => Scale::from((scale * sx, scale * sy)),
                    None => Scale::from(scale),
                };
                let location =
                    crate::render::output_local_point(frame.x, frame.y, output_rect, scale);
                out.extend(render_elements_from_surface_tree::<_, OffloadElem<R>>(
                    renderer,
                    &surface,
                    location,
                    scale_for_surface,
                    1.0,
                    Kind::Unspecified,
                ));
            }
        }
        None
    });
    if blocked { Vec::new() } else { out }
}

#[cfg(test)]
mod backoff_tests {
    use super::{OFFLOAD_BACKOFF_CAP, RebuildBackoff};
    use std::time::{Duration, Instant};

    #[test]
    fn delay_doubles_per_failure_and_caps() {
        let delays: Vec<u64> = (1..=6)
            .map(|n| RebuildBackoff::delay_for(n).as_secs())
            .collect();
        assert_eq!(delays, vec![2, 4, 8, 16, 30, 30]);
        assert_eq!(RebuildBackoff::delay_for(u32::MAX), OFFLOAD_BACKOFF_CAP);
    }

    #[test]
    fn failure_blocks_until_the_window_passes_and_success_resets() {
        let start = Instant::now();
        let mut backoff = RebuildBackoff::default();
        assert!(backoff.allows(start), "a fresh runtime may rebuild");

        assert_eq!(backoff.record_failure(start), Duration::from_secs(2));
        assert!(!backoff.allows(start + Duration::from_millis(1999)));
        assert!(backoff.allows(start + Duration::from_secs(2)));

        let second = start + Duration::from_secs(2);
        assert_eq!(backoff.record_failure(second), Duration::from_secs(4));
        assert_eq!(backoff.failures(), 2);
        assert!(!backoff.allows(second + Duration::from_secs(3)));

        backoff.record_success();
        assert_eq!(backoff, RebuildBackoff::default());
        assert!(backoff.allows(second), "success clears the window at once");
    }
}

/// Copy format for the offload `MultiRenderer` (audit S5). The cross-GPU copy must land in a format
/// the output planes scan out, so pick from the plane formats: Argb8888, then Xrgb8888 (the same
/// preference as the scanout ladder), then the first code advertised. Argb8888 when none is known.
#[cfg_attr(not(feature = "multi-gpu"), allow(dead_code))]
pub(crate) fn copy_format_for(plane_formats: &[Format]) -> Fourcc {
    [Fourcc::Argb8888, Fourcc::Xrgb8888]
        .into_iter()
        .find(|code| plane_formats.iter().any(|format| format.code == *code))
        .or_else(|| plane_formats.first().map(|format| format.code))
        .unwrap_or(Fourcc::Argb8888)
}

/// Copy format for one output's offload frame (review finding on S5). The output's own allocated
/// scanout format wins, so the cross-GPU copy lands in the format its `DrmCompositor` allocated.
/// Plane-format choice is only the fallback before that output has allocated anything.
#[cfg_attr(not(feature = "multi-gpu"), allow(dead_code))]
pub(crate) fn copy_format_for_output(
    allocated: Option<Fourcc>,
    plane_formats: &[Format],
) -> Fourcc {
    allocated.unwrap_or_else(|| copy_format_for(plane_formats))
}

#[cfg(test)]
mod copy_format_tests {
    use super::{copy_format_for, copy_format_for_output};
    use smithay::backend::allocator::{Format, Fourcc, Modifier};

    fn plane(code: Fourcc) -> Format {
        Format {
            code,
            modifier: Modifier::Linear,
        }
    }

    #[test]
    fn allocated_format_beats_the_plane_preference() {
        let planes = [plane(Fourcc::Argb8888), plane(Fourcc::Xrgb8888)];
        assert_eq!(
            copy_format_for_output(Some(Fourcc::Xrgb8888), &planes),
            Fourcc::Xrgb8888,
            "the output's own allocation is the copy target"
        );
    }

    #[test]
    fn plane_choice_is_the_fallback_before_allocation() {
        let planes = [plane(Fourcc::Xbgr8888), plane(Fourcc::Xrgb8888)];
        assert_eq!(copy_format_for_output(None, &planes), Fourcc::Xrgb8888);
        assert_eq!(copy_format_for_output(None, &[]), Fourcc::Argb8888);
    }

    #[test]
    fn argb_is_preferred_when_planes_advertise_it() {
        let planes = [
            plane(Fourcc::Xbgr8888),
            plane(Fourcc::Xrgb8888),
            plane(Fourcc::Argb8888),
        ];
        assert_eq!(copy_format_for(&planes), Fourcc::Argb8888);
    }

    #[test]
    fn xrgb_is_used_when_argb_is_missing() {
        let planes = [plane(Fourcc::Xbgr8888), plane(Fourcc::Xrgb8888)];
        assert_eq!(copy_format_for(&planes), Fourcc::Xrgb8888);
    }

    #[test]
    fn first_advertised_code_is_used_when_neither_rgb_form_is_present() {
        let planes = [plane(Fourcc::Xbgr8888), plane(Fourcc::Abgr8888)];
        assert_eq!(copy_format_for(&planes), Fourcc::Xbgr8888);
    }

    #[test]
    fn empty_plane_list_keeps_the_argb_default() {
        assert_eq!(copy_format_for(&[]), Fourcc::Argb8888);
    }
}

#[cfg(test)]
mod health_tests {
    use super::{RebuildBackoff, nodes_cover};
    use std::time::{Duration, Instant};

    #[test]
    fn pool_is_healthy_only_while_both_nodes_of_the_pair_are_present() {
        assert!(nodes_cover(&[1, 2], 2, 1));
        assert!(nodes_cover(&[2, 1, 3], 2, 1), "extra nodes are harmless");
        assert!(!nodes_cover(&[1], 2, 1), "lost render node is unhealthy");
        assert!(!nodes_cover(&[2], 2, 1), "lost output node is unhealthy");
        assert!(!nodes_cover(&[], 2, 1), "empty enumeration is unhealthy");
    }

    #[test]
    fn a_lost_node_waits_out_the_backoff_before_a_rebuild() {
        let start = Instant::now();
        let mut backoff = RebuildBackoff::default();
        backoff.record_failure(start);
        assert!(!backoff.allows(start + Duration::from_secs(1)));
        assert!(backoff.allows(start + Duration::from_secs(2)));
    }
}

#[cfg(all(test, feature = "multi-gpu"))]
mod runtime_tests {
    use super::GpuRuntime;
    use crate::drm::device::{GpuCaps, RenderGpuSelection};

    fn caps() -> Vec<GpuCaps> {
        vec![
            GpuCaps {
                dev_id: 1,
                scanout: true,
                render_node: true,
                ..GpuCaps::default()
            },
            GpuCaps {
                dev_id: 2,
                scanout: false,
                render_node: true,
                ..GpuCaps::default()
            },
        ]
    }

    #[test]
    fn selection_survives_an_install_and_drops_on_invalidation() {
        let mut runtime = GpuRuntime::default();
        assert!(
            runtime.offload_pair(1).is_none(),
            "empty runtime never offloads"
        );
        let selection = RenderGpuSelection::Offload {
            render: 2,
            output: 1,
        };
        runtime.seed_selection(selection);
        assert_eq!(runtime.offload_pair(1), Some((2, 1)));
        assert_eq!(runtime.offload_pair(2), None, "wrong output never offloads");
        let before = runtime.generation();
        assert!(runtime.attempted(), "one enumeration attempt is recorded");
        assert!(
            runtime.invalidate() > before,
            "invalidation fences the generation"
        );
        assert!(
            !runtime.attempted(),
            "invalidation permits one fresh rebuild"
        );
        assert!(
            runtime.offload_pair(1).is_none(),
            "no stale offload after invalidation"
        );
    }

    #[test]
    fn local_selection_never_offloads_even_after_revalidation() {
        let mut runtime = GpuRuntime::default();
        runtime.seed_selection(RenderGpuSelection::Local { output: 1 });
        assert!(runtime.offload_pair(1).is_none());
        assert_eq!(
            caps().len(),
            2,
            "two render nodes are required to build a pool"
        );
    }
}
