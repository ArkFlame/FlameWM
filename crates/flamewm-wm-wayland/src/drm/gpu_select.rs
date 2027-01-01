//! Pure decision module: which card renders, which render API it uses, and how every scanout
//! output receives the finished frame. No DRM, EGL, Vulkan or Smithay types appear here, so each
//! rule is unit-tested without a GPU. The facts are gathered by the caller (`device.rs`) and the
//! decision is returned as plain data.
//!
//! Wired from `device.rs` (`RenderDecision`, called by `init.rs` at startup and by the render
//! recovery ladder). See `docs/fusion/hunks/gpu-select.md` and `gpu-select-wiring.md`.
//!
//! Rules, in order:
//! 1. Primary render card: the `FLAMEWM_RENDER_DEVICE` override if it is capable, then the card
//!    that drives the game output, then the capable card with the most connected outputs
//!    (discrete before integrated, then lowest `dev_id`). When that pick is integrated and a
//!    capable discrete card exists, the discrete card renders instead (`DiscreteOverIntegrated`)
//!    only when `FLAMEWM_GPU_PREFER_DISCRETE=1` is set (opt-in, default off, read once by
//!    `prefer_discrete_enabled`). With the flag off the pick above stands and the iGPU renders, so
//!    hybrid laptops keep the previous in-place plan. A card is capable when it is not a software rasterizer and reports Vulkan or GLES that this
//!    build compiled in.
//! 2. Render API for that card: `FLAMEWM_RENDER_API` forces one API when it is usable there,
//!    otherwise `AUTO_ORDER` (Vulkan, then GLES) applies. CPU is the last rung: it is used only
//!    when no capable card exists, or when forced, and then it renders on the output card.
//! 3. Routing per output: same card gives `InPlace`; a different card gives `DmaBuf` when the
//!    render card can export and the destination can import; anything else gives `CpuUpload`,
//!    the only route that touches system memory.
//! 4. Recovery: `recover` records one failed (card, API), a failed card, or a failed DMA-BUF
//!    copy and re-plans. The ladder is same card with the next API, then the next card, then CPU.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

/// Prints one `flamewm-wayland:` diagnostic the first time its exact text appears. Plan and route
/// paths run at startup and on recovery only, but the set keeps any repeat silent.
pub(crate) fn log_once(line: &str) {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let seen = SEEN.get_or_init(|| Mutex::new(HashSet::new()));
    if let Ok(mut set) = seen.lock()
        && set.insert(line.to_owned())
    {
        flamewm_api::diag_eprintln!("flamewm-wayland: {line}");
    }
}

/// Log text for a route that fell back to a CPU upload because a DMA-BUF flag was false.
#[must_use]
pub(crate) fn copy_fallback_line(render: u64, dest: u64, exports: bool, imports: bool) -> String {
    format!(
        "gpu route cpu_upload render={render:#x} dest={dest:#x} render_exports_dmabuf={exports} dest_imports_dmabuf={imports}"
    )
}

/// Log text for a route downgraded from DMA-BUF after its runtime copy failed.
#[must_use]
pub(crate) fn dmabuf_downgrade_line(render: u64, card: u64, connector: u64) -> String {
    format!(
        "gpu route downgrade dmabuf->cpu_upload connector={connector:#x} render={render:#x} card={card:#x} reason=dmabuf copy failed"
    )
}

/// Logged once a plan first routes an output through a copy. The frame size is not known here, so
/// the cost is the per-frame formula, not a number.
const COPY_COST_LINE: &str = "cross-gpu copy chosen: cost estimate is w*h*4 bytes per frame per copied output (frame size unknown at plan time)";

/// Reference frame for the CPU-upload cost estimate: 4K, the largest common scanout.
const CPU_UPLOAD_REFERENCE: (u64, u64) = (3840, 2160);

/// Log text for one CPU-upload route: the per-frame byte cost `w*h*4` at a reference size, because
/// the real frame size is not known at plan time. 4K is 33,177,600 bytes per frame.
#[must_use]
pub(crate) fn cpu_upload_cost_line(render: u64, dest: u64, width: u64, height: u64) -> String {
    let bytes = width * height * 4;
    format!(
        "gpu route cpu_upload render={render:#x} dest={dest:#x} est_bytes_per_frame=w*h*4 at {width}x{height} = {bytes}"
    )
}

