# V19 Explorer idle and hidden cost audit

Scope: `crates/flamewm-explorer/src/**`. Source-only audit; nothing was built or run. Every claim below was checked by reading the code at the cited lines.

## Summary

Most idle paths are already parked (blocking `poll`, `Condvar`, or `recv`), and hover never projects. The one real defect is the hidden-window grace timer: its request queue is not coalesced, so frequent covers starve the grace drop. That drop is memory-only (thumbnail pixels and display-only scans), not visible output, so it is documented here, not patched. No edits were made because no trim was provably output-identical.

## Findings

### F1. Hidden grace timer queues one 30 s request per covered transition (defect, not patched)

- `app/lifecycle.rs:70-92` (`visibility`): each covered transition (`was_hidden` false) sends one `()` to the long-lived ticker (`:91`).
- `app/scroll.rs:5-22` (`spawn_frame_ticker`): the thread runs `recv -> sleep(period) -> on_tick` serially. Requests are not coalesced, so N covers queue N sequential 30 s sleeps.
- Consequence: with covers arriving faster than one per 30 s (for example repeated raises of a terminal over the explorer), the backlog grows. A covered period that falls between ticks is never checked against the grace. `HiddenCache::check` (`thumbs.rs:870-884`) runs only inside a tick that finds `is_due` true, and `is_due` (`thumbs.rs:861-866`) is false once uncovered. So the cache is not dropped, and `set_display_scans_paused(true)` (`app/input.rs:628-636`) never runs for that period. The filename search walk and the Properties folder size keep running while the window is covered, and decoded thumbnails stay resident.
- Not output-visible. It is an idle-cost and memory defect.
- Fix sketch (not applied because it changes drop timing): make the hidden ticker accept a per-request delay (`Duration` = `hidden_since + HIDDEN_CACHE_GRACE - now`). Keep one armed request: set an `armed` flag on send, clear it on tick, and re-arm with the remaining time when the tick finds `!is_due`. Then the drop happens at the grace deadline, with at most one pending tick.
- Note: `spawn_frame_ticker` is also used by the glide (`app/scroll.rs:70`). That caller guards with `scroll_ticking`, so it does not backlog; keep the existing signature for it.

### F2. `HiddenCache::deadline()` has no runtime consumer (dead code, doc drift)

- `thumbs.rs:816` says "The UI arms one wake at `deadline()` instead of polling". The real code does not: `app/lifecycle.rs:83` uses the fixed-period ticker from F1.
- `deadline()` (`thumbs.rs:846-851`) is called only by tests (`thumbs/tests/mod.rs:460, 481, 494`).
- Removing it is an API change, not an output change. Left for a unit that also updates the tests and the module doc.

### F3. Thumbnail decode worker is parked when idle (OK)

- `thumbs.rs:518-537` (`ThumbQueue::pop`): blocks on `Condvar` with an empty queue, zero wakeups.
- `thumbs.rs:541-562` (`pop_timeout`): used only while an owed wake is pending (`workers.rs:80`). It ends at the deadline or on a job, so no zero-timeout spin. `checked_duration_since(...)?` returns `None` once past the deadline.
- `workers.rs:70-110` (`thumb_worker`): one decoder thread (`main.rs:469`). Its `Cancelled` path `continue`s without touching `unsent`, so an owed wake is not lost and no wake is added.
- While covered, no new decode is queued: `app/projection.rs:953` requires `!self.hidden.is_hidden()`. Queued and in-flight decodes run to the grace drop (`HiddenCacheDue` calls `queue.clear()`, `thumbs.rs:638-647`, which abandons the in-flight key). Up to 30 s of queued work continues while hidden by design (quick alt-tab stays warm). Not changed.
- A decode that finishes after the drop is discarded (`app/input.rs:641`). Correct.

### F4. Directory watcher is zero-wakeup when idle; one wake per burst (OK, not changed)

- `refresh.rs:24` `QUIET` 200 ms, `:30` `MAX_WAIT` 1 s.
- `refresh.rs:157-165` (`poll_timeout_ms`): `None` when no burst is pending, so `poll` blocks indefinitely. Otherwise it returns `min(pending+QUIET, burst_start+MAX_WAIT) - now` in ms, plus 1 (truncation rounds up, so the wake is never early and never zero-loop).
- The inotify fd is non-blocking: `inotify-0.11.5/src/inotify.rs:64-81` (`IN_NONBLOCK` in `init`). The drain loop ends on `WouldBlock` (`refresh.rs:~413`).
- `refresh.rs:446` fires `notify` once per quiet window or per second under churn. Under churn that is at most 1 wake/s, not one per event.
- Hidden: `app/input.rs:623` (`DirChanged` handler) calls `defer_directory_change(self.hidden.is_hidden(), ...)` (`refresh.rs:59`). A covered window keeps the change pending (`app/navigation.rs:136-141` unions names) and relists once on uncover (`app/lifecycle.rs:60-64`). So a hidden window does no inotify rescan. Names still accumulate per wake.
- Coalescing within one turn: several `DirChanged` results in the same `try_recv` drain each call `request_listing()` when not deferred (`app/input.rs:623-626`). Each listing gets a new generation, so only the last is kept, but the earlier scan may already have read the directory. Not provably identical (the earlier scan can finish first and paint), so documented only. Candidate: process `DirChanged` after the drain, once, with the unioned names.

### F5. Glide and resize timers are bounded (OK)

- `scroll.rs:6` `GLIDE_DURATION` 70 ms; `scroll.rs:43-46` `is_animating` is time-bounded. While covered, `ScrollTick` still runs up to 70 ms, then stops. `main.rs:674` (`if app.hidden.is_hidden() {return Ok(());}`) returns before projection, so no projection happens while hidden.
- `app/scroll.rs:29-37` (`resize`): a deferred size spawns one sleeping thread, guarded by `resize_flush_scheduled`. One at a time, exits after `RESIZE_INTERVAL` (250 ms).

### F6. Passive hover does no projection and no allocation (OK)

- `main.rs:580-582` returns from `hover_skips_projection` (`main.rs:692-694`) for `Hover` and for `Motion` with no drag, before any projection, when `list_dirty` is false.
- Before that, `app/input.rs:83-88` computes `passive` and skips `note_state_change`. `app/input.rs:214` returns for every non-`Release` action outside the early branches. The only per-hover work is `e.action.as_str()`, `strip_prefix` checks, and `sync_scroll` (no allocation).
- Hover allocations only occur during an active row drag (`refresh_drop_zones`, `drop_target_at`, `spring_hover` in `app/input.rs:146-161`). That is drag cost, not idle hover cost. Not measured here.

### F7. Background scans park on a `Condvar` while covered (OK)

- `scan_gate.rs:60-70`: a paused scan blocks on a `Condvar` until resumed or cancelled. `search.rs:409-412` and `properties.rs:58` use it.
- The defect in F1 is only that the park is delayed; once parked, it costs nothing.

### F8. Profiler and trim threads (OK)

- `main.rs:425-427`: the profiler thread starts only when `flamewm_profiler::enabled()`.
- `main.rs:432-433`: one-shot 10 s sleep.

## Not done (needs its own unit)

1. F1 fix: single armed hidden request with remaining-time delay (changes drop timing, so needs a test on `visibility` and `HiddenCacheDue`).
2. F2: remove or repurpose `HiddenCache::deadline()` and fix the doc at `thumbs.rs:816`.
3. F4: batch `DirChanged` per drain.

## Verification

- Read-only audit. No `cargo`, no tests, no git writes, no captures.
- Files changed: `docs/fusion/V19-explorer-idle.md` (this file). No source edits.
