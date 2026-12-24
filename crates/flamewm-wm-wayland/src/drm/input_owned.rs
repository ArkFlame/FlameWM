//! Owned input events for the libinput thread, and the smithay backend that replays them into
//! `process_input`.
//!
//! libinput's event types borrow the libinput context and are not `Send`, so the input thread copies
//! every field it needs into the plain values below before it sends them. One [`Ev`] type serves every
//! associated event type of [`OwnedBackend`]; its [`Payload`] names the kind, and [`Ev::into_input_event`]
//! maps that kind onto the matching smithay [`InputEvent`] variant. Each kind smithay's libinput backend
//! surfaces has its own payload, so none is dropped. Tablet pad events are not surfaced, as before.
//!
//! An accessor asked for a payload of another kind returns a neutral value. `into_input_event` builds
//! each variant from the payload kind itself, so that never happens on the live path.

use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisRelativeDirection, AxisSource, ButtonState, Device,
    DeviceCapability, Event, GestureBeginEvent, GestureEndEvent, GestureHoldBeginEvent,
    GestureHoldEndEvent, GesturePinchBeginEvent, GesturePinchEndEvent, GesturePinchUpdateEvent,
    GestureSwipeBeginEvent, GestureSwipeEndEvent, GestureSwipeUpdateEvent, InputBackend,
    InputEvent, KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
    PointerMotionAbsoluteEvent, PointerMotionEvent, ProximityState, Switch, SwitchState,
    SwitchToggleEvent, TabletToolAxisEvent, TabletToolButtonEvent, TabletToolDescriptor,
    TabletToolEvent, TabletToolProximityEvent, TabletToolTipEvent, TabletToolTipState,
    TouchCancelEvent, TouchDownEvent, TouchEvent, TouchFrameEvent, TouchMotionEvent, TouchSlot,
    TouchUpEvent, UnusedEvent,
};
use smithay::input::keyboard::Keycode;

/// Bit for one device capability in [`DeviceInfo::caps`].
fn cap_bit(capability: DeviceCapability) -> u8 {
    match capability {
        DeviceCapability::Keyboard => 1 << 0,
        DeviceCapability::Pointer => 1 << 1,
        DeviceCapability::Touch => 1 << 2,
        DeviceCapability::TabletTool => 1 << 3,
        DeviceCapability::TabletPad => 1 << 4,
        DeviceCapability::Gesture => 1 << 5,
        DeviceCapability::Switch => 1 << 6,
    }
}

/// The descriptive part of a libinput device, copied on the input thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    /// Bit set of capabilities; see [`DeviceInfo::with_capability`].
    pub caps: u8,
    pub usb_id: Option<(u32, u32)>,
    pub syspath: Option<PathBuf>,
}

impl DeviceInfo {
    /// Adds `capability` to the set.
    #[must_use]
    pub fn with_capability(mut self, capability: DeviceCapability) -> Self {
        self.caps |= cap_bit(capability);
        self
    }
}

/// A device as the seat sees it. Equality and hashing use the device id, as for smithay's libinput
/// device, which is re-created on every hotplug.
#[derive(Debug, Clone)]
pub struct Dev(Arc<DeviceInfo>);

impl Dev {
    #[must_use]
    pub fn new(info: DeviceInfo) -> Self {
        Self(Arc::new(info))
    }

    #[cfg(test)]
    #[must_use]
    pub fn info(&self) -> &DeviceInfo {
        &self.0
    }
}

impl PartialEq for Dev {
    fn eq(&self, other: &Self) -> bool {
        self.0.id == other.0.id
    }
}

impl Eq for Dev {}

impl Hash for Dev {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.id.hash(state);
    }
}

impl Device for Dev {
    fn id(&self) -> String {
        self.0.id.clone()
    }

    fn name(&self) -> String {
        self.0.name.clone()
    }

    fn has_capability(&self, capability: DeviceCapability) -> bool {
        self.0.caps & cap_bit(capability) != 0
    }

    fn usb_id(&self) -> Option<(u32, u32)> {
        self.0.usb_id
    }

