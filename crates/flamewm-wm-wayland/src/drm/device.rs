//! Seat GPU selection, DRM device ownership and the descriptor helpers that go with it.

use super::*;

use super::gpu_select::{
    self, ApiPreference, ApiSet, Exclusions, Failure, GpuFacts, OutputFacts, PlanError, RenderPlan,
    SelectionInput, parse_api_preference,
};
use crate::logind::LogindSession;
use smithay::backend::drm::DrmNode;
use smithay::backend::egl::EGLDevice;

/// One seat GPU that opened, with the descriptor kept for GBM.
pub(crate) struct OpenedGpu {
    pub(crate) name: String,
    /// `dev_t` of the card: udev change and resume events are matched against it.
    pub(crate) dev: u64,
    pub(crate) device: DrmDevice,
    pub(crate) fd: DrmDeviceFd,
    pub(crate) notifier: DrmDeviceNotifier,
}

/// Driver-specific behaviour the compositor must not ignore, from `KWin`'s handling of virtual GPUs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DriverQuirks {
    /// A virtual GPU. `KWin` disables atomic KMS when the cursor-hotspot property is refused on a VM
    /// (`drm_gpu.cpp` 194-201), because cursor offsets are then wrong and frames arrive late.
    pub(crate) virtual_gpu: bool,
    /// `vmwgfx` skips the implicit buffer wait (`drm_buffer.cpp` 53-56): its fences signal early.
    pub(crate) skip_buffer_wait: bool,
}

/// Maps a DRM driver name to its quirks. Pure, so the table is tested without a GPU.
pub(crate) fn driver_quirks(driver: &str) -> DriverQuirks {
    match driver {
        "vmwgfx" => DriverQuirks {
            virtual_gpu: true,
            skip_buffer_wait: true,
        },
        "virtio_gpu" => DriverQuirks {
            virtual_gpu: true,
            skip_buffer_wait: false,
        },
        _ => DriverQuirks::default(),
    }
}

/// Capability facts of one card, in plain `dev_t` identities so the choice is testable with no GPU.
///
/// These are the three roles JAY-04 must keep apart: `scanout` is the display-owning card,
/// `render_node` is a card that can allocate/render buffers, and `software` rules a card out as a
/// render offload target. Connector presence comes from the startup probe; render-node presence is
/// taken from the DRM node type and, for the card with a live EGL display, from `EGLDevice`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GpuCaps {
    pub(crate) dev_id: u64,
    pub(crate) render_node: bool,
    pub(crate) scanout: bool,
    pub(crate) software: bool,
    /// The card drives an internal panel (LVDS, eDP, DSI, DPI). Separate from `integrated`: a panel
    /// can hang off a discrete card, and an iGPU can drive only external monitors.
    pub(crate) internal_panel: bool,
    /// The card is an integrated GPU, from the sysfs PCI facts (`probe_integrated`). Probe failure
    /// leaves this `false`, which is the discrete-safe default.
    pub(crate) integrated: bool,
}

/// EGL-side facts for a card that already owns a display: does it have a render node, and is it a
/// software rasterizer? An absent or failed EGL query degrades to the DRM node's own render-node
/// check and to `software = false`, exactly the conservative fallback Anvil uses when EGL cannot
/// describe a device.
fn egl_caps(node: DrmNode, display: Option<&EGLDisplay>) -> (bool, bool) {
    match display.and_then(|display| EGLDevice::device_for_display(display).ok()) {
        Some(device) => (
            device.try_get_render_node().ok().flatten().is_some() || node.has_render(),
            device.is_software(),
        ),
        None => (node.has_render(), false),
    }
}

/// Enumerates seat cards by `stat` only: no `TakeDevice`, no DRM master, no second EGL context.
/// The output card carries the connector probe; every other card is only a render candidate.
pub(crate) fn enumerate_gpu_caps(
    seat: &str,
    output: u64,
    output_probe: GpuProbe,
    display: Option<&EGLDisplay>,
) -> Vec<GpuCaps> {
    let mut caps = Vec::new();
    for path in udev::all_gpus(seat).unwrap_or_default() {
        let Ok(node) = DrmNode::from_path(&path) else {
            continue;
        };
        let dev_id = node.dev_id();
        if caps.iter().any(|caps: &GpuCaps| caps.dev_id == dev_id) {
            continue;
        }
        let is_output = dev_id == output;
        let (render_node, software) = if is_output {
            egl_caps(node, display)
        } else {
            (node.has_render(), false)
        };
        caps.push(GpuCaps {
            dev_id,
            render_node,
            scanout: is_output && output_probe.connected,
            software,
            internal_panel: is_output && output_probe.internal,
            integrated: probe_integrated(dev_id),
        });
    }
    // A card that udev could not enumerate still owns the outputs we are about to scan out.
    if !caps.iter().any(|caps: &GpuCaps| caps.dev_id == output) {
        let (render_node, software) = match DrmNode::from_dev_id(output) {
            Ok(node) => egl_caps(node, display),
            Err(_) => (false, false),
        };
        caps.push(GpuCaps {
            dev_id: output,
            render_node,
            scanout: output_probe.connected,
            software,
            internal_panel: output_probe.internal,
            integrated: probe_integrated(output),
        });
    }
    caps
}

/// `(major, minor)` of a Linux `dev_t` as the kernel encodes it (glibc `makedev` layout).
pub(crate) fn dev_major_minor(dev: u64) -> (u32, u32) {
    let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff);
    let minor = (dev & 0xff) | ((dev >> 12) & !0xff);
    (major as u32, minor as u32)
}

