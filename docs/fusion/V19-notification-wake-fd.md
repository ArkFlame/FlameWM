# V19: notification image decode wake fd (design)

Status: implemented, UNBUILT, UNTESTED. The worker wake pair, accessors, shell registration
(`startup.rs`) and host forwards are in the working tree, uncommitted. Nothing has been compiled or
run; the verification list at the end is still open.

## Current behaviour (what polls today)

- Decode thread: `crates/flamewm-integrations-linux/src/notifications/image.rs:166-195`
  spawns `flamewm-notification-image`, a single FIFO thread. Each finished job is sent on the
  `finished` sync channel (`image.rs:180-187`). Nothing wakes the reactor.
- Result consumer: `ImageWorker::apply_ready` (`image.rs:220-`) does `try_recv` in a loop.
  It is reached only through `NotificationProvider::apply_images`
  (`notifications.rs:536-542`), which is called from:
  - `notifications.rs:484` (`apply_images(Instant::now())` on the D-Bus turn that submitted work), and
  - `notifications.rs:530-532` in `expire()`, only when `image_deadline <= now`.
- Poll cadence: `image_poll_interval` (`image.rs:93-101`) ramps 16 ms, 50 ms, 100 ms
  (`notifications.rs:49-53`). `next_poll` (`image.rs:141-148`) returns
  `min(now + interval, newest_submit + IMAGE_JOB_GIVE_UP)`.
- Give-up: `IMAGE_JOB_GIVE_UP = 2 s` (`image.rs:89`). `has_work` (`image.rs:132-136`) is false once
  the newest outstanding job is older than 2 s, so `image_deadline` becomes `None`
  (`notifications.rs:541`) and no wake remains. Late results are still applied when they arrive
  (doc comment `image.rs:85-88`), but only if something happens to poll.
- The reactor sees `image_deadline` through `next_deadline()` (`notifications.rs:583-589`),
  and the shell publishes it in `publish_toast_deadline` (`notification_host.rs:1086-1095`).
- Shell tick gate: `notification_host.rs:1005-1010` calls `provider.expire(now)` only when
  `next_deadline() <= now`. A ramped poll that is not yet due therefore does not run
  `apply_images` from the tick.

So a finished decode is noticed at the next 16/50/100 ms ramp step, not when it completes.

## Reference pattern (already in the tree)

- `crates/flamewm-integrations-linux/src/icon_service.rs:177-190`: `UnixStream::pair()`,
  both ends `set_nonblocking(true)`, writer cloned for workers.
- `icon_service.rs:347-357`: `wake_fd()` returns the reader raw fd; `wake_drain()` reads until
  `WouldBlock` or EOF.
- Shell side: `crates/flamewm-shell/src/notification_host.rs:484-494` (`icon_wake_fd`,
  `drain_icon_wake`) and `crates/flamewm-shell/src/startup.rs:683-698` (registration, with
  `FdAction::Remove` when the drain reports the worker gone).

## Minimal service-side change (owned by the notifications review agent; do not edit now)

File: `crates/flamewm-integrations-linux/src/notifications/image.rs` and `notifications.rs`.

1. `image.rs`, `ImageWorker` (`:118-127`): add `wake_reader: Option<UnixStream>` and
   `wake_writer: Option<UnixStream>`. Create the pair once, lazily, in `submit` before the thread
   spawn (`:166`), with both ends nonblocking (mirror `icon_service.rs:177-186`). Create it once
   per worker, not per thread: `apply_ready` resets `channels` on `Disconnected`
   (`image.rs:232-236`), and a fresh pair per respawn would strand the reactor fd.
2. Decode thread (`image.rs:169-192`): move `wake_writer.try_clone()` into the closure. After a
   successful `finished.send(...)` (`:180-187`), do `let _ = wake.write(&[1]);`. Ignore
   `WouldBlock`: a full pipe already means a wake is pending. Never block the worker.