    fn syspath(&self) -> Option<PathBuf> {
        self.0.syspath.clone()
    }
}

/// Tablet tool position, axis values, and whether each one changed in this report. Position is
/// normalized, as libinput reports it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TabletAxes {
    pub x: f64,
    pub y: f64,
    pub delta_x: f64,
    pub delta_y: f64,
    pub distance: f64,
    pub distance_changed: bool,
    pub pressure: f64,
    pub pressure_changed: bool,
    pub slider: f64,
    pub slider_changed: bool,
    pub tilt_x: f64,
    pub tilt_x_changed: bool,
    pub tilt_y: f64,
    pub tilt_y_changed: bool,
    pub rotation: f64,
    pub rotation_changed: bool,
    pub wheel_delta: f64,
    pub wheel_delta_discrete: i32,
    pub wheel_changed: bool,
}

/// Which tablet tool event a [`Payload::Tablet`] is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TabletKind {
    Axis,
    Proximity(ProximityState),
    Tip(TabletToolTipState),
    Button {
        button: u32,
        seat_count: u32,
        state: ButtonState,
    },
}

/// Which touch event a [`Payload::Touch`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchKind {
    Down,
    Motion,
    Up,
    Cancel,
    Frame,
}

/// Which gesture event a [`Payload::Gesture`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GestureKind {
    SwipeBegin,
    SwipeUpdate,
    SwipeEnd,
    PinchBegin,
    PinchUpdate,
    PinchEnd,
    HoldBegin,
    HoldEnd,
}

/// What one libinput event carried. Every kind the seat consumes has a variant.
#[derive(Debug, Clone, PartialEq)]
pub enum Payload {
    DeviceAdded,
    DeviceRemoved,
    /// Evdev key code (`KEY_*`, without the xkb offset), its state, and the seat's pressed-key count.
    Key {
        code: u32,
        state: KeyState,
        count: u32,
    },
    Button {
        code: u32,
        state: ButtonState,
        count: u32,
    },
    /// Per-axis values indexed by [`axis_index`]; `v120` is the high-resolution wheel value.
    Axis {
        amount: [Option<f64>; 2],
        v120: [Option<f64>; 2],
        source: AxisSource,
        direction: [AxisRelativeDirection; 2],
    },
    /// Relative motion: accelerated and unaccelerated device deltas.
    Motion {
        dx: f64,
        dy: f64,
        udx: f64,
        udy: f64,
    },
    /// Absolute position, normalized to `0.0..=1.0` as libinput reports it.
    Absolute {
        x: f64,
        y: f64,
    },
    /// A touch event. Up, cancel and frame carry no position; the fields are zero.
    Touch {
        kind: TouchKind,
        slot: Option<u32>,
        x: f64,
        y: f64,
    },
    /// A gesture event. Fields a kind does not use are zero, and `scale` is `1.0` when unused.
    Gesture {
        kind: GestureKind,
        fingers: u32,
        cancelled: bool,
        dx: f64,
        dy: f64,
        scale: f64,
        rotation: f64,
    },
    /// Any tablet tool event. Every tablet event also carries the tool axes, because smithay's
    /// `TabletToolEvent` trait (which each of them implements) includes all of them.
    Tablet {
        tool: TabletToolDescriptor,
        axes: TabletAxes,
        kind: TabletKind,
    },
    /// A switch toggle: the switch (`None` for a switch libinput does not name) and its new state.
    Switch {
        switch: Option<Switch>,
        state: SwitchState,
    },
}

/// Index of an axis in the two-element arrays of [`Payload::Axis`].
#[must_use]
pub fn axis_index(axis: Axis) -> usize {
    match axis {
        Axis::Horizontal => 0,
        Axis::Vertical => 1,
    }
}

/// One owned input event: the device, libinput's microsecond timestamp, and the payload.
#[derive(Debug, Clone, PartialEq)]
pub struct Ev {
    pub device: Dev,
    pub time_usec: u64,
    pub data: Payload,
}

