# V39 Lane B: route control-port Lock through the tracked lock supervisor

Status: design proposal only. No repo source was edited, built or tested.

## Problem (confirmed by reading)

`WaylandDesktop` (crates/flamewm-wm-wayland/src/control/mod.rs:139) holds only shared handles
(`mirror`, `commands`, `staged_shortcuts`), never `State`. The supervisor hook needs `&State`,
so the port cannot reach it. The Lock branch therefore calls the untracked spawn directly.

Current code, crates/flamewm-wm-wayland/src/control/ports.rs lines 367-384:

```rust
SessionAction::Lock => {
    let command = lock_launch_command().ok_or_else(|| {
        FlameError::new(ErrorCode::Unavailable, "no launchable session lock client is installed")
    })?;
    let socket = std::env::var("FLAMEWM_WAYLAND_SOCKET")
        .unwrap_or_else(|_| "wayland-flame".to_owned());
    crate::session_lock::spawn_lock_client(command, &socket);
    Ok(())
}
```

Shortcut path, crates/flamewm-wm-wayland/src/session_lock.rs lines 49-73 (`lock_session_now`):
it re-resolves the plan, then `tracked_lock_launch()` and calls `launch(self, command)`.
With the supervisor installed, the hook (crates/flamewm-wm-wayland/src/drm/init.rs lines 1031-1051,
`install_lock_shortcut_supervisor`) returns early when `state.lock_surface().is_some()`, suppresses
spawns inside `LOCK_SPAWN_SUPPRESS` (5 s, init.rs:936, `spawn_suppressed` at init.rs:940), and
otherwise calls `spawn_tracked_lock` (init.rs:1018), which calls `track_lock_spawn` (init.rs:1071)
and arms `poll_lock_relaunch` (init.rs:1106). That is the tracked, relaunching path.

Command queue, crates/flamewm-wm-wayland/src/control/ports.rs:16-19 (`queue`) pushes onto
`Rc<RefCell<Vec<Command>>>`. `apply_command` in crates/flamewm-wm-wayland/src/control/apply.rs:5
drains each variant with `&mut State` after a bus turn (the file header says so). `Command::Logout`
(apply.rs:83-86) is the precedent for a session action that needs `State` and is delivered this way.

## Proposed change (smallest coherent)

Route the port through the existing command queue, exactly as `Logout` and `Spawn` already are.

1. crates/flamewm-wm-wayland/src/control/mod.rs, enum `Command` (after `Logout`, line ~135):

```diff
     Logout,
+    /// Starts the session lock client through the tracked supervisor (`State::lock_session_now`).
+    LockSession,
 }
```

2. crates/flamewm-wm-wayland/src/control/ports.rs, lines 367-384, replace the Lock branch:

```diff
             SessionAction::Lock => {
-                let command = lock_launch_command().ok_or_else(|| {
-                    FlameError::new(
-                        ErrorCode::Unavailable,
-                        "no launchable session lock client is installed",
-                    )
-                })?;
-                // (long comment about untracked launch)
-                let socket = std::env::var("FLAMEWM_WAYLAND_SOCKET")
-                    .unwrap_or_else(|_| "wayland-flame".to_owned());
-                crate::session_lock::spawn_lock_client(command, &socket);
-                Ok(())
+                // Capability gate stays here: with no launchable locker, refuse before any state
+                // change, so the session is never locked without a way to unlock it.
+                lock_launch_command().ok_or_else(|| {
+                    FlameError::new(
+                        ErrorCode::Unavailable,
+                        "no launchable session lock client is installed",
+                    )
+                })?;
+                // Drained after this bus turn by apply.rs, where `&mut State` reaches the supervisor.
+                self.queue(Command::LockSession)
             }
```

3. crates/flamewm-wm-wayland/src/control/apply.rs, in `apply_command` match (after the `Logout` arm, ~line 86):

```diff
         Command::Logout => {
             super::session::record_intentional_logout();
             state.loop_signal.stop();
         }
+        Command::LockSession => state.lock_session_now(),
     }
```

