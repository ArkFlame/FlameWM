# V19 idle-notify input coalescing: analysis and decision

Status: BLOCKED for a new edit (the N cap cannot be proven). No source edit was made.

## Smithay behaviour (re-verified by reading source)

Source read: `/home/linsaftw/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/smithay-0.7.0/src/wayland/idle_notify/mod.rs`.
The workspace `Cargo.lock` pins `smithay` to this 0.7.0 registry crate. `.vendor/smithay-master` is a
reference copy, not the build input.

- `IdleNotifierState::notify_activity(seat)` loops over every known seat and calls
  `notify_activity_for_wl_seat`, which for each notification of that seat:
  1. calls `resumed()` and clears `is_idle` if it was idle;
  2. calls `reinsert_timer`, which removes the old calloop timer token and inserts a fresh
     `Timer::from_duration(data.timeout)`.
- So every call re-arms every notification timer from "now". Repeated calls within a window push the
  idle deadline forward; the final call defines when idle fires.
- `is_idle` is private (`AtomicBool`, `is_idle()` is not `pub`). The compositor cannot read it.
- The per-notification `timeout` is set by each ext-idle-notify client (idle daemon, lock screen) and is
  stored in private user data. `IdleNotifierState` exposes no way to list timeouts, so the shortest timeout
  is NOT known at any FlameWM call site.

## What the tree already does

`crates/flamewm-wm-wayland/src/input/activity.rs` already coalesces continuous motion:

- `RELATIVE_NOTE_WINDOW = 50 ms`, a thread-local last-note time.
- `relative_note_due(last, now, wakes)` is true when there was no previous note, when the last note is at
  least 50 ms old, or when an output is off for idle (`wakes`).
- Coalesced classes (`is_coalesced_motion`): relative motion, absolute motion, touch motion, tablet axis.
- Not coalesced (note at once): key press/release, pointer button, axis, touch down/up/cancel, gestures,
  tablet proximity/tip/button.
- Call sites: `drm/input.rs:142` (relative) and `input/keyboard.rs:340` (via `note_input_event_activity`).

This already meets the requested behaviour: first event after a gap is forwarded, wake-from-idle is
forwarded (`wakes`), and presses and touch-down are never delayed.

## Why no new edit

The requested cap is `N = min(250 ms, shortest_timeout / 4)`. Neither the shortest timeout nor the
clients' timeouts are visible at the call site, and smithay does not expose them. Without that value,
the safety of even the existing 50 ms window cannot be proven (it is safe only if every client timeout is
at least 200 ms). Changing the constant to 250 ms would make the cap proof worse, not better. Per the brief,
no edit is made.

## Known residual error (existing 50 ms window)

Dropped motion reports mean the last noted time can be up to 50 ms before the last real input. Idle may
therefore fire up to 50 ms early during a motion burst that stops. This is far below second-scale timeouts
but is not zero. A trailing-edge note would fix it, but that needs a calloop timer in `State`, which is
outside the two owned files.

## Follow-up (not started)

To make the cap provable, either:
- find a smithay hook or accessor that reports each notification timeout (not verified; the 0.7.0 source
  read above shows none on `IdleNotifierState`), or
- cap the window at a fixed 50 ms and state in the hunk doc that clients must not set timeouts below 200 ms.