impl Ev {
    /// The smithay event this payload is. Consumes the event: the device and payload move into it.
    #[must_use]
    pub fn into_input_event(self) -> InputEvent<OwnedBackend> {
        match self.data {
            Payload::DeviceAdded => InputEvent::DeviceAdded {
                device: self.device,
            },
            Payload::DeviceRemoved => InputEvent::DeviceRemoved {
                device: self.device,
            },
            Payload::Key { .. } => InputEvent::Keyboard { event: self },
            Payload::Button { .. } => InputEvent::PointerButton { event: self },
            Payload::Axis { .. } => InputEvent::PointerAxis { event: self },
            Payload::Motion { .. } => InputEvent::PointerMotion { event: self },
            Payload::Absolute { .. } => InputEvent::PointerMotionAbsolute { event: self },
            Payload::Touch { kind, .. } => match kind {
                TouchKind::Down => InputEvent::TouchDown { event: self },
                TouchKind::Motion => InputEvent::TouchMotion { event: self },
                TouchKind::Up => InputEvent::TouchUp { event: self },
                TouchKind::Cancel => InputEvent::TouchCancel { event: self },
                TouchKind::Frame => InputEvent::TouchFrame { event: self },
            },
            Payload::Gesture { kind, .. } => match kind {
                GestureKind::SwipeBegin => InputEvent::GestureSwipeBegin { event: self },
                GestureKind::SwipeUpdate => InputEvent::GestureSwipeUpdate { event: self },
                GestureKind::SwipeEnd => InputEvent::GestureSwipeEnd { event: self },
                GestureKind::PinchBegin => InputEvent::GesturePinchBegin { event: self },
                GestureKind::PinchUpdate => InputEvent::GesturePinchUpdate { event: self },
                GestureKind::PinchEnd => InputEvent::GesturePinchEnd { event: self },
                GestureKind::HoldBegin => InputEvent::GestureHoldBegin { event: self },
                GestureKind::HoldEnd => InputEvent::GestureHoldEnd { event: self },
            },
            Payload::Tablet { kind, .. } => match kind {
                TabletKind::Axis => InputEvent::TabletToolAxis { event: self },
                TabletKind::Proximity(_) => InputEvent::TabletToolProximity { event: self },
                TabletKind::Tip(_) => InputEvent::TabletToolTip { event: self },
                TabletKind::Button { .. } => InputEvent::TabletToolButton { event: self },
            },
            Payload::Switch { .. } => InputEvent::SwitchToggle { event: self },
        }
    }
}

/// The smithay backend the owned events are replayed through.
#[derive(Debug)]
pub struct OwnedBackend;

impl InputBackend for OwnedBackend {
    type Device = Dev;
    type KeyboardKeyEvent = Ev;
    type PointerAxisEvent = Ev;
    type PointerButtonEvent = Ev;
    type PointerMotionEvent = Ev;
    type PointerMotionAbsoluteEvent = Ev;
    type GestureSwipeBeginEvent = Ev;
    type GestureSwipeUpdateEvent = Ev;
    type GestureSwipeEndEvent = Ev;
    type GesturePinchBeginEvent = Ev;
    type GesturePinchUpdateEvent = Ev;
    type GesturePinchEndEvent = Ev;
    type GestureHoldBeginEvent = Ev;
    type GestureHoldEndEvent = Ev;
    type TouchDownEvent = Ev;
    type TouchUpEvent = Ev;
    type TouchMotionEvent = Ev;
    type TouchCancelEvent = Ev;
    type TouchFrameEvent = Ev;
    type TabletToolAxisEvent = Ev;
    type TabletToolProximityEvent = Ev;
    type TabletToolTipEvent = Ev;
    type TabletToolButtonEvent = Ev;
    type SwitchToggleEvent = Ev;
    type SpecialEvent = UnusedEvent;
}

impl Event<OwnedBackend> for Ev {
    fn time(&self) -> u64 {
        self.time_usec
    }

    fn device(&self) -> Dev {
        self.device.clone()
    }
}

