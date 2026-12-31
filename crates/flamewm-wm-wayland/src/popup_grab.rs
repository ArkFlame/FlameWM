//! Explicit xdg popup grabs: keyboard capture for a menu chain, outside-press dismissal and release.
//!
//! A client asks for a grab with `xdg_popup.grab`. Smithay's [`PopupManager::grab_popup`] records
//! the chain and returns a [`PopupGrab`]; the WM installs a keyboard grab on it so keys reach the
//! popup, and keeps the grab here so an outside press can dismiss the chain topmost-first.
//! Modelled on `.vendor/smithay-master/anvil/src/shell/xdg.rs` (`grab`) and smithay's
//! `desktop/wayland/popup/grab.rs` (`PopupKeyboardGrab`, `ungrab`).

use smithay::desktop::{PopupGrab, PopupManager, PopupUngrabStrategy};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::IsAlive;
use smithay::wayland::compositor::get_parent;

use crate::state::State;

/// The popup grab in force and the toplevel or layer surface its chain hangs from.
pub struct PopupGrabState {
    pub grab: PopupGrab<State>,
    pub root: WlSurface,
}

/// A press outside the grabbed popup tree dismisses the grab. A release never does, and neither
/// does an inside press: the menu keeps its own clicks. No grab means nothing to dismiss.
pub(crate) fn press_dismisses_grab(
    grab_active: bool,
    pressed: bool,
    inside_popup_tree: bool,
) -> bool {
    grab_active && pressed && !inside_popup_tree
}

/// The shell's panel: it hosts the Start button, whose release is the opener. A dismiss sent for
/// the panel press can arrive after that release (the X11 release reaches the shell directly, the
/// dismiss goes over the control bus), reopen Start and then close it again, so a fast click on
/// Start did nothing (issue #532).
const SHELL_PANEL_TITLE: &str = "FlameWM panel";

/// A press outside the shell's Start surfaces asks the shell to close Start. Native Wayland
/// clients never reach the shell's X11 surfaces, so the shell cannot see these presses itself.
/// `target_title` is the X11 title of the window under the pointer, `None` for the desktop or
/// a native client. Releases and locked sessions never dismiss. Presses on the panel or on any
/// shell menu (Start, its flyout, the task menu, the desktop menu) never dismiss: the shell's
/// dismiss closes every transient, so a press on a menu row would close that menu before its
/// release activates the row (issue #658).
pub(crate) fn press_dismisses_shell_start(
    pressed: bool,
    session_locked: bool,
    target_title: Option<&str>,
) -> bool {
    let shell_owned =
        target_title.is_some_and(|t| t == SHELL_PANEL_TITLE || SHELL_MENU_TITLES.contains(&t));
    pressed && !session_locked && !shell_owned
}

/// X11 titles of the shell's click-opened menus: Start and its flyout, the taskbar task menu and the
/// desktop context menu. Each closes on Escape, so each takes the keyboard like an `xdg_popup` grab
/// does (`KWin` leaves menus to the client's popup grab; these override-redirect windows have none).
/// A press on one of them is never an outside press (see `press_dismisses_shell_start`).
const SHELL_MENU_TITLES: [&str; 4] = [
    "FlameWM start",
    "FlameWM start flyout",
    "FlameWM task menu",
    "FlameWM desktop menu",
];

/// Whether a newly mapped override-redirect window with `title` takes the keyboard while a managed
/// window is focused. Other popups (launcher, OSD, notifications) leave the focused window its keys.
pub(crate) fn menu_takes_keyboard(title: &str) -> bool {
    SHELL_MENU_TITLES.contains(&title)
}

/// The popup that owns the keyboard among `popups` (oldest first): the newest one, or with a focused
/// window the newest shell menu, so a tooltip or OSD above an open menu does not hide it.
pub(crate) fn newest_keyboard_popup<T>(
    popups: impl DoubleEndedIterator<Item = T>,
    title: impl Fn(&T) -> String,
    window_focused: bool,
) -> Option<T> {
    popups
        .rev()
        .find(|popup| !window_focused || menu_takes_keyboard(&title(popup)))
}