/// Pure iGPU decision from the card's PCI sysfs facts. Display class only, then a vendor rule:
/// Intel sits on PCI bus 0 when integrated (Arc discrete cards sit behind a bridge); AMD APUs sit
/// on bus 0 with a small carve-out VRAM (at most 2 GiB) and are not the firmware-secondary card.
/// Any missing or unparseable fact answers `false`, the discrete-safe default.
pub(crate) fn parse_igpu_hint(
    boot_vga: Option<&str>,
    pci_class: Option<&str>,
    vendor: Option<&str>,
    pci_addr: Option<&str>,
    vram_total: Option<u64>,
) -> bool {
    const TWO_GIB: u64 = 2 << 30;
    let is_display = pci_class.is_some_and(|class| class.starts_with("0x03"));
    let bus0 = pci_addr
        .and_then(|addr| addr.split(':').nth(1))
        .and_then(|bus| u8::from_str_radix(bus, 16).ok())
        .is_some_and(|bus| bus == 0);
    if !is_display || !bus0 {
        return false;
    }
    match vendor {
        Some("0x8086") => true,
        Some("0x1002") => boot_vga != Some("0") && vram_total.is_some_and(|total| total <= TWO_GIB),
        _ => false,
    }
}

/// Reads the card's PCI function from sysfs (`/sys/dev/char/M:m/device`) and applies
/// `parse_igpu_hint`. Any failed read or canonicalize returns `false`.
pub(crate) fn probe_integrated(dev: u64) -> bool {
    let (major, minor) = dev_major_minor(dev);
    let Ok(device) = std::fs::canonicalize(format!("/sys/dev/char/{major}:{minor}/device")) else {
        return false;
    };
    let read = |name: &str| {
        std::fs::read_to_string(device.join(name))
            .ok()
            .map(|text| text.trim().to_owned())
    };
    let pci_addr = device
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned);
    let boot_vga = read("boot_vga");
    let pci_class = read("class");
    let vendor = read("vendor");
    let vram_total = read("mem_info_vram_total").and_then(|text| text.parse::<u64>().ok());
    parse_igpu_hint(
        boot_vga.as_deref(),
        pci_class.as_deref(),
        vendor.as_deref(),
        pci_addr.as_deref(),
        vram_total,
    )
}

/// Explicit render-GPU override from `FLAMEWM_RENDER_DEVICE`, a DRM node path. Never authority:
/// an unusable path or a node that is not capable simply leaves the choice to the policy below.
pub(crate) fn preferred_render_device() -> Option<u64> {
    let path = std::env::var("FLAMEWM_RENDER_DEVICE").ok()?;
    DrmNode::from_path(path).ok().map(|node| node.dev_id())
}

/// Whether a pool is worth building: the scanout card plus at least one other hardware render
/// node. A single capable card stays on the unchanged `GlowRenderer` path.
#[cfg(feature = "multi-gpu")]
pub(crate) fn has_pool_candidates(caps: &[GpuCaps], selection: RenderGpuSelection) -> bool {
    let capable = caps
        .iter()
        .filter(|caps| caps.render_node && !caps.software)
        .count();
    match selection {
        RenderGpuSelection::Local { .. } => false,
        RenderGpuSelection::Offload { render, output } => {
            capable > 1 && render != output && caps.iter().any(|caps| caps.dev_id == render)
        }
    }
}

/// A udev event on a secondary render card invalidates the pool; an event on an unrelated device
/// must not cost a rebuild. The output card is handled by the existing connector rescan.
#[cfg(feature = "multi-gpu")]
pub(crate) fn pool_event_affects(
    kind: super::hotplug::UdevKind,
    is_output: bool,
    is_render_node: bool,
) -> bool {
    use super::hotplug::UdevKind;
    !is_output
        && is_render_node
        && matches!(
            kind,
            UdevKind::Added | UdevKind::Removed | UdevKind::Changed
        )
}

/// Takes the offload GPU from logind and wraps it in a GBM device for `GpuPool::add_node`.
/// Failures are logged and skipped: a display-only card or one held by another compositor leaves
/// this seat on its single-GPU path, it never fails startup.
#[cfg(feature = "multi-gpu")]
type OpenedRenderGpu = (DrmNode, GbmDevice<DrmDeviceFd>, OpenedGpu);

#[cfg(feature = "multi-gpu")]
pub(crate) fn open_render_gpus(
    session: &LogindSession,
    seat: &str,
    output: u64,
    render: DrmNode,
) -> Result<Vec<OpenedRenderGpu>, Box<dyn Error>> {
    let mut opened = Vec::new();
    for path in udev::all_gpus(seat).unwrap_or_default() {
        let Ok(node) = DrmNode::from_path(&path) else {
            continue;
        };
        if node.dev_id() != render.dev_id() || render.dev_id() == output {
            continue;
        }
        let gpu = match open_gpu(session, &path) {
            Ok(gpu) => gpu,
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: render gpu {} skip: {error}",
                    gpu_name(&path)
                );
                continue;
            }
        };
        match GbmDevice::new(gpu.fd.clone()) {
            Ok(gbm) => opened.push((node, gbm, gpu)),
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-wayland: render gpu gbm failed: {error}");
                release_taken(session, gpu.dev, &gpu.name);
            }
        }
    }
    if opened.is_empty() {
        return Err("offload GPU could not be taken".into());
    }
    Ok(opened)
}

