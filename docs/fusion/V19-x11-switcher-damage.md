# V19 X11 switcher thumbnail damage: audit and design

Scope: `crates/flamewm-wm-x11/src/wm/switcher*.rs`, plus the DamageNotify routing in
`transition.rs` and `events.rs`. Source-only audit by reading; no build or test was run.

## Current lifecycle (as read)

- Open: `switcher_step` (`switcher.rs:501-540`) calls `watch_switcher_damage(window)` for every
  listed window. That does `damage::create(NON_EMPTY)` plus one `damage::subtract` (2 requests per
  window; `query_version` is cached in `switcher.damage_version`).
- Event: `events.rs:55` dispatches every `DamageNotify` to `handle_damage_notify`
  (`transition.rs:287`), which routes to `switcher_damaged` (`switcher.rs:762`). That subtracts,
  calls `provider.damage(window)` and republishes when open.
- Close: `end_switcher_session` calls `release_switcher_damage()` (`switcher.rs:932`), which
  destroys every watch. Unmanage also releases one (`manage.rs:740`).
- Cache: `ThumbProvider` (`switcher_thumb_provider.rs`) holds up to `MAX_THUMBS = 24` thumbnails
  (LRU, about 2 MiB). `begin_session` (`:148-153`) calls `damage()` on every cached window that is
  not hidden. Hidden windows (minimised or other workspace) keep their last frame.

Cost per open: every visible listed window is recaptured. Each capture is a geometry read plus a
RENDER scaled copy or a `GetImage` readback, budgeted at `SWITCHER_CAPTURES_PER_TURN`. The
damage create and subtract are cheap by comparison.

Why the invalidation exists: while closed there is no damage object, so the WM cannot know whether
a window repainted. Invalidating every visible window at open is the only safe answer under that
design. It is correct. It is also the reason every open pays full capture cost.

## Proposed design: keep damage tracking while closed

1. Keep the watches alive across sessions. Create them lazily at first listing, and destroy them
   only in `release_switcher_damage_for` (unmanage). Remove the `end_session` drain.
2. Closed-state DamageNotify marks the window dirty (`provider.damage`) and does not subtract.
   NON_EMPTY fires only on an empty-to-non-empty change, so once a window is dirty no further
   events arrive until it is re-armed. Events are therefore bounded by captures: at most one per
   clean-to-dirty transition, not one per repaint frame (a video or blinking cursor costs one
   event, then nothing).
3. Arm before read. Immediately before each capture of `key.window`, subtract the damage region,
   then issue the GetImage or RENDER request. Subtracting after the read would drop paints that
   landed between read and subtract, and the cache would serve stale pixels. This is the
   critical ordering rule.
4. A cached thumb is "clean" only when the arm succeeded and the capture was stored after it.
   `request` serves a hit only if the entry is clean, not dirty, and fresh (see 5), or the window
   was hidden at session start (keep the current last-frame rule for hidden windows).
   `begin_session` then no longer invalidates visible windows.
5. Backstop TTL. Any change that does not raise damage (Present or GL paths, not verified here)
   would otherwise stay stale forever. Serve a clean entry only for a bounded age (proposed 10 s
   from its capture). Worst-case staleness is then bounded. This needs `Instant` in the provider;
   `request` currently has no clock.
6. `ThumbSource` gains `fn arm(&mut self, window: u32) -> bool { false }` (default: never clean,
   so fakes keep today's behaviour). `X11ThumbSource` gets a closure over `switcher_damage` and
   issues `damage::subtract`.
7. Lock: `drop_locked_cache` already clears entries; the clean set must be cleared with it.

Reopen cost with this design: clean windows cost only the thumbnail-to-RGBA conversion (the
preview ledger is cleared per open, so `thumb_rgba` runs). No X requests for clean windows. Only
dirty or expired windows are captured.

## Risks

- Damage semantics on the client window under redirected frames. The existing open-session path
  already relies on them, but the cross-session cache would expose any gap. The TTL bounds it.
- Subtract failures: the send result is not a checked reply. A server-side BadDamage would leave a
  watch that never fires. The TTL covers this; a checked subtract would add a round trip per arm.
- Events for windows that repaint before a capture can arrive late and mark a fresh thumb dirty.
  That is conservative and costs one extra capture, never a stale serve.
- Tests that assert the old invalidation must change: `switcher_thumb_provider.rs` tests around
  lines 441-475 (begin_session semantics) and `switcher_thumb_x11.rs` tests around lines 540 and
  694-695. The `Arc<Vec<u8>>` rgba change in `switcher.rs` (owned by a86b5f) sits in the same
  path and must be preserved.
- No cargo run here, so none of this is compiled or tested.

## Decision

Implemented by reading, source only (no cargo, nothing compiled or run). Files:
`wm/switcher_thumb_provider.rs`, `wm/switcher_thumb_x11.rs`, `wm/switcher.rs`. The Arc<Vec<u8>>
rgba path in `switcher.rs` is untouched.

As landed:

- `ThumbSource::arm(window) -> bool` (default `false`). `pump` calls it right before `capture`.
  `X11ThumbSource` gets an `arm_damage` closure; `pump_switcher_thumbs` builds it over
  `switcher_damage` and issues `damage::subtract`.
- A stored capture is clean (`clean: HashMap<window, captured_at_ms>`) only when its arm returned
  `true`. Any failed or unarmed capture removes the clean mark.
- `request(key, now_ms)` serves a hit only if the window is not dirty AND (clean and younger than
  `CLEAN_TTL_MS = 10_000`, OR hidden at session start). `begin_session` no longer invalidates
  visible windows; it records the hidden set.
- `switcher_damaged` marks dirty and no longer subtracts. The next arm clears the region.
- The watches live across sessions. `release_switcher_damage` (drain at session end) is removed.
  `release_switcher_damage_for` (unmanage, `manage.rs:740`) still destroys one, and
  `forget` (`manage.rs:739`) drops its cache, clean and hidden entries.
- Tests: `visible_window_is_recaptured_on_a_new_session` became
  `visible_clean_window_is_served_across_sessions_within_ttl`. New: `arm_precedes_capture`,
  `clean_window_expires_at_the_ttl`, `hidden_window_keeps_last_frame_even_past_the_ttl`,
  `dirty_while_closed_is_not_served_at_reopen`, `failed_arm_is_never_clean_for_a_visible_window`,
  `unarmed_recapture_clears_the_clean_mark`. `request` now takes the clock, so every provider
  test call changed. The ignored Xvfb test uses `monotonic_ms()` and the armed closure.

Open gap (not wired, recorded instead of guessed): reparent and resize do not drop the cache entry
or the watch. Those handlers live outside the owned files. Resize is still safe because the cache
key includes the source size, so a new size misses. Reparent is bounded only by the 10 s TTL. The
next unit is to call `switcher_thumbs.forget(window)` and `release_switcher_damage_for(window)` from
the reparent and configure paths in `manage.rs` or `events.rs`.

Proof status: every type and borrow was checked by reading. `arm_damage` borrows
`self.switcher_damage` while `switcher_thumbs` and `switcher_budget` are borrowed mutably. These are
disjoint fields, so the borrow is legal. The `Result` from `damage::subtract` is only tested with
`is_ok`, the same as the existing unchecked sends. Nothing has been compiled, so the first
`cargo test -p flamewm-wm-x11` is the real check.
