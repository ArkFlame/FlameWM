# V19 ui-x11 loop audit

Scope: `crates/flamewm-ui-x11/src/` (owner files: `lib.rs`, `event_source.rs`, siblings; `test_support.rs` excluded).
Method: source read only, no builds, no tests, no git writes. Paths below are repo-relative.
Turns audited: one idle turn (no X event, no fd wake, no slide due) and one pointer-motion turn (a
coalesced motion batch followed by batch end).

## Hot path, as it runs

1. `crates/flamewm-ui-x11/src/event_source.rs:63` `run_surface_runtime_until` loop calls
   `runtime.controller.run_with_reactor_step(reactor)`.
2. `crates/flamewm-render-x11/src/surface_controller.rs:362-381` `run_with_reactor_step`:
   - `:366` `register_x_wakeup` registers the X fd with the reactor, every turn.
   - `:367` `let mut events = Vec::new()`, one Vec per turn.
   - `:369-371` `reactor.dispatch(self.motion_frame_timeout())` blocks.
   - `:372-375` `pump_events` pushes `event.clone()` per X action (String clone per event).
   - `:376` `advance_motion(Instant::now())`.
   - `:379` `reactor.remove(token)`, every turn.
3. `event_source.rs:68-76` delivers each event to `on_event` (moved, no clone).
4. `event_source.rs:80` `on_tick` runs every turn, see finding C.
5. `event_source.rs:81-83` `redraw_dirty` runs only when `drained > 0`.

## Changed in this pass

- `crates/flamewm-ui-x11/src/lib.rs:463-486` `ActionRoute::deliver`: the non-keyboard path
  allocated `vec![event]` for every delivered action, including every flushed pointer motion.
  It now calls `on_event` directly with the same arguments. The keyboard-focus path is unchanged
  (`keyboard.route` returns a Vec there anyway). Output is identical: one call, same document view,
  same `?` error propagation.

## Findings (not changed)

A. Per-turn allocation and syscalls in render-x11 (owner outside this scope):
   - `surface_controller.rs:367` `Vec::new()` per idle turn (no allocation when empty, so cost is
     only on turns with events).
   - `surface_controller.rs:373` `events.push(event.clone())` clones the action String per event.
   - `surface_controller.rs:345-356` plus `:379`: one reactor register and one remove per turn,
     i.e. two epoll control operations on an idle turn. Hoisting the registration out of the loop
     would be output-identical if the reactor token is kept alive, but it changes the reactor
     lifecycle, so it belongs to the render-x11 owner.
   - Suggested next: move `events` into a reusable buffer owned by the caller and pass
     `&mut Vec` into `run_with_reactor_step`; deliver by value from `pump_events` to remove the clone.

B. Poll timeout: checked, no spin. `crates/flamewm-render-x11/src/surface_controller/slide.rs:413-423`
   returns `Duration::ZERO` only when some surface key has `finished == Some(true)` in the
   transition timeline. `advance_motion` (`surface_controller.rs:518` onward) finishes that same
   entry in the same cycle in both branches (overlay `slides.finish` and the non-overlay
   `if !finished { continue }` followed by `slides.finish`). `crates/flamewm-reactor/src/timeline.rs:229-239`
   already excludes finished entries from `next_deadline`, so a finished, unpruned entry cannot
   produce a zero wait after it has been landed. Residual cost: `landing_due` walks all surfaces
   each turn (`slide.rs:415-418`), O(surfaces) hash lookups; negligible at current counts.

C. `on_tick` on fd-only wakes: `event_source.rs:80` calls `on_tick` on every loop turn, including a
   turn that only woke for an external fd. Whether that call is redundant depends on what the
   caller's tick does (timers, animation, polling). This cannot be proven output-identical from
   the ui-x11 side, so it is left as is. Next: the shell/desktop tick owners should report which
   of their tick work depends on time versus on the turn itself.

D. `event_source.rs:25` `to_surface_event` clones `event.event` (ActionEvent with owned String and
   Option<String>) per event. `pump_events` (`event_source.rs:6-20`) has no call site in this
   workspace (only the definition and its re-export in `lib.rs:20-22`). Removing the clone needs a
   by-value pump API, which is a public signature change; left alone.

E. `lib.rs:468` `controller_event` allocates the owned `UiActionEvent` strings (`action`, `text`)
   per delivered action (`lib.rs:317-333` `action_event`). Required by the owned public event type.

F. Motion buffer reuse: `lib.rs:457-458` `flush` takes the held motion and drops it after delivery,
   so the first motion of every batch re-allocates it in `sequence_action` (`lib.rs:422`,
   `action.clone()`). Output-identical trim: keep a spare `ActionEvent` in `ActionRoute` and use
   `clone_from` into it. Needs a `sequence_action` signature change; deferred.

G. Round trips: no X call exists in `crates/flamewm-ui-x11/src/`. `XQueryPointer` is called from
   render-x11 (`app/raw_press.rs`, `surface_controller/raw_press.rs`, `xinput.rs`, `app/xdnd.rs`).
   Not audited in this pass: those files are outside the owner scope. Whether a pointer-motion
   turn issues an `XQueryPointer` per motion is open and should be checked by the render-x11 owner.

H. Flushes: `lib.rs:537`, `lib.rs:544` and `lib.rs:550` flush the held motion before press, reactor
   and batch end. When nothing is held, `flush` is a `Option::take` with no allocation and no X
   call, so these are not costly. They are needed for ordering, not redundant.

I. `surface_runtime.rs` per-turn: no allocation on the event path. `HashMap` fields
   (`:123-129`) are touched only on create, destroy, geometry and layout calls.

## Risks

- A (events Vec) and D (clone) cross into render-x11 and the public pump API; changing them needs the
  render-x11 owner and a signature review.
- C could save an idle wake only if the caller's tick is proven time-independent; a wrong guess
  would stop timers.
- The lib.rs change is a control-flow rewrite of one branch. It is covered by the existing
  `motion_batch_tests` and `drag_hover_tests` only indirectly; no test was run (no builds by
  policy for this unit).
