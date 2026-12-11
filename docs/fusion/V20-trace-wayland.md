# V20 Wayland snapshot trace — incomplete

This is source research, not an implementation or runtime proof. The trace is
not complete enough to implement the requested snapshot safely. In particular,
the native Wayland client credential API and its error semantics have not been
verified from the pinned `wayland-server` source, and the renderer visibility
cache has not been proven current at the proposed boundary. Do not treat
unknown facts as negative facts or use an untrusted PID for policy.

## Candidate batch boundary

`crates/flamewm-wm-wayland/src/main.rs:740-753`, the callback passed to
`event_loop.run` in `run`, is a candidate: it runs after dispatch, and its
`service.after_dispatch(state)` can itself change state. The snapshot call
would have to follow that call, not precede it. This is not yet a proven
boundary for every backend, deferred state transition, or renderer cache.
Loop failure bypasses the callback (`main.rs:755-757`); teardown and worker
invalidation therefore need their own explicit handling.

Illustrative placement only, not an apply-ready patch (the method and its
state, generation and worker do not yet exist):

```diff
         if let Some(service) = state.control.clone() {
             service.after_dispatch(state);
         }
+        state.emit_resource_snapshot_after_dispatch();
     });
```

No exact bounded latest-wins sender hunk is supplied: worker ownership,
notification, shutdown, replacement and race handling remain untraced. A
bounded channel that merely drops a new snapshot when full is not latest-wins.
Generation must identify the session and advance monotonically, and stale
work must not be applied after session replacement or teardown.

## Evidence collected

* The proposed contract is `WindowResourceSnapshot` in
  `docs/fusion/V20-design-policy.md:193-202`: session, generation, enabled,
  seat activity, lock, optional output inventory, and apps. An app has unit,
  safety, exclusions and windows; a window has mapped, visible, focused, kind
  and bounds (`:160-191`). Workspace and occlusion feed these fields rather
  than appearing as independent snapshot fields.
* `model.rs:159-193` records client rectangle, workspace, minimized, mode,
  fullscreen lifecycle and owner. `WindowModel::visible_top_first_iter`
  (`model.rs:712-718`) filters current workspace and minimized state, not
  occlusion. `switch_workspace` and `minimize` update model state and its
  revision (`model.rs:901-917`); restore follows.
* Native Wayland `CompositorHandler::commit` is at `handlers.rs:339`;
  `new_toplevel` is at `:942`, fullscreen requests at `:1160` and `:1172`,
  and toplevel destruction at `:1200`. These are starting points, not a
  completed map/unmap/commit or focus trace.
* XWayland map handling is at `xwayland.rs:2340` and `:2369`; unmap and
  destruction both call `forget_x11` at `:2403-2408`. Fullscreen handlers are
  at `:2533` and `:2537`. Override-redirect surfaces and managed windows
  follow different map paths.
* `State::session_locked` is declared at `state/mod.rs:640`; lock and unlock
  paths are `session_lock.rs:154-210`. DRM logind pause, resume and activation
  are handled in `drm/events.rs:323-400`; input-device pause is distinct from
  primary DRM pause. `drm/outputs.rs:352-355` gates power commits on pause
  and `drm.session.is_active()`. How to expose an authoritative seat fact
  across all backends without a syscall remains unresolved.
* The renderer owns an `OcclusionCache` in `render/mod.rs:2628-2680`; it
  recomputes from an ordered stack when the key changes and keeps covered
  window IDs. Its freshness and accessibility outside paint must be established
  before using it. Recomputing occlusion in the emitter is prohibited.
* `Cargo.lock:2804-2805` pins Smithay 0.7.0 and `Cargo.toml:156` patches it
  to `third_party/smithay`. Smithay's X11 surface
  `get_client_pid` (`third_party/smithay/src/xwayland/xwm/surface.rs:956`)
  issues an XRes `LOCAL_CLIENT_PID` query. That query is not suitable inside
  the no-syscall snapshot boundary. The XWayland server's Wayland credentials
  identify the server, not an individual X11 client; `_NET_WM_PID` is not
  sufficient as trusted identity. A separately verified cached identity is
  required, or identity must remain unknown.

## Outstanding work

### Calloop ordering: previous blocker resolved

`Cargo.lock:1312-1315` selects calloop **0.14.4** directly for the Wayland
crate; the separate 0.13.0 entry at `Cargo.lock:230-234` is not that direct
dependency. The available reference checkout declares version 0.14.4 at
`.vendor/calloop/Cargo.toml:1-3`; its detached HEAD is
`7e4d3ac507b0b49dea2bc3b92d7eb2cc54dcd168`. The implementation is
`src/loop_logic.rs`, not `event_loop.rs`. The checkout's tag identity and
byte-for-byte equivalence to the locked registry package have not been checked.