/// A render API the frame can be produced with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum RenderApi {
    Vulkan,
    Gles,
    Cpu,
}

/// Automatic preference order. The first usable entry wins.
pub(crate) const AUTO_ORDER: [RenderApi; 3] = [RenderApi::Vulkan, RenderApi::Gles, RenderApi::Cpu];

/// A set of render APIs. Plain booleans keep it `Copy` and comparable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ApiSet {
    pub(crate) vulkan: bool,
    pub(crate) gles: bool,
    pub(crate) cpu: bool,
}

impl ApiSet {
    #[cfg(test)]
    pub(crate) const fn all() -> Self {
        Self {
            vulkan: true,
            gles: true,
            cpu: true,
        }
    }

    pub(crate) const fn only(api: RenderApi) -> Self {
        Self {
            vulkan: matches!(api, RenderApi::Vulkan),
            gles: matches!(api, RenderApi::Gles),
            cpu: matches!(api, RenderApi::Cpu),
        }
    }

    pub(crate) fn contains(self, api: RenderApi) -> bool {
        match api {
            RenderApi::Vulkan => self.vulkan,
            RenderApi::Gles => self.gles,
            RenderApi::Cpu => self.cpu,
        }
    }

    pub(crate) fn intersect(self, other: Self) -> Self {
        Self {
            vulkan: self.vulkan && other.vulkan,
            gles: self.gles && other.gles,
            cpu: self.cpu && other.cpu,
        }
    }

    pub(crate) fn minus(self, other: Self) -> Self {
        Self {
            vulkan: self.vulkan && !other.vulkan,
            gles: self.gles && !other.gles,
            cpu: self.cpu && !other.cpu,
        }
    }

    pub(crate) fn is_empty(self) -> bool {
        !(self.vulkan || self.gles || self.cpu)
    }

    /// The first member of this set in `AUTO_ORDER`.
    pub(crate) fn first_in_auto(self) -> Option<RenderApi> {
        AUTO_ORDER.iter().copied().find(|api| self.contains(*api))
    }
}

/// What the user asked for. `Auto` is the default; `Force` is the `FLAMEWM_RENDER_API` override.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ApiPreference {
    Auto,
    Force(RenderApi),
}

/// Parses `FLAMEWM_RENDER_API`. Unset, empty or `auto` means `Auto`. An unknown value is an error
/// carrying the trimmed text, so the caller can log it and keep `Auto`.
pub(crate) fn parse_api_preference(raw: Option<&str>) -> Result<ApiPreference, String> {
    let Some(raw) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(ApiPreference::Auto);
    };
    match raw.to_ascii_lowercase().as_str() {
        // Vulkan is not offered for now; an old override behaves as `auto`.
        "auto" | "vulkan" | "vk" => Ok(ApiPreference::Auto),
        "gles" | "gl" | "egl" | "glow" => Ok(ApiPreference::Force(RenderApi::Gles)),
        "cpu" | "software" => Ok(ApiPreference::Force(RenderApi::Cpu)),
        _ => Err(raw.to_owned()),
    }
}

/// Capability facts of one DRM card, keyed by `dev_t` like `device::GpuCaps`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GpuFacts {
    pub(crate) dev_id: u64,
    /// APIs this card can run (the probe result). `cpu` is ignored here: CPU is never a card.
    pub(crate) apis: ApiSet,
    /// A software rasterizer (llvmpipe-like). Never a GPU render target.
    pub(crate) software: bool,
    /// Shares system memory with the CPU (iGPU). Ranks below a discrete card on a tie.
    pub(crate) integrated: bool,
    /// Connected connectors this card drives.
    pub(crate) scanout_outputs: u32,
    /// Can export rendered buffers as DMA-BUF.
    pub(crate) dmabuf_export: bool,
    /// Can import a DMA-BUF for scanout or a copy.
    pub(crate) dmabuf_import: bool,
}

/// One connected output and the card that scans it out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OutputFacts {
    pub(crate) connector: u64,
    pub(crate) card: u64,
    /// The output the focused fullscreen game is shown on.
    pub(crate) game: bool,
}

