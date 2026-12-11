# V20 G35: scheduler control security design

Status: design only, UNBUILT / UNTESTED. No scheduler implementation or protocol
change is made by this document. Source inspected at workspace version 0.2.47;
the control protocol's own version is 0.1.4, not the workspace version.
Route: `flamewm-source-first` and `flamewm-semantic-modularization`; the brief
prohibits running `scripts/version`, Git, builds and tests. Version was read
from `Cargo.toml:5-6`.

## Existing boundary and evidence

* `crates/flamewm-control-core/src/lib.rs:30-45,90-244,322-331` owns the
  transport-neutral request vocabulary and dispatcher. Existing operations
  include window activation/minimization/close, application launch, settings,
  workspace/display/shortcut changes, panels, session and system actions.
  `crates/flamewm-control-wire/src/call.rs:4-54` decodes interface/member and
  validates arguments; XML is at
  `crates/flamewm-control-core/protocol/com.arkflame.FlameWM1.xml`.
* `crates/flamewm-control-dbus/src/lib.rs:40-49,137-204` owns the session bus
  name and dispatches calls. It checks the sender for ending a hotkey capture
  and moving a marquee, not as a general scheduler authorization. The name is
  a bus-supplied connection identity, not proof of a session or trusted UI.
  Owner loss releases capture/marquee state (`:64-78`).
* `crates/flamewm-dbus-reactor/src/lib.rs:65-92` opens a private bus connection;
  it does not authenticate each caller by UID or expose SO_PEERCRED for them.
  SO_PEERCRED on that connection would identify the bus peer, not each caller.
  No caller-credential lookup or socket control server was found in the five
  requested crates. `flamewm-session-core/src/lib.rs:1-4` is session launch and
  supervision policy, not a caller authenticator. Do not infer session
  membership from UID, an environment variable, a well-known name, or a
  client-provided PID.
* Existing Wayland publication blanks window titles and app IDs and panel app
  IDs while locked (`crates/flamewm-wm-wayland/src/control/publish.rs:29-60,
  140-159,285-288`). This is a projection, not evidence that every existing
  control read, X11 path, or signal is globally redacted. Scheduler privacy
  must be enforced independently at its own shared boundary for both WMs.
* Handoff `docs/fusion/V20-HANDOFF.md:33-46` requires identity verification,
  no cross-session throttling, immediate lease release at lock and related
  lifecycle transitions, and no process data while locked. UI is not policy
  authority (`docs/ARCHITECTURE.md:26,101`).

## Proposed contract

Add `com.arkflame.FlameWM1.Scheduler` on the existing object, advertised only
after the complete implementation is available as capability `scheduler-v1`.
The exact XML hunk below defines all public messages. `GetStatus` and
`Subscribe` return the same `a{sv}` snapshot. `Subscribe` atomically registers
the bus unique name and returns a snapshot with revision; `StatusChanged` is a
destination-addressed, payload-free invalidation carrying the new revision.
The client fetches again after invalidation and unsubscribes when hidden. Owner
loss, bus loss and service restart discard subscriptions; reconnect requires a
new subscription and snapshot. Never use the current broadcast snapshot helper
for this signal. Subscribe/read are authorized identically.

Snapshot v1 has mandatory `schema` (u32 = 1), `revision` (u64), `locked`
(bool), `enabled` (bool), `state` (enum string: off, active, unavailable,
recovering), `capabilities` (array of fixed enum strings), `conflicts` (array
of fixed enum strings), and `restore_health` (enum string). When unlocked only,
it may include `boost_app` (verified desktop application ID, not a title),
`reason` (fixed enum), and `caps` (bounded array of dictionaries containing
only a verified desktop application ID and numeric CPU usage/budget). Unknown
values are absent, never guessed. On lock or unknown lock state omit boost,
reason, caps and all application identifiers, usage, budgets and exclusions;
do not send a final pre-lock snapshot. Recheck lock state immediately before
each reply or queued signal is sent; discard stale queued sensitive replies
and publish a new redacted revision. Unlock requires a fresh authoritative
snapshot; no replay of pre-lock caches. Never log sensitive status.

