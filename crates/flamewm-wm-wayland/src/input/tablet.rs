//! Graphic-tablet tools: proximity, tip, axes, barrel buttons and tool motion.
//!
//! The tablet and its tools are advertised to clients through `TabletManagerState`, which
//! `protocols/compat.rs` creates. A tool's focus follows the pointer hit path: a tool hovering over a
//! window is delivered to that window's surface. A tip press also moves keyboard focus, as a pointer
//! press does. Tool cursor images are not drawn (`TabletSeatHandler::tablet_tool_image` keeps its
//! default).

use smithay::backend::input::{
    Device, DeviceCapability, InputBackend, ProximityState, TabletToolAxisEvent,
    TabletToolButtonEvent, TabletToolDescriptor, TabletToolProximityEvent, TabletToolTipEvent,
    TabletToolTipState,
};
use smithay::utils::SERIAL_COUNTER;
use smithay::wayland::tablet_manager::{TabletDescriptor, TabletSeatTrait, TabletToolHandle};

use crate::state::State;

/// What a proximity event does once the target is resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProximityPlan {
    /// Enter proximity over a surface, through a known tablet.
    Enter,
    /// Leave proximity. Always delivered, so a tool never stays latched to a stale surface.
    Leave,
    /// Entering without a surface or a tablet: smithay needs both, so the event is dropped.
    Ignore,
}

/// Decides the proximity action. `entering` is true for `ProximityState::In`.
pub(crate) fn proximity_plan(entering: bool, has_focus: bool, has_tablet: bool) -> ProximityPlan {
    match (entering, has_focus && has_tablet) {
        (true, true) => ProximityPlan::Enter,
        (true, false) => ProximityPlan::Ignore,
        (false, _) => ProximityPlan::Leave,
    }
}

/// An axis value forwarded only when its `has_changed` flag is set. Unchanged axes are not resent.
pub(crate) fn changed<T>(has_changed: bool, value: T) -> Option<T> {
    has_changed.then_some(value)
}

impl State {
    /// Advertises a tablet on the first tablet-tool device. Idempotent per descriptor.
    pub(super) fn on_tablet_device_added<D: Device>(&mut self, device: &D) {
        if !device.has_capability(DeviceCapability::TabletTool) {
            return;
        }
        let descriptor = TabletDescriptor::from(device);
        let seat = self.seat.tablet_seat();
        if seat.get_tablet(&descriptor).is_none() {
            let dh = self.display.clone();
            seat.add_tablet::<State>(&dh, &descriptor);
        }
    }

    /// Removes a tablet; once no tablet remains, the seat drops its tools too.
    pub(super) fn on_tablet_device_removed<D: Device>(&mut self, device: &D) {
        if !device.has_capability(DeviceCapability::TabletTool) {
            return;
        }
        let seat = self.seat.tablet_seat();
        seat.remove_tablet(&TabletDescriptor::from(device));
        if seat.count_tablets() == 0 {
            seat.clear_tools();
        }
    }

    /// The seat's handle for `descriptor`, creating the tool on first sight.
    fn tablet_tool_or_add(&mut self, descriptor: &TabletToolDescriptor) -> TabletToolHandle {
        let seat = self.seat.tablet_seat();
        match seat.get_tool(descriptor) {
            Some(tool) => tool,
            None => {
                let dh = self.display.clone();
                seat.add_tool::<State>(self, &dh, descriptor)
            }
        }
    }

    pub(super) fn on_tablet_proximity<I: InputBackend>(
        &mut self,
        event: &impl TabletToolProximityEvent<I>,
    ) {
        let location = event.position_transformed(self.output_size);
        let entering = matches!(event.state(), ProximityState::In);
        let tool = self.tablet_tool_or_add(&event.tool());
        let tablet = self
            .seat
            .tablet_seat()
            .get_tablet(&TabletDescriptor::from(&event.device()));
        let target = self.pointer_target(location);
        let plan = proximity_plan(entering, target.focus.is_some(), tablet.is_some());
        let serial = SERIAL_COUNTER.next_serial();
        let time = event.time_msec();
        match (plan, target.focus, tablet) {
            (ProximityPlan::Enter, Some(focus), Some(tablet)) => {
                tool.proximity_in(location, focus, &tablet, serial, time);
            }
            (ProximityPlan::Leave, _, _) => tool.proximity_out(time),
            _ => {}
        }
    }

    pub(super) fn on_tablet_axis<I: InputBackend>(&mut self, event: &impl TabletToolAxisEvent<I>) {
        let Some(tool) = self.seat.tablet_seat().get_tool(&event.tool()) else {
            return;
        };
        // Axis state goes out first; the tool motion below closes the frame.
        if let Some(pressure) = changed(event.pressure_has_changed(), event.pressure()) {
            tool.pressure(pressure);
        }
        if let Some(distance) = changed(event.distance_has_changed(), event.distance()) {
            tool.distance(distance);
        }
        if event.tilt_x_has_changed() || event.tilt_y_has_changed() {
            tool.tilt((event.tilt_x(), event.tilt_y()));
        }
        if let Some(rotation) = changed(event.rotation_has_changed(), event.rotation()) {
            tool.rotation(rotation);
        }
        if let Some(slider) = changed(event.slider_has_changed(), event.slider_position()) {
            tool.slider_position(slider);
        }
        if event.wheel_has_changed() {
            tool.wheel(event.wheel_delta(), event.wheel_delta_discrete());
        }

        let location = event.position_transformed(self.output_size);
        let target = self.pointer_target(location);
        let tablet = self
            .seat
            .tablet_seat()
            .get_tablet(&TabletDescriptor::from(&event.device()));
        if let Some(tablet) = tablet {
            tool.motion(
                location,
                target.focus,
                &tablet,
                SERIAL_COUNTER.next_serial(),
                event.time_msec(),
            );
        }
    }

    pub(super) fn on_tablet_tip<I: InputBackend>(&mut self, event: &impl TabletToolTipEvent<I>) {
        let tool = self.tablet_tool_or_add(&event.tool());
        let time = event.time_msec();
        match event.tip_state() {
            TabletToolTipState::Down => {
                let location = event.position_transformed(self.output_size);
                let target = self.pointer_target(location);
                self.press_focus_at(target.managed_hit, target.scene_hit);
                tool.tip_down(SERIAL_COUNTER.next_serial(), time);
            }
            TabletToolTipState::Up => tool.tip_up(time),
        }
    }

    pub(super) fn on_tablet_button<I: InputBackend>(
        &mut self,
        event: &impl TabletToolButtonEvent<I>,
    ) {
        let tool = self.tablet_tool_or_add(&event.tool());
        tool.button(
            event.button(),
            event.button_state(),
            SERIAL_COUNTER.next_serial(),
            event.time_msec(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entering_needs_both_a_surface_and_a_tablet() {
        assert_eq!(proximity_plan(true, true, true), ProximityPlan::Enter);
        assert_eq!(proximity_plan(true, false, true), ProximityPlan::Ignore);
        assert_eq!(proximity_plan(true, true, false), ProximityPlan::Ignore);
        assert_eq!(proximity_plan(true, false, false), ProximityPlan::Ignore);
    }

    #[test]
    fn leaving_is_always_delivered() {
        assert_eq!(proximity_plan(false, false, false), ProximityPlan::Leave);
        assert_eq!(proximity_plan(false, true, true), ProximityPlan::Leave);
    }

    #[test]
    fn unchanged_axes_are_not_resent() {
        assert_eq!(changed(false, 0.75), None);
        assert_eq!(changed(true, 0.75), Some(0.75));
    }
}
