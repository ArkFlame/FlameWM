# Hunk: wire touch, pointer gestures and tablet tools into the seat

Status: NOT APPLIED. The three new modules are inert until the edits below land, because
`input/mod.rs` does not declare them and `State` does not hold `gesture_open`. No cargo, fmt, clippy,
test or build was run for this change (worker rule). The code was checked by reading the APIs in the
compiled smithay tree, not by compiling.

## Which smithay is compiled

The crate builds against `third_party/smithay` (smithay 0.7.0, FlameWM patch), not
`.vendor/smithay-master`. The two trees differ: in 0.7 the tablet API is
`wayland::tablet_manager` (`TabletSeatHandle`, non-generic `TabletToolHandle`, no `ToolFocus`
associated type), and `input::tablet` does not exist. The new code follows the 0.7 signatures. Anvil
in `.vendor/smithay-master/anvil/src/input_handler.rs` was used only as the shape reference for the
event flow.

## New files (owned by this unit)

- `crates/flamewm-wm-wayland/src/input/touch.rs`: `on_device_added`, `on_touch_down/motion/up/frame/cancel`,
  `press_focus_at`, pure `adds_touch_capability` and `touch_focus_window`, 4 tests.
- `crates/flamewm-wm-wayland/src/input/gestures.rs`: `GestureKind`, `GestureOpen` (open-gesture gate),
  `all_finite`, `on_swipe_*`, `on_pinch_*`, `on_hold_*` forwarding to `PointerHandle`, 5 tests.
- `crates/flamewm-wm-wayland/src/input/tablet.rs`: `on_tablet_device_added/removed`, `on_tablet_proximity`,
  `on_tablet_axis`, `on_tablet_tip`, `on_tablet_button`, pure `proximity_plan` and `changed`, 3 tests.

## Edit 1: `input/mod.rs`

Add after `mod snap;` (the swipe hunk adds `pub(crate) mod swipe;` in the same place):

```rust
pub(crate) mod gestures;
pub(crate) mod tablet;
pub(crate) mod touch;
```

## Edit 2: `state/mod.rs`

Add a field to `pub struct State`, next to the swipe field from `input-swipe-wire.md`, and initialise it
in `State::new`:

```rust
pub(crate) gesture_open: crate::input::gestures::GestureOpen,
// in State::new
gesture_open: Default::default(),
```

## Edit 3: `protocols/compat.rs` (not in the original owner list; needed for gestures to reach clients)

Without this global no client ever receives pointer gestures. Add to the `use` list at the top:
`smithay::wayland::pointer_gestures::PointerGesturesState` and `delegate_pointer_gestures` (from the
`smithay::delegate_*` group at line 28). In `CompatState::new`, next to `_tablet`:

```rust
let _pointer_gestures = PointerGesturesState::new::<State>(display);
```

and next to `delegate_tablet_manager!(State);` (line 218):

```rust
delegate_pointer_gestures!(State);
```

`TabletSeatHandler for State {}` in the same file already matches the 0.7 trait, so it stays as is.

## Edit 4: `input/keyboard.rs`, `process_input` match

Add these imports:

```rust
use smithay::backend::input::{GestureBeginEvent, GestureEndEvent, GestureSwipeUpdateEvent};
```

Add these arms before `_ => {}`. The three swipe arms are the combined form: they also feed the swipe
classifier from `input-swipe-wire.md`. Apply this block instead of that hunk's arms, because two
`InputEvent::GestureSwipeBegin` arms would make the second unreachable and the forwarding would never run.

```rust
InputEvent::DeviceAdded { device } => {
    self.on_device_added(&device);
    self.on_tablet_device_added(&device);
}
InputEvent::DeviceRemoved { device } => self.on_tablet_device_removed(&device),
InputEvent::TouchDown { event } => self.on_touch_down::<I>(&event),
InputEvent::TouchMotion { event } => self.on_touch_motion::<I>(&event),
InputEvent::TouchUp { event } => self.on_touch_up::<I>(&event),
InputEvent::TouchFrame { event } => self.on_touch_frame::<I>(&event),
InputEvent::TouchCancel { event } => self.on_touch_cancel::<I>(&event),
InputEvent::GestureSwipeBegin { event } => {
    self.swipe.begin(event.fingers());
    self.on_swipe_begin::<I>(&event);
}
InputEvent::GestureSwipeUpdate { event } => {
    self.swipe.update(event.delta_x(), event.delta_y());
    self.on_swipe_update::<I>(&event);
}
InputEvent::GestureSwipeEnd { event } => {
    let direction = self.swipe.end(event.cancelled());
    self.on_swipe_end::<I>(&event);
    if let Some(direction) = direction {
        self.on_swipe(direction);
    }
}
InputEvent::GesturePinchBegin { event } => self.on_pinch_begin::<I>(&event),
InputEvent::GesturePinchUpdate { event } => self.on_pinch_update::<I>(&event),
InputEvent::GesturePinchEnd { event } => self.on_pinch_end::<I>(&event),
InputEvent::GestureHoldBegin { event } => self.on_hold_begin::<I>(&event),
InputEvent::GestureHoldEnd { event } => self.on_hold_end::<I>(&event),
InputEvent::TabletToolAxis { event } => self.on_tablet_axis::<I>(&event),
InputEvent::TabletToolProximity { event } => self.on_tablet_proximity::<I>(&event),
InputEvent::TabletToolTip { event } => self.on_tablet_tip::<I>(&event),
InputEvent::TabletToolButton { event } => self.on_tablet_button::<I>(&event),
```

Gesture and touch arms do not set `dispatched`: a forwarded event changes no WM state by itself, the
same as a forwarded key. `on_swipe` remains the shortcut owner's function, as the swipe hunk says.

## handlers.rs

No change needed. `SeatHandler::TouchFocus = WlSurface` already exists at line 1311, and 0.7 tablet
tools need no focus type on `State`.

## Acceptance (for the owner who applies this, through the gate scheduler only)

- The 4 tests in `touch.rs`, 5 in `gestures.rs` and 3 in `tablet.rs` pass, with the swipe tests.
- Touch: on a touchscreen, a tap on a window focuses it and a drag keeps feeding that client after
  the finger leaves the window (check with a client that logs touch events).
- Gestures: a three-finger swipe on a touchpad reaches a client that binds `zwp_pointer_gestures_v1`
  as one begin, N updates and one end, and the WM swipe still fires once per gesture.
- Tablet: a pen hovering over a window sends proximity-in and motion to that window; a tip press
  focuses it. Verify with a client that logs `zwp_tablet_tool_v2` events.

## Known gaps (not fixed here)

- Touch does not press titlebar buttons, start move or resize grabs, or run the keyboard-move logic.
  Only focus and client delivery are wired.
- Tablet tool cursor images are ignored (default `tablet_tool_image`).
- Touch and tablet appear only on libinput `DeviceAdded`. The nested winit backend does not
  advertise them.
- `on_touch_motion` resolves `pointer_target` on every motion for the DnD focus argument. Measure
  it under the scoped perf test before deciding whether to skip it.
