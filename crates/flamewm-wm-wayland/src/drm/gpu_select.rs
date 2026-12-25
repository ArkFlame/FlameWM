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
        "auto" => Ok(ApiPreference::Auto),
        "vulkan" | "vk" => Ok(ApiPreference::Force(RenderApi::Vulkan)),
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
mod log_text_tests {
    use super::*;

    #[test]
    fn copy_fallback_line_names_both_flags() {
        let line = copy_fallback_line(0x100, 0x200, false, true);
        assert_eq!(
            line,
            "gpu route cpu_upload render=0x100 dest=0x200 render_exports_dmabuf=false dest_imports_dmabuf=true"
        );
    }

    #[test]
    fn dmabuf_downgrade_line_names_connector_and_reason() {
        let line = dmabuf_downgrade_line(0x100, 0x200, 7);
        assert!(line.contains("connector=0x7"));
        assert!(line.contains("reason=dmabuf copy failed"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: u64 = 0x0100;
    const B: u64 = 0x0200;
    const C: u64 = 0x0300;

    fn both(dev: u64) -> GpuFacts {
        GpuFacts {
            dev_id: dev,
            apis: ApiSet {
                vulkan: true,
                gles: true,
                cpu: false,
            },
            software: false,
            integrated: false,
            scanout_outputs: 0,
            dmabuf_export: true,
            dmabuf_import: true,
        }
    }

    fn gles_only(dev: u64) -> GpuFacts {
        GpuFacts {
            apis: ApiSet {
                vulkan: false,
                gles: true,
                cpu: false,
            },
            ..both(dev)
        }
    }

    fn with_outputs(dev: u64, count: u32) -> GpuFacts {
        GpuFacts {
            scanout_outputs: count,
            ..both(dev)
        }
    }

    fn out(connector: u64, card: u64) -> OutputFacts {
        OutputFacts {
            connector,
            card,
            game: false,
        }
    }

    fn game_out(connector: u64, card: u64) -> OutputFacts {
        OutputFacts {
            connector,
            card,
            game: true,
        }
    }

    fn input<'a>(gpus: &'a [GpuFacts], outputs: &'a [OutputFacts]) -> SelectionInput<'a> {
        SelectionInput {
            gpus,
            outputs,
            render_override: None,
            api: ApiPreference::Auto,
            compiled: ApiSet::all(),
            allow_cpu: true,
            prefer_discrete: false,
        }
    }

    fn plan(inp: &SelectionInput<'_>) -> RenderPlan {
        plan_render(inp, &Exclusions::default()).expect("plan should exist")
    }

    fn route(connector: u64, card: u64, copy: CopyPath) -> OutputRoute {
        OutputRoute {
            connector,
            card,
            copy,
        }
    }

    // ---- preference parsing -------------------------------------------------

    #[test]
    fn unset_empty_and_blank_api_env_mean_auto() {
        assert_eq!(parse_api_preference(None), Ok(ApiPreference::Auto));
        assert_eq!(parse_api_preference(Some("")), Ok(ApiPreference::Auto));
        assert_eq!(parse_api_preference(Some("   ")), Ok(ApiPreference::Auto));
        assert_eq!(parse_api_preference(Some("auto")), Ok(ApiPreference::Auto));
    }

    #[test]
    fn api_env_accepts_aliases_case_insensitively() {
        assert_eq!(
            parse_api_preference(Some("VULKAN")),
            Ok(ApiPreference::Force(RenderApi::Vulkan))
        );
        assert_eq!(
            parse_api_preference(Some(" vk ")),
            Ok(ApiPreference::Force(RenderApi::Vulkan))
        );
        assert_eq!(
            parse_api_preference(Some("gles")),
            Ok(ApiPreference::Force(RenderApi::Gles))
        );
        assert_eq!(
            parse_api_preference(Some("EGL")),
            Ok(ApiPreference::Force(RenderApi::Gles))
        );
        assert_eq!(
            parse_api_preference(Some("gl")),
            Ok(ApiPreference::Force(RenderApi::Gles))
        );
        assert_eq!(
            parse_api_preference(Some("cpu")),
            Ok(ApiPreference::Force(RenderApi::Cpu))
        );
        assert_eq!(
            parse_api_preference(Some("Software")),
            Ok(ApiPreference::Force(RenderApi::Cpu))
        );
    }

    #[test]
    fn unknown_api_env_is_reported_with_trimmed_text() {
        assert_eq!(
            parse_api_preference(Some("  bogus ")),
            Err("bogus".to_owned())
        );
    }

    // ---- api set algebra ----------------------------------------------------

    #[test]
    fn auto_order_is_vulkan_then_gles_then_cpu() {
        assert_eq!(
            AUTO_ORDER,
            [RenderApi::Vulkan, RenderApi::Gles, RenderApi::Cpu]
        );
    }

    #[test]
    fn first_in_auto_follows_the_order_not_the_set_contents() {
        assert_eq!(ApiSet::all().first_in_auto(), Some(RenderApi::Vulkan));
        assert_eq!(
            ApiSet::only(RenderApi::Gles).first_in_auto(),
            Some(RenderApi::Gles)
        );
        assert_eq!(
            ApiSet::only(RenderApi::Cpu).first_in_auto(),
            Some(RenderApi::Cpu)
        );
        let gles_cpu = ApiSet::only(RenderApi::Gles).intersect(ApiSet::all());
        assert_eq!(gles_cpu.first_in_auto(), Some(RenderApi::Gles));
        assert_eq!(ApiSet::default().first_in_auto(), None);
    }

    #[test]
    fn minus_and_intersect_behave_as_sets() {
        let all = ApiSet::all();
        let no_vk = all.minus(ApiSet::only(RenderApi::Vulkan));
        assert!(!no_vk.contains(RenderApi::Vulkan));
        assert!(no_vk.contains(RenderApi::Gles));
        assert!(no_vk.contains(RenderApi::Cpu));
        assert_eq!(
            no_vk.intersect(ApiSet::only(RenderApi::Vulkan)),
            ApiSet::default()
        );
        assert!(ApiSet::default().is_empty());
        assert!(!ApiSet::only(RenderApi::Cpu).is_empty());
    }

    // ---- primary card -------------------------------------------------------

    #[test]
    fn single_card_with_its_output_renders_in_place() {
        let gpus = [with_outputs(A, 1)];
        let outs = [out(1, A)];
        let p = plan(&input(&gpus, &outs));
        assert_eq!(p.render, A);
        assert_eq!(p.api, RenderApi::Vulkan);
        assert_eq!(p.reason, PlanReason::MostOutputs);
        assert_eq!(p.note, ApiNote::Auto);
        assert_eq!(p.routes, vec![route(1, A, CopyPath::InPlace)]);
        assert!(!p.needs_copy());
        assert_eq!(p.cpu_copies(), 0);
    }

    #[test]
    fn single_gles_only_card_uses_gles() {
        let gpus = [GpuFacts {
            scanout_outputs: 1,
            ..gles_only(A)
        }];
        let outs = [out(1, A)];
        assert_eq!(plan(&input(&gpus, &outs)).api, RenderApi::Gles);
    }

    #[test]
    fn build_without_vulkan_picks_gles_even_when_card_has_vulkan() {
        let gpus = [with_outputs(A, 1)];
        let outs = [out(1, A)];
        let mut inp = input(&gpus, &outs);
        inp.compiled = ApiSet {
            vulkan: false,
            gles: true,
            cpu: true,
        };
        assert_eq!(plan(&inp).api, RenderApi::Gles);
    }

    #[test]
    fn override_to_another_capable_card_routes_by_dmabuf() {
        let gpus = [with_outputs(A, 1), with_outputs(B, 0)];
        let outs = [out(1, A)];
        let mut inp = input(&gpus, &outs);
        inp.render_override = Some(B);
        let p = plan(&inp);
        assert_eq!(p.render, B);
        assert_eq!(p.reason, PlanReason::Override);
        assert_eq!(p.routes, vec![route(1, A, CopyPath::DmaBuf)]);
        assert_eq!(p.cpu_copies(), 0);
        assert!(p.needs_copy());
    }

    #[test]
    fn override_naming_the_output_card_is_in_place() {
        let gpus = [with_outputs(A, 1), with_outputs(B, 0)];
        let outs = [out(1, A)];
        let mut inp = input(&gpus, &outs);
        inp.render_override = Some(A);
        let p = plan(&inp);
        assert_eq!(p.render, A);
        assert_eq!(p.reason, PlanReason::Override);
        assert!(!p.needs_copy());
    }

    #[test]
    fn override_to_unknown_card_is_ignored() {
        let gpus = [with_outputs(A, 1)];
        let outs = [out(1, A)];
        let mut inp = input(&gpus, &outs);
        inp.render_override = Some(0xdead);
        let p = plan(&inp);
        assert_eq!(p.render, A);
        assert_eq!(p.reason, PlanReason::MostOutputs);
    }

    #[test]
    fn override_to_software_card_is_ignored() {
        let gpus = [
            with_outputs(A, 1),
            GpuFacts {
                software: true,
                ..both(B)
            },
        ];
        let outs = [out(1, A)];
        let mut inp = input(&gpus, &outs);
        inp.render_override = Some(B);
        let p = plan(&inp);
        assert_eq!(p.render, A);
        assert_eq!(p.reason, PlanReason::MostOutputs);
    }

    #[test]
    fn game_output_card_beats_card_with_more_outputs() {
        let gpus = [with_outputs(A, 2), with_outputs(B, 1)];
        let outs = [out(1, A), out(2, A), game_out(3, B)];
        let p = plan(&input(&gpus, &outs));
        assert_eq!(p.render, B);
        assert_eq!(p.reason, PlanReason::GameOutput);
        assert_eq!(
            p.routes,
            vec![
                route(1, A, CopyPath::DmaBuf),
                route(2, A, CopyPath::DmaBuf),
                route(3, B, CopyPath::InPlace),
            ]
        );
    }

    #[test]
    fn game_card_that_cannot_render_falls_back_to_most_outputs() {
        let gpus = [
            GpuFacts {
                apis: ApiSet::default(),
                ..with_outputs(B, 1)
            },
            with_outputs(A, 2),
        ];
        let outs = [game_out(1, B), out(2, A), out(3, A)];
        let p = plan(&input(&gpus, &outs));
        assert_eq!(p.render, A);
        assert_eq!(p.reason, PlanReason::MostOutputs);
        assert_eq!(p.routes[0], route(1, B, CopyPath::DmaBuf));
    }

    #[test]
    fn most_outputs_wins_without_a_game() {
        let gpus = [with_outputs(A, 1), with_outputs(B, 2)];
        let outs = [out(1, A), out(2, B), out(3, B)];
        let p = plan(&input(&gpus, &outs));
        assert_eq!(p.render, B);
        assert_eq!(p.reason, PlanReason::MostOutputs);
    }

    #[test]
    fn discrete_card_beats_integrated_on_output_tie() {
        let gpus = [
            GpuFacts {
                integrated: true,
                ..with_outputs(A, 1)
            },
            with_outputs(B, 1),
        ];
        let outs = [out(1, A), out(2, B)];
        assert_eq!(plan(&input(&gpus, &outs)).render, B);
        // Discrete already wins the tie in the plain pick, so the flag must not change it.
        let p_on = plan(&with_prefer_discrete(input(&gpus, &outs)));
        assert_eq!(p_on.render, B);
        assert_eq!(p_on.reason, PlanReason::MostOutputs);
    }

    #[test]
    fn lowest_dev_id_breaks_a_full_tie() {
        let gpus = [with_outputs(B, 1), with_outputs(A, 1)];
        let outs = [out(1, B), out(2, A)];
        assert_eq!(plan(&input(&gpus, &outs)).render, A);
    }

    #[test]
    fn dedicated_card_renders_when_output_card_cannot() {
        let gpus = [
            GpuFacts {
                apis: ApiSet::default(),
                ..with_outputs(A, 1)
            },
            both(B),
        ];
        let outs = [out(1, A)];
        let p = plan(&input(&gpus, &outs));
        assert_eq!(p.render, B);
        assert_eq!(p.reason, PlanReason::Dedicated);
        assert_eq!(p.routes, vec![route(1, A, CopyPath::DmaBuf)]);
    }

    #[test]
    fn software_output_card_yields_to_a_capable_card() {
        let gpus = [
            GpuFacts {
                software: true,
                ..gles_only(A)
            },
            both(B),
        ];
        let outs = [out(1, A)];
        let p = plan(&input(&gpus, &outs));
        assert_eq!(p.render, B);
        assert_eq!(p.api, RenderApi::Vulkan);
    }

    #[test]
    fn all_software_cards_use_cpu_on_the_output_card() {
        let gpus = [
            GpuFacts {
                software: true,
                ..with_outputs(A, 1)
            },
            GpuFacts {
                software: true,
                ..both(B)
            },
        ];
        let outs = [out(1, A), out(2, B)];
        let p = plan(&input(&gpus, &outs));
        assert_eq!(p.render, A);
        assert_eq!(p.api, RenderApi::Cpu);
        assert_eq!(p.reason, PlanReason::CpuFallback);
        assert_eq!(p.note, ApiNote::Auto);
        assert_eq!(
            p.routes,
            vec![
                route(1, A, CopyPath::InPlace),
                route(2, B, CopyPath::CpuUpload)
            ]
        );
        assert_eq!(p.cpu_copies(), 1);
    }

    #[test]
    fn no_capable_card_and_no_cpu_is_an_error() {
        let gpus = [GpuFacts {
            apis: ApiSet::default(),
            ..with_outputs(A, 1)
        }];
        let outs = [out(1, A)];
        let mut inp = input(&gpus, &outs);
        inp.compiled = ApiSet {
            vulkan: true,
            gles: true,
            cpu: false,
        };
        assert_eq!(
            plan_render(&inp, &Exclusions::default()),
            Err(PlanError::NoRenderPath)
        );
    }

    #[test]
    fn cpu_disallowed_with_only_software_cards_is_an_error() {
        let gpus = [GpuFacts {
            software: true,
            ..with_outputs(A, 1)
        }];
        let outs = [out(1, A)];
        let mut inp = input(&gpus, &outs);
        inp.allow_cpu = false;
        assert_eq!(
            plan_render(&inp, &Exclusions::default()),
            Err(PlanError::NoRenderPath)
        );
    }

    #[test]
    fn cpu_not_compiled_with_only_software_cards_is_an_error() {
        let gpus = [GpuFacts {
            software: true,
            ..with_outputs(A, 1)
        }];
        let outs = [out(1, A)];
        let mut inp = input(&gpus, &outs);
        inp.compiled = ApiSet {
            vulkan: true,
            gles: true,
            cpu: false,
        };
        assert_eq!(
            plan_render(&inp, &Exclusions::default()),
            Err(PlanError::NoRenderPath)
        );
    }

    #[test]
    fn no_outputs_is_an_error_even_with_capable_cards() {
        let gpus = [with_outputs(A, 0), both(B)];
        let outs: [OutputFacts; 0] = [];
        assert_eq!(
            plan_render(&input(&gpus, &outs), &Exclusions::default()),
            Err(PlanError::NoOutputs)
        );
    }

    // ---- api selection ------------------------------------------------------

    #[test]
    fn forced_gles_on_a_vulkan_card_is_forced() {
        let gpus = [with_outputs(A, 1)];
        let outs = [out(1, A)];
        let mut inp = input(&gpus, &outs);
        inp.api = ApiPreference::Force(RenderApi::Gles);
        let p = plan(&inp);
        assert_eq!(p.api, RenderApi::Gles);
        assert_eq!(p.note, ApiNote::Forced);
    }

    #[test]
    fn forced_vulkan_on_gles_card_falls_back_with_note() {
        let gpus = [GpuFacts {
            scanout_outputs: 1,
            ..gles_only(A)
        }];
        let outs = [out(1, A)];
        let mut inp = input(&gpus, &outs);
        inp.api = ApiPreference::Force(RenderApi::Vulkan);
        let p = plan(&inp);
        assert_eq!(p.api, RenderApi::Gles);
        assert_eq!(p.note, ApiNote::ForcedUnavailable);
    }

    #[test]
    fn forced_vulkan_not_compiled_falls_back_with_note() {
        let gpus = [with_outputs(A, 1)];
        let outs = [out(1, A)];
        let mut inp = input(&gpus, &outs);
        inp.api = ApiPreference::Force(RenderApi::Vulkan);
        inp.compiled = ApiSet {
            vulkan: false,
            gles: true,
            cpu: true,
        };
        let p = plan(&inp);
        assert_eq!(p.api, RenderApi::Gles);
        assert_eq!(p.note, ApiNote::ForcedUnavailable);
    }

    #[test]
    fn forced_cpu_renders_on_output_card_when_allowed() {
        let gpus = [with_outputs(A, 1), with_outputs(B, 0)];
        let outs = [out(1, A)];
        let mut inp = input(&gpus, &outs);
        inp.api = ApiPreference::Force(RenderApi::Cpu);
        let p = plan(&inp);
        assert_eq!(p.render, A);
        assert_eq!(p.api, RenderApi::Cpu);
        assert_eq!(p.note, ApiNote::Forced);
        assert_eq!(p.reason, PlanReason::CpuFallback);
        assert_eq!(p.routes, vec![route(1, A, CopyPath::InPlace)]);
    }

    #[test]
    fn forced_cpu_disallowed_keeps_gpu_with_note() {
        let gpus = [with_outputs(A, 1)];
        let outs = [out(1, A)];
        let mut inp = input(&gpus, &outs);
        inp.api = ApiPreference::Force(RenderApi::Cpu);
        inp.allow_cpu = false;
        let p = plan(&inp);
        assert_eq!(p.render, A);
        assert_eq!(p.api, RenderApi::Vulkan);
        assert_eq!(p.note, ApiNote::ForcedUnavailable);
    }

    #[test]
    fn forced_cpu_routes_other_cards_by_cpu_upload() {
        let gpus = [with_outputs(A, 1), with_outputs(B, 1)];
        let outs = [out(1, A), out(2, B)];
        let mut inp = input(&gpus, &outs);
        inp.api = ApiPreference::Force(RenderApi::Cpu);
        let p = plan(&inp);
        assert_eq!(
            p.routes,
            vec![
                route(1, A, CopyPath::InPlace),
                route(2, B, CopyPath::CpuUpload)
            ]
        );
        assert_eq!(p.cpu_copies(), 1);
    }

    // ---- routing ------------------------------------------------------------

    #[test]
    fn missing_export_on_render_card_forces_cpu_upload() {
        let gpus = [
            GpuFacts {
                dmabuf_export: false,
                ..with_outputs(A, 1)
            },
            with_outputs(B, 0),
        ];
        let outs = [out(1, B)];
        let mut inp = input(&gpus, &outs);
        inp.render_override = Some(A);
        let p = plan(&inp);
        assert_eq!(p.render, A);
        assert_eq!(p.routes, vec![route(1, B, CopyPath::CpuUpload)]);
    }

    #[test]
    fn missing_import_on_destination_forces_cpu_upload() {
        let gpus = [
            with_outputs(A, 1),
            GpuFacts {
                dmabuf_import: false,
                ..with_outputs(B, 1)
            },
        ];
        let outs = [out(1, A), out(2, B)];
        let mut inp = input(&gpus, &outs);
        inp.render_override = Some(A);
        let p = plan(&inp);
        assert_eq!(
            p.routes,
            vec![
                route(1, A, CopyPath::InPlace),
                route(2, B, CopyPath::CpuUpload)
            ]
        );
    }

    #[test]
    fn output_card_absent_from_gpu_list_is_cpu_upload() {
        let gpus = [with_outputs(A, 1)];
        let outs = [out(1, A), out(2, C)];
        let mut inp = input(&gpus, &outs);
        inp.render_override = Some(A);
        let p = plan(&inp);
        assert_eq!(
            p.routes,
            vec![
                route(1, A, CopyPath::InPlace),
                route(2, C, CopyPath::CpuUpload)
            ]
        );
    }

    #[test]
    fn three_outputs_on_two_cards_copy_only_the_remote_one() {
        let gpus = [with_outputs(A, 2), with_outputs(B, 1)];
        let outs = [out(1, A), out(2, A), out(3, B)];
        let p = plan(&input(&gpus, &outs));
        assert_eq!(p.render, A);
        assert_eq!(
            p.routes,
            vec![
                route(1, A, CopyPath::InPlace),
                route(2, A, CopyPath::InPlace),
                route(3, B, CopyPath::DmaBuf),
            ]
        );
        assert_eq!(p.cpu_copies(), 0);
        assert!(p.needs_copy());
    }

    #[test]
    fn single_card_never_copies() {
        let gpus = [with_outputs(A, 3)];
        let outs = [out(1, A), out(2, A), out(3, A)];
        let p = plan(&input(&gpus, &outs));
        assert!(!p.needs_copy());
        assert_eq!(p.cpu_copies(), 0);
    }

    // ---- recovery and fallback ladder ---------------------------------------

    #[test]
    fn api_failure_steps_to_the_next_api_on_the_same_card() {
        let gpus = [with_outputs(A, 1)];
        let outs = [out(1, A)];
        let inp = input(&gpus, &outs);
        let mut excluded = Exclusions::default();
        let mut p = plan(&inp);
        assert_eq!(p.api, RenderApi::Vulkan);
        recover(
            &inp,
            &mut excluded,
            &mut p,
            Failure::Api {
                card: A,
                api: RenderApi::Vulkan,
            },
        )
        .expect("recover");
        assert_eq!(p.render, A);
        assert_eq!(p.api, RenderApi::Gles);
        assert_eq!(excluded.failed_apis, vec![(A, RenderApi::Vulkan)]);
    }

    #[test]
    fn both_apis_failing_moves_to_the_next_card() {
        let gpus = [with_outputs(A, 1), with_outputs(B, 0)];
        let outs = [out(1, A)];
        let inp = input(&gpus, &outs);
        let mut excluded = Exclusions::default();
        let mut p = plan(&inp);
        for api in [RenderApi::Vulkan, RenderApi::Gles] {
            recover(&inp, &mut excluded, &mut p, Failure::Api { card: A, api }).expect("recover");
        }
        assert_eq!(p.render, B);
        assert_eq!(p.reason, PlanReason::Dedicated);
        assert_eq!(p.routes, vec![route(1, A, CopyPath::DmaBuf)]);
    }

    #[test]
    fn card_failure_moves_the_frame_to_another_card() {
        let gpus = [with_outputs(A, 1), with_outputs(B, 0)];
        let outs = [out(1, A)];
        let inp = input(&gpus, &outs);
        let mut excluded = Exclusions::default();
        let mut p = plan(&inp);
        assert_eq!(p.render, A);
        recover(&inp, &mut excluded, &mut p, Failure::Card(A)).expect("recover");
        assert_eq!(p.render, B);
        assert_eq!(excluded.failed_gpus, vec![A]);
    }

    #[test]
    fn game_card_failure_falls_through_to_most_outputs() {
        let gpus = [with_outputs(A, 1), with_outputs(B, 2)];
        let outs = [game_out(1, A), out(2, B), out(3, B)];
        let inp = input(&gpus, &outs);
        let mut excluded = Exclusions::default();
        let mut p = plan(&inp);
        assert_eq!(p.reason, PlanReason::GameOutput);
        recover(&inp, &mut excluded, &mut p, Failure::Card(A)).expect("recover");
        assert_eq!(p.render, B);
        assert_eq!(p.reason, PlanReason::MostOutputs);
    }

    #[test]
    fn cpu_failure_with_no_gpu_is_a_terminal_error() {
        let gpus = [GpuFacts {
            software: true,
            ..with_outputs(A, 1)
        }];
        let outs = [out(1, A)];
        let inp = input(&gpus, &outs);
        let mut excluded = Exclusions::default();
        let mut p = plan(&inp);
        assert_eq!(p.api, RenderApi::Cpu);
        let before = p.clone();
        let result = recover(
            &inp,
            &mut excluded,
            &mut p,
            Failure::Api {
                card: A,
                api: RenderApi::Cpu,
            },
        );
        assert_eq!(result, Err(PlanError::NoRenderPath));
        assert_eq!(p, before, "plan is left as it was when re-planning fails");
        assert!(excluded.cpu_failed);
    }

    #[test]
    fn cpu_failure_with_a_gpu_still_available_uses_the_gpu() {
        let gpus = [with_outputs(A, 1)];
        let outs = [out(1, A)];
        let mut inp = input(&gpus, &outs);
        inp.api = ApiPreference::Force(RenderApi::Cpu);
        let mut excluded = Exclusions::default();
        let mut p = plan(&inp);
        assert_eq!(p.api, RenderApi::Cpu);
        recover(
            &inp,
            &mut excluded,
            &mut p,
            Failure::Api {
                card: A,
                api: RenderApi::Cpu,
            },
        )
        .expect("recover");
        assert_eq!(p.api, RenderApi::Vulkan);
        assert_eq!(p.note, ApiNote::ForcedUnavailable);
    }

    #[test]
    fn dmabuf_copy_failure_downgrades_only_that_route() {
        let gpus = [with_outputs(A, 2), with_outputs(B, 1)];
        let outs = [out(1, A), out(2, A), out(3, B)];
        let inp = input(&gpus, &outs);
        let mut excluded = Exclusions::default();
        let mut p = plan(&inp);
        recover(
            &inp,
            &mut excluded,
            &mut p,
            Failure::DmaBufCopy { connector: 3 },
        )
        .expect("recover");
        assert_eq!(p.render, A);
        assert_eq!(p.api, RenderApi::Vulkan);
        assert_eq!(
            p.routes,
            vec![
                route(1, A, CopyPath::InPlace),
                route(2, A, CopyPath::InPlace),
                route(3, B, CopyPath::CpuUpload),
            ]
        );
        assert_eq!(excluded, Exclusions::default());
    }

    #[test]
    fn downgrading_an_in_place_or_unknown_route_changes_nothing() {
        let gpus = [with_outputs(A, 1)];
        let outs = [out(1, A)];
        let inp = input(&gpus, &outs);
        let mut p = plan(&inp);
        let before = p.clone();
        assert!(!p.downgrade_route(1));
        assert!(!p.downgrade_route(99));
        assert_eq!(p, before);
    }

    #[test]
    fn recorded_failure_persists_into_a_forced_replan() {
        let gpus = [with_outputs(A, 1)];
        let outs = [out(1, A)];
        let mut inp = input(&gpus, &outs);
        let mut excluded = Exclusions::default();
        excluded.failed_apis.push((A, RenderApi::Vulkan));
        inp.api = ApiPreference::Force(RenderApi::Vulkan);
        let p = plan_render(&inp, &excluded).expect("plan");
        assert_eq!(p.api, RenderApi::Gles);
        assert_eq!(p.note, ApiNote::ForcedUnavailable);
    }

    #[test]
    fn hotplug_removing_the_override_card_replans_locally() {
        let outs = [out(1, A)];
        let with_b = [with_outputs(A, 1), with_outputs(B, 0)];
        let mut inp = input(&with_b, &outs);
        inp.render_override = Some(B);
        assert_eq!(plan(&inp).render, B);

        let without_b = [with_outputs(A, 1)];
        let mut inp = input(&without_b, &outs);
        inp.render_override = Some(B);
        let p = plan(&inp);
        assert_eq!(p.render, A);
        assert_eq!(p.reason, PlanReason::MostOutputs);
        assert!(!p.needs_copy());
    }

    #[test]
    fn planning_is_deterministic() {
        let gpus = [with_outputs(B, 1), with_outputs(A, 1), both(C)];
        let outs = [out(1, B), out(2, A)];
        let inp = input(&gpus, &outs);
        assert_eq!(plan(&inp), plan(&inp));
    }

    fn integrated_gpu(dev: u64, count: u32) -> GpuFacts {
        GpuFacts {
            integrated: true,
            ..with_outputs(dev, count)
        }
    }

    #[test]
    fn cpu_upload_cost_line_is_w_times_h_times_four_at_4k() {
        let line = cpu_upload_cost_line(0x100, 0x200, 3840, 2160);
        assert_eq!(
            line,
            "gpu route cpu_upload render=0x100 dest=0x200 est_bytes_per_frame=w*h*4 at 3840x2160 = 33177600"
        );
    }

    #[test]
    fn game_on_igpu_stays_on_igpu_without_a_copy() {
        let gpus = [integrated_gpu(A, 1), both(B)];
        let outs = [game_out(1, A)];
        let p = plan(&input(&gpus, &outs));
        assert_eq!(p.render, A);
        assert_eq!(p.reason, PlanReason::GameOutput);
        assert_eq!(p.routes, vec![route(1, A, CopyPath::InPlace)]);
    }

    #[test]
    fn game_on_dgpu_renders_on_dgpu_and_copies_the_igpu_panel() {
        let gpus = [integrated_gpu(A, 1), both(B)];
        let outs = [out(1, A), game_out(2, B)];
        let p = plan(&input(&gpus, &outs));
        assert_eq!(p.render, B);
        assert_eq!(p.reason, PlanReason::GameOutput);
        assert_eq!(
            p.routes,
            vec![
                route(1, A, CopyPath::DmaBuf),
                route(2, B, CopyPath::InPlace)
            ]
        );
    }

    fn with_prefer_discrete(inp: SelectionInput<'_>) -> SelectionInput<'_> {
        SelectionInput {
            prefer_discrete: true,
            ..inp
        }
    }

    /// Flag off (default): the iGPU keeps the panel and renders in place, as before the opt-in.
    #[test]
    fn hybrid_without_a_game_flag_off_keeps_the_igpu_pick() {
        let gpus = [integrated_gpu(A, 1), both(B)];
        let outs = [out(1, A)];
        let p = plan(&input(&gpus, &outs));
        assert_eq!(p.render, A);
        assert_eq!(p.reason, PlanReason::MostOutputs);
        assert_eq!(p.routes, vec![route(1, A, CopyPath::InPlace)]);
    }

    /// Flag on (`FLAMEWM_GPU_PREFER_DISCRETE=1`): the dGPU renders and the iGPU panel gets a copy.
    #[test]
    fn hybrid_without_a_game_flag_on_renders_on_the_dgpu() {
        let gpus = [integrated_gpu(A, 1), both(B)];
        let outs = [out(1, A)];
        let p = plan(&with_prefer_discrete(input(&gpus, &outs)));
        assert_eq!(p.render, B);
        assert_eq!(p.reason, PlanReason::DiscreteOverIntegrated);
        assert_eq!(p.routes, vec![route(1, A, CopyPath::DmaBuf)]);
    }

    #[test]
    fn single_igpu_keeps_the_igpu_render() {
        let gpus = [integrated_gpu(A, 1)];
        let outs = [out(1, A)];
        let p = plan(&input(&gpus, &outs));
        assert_eq!(p.render, A);
        assert_eq!(p.reason, PlanReason::MostOutputs);
        assert_eq!(p.routes, vec![route(1, A, CopyPath::InPlace)]);
        // No discrete card to yield to: the flag changes nothing.
        let p_on = plan(&with_prefer_discrete(input(&gpus, &outs)));
        assert_eq!(p_on, p);
    }

    /// Probe failure leaves `integrated` false everywhere: the old discrete-safe plan is unchanged.
    #[test]
    fn unprobed_hybrid_keeps_the_most_outputs_pick() {
        let gpus = [with_outputs(A, 1), both(B)];
        let outs = [out(1, A)];
        let p = plan(&input(&gpus, &outs));
        assert_eq!(p.render, A);
        assert_eq!(p.reason, PlanReason::MostOutputs);
        let p_on = plan(&with_prefer_discrete(input(&gpus, &outs)));
        assert_eq!(p_on, p);
    }

    #[test]
    fn exact_plan_for_a_realistic_hybrid_laptop() {
        // iGPU drives the panel, dGPU is discrete and idle, game is on the panel.
        let gpus = [
            GpuFacts {
                integrated: true,
                ..with_outputs(A, 1)
            },
            both(B),
        ];
        let outs = [game_out(1, A)];
        let p = plan(&input(&gpus, &outs));
        assert_eq!(
            p,
            RenderPlan {
                render: A,
                api: RenderApi::Vulkan,
                reason: PlanReason::GameOutput,
                note: ApiNote::Auto,
                routes: vec![route(1, A, CopyPath::InPlace)],
            }
        );
    }

    #[test]
    fn exact_plan_for_a_hybrid_with_override_to_dgpu() {
        let gpus = [
            GpuFacts {
                integrated: true,
                ..with_outputs(A, 1)
            },
            both(B),
        ];
        let outs = [game_out(1, A)];
        let mut inp = input(&gpus, &outs);
        inp.render_override = Some(B);
        let p = plan(&inp);
        assert_eq!(
            p,
            RenderPlan {
                render: B,
                api: RenderApi::Vulkan,
                reason: PlanReason::Override,
                note: ApiNote::Auto,
                routes: vec![route(1, A, CopyPath::DmaBuf)],
            }
        );
    }

    // ---- desktop fixture (dGPU drives every output) ---------------------------

    #[test]
    fn desktop_dgpu_display_stays_in_place_flag_off() {
        let gpus = [with_outputs(A, 2)];
        let outs = [out(1, A), out(2, A)];
        let p = plan(&input(&gpus, &outs));
        assert_eq!(p.render, A);
        assert!(!p.needs_copy());
        assert_eq!(
            p.routes,
            vec![
                route(1, A, CopyPath::InPlace),
                route(2, A, CopyPath::InPlace)
            ]
        );
    }

    #[test]
    fn desktop_dgpu_display_stays_in_place_flag_on() {
        let gpus = [with_outputs(A, 2)];
        let outs = [out(1, A), out(2, A)];
        let p = plan(&with_prefer_discrete(input(&gpus, &outs)));
        assert_eq!(p.render, A);
        assert!(!p.needs_copy());
    }

    #[test]
    fn desktop_dgpu_with_idle_igpu_ignores_flag() {
        // The flag only moves a render off an integrated pick. A dGPU that drives the outputs wins
        // the pick outright, so turning the flag on must not add a copy on the desktop.
        let gpus = [with_outputs(A, 2), integrated_gpu(B, 0)];
        let outs = [out(1, A), out(2, A)];
        let off = plan(&input(&gpus, &outs));
        let on = plan(&with_prefer_discrete(input(&gpus, &outs)));
        assert_eq!(off.render, A);
        assert_eq!(on, off);
        assert!(!on.needs_copy());
    }

    // ---- downgrade bounds -----------------------------------------------------

    #[test]
    fn downgrade_route_is_monotonic_and_bounded() {
        let gpus = [with_outputs(A, 2), with_outputs(B, 1)];
        let outs = [out(1, A), out(2, A), out(3, B)];
        let mut p = plan(&input(&gpus, &outs));
        let dmabuf_before = p
            .routes
            .iter()
            .filter(|r| r.copy == CopyPath::DmaBuf)
            .count();
        assert_eq!(dmabuf_before, 1);
        let mut changes = 0;
        for _ in 0..5 {
            for connector in [1, 2, 3, 99] {
                if p.downgrade_route(connector) {
                    changes += 1;
                }
            }
        }
        // Bounded: each DMA-BUF route changes at most once, however many failures repeat.
        assert_eq!(changes, dmabuf_before);
        // Monotonic: no route ever returns to DMA-BUF, and in-place routes are never copied.
        assert!(p.routes.iter().all(|r| r.copy != CopyPath::DmaBuf));
        assert_eq!(p.routes[0].copy, CopyPath::InPlace);
        assert_eq!(p.routes[1].copy, CopyPath::InPlace);
        assert_eq!(p.routes[2].copy, CopyPath::CpuUpload);
        assert!(!p.downgrade_route(3));
    }
}