In that reference implementation `run` calls `dispatch` and only then the
callback (`.vendor/calloop/src/loop_logic.rs:657-671`); `dispatch` calls
`dispatch_events`, then `dispatch_idles`, then returns (`:627-635`).
`dispatch_idles` takes the current idle vector once and executes that vector
(`:612-616`). Thus, on successful dispatch, the candidate callback follows
all non-cancelled callbacks in that iteration's taken idle batch, including
idles queued by its event callbacks. An idle queued by another idle is not in
the taken vector and is deferred; the hook is not a fixed-point barrier.
An event dispatch error skips both the remaining path and the run callback.
Stop requested during dispatch does not skip that iteration's callback: the
stop condition is checked at the next iteration. This is source-order
evidence, not a runtime proof. Registered idles include
`protocols/clipboard.rs:323`, `drm/init.rs:440`, and `input/pointer.rs:1665`.

`control/service.rs:366-383` calls popup focus, switcher completion, output
removal and output-scale synchronization after its mirror synchronization.
Any eventual emission must follow the entire call. The existing
`main.rs:754-767` error and teardown path still requires explicit invalidation.

The occlusion cache is private callback scratch containing the covered windows
of the **last callback pass** (`render/mod.rs:2625-2648`), refreshed from the
current ordered list only when that pass runs (`:2653-2673`, `:2859-2865`).
Its content-key validity within a pass does not prove freshness at the loop
hook. Map unproven actual visibility to `Fact::Unknown`, not `No`; the
workspace/minimized filter alone does not prove absence of occlusion.

For DRM, `output_power.rs:1-11` distinguishes target from last applied power;
`applied_mode` and `target_mode` are separate (`:229-235`), and application
finishes via `finish_apply` (`:275`). Initial applied state is On
(`:139-150`), so its provenance and behavior for unsupported, unregistered,
rebuilding, and non-DRM outputs still need proof before translating it to
`Fact::Yes` or `Fact::No`. Use `Fact::Unknown` where not proven; target is not
hardware confirmation.

The exact sender hunk remains undone: no existing resource worker or
ownership/shutdown contract has been established.
`sync_channel(1)` with `try_send` and a dropped full message is not a
replace-latest channel. An implementation must provide an atomic
replacement/notification protocol, disconnect handling, generation fencing,
and teardown invalidation, rather than claiming those properties for that
channel alone.

Trace the complete focus, native mapping and commit lifecycle, output inventory,
power and hotplug, workspace, lock, and VT state paths, including the backend
and `after_dispatch` call graph. Establish geometry and existing visibility
freshness, trusted native credentials and XWayland cache provenance; map every
contract field conservatively. Then provide exact before/after hunks for the
emitter and bounded latest-wins sender, plus X11/Wayland parity notes. No
build, test, runtime, installation, or version-control command was run.

## Exhaustive contract field mapping and remaining evidence

This table covers every field in the actual API, not just the design sketch
(`crates/flamewm-api/src/resource_policy.rs:10-149`). It describes proposed
conservative inputs, not an implemented producer. In particular, an empty
`apps` vector must not be presented as a complete inventory when membership is
unknown: it could remove previously controlled units.