/// Minimal connector facts for a pool rebuild after pause/hotplug: only whether the scanout card
/// still has an output. Internal-panel status was already used at startup to choose that card.
#[cfg(feature = "multi-gpu")]
pub(crate) fn output_probe(connected: bool) -> GpuProbe {
    GpuProbe {
        internal: false,
        connected,
    }
}

#[cfg(feature = "multi-gpu")]
fn gpu_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Which GPU renders the compositor frame for one output card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RenderGpuSelection {
    /// Render on the display-owning card: the existing single-GPU path, with no copy.
    Local { output: u64 },
    /// Render on a distinct card and let Smithay's `MultiRenderer` copy to the output card.
    Offload { render: u64, output: u64 },
}

/// Picks render versus output GPU from capability facts.
///
/// The single-GPU case is the default and stays byte-for-byte on the old path. Offload is chosen
/// only for an explicit override, or when the display card has no usable render node and another
/// seat card does (the display-only + dedicated GPU case). A missing output card is the only
/// failure: there is nothing to present on, so the caller must not build a renderer.
pub(crate) fn choose_render_gpu(
    caps: &[GpuCaps],
    output: u64,
    preferred: Option<u64>,
) -> Option<RenderGpuSelection> {
    startup_decision(caps, output, preferred, ApiPreference::Auto)
        .map(|decision| decision.selection(output))
}

/// Compiled render APIs of this build. The renderer in this tree is GLES only; Vulkan has no
/// renderer yet and there is no CPU raster renderer, so neither is offered to the planner.
pub(crate) const COMPILED_APIS: ApiSet = ApiSet {
    vulkan: false,
    gles: true,
    cpu: false,
};

/// Reads `FLAMEWM_RENDER_API`. An unknown value is logged and treated as `Auto`.
pub(crate) fn render_api_preference() -> ApiPreference {
    let raw = std::env::var("FLAMEWM_RENDER_API").ok();
    match parse_api_preference(raw.as_deref()) {
        Ok(preference) => preference,
        Err(bad) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: render_api value={bad} unknown, using auto"
            );
            ApiPreference::Auto
        }
    }
}

/// Maps probed card facts to the planner's facts. Until a DMA-BUF probe exists, export and import
/// both follow the render-node check. A card with no render node or a software rasterizer has no
/// API at all. `integrated` is the sysfs iGPU bit (`GpuCaps::integrated`), not the panel flag.
fn gpu_facts(caps: &[GpuCaps], prefer_discrete: bool) -> Vec<GpuFacts> {
    caps.iter()
        .map(|cap| {
            let gles = cap.render_node && !cap.software;
            GpuFacts {
                dev_id: cap.dev_id,
                apis: ApiSet {
                    vulkan: false,
                    gles,
                    cpu: false,
                },
                software: cap.software,
                // Flag off: the 0.2.44 proxy (`internal_panel`) keeps the tie-break bit-identical.
                // Flag on: the sysfs iGPU bit feeds the discrete-over-integrated rule.
                integrated: if prefer_discrete {
                    cap.integrated
                } else {
                    cap.internal_panel
                },
                scanout_outputs: u32::from(cap.scanout),
                dmabuf_export: gles,
                dmabuf_import: gles,
            }
        })
        .collect()
}

/// The startup render decision and the facts it was made from, so a runtime failure can re-plan
/// through `gpu_select::recover` without the caller rebuilding anything.
#[derive(Clone, Debug)]
pub(crate) struct RenderDecision {
    gpus: Vec<GpuFacts>,
    outputs: Vec<OutputFacts>,
    render_override: Option<u64>,
    api: ApiPreference,
    excluded: Exclusions,
    pub(crate) plan: RenderPlan,
}

impl RenderDecision {
    fn build(
        caps: &[GpuCaps],
        output: u64,
        render_override: Option<u64>,
        api: ApiPreference,
    ) -> Self {
        let gpus = gpu_facts(caps, gpu_select::prefer_discrete_enabled());
        let outputs = vec![OutputFacts {
            connector: output,
            card: output,
            game: false,
        }];
        let excluded = Exclusions::default();
        let planned = gpu_select::plan_render(
            &SelectionInput {
                gpus: &gpus,
                outputs: &outputs,
                render_override,
                api,
                compiled: COMPILED_APIS,
                allow_cpu: false,
                prefer_discrete: gpu_select::prefer_discrete_enabled(),
            },
            &excluded,
        );
        let plan = planned.unwrap_or_else(|error| {
            gpu_select::log_once(&format!(
                "render plan failed error={error:?} connector={output:#x}, using output-only plan"
            ));
            gpu_select::output_only(output)
        });
        Self {
            gpus,
            outputs,
            render_override,
            api,
            excluded,
            plan,
        }
    }

    /// The render-side selection the existing renderer and pool code consume.
    pub(crate) fn selection(&self, output: u64) -> RenderGpuSelection {
        if self.plan.render == output {
            RenderGpuSelection::Local { output }
        } else {
            RenderGpuSelection::Offload {
                render: self.plan.render,
                output,
            }
        }
    }

    /// Re-plans after one runtime failure. A DMA-BUF failure only downgrades its route.
    pub(crate) fn recover(&mut self, failure: Failure) -> Result<(), PlanError> {
        let input = SelectionInput {
            gpus: &self.gpus,
            outputs: &self.outputs,
            render_override: self.render_override,
            api: self.api,
            compiled: COMPILED_APIS,
            allow_cpu: false,
            prefer_discrete: gpu_select::prefer_discrete_enabled(),
        };
        gpu_select::recover(&input, &mut self.excluded, &mut self.plan, failure)
    }