3. Accessors:
   - `ImageWorker::wake_fd(&self) -> Option<RawFd>` returns the reader fd.
   - `ImageWorker::wake_drain(&mut self) -> bool` reads until `WouldBlock`, returns false on EOF.
   - `NotificationProvider::image_wake_fd(&self)` next to `watch()` (`notifications.rs:438`).
   - `NotificationProvider::on_image_wake(&mut self, now: Instant) -> bool`: runs `wake_drain`,
     then `self.apply_images(now)` (`notifications.rs:536`). It must call `apply_images`, not only
     drain: the tick does not call `expire` while the ramp is not due (see above), so draining
     alone would leave the result unapplied until the next ramp step.
4. Keep unchanged: `IMAGE_JOB_GIVE_UP`, `has_work`, `next_poll`, and the `image_deadline` ramp.
   The fd is additive, so it only ends a wait early. The ramp stays as the fallback if the
   wake fails.

Because the writer lives in `ImageWorker` (not only in the thread), the reader never reads EOF
while the provider lives. EOF handling is still required for teardown.

## Shell-side change (startup.rs, this agent's file once the accessors exist)

Insert after `startup.rs:698` (closing brace of the toast icon block), mirroring `:683-698`:

```rust
// Notification image decodes: one wake byte per finished job applies the raster on the
// wake instead of waiting for the 16-100 ms ramp. The give-up deadline is unchanged.
if let Some(host) = notifications.as_ref() {
    if let Some(image_fd) = host.borrow().image_wake_fd() {
        let image_host = Rc::clone(host);
        let image_wake = reactor.wake_deadline();
        reactor
            .register_raw_fd_with_action(image_fd, calloop::Interest::READ, move |_, _| {
                if image_host.borrow_mut().on_image_wake() {
                    // Publish the applied result on this turn so the tick drains it now.
                    image_wake.set(Some(std::time::Instant::now()));
                    flamewm_reactor::FdAction::Continue
                } else {
                    // Worker gone and its pipe reads EOF forever: unregister.
                    flamewm_reactor::FdAction::Remove
                }
            })
            .map_err(|error| format!("register notification image source: {error}"))?;
    }
}
```

`reactor.wake_deadline()` and `.set(Some(now))` follow the polkit pattern (`startup.rs:591-598`).
`NotificationHost` needs two `pub(super)` methods beside `icon_wake_fd` / `drain_icon_wake`
(`notification_host.rs:484-494`):

- `image_wake_fd(&self)` forwards to the provider's `image_wake_fd`.
- `on_image_wake(&mut self) -> bool` forwards to `provider.on_image_wake(Instant::now())`,
  and returns false when the worker is gone.

Ownership note: `notification_host.rs` and `notifications.rs` are not in this agent's scope.
Either give the two forwarding methods to a new small file under `crates/flamewm-shell/src/`
with `impl NotificationHost` (this needs `provider` at `pub(crate)`, which is a visibility
change), or have the owner of `notification_host.rs` add them.

Game mode: `notification_host.rs:1000-1003` defers the tick. Applied results still queue in the
provider and are flushed on exit, which matches the current behaviour.

## Invariants

- 2 s give-up stays. `next_poll` and `has_work` are not touched, and the fd never extends
  polling. A stuck decode writes no byte, so it adds no wake. A late result writes a byte and is
  applied, as `image.rs:85-88` already promises.
- No new timer. The reactor wakes only on a real completion or when the ramp is already armed.
- Nonblocking on both ends, so neither the decode thread nor the reactor can block.
- Unregister (`FdAction::Remove`) when the drain reports EOF, so a dead fd cannot spin the loop.

## Verification to run after implementation (not done here)

- Confirm a completed decode applies on the wake: the `image_deadline` ramp can be made to
  lapse in a unit test, and the result must still apply once the fd is readable.
- Confirm a stuck job still yields `next_deadline() == None` after 2 s.
- Per the repo rules, these are gates for the owning agents; nothing here was built or run.
