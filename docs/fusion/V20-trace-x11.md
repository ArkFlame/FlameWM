# V20 X11 snapshot trace

Source-only proposal, not an implementation or runtime proof. Workspace version
0.2.47. Routes: `flamewm-source-first`, `flamewm-x11-window-manager`, and
`no-adhoc-scripts`. The renderer is not the authority. The proposed bridge is
inside the X11 WM runtime, not in `flamewm-render-x11`.

## One emission boundary

Use the `run_with_hook` closure in `crates/flamewm-wm-x11/src/runtime/mod.rs::run`,
immediately after `flush_wm_changes` at line 743. The caller,
`wm/event_loop.rs::run_with_hook` lines 110-135, drains the buffered event
batch, commits the Super tap and runs ticks before taking `WmChangeSet` and
calling this hook. The closure refreshes the display cache and handles display
transactions at runtime/mod.rs lines 677-724 before this proposed boundary.
This placement is preferable to emitting inside individual X event handlers:
the same turn can change several facets. The second drain at event_loop.rs
lines 135-137 is a *subsequent* batch: ensure the loop wakes for it and emits
its dirty state on the next turn, rather than emitting a second snapshot here.
Check the actual wait path and wake sources before implementation.

Keep a dirty bit covering every input below, including non-X11 session, lock,
power and asynchronous identity changes; those inputs must wake the reactor.
After reconciliation, if dirty, build one complete immutable snapshot from
cached authoritative state, increment a checked monotonic generation, and
publish it through a typed owner. Emit an initial snapshot too. No motion event
may trigger an XRes, property, geometry, display, or process query merely to
build a snapshot. Geometry changes that affect coverage must dirty the
snapshot; coalesce them at the boundary. Generation overflow must invalidate
the stream rather than wrap. If a source is unavailable or stale, represent it
as unknown and withdraw eligibility, not as a positive observation.

`WmChangeSet` alone is not established as covering all these inputs, and
`take_changes()` happens before deferred work and the hook. Do not equate it
with the proposed dirty bit without auditing every mutation. RandR refresh may
be skipped while `desktop_held`; its cached desktop geometry is then not
necessarily live output coverage. Invalidate coverage until a reliable live
topology is known. A failed refresh must likewise invalidate, not retain a
known-powered coverage verdict.

## State and lifecycle

| Input | Existing owner and transition | Snapshot interpretation |
| --- | --- | --- |
| Focus | `wm/events.rs:987-1005` accepts or rejects activation; `wm/window_ops.rs::focus_with_stacking` sets `self.active` at line 85; `wm/publish.rs:292-297` publishes `_NET_ACTIVE_WINDOW`. `events.rs:89-98` handles FocusOut for switcher behavior, not a general active-state assignment. | Use accepted canonical `active`, not the request. Trace all clear paths, including `window_ops.rs:243-244` and unmanage. |
| Fullscreen | Initial property read in `wm/manage.rs:183-197`; state messages in `wm/events.rs:1020-1032,1059-1100`; `wm/window_ops.rs::set_fullscreen` at 364 and `wm/client_state.rs:60-74` publish it. `client.rs:160-162` derives it from placement mode. | Require fullscreen **and** root-coordinate client/frame coverage of the relevant live output rectangle; fullscreen mode alone, maximized, and borderless are not coverage proof. Recompute from cached authoritative `placement.current` (`client.rs:18-25`) and output geometry on either change. Account for decorations, transforms and spanning explicitly; unknown is not coverage. |
| Hidden / mapping | `wm/events.rs:1060-1117` handles state messages; `wm/client_state.rs:64-66` publishes hidden from minimized. `events.rs:554-590` handles map notifications; 593-625 consumes expected unmaps, clears an unexpectedly unmapped frame and unmanages an unexpectedly unmapped client. Destroy dispatch calls unmanage at `events.rs:38-53`; actual removal is `manage.rs:757`. | `ManagedClient.minimized` and `frame_mapped` (`client.rs:47-54`) are distinct. The latter records the last frame map/unmap request, not a verified client viewability or occlusion measurement. Missing client mapping evidence is unknown. Do not turn `_NET_WM_STATE_HIDDEN` into an occlusion assertion. |
| Workspace | `ManagedClient.workspace`, `sticky`, and `visible_on` (`client.rs:26,47-48,137-139`); `wm/events.rs:699,983` handles desktop property/message; `wm/workspace.rs:181-203,250-293` reconciles frame mapping and `:361` publishes `_NET_WM_DESKTOP`. | Use current workspace and `visible_on`, with actual mapping evidence. `visible_on` means workspace/minimize eligibility only, not unoccluded visibility. No reliable complete occlusion source is established here: visibility stays unknown where proof is required. |
| Outputs | RandR events mark `display_topology_dirty` in `wm/events.rs:113-115`; `runtime/mod.rs:687-705` consumes and refreshes, then 708-724 handles transaction changes. `flamewm-api/src/display.rs:12-24` provides connected, geometry and mode. | Connected is not powered. `OutputSnapshot` has no powered field. A trustworthy power-state source and its wake/reconciliation path remain to be integrated; report powered unknown until then. |
| Lock / session | `flamewm-x11-desktop/src/lib.rs:116-160` has a lock-supervisor root property writer; `lock.rs` owns the supervisor. | A property write is not by itself a trusted complete session/suspend or screen-power feed. Integrate the authoritative lock and session lifecycle with fail-closed unknown on loss, wake the boundary, and release policy immediately. Exact active-session and suspend receiver wiring is not established by this trace. |

