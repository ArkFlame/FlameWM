//! Window-manager actions for recognised touchpad swipes.
//!
//! `swipe.rs` classifies a gesture; this module decides what the classified gesture does. A
//! three-finger horizontal swipe steps the workspace grid, as `KWin`'s virtual desktop switcher does
//! (`.vendor/kwin-master/src/virtualdesktops.cpp`, `registerTouchpadSwipeShortcut`): a left swipe
//! reveals the workspace to the right, so it goes to the next one. Four-finger swipes, vertical
//! swipes and every other gesture stay with the clients that received the events.

use super::*;
use crate::input::swipe::SwipeDirection;
use flamewm_api::workspace::GridDirection;
use std::cell::Cell;

/// Whether three-finger swipes switch workspaces. Compiled-in default until the
/// `touchpadSwipeWorkspaces` setting is read through the settings store.
pub(super) const TOUCHPAD_SWIPE_WORKSPACES: bool = true;

/// Finger count that switches workspaces. Four-finger swipes are left to clients.
pub(super) const WORKSPACE_SWIPE_FINGERS: u32 = 3;

thread_local! {
    /// Finger count of the gesture in progress, recorded at swipe begin and read at swipe end.
    /// The classifier in `swipe.rs` only keeps the direction, so the count is kept here.
    static GESTURE_FINGERS: Cell<u32> = const { Cell::new(0) };
}

/// Records the finger count of a swipe that has just begun.
pub(super) fn begin_gesture(fingers: u32) {
    GESTURE_FINGERS.with(|cell| cell.set(fingers));
}

/// Takes the finger count of the swipe that has just ended, leaving zero behind.
pub(super) fn take_gesture_fingers() -> u32 {
    GESTURE_FINGERS.with(|cell| cell.replace(0))
}

/// Grid step a recognised swipe asks for, or `None` when it asks for no workspace change.
pub(super) fn workspace_swipe_step(
    fingers: u32,
    direction: SwipeDirection,
) -> Option<GridDirection> {
    if !TOUCHPAD_SWIPE_WORKSPACES || fingers != WORKSPACE_SWIPE_FINGERS {
        return None;
    }
    match direction {
        SwipeDirection::Left => Some(GridDirection::Right),
        SwipeDirection::Right => Some(GridDirection::Left),
        SwipeDirection::Up | SwipeDirection::Down => None,
    }
}

impl State {
    /// Runs the window-manager action for one recognised touchpad swipe. Only a workspace change is
    /// ever taken here, and it mirrors the keyboard workspace shortcuts: a missing neighbour is a
    /// no-op.
    pub(super) fn dispatch_swipe(&mut self, direction: SwipeDirection) {
        let fingers = take_gesture_fingers();
        let Some(step) = workspace_swipe_step(fingers, direction) else {
            tracing::debug!(?direction, fingers, "swipe recognised; no WM action bound");
            return;
        };
        if let Some(target) = self.model.workspace_step(step, self.workspace_wrap)
            && self.model.switch_workspace(target)
        {
            // Same as the keyboard workspace shortcut: a held window stays on its source desktop until release.
            self.refocus_holding_grab();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_finger_horizontal_swipes_step_the_grid() {
        // A left swipe reveals the next workspace, so it steps right in the grid (KWin's `left`).
        assert_eq!(
            workspace_swipe_step(3, SwipeDirection::Left),
            Some(GridDirection::Right)
        );
        assert_eq!(
            workspace_swipe_step(3, SwipeDirection::Right),
            Some(GridDirection::Left)
        );
    }

    #[test]
    fn other_finger_counts_and_vertical_swipes_have_no_workspace_action() {
        assert_eq!(workspace_swipe_step(4, SwipeDirection::Left), None);
        assert_eq!(workspace_swipe_step(4, SwipeDirection::Right), None);
        assert_eq!(workspace_swipe_step(3, SwipeDirection::Up), None);
        assert_eq!(workspace_swipe_step(3, SwipeDirection::Down), None);
        assert_eq!(workspace_swipe_step(0, SwipeDirection::Left), None);
    }

    #[test]
    fn gesture_fingers_are_taken_once_per_swipe() {
        begin_gesture(3);
        assert_eq!(take_gesture_fingers(), 3);
        assert_eq!(
            take_gesture_fingers(),
            0,
            "a swipe end without a begin reads zero"
        );
    }
}
