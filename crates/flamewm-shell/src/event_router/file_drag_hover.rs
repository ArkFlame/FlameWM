//! Drag-hover activation: a file drag held over a taskbar entry activates it after the hold
//! (raise, focus, restore). The hold never launches an application. Leave, drop and an unresolved
//! output cancel it. Timing rules live in `flamewm_shell::taskbar::drag_hover`; the highlight is
//! the render layer's hover style, driven by the same drag events.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use flamewm_shell::taskbar::drag_hover::HoverEntry;
use flamewm_ui_x11::{SurfaceEvent, UiDragEvent};

use super::*;

/// Hover entry named by a drag target node: a task slot (`task.slot.N`) or a pager cell
/// (`workspace.N` / `workspace-N`). Every other node yields `None`.
fn hover_entry_for_target(target: &str) -> Option<HoverEntry> {
    slot_of(target, "task.slot.")
        .map(HoverEntry::Task)
        .or_else(|| workspace_cell_for_secondary_action(target).map(HoverEntry::Workspace))
}

/// Monotonic milliseconds for the hold timer, measured from the first call.
fn hold_ms(now: Instant) -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    hold_ms_since(*EPOCH.get_or_init(Instant::now), now)
}

/// Milliseconds from `epoch` to `now`, saturating at zero before the epoch.
fn hold_ms_since(epoch: Instant, now: Instant) -> u64 {
    u64::try_from(now.saturating_duration_since(epoch).as_millis()).unwrap_or(u64::MAX)
}

/// Instant at which an armed hold fires, given the milliseconds it still has to wait.
fn hold_deadline(now: Instant, wait_ms: Option<u64>) -> Option<Instant> {
    wait_ms.map(|wait| now + Duration::from_millis(wait))
}

impl ShellLoop {
    /// Routes one drag event of a hover-only taskbar surface. Returns false for every other event.
    pub(super) fn route_file_drag_hover(&mut self, event: &SurfaceEvent, now: Instant) -> bool {
        if !event.action.action.starts_with("__flamewm.window.drag.") {
            return false;
        }
        match flamewm_ui_x11::surface_drag_event(event) {
            Some(UiDragEvent::Enter { .. } | UiDragEvent::Over { .. }) => {
                self.drag_hover_surface = Some(event.surface);
                let output =
                    match resolve_interaction_origin(self.surfaces.input_output(event.surface)) {
                        InteractionOrigin::Output(output) => Some(output),
                        InteractionOrigin::Ignore => None,
                    };
                let entry = flamewm_ui_x11::surface_drag_target(event)
                    .and_then(hover_entry_for_target)
                    .filter(|entry| self.hover_entry_accepts(*entry));
                // An entry on another output is a different entry and needs a fresh hold.
                let before = self.drag_hover.hovered();
                let output_changed = entry.is_some()
                    && output.is_some()
                    && output.as_ref() != self.drag_hover_output.as_ref();
                match (entry, output) {
                    (Some(entry), Some(output)) => {
                        if output_changed {
                            self.drag_hover.cancel();
                        }
                        self.drag_hover_output = Some(output);
                        self.drag_hover.pointer_over(Some(entry), hold_ms(now));
                    }
                    _ => self.drag_hover.pointer_over(None, hold_ms(now)),
                }
                if self.drag_hover.hovered() != before || output_changed {
                    self.arm_drag_hover(now);
                }
            }
            Some(UiDragEvent::Leave | UiDragEvent::Drop { .. }) => self.cancel_drag_hover(),
            None => {}
        }
        true
    }

    /// Fires a due hold once, activating its entry. Re-arms while the hold is still running.
    pub(crate) fn tick_drag_hover(&mut self, now: Instant) {
        let Some(at) = self.drag_hover_at else {
            return;
        };
        // The taskbar surface went away (unmapped or destroyed) mid-hold: nothing to activate from.
        if self
            .drag_hover_surface
            .is_some_and(|surface| self.surfaces.input_output(surface).is_none())
        {
            self.cancel_drag_hover();
            return;
        }
        if now < at {
            return;
        }
        let ms = hold_ms(now);
        let fired = self.drag_hover.poll(ms);
        self.drag_hover_at = hold_deadline(now, self.drag_hover.wait_ms(ms));
        if let Some(entry) = fired {
            self.activate_drag_hover_entry(entry);
        }
    }

    fn arm_drag_hover(&mut self, now: Instant) {
        self.drag_hover_at = hold_deadline(now, self.drag_hover.wait_ms(hold_ms(now)));
        self.publish_wake(now);
    }

    /// Whether the shell can act on `entry` right now. A pager cell that is empty or already
    /// active never starts a hold, so hovering the current workspace does nothing.
    fn hover_entry_accepts(&self, entry: HoverEntry) -> bool {
        match entry {
            HoverEntry::Task(_) => true,
            HoverEntry::Workspace(cell) => self.shell.workspace_hover_request(cell).is_some(),
        }
    }

    /// Runs the activation a fired hold names, re-checked against the live state: a task needs its
    /// window, a workspace must still differ from the active one. Never launches anything.
    fn activate_drag_hover_entry(&mut self, entry: HoverEntry) {
        let requests = match entry {
            HoverEntry::Task(slot) => {
                let Some(output) = self.drag_hover_output.as_ref() else {
                    return;
                };
                self.shell.task_hover_activation_requests(slot, output)
            }
            HoverEntry::Workspace(cell) => self
                .shell
                .workspace_hover_request(cell)
                .map(|request| vec![request]),
        };
        for request in requests.unwrap_or_default() {
            self.submit(request);
        }
    }

    fn cancel_drag_hover(&mut self) {
        self.drag_hover.cancel();
        self.drag_hover_at = None;
        self.drag_hover_output = None;
        self.drag_hover_surface = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_deadline_follows_the_remaining_wait() {
        let now = Instant::now();
        assert_eq!(hold_deadline(now, None), None, "idle timer arms no wake");
        assert_eq!(
            hold_deadline(now, Some(600)),
            Some(now + Duration::from_millis(600))
        );
    }

    #[test]
    fn hold_clock_counts_from_its_epoch_and_saturates_before_it() {
        let epoch = Instant::now();
        assert_eq!(hold_ms_since(epoch, epoch), 0);
        assert_eq!(
            hold_ms_since(epoch, epoch + Duration::from_millis(250)),
            250
        );
        assert_eq!(hold_ms_since(epoch + Duration::from_millis(9), epoch), 0);
    }

    #[test]
    fn drag_targets_name_task_slots_and_pager_cells_only() {
        assert_eq!(
            hover_entry_for_target("task.slot.3"),
            Some(HoverEntry::Task(2))
        );
        assert_eq!(hover_entry_for_target("task.slot.0"), None);
        assert_eq!(
            hover_entry_for_target("workspace.2"),
            Some(HoverEntry::Workspace(2))
        );
        assert_eq!(
            hover_entry_for_target("workspace-5"),
            Some(HoverEntry::Workspace(5))
        );
        assert_eq!(hover_entry_for_target("workspace.0"), None);
        assert_eq!(hover_entry_for_target("workspace.menu.remove"), None);
        assert_eq!(hover_entry_for_target("taskbar.surface"), None);
        assert_eq!(hover_entry_for_target(""), None);
    }
}