| Field | Source or safe treatment |
| --- | --- |
| `session` | New session-epoch identity owned by the future resource controller; no authoritative source has been established. Must differ across replacement sessions. |
| `generation` | Strictly increasing per epoch, checked for overflow; allocate for every observation and immediately invalidate on lock, logout, output change and teardown, not merely on the next emission. |
| `enabled` | Resource-controller configuration; no current owner or setting traced. Do not invent an enabled value. |
| `seat_active` | DRM session activity and pause are distinct (`drm/events.rs:323-400`); nested and other backends are unproven. `Unknown` absent a complete authoritative cache. |
| `locked` | `State::session_locked` (`state/mod.rs:638-640`), set on lock and cleared on unlock (`session_lock.rs:154-181,200-201`); map true/false to Yes/No after those transitions. |
| `outputs` | Complete authoritative inventory only; otherwise `None`, including an unproven hotplug/rebuild interval. `None` is not an empty inventory. |
| `Output.id` | Stable output incarnation identity is unproven; output name alone has not been proven unique across replacement. |
| `Output.powered` | Last actually applied, not target, power only with established provenance; otherwise `Unknown` (`output_power.rs:139-150,229-235,275`). |
| `Output.bounds` | Authoritative global logical output rectangle only after scale/transform and topology provenance is established; otherwise `None`. |
| `apps` | Complete app **and resource membership** inventory, including windowless members; no complete source established. Do not silently omit unidentifiable or windowless workloads while claiming completeness. |
| `App.unit` | `Some(UnitId)` only after verified manager, unit, cgroup identity and reuse generation; otherwise `None`. `process_identity.rs:88-125,135-145` does not by itself establish exclusive membership. |
| `UnitId.manager`, `unit`, `cgroup_identity`, `generation` | Verified manager identity, validated unit, verified cgroup incarnation and unit-reuse generation, respectively; all currently unresolved. Unit name or untrusted PID alone is insufficient. |
| `App.safety` | `Eligible` only after complete verified safe membership, `Critical` for a positively identified protected member; otherwise `Untouchable`. Existing `classify_scope` returns `Untouchable` (`process_identity.rs:135-138`). |
| `App.excluded` | Explicit resource policy configuration; owner and lookup not established. Unknown cannot be encoded by this bool: fail closed, e.g. exclude until verified. |
| `App.fullscreen_opt_out` | Explicit app policy configuration; owner and lookup not established. Unknown cannot be encoded by this bool: opt out until verified. |
| `App.windows` | Complete windows belonging to the verified app, not merely visible windows; native and XWayland lifetime/identity joins remain unproven. |
| `Window.mapped` | Actual native or XWayland map/unmap lifecycle; current handler pointers above are not a complete proof. Use `Unknown` until verified. |
| `Window.visible` | Actual visibility including occlusion; last paint cache is not proven fresh here. `Unknown` unless an authoritative current fact is available; workspace and minimized filtering alone is insufficient for Yes. |
| `Window.focused` | Authoritative keyboard focus joined to the correct managed client and lock state; focus lifecycle and joins remain unproven, so `Unknown`. |
| `Window.kind` | Actual authoritative fullscreen state, not cover geometry or request alone. `Managed` stores mode, intent and phase (`model.rs:159-192,232-236`); mapping of pending phases is unproven, so `Unknown`. |
| `Window.bounds` | `Managed.rect` is client geometry in compositor coordinates (`model.rs:159-162`); map only after proving current committed logical geometry, valid positive dimensions and native/XWayland coordinate conversion; otherwise `None`. |
| `Rect.x`, `y`, `width`, `height` | Logical global origin and nonnegative logical extent; checked conversion to `u32`, never silently wrap negative sizes. Same contract applies to output and window rectangles (`resource_policy.rs:53-64`). |

Policy consequences matter: unknown output inventory or non-active/unknown seat
or non-unlocked/unknown lock returns an empty plan
(`resource_policy.rs:267-279`), while unknown mapped/visible/focused facts are
treated as visible and prevent background cap eligibility (`:251-264,300-309`).
The action layer must release existing leases when a plan is emptied, rather
than interpret an empty plan as permission to forget them.

## Unapplied hunk and sender boundary

The precise existing insertion site is:

```diff
--- a/crates/flamewm-wm-wayland/src/main.rs
+++ b/crates/flamewm-wm-wayland/src/main.rs
@@ -747,9 +747,11 @@
         if state.drain_capture_resync() {
             state.request_cursor_paint();
         }
         if let Some(service) = state.control.clone() {
             service.after_dispatch(state);
         }
+        state.emit_resource_snapshot_after_dispatch();
     });
+    state.shutdown_resource_snapshot_worker();
     // The loop has returned, including the `?` error path that skips the callback above. Nothing is
```

This is an exact placement proposal, **not an apply-ready implementation**:
both methods, initialization, identity, worker and their types do not exist.
Shutdown must run before backend destruction even on a loop error; the callback
must not enqueue after a logout/stop in the same dispatch.

A correct bounded sender needs one replaceable snapshot slot and a wakeup
protocol whose slot replacement and notification cannot lose a wakeup. It must
bound the in-flight item separately, handle disconnect, and serialize actual
manager mutations with invalidation: checking a generation immediately before
an external operation alone leaves a check-to-apply race. Lock, logout and
output change must fence in-flight old work at their authoritative transitions,
not wait for the next hook. Shutdown must reject new submissions, invalidate
the generation, clear the slot, coordinate any in-flight operation, and
conditionally restore owned leases; drop must invoke equivalent idempotent
release, including partial initialization and error paths. A blocked worker,
manager failure, process abort and conditional-restore failure need explicit
recovery semantics; a destructor cannot guarantee completion on abort.
`resource_lease.rs:1,32-49,121-142` provides bookkeeping and a comparison,
not the required external atomic conditional restore.

**Blocker:** exact before/after sender and fencing hunks cannot be supplied
honestly until a resource worker, its manager operation and conditional restore
primitive, lifecycle owner, and all invalidation call sites are specified and
traced. No source hunk is claimed to implement these requirements. No X11
parity claim, native credential proof, build, test, or runtime verification is
made. Route: source-first, reference-mining, semantic-modularization and
Rust-systems; the task forbids Git inspection, running the version script,
builds and tests, and writing route-ledger files.
