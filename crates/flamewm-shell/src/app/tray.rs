//! Tray tick: opens a pending dbusmenu popup and re-projects the panel item slots after a
//! tray change.

use super::*;

impl ShellLoop {
    /// Reproject the tray on the transition between empty and nonempty history.
    pub(crate) fn set_notifications_present(
        &mut self,
        runtime: &mut SurfaceRuntime,
        present: bool,
    ) {
        if !crate::entry::settings_projection::set_notifications_present(present) {
            return;
        }
        let snapshot = self.shell.snapshot_rc();
        let changed = flamewm_shell::runtime::ChangedDomains {
            system: true,
            ..Default::default()
        };
        let _ = self.project_panels_partial(runtime, &snapshot, changed, "notification-indicator");
    }

    /// Reactor tick for the tray. The D-Bus source only records changes; the panel writes and
    /// the popup open happen here.
    pub(crate) fn tick_tray(&mut self, runtime: &mut SurfaceRuntime) {
        let Some(tray) = self.tray.clone() else {
            return;
        };
        let opened = tray
            .borrow_mut()
            .take_menu_ready_gated(self.game_mode.active());
        // The gate above drops only a pending open. A tray popup opened before game mode
        // began would otherwise stay composited over the fullscreen game at its stale
        // pre-game layout, so close it on the first gated tick; a failed shared close
        // makes one targeted attempt below before its state is cleared outright.
        let stale_open = self.game_mode.active()
            && matches!(
                self.context_menu.as_ref().map(|state| &state.kind),
                Some(flamewm_shell::ContextMenuKind::TrayItem { .. })
            );
        if stale_open {
            if let Err(error) = self.close_transients(runtime) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: tray menu close over game failed: {error:?}"
                );
                // The shared transaction can abort before it ever hides the
                // task-menu surface (overflow state, or an earlier surface in
                // its hide order). Clearing `context_menu` here would orphan
                // that still-mapped popup: with no state left, the game-exit
                // tick makes no further close attempt, so the ghost would sit
                // over the desktop until the next click or menu open. Make one
                // targeted attempt at the menu surface itself before clearing;
                // if the renderer refuses that too, the next open still closes
                // transients first and an outside release still routes through
                // `CloseContextMenu`, which hides the surface unconditionally.
                if let Err(error) = self.surfaces.close_context_menu(runtime) {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: tray menu surface close failed: {error:?}"
                    );
                }
                // Do not retry a close whose transaction failed on every gated tick.
                // The renderer may still own it, but this menu is no longer actionable.
                self.context_menu = None;
            }
        }
        // An open popup whose item left the watcher list (the app exited) can no longer be
        // answered: a row click would send to a dead service and the popup would linger.
        let vanished = !stale_open
            && matches!(
                self.context_menu.as_ref().map(|state| &state.kind),
                Some(flamewm_shell::ContextMenuKind::TrayItem { key, .. })
                    if !tray.borrow().has_item(key)
            );
        if vanished {
            if let Err(error) = self.close_transients(runtime) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: tray menu close for a vanished item failed: {error:?}"
                );
            }
        }
        if let Some(menu) = opened {
            // A second right-click on the item whose popup is already open toggles it
            // closed instead of re-projecting the same rows over the stale hover state
            // left by the first open; a different item replaces the open popup below.
            let same_open = matches!(
                self.context_menu.as_ref().map(|state| &state.kind),
                Some(flamewm_shell::ContextMenuKind::TrayItem { key, menu_path, .. })
                    if *key == menu.key && *menu_path == menu.menu_path
            );
            if same_open {
                if let Err(error) = self.close_transients(runtime) {
                    flamewm_api::diag_eprintln!("flamewm-shell: tray menu close failed: {error:?}");
                }
            } else {
                // The menu opens where the item was clicked. Tray presses are consumed before the
                // router, so the shell's selected output may be another monitor's; the root pointer
                // of the click names the clicked output instead.
                let output = flamewm_shell::runtime::output_at_root_point(
                    &self.shell.snapshot().displays.outputs,
                    menu.pointer,
                );
                self.shell.open_tray_menu(
                    menu.key,
                    menu.menu_path,
                    menu.rows,
                    menu.pointer,
                    output,
                );
                if let Err(error) = self.apply_controls(runtime) {
                    flamewm_api::diag_eprintln!("flamewm-shell: tray menu open failed: {error:?}");
                }
            }
        }
        // Game mode gates the repaint: the change stays pending (one coalesced projection) and
        // lands on the first tick after exit. Menu opens above are gated too (dropped, not deferred).
        let due = {
            let host = tray.borrow();
            crate::tray_host::tray_projection_due(host.is_dirty(), self.game_mode.active())
        };
        if !due {
            return;
        }
        tray.borrow_mut().take_dirty();
        self.project_tray_panels(runtime);
    }

    /// Projects the tray items into every panel. Called on tray change and after a panel
    /// surface is created or resynced, so a new panel shows the items already in the tray.
    /// Returns `false` when a panel refused the projection; the host is then marked dirty.
    pub(crate) fn project_tray_panels(&mut self, runtime: &mut SurfaceRuntime) -> bool {
        let Some(tray) = self.tray.clone() else {
            return true;
        };
        self.ensure_loader();
        let host = tray.borrow();
        let loader = &mut self.icon_loader;
        for panel in self.surfaces.panel_handles() {
            let projected = runtime.with_document(panel, |document| {
                // The host writes only the slots whose applied state changed (its per-panel
                // paint record), so an unchanged document revision means this projection
                // wrote nothing. Redrawing then would repaint an identical surface.
                let before = document.runtime_document().revision();
                host.project_panel(panel, document, loader.as_mut())?;
                Ok(document.runtime_document().revision() != before)
            });
            let redrawn = match projected {
                Ok(changed) => !changed || runtime.redraw(panel).is_ok(),
                Err(error) => {
                    // Rate-limited like the tray host's item-call errors: a persistent failure
                    // re-runs this on every turn, so one line per window, not one per turn.
                    crate::log_limit::emit(
                        "tray projection failed",
                        format_args!("flamewm-shell: tray projection failed: {error:?}"),
                    );
                    false
                }
            };
            if !redrawn {
                drop(host);
                tray.borrow_mut().mark_dirty();
                return false;
            }
        }
        let surfaces = &self.surfaces;
        host.retain_panels(|panel| surfaces.panel_handles().any(|live| live == panel));
        true
    }
}
