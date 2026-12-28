//! Touch contacts: the seat's touch capability, per-contact focus and the touch event stream.
//!
//! libinput reports each contact as down, motion, up or cancel, and closes a set of simultaneous
//! contacts with a frame. A contact's focus is resolved once, on down, through the pointer hit path
//! (`pointer_target`). smithay's touch grab keeps that focus for the contact's later motion and up
//! events, so a finger that slides off its window keeps feeding the same client.
//! Touch does not drive titlebar buttons, resize or move grabs: those stay pointer-only.

use smithay::backend::input::{
    Device, DeviceCapability, InputBackend, TouchCancelEvent, TouchDownEvent, TouchFrameEvent,
    TouchMotionEvent, TouchUpEvent,
};
use smithay::input::touch::{DownEvent, MotionEvent, UpEvent};
use smithay::utils::SERIAL_COUNTER;

use crate::model::{Hit, WindowId};
use crate::state::State;

/// Whether a device adds the touch capability to the seat. The seat advertises touch once, on the
/// first touch-capable device, and never withdraws it.
pub(crate) const fn adds_touch_capability(device_has_touch: bool, seat_has_touch: bool) -> bool {
    device_has_touch && !seat_has_touch
}

/// The window a press on `hit` raises and focuses: a client surface or a titlebar. Decoration
/// buttons and resize edges leave focus where it is.
pub(crate) fn touch_focus_window(hit: Option<Hit>) -> Option<WindowId> {
    match hit {
        Some(Hit::Client(id) | Hit::Titlebar(id)) => Some(id),
        Some(Hit::Button(..) | Hit::Resize(_)) | None => None,
    }
}

impl State {
    /// Moves keyboard focus for a press that resolved to `hit`, following the pointer press rules in
    /// `buttons.rs`: a window hit focuses that window, and a press on empty desktop clears focus
    /// unless the scene owns the point.
    pub(super) fn press_focus_at(&mut self, hit: Option<Hit>, scene_hit: bool) {
        match touch_focus_window(hit) {
            Some(id) => self.set_focus(Some(id)),
            None if !scene_hit => self.set_focus(None),
            None => {}
        }
    }

    /// Adds the touch capability on the first touch-capable device.
    pub(super) fn on_device_added<D: Device>(&mut self, device: &D) {
        let has_touch = device.has_capability(DeviceCapability::Touch);
        if adds_touch_capability(has_touch, self.seat.get_touch().is_some()) {
            self.seat.add_touch();
        }
    }

    pub(super) fn on_touch_down<I: InputBackend>(&mut self, event: &impl TouchDownEvent<I>) {
        let Some(handle) = self.seat.get_touch() else {
            return;
        };
        let location = event.position_transformed(self.output_size);
        let target = self.pointer_target(location);
        // A touch press follows the pointer press rules (`buttons.rs`): an outside press ends an open
        // popup chain and closes Start, and an on-demand or exclusive layer takes the keyboard. These run
        // before the window focus below, so a dismissed menu restores focus and the press then moves it.
        let press_focus = target.focus.as_ref().map(|(surface, _)| surface);
        self.popup_grab_on_button(true, press_focus);
        self.note_shell_dismiss_press(true, press_focus);
        self.focus_layer_on_press(press_focus);
        self.press_focus_at(target.managed_hit, target.scene_hit);
        handle.down(
            self,
            target.focus,
            &DownEvent {
                slot: event.slot(),
                location,
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time_msec(),
            },
        );
    }

    pub(super) fn on_touch_motion<I: InputBackend>(&mut self, event: &impl TouchMotionEvent<I>) {
        let Some(handle) = self.seat.get_touch() else {
            return;
        };
        let location = event.position_transformed(self.output_size);
        // The focus argument serves drag-and-drop targeting only; the contact keeps its down focus.
        // smithay's default touch grab drops it, so the hit test runs only while a grab is active
        // (a touch-started drag-and-drop). Motion is the highest-rate touch report.
        let focus = if handle.is_grabbed() {
            self.pointer_target(location).focus
        } else {
            None
        };
        handle.motion(
            self,
            focus,
            &MotionEvent {
                slot: event.slot(),
                location,
                time: event.time_msec(),
            },
        );
    }

    pub(super) fn on_touch_up<I: InputBackend>(&mut self, event: &impl TouchUpEvent<I>) {
        let Some(handle) = self.seat.get_touch() else {
            return;
        };
        handle.up(
            self,
            &UpEvent {
                slot: event.slot(),
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time_msec(),
            },
        );
    }

    pub(super) fn on_touch_frame<I: InputBackend>(&mut self, _event: &impl TouchFrameEvent<I>) {
        if let Some(handle) = self.seat.get_touch() {
            handle.frame(self);
        }
    }

    pub(super) fn on_touch_cancel<I: InputBackend>(&mut self, _event: &impl TouchCancelEvent<I>) {
        if let Some(handle) = self.seat.get_touch() {
            handle.cancel(self);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_touch_device_adds_the_capability() {
        assert!(adds_touch_capability(true, false));
    }

    #[test]
    fn capability_is_added_once_and_never_for_non_touch_devices() {
        assert!(!adds_touch_capability(true, true));
        assert!(!adds_touch_capability(false, false));
        assert!(!adds_touch_capability(false, true));
    }

    #[test]
    fn client_and_titlebar_hits_focus_their_window() {
        assert_eq!(touch_focus_window(Some(Hit::Client(7))), Some(7));
        assert_eq!(touch_focus_window(Some(Hit::Titlebar(9))), Some(9));
    }

    #[test]
    fn resize_edges_and_empty_desktop_do_not_move_focus() {
        assert_eq!(touch_focus_window(Some(Hit::Resize(3))), None);
        assert_eq!(touch_focus_window(None), None);
    }
}