impl KeyboardKeyEvent<OwnedBackend> for Ev {
    fn key_code(&self) -> Keycode {
        // xkb keycodes are evdev codes plus 8, as smithay's libinput backend converts them.
        match self.data {
            Payload::Key { code, .. } => Keycode::from(code + 8),
            _ => Keycode::from(0u32),
        }
    }

    fn state(&self) -> KeyState {
        match self.data {
            Payload::Key { state, .. } => state,
            _ => KeyState::Released,
        }
    }

    fn count(&self) -> u32 {
        match self.data {
            Payload::Key { count, .. } => count,
            _ => 0,
        }
    }
}

impl PointerButtonEvent<OwnedBackend> for Ev {
    fn button_code(&self) -> u32 {
        match self.data {
            Payload::Button { code, .. } => code,
            _ => 0,
        }
    }

    fn state(&self) -> ButtonState {
        match self.data {
            Payload::Button { state, .. } => state,
            _ => ButtonState::Released,
        }
    }
}

impl PointerAxisEvent<OwnedBackend> for Ev {
    fn amount(&self, axis: Axis) -> Option<f64> {
        match self.data {
            Payload::Axis { amount, .. } => amount[axis_index(axis)],
            _ => None,
        }
    }

    fn amount_v120(&self, axis: Axis) -> Option<f64> {
        match self.data {
            Payload::Axis { v120, .. } => v120[axis_index(axis)],
            _ => None,
        }
    }

    fn source(&self) -> AxisSource {
        match self.data {
            Payload::Axis { source, .. } => source,
            _ => AxisSource::Wheel,
        }
    }

    fn relative_direction(&self, axis: Axis) -> AxisRelativeDirection {
        match self.data {
            Payload::Axis { direction, .. } => direction[axis_index(axis)],
            _ => AxisRelativeDirection::Identical,
        }
    }
}

impl PointerMotionEvent<OwnedBackend> for Ev {
    fn delta_x(&self) -> f64 {
        match self.data {
            Payload::Motion { dx, .. } => dx,
            _ => 0.0,
        }
    }

    fn delta_y(&self) -> f64 {
        match self.data {
            Payload::Motion { dy, .. } => dy,
            _ => 0.0,
        }
    }

    fn delta_x_unaccel(&self) -> f64 {
        match self.data {
            Payload::Motion { udx, .. } => udx,
            _ => 0.0,
        }
    }

    fn delta_y_unaccel(&self) -> f64 {
        match self.data {
            Payload::Motion { udy, .. } => udy,
            _ => 0.0,
        }
    }
}

impl AbsolutePositionEvent<OwnedBackend> for Ev {
    fn x(&self) -> f64 {
        match self.data {
            Payload::Absolute { x, .. } | Payload::Touch { x, .. } => x,
            Payload::Tablet { axes, .. } => axes.x,
            _ => 0.0,
        }
    }

    fn y(&self) -> f64 {
        match self.data {
            Payload::Absolute { y, .. } | Payload::Touch { y, .. } => y,
            Payload::Tablet { axes, .. } => axes.y,
            _ => 0.0,
        }
    }

    fn x_transformed(&self, width: i32) -> f64 {
        self.x() * f64::from(width)
    }

    fn y_transformed(&self, height: i32) -> f64 {
        self.y() * f64::from(height)
    }
}

impl PointerMotionAbsoluteEvent<OwnedBackend> for Ev {}

impl GestureBeginEvent<OwnedBackend> for Ev {
    fn fingers(&self) -> u32 {
        match self.data {
            Payload::Gesture { fingers, .. } => fingers,
            _ => 0,
        }
    }
}

impl GestureEndEvent<OwnedBackend> for Ev {
    fn cancelled(&self) -> bool {
        match self.data {
            Payload::Gesture { cancelled, .. } => cancelled,
            _ => false,
        }
    }
}

impl GestureSwipeBeginEvent<OwnedBackend> for Ev {}
impl GestureSwipeEndEvent<OwnedBackend> for Ev {}
impl GesturePinchBeginEvent<OwnedBackend> for Ev {}
impl GesturePinchEndEvent<OwnedBackend> for Ev {}
impl GestureHoldBeginEvent<OwnedBackend> for Ev {}
impl GestureHoldEndEvent<OwnedBackend> for Ev {}