No scheduler request, response, signal, error, or diagnostic field carries a
PID, cgroup path, executable command, command line, title, environment, or
arbitrary backend unit identifier. Existing unrelated application-launch
messages are not changed by this constraint. A desktop application ID is a
bounded, syntactically validated identifier resolved against a server-owned
application registry, never interpreted as a command or path. Reject unknown,
ambiguous, shared or unverified mappings; exclusion is a policy veto, not a
way to select a process for actuation. Store exclusions as user settings by
desktop ID; re-resolve on lifecycle changes. Never trust this ID alone to
establish process or cgroup identity.

`SetEnabled(false)` persists the user's off choice and urgently releases all
leases; true only permits policy after a fresh safe snapshot. `ReleaseAll` is
idempotent, releases existing leases urgently, and inhibits reapplication until
a subsequent explicit `SetEnabled(true)`; it does not silently enable anything.
`SetExcluded` changes one exclusion, with revision compare-and-swap; exclude
releases affected leases before acknowledgement, unexclude only permits normal
re-evaluation. Acknowledgement means durable preference committed and release
completed, not merely queued. Failure reports a fixed, non-sensitive error and
restore health; partial restore never claims success. Backend lease recovery
and original-value CAS remain the single scheduler owner's responsibility.

## Caller authorization and overload

The bus unique sender is required, must still own its connection, and is
resolved asynchronously through the bus daemon's Unix user credential lookup.
Require the compositor's UID **and** independently verified membership in the
same active graphical login session/seat as the scheduler. This lookup and
session binding are new work, not present authentication; fail closed on
missing credentials, disconnect, stale association, ambiguous session, inactive
seat, or an unavailable verifier. Pin the verdict to the unique name and
session generation, invalidate on owner loss, session/seat/lock transition or
bus reconnect, and revalidate before dispatch and before sending sensitive
data. Never block the reactor during resolution. A same-UID process or a
claimed well-known name alone is not authority; if the platform cannot verify
session membership, the scheduler interface stays unavailable. This is not
isolation from hostile processes already able to impersonate a verified
same-session principal; stronger isolation needs a separate trusted channel.

Only verified same-session peers may read/subscribe or mutate while unlocked.
At lock or unknown state deny all public mutations, including enable and
exclusion edits; internal lifecycle release bypasses public authorization and
rate limits. Authenticated reads/subscriptions may receive the redacted view.
No privileged cross-user override or arbitrary process operation is exposed.
The server must check authorization before decoding large payloads or dispatch,
with bounded validation after the fixed message header.

Per unique sender: token bucket 10 reads/second (burst 20), 2 mutations/second
(burst 4), one subscription, at most 64 exclusions and 255 bytes per ID.
Global: at most 32 subscribers and 128 pending scheduler requests; bound
credential lookups and outbound queues, coalesce invalidations to the latest
revision, and reject excess with a fixed Busy error. Limit unknown senders
before credential lookup as well. Internal lock/disable/recovery release has a
separate reserved urgent lane and cannot be starved by client traffic. Reject
stale revisions with Conflict; never echo input in errors. Limits are design
defaults, not measured performance claims.

## Exact proposed source hunks (not applied)

These are interface hunks, not a complete implementation. Additional typed
requests/responses, validation, dispatch, authentication, lifecycle and
transport changes are mandatory before advertising the capability.

`crates/flamewm-control-core/src/lib.rs:43-45`:

```diff
 pub const IFACE_CLIPBOARD: &str = "com.arkflame.FlameWM1.Clipboard";
 pub const IFACE_DESKTOP: &str = "com.arkflame.FlameWM1.Desktop";
+pub const IFACE_SCHEDULER: &str = "com.arkflame.FlameWM1.Scheduler";
 
 #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
```

`crates/flamewm-control-core/protocol/com.arkflame.FlameWM1.xml:26-29`:

