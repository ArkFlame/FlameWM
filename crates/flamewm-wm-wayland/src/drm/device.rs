//! Seat GPU selection, DRM device ownership and the descriptor helpers that go with it.

use super::*;

use crate::logind::LogindSession;

/// One seat GPU that opened, with the descriptor kept for GBM.
pub(super) struct OpenedGpu {
    pub(super) name: String,
    /// `dev_t` of the card: udev change and resume events are matched against it.
    pub(super) dev: u64,
    pub(super) device: DrmDevice,
    pub(super) fd: DrmDeviceFd,
    pub(super) notifier: DrmDeviceNotifier,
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
