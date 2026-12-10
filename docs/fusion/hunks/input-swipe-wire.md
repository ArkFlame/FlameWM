# Hunk: wire libinput swipe gestures to `input/swipe.rs`

Status: NOT APPLIED. The new module `crates/flamewm-wm-wayland/src/input/swipe.rs` is inert until
the three shared-file edits below land, because `input/mod.rs` does not yet declare it. No cargo
gate has been run on this change (scout rule: no cargo/fmt/clippy/test/build).

## Owner files (shared, not edited by this unit)

1. `crates/flamewm-wm-wayland/src/input/mod.rs`
2. `crates/flamewm-wm-wayland/src/state/mod.rs`
3. `crates/flamewm-wm-wayland/src/input/keyboard.rs`

## Edit 1: `input/mod.rs`

Add after `mod snap;` (around line 96). It must be `pub(crate)` so `State` can hold the tracker:

```rust
pub(crate) mod swipe;
```

## Edit 2: `state/mod.rs`

Add a field to `pub struct State` (next to the other input state) and initialise it in `State::new`:

```rust
pub(crate) swipe: crate::input::swipe::SwipeTracker,
// in State::new
swipe: Default::default(),
```

## Edit 3: `input/keyboard.rs`

Import the gesture traits (the match arms call their methods on the generic event types):

```rust
use smithay::backend::input::{GestureBeginEvent, GestureEndEvent, GestureSwipeUpdateEvent};
```

Add these arms to the `match event` in `State::process_input`, before the `_ => {}` arm. Variant
shapes are from `third_party/smithay/src/backend/input/mod.rs` (lines 720-730: `GestureSwipeBegin`,
`GestureSwipeUpdate`, `GestureSwipeEnd`, each with a single `event` field):

```rust
InputEvent::GestureSwipeBegin { event } => self.swipe.begin(event.fingers()),
InputEvent::GestureSwipeUpdate { event } => {
    self.swipe.update(event.delta_x(), event.delta_y());
}
InputEvent::GestureSwipeEnd { event } => {
    if let Some(direction) = self.swipe.end(event.cancelled()) {
        self.on_swipe(direction);
    }
}
```

`on_swipe` is not written yet. It belongs to the shortcut owner, because it maps a direction to a
WM action. A proposal: `Left`/`Right` cycle focus or workspace, `Up` opens the overview or
maximises, `Down` minimises or shows the desktop. It must request a paint itself, as `on_key`
does for shortcut actions, and must not run while `session_locked` is set
(`crate::session_lock::shortcuts_active`).

## Acceptance (for the owner who applies this)

- `cargo test -p flamewm-wm-wayland swipe` (run through the gate scheduler, never directly by a
  worker): the 8 tests in `input/swipe.rs` pass.
- On a touchpad with a three-finger swipe, the debug log shows one `on_swipe` per gesture, not
  one per update. Capture the event trace with the existing pointer stats, not a new counter.