    /// The one line that records the decision, in the `flamewm-wayland:` log style.
    pub(crate) fn log_line(&self) -> String {
        let plan = &self.plan;
        let routes = plan
            .routes
            .iter()
            .map(|route| format!("{}:{:?}", route.card, route.copy))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "flamewm-wayland: render_plan render={} api={:?} reason={:?} note={:?} routes=[{}] needs_copy={} cpu_copies={}",
            plan.render,
            plan.api,
            plan.reason,
            plan.note,
            routes,
            plan.needs_copy(),
            plan.cpu_copies()
        )
    }
}

/// Plans the startup render path for the scanout card. `None` when the output card is not
/// scanning out, because then there is nothing to present on and no renderer should be built.
pub(crate) fn startup_decision(
    caps: &[GpuCaps],
    output: u64,
    preferred: Option<u64>,
    api: ApiPreference,
) -> Option<RenderDecision> {
    caps.iter()
        .any(|cap| cap.dev_id == output && cap.scanout)
        .then(|| RenderDecision::build(caps, output, preferred, api))
}

/// Applies one runtime failure and logs the new plan when it changed. An exhausted ladder is logged
/// and the caller keeps its existing error path.
pub(crate) fn recover_render(decision: &mut RenderDecision, failure: Failure) {
    match decision.recover(failure) {
        Ok(()) => flamewm_api::diag_eprintln!(
            "flamewm-wayland: render_recover failure={failure:?} {}",
            decision.log_line()
        ),
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: render_recover failure={failure:?} exhausted={error:?}"
            );
        }
    }
}

/// Recovery from a failed offload (renderer creation, import or copy): the display card keeps
/// presenting through the unchanged single-GPU path; no hotplug or resume state is consulted.
/// Test-only: the production recovery path does not call it yet.
#[cfg(test)]
pub(crate) fn fallback_selection(selection: RenderGpuSelection) -> RenderGpuSelection {
    match selection {
        RenderGpuSelection::Local { output } => RenderGpuSelection::Local { output },
        RenderGpuSelection::Offload { output, .. } => RenderGpuSelection::Local { output },
    }
}

/// Revalidates a selection after a udev change or a session resume. A vanished render card drops
/// back to local; a vanished output card is reported as `None` so the existing scanout-failure
/// path remains the one that stops the session. Test-only until a udev or resume hook calls it.
#[cfg(test)]
pub(crate) fn revalidate_selection(
    selection: RenderGpuSelection,
    caps: &[GpuCaps],
) -> Option<RenderGpuSelection> {
    let output = match selection {
        RenderGpuSelection::Local { output } | RenderGpuSelection::Offload { output, .. } => output,
    };
    if !caps
        .iter()
        .any(|caps| caps.dev_id == output && caps.scanout)
    {
        return None;
    }
    match selection {
        RenderGpuSelection::Local { .. } => Some(RenderGpuSelection::Local { output }),
        RenderGpuSelection::Offload { render, .. } => Some(
            if caps
                .iter()
                .any(|caps| caps.dev_id == render && caps.render_node && !caps.software)
            {
                selection
            } else {
                RenderGpuSelection::Local { output }
            },
        ),
    }
}

/// Opens the seat's GPUs and picks the one to drive, plus a short detail token for the stage line.
///
/// The boot GPU is tried first, but it only settles the choice when it drives a connected *internal
/// panel*: that is the common single-GPU laptop case and costs exactly one `TakeDevice` roundtrip.
/// A connected *external* monitor on the boot GPU is not enough — on a hybrid laptop the internal
/// panel usually hangs off the other card, and stopping there would modeset the external output
/// while the laptop panel stays black. In that case the seat's other GPUs are probed too, and
/// `state::pick_gpu` (unit-tested without a GPU) prefers whichever card has the panel.
pub(super) fn open_scanout_gpu(
    session: &LogindSession,
    seat: &str,
) -> Result<(OpenedGpu, String), Box<dyn Error>> {
    // A udev enumeration failure degrades to whatever the other lookup found (at worst, no card and
    // the "no DRM device" error below); it must not abort a seat that still has a usable GPU.
    let boot = match udev::primary_gpu(seat) {
        Ok(boot) => boot,
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: primary GPU lookup failed ({error}); probing every seat GPU"
            );
            None
        }
    };
    let all = match udev::all_gpus(seat) {
        Ok(all) => all,
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: seat GPU enumeration failed ({error}); using the primary GPU only"
            );
            Vec::new()
        }
    };
    let paths = merge_gpu_paths(boot.clone(), all);
    if paths.is_empty() {
        return Err("no DRM device on seat".into());
    }

    let mut opened: Vec<(OpenedGpu, GpuProbe)> = Vec::new();
    let mut master_busy = false;
    for (index, path) in paths.iter().enumerate() {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let started = std::time::Instant::now();
        let attempts = acquire::retry(
            acquire::RetryPolicy::KWIN_LIKE,
            std::thread::sleep,
            |error| acquire::classify(error) == acquire::Failure::Transient,
            || open_gpu(session, path),
        );
        // One line per card: how long the acquire blocked the main loop, for the first-frame budget.
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: gpu {name} acquire elapsed_ms={} tries={}",
            started.elapsed().as_millis(),
            attempts.tries
        );
        if attempts.tries > 1 {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: gpu {name} acquire tries={} detail=transient_ebusy_eacces_retry",
                attempts.tries
            );
        }
        match attempts.result {
            Ok(gpu) => {
                let probe = probe_gpu(&gpu.device);
                // Only the boot GPU short-circuits, and only once a panel is in hand: on any other
                // card the rest of the seat is still worth looking at, because a panel is what is
                // being looked for.
                let boot_gpu = index == 0 && boot.is_some();
                opened.push((gpu, probe));
                if boot_gpu && probe.internal {
                    break;
                }
            }
            Err(error) => {
                master_busy |= is_drm_master_busy(error.as_ref());
                flamewm_api::diag_eprintln!("flamewm-wayland: gpu {name} skip: {error}");
            }
        }
    }

    // Every card was refused because another compositor (Plasma/kwin, GNOME) holds DRM master.
    // Retrying cannot succeed, so return the typed marker at once; `start_native` reports it.
    if opened.is_empty() && master_busy {
        return Err(crate::backend::DRM_MASTER_BUSY.into());
    }
    let probes: Vec<GpuProbe> = opened.iter().map(|(_, probe)| *probe).collect();
    let Some(chosen) = pick_gpu(&probes) else {
        release_discarded(session, opened);
        return Err("no DRM device on seat".into());
    };
    let detail = if probes[chosen].internal {
        "detail=panel"
    } else if probes[chosen].connected {
        "detail=connected"
    } else {
        "detail=none-connected"
    };
    let (gpu, _) = opened.swap_remove(chosen);
    // The cards that did not win are closed and then given back to logind, so a later
    // `TakeDevice` for them is not refused as "already taken".
    release_discarded(session, opened);
    Ok((gpu, detail.to_owned()))
}