```diff
   </interface>
 
+  <!-- Scheduler -->
+  <interface name="com.arkflame.FlameWM1.Scheduler">
+    <method name="GetStatus">
+      <arg name="snapshot" type="a{sv}" direction="out"/>
+    </method>
+    <method name="Subscribe">
+      <arg name="snapshot" type="a{sv}" direction="out"/>
+    </method>
+    <method name="Unsubscribe"/>
+    <method name="SetEnabled">
+      <arg name="enabled" type="b" direction="in"/>
+      <arg name="expectedRevision" type="t" direction="in"/>
+      <arg name="revision" type="t" direction="out"/>
+    </method>
+    <method name="ReleaseAll">
+      <arg name="expectedRevision" type="t" direction="in"/>
+      <arg name="revision" type="t" direction="out"/>
+    </method>
+    <method name="SetExcluded">
+      <arg name="appId" type="s" direction="in"/>
+      <arg name="excluded" type="b" direction="in"/>
+      <arg name="expectedRevision" type="t" direction="in"/>
+      <arg name="revision" type="t" direction="out"/>
+    </method>
+    <signal name="StatusChanged">
+      <arg name="revision" type="t"/>
+    </signal>
+  </interface>
+
   <!-- Windows -->
   <interface name="com.arkflame.FlameWM1.Windows">
```

Integration anchors: add typed request/response variants at
`crates/flamewm-control-core/src/lib.rs:90,245`, call/reply/signal
encoding and decoding at `crates/flamewm-control-wire/src/call.rs:4`,
`reply.rs`, `encode.rs`, `signal.rs`, then authenticate before dispatch at
`crates/flamewm-control-dbus/src/lib.rs:137-204`; use reactor-owned asynchronous
bus operations, not synchronous lookups inside the callback. Add lifecycle
redaction and urgent release at the shared scheduler owner, fed by both WMs.
The XML hunk alone is deliberately insufficient and must not ship by itself.

Versioning: keep existing 0.1.4 behavior intact; advertise `scheduler-v1`
only with this entire contract. Snapshot `schema=1` accepts additive optional
keys; unknown required schema or enum means unavailable, not guessed safe.
Never change existing argument signatures; incompatible semantics require a
new capability/interface version. Old servers lack the capability and clients
hide scheduler controls; old clients ignore the new interface. Capability,
protocol version and implementation must be updated together.

## Required future verification

Source-only phase: no build, tests, commands against a live session, or runtime
privacy/authentication claims. Before integration, test wire round trips and
malformed/bounded payloads; same UID different session, missing sender, stale
owner, disconnect/reconnect and failed credential lookup; revision conflicts,
rate and queue saturation; lock racing queued replies and signals on both WMs;
release on lock/bus loss/disable and restoration failure; subscription cleanup,
old clients/servers and unknown schemas. Native bus and disposable-session
tests need separate authorization under the handoff.

## Implementation hunks

This section supersedes the earlier proposed scheduler interface, caller
authorization, mutations, subscriptions, and verification assumptions for this
feature. It is a design, not applied code. The only new operation is the
read-only `com.arkflame.FlameWM1.ResourceScheduler.Status`; there is no mutation
request, subscription, or signal in this feature.

The parent decision is to use the same boundary as existing read-only queries:
the user's own session bus, with no per-caller check. Any same-UID process able
to access that bus can read the status, including unlocked app details; while
locked it can read the redacted status. This does not isolate hostile processes
of the same user or distinguish graphical sessions sharing a bus. That is
acceptable because the chosen boundary is the user account/session bus, not
individual applications. Do not add a caller verifier.

The existing `GetShellBootstrap` query provides the exact pattern: XML declares
a nullary method returning `a{sv}` (`crates/flamewm-control-core/protocol/
com.arkflame.FlameWM1.xml:12-14`); core declares its request and response and
dispatches through `PlatformHost` (`crates/flamewm-control-core/src/lib.rs:94,
249,322-354`); wire decodes and encodes the nullary call
(`crates/flamewm-control-wire/src/call.rs:4-10,283-290`) and encodes/decodes
the dictionary reply (`crates/flamewm-control-wire/src/reply.rs:15-17,98-100`).
The daemon reads arguments, decodes, dispatches, encodes and sends without a
general caller check (`crates/flamewm-control-dbus/src/lib.rs:142-160,185-190,
206-212,88-99`).

The following before/after hunks show the integration shape; helper definitions
and initialization described below are required, not existing APIs.

`crates/flamewm-control-core/protocol/com.arkflame.FlameWM1.xml:26-29`:

```diff
   </interface>
 
+  <interface name="com.arkflame.FlameWM1.ResourceScheduler">
+    <method name="Status">
+      <arg name="snapshot" type="a{sv}" direction="out"/>
+    </method>
+  </interface>
+
   <!-- Windows -->
```

