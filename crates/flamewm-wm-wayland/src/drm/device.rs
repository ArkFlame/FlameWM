//! Seat GPU selection, DRM device ownership and the descriptor helpers that go with it.

use super::*;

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

/// Driver-specific behaviour the compositor must not ignore, from KWin's handling of virtual GPUs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DriverQuirks {
    /// A virtual GPU. KWin disables atomic KMS when the cursor-hotspot property is refused on a VM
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
    pub(crate) internal_panel: bool,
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
        });
    }
    caps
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
pub(crate) fn open_render_gpus(
    session: &LogindSession,
    seat: &str,
    output: u64,
    render: DrmNode,
) -> Result<Vec<(DrmNode, GbmDevice<DrmDeviceFd>, OpenedGpu)>, Box<dyn Error>> {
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
                eprintln!(
                    "flamewm-wayland: render gpu {} skip: {error}",
                    gpu_name(&path)
                );
                continue;
            }
        };
        match GbmDevice::new(gpu.fd.clone()) {
            Ok(gbm) => opened.push((node, gbm, gpu)),
            Err(error) => {
                eprintln!("flamewm-wayland: render gpu gbm failed: {error}");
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
    let output_caps = caps
        .iter()
        .find(|caps| caps.dev_id == output && caps.scanout)?;
    let capable = |dev_id: u64| {
        caps.iter()
            .any(|caps| caps.dev_id == dev_id && caps.render_node && !caps.software)
    };
    if let Some(render) = preferred
        && render != output
        && capable(render)
    {
        return Some(RenderGpuSelection::Offload { render, output });
    }
    if output_caps.render_node && !output_caps.software {
        return Some(RenderGpuSelection::Local { output });
    }
    caps.iter()
        .find(|caps| caps.dev_id != output && capable(caps.dev_id))
        .map(|caps| RenderGpuSelection::Offload {
            render: caps.dev_id,
            output,
        })
        .or(Some(RenderGpuSelection::Local { output }))
}

/// Recovery from a failed offload (renderer creation, import or copy): the display card keeps
/// presenting through the unchanged single-GPU path; no hotplug or resume state is consulted.
pub(crate) fn fallback_selection(selection: RenderGpuSelection) -> RenderGpuSelection {
    match selection {
        RenderGpuSelection::Local { output } => RenderGpuSelection::Local { output },
        RenderGpuSelection::Offload { output, .. } => RenderGpuSelection::Local { output },
    }
}

/// Revalidates a selection after a udev change or a session resume. A vanished render card drops
/// back to local; a vanished output card is reported as `None` so the existing scanout-failure
/// path remains the one that stops the session.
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
            eprintln!(
                "flamewm-wayland: primary GPU lookup failed ({error}); probing every seat GPU"
            );
            None
        }
    };
    let all = match udev::all_gpus(seat) {
        Ok(all) => all,
        Err(error) => {
            eprintln!(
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
        let attempts = acquire::retry(
            acquire::RetryPolicy::KWIN_LIKE,
            std::thread::sleep,
            |error: &Box<dyn Error>| {
                acquire::classify(error.as_ref()) == acquire::Failure::Transient
            },
            || open_gpu(session, path),
        );
        if attempts.tries > 1 {
            eprintln!(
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
                eprintln!("flamewm-wayland: gpu {name} skip: {error}");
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
        eprintln!("flamewm-wayland: gpu {name} ReleaseDevice failed: {error}");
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
        eprintln!(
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
        assert!(merge_gpu_paths(None, Vec::new()).is_empty());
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
        }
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
            },
            GpuCaps {
                dev_id: 20,
                scanout: false,
                render_node: true,
                software: false,
                internal_panel: false,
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