/// Closes the cards that were opened but will not be driven, then gives each one back to logind.
///
/// The descriptors drop first: logind takes a device back only once this process no longer holds it
/// open. A failed `ReleaseDevice` is logged and not fatal; the seat keeps working without that card.
fn release_discarded(session: &LogindSession, discarded: Vec<(OpenedGpu, GpuProbe)>) {
    let released: Vec<(String, u64)> = discarded
        .iter()
        .map(|(gpu, _)| (gpu.name.clone(), gpu.dev))
        .collect();
    drop(discarded);
    for (name, dev) in released {
        release_taken(session, dev, &name);
    }
}

/// Gives one taken device back to logind and reports a failure, without propagating it.
fn release_taken(session: &LogindSession, dev: u64, name: &str) {
    if let Err(error) = session.release_device(dev) {
        flamewm_api::diag_eprintln!("flamewm-wayland: gpu {name} ReleaseDevice failed: {error}");
    }
}

#[cfg(test)]
mod driver_quirk_tests {
    use super::{DriverQuirks, driver_quirks};

    /// Virtual GPUs are recognised by driver name; physical drivers get no quirks.
    #[test]
    fn virtual_drivers_are_classified_and_physical_ones_are_not() {
        assert_eq!(
            driver_quirks("vmwgfx"),
            DriverQuirks {
                virtual_gpu: true,
                skip_buffer_wait: true,
            }
        );
        assert_eq!(
            driver_quirks("virtio_gpu"),
            DriverQuirks {
                virtual_gpu: true,
                skip_buffer_wait: false,
            }
        );
        for physical in ["i915", "amdgpu", "nvidia-drm", "xe", "simpledrm", ""] {
            assert_eq!(
                driver_quirks(physical),
                DriverQuirks::default(),
                "{physical}"
            );
        }
    }
}

/// The probe order: the boot GPU first, then every other seat GPU once. Pure, so the degrade rules are
/// tested without udev.
pub(super) fn merge_gpu_paths(boot: Option<PathBuf>, all: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = boot.into_iter().collect();
    for path in all {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

/// True when a DRM open failed because the device is already mastered elsewhere (`EBUSY`, errno
/// 16). Matched on the rendered text: smithay wraps the io error, and the text carries `os error 16`.
pub(crate) fn is_drm_master_busy(error: &dyn Error) -> bool {
    let text = error.to_string().to_ascii_lowercase();
    text.contains("os error 16") || text.contains("device or resource busy")
}

/// Takes one DRM device from the session and opens it.
fn open_gpu(session: &LogindSession, path: &Path) -> Result<OpenedGpu, Box<dyn Error>> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let dev = std::fs::metadata(path)?.rdev();
    let mut logind = session.clone();
    let fd = logind.open(
        path,
        OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
    )?;
    let fd = DrmDeviceFd::new(DeviceFd::from(fd));
    let driver = fd
        .get_driver()
        .map(|driver| driver.name().to_string_lossy().into_owned())
        .unwrap_or_default();
    let quirks = driver_quirks(&driver);
    if quirks.virtual_gpu {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: gpu {name} driver={driver} detail=virtual_gpu skip_buffer_wait={}",
            quirks.skip_buffer_wait
        );
    }
    let (device, notifier) = match DrmDevice::new(fd.clone(), true) {
        Ok(built) => built,
        Err(error) => {
            // The device is taken but unusable: close it, then give it back. Without the release a
            // retry asks `TakeDevice` again and logind answers "Device already taken".
            drop(fd);
            release_taken(session, dev, &name);
            return Err(error.into());
        }
    };
    Ok(OpenedGpu {
        name,
        dev,
        device,
        fd,
        notifier,
    })
}

/// What one card can drive, without setting anything up: internal (panel) connectors and all
/// connected connectors.
fn probe_gpu(device: &DrmDevice) -> GpuProbe {
    let Ok(resources) = device.resource_handles() else {
        return GpuProbe::default();
    };
    let mut probe = GpuProbe::default();
    for conn in resources.connectors() {
        let Ok(info) = device.get_connector(*conn, false) else {
            continue;
        };
        if info.state() != connector::State::Connected {
            continue;
        }
        probe.connected = true;
        if matches!(
            info.interface(),
            connector::Interface::LVDS
                | connector::Interface::EmbeddedDisplayPort
                | connector::Interface::DSI
                | connector::Interface::DPI
        ) {
            probe.internal = true;
        }
    }
    probe
}

