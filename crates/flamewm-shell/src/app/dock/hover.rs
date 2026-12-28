//! Dock icon motion: hover scale, bounce, lift and trash refresh.

use super::*;

impl ShellLoop {
    /// Subtle hover scale (`dock.hoverScale`): grows the hovered icon and returns the previous one
    /// to rest. Only two icon nodes are written, so the repaint stays inside the dock.
    pub(super) fn set_dock_hover_scale(
        &mut self,
        runtime: &mut SurfaceRuntime,
        hovered: Option<usize>,
    ) {
        if !dock::dock_hover_scale(self.settings_cache.as_ref()) {
            return;
        }
        let (Some((frame, ..)), Some(surface)) = (self.dock_last.as_ref(), self.dock_surface)
        else {
            return;
        };
        // At most two writes (previous and hovered icon): a stack array, no per-hover Vec.
        #[allow(clippy::type_complexity)] // fixed two-slot write buffer; see the comment above
        let mut writes: [Option<(usize, (f32, f32, f32, f32))>; 2] = [None; 2];
        let mut count = 0;
        for (index, scaled) in [(self.dock_hover, false), (hovered, true)] {
            let Some(i) = index else { continue };
            let (Some(slot), Some(icon)) = (frame.slots.get(i), frame.icons.get(i)) else {
                continue;
            };
            #[allow(clippy::cast_precision_loss)]
            let base = ((icon.x - slot.x), (icon.y - slot.y), icon.w, icon.h);
            let rect = if scaled {
                hover_scaled_rect(base, HOVER_SCALE, frame.edge)
            } else {
                base
            };
            writes[count] = Some((i, rect));
            count += 1;
        }
        if count == 0 {
            return;
        }
        let result = runtime.with_document(surface, |document| {
            for (i, (x, y, w, h)) in writes.iter().flatten() {
                let id = dock_icon_node_id(*i);
                document.position(&id, *x, *y)?;
                document.size(&id, *w, *h)?;
            }
            Ok::<(), String>(())
        });
        if let Err(error) = result {
            flamewm_api::diag_eprintln!("flamewm-shell: dock hover scale failed: {error:?}");
        }
    }

    /// Advances the launch hop: writes the icon's lifted position while it runs, then the rest
    /// position once. Nothing is written while the dock is hidden or rebuilding.
    pub(crate) fn tick_dock_bounce(
        &mut self,
        runtime: &mut SurfaceRuntime,
        now: std::time::Instant,
    ) {
        self.dock_stage.expire_launch_pending(now);
        let Some((index, bounce)) = self.dock_bounce else {
            return;
        };
        let windows = self.shell.snapshot().windows.len();
        let lift = bounce.lift(now).filter(|_| !bounce.arrived(windows));
        if lift.is_none() {
            // The first window (or the period's end) settles the icon back to rest.
            self.dock_bounce = None;
        }
        let lifted = lift.map_or(0.0_f32, |lift| lift as f32);
        self.lift_dock_icon(runtime, index, lifted);
    }

    /// Moves one dock icon `lifted` px above its slot rest position (0 settles it back).
    pub(super) fn lift_dock_icon(&self, runtime: &mut SurfaceRuntime, index: usize, lifted: f32) {
        let hidden = self
            .dock_stage
            .autohide
            .as_ref()
            .is_some_and(AutoHide::is_hidden);
        let (Some((frame, ..)), Some(surface), false) =
            (self.dock_last.as_ref(), self.dock_surface, hidden)
        else {
            return;
        };
        let (Some(slot), Some(icon)) = (frame.slots.get(index), frame.icons.get(index)) else {
            return;
        };
        let (x, y) = (icon.x - slot.x, icon.y - slot.y);
        let id = dock_icon_node_id(index);
        let result =
            runtime.with_document(surface, |document| document.position(&id, x, y - lifted));
        if let Err(error) = result {
            flamewm_api::diag_eprintln!("flamewm-shell: dock launch bounce failed: {error:?}");
        }
    }

    /// Re-reads the Trash folder. A changed state drops the cached dock so the next sync rebuilds the icon.
    pub(crate) fn refresh_dock_trash(&mut self) {
        let full = flamewm_shell_core::dock::trash_has_items(&dock::trash_data_home());
        if full != self.dock_trash_full {
            self.dock_trash_full = full;
            self.dock_last = None;
        }
    }
}