`crates/flamewm-control-core/src/lib.rs:45,90-95,244-249,322-330`:

```diff
 pub const IFACE_DESKTOP: &str = "com.arkflame.FlameWM1.Desktop";
+pub const IFACE_RESOURCE_SCHEDULER: &str = "com.arkflame.FlameWM1.ResourceScheduler";
@@
     GetShellBootstrap,
+    ResourceSchedulerStatus,
     GetWindows,
@@
-#[derive(Debug, Clone, PartialEq, Eq)]
+#[derive(Debug, Clone, PartialEq)]
 pub enum ControlResponse {
@@
     ShellBootstrap(ShellBootstrapSnapshot),
+    ResourceSchedulerStatus(flamewm_api::resource_status::ResourceStatus),
@@
         host: &mut PlatformHost<E>,
         request: ControlRequest,
+        resource_status: Option<flamewm_api::resource_status::ResourceStatus>,
@@
             ControlRequest::GetVersion => ControlResponse::Version(current_version()),
+            ControlRequest::ResourceSchedulerStatus => ControlResponse::ResourceSchedulerStatus(
+                resource_status.ok_or_else(|| ControlError::from(FlameError::new(
+                    ErrorCode::Unavailable, "resource status unavailable"
+                )))?
+            ),
```

`ResourceStatus` has `PartialEq` but not `Eq` because its cap values are `f64`
(`crates/flamewm-api/src/resource_status.rs:40-58`), so response users requiring
`Eq` need updating rather than inventing float equality. Thread the added
dispatcher argument through all existing callers; non-status calls pass `None`.

`crates/flamewm-control-wire/src/lib.rs:32-36` imports the new interface
constant alongside the existing constants. Then
`crates/flamewm-control-wire/src/call.rs:6-10,286-290`:

```diff
         (IFACE_ROOT, "GetShellBootstrap") => nullary(call, ControlRequest::GetShellBootstrap),
+        (IFACE_RESOURCE_SCHEDULER, "Status") => nullary(call, ControlRequest::ResourceSchedulerStatus),
         (IFACE_WINDOWS, "GetWindows") => nullary(call, ControlRequest::GetWindows),
@@
         ControlRequest::GetShellBootstrap => nullary_call(IFACE_ROOT, "GetShellBootstrap"),
+        ControlRequest::ResourceSchedulerStatus => nullary_call(IFACE_RESOURCE_SCHEDULER, "Status"),
         ControlRequest::GetWindows => nullary_call(IFACE_WINDOWS, "GetWindows"),
```

`crates/flamewm-control-wire/src/reply.rs:15-17,98-100`:

```diff
         (IFACE_ROOT, "GetShellBootstrap", ControlResponse::ShellBootstrap(snapshot)) => {
             vec![WireValue::Dict(shell_bootstrap_dict(snapshot))]
         }
+        (IFACE_RESOURCE_SCHEDULER, "Status", ControlResponse::ResourceSchedulerStatus(snapshot)) => {
+            vec![WireValue::Dict(resource_status_dict(snapshot))]
+        }
@@
         (IFACE_ROOT, "GetShellBootstrap") => Ok(ControlResponse::ShellBootstrap(
             shell_bootstrap_snapshot(required_dict(single_reply(reply)?, "snapshot")?)?,
         )),
+        (IFACE_RESOURCE_SCHEDULER, "Status") => Ok(ControlResponse::ResourceSchedulerStatus(
+            resource_status_snapshot(required_dict(single_reply(reply)?, "snapshot")?)?,
+        )),
```

The new inverse helpers must serialize only DTO fields: generation,
capabilities, conflict, restore health, optional boost and cap groups, using
fixed enum values and bounded strings and collections. They must preserve
optional numeric values without loss, reject invalid/non-finite values, and
construct the decoded DTO through `ResourceStatus::new`; the present
`WireValue` has no floating-point variant (`wire.rs:5-22`), so its transport
and decoder need an explicit matching numeric representation. Never serialize
raw scheduler state.

