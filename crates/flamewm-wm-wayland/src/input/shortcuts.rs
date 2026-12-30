//! Shortcut actions: dispatch table, media routing, maximize and focus cycling.

use super::hit_cache::invalidate_managed_hit;
use super::*;
use flamewm_api::output_brightness::is_panel_connector;
use flamewm_control_dbus::ControlSignal;
use flamewm_platform::shortcuts::{
    ACTION_FOCUS_NEXT_MONITOR, ACTION_FOCUS_PREV_MONITOR, ACTION_MOVE_WINDOW_NEXT_MONITOR,
    ACTION_MOVE_WINDOW_PREV_MONITOR, ACTION_WINDOW_TRUE_FULLSCREEN,
};
use flamewm_reactor::BorrowedRawFd;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, Mode as CalloopMode, PostAction};

impl State {
    /// Sends one request to the shell on the WM's own `com.arkflame.FlameWM1` connection. The shell's
    /// match rule is scoped to that bus name's owner (`a81856f94`), so a `dbus-send` child, which has
    /// its own unique name, never reaches it. The publish path that sends every other control signal
    /// is the one that matches.
    fn emit_shell_signal(&self, signal: ControlSignal) {
        let Some(service) = self.control.as_ref() else {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: shell request {signal:?} dropped: control service not installed"
            );
            return;
        };
        if let Err(error) = service.emit_control_signal(signal) {
            flamewm_api::diag_eprintln!("flamewm-wayland: shell request failed: {error}");
        }
    }

    /// Starts a program for a shortcut. The login screen has no user session, so in greeter mode its
    /// shortcuts start nothing.
    fn spawn_shortcut(&self, program: &str, args: &[&str]) {
        if crate::greeter::is_active() {
            return;
        }
        self.spawn(program, args);
    }

    /// Runs one shortcut action. Actions are the shared `flamewm-api` names.
    pub fn dispatch_action(&mut self, action: &str) {
        if let Some(level) = crate::zoom::after_action(self.zoom_level, action) {
            self.zoom_level = level;
            self.zoom_origin = None;
            self.request_redraw();
            return;
        }
        // Media keys are bound by the default registry, so they must reach the shared system
        // service instead of falling through to the unhandled log.
        if let Some(key) = media_key(action) {
            self.dispatch_media_key(key);
            return;
        }
        // Explicit desktop switches leave a held window on its source desktop until release.
        if let Some(direction) = workspace_direction(action) {
            if let Some(target) = self.model.workspace_step(direction, self.workspace_wrap)
                && self.model.switch_workspace(target)
            {
                self.refocus_holding_grab();
            }
            return;
        }
        // Hyprland-style binds whose target is encoded in the action id: absolute workspace
        // activation/move and directional focus/move. An out-of-range index or a missing
        // neighbour is a no-op, exactly as in the X11 engine.
        if let Some(index) = workspace_activate_index(action) {
            if self.model.switch_workspace(index) {
                self.refocus_holding_grab();
            }
            return;
        }
        if let Some(index) = workspace_move_index(action) {
            // Out of range is a no-op, as in the X11 engine: nothing moves and focus stays put.
            if index < self.model.workspace_count()
                && let Some(id) = self.focused
            {
                self.model.move_to_workspace(id, index);
                self.apply_geometry(id);
                // Keys must not stay on the window that just left the screen.
                self.refocus_holding_grab();
                self.refocus();
            }
            return;
        }
        // Alt+F7 move and Alt+F8 resize, as on X11.
        if let Some(mode) = keyboard_move::grab_mode(action) {
            self.begin_keyboard_move(mode);
            return;
        }
        // Super+arrows are keyboard tiling, as on X11.
        if let Some(direction) = keyboard_tile::tile_action(action) {
            self.keyboard_tile(direction);
            return;
        }
        // Super+Ctrl+Alt+arrows move the shared edge of the snapped tile.
        if let Some(direction) = keyboard_tile::resize_action(action) {
            self.keyboard_tile_resize(direction);
            return;
        }
        // Super+Alt+arrows: focus the nearest visible window on that side, raised as X11 does.
        if let Some(direction) = focus_direction(action) {
            if let Some(target) = self
                .focused
                .and_then(|id| self.model.focus_direction(id, direction))
            {
                self.model.raise(target);
                self.set_focus(Some(target));
            }
            return;
        }
        if let Some(direction) = move_direction(action) {
            if let Some(id) = self.focused {
                self.model.nudge(id, direction);
                self.apply_geometry(id);
            }
            return;
        }
        match action {
            flamewm_api::shortcuts::ACTION_TILE_WORKSPACE => self.tile_workspace(),
            ACTION_WINDOW_CLOSE | ACTION_WINDOW_CLOSE_CTRL_Q => {
                if let Some(id) = self.focused {
                    self.close_window(id);
                }
            }
            ACTION_WINDOW_MINIMIZE => {
                if let Some(id) = self.focused {
                    self.minimize_window(id);
                }
            }
            ACTION_WINDOW_MAXIMIZE => {
                if let Some(id) = self.focused {
                    self.toggle_maximize_id(id);
                }
            }
            ACTION_WINDOW_FULLSCREEN => {
                if let Some(id) = self.focused {
                    let on = self
                        .model
                        .get(id)
                        .is_some_and(|window| window.mode != Mode::Fullscreen);
                    self.set_fullscreen_id(id, on);
                }
            }
            ACTION_WINDOW_TRUE_FULLSCREEN => self.toggle_true_fullscreen(),
            // Floating fills the work area and back, the X11 `toggle_float`; leaving fullscreen
            // lands on the floating rect instead of the layout it was fullscreened over.
            ACTION_WINDOW_FLOAT => {
                if let Some(id) = self.focused {
                    self.refresh_dock_struts();
                    let work = self.work_area_of(id);
                    let output = self.output_rect_of(id);
                    self.model.toggle_float(id, work, output);
                    self.apply_geometry(id);
                }
            }
            ACTION_WINDOW_CYCLE_NEXT => self.cycle_focus(true),
            ACTION_WINDOW_CYCLE_PREV => self.cycle_focus(false),
            ACTION_WINDOW_RESIZE_GROW => {
                if let Some(id) = self.focused {
                    self.model.resize_step(id, true);
                    self.apply_geometry(id);
                }
            }
            ACTION_WINDOW_RESIZE_SHRINK => {
                if let Some(id) = self.focused {
                    self.model.resize_step(id, false);
                    self.apply_geometry(id);
                }
            }
            // Alt+Tab and Alt+Shift+Tab share the switcher; the reverse bind only steps backward.
            ACTION_WINDOW_SWITCH | flamewm_api::shortcuts::ACTION_WINDOW_SWITCH_PREV => {
                let reverse = action == flamewm_api::shortcuts::ACTION_WINDOW_SWITCH_PREV;
                match self.control.clone() {
                    Some(service) => service.switcher_step(self, reverse),
                    None => {
                        if let Some(id) = self.model.cycle_focus() {
                            self.set_focus(Some(id));
                        }
                    }
                }
            }
            ACTION_SHOW_DESKTOP | ACTION_SHOW_DESKTOP_CTRL_ALT => {
                self.model.toggle_show_desktop();
                self.refocus();
            }
            ACTION_FULLSCREEN_ESCAPE => {
                if let Some(id) = self.focused {
                    self.set_fullscreen_id(id, false);
                }
            }
            ACTION_OPEN_FINDER | ACTION_OPEN_FINDER_CTRL_ALT => {
                self.spawn_shortcut("flamewm-finder", &[]);
            }
            // The assistant binary toggles its own window; a missing binary is logged by `spawn`.
            ACTION_OPEN_ASSISTANT_SUPER | ACTION_OPEN_ASSISTANT_CTRL_ALT => {
                self.spawn_shortcut("flamewm-assistant", &[]);
            }
            ACTION_OPEN_TERMINAL_SUPER | ACTION_OPEN_TERMINAL_CTRL_ALT => {
                self.spawn_shortcut("flamewm-terminal", &[]);
            }
            ACTION_OPEN_FILES_SUPER | ACTION_OPEN_FILES_CTRL_ALT => {
                // The signed-in user's home folder is not the login screen's to open.
                if !crate::greeter::is_active() {
                    let home = std::env::var_os("HOME").unwrap_or_else(|| "/".into());
                    self.spawn("xdg-open", &[&home.to_string_lossy()]);
                }
            }
            // Same mapping as X11 (`flamewm_platform::shortcuts::screenshot_args`); the binary picks
            // the Wayland screencopy path itself when it runs on a native session.
            ACTION_SCREENSHOT_FULL | ACTION_SCREENSHOT_REGION | ACTION_SCREENSHOT_WINDOW => {
                if let Some(args) = flamewm_platform::shortcuts::screenshot_args(action) {
                    self.spawn_shortcut("flamewm-screenshot", args);
                }
            }
            // The shell owns the launcher and start menu; it listens for the same control signals
            // the X11 WM emits.
            ACTION_LAUNCHER => self.emit_shell_signal(ControlSignal::LauncherToggleRequested),
            ACTION_CLIPBOARD_HISTORY => {
                self.emit_shell_signal(ControlSignal::ClipboardHistoryRequested);
            }
            ACTION_TOGGLE_START_MENU => {
                // The shell opens Start on the pointer's output, read from the published mirror.
                // Publish that first, so the update is on the bus before the request.
                if let Some(service) = self.control.clone() {
                    service.publish_pointer_output(self);
                }
                self.emit_shell_signal(ControlSignal::StartMenuToggleRequested);
            }
            ACTION_SESSION_LOCK | ACTION_SESSION_LOCK_CTRL_ALT => {
                // Locking starts the lock client; the login screen has no user session to lock.
                if !crate::greeter::is_active() {
                    self.lock_session_now();
                }
            }
            ACTION_DOCK_AUTO_HIDE_TOGGLE => match self.control.clone() {
                Some(service) => service.toggle_dock_auto_hide(),
                None => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: dock auto-hide toggle needs the control service"
                    );
                }
            },
            ACTION_MOVE_WINDOW_NEXT_MONITOR => self.move_focused_to_monitor(true),
            ACTION_MOVE_WINDOW_PREV_MONITOR => self.move_focused_to_monitor(false),
            ACTION_FOCUS_NEXT_MONITOR => self.focus_monitor(true),
            ACTION_FOCUS_PREV_MONITOR => self.focus_monitor(false),
            other => {
                flamewm_api::diag_eprintln!("flamewm-wayland: unhandled shortcut action {other}");
            }
        }
    }

    /// Routes a media key to the control service. The service owns the backlight and the audio
    /// helper; without it the key is a no-op and the missing installation is logged once.
    pub(super) fn dispatch_media_key(&mut self, key: MediaKey) {
        let Some(service) = self.control.clone() else {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: media keys need the control service; ignoring them"
                );
            });
            return;
        };
        match key {
            MediaKey::Brightness(up) => match self.pointer_connector() {
                // The output under the pointer takes the key unless it is the built-in panel, which
                // keeps the backlight path.
                Some(connector) if !is_panel_connector(&connector) => {
                    self.step_output_brightness(&connector, up);
                }
                _ => {
                    service.media_brightness_key(up);
                    self.arm_backlight_wake(&service);
                }
            },
            MediaKey::Audio(key) => service.media_audio_key(key),
        }
    }

    /// Watches the system bus used by `SetBrightness` and bounds a queued write's lifetime. The
    /// reply is drained on the loop; the timeout applies the sysfs fallback if logind stays slow.
    fn arm_backlight_wake(&self, service: &crate::control::Service) {
        let backlight = service.backlight();
        if !backlight.borrow().wake_armed()
            && let Some(fd) = backlight.borrow().bus_fd()
        {
            let source = Generic::new(BorrowedRawFd(fd), Interest::READ, CalloopMode::Level);
            match self.loop_handle.insert_source(source, |_, _, state| {
                if let Some(service) = state.control.clone() {
                    service.drain_backlight();
                }
                Ok(PostAction::Continue)
            }) {
                Ok(_) => backlight.borrow().mark_wake_armed(),
                Err(error) => flamewm_api::diag_eprintln!(
                    "flamewm-wayland: backlight bus watch failed: {error}"
                ),
            }
        }
        // One absolute-deadline timeout chain, armed from the queued call's own deadline. A timer
        // armed before the call would add a second two-second delay before the sysfs fallback.
        let Some(deadline) = backlight.borrow().earliest_deadline() else {
            return;
        };
        if !backlight.borrow().claim_timer() {
            return;
        }
        let timer = Timer::from_deadline(deadline);
        let wake_backlight = backlight.clone();
        if let Err(error) = self.loop_handle.insert_source(timer, move |_, (), state| {
            let Some(service) = state.control.clone() else {
                wake_backlight.borrow().release_timer();
                return TimeoutAction::Drop;
            };
            service.drain_backlight();
            let backlight = service.backlight();
            if let Some(next) = backlight.borrow().earliest_deadline() {
                TimeoutAction::ToInstant(next)
            } else {
                backlight.borrow().release_timer();
                TimeoutAction::Drop
            }
        }) {
            backlight.borrow().release_timer();
            flamewm_api::diag_eprintln!("flamewm-wayland: backlight timeout unavailable: {error}");
        }
    }

    /// Moves the focused window to the next or previous output in layout order, wrapping at both
    /// ends, as the X11 `MoveWindowNextMonitor` and `MoveWindowPrevMonitor` actions do. The window
    /// keeps its offset from its output's origin, a maximized or snapped window is laid out again in
    /// the target work area, and each surface's output tag follows it. A fullscreen window moves with
    /// its cover: it is fullscreen on the target output (KWin `Window::sendToOutput` keeps the
    /// requested fullscreen state across outputs).
    pub(super) fn move_focused_to_monitor(&mut self, forward: bool) {
        let Some(id) = self.focused else {
            return;
        };
        let Some(fullscreen) = self
            .model
            .get(id)
            .map(|window| window.mode == Mode::Fullscreen)
        else {
            return;
        };
        let from_name = self.window_output_name(id).to_owned();
        let Some(from) = self
            .layout_outputs
            .iter()
            .position(|name| *name == from_name)
        else {
            return;
        };
        let Some(to) = adjacent_output(self.layout_outputs.len(), from, forward) else {
            return;
        };
        let to_name = self.layout_outputs[to].clone();
        if fullscreen {
            // Covers the target output; the owner moves with it, so the old output is released.
            if self.reapply_fullscreen_on(id, Some(&to_name), true) {
                self.refresh_window_outputs();
                self.request_full_redraw();
            }
            return;
        }
        let source = self.output_rect_on(&from_name);
        let target = self.output_rect_on(&to_name);
        if !self.model.reflow_with_output(id, source, target) {
            return;
        }
        let work = self.work_area_on(&to_name);
        self.model.refit_output(id, work);
        self.apply_geometry(id);
        self.refresh_window_outputs();
        self.request_full_redraw();
    }

    /// Moves input focus to the next or previous output in layout order, wrapping at both ends, as the
    /// X11 `FocusNextMonitor` and `FocusPrevMonitor` actions do. It focuses the topmost visible window on
    /// that output; with none it warps the pointer to the output's centre, and a run of steps through
    /// such outputs keeps counting from where it landed.
    pub(super) fn focus_monitor(&mut self, forward: bool) {
        let origin = match self.monitor_focus_cursor.as_ref() {
            Some((name, focused)) if *focused == self.focused => name.clone(),
            _ => match self.focused.filter(|id| self.model.is_shown(*id)) {
                Some(id) => self.window_output_name(id).to_owned(),
                None => self.primary_name.clone(),
            },
        };
        let Some(from) = self.layout_outputs.iter().position(|name| *name == origin) else {
            return;
        };
        let Some(to) = adjacent_output(self.layout_outputs.len(), from, forward) else {
            return;
        };
        let to_name = self.layout_outputs[to].clone();
        let candidate = self
            .model
            .visible_top_first_iter()
            .find(|id| self.window_output_name(*id) == to_name.as_str());
        match candidate {
            Some(id) => self.set_focus(Some(id)),
            None => {
                let target = self.work_area_on(&to_name);
                let centre_x = f64::from(target.x) + f64::from(target.w) / 2.0;
                let centre_y = f64::from(target.y) + f64::from(target.h) / 2.0;
                self.pointer = smithay::utils::Point::from((centre_x, centre_y));
                self.raw_pointer = self.pointer;
                self.pointer_hit = None;
                invalidate_managed_hit();
                self.request_cursor_paint();
                self.resolve_pointer_hover();
            }
        }
        self.monitor_focus_cursor = Some((to_name, self.focused));
        self.request_full_redraw();
    }

    /// Alt+Return: true fullscreen over the whole output, panel included, or back to the exact mode
    /// and rect held at entry (`set_fullscreen_on` keeps both). A zero-sized output has no fullscreen
    /// geometry, so nothing changes.
    pub(super) fn toggle_true_fullscreen(&mut self) {
        let Some(id) = self.focused else {
            return;
        };
        // The window's own output: a fullscreen target is the output it sits on, not the primary one.
        let output = self.output_rect_of(id);
        if output.w <= 0 || output.h <= 0 {
            return;
        }
        // Leaves fullscreen only on the output it is fullscreen on. Fullscreen on another output (moved
        // while fullscreen) is covered again here, so the request lands on the window's current output.
        let on = self
            .model
            .get(id)
            .is_some_and(|window| window.mode != Mode::Fullscreen)
            || self.fullscreen_on_other_output(id);
        self.set_fullscreen_id(id, on);
    }

    /// `Super+J` / `Super+K`: focus the next/previous visible window in stack order, the X11
    /// `cycle_window` step.
    pub(super) fn cycle_focus(&mut self, forward: bool) {
        let target = if forward {
            self.model.cycle_focus()
        } else {
            self.model.cycle_focus_prev()
        };
        if let Some(id) = target {
            self.set_focus(Some(id));
        }
    }
}

/// Output index one step from `from` in layout order, wrapping at both ends. `None` when there is
/// no other output to step to.
fn adjacent_output(count: usize, from: usize, forward: bool) -> Option<usize> {
    if count < 2 || from >= count {
        return None;
    }
    Some(if forward {
        (from + 1) % count
    } else {
        (from + count - 1) % count
    })
}

#[cfg(test)]
mod tests {
    use super::adjacent_output;

    #[test]
    fn adjacent_output_wraps_in_both_directions() {
        assert_eq!(adjacent_output(3, 0, true), Some(1));
        assert_eq!(adjacent_output(3, 1, true), Some(2));
        assert_eq!(adjacent_output(3, 2, true), Some(0));
        assert_eq!(adjacent_output(3, 0, false), Some(2));
        assert_eq!(adjacent_output(3, 2, false), Some(1));
    }

    #[test]
    fn adjacent_output_needs_a_second_output() {
        assert_eq!(adjacent_output(0, 0, true), None);
        assert_eq!(adjacent_output(1, 0, false), None);
        assert_eq!(adjacent_output(2, 2, true), None);
    }
}