`lock_session_now` already holds the second-locker rule (live surface and 5 s spawn suppression, both in
the hook), so the port adds no extra check. `geometry_command` stays false for this variant, so the
repaint path is unchanged.

Optional cleanup (not required for the fix): `ports.rs` no longer calls `spawn_lock_client`, and
`FLAMEWM_WAYLAND_SOCKET` is read only by `main.rs`. If `spawn_lock_client` has no other caller, its
`pub` use should be checked (session_lock.rs:779) to avoid a new dead-code warning.

## Unsupported configuration (`lock: false`)

- The capability is already gated: `session_capabilities` (ports.rs ~305-320) advertises lock only
  when `lock_launch_command()` is `Some`. No change.
- The port's `lock_launch_command()` check (kept above) returns `ErrorCode::Unavailable` synchronously,
  before `queue`, so no `Command::LockSession` is ever queued when no locker resolves.
- `lock_session_now` also logs `no_lock_client` and returns if its own plan is `None`. That is a second
  line of defence, not the primary gate.

## Test to add (described only, not written)

Place in the `#[cfg(test)]` module of crates/flamewm-wm-wayland/src/drm/init.rs or session_lock.rs.
Extract the hook's decision into a pure fn first, so it can be tested without a `State`:

- `lock_spawn_decision(surface_live: bool, pending: Option<Instant>, now: Instant) -> bool`
  returns false when `surface_live`, false when `spawn_suppressed(pending, now)`, true otherwise.
  Cases: live surface -> false; pending 1 s ago -> false; pending 6 s ago, dead surface -> true;
  no pending, no surface -> true. The hook calls this function, so the test covers the real rule.

Port-level test (if `WaylandDesktop` can be built in a test with an empty `commands` vector):
- With `FLAMEWM_LOCK_CLIENT` set to a non-launchable name and no default client, `SessionAction::Lock`
  returns `Err(Unavailable)` and the `commands` vector stays empty.
- With a launchable client, it returns `Ok` and the `commands` vector ends with `Command::LockSession`.

Acceptance check for the real defect (manual, needs a session): start the compositor, lock, kill the
locker process, observe the stderr line `lock client exited while locked detail=relaunch` within
`LOCK_RELAUNCH_POLL`, and confirm the surface returns. Without a display, this cannot be proven, so
it stays UNVERIFIED.

## Risks

1. Dispatch becomes asynchronous. The port returns `Ok` when queued, not when the locker paints. This
   matches the old fire-and-forget spawn, but a caller that expects a painted lock will see the same
   `Ok` before the surface exists.
2. Orphaned locker. If a locker is alive but has not committed a surface within 5 s, a second request
   after the window spawns another client. Smithay refuses it (exit FAILURE), and `spawn_tracked_into`
   replaces `r.handle`, so the first client is no longer observed. Pre-existing for the shortcut; this
   change makes control-port requests hit the same case.
3. Exhaustive matches. Adding a `Command` variant breaks any other exhaustive `match` on `Command` in
   this crate or in tests. A grep for `Command::Logout` across the workspace must be run before apply.
4. Visibility. `lock_session_now` is `pub fn` on `State` in session_lock.rs:49; `apply.rs` uses
   `use super::*;`. Confirm `State` is the type that `impl` block targets and that it is reachable from
   `control::apply`. Not checked by a compiler in this review.
5. Mirror files. `Command` is an internal engine type. No `public/js` or TS mirror applies.
6. Shortcut and control both now go through `lock_session_now`. Any behaviour change there reaches
   both paths; the 5 s suppression applies to control requests too, so a rapid second Lock request
   from the control bus is silently a no-op (intended, but observable).

## Verdict

Design: sound and small (4 touch points: control/mod.rs enum, ports.rs Lock arm, apply.rs match arm,
plus an optional pure-function extraction in init.rs for the test).

Safe to apply without a build: NO. This is Rust with exhaustive matches, visibility and borrow
questions (risk 3 and 4) that only `cargo check` can settle, and the review rules forbid a build in
this lane. Apply it in the lane that owns the build, then run `cargo check -p flamewm-wm-wayland` and
its tests once. The drafted diff is the starting point, not a verified patch.