/// Whether any live popup other than `except` is still tracked under `root`.
fn has_live_popups(root: &WlSurface, except: Option<&WlSurface>) -> bool {
    PopupManager::popups_for_surface(root)
        .any(|(popup, _)| popup.alive() && !except.is_some_and(|gone| popup.wl_surface() == gone))
}

/// True when `focus` is a popup of the chain under `root`, or a subsurface of one.
fn in_popup_tree(root: &WlSurface, focus: &WlSurface) -> bool {
    let mut current = Some(focus.clone());
    while let Some(surface) = current {
        if PopupManager::popups_for_surface(root).any(|(popup, _)| popup.wl_surface() == &surface) {
            return true;
        }
        current = get_parent(&surface);
    }
    false
}

/// Whether a keyboard focus on a surface that is `being_removed` or already dead must move away.
fn focus_is_stranded(alive: bool, being_removed: bool) -> bool {
    !alive || being_removed
}

/// Sends `popup_done` to every live popup tracked under `root` and removes it from the tree. Children
/// come before parents, and each dismissal takes its subtree out of the tree, so each popup is told once.
fn dismiss_all_popups(root: &WlSurface) {
    for (popup, _) in PopupManager::popups_for_surface(root) {
        let _ = PopupManager::dismiss_popup(root, &popup);
    }
}

/// Ungrabs the chain topmost-first. Each `Topmost` ungrab dismisses one grabbed popup with its whole
/// subtree: smithay's `PopupNode::send_done` sends `popup_done` to every popup in that subtree, children
/// first, and removes the subtree from the tree (`third_party/smithay/src/desktop/wayland/popup/manager.rs`,
/// `PopupNode::dismiss_popup`). A submenu or tooltip hanging off a grabbed popup is therefore told once,
/// by that call; nothing here sends it again. The loop ends when the root comes back, and `ungrab`
/// returns `None` once the root is dead, so it never spins. Shared by a dismissal and a lock, which
/// differ only in what they do with keyboard focus afterwards.
fn ungrab_chain(mut state: PopupGrabState) {
    while let Some(next) = state.grab.ungrab(PopupUngrabStrategy::Topmost) {
        if next == state.root {
            break;
        }
    }
}

impl State {
    /// Runs on every pointer button. An outside press dismisses the chain; a grab whose popups
    /// are all gone is released. The press itself is not consumed, so a titlebar drag or a click on
    /// the desktop still acts on the same press.
    pub(crate) fn popup_grab_on_button(&mut self, pressed: bool, focus: Option<&WlSurface>) {
        let Some(state) = self.popup_grab.as_ref() else {
            return;
        };
        if !has_live_popups(&state.root, None) {
            self.release_popup_grab();
            return;
        }
        let inside = focus.is_some_and(|surface| in_popup_tree(&state.root, surface));
        if press_dismisses_grab(true, pressed, inside) {
            self.dismiss_popup_grab();
        }
    }

    /// X11 title of the window owning `surface`. Override-redirect windows (the Start rail and
    /// flyout) live in `unmanaged`, not in the managed `x11` list, so both are searched.
    fn x11_title_for_surface(&self, surface: &WlSurface) -> Option<String> {
        self.window_for_surface(surface)
            .and_then(|id| self.x11_window(id))
            .or_else(|| {
                self.unmanaged
                    .iter()
                    .map(|entry| &entry.surface)
                    .find(|x11| x11.wl_surface().as_ref() == Some(surface))
            })
            .map(smithay::xwayland::X11Surface::title)
    }

