use super::*;

pub(crate) fn open_request(
    runtime: &mut SurfaceRuntime,
    surfaces: &mut HelperSurfaces,
    snapshot: &mut QuickControlSnapshot,
    icons: &mut crate::projection::AudioIcons,
    request: &OpenRequest,
    close_elapsed: Duration,
) -> Result<(), OpenFailure> {
    let total_start = std::time::Instant::now();
    let _total = crate::runtime::shell_span("shell.quick.open.total").start();
    flamewm_debug::emit(POPUP_TRANSITION, Duration::from_millis(0), || {
        format!(
            "quick-control open kind={:?} anchor={:?} work_area={:?} panel_edge={:?}",
            request.kind, request.anchor, request.work_area, request.panel_edge,
        )
    });
    let ensure_start = std::time::Instant::now();
    let surface = surfaces
        .ensure(runtime, request.kind)
        .map_err(OpenFailure::refused)?;
    let ensure_elapsed = ensure_start.elapsed();
    // Lay the popup out at its output's scale before projection and measurement, as the parent
    // does for its own surfaces. Legacy OPEN frames carry no scale and keep 100%.
    let scale = crate::runtime::panel_ui_scale(request.scale_percent.unwrap_or(100));
    // Returns logical px per CSS px, the unit the fitted logical rect divides by below.
    let logical_per_css = runtime
        .apply_output_scale(surface, scale)
        .map_err(|error| OpenFailure::refused(format!("{error:?}")))?;
    let project_start = std::time::Instant::now();
    let _project = crate::runtime::shell_span("shell.quick.project").start();
    if request.kind == QuickControlKind::Bluetooth {
        snapshot.bluetooth_page = crate::projection::BluetoothPage::default();
        snapshot.bluetooth_forget_confirmation = None;
    }
    project_snapshot(runtime, surface, snapshot, icons, request.kind)
        .map_err(OpenFailure::refused)?;
    let project_elapsed = project_start.elapsed();
    drop(_project);
    let (rect, measure_elapsed, place_elapsed) =
        fitted_rect(runtime, surface, request).map_err(OpenFailure::refused)?;
    if request.kind == QuickControlKind::Bluetooth {
        let viewport = (
            rect.width as f32 / logical_per_css,
            rect.height as f32 / logical_per_css,
        );
        runtime
            .with_document(surface, |document| {
                let (_, _, _, height) = document
                    .layout_box("bluetooth-devices", viewport)
                    .ok_or_else(|| "Bluetooth device list has no layout".to_owned())?;
                if snapshot.bluetooth_page.fit(height) {
                    crate::projection::project_bluetooth_devices(
                        document,
                        &snapshot.system.bluetooth,
                        snapshot.bluetooth_page,
                        None,
                        snapshot.system.revision,
                    )?;
                }
                Ok(())
            })
            .map_err(|error| OpenFailure::refused(format!("{error:?}")))?;
    }
    flamewm_debug::emit(POPUP_TRANSITION, Duration::from_millis(0), || {
        format!("quick-control fitted kind={:?} rect={rect:?}", request.kind)
    });
    let prepare_start = std::time::Instant::now();
    let _prepare = crate::runtime::shell_span("shell.quick.prepare/commit_geometry").start();
    prepare_commit(runtime, surface, rect).map_err(OpenFailure::refused)?;
    let prepare_elapsed = prepare_start.elapsed();
    drop(_prepare);
    // Same frosted backdrop as the Start menu: the desktop layer, installed at the first show.
    if let Some(root) = PACKAGED_ROOT.get() {
        runtime.set_desktop_source(Some(crate::surface_backdrop::desktop_source(
            &snapshot.settings,
            root,
        )));
    }
    let backdrop = crate::settings_projection::surface_backdrop_percents(&snapshot.settings);
    if let Err(error) = runtime.set_popup_backdrop(surface, Some(backdrop)) {
        flamewm_api::diag_eprintln!(
            "flamewm-quick-control: popup backdrop skipped (nonfatal): {error:?}"
        );
    }
    // This helper has no Dock surface: the parent's panel rect clips slide transit frames.
    runtime.set_external_dock(request.dock.map(|dock| {
        (
            dock.x,
            dock.y,
            dock.width.max(0) as u32,
            dock.height.max(0) as u32,
        )
    }));
    // Same Start slide preference and speed as the Start menu, on this panel edge.
    let slide = popup_slide(&snapshot.settings, request.panel_edge);
    if let Err(error) = arm_slide(runtime, surface, slide) {
        flamewm_api::diag_eprintln!(
            "flamewm-quick-control: popup slide skipped (nonfatal): {error}"
        );
    }
    let present_start = std::time::Instant::now();
    let _present = crate::runtime::shell_span("shell.quick.present").start();
    // `present` maps the window before its last fallible turns (raise/present/flush),
    // so an error can leave a mapped surface with `shown == false` and no open record.
    // Roll it back exactly like a refused grab instead of leaking a stuck popup.
    if let Err(error) = present(runtime, surface) {
        drop(_present);
        // A failed present may have mapped the window mid-slide. `hide_now` cancels any
        // started opening slide and unmaps at once, so a fast reopen cannot race a closing
        // slide that `hide` would have kept mapped.
        let rolled_back = match runtime.hide_now(surface) {
            Ok(()) => true,
            Err(close_error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-quick-control: popup rollback close failed: {close_error:?}"
                );
                false
            }
        };
        match surfaces.open {
            Some(kind) if kind != request.kind => {}
            _ => surfaces.open = None,
        }
        return Err(OpenFailure {
            reason: error.to_string(),
            rolled_back,
        });
    }
    let present_elapsed = present_start.elapsed();
    drop(_present);
    // DEBUG-ONLY: one observed root-rect probe after present. Normal mode
    // issues zero extra X sync.
    let trace = flamewm_ui_x11::GeometryTrace::begin(request.kind.as_str());
    if host_debug_enabled() {
        let _ = runtime.debug_probe_root_rect(surface, trace.for_surface(0));
    }
    let observed_rect = runtime
        .surface_device_rect(surface)
        .ok()
        .map(|r| (r.x as i32, r.y as i32, r.width as i32, r.height as i32));
    let grab_start = std::time::Instant::now();
    let _grab = crate::runtime::shell_span("shell.quick.pointer_grab").start();
    let grab_result = grab(runtime, surface).map_err(|error| error.to_string());
    if let Err(error) = grab_result {
        drop(_grab);
        // Keep the shared close owner for its full cleanup, then force any slide it started
        // to land immediately: a failed open must leave no mapped surface behind.
        let rolled_back = match close_helper(runtime, surface) {
            Ok(()) => match runtime.hide_now(surface) {
                Ok(()) => true,
                Err(close_error) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-quick-control: popup rollback hide failed: {close_error:?}"
                    );
                    false
                }
            },
            Err(close_error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-quick-control: popup rollback close failed: {close_error}"
                );
                false
            }
        };
        match surfaces.open {
            Some(kind) if kind != request.kind => {}
            _ => surfaces.open = None,
        }
        return Err(OpenFailure {
            reason: error,
            rolled_back,
        });
    }
    let grab_elapsed = grab_start.elapsed();
    drop(_grab);
    surfaces.open = Some(request.kind);
    let total = total_start.elapsed();
    if host_debug_enabled() {
        flamewm_api::diag_eprintln!(
            "popup-record txn={} kind={:?} panel_revision={} edge={:?} panel_rect={:?} output_rect={:?} work_area={:?} anchor={:?} intrinsic=n/a fitted={:?} native_request={:?} native_observed={:?}",
            trace.txn,
            request.kind,
            snapshot.system.revision,
            request.panel_edge,
            request.anchor,
            request.work_area,
            request.work_area,
            request.anchor,
            rect,
            rect,
            observed_rect,
        );
        match runtime.debug_stack_canary() {
            Ok(true) => {}
            Ok(false) => {
                let _ = runtime.raise(surface);
                flamewm_api::diag_eprintln!(
                    "flamewm-quick-control: debug stack canary FAILED kind={:?}; re-raised via existing owner",
                    request.kind
                );
            }
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-quick-control: debug stack canary error: {error:?}"
                );
            }
        }
    }
    if is_slow_open(total) {
        flamewm_api::diag_eprintln!(
            "{}",
            OpenStageTimings {
                total,
                project: project_elapsed,
                measure: measure_elapsed,
                place: place_elapsed,
                prepare_commit: prepare_elapsed,
                present: present_elapsed,
                pointer_grab: grab_elapsed,
                close: close_elapsed,
                ensure: ensure_elapsed,
            }
            .render(request.kind)
        );
    }
    Ok(())
}
