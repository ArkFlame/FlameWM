//! Applies queued engine `Command`s to the compositor state after a bus turn.

use super::*;

pub(super) fn apply_command(state: &mut State, command: Command) {
    // Geometry commands push a configure. Its repaint belongs to the client's commit (or the
    // bounded timeout), not to this bus turn, so no intermediate scene is built for a buffer that
    // has not arrived. Other commands still repaint as before.
    let geometry_command = matches!(
        &command,
        Command::Activate(_)
            | Command::Minimize(_)
            | Command::Restore(_)
            | Command::Maximize(_)
            | Command::MoveToWorkspace(_, _)
            | Command::SetGeometry(_, _)
            | Command::SwitchWithWindow { .. }
    );
    match command {
        Command::Activate(id) => {
            state.model.reveal(id);
            // `set_focus` applies geometry with the final activation bit; applying it here too
            // would send a configure that is obsolete before the client can ack it.
            state.set_focus(Some(id));
        }
        Command::Minimize(id) => {
            state.minimize_window(id);
        }
        Command::Restore(id) => {
            state.model.restore(id);
            state.set_focus(Some(id));
        }
        Command::Maximize(id) => {
            state.refresh_dock_struts();
            let work = state.work_area_of(id);
            state.model.toggle_maximize(id, work);
            state.apply_geometry(id);
        }
        Command::Close(id) => state.close_window(id),
        Command::Spawn(argv) => {
            if let Some((program, args)) = argv.split_first() {
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                state.spawn(program, &args);
            }
        }
        Command::LaunchApplication(launch) => state.spawn_application(&launch),
        Command::SwitchWorkspace(index) => {
            if state.model.switch_workspace(index) {
                state.refocus_holding_grab();
            }
        }
        Command::MoveToWorkspace(id, target) => {
            state.model.move_to_workspace(id, target);
            state.apply_geometry(id);
            state.refocus();
        }
        Command::SetGeometry(id, rect) => {
            state.model.set_rect(id, rect);
            state.apply_geometry(id);
        }
        Command::SetShortcuts(bindings) => {
            state.shortcuts = crate::model::Shortcuts::from_bindings(&bindings);
        }
        Command::LockPreview => preview::start(state, preview::Kind::Lock),
        Command::ScreensaverPreview => preview::start(state, preview::Kind::Screensaver),
        Command::ApplyWorkspacePlan(plan) => {
            if state.model.apply_workspace_plan(&plan) {
                state.refocus();
            }
            state.request_redraw();
        }
        Command::SetOutputArrangement(placements, status)
            if status.get() == ArrangementStatus::Queued =>
        {
            match state.set_output_arrangement(&placements) {
                Ok(()) => status.set(ArrangementStatus::Applied),
                Err(reason) => {
                    status.set(ArrangementStatus::Rejected(reason));
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: output arrangement refused: {reason}"
                    );
                }
            }
        }
        Command::SetPreferredPrimary(connector, status)
            if status.get() == ArrangementStatus::Queued =>
        {
            match state.set_preferred_primary(&connector) {
                Ok(()) => status.set(ArrangementStatus::Applied),
                Err(reason) => {
                    status.set(ArrangementStatus::Rejected(reason));
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: primary display refused: {reason}"
                    );
                }
            }
        }
        Command::SetOutputArrangement(..) | Command::SetPreferredPrimary(..) => {}
        Command::SwitchWithWindow { id, target } => {
            // Both halves move in one turn with nothing rendered between them, so the window and
            // the visible workspace never disagree.
            state.model.move_to_workspace(id, target);
            state.model.switch_workspace(target);
            state.apply_geometry(id);
            state.refocus();
        }
        // Stops the loop; the session wrapper reaps the compositor and tears the session down.
        // The marker tells the wrapper this is a requested logout, not a crash, so it exits
        // without the recovery dialog even if teardown ends with a non-zero status. Launched apps
        // are stopped first, while the compositor still answers; only this deliberate path does it.
        Command::Logout => {
            super::session::record_intentional_logout();
            stop_apps_then_loop(state.loop_signal.clone());
        }
    }
    if !geometry_command || !state.geometry_transaction_pending() {
        state.request_redraw();
    }
}

/// Stops launched apps off the compositor thread, then ends the loop. The loop keeps serving
/// Wayland and `XWayland` meanwhile, so apps can exit at once and the watchdog stays fed. A second
/// request while one runs is ignored.
fn stop_apps_then_loop(signal: smithay::reexports::calloop::LoopSignal) {
    static STOPPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if STOPPING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let done = signal.clone();
    let worker = std::thread::Builder::new()
        .name("flamewm-logout".into())
        .spawn(move || {
            flamewm_applications::session_teardown::stop_launched_apps();
            done.stop();
            done.wakeup();
        });
    if let Err(error) = worker {
        flamewm_api::diag_eprintln!("flamewm-wayland: logout worker failed: {error}");
        signal.stop();
    }
}
