# V19 terminal output flood, expose and idle wake audit (source-only)

Scope: `crates/flamewm-terminal/src/**` read by inspection. No build, no test, no run. Every claim below is a
reading of the current source, not measured evidence.

## Verdict

The terminal side already implements the four properties P1 asks for. No output-identical trim was proven
necessary, so no source file was changed. The residual items are listed under "Open items".

## 1. PTY read loop: bytes per turn

- Reader side, `src/session.rs`:
  - `BATCH_BYTES = 8 KiB` (`session.rs:179`) caps one `Output` event. Kernel-buffered bytes are merged into it
    via `FIONREAD` (`session.rs:278-288`).
  - `MAX_QUEUED_BYTES = 4 MiB` (`session.rs:181`) is the in-flight cap. At the cap the reader parks on the recycle
    channel for at most one `FRAME` (`session.rs:246-254`), so the PTY fills and the child blocks.
  - The reader sends at most one UI wake byte per `FRAME` (`session.rs:173`, `wake_due` at `session.rs:186-188`,
    `poll_budget` at `session.rs:192-202`). It blocks in `poll` with no deadline when idle (`session.rs:192-195`).
- UI side, `src/wake.rs`:
  - `OUTPUT_BUDGET = 256 KiB` per dispatch (`wake.rs:15`) and `DISPATCH_TIME_BUDGET = 4 ms` (`wake.rs:22`), both
    checked between events (`wake.rs:136-140`). At least one event is always applied (`served > 0`).
  - Leftover output re-arms the wake byte (`wake.rs:155-158`), so the rest is parsed on the next loop turn and
    keyboard, pointer, resize and expose events run between dispatches.
- Fairness across tabs: `OutputBacklog` (`wake.rs:36-108`) keeps one queue per tab and serves them round-robin one
  event at a time (`next_event`, `wake.rs:71-91`). Ticks are global and served first.

Result: a single flood can hold the UI for at most about 4 ms per dispatch plus one 8 KiB event, and cannot starve a
second tab.

## 2. Repaint coalescing under flood

- Commit gate: `commit_due` (`wake.rs:115-117`) commits when the backlog drains, or when at least one `FRAME` has
  passed since the last commit. Output-driven paints are therefore at most one per 16 ms, not one per read.
- `projected()` (`wake.rs:51-54`) is called before every event-driven projection (`main.rs:291-295`), so a
  key or pointer frame restarts the 16 ms window and a flood does not repaint again inside the same frame.
- Output on a background tab or a hidden pane sets no repaint (`app.rs:449-464`, `shows_pane` at `app.rs:505-511`).
  Title changes still repaint through `note_pane_title`.
- `App::project` skips unchanged rows (`ui.rs:109-123`), so a commit that changes nothing writes no document nodes.
- `update_banner` costs one flag test once the banner is gone (`app/overlay.rs:182-187`).

Result: frame paints are bounded by `FRAME`, not by read count.

## 3. Expose and obscured reveal

- The producer is `flamewm-render-x11/src/app/events/event_loop.rs:1108-1121`. It takes the latest pending
  visibility value once per batch (`pending_visibility.take()`), so a burst of VisibilityNotify or Expose
  collapses to one `Visibility` event. Consumer: `flamewm-ui-x11/src/lib.rs:235-238`.
- `main.rs:282-286` returns `changed = true` only on the transition `obscured -> shown` (`shown && !was`). Repeated
  "shown" values and every "obscured" value request no projection.
- On that transition the terminal projects exactly once (`main.rs:291-295`). The full repaint of the X11 back buffer
  after an uncover belongs to `flamewm-render-x11` (`event_loop.rs:83`, latch in `event_loop.rs:345-351`), not to this
  crate. That crate's behaviour was not re-read here.
- While obscured, wake commits are skipped (`main.rs:331-333`) but the dirty flag is still cleared by
  `drain_and_commit`, so no backlog of paints accumulates. Parsing continues so the screen stays current.
- Resize while obscured: `window_resized` and `flush_window_layout` still lay out (`app.rs:323-353`). The uncover
  projection then shows the final size. The one-shot timer is armed at most once while pending
  (`app.rs:374-393`).

Result: one projection per uncover, no per-event repaint storm.

## 4. Idle wakes and cursor blink

- There is no cursor blink timer in `flamewm-terminal`. The renderer draws a steady cursor: the DECSCUSR blink flag is
  not stored (`screen.rs:1092`). The only "blink" in `ui.rs:698-771` is a benchmark. Nothing to cancel on obscure or
  unfocus.
- Idle reader: no deadline in `poll` (`session.rs:192-195`), so an idle tab costs no wakeups.
- Scroll glide ticker: a thread sleeps only after `schedule_scroll_tick` sends a request (`app/scroll.rs:12-34`).
  It exits when its sender is dropped. No idle ticks.
- Resize timer (`app.rs:374-393`): a one-shot thread per held layout, sleeping at most one `FRAME`.

Result: an idle terminal has no periodic wake.

## Trims considered and not applied

1. `SessionEvent::Tick` always returns `repaint: true` (`app.rs:475-478`). Making it `repaint: self.scroll.is_active()`
   would skip a redundant projection after a glide was cancelled. It is not output-identical: `scroll_ticking` is
   cleared only inside `advance_scroll` (`app/scroll.rs:62-63`), which runs from `project` (`ui.rs:103`). Skipping the
   projection would leave `scroll_ticking == true`, and `schedule_scroll_tick` would then return `true` with no ticker
   request ever sent, so a later glide would stall. A safe version must also clear `scroll_ticking` in the skip path.
   Left as is.
2. Obscured floods keep the wake re-armed and parse at full speed (`wake.rs:155-158`). Parsing is progress, so this
   is not a spin without work. Pausing parsing would change the screen state timing and was not done.
3. Each `Output` event calls `update_banner` and `note_pane_title`. Both are O(1) on the common path. No change.

## Open items and risks

- Not measured: the per-dispatch cost and the 4 ms budget. The comment at `wake.rs:17-21` assumes an 8 KiB
  escape-heavy batch parses well under 4 ms. Needs a scoped perf test (one component, one second of `cat` of a
  large file) to confirm the share of parse versus frame building.
- Key and pointer events project immediately (`main.rs:291-295`), outside the 16 ms gate. A pointer drag during a
  flood may therefore paint more than once per frame. Keys and pointer are input and need the echo, so this is
  intended. Pointer frame rate is bounded in `app/pointer.rs`, which this audit did not change.
- The uncover full-repaint is verified only by reading `flamewm-render-x11`. Not checked on a live X session.
- No test was run. The existing tests `wake.rs:171+` and `session.rs:340-446` cover the budget and queue caps
  by reading; they have not been executed in this pass.
