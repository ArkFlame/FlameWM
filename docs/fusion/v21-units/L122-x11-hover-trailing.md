V21-DONE
# L122-x11-hover-trailing

## Ownership
May edit crates/flamewm-render-x11/src/app/**. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert or rewrite code already committed by others (git log -p the file first). If nothing needs changing, cite file:line and take the next worst item in scope.

## Mission
Ensure a hover frame dropped or coalesced while a present is in flight schedules one trailing repaint of the final hover state.

## Evidence

- Route: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`; source-first reading of `crates/flamewm-render-x11/src/app/**` with no build, test, runtime, profile or git command (source-only brief).
- Current path: `app/render/frame.rs:133-136` re-tests hover after a paint and folds the change into `pending_hover` via `retest_hover_after_paint` (`frame.rs:142-157`). `flush_pending_hover` (`app/events/event_loop.rs:215-232`) is the only consumer and was called only from the event loop's drained-queue tail (`event_loop.rs:1106`) and on LeaveNotify (`event_loop.rs:723`).
- Root cause: the reactor turn (`app/events/window.rs:92-102`) calls `redraw_if_dirty` on an empty X queue, which can queue a hover change, then loops back into `reactor.dispatch` with no wakeup for that change. The final hover style was painted by the retest's second redraw, but the owners' leave/enter and their response paint stayed undelivered until unrelated input. Early-return events in single-event mode (`event_loop.rs:615-620`, `920-924`, `966-968`) have the same hole.
- Fix: the reactor turn now delivers a queued hover change before it may block, repaints once through the retained gate, and honors a close request raised by the delivered actions. A consecutive-pass bound (`HOVER_TRAILING_LIMIT`) prevents an owner that keeps moving the item under the pointer from spinning the loop. `flush_pending_hover` is `pub(super)` for the sibling `events::window` module.
- No `.vendor` precedent was needed: this is FlameWM's own reactor/hover lifecycle, matching the existing `flush_pending_window_resize` contract (`app/events.rs:374-415`) that a drained queue must not strand a document hand-off until unrelated input.

## Delivery

- Status: landed (source only; nothing compiled or executed)
- Files changed:
  - `crates/flamewm-render-x11/src/app/events/window.rs` - deliver and repaint the hover state queued by a paint before the reactor blocks; bounded trailing passes.
  - `crates/flamewm-render-x11/src/app/events/event_loop.rs` - make `flush_pending_hover` visible to the sibling reactor module.
  - `docs/fusion/v21-units/L122-x11-hover-trailing.md` - this evidence and delivery record.
- Blockers: the source-only contract forbids builds, tests and runtime tracing; nothing was compiled or executed.
- Next worst problems found: (1) the direct MotionNotify hover dispatch (`event_loop.rs:644-676`) fires leave/enter without folding an undelivered `pending_hover`; the new top-of-turn delivery closes the reactor window, but a non-reactor early return could still deliver an enter after its leave. (2) `BUTTON_RELEASE` updates `interaction.hover` without dispatching a Hover enter to the newly hovered node, so an owner can miss that edge until the next motion. Both need source review before changing dispatch ordering.
- Future acceptance observations (not tests): rapid icon crossings followed by a still pointer show the final hover style and the owner's enter exactly once with no stuck highlight; a reactor-driven layout change under a still pointer delivers the new hover without unrelated input; leave/enter order is preserved when motion follows a queued retest; no extra frame is painted while a size hand-off or a saturated trailing bound owns the turn.