/// Everything the decision reads. Borrowed slices keep it allocation-free to build.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SelectionInput<'a> {
    pub(crate) gpus: &'a [GpuFacts],
    pub(crate) outputs: &'a [OutputFacts],
    /// `FLAMEWM_RENDER_DEVICE` resolved to a `dev_t`. Never authority: an incapable card is ignored.
    pub(crate) render_override: Option<u64>,
    pub(crate) api: ApiPreference,
    /// APIs this build compiled in (for example Vulkan only with its feature).
    pub(crate) compiled: ApiSet,
    /// Whether the CPU raster rung may be used at all.
    pub(crate) allow_cpu: bool,
    /// Opt-in (`FLAMEWM_GPU_PREFER_DISCRETE=1`): an integrated pick yields to a capable discrete card.
    /// Off keeps the plain pick, so an integrated card is never swapped for a discrete one on its own.
    pub(crate) prefer_discrete: bool,
}

/// Reads `FLAMEWM_GPU_PREFER_DISCRETE` once. Only `1` enables it; unset or any other value is off.
pub(crate) fn prefer_discrete_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("FLAMEWM_GPU_PREFER_DISCRETE").is_ok_and(|v| v == "1"))
}

/// Why the primary card was chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlanReason {
    Override,
    GameOutput,
    MostOutputs,
    /// No output on the card, but it is the only capable one.
    Dedicated,
    /// The usual pick was integrated and a capable discrete card exists: render on the discrete card.
    DiscreteOverIntegrated,
    CpuFallback,
    /// No capable card and no permitted CPU rung: the output card keeps the legacy GLES attempt so
    /// the existing renderer error path decides. See `output_only`.
    OutputOnly,
}

/// Whether the API came from the user or from the automatic order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ApiNote {
    Auto,
    Forced,
    /// The user forced an API that is not usable here; the automatic order was used instead.
    ForcedUnavailable,
}