/// `fstat` of a descriptor logind handed over, as the `dev_t` to compare with the primary GPU.
pub(super) fn device_rdev(fd: &OwnedFd) -> std::io::Result<u64> {
    let probe = fd.try_clone()?;
    Ok(std::fs::File::from(probe).metadata()?.rdev())
}

#[cfg(test)]
mod tests {
    use super::merge_gpu_paths;
    use std::path::PathBuf;

    #[test]
    fn boot_gpu_leads_and_is_not_probed_twice() {
        let boot = PathBuf::from("/dev/dri/card1");
        let all = vec![
            PathBuf::from("/dev/dri/card0"),
            PathBuf::from("/dev/dri/card1"),
        ];
        assert_eq!(
            merge_gpu_paths(Some(boot.clone()), all),
            vec![boot, PathBuf::from("/dev/dri/card0")]
        );
    }

    /// The degrade path: udev could not enumerate the seat, so the boot GPU alone still drives the
    /// panel instead of the whole startup failing.
    #[test]
    fn failed_enumeration_keeps_the_boot_gpu() {
        let boot = PathBuf::from("/dev/dri/card0");
        assert_eq!(merge_gpu_paths(Some(boot.clone()), Vec::new()), vec![boot]);
    }

    /// Both lookups empty is the only way to end with no candidate, and the caller reports it.
    #[test]
    fn no_lookup_result_means_no_candidate() {
        assert_eq!(merge_gpu_paths(None, Vec::new()), Vec::<PathBuf>::new());
    }

    #[test]
    fn enumeration_without_boot_gpu_keeps_seat_order() {
        let all = vec![
            PathBuf::from("/dev/dri/card2"),
            PathBuf::from("/dev/dri/card0"),
        ];
        assert_eq!(merge_gpu_paths(None, all.clone()), all);
    }
}

#[cfg(test)]
mod gpu_selection_tests {
    use super::{
        GpuCaps, RenderGpuSelection, choose_render_gpu, fallback_selection, revalidate_selection,
    };

    fn cap(dev_id: u64, render_node: bool, scanout: bool, software: bool) -> GpuCaps {
        GpuCaps {
            dev_id,
            render_node,
            scanout,
            software,
            internal_panel: false,
            integrated: false,
        }
    }

    /// Hybrid fixture where the 0.2.44 proxy (`internal_panel`) and the sysfs iGPU bit disagree:
    /// card 10 is an iGPU driving only an external monitor, card 20 is a dGPU driving the laptop panel.
    /// Flag off must feed the old proxy into the tie-break; flag on must feed the sysfs bit.
    #[test]
    fn flag_off_tie_break_uses_the_044_panel_proxy_on_a_hybrid_fixture() {
        let caps = [
            GpuCaps {
                dev_id: 10,
                render_node: true,
                scanout: true,
                software: false,
                internal_panel: false,
                integrated: true,
            },
            GpuCaps {
                dev_id: 20,
                render_node: true,
                scanout: false,
                software: false,
                internal_panel: true,
                integrated: false,
            },
        ];
        let off = super::gpu_facts(&caps, false);
        let on = super::gpu_facts(&caps, true);
        assert_eq!(
            off.iter().map(|g| g.integrated).collect::<Vec<_>>(),
            [false, true]
        );
        assert_eq!(
            on.iter().map(|g| g.integrated).collect::<Vec<_>>(),
            [true, false]
        );
        // Flag-off key (Reverse(scanout), integrated, dev_id) over the 0.2.44 proxy: card 10 has the
        // output and wins on scanout_outputs, so the tie-break order itself is unchanged.
        let pick = off
            .iter()
            .min_by_key(|g| (std::cmp::Reverse(g.scanout_outputs), g.integrated, g.dev_id))
            .map(|g| g.dev_id);
        assert_eq!(pick, Some(10));
    }

    /// The unchanged fast path: a capable output card renders for itself, even when another card is
    /// present. No copy and no `MultiRenderer` is introduced merely because a second GPU exists.
    #[test]
    fn a_render_capable_output_gpu_stays_local() {
        let caps = [cap(10, true, true, false), cap(20, true, false, false)];
        assert_eq!(
            choose_render_gpu(&caps, 10, None),
            Some(RenderGpuSelection::Local { output: 10 })
        );
    }

    /// A display-only card plus a dedicated render node is the PRIME case: render offload is chosen
    /// and the output identity is still the scanout card.
    #[test]
    fn a_display_only_output_offloads_to_a_render_node() {
        let caps = [cap(10, false, true, false), cap(20, true, false, false)];
        assert_eq!(
            choose_render_gpu(&caps, 10, None),
            Some(RenderGpuSelection::Offload {
                render: 20,
                output: 10,
            })
        );
    }

    /// The explicit override wins only when it names a distinct, capable, non-software card.
    /// An override of the output card, or of a software card, stays local.
    #[test]
    fn explicit_override_is_honoured_only_when_capable() {
        let caps = [cap(10, true, true, false), cap(20, true, false, true)];
        assert_eq!(
            choose_render_gpu(&caps, 10, Some(20)),
            Some(RenderGpuSelection::Local { output: 10 })
        );
        let caps = [cap(10, true, true, false), cap(20, true, false, false)];
        assert_eq!(
            choose_render_gpu(&caps, 10, Some(20)),
            Some(RenderGpuSelection::Offload {
                render: 20,
                output: 10,
            })
        );
    }