## XRes identity hook

The workspace pins x11rb 0.14.0 with default features disabled
(`Cargo.toml:28`); the X11 WM feature list does not enable `res`
(`crates/flamewm-wm-x11/Cargo.toml:32`). The identity research at
`V20-research-identity.md:25-46` identifies x11rb's existing `res` feature,
`ClientIdSpec`, `ClientIdMask::LOCAL_CLIENT_PID`, and XRes 1.2 negotiation.
No new crate is needed. Negotiate once per X server connection and fail closed
if unsupported. At `wm/manage.rs:617`, after successful association of a
previously unmanaged client XID, enqueue one asynchronous
`XResQueryClientIds` lookup using the **client window**, not the frame. Startup
adoption also reaches manage. Do not wait for the reply on motion or block the
WM reactor. Associate the request and reply with X server connection epoch and
window lifetime generation; ignore replies after unmanage or XID reuse.

Cache by X server connection and canonical X client ID, with references from
window associations; multiple windows of a single client share the result.
Deriving that canonical ID and coalescing first associations must be designed
against the negotiated X resource ID mask and verified protocol behavior; a
window XID alone is not a client ID. Remove window references at
`wm/manage.rs:757`; evict when the client lifetime ends or can no longer be
proved, and clear everything on reconnect. Distinguish lookup pending, failed,
remote and valid. Reject absent, malformed, zero, remote or unverified PID
values, and never fall back to `_NET_WM_PID`. A local PID reply is not enough:
trusted local X server/transport, UID, session, process start time, resource
unit ownership and shared-client ambiguity still need independent validation.
Async completion dirties and wakes the same snapshot boundary.

## Exact proposed anchor hunks (not applied)

Feature change, exact existing line:

```diff
--- a/crates/flamewm-wm-x11/Cargo.toml
+++ b/crates/flamewm-wm-x11/Cargo.toml
@@
-x11rb = { workspace = true, features = ["screensaver", "damage", "composite", "randr", "render", "shape", "sync"] }
+x11rb = { workspace = true, features = ["screensaver", "damage", "composite", "randr", "render", "shape", "sync", "res"] }
```

Emission anchor, exact existing line; the added method is an interface sketch,
not an existing or compilable implementation:

```diff
--- a/crates/flamewm-wm-x11/src/runtime/mod.rs
+++ b/crates/flamewm-wm-x11/src/runtime/mod.rs
@@
             flush_wm_changes(host, &control_for_hook, &integrations_for_hook, changes)?;
+            v20_snapshot_owner.emit_if_dirty(wm, host)?;
```

Association anchor, exact existing line; the added method is likewise a
proposed interface, not existing code:

```diff
--- a/crates/flamewm-wm-x11/src/wm/manage.rs
+++ b/crates/flamewm-wm-x11/src/wm/manage.rs
@@
         self.clients.insert(window, client);
+        self.v20_identity.associate(window);
```

These anchors deliberately do not pretend to implement the owner, asynchronous
XRes transport, dirty propagation, cancellation, session feeds or snapshot
types. Their borrowing, error behavior and exact insertion ordering require a
complete implementation design. In particular, association must be rolled
back if later manage work fails; the removal and reconnect hooks must invalidate
the lifetime before any stale reply can be applied.

## Evidence limits

The requested exhaustive read of all Rust source and full implementation-ready
before/after hunks are not complete. Lock/session receiver, verified output
power, actual visibility, client-ID extraction, async XRes integration and
post-second-drain wake behavior need further source tracing and tests. No build,
test, executable, installation, Git command, runtime probe or product-code
change was performed.