/// How one output receives the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CopyPath {
    InPlace,
    DmaBuf,
    CpuUpload,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OutputRoute {
    pub(crate) connector: u64,
    pub(crate) card: u64,
    pub(crate) copy: CopyPath,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RenderPlan {
    /// `dev_t` of the card the frame is rendered on.
    pub(crate) render: u64,
    pub(crate) api: RenderApi,
    pub(crate) reason: PlanReason,
    pub(crate) note: ApiNote,
    pub(crate) routes: Vec<OutputRoute>,
}

impl RenderPlan {
    pub(crate) fn needs_copy(&self) -> bool {
        self.routes
            .iter()
            .any(|route| route.copy != CopyPath::InPlace)
    }

    pub(crate) fn cpu_copies(&self) -> usize {
        self.routes
            .iter()
            .filter(|route| route.copy == CopyPath::CpuUpload)
            .count()
    }

    /// Turns one DMA-BUF route into a CPU upload after its copy failed. Returns whether it changed.
    pub(crate) fn downgrade_route(&mut self, connector: u64) -> bool {
        let render = self.render;
        match self
            .routes
            .iter_mut()
            .find(|route| route.connector == connector)
        {
            Some(route) if route.copy == CopyPath::DmaBuf => {
                log_once(&dmabuf_downgrade_line(render, route.card, connector));
                route.copy = CopyPath::CpuUpload;
                true
            }
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlanError {
    /// No connected output: there is nothing to present on, so no renderer should be built.
    NoOutputs,
    /// No capable card and no permitted CPU rung.
    NoRenderPath,
}

/// What failed at runtime, as the caller observed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    /// Renderer creation, shader or import failed for one API on one card.
    Api { card: u64, api: RenderApi },
    /// The whole card is gone or unusable.
    Card(u64),
    /// The DMA-BUF copy to one output's card failed. The fallible cross-GPU import is
    /// `dmabuf::settle_pending_with_pool` (called from `drm/mod.rs`, its `_cross_failures` count).
    /// The per-connector construction is decided by `gpu_failure::copy_failure_action`, called from
    /// `Drm::note_cross_copy_failures` (multi-gpu builds). `recover` downgrades that route to a CPU upload.
    #[allow(dead_code)]
    // constructed only in multi-gpu builds (drm/mod.rs note_cross_copy_failures)
    DmaBufCopy { connector: u64 },
}

/// Failures recorded so far, carried by the caller across re-plans.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Exclusions {
    pub(crate) failed_apis: Vec<(u64, RenderApi)>,
    pub(crate) failed_gpus: Vec<u64>,
    pub(crate) cpu_failed: bool,
}

/// The plan for a build with no capable card: the output card renders as before, with no copy.
/// Only used when `plan_render` returns an error, so the renderer error path stays the judge.
pub(crate) fn output_only(output: u64) -> RenderPlan {
    RenderPlan {
        render: output,
        api: RenderApi::Gles,
        reason: PlanReason::OutputOnly,
        note: ApiNote::Auto,
        routes: vec![OutputRoute {
            connector: output,
            card: output,
            copy: CopyPath::InPlace,
        }],
    }
}

/// Chooses the render card, API and per-output routes. Pure and deterministic.
pub(crate) fn plan_render(
    input: &SelectionInput<'_>,
    excluded: &Exclusions,
) -> Result<RenderPlan, PlanError> {
    if input.outputs.is_empty() {
        return Err(PlanError::NoOutputs);
    }
    let cpu_card = most_outputs_card(input.outputs);
    let cpu_ok = input.compiled.cpu && input.allow_cpu && !excluded.cpu_failed;

    if input.api == ApiPreference::Force(RenderApi::Cpu) && cpu_ok {
        return Ok(finish(
            input,
            cpu_card,
            RenderApi::Cpu,
            PlanReason::CpuFallback,
            ApiNote::Forced,
        ));
    }

    let candidates: Vec<(GpuFacts, ApiSet)> = input
        .gpus
        .iter()
        .filter_map(|gpu| {
            let usable = usable_apis(input, excluded, gpu);
            (!usable.is_empty()).then_some((*gpu, usable))
        })
        .collect();

    let Some((render, reason, usable)) = pick_primary(input, &candidates) else {
        return if cpu_ok {
            Ok(finish(
                input,
                cpu_card,
                RenderApi::Cpu,
                PlanReason::CpuFallback,
                fallback_note(input.api),
            ))
        } else {
            Err(PlanError::NoRenderPath)
        };
    };

    let (api, note) = choose_api(input.api, usable).ok_or(PlanError::NoRenderPath)?;
    Ok(finish(input, render, api, reason, note))
}

/// Applies one runtime failure to the plan. A DMA-BUF failure only downgrades that route; a card
/// or API failure is recorded in `excluded` and the plan is recomputed from scratch.
pub(crate) fn recover(
    input: &SelectionInput<'_>,
    excluded: &mut Exclusions,
    plan: &mut RenderPlan,
    failure: Failure,
) -> Result<(), PlanError> {
    match failure {
        Failure::DmaBufCopy { connector } => {
            plan.downgrade_route(connector);
            return Ok(());
        }
        Failure::Api {
            api: RenderApi::Cpu,
            ..
        } => excluded.cpu_failed = true,
        Failure::Api { card, api } => excluded.failed_apis.push((card, api)),
        Failure::Card(card) => excluded.failed_gpus.push(card),
    }
    *plan = plan_render(input, excluded)?;
    Ok(())
}

/// APIs this card may still use: its probed APIs, intersected with the build, minus recorded
/// failures. CPU is never returned for a card. A software or excluded card has none.
fn usable_apis(input: &SelectionInput<'_>, excluded: &Exclusions, gpu: &GpuFacts) -> ApiSet {
    if gpu.software || excluded.failed_gpus.contains(&gpu.dev_id) {
        return ApiSet::default();
    }
    let mut usable = gpu
        .apis
        .intersect(input.compiled)
        .minus(ApiSet::only(RenderApi::Cpu));
    for (card, api) in &excluded.failed_apis {
        if *card == gpu.dev_id {
            usable = usable.minus(ApiSet::only(*api));
        }
    }
    usable
}

fn pick_primary(
    input: &SelectionInput<'_>,
    candidates: &[(GpuFacts, ApiSet)],
) -> Option<(u64, PlanReason, ApiSet)> {
    if let Some(dev) = input.render_override
        && let Some(usable) = usable_of(candidates, dev)
    {
        return Some((dev, PlanReason::Override, usable));
    }
    let game_card = input
        .outputs
        .iter()
        .find(|out| out.game)
        .map(|out| out.card);
    if let Some(card) = game_card
        && let Some(usable) = usable_of(candidates, card)
    {
        return Some((card, PlanReason::GameOutput, usable));
    }
    let (gpu, usable) = candidates
        .iter()
        .min_by_key(|(gpu, _)| (Reverse(gpu.scanout_outputs), gpu.integrated, gpu.dev_id))
        .map(|(gpu, usable)| (*gpu, *usable))?;
    // Opt-in only. An integrated card yields to a capable discrete card: the discrete card renders and
    // the frame is copied to the integrated output. Flag off, the pick above stands. Game-on-iGPU
    // returned above, so it is unchanged either way.
    if input.prefer_discrete
        && gpu.integrated
        && let Some((discrete, discrete_usable)) = candidates
            .iter()
            .filter(|(other, _)| !other.integrated)
            .min_by_key(|(other, _)| (Reverse(other.scanout_outputs), other.dev_id))
    {
        return Some((
            discrete.dev_id,
            PlanReason::DiscreteOverIntegrated,
            *discrete_usable,
        ));
    }
    let reason = if gpu.scanout_outputs > 0 {
        PlanReason::MostOutputs
    } else {
        PlanReason::Dedicated
    };
    Some((gpu.dev_id, reason, usable))
}

fn usable_of(candidates: &[(GpuFacts, ApiSet)], dev: u64) -> Option<ApiSet> {
    candidates
        .iter()
        .find(|(gpu, _)| gpu.dev_id == dev)
        .map(|(_, usable)| *usable)
}

/// A forced API wins when usable on the card; otherwise the automatic order applies.
fn choose_api(pref: ApiPreference, usable: ApiSet) -> Option<(RenderApi, ApiNote)> {
    match pref {
        ApiPreference::Force(api) if usable.contains(api) => Some((api, ApiNote::Forced)),
        ApiPreference::Force(_) => usable
            .first_in_auto()
            .map(|api| (api, ApiNote::ForcedUnavailable)),
        ApiPreference::Auto => usable.first_in_auto().map(|api| (api, ApiNote::Auto)),
    }
}

fn fallback_note(pref: ApiPreference) -> ApiNote {
    match pref {
        ApiPreference::Auto => ApiNote::Auto,
        ApiPreference::Force(_) => ApiNote::ForcedUnavailable,
    }
}

/// The output card with the most connectors; the first one seen wins a tie.
/// The caller guarantees `outputs` is not empty.
fn most_outputs_card(outputs: &[OutputFacts]) -> u64 {
    let mut best = outputs[0].card;
    let mut best_count = 0;
    for out in outputs {
        let count = outputs
            .iter()
            .filter(|other| other.card == out.card)
            .count();
        if count > best_count {
            best = out.card;
            best_count = count;
        }
    }
    best
}

fn finish(
    input: &SelectionInput<'_>,
    render: u64,
    api: RenderApi,
    reason: PlanReason,
    note: ApiNote,
) -> RenderPlan {
    let routes: Vec<OutputRoute> = input
        .outputs
        .iter()
        .map(|out| {
            let copy = copy_path(input, render, api, out.card);
            if copy == CopyPath::CpuUpload && api != RenderApi::Cpu && out.card != render {
                let (exports, imports) = dmabuf_flags(input, render, out.card);
                log_once(&copy_fallback_line(render, out.card, exports, imports));
            }
            if copy == CopyPath::CpuUpload {
                let (width, height) = CPU_UPLOAD_REFERENCE;
                log_once(&cpu_upload_cost_line(render, out.card, width, height));
            }
            OutputRoute {
                connector: out.connector,
                card: out.card,
                copy,
            }
        })
        .collect();
    if routes.iter().any(|route| route.copy != CopyPath::InPlace) {
        log_once(COPY_COST_LINE);
    }
    RenderPlan {
        render,
        api,
        reason,
        note,
        routes,
    }
}

fn copy_path(input: &SelectionInput<'_>, render: u64, api: RenderApi, dest: u64) -> CopyPath {
    if dest == render {
        return CopyPath::InPlace;
    }
    if api == RenderApi::Cpu {
        return CopyPath::CpuUpload;
    }
    let (exports, imports) = dmabuf_flags(input, render, dest);
    if exports && imports {
        CopyPath::DmaBuf
    } else {
        CopyPath::CpuUpload
    }
}

/// `(render card can export DMA-BUF, destination card can import DMA-BUF)`.
fn dmabuf_flags(input: &SelectionInput<'_>, render: u64, dest: u64) -> (bool, bool) {
    let exports = input
        .gpus
        .iter()
        .any(|gpu| gpu.dev_id == render && gpu.dmabuf_export);
    let imports = input
        .gpus
        .iter()
        .any(|gpu| gpu.dev_id == dest && gpu.dmabuf_import);
    (exports, imports)
}

#[cfg(test)]
mod log_text_tests;

#[cfg(test)]
mod tests;