    /// No scanout card means no selection at all; the caller keeps its existing "no connector"
    /// failure instead of rendering into nothing.
    #[test]
    fn a_missing_output_card_has_no_selection() {
        assert_eq!(choose_render_gpu(&[], 10, Some(20)), None);
        assert_eq!(
            choose_render_gpu(&[cap(10, true, false, false)], 10, None),
            None
        );
    }

    /// Failed offload always lands on the display card, including when the local card cannot render
    /// on its own; the existing error path still decides whether that can present.
    #[test]
    fn a_failed_offload_falls_back_to_the_display_card() {
        let offload = RenderGpuSelection::Offload {
            render: 20,
            output: 10,
        };
        assert_eq!(
            fallback_selection(offload),
            RenderGpuSelection::Local { output: 10 }
        );
        assert_eq!(
            fallback_selection(RenderGpuSelection::Local { output: 10 }),
            RenderGpuSelection::Local { output: 10 }
        );
    }

    /// Hotplug/resume revalidation drops a vanished or now-software render card, keeps a live
    /// offload, and refuses a selection whose output card disappeared.
    #[test]
    fn revalidation_drops_vanished_gpus_but_keeps_a_live_offload() {
        let offload = RenderGpuSelection::Offload {
            render: 20,
            output: 10,
        };
        let caps = [cap(10, false, true, false), cap(20, true, false, false)];
        assert_eq!(revalidate_selection(offload, &caps), Some(offload));
        assert_eq!(
            revalidate_selection(offload, &caps[..1]),
            Some(RenderGpuSelection::Local { output: 10 })
        );
        assert_eq!(revalidate_selection(offload, &[]), None);
    }
}

#[cfg(test)]
mod igpu_probe_tests {
    use super::{dev_major_minor, parse_igpu_hint};

    const DISPLAY: Option<&str> = Some("0x030000");
    const GIB: u64 = 1 << 30;

    #[test]
    fn intel_on_bus_zero_is_integrated() {
        assert!(parse_igpu_hint(
            Some("1"),
            DISPLAY,
            Some("0x8086"),
            Some("0000:00:02.0"),
            None
        ));
    }

    #[test]
    fn intel_behind_a_bridge_is_discrete() {
        assert!(!parse_igpu_hint(
            Some("0"),
            DISPLAY,
            Some("0x8086"),
            Some("0000:03:00.0"),
            None
        ));
    }

    #[test]
    fn amd_apu_with_small_carveout_is_integrated() {
        assert!(parse_igpu_hint(
            Some("1"),
            DISPLAY,
            Some("0x1002"),
            Some("0000:00:08.1"),
            Some(512 << 20)
        ));
    }

    #[test]
    fn amd_on_bus_zero_with_large_vram_is_discrete() {
        assert!(!parse_igpu_hint(
            Some("1"),
            DISPLAY,
            Some("0x1002"),
            Some("0000:00:01.0"),
            Some(16 * GIB)
        ));
    }

    #[test]
    fn amd_without_vram_fact_is_discrete_safe() {
        assert!(!parse_igpu_hint(
            Some("1"),
            DISPLAY,
            Some("0x1002"),
            Some("0000:00:08.1"),
            None
        ));
    }

    #[test]
    fn nvidia_and_non_display_classes_are_never_integrated() {
        assert!(!parse_igpu_hint(
            Some("1"),
            DISPLAY,
            Some("0x10de"),
            Some("0000:00:02.0"),
            None
        ));
        assert!(!parse_igpu_hint(
            None,
            Some("0x040300"),
            Some("0x8086"),
            Some("0000:00:02.0"),
            None
        ));
    }

    #[test]
    fn missing_or_garbled_facts_are_discrete_safe() {
        assert!(!parse_igpu_hint(None, None, None, None, None));
        assert!(!parse_igpu_hint(
            None,
            DISPLAY,
            Some("0x8086"),
            Some("not-a-pci-addr"),
            None
        ));
    }

    #[test]
    fn dev_t_decodes_to_major_and_minor() {
        // makedev(226, 128) and makedev(8, 16) in the glibc layout.
        assert_eq!(dev_major_minor(0xE280), (226, 128));
        assert_eq!(dev_major_minor(0x0810), (8, 16));
    }
}

#[cfg(all(test, feature = "multi-gpu"))]
mod pool_tests {
    use super::{GpuCaps, RenderGpuSelection, has_pool_candidates, pool_event_affects};
    use crate::drm::hotplug::UdevKind;

    #[test]
    fn a_pool_needs_two_hardware_render_nodes_and_a_live_offload() {
        let offload = RenderGpuSelection::Offload {
            render: 20,
            output: 10,
        };
        let caps = [
            GpuCaps {
                dev_id: 10,
                scanout: true,
                render_node: true,
                software: false,
                internal_panel: true,
                integrated: false,
            },
            GpuCaps {
                dev_id: 20,
                scanout: false,
                render_node: true,
                software: false,
                internal_panel: false,
                integrated: false,
            },
        ];
        assert!(has_pool_candidates(&caps, offload));
        assert!(!has_pool_candidates(
            &caps,
            RenderGpuSelection::Local { output: 10 }
        ));
        assert!(
            !has_pool_candidates(&caps[..1], offload),
            "one node is the single-GPU path"
        );
        let software = [
            caps[0],
            GpuCaps {
                software: true,
                ..caps[1]
            },
        ];
        assert!(!has_pool_candidates(&software, offload));
    }

