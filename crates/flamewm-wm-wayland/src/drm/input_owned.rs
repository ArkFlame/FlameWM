//! Owned input events for the libinput thread, and the smithay backend that replays them into
//! `process_input`.
//!
//! libinput's event types borrow the libinput context and are not `Send`, so the input thread copies
//! every field it needs into the plain values below before it sends them. A single [`Ev`] type serves
//! every associated event type of [`OwnedBackend`]; its [`Payload`] names the kind, and the main thread
//! matches on that kind before it hands the event to `process_input`. Each libinput event kind has its
//! own payload variant, so no kind is dropped.
//!
//! An accessor asked for a payload of another kind returns a neutral value. The main thread builds each
//! smithay variant from the payload kind itself, so that never happens on the live path; the tests pin
//! the mapping.

use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisRelativeDirection, AxisSource, ButtonState, Device,
    DeviceCapability, Event, GestureBeginEvent, GestureEndEvent, GestureHoldBeginEvent,
    GestureHoldEndEvent, GesturePinchBeginEvent, GesturePinchEndEvent, GesturePinchUpdateEvent,
    GestureSwipeBeginEvent, GestureSwipeEndEvent, GestureSwipeUpdateEvent, InputBackend,
    KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent, PointerMotionAbsoluteEvent,
    PointerMotionEvent, ProximityState, Switch, SwitchState, SwitchToggleEvent,
    TabletToolAxisEvent, TabletToolButtonEvent, TabletToolDescriptor, TabletToolEvent,
    TabletToolProximityEvent, TabletToolTipEvent, TabletToolTipState, TouchCancelEvent,
    TouchDownEvent, TouchEvent, TouchFrameEvent, TouchMotionEvent, TouchSlot, TouchUpEvent,
    UnusedEvent,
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
    /// Bit set of [`DeviceCapability`]; see [`DeviceInfo::with_capability`].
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

/// A device as the seat sees it. Equality and hashing use the device id, as smithay expects of a
/// device that is re-created on every hotplug.
#[derive(Debug, Clone)]
pub struct Dev(Arc<DeviceInfo>);

impl Dev {
    pub fn new(info: DeviceInfo) -> Self {
        Self(Arc::new(info))
    }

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

/// Tablet tool axis values and whether each one changed in this report.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TabletAxes {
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

/// What one libinput event carried. Every kind the seat consumes has a variant.
#[derive(Debug, Clone, PartialEq)]
pub enum Payload {
    /// A device added or removed event carries no per-event data; the device is in [`Ev::device`].
    None,
    /// Evdev key code (`KEY_*`, without the xkb offset), its state, and the seat's pressed-key count.
    Key { code: u32, state: KeyState, count: u32 },
    Button { code: u32, state: ButtonState, count: u32 },
    /// Per-axis values indexed by [`axis_index`]; `v120` is the high-resolution wheel value.
    Axis {
        amount: [Option<f64>; 2],
        v120: [Option<f64>; 2],
        source: AxisSource,
        direction: [AxisRelativeDirection; 2],
    },
    /// Relative motion: accelerated and unaccelerated device deltas.
    Motion { dx: f64, dy: f64, udx: f64, udy: f64 },
    /// Absolute position, normalized to `0.0..=1.0` as libinput reports it.
    Absolute { x: f64, y: f64 },
    /// A touch down or motion (position is normalized).
    Touch { slot: Option<u32>, x: f64, y: f64 },
    /// Touch up or cancel, which carry only the slot.
    TouchSlot { slot: Option<u32> },
    TouchFrame,
    /// Swipe and pinch and hold gestures. Unused fields are zero.
    Gesture { fingers: u32, cancelled: bool, dx: f64, dy: f64, scale: f64, rotation: f64 },
    TabletAxis { tool: TabletToolDescriptor, axes: TabletAxes },
    TabletProximity { tool: TabletToolDescriptor, state: ProximityState },
    TabletTip { tool: TabletToolDescriptor, state: TabletToolTipState },
    TabletButton { tool: TabletToolDescriptor, button: u32, seat_count: u32, state: ButtonState },
    /// A switch toggle: the switch (`None` for a switch libinput does not name) and its new state.
    Switch { switch: Option<Switch>, state: SwitchState },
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
            _ => 0.0,
        }
    }

    fn y(&self) -> f64 {
        match self.data {
            Payload::Absolute { y, .. } | Payload::Touch { y, .. } => y,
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
            Payload::Touch { slot, .. } | Payload::TouchSlot { slot } => TouchSlot::from(slot),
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

impl TabletToolEvent<OwnedBackend> for Ev {
    fn tool(&self) -> TabletToolDescriptor {
        match &self.data {
            Payload::TabletAxis { tool, .. }
            | Payload::TabletProximity { tool, .. }
            | Payload::TabletTip { tool, .. }
            | Payload::TabletButton { tool, .. } => tool.clone(),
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

impl Ev {
    /// The tablet axes of this event, or neutral values for any other kind.
    fn axes(&self) -> TabletAxes {
        match self.data {
            Payload::TabletAxis { axes, .. } => axes,
            _ => TabletAxes::default(),
        }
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
        match self.data {
            Payload::TabletProximity { state, .. } => state,
            _ => ProximityState::Out,
        }
    }
}

impl TabletToolTipEvent<OwnedBackend> for Ev {
    fn tip_state(&self) -> TabletToolTipState {
        match self.data {
            Payload::TabletTip { state, .. } => state,
            _ => TabletToolTipState::Up,
        }
    }
}

impl TabletToolButtonEvent<OwnedBackend> for Ev {
    fn button(&self) -> u32 {
        match self.data {
            Payload::TabletButton { button, .. } => button,
            _ => 0,
        }
    }

    fn seat_button_count(&self) -> u32 {
        match self.data {
            Payload::TabletButton { seat_count, .. } => seat_count,
            _ => 0,
        }
    }

    fn button_state(&self) -> ButtonState {
        match self.data {
            Payload::TabletButton { state, .. } => state,
            _ => ButtonState::Released,
        }
    }
}