    /// Records a press that the shell must treat as an outside click on its Start surfaces. The
    /// control loop drains the flag into one `TransientDismissRequested` signal; the press itself
    /// is not consumed here.
    pub(crate) fn note_shell_dismiss_press(&mut self, pressed: bool, focus: Option<&WlSurface>) {
        if !pressed {
            return;
        }
        let title = focus.and_then(|surface| self.x11_title_for_surface(surface));
        if press_dismisses_shell_start(pressed, self.session_locked, title.as_deref()) {
            self.shell_dismiss_pending = true;
        }
    }

    /// Runs when a popup resource is destroyed by its client. The grab ends once no other live
    /// popup remains under the same root, and keyboard focus returns to the window.
    pub(crate) fn popup_grab_on_destroy(&mut self, destroyed: &WlSurface) {
        let Some(state) = self.popup_grab.as_ref() else {
            return;
        };
        if !has_live_popups(&state.root, Some(destroyed)) {
            self.release_popup_grab();
        }
    }

    /// Dismisses the chain topmost-first and hands keyboard focus back to the focused window.
    pub(crate) fn dismiss_popup_grab(&mut self) {
        let Some(state) = self.popup_grab.take() else {
            return;
        };
        ungrab_chain(state);
        self.restore_keyboard_focus();
    }

    /// Dismisses the chain when it hangs from `root`, which is being destroyed or hidden. A dead
    /// root can never receive the key that would dismiss the menu, so the chain ends now.
    pub(crate) fn dismiss_popup_grab_rooted_at(&mut self, root: &WlSurface) {
        if self
            .popup_grab
            .as_ref()
            .is_some_and(|grab| &grab.root == root)
        {
            self.dismiss_popup_grab();
        }
    }

    /// Dismisses a popup grab whose root window is no longer on screen (minimised or moved to
    /// another workspace by a shortcut or control command), so keys do not stay on an invisible
    /// menu until an outside click.
    pub(crate) fn dismiss_popup_grab_if_root_hidden(&mut self) {
        let Some(root) = self.popup_grab.as_ref().map(|grab| grab.root.clone()) else {
            return;
        };
        if let Some(id) = self.window_for_surface(&root)
            && self.model.is_hidden(id)
        {
            self.dismiss_popup_grab();
        }
    }

    /// Ends a chain that smithay no longer holds (`has_ended`: its grabbed popups are all gone) before a
    /// new grab starts. Left in place it would overwrite the state and orphan its live popups on another
    /// root, which no later outside press or root event would reach. Its keyboard grab would also refuse
    /// the new grab. A chain smithay still holds stays as it is: a grab from another root then fails with
    /// smithay's `NotTheTopmostPopup`, which is what the protocol asks for.
    pub(crate) fn end_stale_popup_chain(&mut self, new_root: &WlSurface) {
        // A destroyed grabbed popup stays in smithay's active list until `cleanup`, so `has_ended` would
        // report a dead chain as live. Prune first, as smithay's own `grab` does.
        self.popups.cleanup();
        let Some(state) = self.popup_grab.take_if(|state| state.grab.has_ended()) else {
            return;
        };
        // A dead root has no readable popup tree (`with_states` unwraps the surface's user data).
        if state.root != *new_root && state.root.alive() {
            dismiss_all_popups(&state.root);
        }
        if let Some(keyboard) = self.seat.get_keyboard()
            && keyboard.is_grabbed()
        {
            keyboard.unset_grab(self);
        }
    }

    /// Drops the grab without dismissing anything (every popup is already gone).
    pub(crate) fn release_popup_grab(&mut self) {
        if self.popup_grab.take().is_some() {
            self.restore_keyboard_focus();
        }
    }