    #[test]
    fn only_render_card_events_invalidate_the_pool() {
        assert!(pool_event_affects(UdevKind::Added, false, true));
        assert!(pool_event_affects(UdevKind::Removed, false, true));
        assert!(pool_event_affects(UdevKind::Changed, false, true));
        assert!(!pool_event_affects(UdevKind::Changed, false, false));
        assert!(
            !pool_event_affects(UdevKind::Added, true, true),
            "output uses rescan"
        );
    }
}

#[cfg(test)]
mod render_decision_tests {
    use super::gpu_select::CopyPath;
    use super::gpu_select::{ApiNote, ApiPreference, Failure, PlanReason, RenderApi};
    use super::{GpuCaps, RenderDecision, RenderGpuSelection, startup_decision};

    fn cap(dev_id: u64, render_node: bool, scanout: bool, software: bool) -> GpuCaps {
        GpuCaps {
            dev_id,
            render_node,
            scanout,
            software,
            internal_panel: false,
            integrated: false,
        }
    }

    /// Display-only output on card 10 with a dedicated render card 20: the PRIME shape.
    fn prime_caps() -> [GpuCaps; 2] {
        [cap(10, false, true, false), cap(20, true, false, false)]
    }

    fn decide(caps: &[GpuCaps], preferred: Option<u64>, api: ApiPreference) -> RenderDecision {
        startup_decision(caps, 10, preferred, api).expect("output card scans out")
    }

    /// An API the build does not compile is never chosen; the automatic order lands on GLES and
    /// says so, so the log shows why the forced value was ignored.
    #[test]
    fn forced_vulkan_without_a_vulkan_build_uses_gles_and_says_so() {
        let caps = [cap(10, true, true, false)];
        let decision = decide(&caps, None, ApiPreference::Force(RenderApi::Vulkan));
        assert_eq!(decision.plan.api, RenderApi::Gles);
        assert_eq!(decision.plan.note, ApiNote::ForcedUnavailable);
        assert_eq!(
            decision.selection(10),
            RenderGpuSelection::Local { output: 10 }
        );
    }

    /// The PRIME shape routes the frame through the render card, and the output card receives it
    /// by CPU upload because it cannot import a DMA-BUF without a render node.
    #[test]
    fn display_only_output_gets_a_cpu_upload_route_from_the_render_card() {
        let decision = decide(&prime_caps(), None, ApiPreference::Auto);
        assert_eq!(
            decision.selection(10),
            RenderGpuSelection::Offload {
                render: 20,
                output: 10,
            }
        );
        assert_eq!(decision.plan.routes[0].copy, CopyPath::CpuUpload);
        assert!(decision.plan.needs_copy());
        assert_eq!(decision.plan.cpu_copies(), 1);
    }

    /// Two render-capable cards with an explicit override: the frame goes through a DMA-BUF.
    #[test]
    fn capable_output_with_an_override_routes_by_dmabuf() {
        let caps = [cap(10, true, true, false), cap(20, true, false, false)];
        let decision = decide(&caps, Some(20), ApiPreference::Auto);
        assert_eq!(decision.plan.reason, PlanReason::Override);
        assert_eq!(decision.plan.routes[0].copy, CopyPath::DmaBuf);
        assert_eq!(decision.plan.cpu_copies(), 0);
    }

    /// A failed render card leaves no capable path for a display-only output, so the ladder is
    /// exhausted: the error is reported and the last plan is kept for the log.
    #[test]
    fn a_failed_render_card_with_no_other_path_is_exhausted_and_keeps_the_plan() {
        let mut decision = decide(&prime_caps(), None, ApiPreference::Auto);
        let before = decision.plan.clone();
        let result = decision.recover(Failure::Card(20));
        assert!(result.is_err());
        assert_eq!(decision.plan, before);
    }

    /// With no capable card at all the output card keeps the legacy GLES attempt, reason
    /// `OutputOnly`, and no copy is planned.
    #[test]
    fn no_capable_card_keeps_the_output_card_as_the_legacy_attempt() {
        let caps = [cap(10, false, true, false)];
        let decision = decide(&caps, None, ApiPreference::Auto);
        assert_eq!(decision.plan.reason, PlanReason::OutputOnly);
        assert_eq!(decision.plan.render, 10);
        assert_eq!(decision.plan.api, RenderApi::Gles);
        assert!(!decision.plan.needs_copy());
        assert_eq!(
            decision.selection(10),
            RenderGpuSelection::Local { output: 10 }
        );
    }

    /// A software rasterizer is never a render target, even when it is the only other card.
    #[test]
    fn software_card_is_never_planned_as_a_render_target() {
        let caps = [cap(10, false, true, false), cap(20, true, false, true)];
        let decision = decide(&caps, Some(20), ApiPreference::Auto);
        assert_eq!(decision.plan.render, 10);
        assert_eq!(decision.plan.reason, PlanReason::OutputOnly);
    }

    /// The log line names the card, the API, the reason and the copy count in one line.
    #[test]
    fn log_line_records_the_decision_once_in_one_line() {
        let decision = decide(&prime_caps(), None, ApiPreference::Auto);
        let line = decision.log_line();
        assert!(line.starts_with("flamewm-wayland: render_plan render=20 api=Gles"));
        assert!(line.contains("needs_copy=true cpu_copies=1"));
        assert!(!line.contains('\n'));
    }
}
