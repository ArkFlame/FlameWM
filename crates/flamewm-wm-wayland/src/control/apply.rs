//! Applies queued engine `Command`s to the compositor state after a bus turn.

use super::*;

pub(super) fn apply_command(state: &mut State, command: Command) {
    // Every command repaints this turn, geometry commands included. A configure that is still
    // awaiting its ack keeps a size-changing window's old frame on screen through its geometry hold,
    // so no stale buffer is drawn at a new size. Deferring the repaint to the client's commit left
    // moved, hidden or deactivated windows at their old place until the ack or the 150 ms timeout.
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
            state.model.set_outer_rect(id, rect);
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
        // Logout asks every application window to close first; the exit commits (marker, app stop,
        // loop end) only once they are gone, or the user cancels it. See `exit`.
        Command::Logout => {
            super::exit::begin(
                state,
                flamewm_applications::session_exit::ExitAction::Logout,
            );
        }
        Command::PowerAction(verb) => super::exit::begin(
            state,
            flamewm_applications::session_exit::ExitAction::Power(verb),
        ),
    }
    state.request_redraw();
}
