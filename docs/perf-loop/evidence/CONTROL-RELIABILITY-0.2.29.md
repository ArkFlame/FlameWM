# Control/IPC error-path triage — v0.2.29

Read-only scout of control/D-Bus command error paths. Six findings; four repaired in the
same slice, two deferred with exact evidence.

## Repaired

1. **Shortcut rollback** (`platform/services/settings.rs`): `commit_shortcuts()` was queued
   before `persist_now`; a persistence failure left a live `SetShortcuts` command queued.
   Commit is now deferred until after successful persistence; a recording-port test
   asserts commits=0 and rollbacks=1 on failure.
2. **Lock supervisor failure** (`x11-desktop/lock.rs`): a supervisor thread-spawn error
   left the lock child alive and unsupervised. The child is now taken from a shared slot,
   killed and reaped before returning Err; forced-failure regression test added.
3. **Wallpaper mean retry** (`desktop/refresh.rs`, `main.rs`): a worker error still recorded
   publish success, so a failed mean was never retried. Both flags are now cleared on Err.
4. **Published-cache rollback** (`control-dbus/lib.rs`, `wm-wayland/control/publish.rs`):
   a failed signal send still advanced the seen/published revision cache, so identical
   later state was filtered and the shell kept stale windows/workspaces/panels/system.
   Caches are now restored on send error; regression tests added.

## Deferred with evidence

5. **D-Bus reply/ack ordering** (`control-dbus/lib.rs:74-92,156-192`): `pump.send(reply)?`
   aborts the signal loop, and some commands are acked before `Service::turn` drains their
   queued effect. Changing this alters client-visible ack semantics ("applied" vs "accepted")
   and needs a protocol decision, not a local patch. No change made.
6. **Apply-time revision fence** (`control/ports.rs:97-120`, `apply.rs:49-79`, `mod.rs:169`):
   `expected_revision` is discarded at enqueue, so a stale pager click can switch
   workspace/topology. `apply_command` has no revision parameter, `State` has no workspace
   revision, and the only revision owner/advancer is `Service::workspace_revision`
   (`mod.rs:171`, advanced in non-owned `mirror.rs:110-125`). A safe repair needs the
   revision carried in `Command`, a revision field on the shared desktop state, and edits
   to non-owned call sites (`service.rs:271`, `switcher.rs:240`). Reported BLOCKED by the
   owner rather than forced. Reopen only with those interfaces in scope.

No runtime or build claims here; the four repairs are verified by the integrated gate.
