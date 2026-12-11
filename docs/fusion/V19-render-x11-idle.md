# V19 render-x11 event loop: idle and hidden cost audit

Scope: `crates/flamewm-render-x11/src/app/events/**` (plus `app/events.rs`, the module root, read only).
Source-only audit. No build, test or run was executed for this pass.

## Trims applied (output-identical)

1. `events/window.rs` `swap_backbuffer` now takes the root extent from its caller.
   Before: `recreate_backbuffer` and `shrink_backbuffer_if_settled` each called `root_extent()`
   (an XGetGeometry round trip), then `swap_backbuffer` called it again. Now each resize-driven
   swap costs one round trip. `release_backbuffer_on_unmap` queries once, as before.
   The only behavioural difference is a root resize landing between two calls inside one
   synchronous function, which the same value would otherwise be read for anyway.
2. `events/event_loop.rs` wheel (Button4/5) path builds its `dx,dy` text in the reusable
   `ActionBuffers.payload` instead of `format!`. Same text, same dispatch order, reclaimed
   before the early return. One allocation less per wheel tick.

## Audited, already correct (no change)

- Zero-timeout reactor spin: `reactor_wait_timeout` (`events.rs:25`) and the call site
  (`events/window.rs:45-53`). Damage counts toward zero timeout only when
  `!paint_gated_by_visibility()`. `redraw_if_dirty` (`render/frame.rs:111-117`) keeps latches
  while gated, so the wait does not spin on hidden windows. Ungated damage is always consumed
  at `frame.rs:127`.
- Pending resize: `pending_window_resize` zero-waits, but `flush_pending_window_resize` consumes
  it once the queue is empty (`events.rs:391-413`, reactor `window.rs:90-91`, `event_loop.rs:1090`).
- Backdrop deadline: consumed at `window.rs:59-66` (cleared when due and not suspended), and not
  waited on while suspended (`window.rs:37-42`).
- XDND stall: `xdnd_stall_wait` (`xdnd.rs:565`) is a real deadline and `expire_stalled_drop`
  runs every turn (`window.rs:68`).
- Per-event action dispatch is allocation-free in steady state: `ActionBuffers` plus
  `fire_node`/`fire_static` (`events.rs:184-220`). MotionNotify, drag text, and typed keys reuse
  buffers. `action_event` uses `String::new()`, which does not allocate.
- Hover-only motion does not repaint unless the hovered node changed (`motion_needs_repaint`,
  `event_loop.rs:1139`). Release repaints only when it dispatched, ended a press, or moved hover
  (`event_loop.rs:1049`). Enter/leave repaint only on change.

## Found but not trimmed (documented, not provably identical)

| Where | Finding | Why not changed | Next step |
| --- | --- | --- | --- |
| `event_loop.rs:661` and `HOVER_OWNERS_TRACK_POSITION` (`event_loop.rs:1146`) | Every pointer sample over a node dispatches a Hover action to the owner, even when the hovered node is unchanged. | Radial wheels and the terminal need per-position updates. The owners are not flagged position-insensitive yet. | Add a per-owner flag, then skip unchanged-hover dispatch. |
| `event_loop.rs:1054` | `update_cursor` runs on every ButtonRelease, even when hover did not change. | `style_for` can depend on `interaction.active`, which the release just cleared. Gating on hover change could miss a cursor change. | Confirm `style_for` ignores `active`, then gate on `hover != hover_before`. |
| `event_loop.rs:827` | Every KeyRelease calls `mark_input_repaint`. | Escape-style releases can change app state with no damage. The planner decides the region. | Measure the planner cost of a no-op input repaint; if it is a full scene build, gate on the owner's action. |
| `event_loop.rs:1084`, `1088`, `1092` | `redraw_if_dirty` runs up to three times per drained batch. | The middle and last calls are needed when the hand-offs latch work. Otherwise each is a cheap early return (`take_damage` plus two checks). | Restructure only with a measured win. |
| `event_loop.rs:238-252` | `emit_batch_end` allocates `BATCH_END_ACTION.to_string()` once per drained batch in the reactor app. | Its signature change would break the source-text test at `events/tests/reactor_presentation_regressions.rs:203`, which pins `self.emit_batch_end(document, on_action)?;`. | Update the test in the same change, then reuse `ActionBuffers` through `fire_static`. |
| `event_loop.rs:445`, `490`, `514`, `1080` and others | `XEventsQueued(QUEUED_AFTER_READING)` probes run several times per event. | Each may read the socket. They guard coalescing and ordering, so removing one changes ordering. | Measure on a real X burst before touching. |
| `event_loop.rs:1094-1121` | `WINDOW_FOCUS_LOST_ACTION`, `WINDOW_VISIBILITY_ACTION` and `WINDOW_RESIZE_ACTION` allocate a `String` per delivery. | Rare events (focus loss, visibility change, settled resize), so not hot. | Low priority. |
| `event_loop.rs:372`, `388`, `430` | `read_state_hidden` does an XGetWindowProperty round trip on VisibilityNotify (uncover), on `_NET_WM_STATE` PropertyNotify, and on MapNotify. | It is the recovery read that keeps the hidden flag from going stale. | Keep. |

## Risks

- The wheel change and the `swap_backbuffer` signature change are not built or tested here.
  Build the render-x11 crate and run its `events` tests before relying on them.
- The `swap_backbuffer` trim relies on the root not changing size mid-call. A root resize
  would arrive as a ConfigureNotify on the root, which this window does not select, so the
  change is inert in practice.
- Hover dispatch (`HOVER_OWNERS_TRACK_POSITION`) is the largest remaining per-sample cost, and it
  needs an owner-side change before it can be trimmed safely.