impl GestureSwipeUpdateEvent<OwnedBackend> for Ev {
    fn delta_x(&self) -> f64 {
        match self.data {
            Payload::Gesture { dx, .. } => dx,
            _ => 0.0,
        }
    }

    fn delta_y(&self) -> f64 {
        match self.data {
            Payload::Gesture { dy, .. } => dy,
            _ => 0.0,
        }
    }
}

impl GesturePinchUpdateEvent<OwnedBackend> for Ev {
    fn delta_x(&self) -> f64 {
        match self.data {
            Payload::Gesture { dx, .. } => dx,
            _ => 0.0,
        }
    }

    fn delta_y(&self) -> f64 {
        match self.data {
            Payload::Gesture { dy, .. } => dy,
            _ => 0.0,
        }
    }

    fn scale(&self) -> f64 {
        match self.data {
            Payload::Gesture { scale, .. } => scale,
            _ => 1.0,
        }
    }

    fn rotation(&self) -> f64 {
        match self.data {
            Payload::Gesture { rotation, .. } => rotation,
            _ => 0.0,
        }
    }
}

impl TouchEvent<OwnedBackend> for Ev {
    fn slot(&self) -> TouchSlot {
        match self.data {
            Payload::Touch { slot, .. } => TouchSlot::from(slot),
            _ => TouchSlot::from(None),
        }
    }
}

impl TouchDownEvent<OwnedBackend> for Ev {}
impl TouchMotionEvent<OwnedBackend> for Ev {}
impl TouchUpEvent<OwnedBackend> for Ev {}
impl TouchCancelEvent<OwnedBackend> for Ev {}
impl TouchFrameEvent<OwnedBackend> for Ev {}

impl SwitchToggleEvent<OwnedBackend> for Ev {
    fn switch(&self) -> Option<Switch> {
        match self.data {
            Payload::Switch { switch, .. } => switch,
            _ => None,
        }
    }

    fn state(&self) -> SwitchState {
        match self.data {
            Payload::Switch { state, .. } => state,
            _ => SwitchState::Off,
        }
    }
}

impl Ev {
    /// The tablet axes of this event, or neutral values for any other kind.
    fn axes(&self) -> TabletAxes {
        match self.data {
            Payload::Tablet { axes, .. } => axes,
            _ => TabletAxes::default(),
        }
    }

    fn tablet_kind(&self) -> Option<TabletKind> {
        match self.data {
            Payload::Tablet { kind, .. } => Some(kind),
            _ => None,
        }
    }
}

impl TabletToolEvent<OwnedBackend> for Ev {
    fn tool(&self) -> TabletToolDescriptor {
        match &self.data {
            Payload::Tablet { tool, .. } => tool.clone(),
            _ => tablet_fallback(),
        }
    }

    fn delta_x(&self) -> f64 {
        self.axes().delta_x
    }

    fn delta_y(&self) -> f64 {
        self.axes().delta_y
    }

    fn distance(&self) -> f64 {
        self.axes().distance
    }

    fn distance_has_changed(&self) -> bool {
        self.axes().distance_changed
    }

    fn pressure(&self) -> f64 {
        self.axes().pressure
    }

    fn pressure_has_changed(&self) -> bool {
        self.axes().pressure_changed
    }

    fn slider_position(&self) -> f64 {
        self.axes().slider
    }

    fn slider_has_changed(&self) -> bool {
        self.axes().slider_changed
    }

    fn tilt_x(&self) -> f64 {
        self.axes().tilt_x
    }

    fn tilt_x_has_changed(&self) -> bool {
        self.axes().tilt_x_changed
    }

    fn tilt_y(&self) -> f64 {
        self.axes().tilt_y
    }

    fn tilt_y_has_changed(&self) -> bool {
        self.axes().tilt_y_changed
    }

    fn rotation(&self) -> f64 {
        self.axes().rotation
    }