Publisher placement: add `resource_status: Arc<Mutex<Option<ResourceStatus>>>`
to `State` in `crates/flamewm-wm-wayland/src/state/mod.rs:627-640` and to
`Wm<'a, C>` in `crates/flamewm-wm-x11/src/wm/mod.rs:444-448`. Initialize each
to `None` and share only that WM's slot with its scheduler worker and control
publisher. The worker replaces the whole snapshot; no queue accumulates. Bound
the number of cap groups and the byte length of each app ID and display name
before insertion, reject oversize/non-finite input, and never hold the mutex
while encoding or sending. A missing or poisoned slot returns Unavailable, not
a fabricated status. Reset it on worker shutdown/replacement; do not reuse a
pre-unlock snapshot as a fresh unlocked publication.

The control server does not own the Wayland lock fact: `State.session_locked`
is set at `crates/flamewm-wm-wayland/src/session_lock.rs:245-253`; the
Wayland service calls the server at `crates/flamewm-wm-wayland/src/control/
service.rs:286`. X11's WM reads the root lock property in
`crates/flamewm-wm-x11/src/wm/events.rs:930-943`, but its control callback
only has the host (`crates/flamewm-wm-x11/src/runtime/control.rs:81-115`).
Therefore the WM publisher must supply a current `locked: bool` to the control
path, defaulting to true when unknown; X11 must not use the existing
`session_is_locked` false-on-read-failure result as proof of unlock. Serialize
lock transitions with dispatch/reply on the owning WM loop, not a stale
periodic mirror. The following is the intended daemon hunk at
`crates/flamewm-control-dbus/src/lib.rs:185-190,206-211`:

```diff
-    let response = dispatcher.dispatch(host, request).map_err(to_flame_error)?;
+    let status = if matches!(&request, ControlRequest::ResourceSchedulerStatus) {
+        Some(publisher.snapshot()?)
+    } else {
+        None
+    };
+    let mut response = dispatcher.dispatch(host, request, status).map_err(to_flame_error)?;
@@
     } else {
+        if let ControlResponse::ResourceSchedulerStatus(status) = &mut response {
+            let locked = publisher.current_locked();
+            *status = ResourceStatus::new(
+                status.generation, status.capabilities.clone(), status.conflict,
+                status.restore_health, locked, status.boost_app().cloned(),
+                status.cap_groups().to_vec(),
+            );
+        }
         let reply = encode_reply(&call, &response).map_err(to_flame_error)?;
```

`publisher` is a new WM-supplied facade over the slot and the current lock
fact, threaded into `on_ready` and `handle_call`, not an existing daemon API.
Its `current_locked()` reads the WM-supplied current `locked: bool` at each
reply, including each message in a bus turn. The constructor already removes
boost and cap groups when locked (`resource_status.rs:60-79`); rebuilding here
also redacts a snapshot published before lock. No pre-encoded reply may be
queued across a lock transition; send on the same serialized turn or recheck
and rebuild immediately before send.

Remaining implementation gaps:

* Wire numeric/container encoding, inverse helpers, exact size limits, and
  malformed-input handling need implementation and round-trip tests.
* Thread the slot, current lock fact and new dispatcher argument through both
  WMs and all callers; test lock races, unknown locks, shutdown and unlock.
* Audit `ControlResponse` equality users after removing `Eq`, and test empty,
  poisoned and unavailable snapshot handling.

### Addendum: read-only Status, lock source and publisher (source-only)

Citation check, this pass (read-only `sed`/`rg`, no build or run):

* Verified: XML `GetShellBootstrap` at `protocol/com.arkflame.FlameWM1.xml:12-14`;
  wire decode `call.rs:7`, encode `call.rs:286`; reply encode `reply.rs:15-17`,
  decode `reply.rs:98-100`; `State.session_locked` at
  `crates/flamewm-wm-wayland/src/state/mod.rs:637-638`; the lock setter is
  `session_lock.rs` `enter_lock` (`*session_locked = true`, around `:243-253`);
  the Coordinator in `crates/flamewm-api/src/resource_worker.rs:29-57` is pure
  and holds no slot, so the `Mutex` slot is new code.
* Correction: the f64-bearing `CapGroup` is at `resource_status.rs:41-48`, not
  `:40-58`; `ResourceStatus` is `:50-58`.
* Not re-verified in this pass: the dbus `handle_call` line numbers
  (`flamewm-control-dbus/src/lib.rs:183-212`, approximate) and the X11 root
  lock read (`events.rs:930-943`). Treat those cites as approximate.

