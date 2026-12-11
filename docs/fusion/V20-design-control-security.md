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