    fn rotation_has_changed(&self) -> bool {
        self.axes().rotation_changed
    }

    fn wheel_delta(&self) -> f64 {
        self.axes().wheel_delta
    }

    fn wheel_delta_discrete(&self) -> i32 {
        self.axes().wheel_delta_discrete
    }

    fn wheel_has_changed(&self) -> bool {
        self.axes().wheel_changed
    }
}

/// The descriptor a tablet event carries when it is not a tablet event. Never reached on the live path.
fn tablet_fallback() -> TabletToolDescriptor {
    TabletToolDescriptor {
        tool_type: smithay::backend::input::TabletToolType::Unknown,
        hardware_serial: 0,
        hardware_id_wacom: 0,
        capabilities: smithay::backend::input::TabletToolCapabilities::empty(),
    }
}

impl TabletToolAxisEvent<OwnedBackend> for Ev {}

impl TabletToolProximityEvent<OwnedBackend> for Ev {
    fn state(&self) -> ProximityState {
        match self.tablet_kind() {
            Some(TabletKind::Proximity(state)) => state,
            _ => ProximityState::Out,
        }
    }
}

impl TabletToolTipEvent<OwnedBackend> for Ev {
    fn tip_state(&self) -> TabletToolTipState {
        match self.tablet_kind() {
            Some(TabletKind::Tip(state)) => state,
            _ => TabletToolTipState::Up,
        }
    }
}

impl TabletToolButtonEvent<OwnedBackend> for Ev {
    fn button(&self) -> u32 {
        match self.tablet_kind() {
            Some(TabletKind::Button { button, .. }) => button,
            _ => 0,
        }
    }

    fn seat_button_count(&self) -> u32 {
        match self.tablet_kind() {
            Some(TabletKind::Button { seat_count, .. }) => seat_count,
            _ => 0,
        }
    }

