use super::*;

/// Reports one connector that was left out, as `stage=outputs status=skip detail=<connector> <why>`.
///
/// A connector that cannot be set up never aborts the session: it is skipped here and the remaining
/// connectors still come up.
pub(super) fn skip_connector(device: &DrmDevice, conn: connector::Handle, reason: &str) {
    let name = match device.get_connector(conn, false) {
        Ok(info) => format!("{}-{}", info.interface().as_str(), info.interface_id()),
        Err(_) => "unknown".to_owned(),
    };
    stage_line(
        Stage::Outputs,
        StageStatus::Skip,
        &format!("{name} {reason}"),
    );
}

/// Adds connectors that became connected and drops outputs whose connector went away.
///
/// Returns an error only for a device-level failure (the connector list cannot be read at all). A
/// single connector that fails to come up is logged with `status=skip` and skipped; startup decides
/// with `state::scan_failed` whether nothing at all came up.
pub(super) fn scan_connectors(d: &mut Drm, state: &mut State) -> Result<(), Box<dyn Error>> {
    let resources = d.device.resource_handles()?;

    let mut index = 0;
    while index < d.surfaces.len() {
        let connector = d.surfaces[index].connector;
        let connected = d
            .device
            .get_connector(connector, false)
            .is_ok_and(|info| info.state() == connector::State::Connected);
        if connected {
            index += 1;
            continue;
        }
        let gone = d.surfaces.remove(index);
        sync_pointer_layout(d, state);
        // A wl_output removed mid-lock takes its lock surface and cover entry with it.
        state.forget_lock_output(&gone.output.name());
        if let Some(global) = gone.global {
            state.display.remove_global::<State>(global);
        }
        eprintln!(
            "flamewm-wayland: output {} disconnected",
            gone.output.name()
        );
    }

    // Pass 1 reads each new connector and picks its mode; pass 2 gives all of them their CRTCs at once.
    let mut pending: Vec<PendingConnector> = Vec::new();
    for conn in resources.connectors().to_vec() {
        if d.surfaces.iter().any(|out| out.connector == conn) {
            continue;
        }
        // A forced probe reads EDID and can stall for seconds on a flaky external connector, which
        // delays the panel behind it. The cached state is enough unless it reports a connected
        // connector with no modes.
        let mut info = match d.device.get_connector(conn, false) {
            Ok(info) => info,
            Err(error) => {
                skip_connector(&d.device, conn, &format!("read {error}"));
                continue;
            }
        };
        if info.state() == connector::State::Connected && info.modes().is_empty() {
            match d.device.get_connector(conn, true) {
                Ok(forced) => info = forced,
                Err(error) => {
                    skip_connector(&d.device, conn, &format!("read {error}"));
                    continue;
                }
            }
        }
        if info.state() != connector::State::Connected {
            continue;
        }
        // Preferred resolution at its highest refresh rate; see `output_layout::select_mode`.
        let candidates: Vec<ModeCandidate> = info
            .modes()
            .iter()
            .map(|mode| ModeCandidate {
                width: i32::from(mode.size().0),
                height: i32::from(mode.size().1),
                refresh_mhz: i32::try_from(mode.vrefresh()).unwrap_or(60) * 1000,
                preferred: mode.mode_type().contains(ModeTypeFlags::PREFERRED),
            })
            .collect();
        let Some(mode) = select_mode(&candidates).map(|index| info.modes()[index]) else {
            skip_connector(&d.device, conn, "no-mode");
            continue;
        };
        pending.push(PendingConnector { conn, info, mode });
    }

    // Pass 2 (P5): one CRTC per connector, chosen over the whole batch, so a connector that shares its
    // only CRTC with an earlier one does not leave a later one with nothing.
    let used: Vec<crtc::Handle> = d.surfaces.iter().map(|out| out.crtc).collect();
    let options: Vec<Vec<crtc::Handle>> = pending
        .iter()
        .map(|item| crtc_options(&d.device, &resources, &item.info))
        .collect();
    let assigned = assign_crtcs(&options, &used);
    for (PendingConnector { conn, info, mode }, crtc) in pending.into_iter().zip(assigned) {
        let Some(crtc) = crtc else {
            skip_connector(&d.device, conn, "no-crtc");
            continue;
        };
        // Two attempts, like anvil: a KMS state left behind by whoever owned this connector before
        // us is the usual reason a surface cannot be created, and one `DrmDevice::reset_state`
        // clears it. A connector that still fails is skipped, never fatal.
        let mut attempt = 0;
        loop {
            match build_output(d, state, conn, crtc, mode, &info) {
                Ok(out) => {
                    eprintln!(
                        "flamewm-wayland: output {} {}x{}",
                        out.output.name(),
                        i32::from(mode.size().0),
                        i32::from(mode.size().1)
                    );
                    // An output connected while the session is locked starts uncovered until its
                    // own lock surface arrives (`LockCover::output_added`).
                    if state.session_locked {
                        state.lock_cover.output_added(&out.output.name());
                    }
                    d.surfaces.push(out);
                    sync_pointer_layout(d, state);
                    break;
                }
                Err(error) => {
                    if attempt > 0 {
                        skip_connector(&d.device, conn, &format!("setup {error}"));
                        break;
                    }
                    attempt += 1;
                    eprintln!("flamewm-wayland: output setup retry detail={error}");
                    if let Err(error) = d.device.reset_state() {
                        skip_connector(&d.device, conn, &format!("reset {error}"));
                        break;
                    }
                    // A device reset disables every connector and plane, so the outputs that are
                    // already up have to be painted again in full.
                    for out in &mut d.surfaces {
                        out.frames.wake();
                        if let Err(error) = out.compositor.reset_state() {
                            eprintln!(
                                "flamewm-wayland: reset failed on {}: {error}",
                                out.output.name()
                            );
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// True when the DRM driver identifies as NVIDIA; anvil disables overlay planes for that driver
/// because using them breaks the atomic commit and the first frame never reaches the panel.
pub(super) fn is_nvidia(device: &DrmDevice) -> bool {
    device.get_driver().is_ok_and(|driver| {
        let name = driver.name().to_string_lossy().to_lowercase();
        let description = driver.description().to_string_lossy().to_lowercase();
        name.contains("nvidia") || description.contains("nvidia")
    })
}

/// A connector that passed its checks and waits for a CRTC in [`scan_connectors`].
struct PendingConnector {
    conn: connector::Handle,
    info: connector::Info,
    mode: DrmMode,
}

/// Every CRTC this connector's encoders can drive, in preference order: each encoder's current CRTC,
/// then its possible CRTCs. Duplicates are dropped, the first occurrence keeps its place.
pub(super) fn crtc_options(
    device: &DrmDevice,
    resources: &ResourceHandles,
    info: &connector::Info,
) -> Vec<crtc::Handle> {
    let mut options: Vec<crtc::Handle> = Vec::new();
    for encoder in info.encoders() {
        let Ok(encoder) = device.get_encoder(*encoder) else {
            continue;
        };
        let mut candidates: Vec<crtc::Handle> = encoder.crtc().into_iter().collect();
        candidates.extend(resources.filter_crtcs(encoder.possible_crtcs()));
        for crtc in candidates {
            if !options.contains(&crtc) {
                options.push(crtc);
            }
        }
    }
    options
}

/// Search steps [`assign_crtcs`] may take before it returns the best assignment found so far.
pub(super) const CRTC_SEARCH_STEPS: u32 = 4096;

/// Gives each connector one CRTC from its options, never reusing a CRTC in `used` or one already
/// given out. Connectors are tried in order and each one's options in preference order, so the first
/// complete assignment found is the greedy one whenever greedy works. When it does not, the search
/// backtracks. If no assignment covers every connector, the one that gives the most connectors a CRTC
/// wins, and the rest are `None`. The search is bounded by [`CRTC_SEARCH_STEPS`].
pub(super) fn assign_crtcs<T: Copy + PartialEq>(options: &[Vec<T>], used: &[T]) -> Vec<Option<T>> {
    let mut search = CrtcSearch {
        options,
        taken: used.to_vec(),
        current: vec![None; options.len()],
        best: vec![None; options.len()],
        best_count: 0,
        steps_left: CRTC_SEARCH_STEPS,
    };
    search.descend(0, 0);
    search.best
}

struct CrtcSearch<'a, T> {
    options: &'a [Vec<T>],
    taken: Vec<T>,
    current: Vec<Option<T>>,
    best: Vec<Option<T>>,
    best_count: usize,
    steps_left: u32,
}

impl<T: Copy + PartialEq> CrtcSearch<'_, T> {
    /// Explores connectors from `index` on, with `assigned` of them already given a CRTC. Returns true
    /// when the search must stop: every connector has one, or the step budget is spent.
    fn descend(&mut self, index: usize, assigned: usize) -> bool {
        if self.steps_left == 0 {
            return true;
        }
        self.steps_left -= 1;
        if assigned > self.best_count {
            self.best_count = assigned;
            self.best.clone_from(&self.current);
        }
        let total = self.options.len();
        if self.best_count == total {
            return true;
        }
        if index == total || assigned + (total - index) <= self.best_count {
            return false;
        }
        let options = self.options;
        for option in &options[index] {
            if self.taken.contains(option) {
                continue;
            }
            self.taken.push(*option);
            self.current[index] = Some(*option);
            let done = self.descend(index + 1, assigned + 1);
            self.current[index] = None;
            self.taken.pop();
            if done {
                return true;
            }
        }
        // This connector goes without a CRTC; the others may still all get one.
        self.descend(index + 1, assigned)
    }
}

/// Creates the scanout surface, the wayland `Output` (or the shared primary one) and the
/// `DrmCompositor` for one connector.
pub(super) fn build_output(
    d: &mut Drm,
    state: &mut State,
    conn: connector::Handle,
    crtc: crtc::Handle,
    mode: DrmMode,
    info: &connector::Info,
) -> Result<OutputSurface, Box<dyn Error>> {
    eprintln!("flamewm-wayland: init phase=create_surface");
    let surface = d.device.create_surface(crtc, mode, &[conn])?;
    let drm_mode = mode;
    let (width, height) = mode.size();
    let mode = Mode {
        size: (i32::from(width), i32::from(height)).into(),
        refresh: i32::try_from(mode.vrefresh()).unwrap_or(60) * 1000,
    };
    // Each output reads its own saved scale, keyed by its index; the mode stays physical, layout logical.
    let percent = crate::control::output_scale_percent(d.surfaces.len());
    let output_scale = crate::presentation_scale::output_scale(percent);
    // The first output is `State::output`, which already has a global; later ones get their own.
    let (output, global) = if d.surfaces.iter().any(|out| out.global.is_none()) {
        let name = crate::backend::drm_output_name(info.interface().as_str(), info.interface_id());
        let size_mm = info
            .size()
            .map(|(w, h)| Size::from((w as i32, h as i32)))
            .unwrap_or_default();
        let output = Output::new(
            name,
            PhysicalProperties {
                size: size_mm,
                subpixel: Subpixel::Unknown,
                make: "FlameWM".to_owned(),
                model: "DRM".to_owned(),
            },
        );
        // Placed at the end of the row of outputs already added, as `output_layout::arrange_row`
        // does, so a second connector no longer overlaps the first at (0, 0).
        let placed: Vec<(i32, i32)> = d
            .surfaces
            .iter()
            .filter_map(|out| {
                let m = out.output.current_mode()?;
                let scale = (out.output.current_scale().fractional_scale() * 100.0).round() as u16;
                Some(crate::output_layout::logical_size(
                    (m.size.w, m.size.h),
                    scale,
                ))
            })
            .collect();
        let logical = crate::output_layout::logical_size((mode.size.w, mode.size.h), percent);
        let origin = crate::output_layout::origin_after(&placed, logical);
        output.change_current_state(
            Some(mode),
            Some(Transform::Normal),
            Some(output_scale),
            Some(origin.into()),
        );
        output.set_preferred(mode);
        let global = output.create_global::<State>(&state.display);
        (output, Some(global))
    } else {
        state.rename_primary_output(
            &crate::backend::drm_output_name(info.interface().as_str(), info.interface_id()),
            "DRM",
            info.size().map_or((0, 0), |(w, h)| (w as i32, h as i32)),
        );
        let before = presentation_scale::scale_snapshot(state);
        state.output.change_current_state(
            Some(mode),
            Some(Transform::Normal),
            Some(output_scale),
            Some((0, 0).into()),
        );
        state.output.set_preferred(mode);
        let (w, h) = presentation_scale::logical_output_size((mode.size.w, mode.size.h), percent);
        state.output_size = Size::from((w, h));
        presentation_scale::notify_scale_change(state, &before);
        (state.output.clone(), None)
    };
    // Anvil disables overlay planes on NVIDIA: using them there breaks the atomic commit and the
    // first frame never reaches the panel. Dropping them costs one extra composition, not correctness.
    let nvidia = is_nvidia(&d.device);
    eprintln!("flamewm-wayland: init phase=compositor");
    // One format per `DrmCompositor::new`, so each failure is visible and its resources are gone before
    // the next format. The first surface is reused for the first format, so a format that works first
    // costs nothing extra; later formats get a fresh surface.
    let order = scanout_format_order(
        surface
            .plane_info()
            .formats
            .iter()
            .any(|format| format.code == Fourcc::Argb8888),
    );
    let mut first_surface = Some(surface);
    let picked = first_working(
        &order,
        |format| -> Result<_, String> {
            let surface = match first_surface.take() {
                Some(surface) => surface,
                None => d
                    .device
                    .create_surface(crtc, drm_mode, &[conn])
                    .map_err(|error| error.to_string())?,
            };
            let mut planes = surface.planes().clone();
            if nvidia {
                planes.overlay.clear();
            }
            let allocator = GbmAllocator::new(
                d.gbm.clone(),
                GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
            );
            let exporter = GbmFramebufferExporter::new(d.gbm.clone(), None);
            DrmCompositor::new(
                &output,
                surface,
                Some(planes),
                allocator,
                exporter,
                [format],
                d.formats.iter().copied(),
                d.device.cursor_size(),
                Some(d.gbm.clone()),
            )
            .map_err(|error| error.to_string())
        },
        |format, reason| {
            eprintln!(
                "flamewm-wayland: init phase=compositor format={format:?} status=fail detail={reason}"
            );
        },
    );
    let (format, compositor) = match picked {
        Ok(found) => found,
        Err(failures) => {
            // The global belongs to an output that will never appear: withdraw it before the
            // caller retries, so a retry does not leave a second one behind.
            if let Some(global) = global {
                state.display.remove_global::<State>(global);
            }
            let detail = failures
                .iter()
                .map(|(format, reason)| format!("{format:?}: {reason}"))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(format!("no scanout format works on the primary plane ({detail})").into());
        }
    };
    eprintln!("flamewm-wayland: init phase=compositor format={format:?} status=ok");
    Ok(OutputSurface {
        connector: conn,
        crtc,
        output,
        global,
        compositor,
        // A connector that just appeared has never been painted.
        frames: OutputFrames {
            dirty: true,
            ..OutputFrames::default()
        },
    })
}

/// Drops every output surface and its compositor. The connectors go back to `State`, which keeps
/// the primary `Output` global alive. Each output's `wl_output` goes with its global, so its lock
/// surface and cover entry are forgotten too (the same rule as a connector that disconnects).
pub(super) fn drop_outputs(d: &mut Drm, state: &mut State) {
    for out in d.surfaces.drain(..) {
        state.forget_lock_output(&out.output.name());
        if let Some(global) = out.global {
            state.display.remove_global::<State>(global);
        }
    }
    sync_pointer_layout(d, state);
}

/// Rebuilds `State::pointer_layout` from the outputs the DRM backend drives: each logical rect at
/// its current origin. `on_motion` clamps the pointer to this union.
pub(super) fn sync_pointer_layout(d: &Drm, state: &mut State) {
    let before = presentation_scale::scale_snapshot(state);
    let handles: Vec<smithay::output::Output> =
        d.surfaces.iter().map(|out| out.output.clone()).collect();
    let primary = state.output.name();
    let gone: Vec<smithay::output::Output> = state
        .output_handles
        .iter()
        .filter(|old| {
            let name = old.name();
            name != primary && !handles.iter().any(|new| new.name() == name)
        })
        .cloned()
        .collect();
    state.output_handles = handles;
    for out in &gone {
        state.retire_output(out);
    }
    state.layout_outputs = d.surfaces.iter().map(|out| out.output.name()).collect();
    state.output_scales = d
        .surfaces
        .iter()
        .map(|out| {
            (
                out.output.name(),
                out.output.current_scale().fractional_scale(),
            )
        })
        .collect();
    state.pointer_layout = d
        .surfaces
        .iter()
        .filter_map(|out| {
            let mode = out.output.current_mode()?;
            let percent = (out.output.current_scale().fractional_scale() * 100.0).round() as u16;
            let (w, h) = crate::output_layout::logical_size((mode.size.w, mode.size.h), percent);
            let origin = out.output.current_location();
            Some(crate::model::Rect::new(origin.x, origin.y, w, h))
        })
        .collect();
    // An output that went away takes its surface entries with it; they fall back to the primary.
    let mut live = state.layout_outputs.clone();
    live.push(state.output.name());
    state.surface_outputs.retain_outputs(&live);
    // Toplevels on a removed output were dropped to the primary above; re-home them by rect so the
    // enter/leave they get matches the output they now sit on.
    state.refresh_window_outputs();
    presentation_scale::notify_scale_change(state, &before);
}

/// Scanout formats for the primary plane, in the order [`build_output`] tries them.
///
/// A plane that advertises `Argb8888` tries it first, so modern hardware keeps the path it always
/// took. A plane without it tries `Xrgb8888` first, which older drivers scan out, and fails over to
/// `Argb8888` as the second and last step. The ladder never grows past these two formats.
pub(super) fn scanout_format_order(plane_has_argb: bool) -> [Fourcc; 2] {
    if plane_has_argb {
        [Fourcc::Argb8888, Fourcc::Xrgb8888]
    } else {
        [Fourcc::Xrgb8888, Fourcc::Argb8888]
    }
}

/// Runs `attempt` on each candidate in order and returns the first success with its candidate.
///
/// Every failure is handed to `on_fail` with its reason, and then the next candidate is tried. The
/// attempt owns what it builds, so a failed attempt has already dropped its resources when it returns.
/// When all candidates fail, every failure comes back in order.
pub(super) fn first_working<F: Copy, T, E: std::fmt::Display>(
    candidates: &[F],
    mut attempt: impl FnMut(F) -> Result<T, E>,
    mut on_fail: impl FnMut(F, &str),
) -> Result<(F, T), Vec<(F, String)>> {
    let mut failures = Vec::new();
    for &candidate in candidates {
        match attempt(candidate) {
            Ok(value) => return Ok((candidate, value)),
            Err(error) => {
                let reason = error.to_string();
                on_fail(candidate, &reason);
                failures.push((candidate, reason));
            }
        }
    }
    Err(failures)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// P5: the greedy choice takes CRTC 1 for the first connector and leaves the second with nothing.
    /// The search gives the first connector its second option so both connectors get a CRTC.
    #[test]
    fn two_connectors_sharing_one_crtc_backtrack_to_a_full_assignment() {
        let options = vec![vec![1u32, 2], vec![1]];
        assert_eq!(assign_crtcs(&options, &[]), vec![Some(2), Some(1)]);
    }

    #[test]
    fn three_connectors_in_a_chain_all_get_distinct_crtcs() {
        let options = vec![vec![1u32, 2], vec![2, 3], vec![1, 3]];
        let assigned = assign_crtcs(&options, &[]);
        assert!(assigned.iter().all(Option::is_some), "{assigned:?}");
        let mut ids: Vec<u32> = assigned.iter().flatten().copied().collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 3, "{assigned:?}");
    }

    /// P5: when every connector can take the same CRTCs, the earlier option wins.
    #[test]
    fn preference_order_is_kept_when_greedy_already_works() {
        assert_eq!(
            assign_crtcs(&[vec![1u32, 2], vec![1, 2]], &[]),
            vec![Some(1), Some(2)]
        );
        assert_eq!(assign_crtcs(&[vec![2u32, 1]], &[]), vec![Some(2)]);
    }

    /// P5: a CRTC already driving an output is never handed out again.
    #[test]
    fn used_crtcs_are_excluded() {
        assert_eq!(assign_crtcs(&[vec![1u32, 2]], &[1]), vec![Some(2)]);
    }

    /// P5: no free CRTC leaves the connector without one, and nothing panics.
    #[test]
    fn no_free_crtc_gives_none() {
        assert_eq!(assign_crtcs(&[vec![1u32]], &[1]), vec![None]);
        assert_eq!(assign_crtcs(&[Vec::<u32>::new()], &[]), vec![None]);
    }

    /// P5: with more connectors than CRTCs, the most connectors that can get one do, and the rest
    /// are left out rather than the search failing.
    #[test]
    fn more_connectors_than_crtcs_gives_the_maximum() {
        let assigned = assign_crtcs(&[vec![1u32], vec![1], vec![1]], &[]);
        assert_eq!(assigned.iter().filter(|c| c.is_some()).count(), 1);
        assert_eq!(assigned.iter().filter(|c| c.is_none()).count(), 2);
    }

    /// P5: the search is bounded. 40 connectors over four CRTCs cannot all be covered, and the search
    /// returns the best assignment within its step budget.
    #[test]
    fn search_is_bounded_when_no_full_assignment_exists() {
        let options: Vec<Vec<u32>> = (0..40).map(|_| vec![1, 2, 3, 4]).collect();
        let assigned = assign_crtcs(&options, &[]);
        assert_eq!(assigned.len(), 40);
        assert_eq!(assigned.iter().filter(|c| c.is_some()).count(), 4);
    }

    #[test]
    fn empty_input_gives_empty_output() {
        assert!(assign_crtcs::<u32>(&[], &[]).is_empty());
    }

    /// P1: modern hardware (plane advertises Argb8888) keeps the original order.
    #[test]
    fn plane_with_argb_tries_argb_first() {
        assert_eq!(
            scanout_format_order(true),
            [Fourcc::Argb8888, Fourcc::Xrgb8888]
        );
    }

    /// P1: a plane without Argb8888 tries Xrgb8888 first, with Argb8888 as the fallback.
    #[test]
    fn plane_without_argb_tries_xrgb_first() {
        assert_eq!(
            scanout_format_order(false),
            [Fourcc::Xrgb8888, Fourcc::Argb8888]
        );
    }

    /// P1: the first working format wins, and later candidates are never touched.
    #[test]
    fn first_working_stops_at_the_first_success() {
        let calls = RefCell::new(Vec::new());
        let picked = first_working(
            &[Fourcc::Argb8888, Fourcc::Xrgb8888],
            |format| {
                calls.borrow_mut().push(format);
                Ok::<_, String>(7)
            },
            |_, _| panic!("no failure expected"),
        );
        assert_eq!(picked.expect("works"), (Fourcc::Argb8888, 7));
        assert_eq!(*calls.borrow(), vec![Fourcc::Argb8888]);
    }

    /// P1: a failing first format is logged as a stage detail and the second one wins.
    #[test]
    fn failing_format_is_logged_and_the_next_one_wins() {
        let logged = RefCell::new(Vec::new());
        let picked = first_working(
            &[Fourcc::Xrgb8888, Fourcc::Argb8888],
            |format| match format {
                Fourcc::Xrgb8888 => Err("plane rejects it".to_owned()),
                _ => Ok(3),
            },
            |format, reason| logged.borrow_mut().push((format, reason.to_owned())),
        );
        assert_eq!(picked.expect("second works"), (Fourcc::Argb8888, 3));
        assert_eq!(
            *logged.borrow(),
            vec![(Fourcc::Xrgb8888, "plane rejects it".to_owned())]
        );
    }

    /// P1: when every format fails, every failure comes back in candidate order, and each was logged.
    #[test]
    fn all_formats_failing_reports_each_reason_in_order() {
        let attempts = Cell::new(0);
        let logged = Cell::new(0);
        let picked: Result<(Fourcc, u32), _> = first_working(
            &[Fourcc::Xrgb8888, Fourcc::Argb8888],
            |_| {
                attempts.set(attempts.get() + 1);
                Err::<u32, _>(format!("reject {}", attempts.get()))
            },
            |_, _| logged.set(logged.get() + 1),
        );
        assert_eq!(attempts.get(), 2);
        assert_eq!(logged.get(), 2);
        assert_eq!(
            picked.expect_err("all fail"),
            vec![
                (Fourcc::Xrgb8888, "reject 1".to_owned()),
                (Fourcc::Argb8888, "reject 2".to_owned()),
            ]
        );
    }
}
