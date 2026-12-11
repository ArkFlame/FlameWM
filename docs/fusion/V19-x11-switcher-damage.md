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

Not implemented in this pass. The change spans three owned files and rewrites the invalidation
tests, and it cannot be compiled or exercised without cargo, which this task forbids. The design
above is the proposed next unit. Its correctness rests on the ordering rule (arm before read),
the clean-only serve rule, and the TTL backstop.