    fn button_state(&self) -> ButtonState {
        match self.tablet_kind() {
            Some(TabletKind::Button { state, .. }) => state,
            _ => ButtonState::Released,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(id: &str, caps: &[DeviceCapability]) -> Dev {
        let info = caps.iter().fold(
            DeviceInfo {
                id: id.to_owned(),
                name: format!("name-{id}"),
                caps: 0,
                usb_id: None,
                syspath: None,
            },
            |info, capability| info.with_capability(*capability),
        );
        Dev::new(info)
    }

    fn ev(device: &Dev, time_usec: u64, data: Payload) -> Ev {
        Ev {
            device: device.clone(),
            time_usec,
            data,
        }
    }

    #[test]
    fn key_maps_to_xkb_keycode_and_keyboard_variant() {
        let keyboard = dev("kbd", &[DeviceCapability::Keyboard]);
        let event = ev(
            &keyboard,
            42,
            Payload::Key {
                code: 30,
                state: KeyState::Pressed,
                count: 1,
            },
        )
        .into_input_event();
        match event {
            InputEvent::Keyboard { event } => {
                assert_eq!(event.key_code().raw(), 38, "evdev 30 is xkb 38");
                assert_eq!(KeyboardKeyEvent::state(&event), KeyState::Pressed);
                assert_eq!(KeyboardKeyEvent::count(&event), 1);
                assert_eq!(Event::time(&event), 42);
            }
            _ => panic!("key payload must map to the keyboard variant"),
        }
    }

    #[allow(clippy::type_complexity)]
    #[test]
    fn every_payload_maps_to_its_own_variant() {
        let d = dev("d", &[DeviceCapability::Pointer]);
        let cases: Vec<(Payload, fn(&InputEvent<OwnedBackend>) -> bool)> = vec![
            (Payload::DeviceAdded, |e| {
                matches!(e, InputEvent::DeviceAdded { .. })
            }),
            (Payload::DeviceRemoved, |e| {
                matches!(e, InputEvent::DeviceRemoved { .. })
            }),
            (
                Payload::Button {
                    code: 272,
                    state: ButtonState::Pressed,
                    count: 1,
                },
                |e| matches!(e, InputEvent::PointerButton { .. }),
            ),
            (
                Payload::Motion {
                    dx: 1.0,
                    dy: 0.0,
                    udx: 1.0,
                    udy: 0.0,
                },
                |e| matches!(e, InputEvent::PointerMotion { .. }),
            ),
            (Payload::Absolute { x: 0.5, y: 0.5 }, |e| {
                matches!(e, InputEvent::PointerMotionAbsolute { .. })
            }),
            (
                Payload::Touch {
                    kind: TouchKind::Down,
                    slot: Some(0),
                    x: 0.1,
                    y: 0.2,
                },
                |e| matches!(e, InputEvent::TouchDown { .. }),
            ),
            (
                Payload::Touch {
                    kind: TouchKind::Frame,
                    slot: None,
                    x: 0.0,
                    y: 0.0,
                },
                |e| matches!(e, InputEvent::TouchFrame { .. }),
            ),
            (
                Payload::Gesture {
                    kind: GestureKind::PinchEnd,
                    fingers: 0,
                    cancelled: true,
                    dx: 0.0,
                    dy: 0.0,
                    scale: 1.0,
                    rotation: 0.0,
                },
                |e| matches!(e, InputEvent::GesturePinchEnd { .. }),
            ),
            (
                Payload::Switch {
                    switch: Some(Switch::Lid),
                    state: SwitchState::On,
                },
                |e| matches!(e, InputEvent::SwitchToggle { .. }),
            ),
        ];
        for (payload, expect) in cases {
            let event = ev(&d, 1, payload.clone()).into_input_event();
            assert!(
                expect(&event),
                "payload {payload:?} mapped to the wrong variant"
            );
        }
    }

    #[test]
    fn batch_keeps_libinput_order() {
        let d = dev("d", &[DeviceCapability::Pointer]);
        let batch: Vec<Ev> = (0..64)
            .map(|i| {
                ev(
                    &d,
                    i,
                    Payload::Motion {
                        dx: i as f64,
                        dy: 0.0,
                        udx: 0.0,
                        udy: 0.0,
                    },
                )
            })
            .collect();
        let order: Vec<u64> = batch
            .into_iter()
            .map(|e| match e.into_input_event() {
                InputEvent::PointerMotion { event } => Event::time(&event),
                _ => panic!("motion payload must map to motion"),
            })
            .collect();
        assert_eq!(order, (0..64).collect::<Vec<u64>>());
    }

    #[test]
    fn scroll_axes_index_and_absent_axes_stay_none() {
        let d = dev("m", &[DeviceCapability::Pointer]);
        let event = ev(
            &d,
            0,
            Payload::Axis {
                amount: [None, Some(-15.0)],
                v120: [None, Some(-120.0)],
                source: AxisSource::Wheel,
                direction: [
                    AxisRelativeDirection::Identical,
                    AxisRelativeDirection::Inverted,
                ],
            },
        );
        assert_eq!(event.amount(Axis::Horizontal), None);
        assert_eq!(event.amount(Axis::Vertical), Some(-15.0));
        assert_eq!(event.amount_v120(Axis::Vertical), Some(-120.0));
        assert_eq!(
            event.relative_direction(Axis::Vertical),
            AxisRelativeDirection::Inverted
        );
    }

    #[test]
    fn hotplug_identity_and_capabilities_follow_the_device_id() {
        let keyboard = dev("kbd0", &[DeviceCapability::Keyboard]);
        assert!(keyboard.has_capability(DeviceCapability::Keyboard));
        assert!(!keyboard.has_capability(DeviceCapability::Pointer));
        // A re-announced device with the same id is the same seat device, whatever its name says.
        let again = Dev::new(DeviceInfo {
            id: "kbd0".to_owned(),
            name: "renamed".to_owned(),
            caps: 0,
            usb_id: None,
            syspath: None,
        });
        assert_eq!(keyboard, again);
        assert_ne!(keyboard, dev("kbd1", &[DeviceCapability::Keyboard]));
        assert_eq!(keyboard.info().name, "name-kbd0");
    }
}
