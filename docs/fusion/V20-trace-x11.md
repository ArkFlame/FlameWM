# V20 X11 snapshot trace

Source-only proposal, not an implementation or runtime proof. Workspace version
0.2.47. Routes: `flamewm-source-first`, `flamewm-x11-window-manager`, and
`no-adhoc-scripts`. The renderer is not the authority. The proposed bridge is
inside the X11 WM runtime, not in `flamewm-render-x11`.

## One emission boundary

Use the end of the `run_with_hook` closure in `crates/flamewm-wm-x11/src/runtime/mod.rs::run`,
after `set_output_work_areas` at lines 795-798. The caller,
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

Cache by X server connection epoch and window lifetime, not a guessed canonical
client ID. Cap the cache and in-flight work together at 256 entries; overflow
is `None` and does not enqueue. Remove window references at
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

The feature hunk does not pretend to implement the owner, asynchronous
XRes transport, dirty propagation, cancellation, session feeds or snapshot
types. Their borrowing, error behavior and exact insertion ordering require a
complete implementation design. In particular, association must be rolled
back if later manage work fails; the removal and reconnect hooks must invalidate
the lifetime before any stale reply can be applied.

## Evidence limits

### Follow-up source findings

* Lock: `crates/flamewm-x11-desktop/src/lib.rs:116-167` creates a separate
  connection and writes the root `_FLAMEWM_SESSION_LOCKED` property before
  the lock child exists; clean unlock writes zero then deletes it. The atom is
  registered at `crates/flamewm-wm-x11/src/atoms.rs:156`. This is a writer,
  not an established trusted resource-policy receiver; X root properties can
  also be modified by other X clients. A missing property or lost supervisor
  must not alone prove unlocked. The lock and active-seat receiver, initial
  state, disconnect handling, and trust boundary remain unproven.
* Power: `docs/fusion/V19-CHECKPOINT.md:313` records that the existing X11
  idle code uses the screensaver query, not DPMS, and that DPMS integration was
  not started. RandR geometry alone does not establish powered state.
  `Output.powered` remains `Unknown` until a validated power source exists;
  global DPMS state must not be silently treated as individual connector power.
* Visibility: `crates/flamewm-wm-x11/src/client.rs:87-89` stores frame
  unredirection, and `wm/unredirect.rs:48-85` gates it on a mapped fullscreen
  frame, output coverage, opacity and switcher state. It is not a visibility
  verdict: the feature is optional, another window may cover a frame, and a
  failed redirect is recorded as false even when server state is unknown
  (`wm/unredirect.rs:136-161`). The searches of the WM and X11 renderer did not
  find a managed-window covered-region or `VisibilityNotify` verdict. Thus
  `visible` remains unknown unless another authoritative source is established;
  do not infer obscuration from redirection, mapping, or output coverage.
* Wake: `crates/flamewm-wm-x11/src/wm/event_loop.rs:127-135` takes changes
  and calls the hook before the second drain. That drain can consume the last
  readable X event and mark fresh changes. The following dispatch at line 153
  may then block indefinitely when `wait` is `None`: already-buffered work is
  not itself an fd wake. A conservative proposed correction, not applied, is:

```diff
--- a/crates/flamewm-wm-x11/src/wm/event_loop.rs
+++ b/crates/flamewm-wm-x11/src/wm/event_loop.rs
@@
         let drained = drain_pumped_events(&mut wm, &mut pump, conn.as_ref())?;
         wm.commit_super_tap();
         wm.tick_edge_drag(edge_sample, drained)?;
+        let wait = if drained > 0 {
+            Some(std::time::Duration::ZERO)
+        } else {
+            wait
+        };
         // After the drain: an effect begun by a drained event (e.g. try_start_open) must cap the wait.
```

  This forces another turn after any second-drain event, not a second emission
  on the current turn. It has not been compiled or exercised, and other
  post-hook producers must also wake or cap the wait when they dirty policy
  state. `docs/fusion/V20-HANDOFF.md:3` identifies the base as `9046d952c`;
  the checkpoint does not establish that commit's diff.

## Narrow closure: concrete proposed changes

The WM connection is `x11rb::connect(None)` in
`crates/flamewm-wm-x11/src/wm/event_loop.rs:48-60`, wrapped in
`Rc<RustConnection>`, with the selected root at lines 65-73. It is not a
thread-shareable worker connection. Workspace x11rb is pinned with defaults
disabled (`Cargo.toml:28`); the exact currently enabled extensions and `res`
addition are shown above. A worker must open its own connection to the **same**
server; it must not move this `Rc` across threads. If that server identity or
local transport cannot be verified, return `None`.

The minimal request-site hunk below replaces the earlier association sketch.
The inserted symbol is proposed, not present in the source:

```diff
--- a/crates/flamewm-wm-x11/src/wm/manage.rs
+++ b/crates/flamewm-wm-x11/src/wm/manage.rs
@@
         self.clients.insert(window, client);
+        self.v20_identity.enqueue_once(window, self.next_client_lifetime);
         if rule.as_ref().and_then(|rule| rule.floating) == Some(false) {
```

`enqueue_once` allocates at most one slot for this `(epoch, window,
lifetime)`, initially `None`, and uses a nonblocking bounded worker queue.
Queue failure, capacity exhaustion, unsupported XRes, failure, and malformed
or remote replies stay `None`; do not retry during this window lifetime.
The worker negotiates XRes 1.2 once and performs this request once per
accepted new window, never per motion or snapshot:

```rust
use x11rb::protocol::res::{ClientIdMask, ClientIdSpec, ConnectionExt as _};

let spec = ClientIdSpec { client: window, mask: ClientIdMask::LOCAL_CLIENT_PID };
let reply = conn.res_query_client_ids(&[spec])?.reply()?;
```