    /// Ends the popup chain for a lock that is about to start. Popups get `popup_done` as on a
    /// dismissal, the keyboard grab is removed, and keyboard focus is left empty: `new_surface`
    /// gives it to the lock surface, and until then no client receives keys. Unlike
    /// `dismiss_popup_grab` it never refocuses a window, which would hand keys to an app mid-lock.
    pub(crate) fn dismiss_popup_grab_for_lock(&mut self) {
        if let Some(state) = self.popup_grab.take() {
            ungrab_chain(state);
        }
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.unset_grab(self);
        }
        self.set_keyboard_focus_with_x11(None, None);
    }

    /// Hands keyboard focus back to the focused managed window after a menu that took it has closed.
    /// A no-op when the window already holds the keyboard, so user focus changes made meanwhile stay.
    pub(crate) fn return_focus_from_menu(&mut self) {
        let Some(id) = self.focused else {
            return;
        };
        let Some(surface) = self.window_wl_surface(id) else {
            return;
        };
        let holds = self
            .seat
            .get_keyboard()
            .is_some_and(|keyboard| keyboard.current_focus().as_ref() == Some(&surface));
        if holds {
            return;
        }
        let x11 = self.x11_window(id).cloned();
        self.set_keyboard_focus_with_x11(Some(surface), x11);
    }

    /// Moves the keyboard off a surface that is going away (`removed`) or already gone. A dead surface
    /// receives no `wl_keyboard` events, so `XWayland` never sees the release of a held key and
    /// autorepeats it forever (Escape closing a menu). Entering a live surface makes it let go.
    pub(crate) fn rehome_keyboard_focus(&mut self, removed: Option<&WlSurface>) {
        let Some(held) = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus())
        else {
            return;
        };
        if !focus_is_stranded(held.alive(), removed == Some(&held))
            || self.pin_focus_to_lock()
            || self.pin_focus_to_exclusive_layer()
        {
            return;
        }
        let managed = self.focused.and_then(|id| {
            let surface = self.window_wl_surface(id)?;
            Some((surface, self.x11_window(id).cloned()))
        });
        // A shell menu that is still open keeps the keys: Start unmaps its flyout when a search
        // starts, and handing them to the focused window here would activate it mid-typing.
        let menu = newest_keyboard_popup(
            self.unmanaged
                .iter()
                .filter(|entry| !entry.below && entry.strut.is_none() && entry.surface.is_mapped()),
            |entry| entry.surface.title(),
            true,
        )
        .and_then(|entry| {
            let surface = entry.surface.wl_surface().filter(IsAlive::alive)?;
            Some((surface, Some(entry.surface.clone())))
        });
        // With no focused window the desktop takes it: XWayland only releases on entering a surface.
        let target = menu.or(managed).or_else(|| {
            self.unmanaged
                .iter()
                .filter(|entry| entry.below && entry.surface.is_mapped())
                .find_map(|entry| {
                    let surface = entry.surface.wl_surface().filter(IsAlive::alive)?;
                    Some((surface, Some(entry.surface.clone())))
                })
        });
        let (surface, x11) = target.unzip();
        self.set_keyboard_focus_with_x11(surface, x11.flatten());
    }

    /// Removes the popup keyboard grab and hands focus back to the focused window. The grab's own
    /// focus handling would otherwise leave keys on a popup that no longer exists.
    fn restore_keyboard_focus(&mut self) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        keyboard.unset_grab(self);
        if self.pin_focus_to_lock() || self.pin_focus_to_exclusive_layer() {
            return;
        }
        let surface = self.focused.and_then(|id| self.window_wl_surface(id));
        let x11 = self.focused.and_then(|id| self.x11_window(id)).cloned();
        // Shared path: seat focus, X input focus (never deduped) and the latch move together.
        self.set_keyboard_focus_with_x11(surface, x11);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        focus_is_stranded, menu_takes_keyboard, newest_keyboard_popup, press_dismisses_grab,
        press_dismisses_shell_start,
    };

    /// Start stays the keyboard owner after its flyout unmaps, also under a newer tooltip.
    #[test]
    fn open_menu_keeps_the_keyboard_over_the_focused_window() {
        let popups = ["FlameWM start", "FlameWM taskbar tip"];
        let owner = |focused| {
            newest_keyboard_popup(popups.iter(), |title| (**title).to_owned(), focused).copied()
        };
        assert_eq!(owner(true), Some("FlameWM start"));
        assert_eq!(owner(false), Some("FlameWM taskbar tip"));
    }

    #[test]
    fn keyboard_focus_is_rehomed_from_a_dying_surface_only() {
        assert!(focus_is_stranded(false, false));
        assert!(focus_is_stranded(true, true));
        assert!(!focus_is_stranded(true, false));
    }

    #[test]
    fn outside_press_under_grab_dismisses() {
        assert!(press_dismisses_grab(true, true, false));
    }

    #[test]
    fn shell_menus_take_keyboard_over_a_focused_window() {
        assert!(menu_takes_keyboard("FlameWM start"));
        assert!(menu_takes_keyboard("FlameWM start flyout"));
        assert!(menu_takes_keyboard("FlameWM task menu"));
        assert!(menu_takes_keyboard("FlameWM desktop menu"));
    }

    #[test]
    fn other_popups_and_client_windows_never_steal_a_focused_keyboard() {
        assert!(!menu_takes_keyboard("FlameWM launcher"));
        assert!(!menu_takes_keyboard("FlameWM clipboard history"));
        assert!(!menu_takes_keyboard("FlameWM OSD"));
        assert!(!menu_takes_keyboard("FlameWM panel"));
        assert!(!menu_takes_keyboard("Terminal"));
        assert!(!menu_takes_keyboard(""));
    }

    #[test]
    fn press_on_client_window_or_desktop_dismisses_shell_start() {
        assert!(press_dismisses_shell_start(true, false, Some("Terminal")));
        assert!(press_dismisses_shell_start(true, false, None));
        assert!(press_dismisses_shell_start(
            true,
            false,
            Some("FlameWM dock")
        ));
    }

    #[test]
    fn press_on_start_rail_flyout_or_panel_keeps_start() {
        assert!(!press_dismisses_shell_start(
            true,
            false,
            Some("FlameWM start")
        ));
        assert!(!press_dismisses_shell_start(
            true,
            false,
            Some("FlameWM start flyout")
        ));
        // The Start button lives on the panel: its release is the opener, so the press must not
        // send a dismiss that can race that release (issue #532).
        assert!(!press_dismisses_shell_start(
            true,
            false,
            Some("FlameWM panel")
        ));
    }

    /// A row press on the taskbar task menu or the desktop menu must not send the shell a dismiss:
    /// the dismiss closes every transient, so the menu would close before its release activates
    /// the row (issue #658). The check is by window title, so it does not depend on the output
    /// the menu opened on.
    #[test]
    fn press_on_task_or_desktop_menu_row_keeps_shell_menus_open() {
        assert!(!press_dismisses_shell_start(
            true,
            false,
            Some("FlameWM task menu")
        ));
        assert!(!press_dismisses_shell_start(
            true,
            false,
            Some("FlameWM desktop menu")
        ));
    }

    #[test]
    fn press_outside_every_shell_menu_still_dismisses() {
        assert!(press_dismisses_shell_start(true, false, Some("Terminal")));
        assert!(press_dismisses_shell_start(
            true,
            false,
            Some("FlameWM launcher")
        ));
        assert!(press_dismisses_shell_start(true, false, None));
    }

    #[test]
    fn release_or_locked_session_never_dismisses_shell_start() {
        assert!(!press_dismisses_shell_start(false, false, None));
        assert!(!press_dismisses_shell_start(true, true, None));
    }

    #[test]
    fn inside_press_keeps_grab() {
        assert!(!press_dismisses_grab(true, true, true));
    }

    #[test]
    fn release_never_dismisses() {
        assert!(!press_dismisses_grab(true, false, false));
        assert!(!press_dismisses_grab(true, false, true));
    }

    #[test]
    fn no_grab_means_nothing_to_dismiss() {
        assert!(!press_dismisses_grab(false, true, false));
    }
}