**Reply lock source.** The daemon cannot read the lock fact. `session_locked`
is a field of the Wayland `State` owned by the WM loop, and the X11 lock is a
root-window property read inside that loop. The `dbus` callback holds only the
bus message and `PlatformHost`. So the reply path takes `locked: bool` from the
WM publisher, defaulting to `true` when unknown (see the hunk above at
`lib.rs:185-212`).

**Publisher struct (new, `crates/flamewm-api/src/resource_status.rs`, append
after line 91).** One slot per WM, shared only with that WM's scheduler worker
and its control publisher:

```diff
+use std::sync::{Arc, Mutex};
+
+/// Design bounds: at most 64 cap groups; identifiers and names at most 255 bytes.
+pub const MAX_CAP_GROUPS: usize = 64;
+pub const MAX_ID_BYTES: usize = 255;
+
+/// Per-WM slot. The worker replaces the whole value; it never queues.
+pub type StatusSlot = Arc<Mutex<Option<ResourceStatus>>>;
+
+/// Reply-time view: `locked` is the WM's current lock fact, read on the WM loop.
+pub struct StatusPublisher<L: Fn() -> bool> {
+    slot: StatusSlot,
+    locked: L,
+}
+
+impl<L: Fn() -> bool> StatusPublisher<L> {
+    /// Publishes a bounded copy. Oversize or non-finite input is rejected, not clipped.
+    pub fn publish(&self, status: ResourceStatus) -> Result<(), ()> {
+        let ok = status.cap_groups().len() <= MAX_CAP_GROUPS
+            && status.cap_groups().iter().all(|g| {
+                g.app_id.len() <= MAX_ID_BYTES
+                    && g.cpu_percent.map_or(true, f64::is_finite)
+                    && g.budget_percent.map_or(true, f64::is_finite)
+            });
+        if !ok { return Err(()); }
+        let mut guard = self.slot.lock().map_err(|_| ())?; // poisoned: Unavailable
+        *guard = Some(status);
+        Ok(())
+    }
+
+    /// Redacted at read time: rebuilds through `ResourceStatus::new` with the current lock.
+    /// Missing or poisoned slot is an error, never a fabricated status.
+    pub fn snapshot(&self) -> Result<ResourceStatus, ()> {
+        let guard = self.slot.lock().map_err(|_| ())?;
+        let s = guard.as_ref().ok_or(())?.clone();
+        drop(guard); // never hold the mutex while encoding or sending
+        let locked = (self.locked)();
+        Ok(ResourceStatus::new(
+            s.generation, s.capabilities.clone(), s.conflict, s.restore_health,
+            locked, s.boost_app().cloned(), s.cap_groups().to_vec(),
+        ))
+    }
+}
```

The `Result<_, ()>` shape is a placeholder; the real type should be a small
enum (`Unavailable`, `Oversize`) with fixed, non-echoing messages. `locked`
must map unknown lock state to `true` before it reaches `StatusPublisher`.
Worker shutdown or replacement sets the slot to `None`.

**What this does NOT protect**

* Any same-UID process on the session bus can call `Status`. This is the chosen
  boundary, so unlocked app IDs are readable by it.
* Generation, capabilities, conflict and restore health are returned even while
  locked; only boost and cap groups are removed.
* The lock fact is only as fresh as the WM loop. A hung loop, or a lock that
  lands between the `locked()` read and the `send`, can expose one unlocked
  reply. The rebuild narrows this window; it does not close it.
* No per-caller rate limit exists for `Status`, so a same-UID client can flood
  the reply path. The design's read limits (10/s, burst 20) apply only if the
  capability is later reworked.
* Two graphical sessions sharing one bus are not distinguished.

**Gaps (<= 5)**

1. The wire has no float variant (`WireValue`, `wire.rs:5-22`); `cpu_percent`
   and `budget_percent` need an explicit numeric encoding with a finite check.
2. `StatusPublisher` and `StatusSlot` are not yet threaded into both WMs
   (`state/mod.rs:627-640`, `wm/mod.rs:444-448`) or into the dbus `handle_call`.
3. `Result<_, ()>` must become a typed error, and the `ControlResponse` `Eq`
   removal needs an audit of its callers.
4. No round-trip, malformed-input, poisoned-slot, lock-race or unlock tests exist.
5. Decide a rate or size bound for `Status` (see not-protected list).
