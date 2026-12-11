# V19 shell toasts, OSD, launch feedback: deadline and idle-tick audit

Scope: `crates/flamewm-shell/src/{notification_host,notification_center,osd,launch_feedback,clipboard_list,calendar}.rs`,
plus the consumers that decide whether their deadlines can spin or go unserved
(`app/timers.rs`, `startup.rs`, `flamewm-integrations-linux/src/notifications.rs`,
`flamewm-applications/src/launch_feedback.rs`). Source-only reading; nothing was built or run.

## Result

No zero-timeout spin was proven in the owned files, so no code was changed. Four
missed-wake or stuck-state defects were found. None spins, but each can leave a
past-due deadline with no wake to serve it.

## Shared wake model (what makes a deadline "published")

- The reactor has one shared wake slot. `publish_wake` (`app/timers.rs:405-407`) uses
  `set`, which overwrites the slot each shell turn with the earliest of the shell owners.
- The notification host runs after that (`startup.rs:765-777`) and publishes with
  `min(old, deadline)` (`notification_host.rs:1086-1095`). Its toast deadline therefore
  survives only because the shell publish runs first. Reordering the closure would drop it.
- A tick that returns `Err` before its publish leaves the slot at the previous turn's value.

## Proven safe (no spin)

- Toast expiry (`notification_host.rs:1008-1010`): `expire` runs when the earliest deadline
  is due. Every branch clears or advances it: expired entries are removed
  (`notifications.rs:501-513`), `history_deadline` is cleared first in `persist_history`
  (`notifications.rs:331`), and `image_deadline` is reset by `apply_images` (`notifications.rs:534`).
  After a successful `expire`, the published `next_deadline` is strictly in the future.
- History arming (`notifications.rs:214-222`): arms only when dirty, and never leaves a past
  value that `expire` would not clear.
- Game mode (`notification_host.rs:999-1004`): returns before any publish, so no deadline is
  armed. The exit flush (`notification_host.rs:470-476`) runs `tick` once.
- Icon poll (`notification_host.rs:970-973`): `icon_poll_deadline` (`:122-141`) is always at
  least `now + 25 ms`, and the expired-limit branch clears `icon_wait` without arming.
- OSD (`osd.rs:195-210`, `:233-257`): `observe` sets `now + HOLD` before any fallible call, so
  a failed `show` still leaves a future deadline. The sample gate (`app/timers.rs:499`)
  includes `deadline.is_some()`, so a due OSD deadline always reaches `expire`. With no
  surface, `expire` returns `Ok` (`osd.rs:463-465`) and the deadline has already been cleared.
- Launch feedback (`flamewm-applications/src/launch_feedback.rs:262-286`): `expire` keeps only
  `started + TIMEOUT > now`. The returned expiry is therefore future. The poll deadline is
  `last_poll + interval` with `last_poll = now` on every query, so it is also future
  (`flamewm-shell/src/launch_feedback.rs:275-286`, `:450`).
- Clipboard list and calendar: pure state with no timer, no deadline, no wake.

## Defects found (not spins; documented, not fixed)

1. Toast deadline not published when the tick fails part-way. (High; the most likely real
   stall.)
   - `notification_host.rs:1008-1009`: `expire(now)?` returns before `publish_toast_deadline`.
   - `notifications.rs:521`: `pump.send(...)?` inside the `expire` loop leaves later expired
     entries in the map.
   - `notification_host.rs:1072-1074`: `runtime.show(...)?` returns before the publish at `:1080`,
     after `self.visible` was already updated at `:1032`. With the display off, a failed show
     leaves the toast's expiry unpublished, so the reactor can sleep through it until another
     wake arrives. The next tick does publish (`:1029`), so it self-heals.
   - Proposed fix (not applied): call `publish_toast_deadline(wake)` once right after the
     `drain_ui_updates` block (`:1014-1016`) and drop the three later calls. Projection does not
     mutate provider state, and `min` commutes with the other writers, so success-path output is
     unchanged.
2. Named-icon wait never arms a wake after the loader dies.
   - `notification_host.rs:492-494` unregisters the fd when `drain_icon_wake` returns false, but
     `icon_event_wake` stays `true` (`:452`, `:963-966`).
   - `poll_icon` then arms no deadline, so `ICON_WAIT_LIMIT` is checked only on a later wake.
     The fallback glyph stays until then. No spin.
   - Fix needs `icon_event_wake = false` from the fd callback, which holds an immutable
     `RefCell` borrow (`startup.rs:685-690`). Deferred.
3. OSD card can stay visible after a failed hide.
   - `osd.rs:471`: `runtime.hide(surface)` error propagates after the state deadline is already
     cleared (`:243`, `:253`). No retry, no spin. A later change repaints it.
4. Launch badge disables permanently on any `?` in tick.
   - `launch_feedback.rs:230`, `:277`, `:288`, `:302`, `:312` propagate errors.
   - `startup.rs:798-799` sets `disabled = true` on any error, and disabled is final. Intended
     per the comment, but a transient show/hide failure drops the badge for the whole session.

## Allocations per idle tick

- Notification `tick` on an idle turn: none. `drain_ui_updates` on an empty queue
  (`:1014`) collects an empty `Vec` with no heap allocation. `provider.active()` (which clones
  icon pixels) runs only when `active_dirty` (`:1024-1025`). `refresh_center(None)` returns
  before allocating when the centre is closed (`:813-815`) or unchanged (`:819-832`).
- `poll_icon` while an icon is in flight calls `drain_ready`, which returns a `Vec` that is empty
  until the raster arrives (`icon_loader.rs:526`). This is a bounded cost of about a dozen wakes.
- OSD: `tick_osd` sample gate (`app/timers.rs:499`) skips the sink and brightness reads.
  `update_workspace` returns early on an unchanged index (`osd.rs:395-397`).
- Launch feedback: `hide` makes no runtime call when nothing is visible
  (`launch_feedback.rs:474-492`). The dot mask is cached per size (`:315-326`).
- Clipboard list: `project` runs on popup change only (`app/clipboard_session.rs:123`).
- Calendar: no per-tick work.

Not re-verified: the borrowed-compare claim in `updated_launch_key` (`launch_feedback.rs:296-300`)
was taken from its comment.

## Risks

- Defect 1 is the only one with user-visible effect (a toast that does not expire until
  unrelated input). Apply the proposed move after a build can run.
- Any reorder of the closure in `startup.rs:712-775` (notification tick before the shell tick,
  or `publish_wake` switched to `min`) changes which deadline survives. Keep the order.
- No test was added. Adding a pure-predicate test would need cargo, which this audit may not run.