This is a proposed worker-side hunk, not compiled code; the imports, reply
decoding, version negotiation and connection setup do not exist in the WM
today. Decode exactly one matching local PID as a nonzero `u32`, otherwise
`None`. `LOCAL_CLIENT_PID` alone is not proof of a trustworthy local owner:
accept `Some(pid)` only after independently verifying the same local X server,
local owner and live process, including a process-start identity fence to avoid
PID reuse. Unknown or failed verification is `None`, never `_NET_WM_PID`.
Worker completion wakes the reactor, which checks epoch and lifetime before
applying it, marks the snapshot dirty, and discards stale replies. Remove the
slot on unmanage (`manage.rs:757`), invalidate on any later manage failure,
and clear all slots on connection loss. The existing lifetime counter
(`manage.rs:591,621`) saturates, so do not reuse it as a unique fence after
overflow: disable identity or introduce a checked epoch/lifetime counter.
The 256 bound includes queued, running and cached entries; no unbounded
completion queue is permitted. A worker can deliver completions through a
bounded queue and a reactor wake; full/disconnected means fail closed.

### Lock, session and power receivers

There **is** an existing X11 lock-property receiver:
`crates/flamewm-wm-x11/src/wm/events.rs:658-675` handles root
`PropertyNotify` and invalidates switcher thumbnails; `events.rs:940-943`
reads the typed property. The renderer independently reads it at
`crates/flamewm-render-x11/src/app/live_backdrop.rs:367-376,683-687`.
Neither receiver authenticates the X property writer, and the existing bool
maps missing/malformed to false. Do not reuse that bool as a trusted unlock.
The writer is `crates/flamewm-x11-desktop/src/lib.rs:116-160`. Add a typed,
authenticated lock-supervisor lifecycle receiver with an initial state and
disconnect-to-Unknown; `PropertyNotify` may conservatively mark locked or
invalidate but must never establish trusted unlocked. Deliver changes and loss
through a bounded reactor-waking channel. A trusted active-session receiver
and suspend receiver are not present in the inspected WM/session paths: add
one authenticated session-manager subscription with initial Active and
suspend state, owner-loss invalidation and reactor wake; until connected,
both are Unknown. The precise session-manager integration and authentication
symbol do not exist in the traced code.

RandR notifications already dirty topology (`wm/events.rs:113-115`) and are
reconciled at `runtime/mod.rs:687-724`. They are not a power receiver. No
DPMS receiver or per-output powered-state field was found in the inspected
WM, renderer and session paths. Add a separately negotiated DPMS state reader
on its own connection, with initial query, loss-to-Unknown and bounded
timer-triggered refresh plus reactor wake; X11 DPMS is global, not evidence
that a particular connector is powered. RandR output/CRTC changes invalidate
per-output power and geometry; per-output power stays Unknown absent a
trusted per-connector source. Never treat connected as powered.

### Visibility and stack

`wm/unredirect.rs:48-85` records a fullscreen frame eligible for bypass only
after coverage, mapping, opacity and switcher checks; `:136-161` records
request outcome, with failed redirect not proof of server state. This is not
proof of visibility. `wm/publish.rs:194-221` obtains root `QueryTree` order
bottom-to-top and maps managed frames to client IDs. `wm/stack_layer.rs:54-59,
74-94` invalidates that tree after restacking. A fresh complete root tree can
prove that one root child is above another at query time; the published
managed-client list omits unmanaged covering windows, shapes, transparency
and later changes. It cannot alone prove full coverage or lack of coverage.
Use `Unknown` for visibility and obscuration unless fresh complete root
stack, mapping, shapes, opacity, geometry, output and intervening mutations
are all validated; never promote unredirected fullscreen to visible.

### Single emission and latest-wins handoff

Replace the earlier after-flush sketch with exactly one publication after
work-area reconciliation:

```diff
--- a/crates/flamewm-wm-x11/src/runtime/mod.rs
+++ b/crates/flamewm-wm-x11/src/runtime/mod.rs
@@
             if let Some(areas) = areas {
                 wm.set_output_work_areas(areas)?;
             }
+            if v20_snapshot_owner.is_dirty() {
+                let snapshot = v20_snapshot_owner.build_checked(wm)?;
+                v20_latest.publish(snapshot);
+            }
             // Wake the reactor at the pending display revert deadline; None when nothing is pending.
```

These are new interfaces, not existing symbols: `build_checked` uses cached
state only, emits initially, increments generation with checked overflow and
clears dirty only on successful publication. For the bounded latest-wins
sender, use one shared `Mutex<Option<Snapshot>>` and one coalesced wake:
under the lock replace the slot with the newer snapshot, release the lock,
then signal the consumer; the consumer takes the slot under the same lock and
rechecks it while coordinating wake reset so a concurrent publish cannot
lose a wake. Never hold the lock across I/O or consumer processing. The slot
contains at most one snapshot; each replacement drops the superseded one.
Handle poisoned lock or disconnected consumer by invalidating the stream and
withdrawing eligibility, not pretending delivery succeeded. This mutex may
briefly contend, so consumer critical sections must remain bounded. Both
sender and owner are proposed and require implementation and verification.
The second-drain wake correction above remains necessary.

### Remaining gaps

* XRes reply decoding, local-owner authentication, process lifetime checks and
  same-server worker transport are not implemented or verified.
* Trusted lock, active-session, suspend and per-output power feeds do not
  exist in the traced paths; Unknown is mandatory until integrated.
* Complete stack/shape/opacity evidence and invalidation needed for an
  occlusion verdict are not implemented.
* Dirty propagation, sender wake coordination, disconnect handling and the
  second-drain wake correction remain unimplemented and untested.

No build, test, executable, installation, Git command, runtime probe or
product-code change was performed.
