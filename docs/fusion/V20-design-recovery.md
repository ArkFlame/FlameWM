# V20 lease journal and session recovery design

Status: proposed, source-only, unbuilt and untested. This is not evidence that
the current scheduler, recovery service, or lifecycle integration exists.
The contract is `docs/fusion/V20-HANDOFF.md`, section 6. Workspace version:
0.2.47.

## Ownership and existing boundaries

The Linux resource backend is the sole owner of lease state and manager
mutations; the off-thread worker serializes its requests. The WM supplies typed,
generation-keyed snapshots, not manager handles. Native lifecycle acquisition
belongs in the reactor and is delivered as typed events; UI only displays
status. A recovery mode of an existing session binary calls the same backend
and journal implementation without starting a compositor or policy worker.
It must not depend on either crashed process.

`crates/flamewm-session-core/src/lib.rs` describes a process-independent
supervision policy; spawning, signals and parent-death handling belong to its
adapters. `crates/flamewm-lock/src/session.rs` fetches settings and display
information with a bounded wait, not scheduler lifecycle state. Do not make the
locker the lease owner or delay the keyboard grab for recovery.
`packaging/systemd/user/flamewm-session.target` is an unstarted template;
`scripts/flamewm-session-systemd.sh` renders per-token target and environment
units, with readiness and explicit wrapper cleanup. Neither is an existing
crash-recovery guarantee. Distro service configuration is not a per-session
lease supervisor.

## Journal and identity

Use a versioned, bounded journal under a dedicated
`$XDG_RUNTIME_DIR/flamewm/resource-leases/` directory, shared by this user's
sessions. Validate that the runtime directory and all opened directories are
owned by the real UID and private; create directories mode 0700 and files 0600.
Use directory-relative, no-symlink opens, verify regular files and ownership,
and reject malformed, oversized, unknown-version or duplicate records without
acting on their paths. Do not trust an environment-provided session identity.
The directory is not the supervised service's automatically removed
`RuntimeDirectory`: recovery must still find the journal after a service stop.

One atomically replaced snapshot contains a schema version, boot identity,
revision, bounded record count and records. Set explicit implementation limits
for total bytes, records and field lengths before enabling mutations; never
evict an unresolved record to make room. Each `AppliedLease` contains:

* an opaque random session token, authenticated logind session/seat and UID,
  backend/manager identity and manager epoch;
* unit identifier and verified cgroup identity including an incarnation marker,
  property and typed manager representation, never just a PID or unit name;
* exact original explicit value **or explicit unset/inherited state**, last
  confirmed applied value, pending intended value if any, and operation phase;
* snapshot generation, monotonically increasing lease revision, creation and
  last-change timestamps, and a transaction/operation ID.

Use a monotonic boot-scoped clock for deadlines; wall time is diagnostic only.
For same-filesystem updates write a private temporary file, flush and fsync it,
rename over the snapshot, then fsync the directory. Treat any write, sync,
validation, space, or locking failure as unhealthy: no new mutations. Perform
all disk and manager I/O off the UI thread. A user-wide exclusive lock protects
the whole read/modify/write and manager operation, including recovery; a
per-process mutex or per-session journal alone cannot arbitrate other sessions.
Use bounded acquisition and fail closed; never wait on it on the UI thread.
This protects cooperating FlameWM actors only, not other systemd clients.

## Write-ahead, rollback, and restore

Before each manager mutation, under the user-wide lock revalidate the session,
unit incarnation, generation and manager epoch, read the exact restorable
original and current value, and persist a prepared record with the original,
last confirmed value and the proposed value. Only after the journal is durable
may the manager call be issued. Read back and confirm the result, then durably
mark it applied before reporting success. If the call times out or the process
dies at any point, prepared means the call may or may not have happened:
recovery compares against both the pre-call and intended states; it never
assumes that a missing reply means no mutation. A second update to the same
property retains the first original, and journals both previous confirmed and
new intended states before acting.

For a multi-property plan, journal and apply each operation in order; on any
failure stop the plan and restore confirmed or possibly applied operations in
reverse order. Persist each outcome; leave uncertain or failed entries for
recovery, report degraded health, and forbid further reductions. A stale
generation, urgent promotion or release cancels queued demotions before
actuation. No transaction is advertised as atomic across manager calls.

Restore only after revalidating the exact manager and unit incarnation. If the
current explicit state equals our confirmed or in-flight intended state,
conditionally restore the saved original through the manager API, including
true unset/inheritance; if it already equals the original, retire the record.
If it differs, an external actor wins: do not overwrite it, retire the lease as
a conflict only after recording the outcome, and expose that conflict. Missing
unit with verified destruction may be retired; ambiguous identity, unreadable
state, failed restore, or unavailable manager remains unresolved and blocks
new mutations. Never write a systemd-owned cgroup directly as a fallback.
Durably remove a record only after confirmed restoration, verified destruction,
or recorded external-conflict disposition. Repeated recovery is idempotent.

This compare-and-restore requires an atomic conditional manager operation, or
an enforceable exclusive-writer guarantee covering *all* writers from comparison
through restore. A read followed by an ordinary setter is **not** CAS: another
client can change the value in between, including an ABA change back to the
same value. FlameWM's lock does not solve this. If neither condition, exact
original/unset representation, nor reliable readback can be demonstrated for
a property/backend, disable that mutation, including weight changes. Do not
claim ordinary systemd property setters provide CAS without proof.

Review fix: The systemd D-Bus `SetUnitProperties(name, runtime,
properties)` method has no expected-value or compare argument
(`.vendor/systemd/man/org.freedesktop.systemd1.xml:133-135,1724-1733`).
Read-then-set can overwrite another client's intervening write, and readback
cannot detect ABA. The user-wide lock excludes only cooperating FlameWM
writers. Therefore systemd mutations, including weights, remain disabled
unless an atomic conditional operation or an enforceable all-writer exclusion
covering comparison through restore is actually established, along with exact
unset and readback semantics. Use runtime-only changes; persistent settings
would outlive a reboot and the runtime journal.

## Supervision and crash recovery

Superseded: no separate worker process or worker unit exists. Lease custody
lives inside the compositor (`supervise()` in `resource_supervisor.rs`), and
recovery is the `--resource-recover` mode of the session binary. The
original proposal (a per-session user service whose `ExecStopPost=` runs
recovery) is retired. Where compositor death must still be recovered, the user
manager, not the compositor, starts the recovery command. Bind the
worker lifetime to the actual session and detect compositor disappearance;
place it in a supervised unit whose stop or unexpected main-process exit
reaches the post-stop action. The current target and environment oneshot alone
do not provide that binding. Do not enable actuation until the worker unit is
started, its recovery command and independent journal access are verified, and
the session supervisor can ensure cleanup on session end. Restart must not
reapply until post-stop recovery completes and a fresh session snapshot is
validated. Recovery uses the same user-wide lock and never contacts the dead
worker. It has a bounded execution time, reports failure, and retains the
journal for retry. A separate startup/reconnect sweep handles abandoned
records before admitting new leases.

Reference evidence, not runtime proof: `.vendor/systemd/man/systemd.service.xml`
lines 565–607 says `ExecStopPost=` runs on unexpected exit and failed startup,
must tolerate incomplete initialization, and participates in ordering; it also
runs during restart. `ExecStop=` alone is insufficient for startup failure.
`.vendor/systemd/man/systemd.exec.xml` lines 1659–1664 says a unit's
`RuntimeDirectory=` is normally removed on stop. The vendored
`pam_systemd.xml` lines 52–74 describes a user manager shared across
concurrent sessions and its termination and runtime-directory removal at final
logout. Thus post-stop is not a guarantee across manager failure, host crash,
final logout, or unavailable D-Bus. Release while the manager and journal are
still available; verify shutdown ordering in an authorized real session.
If cleanup cannot finish before either disappears, preserve unresolved health
where possible and do not promise recovery after runtime-directory deletion.
Hard quotas remain disabled unless the lifecycle and manager failure cases are
shown safe, including whether managed properties can survive loss of the
user manager or runtime directory.

Review fix: A logind session scope and `user@UID.service` are sibling system
units under the user's slice, not a parent-child lifetime binding
(`.vendor/systemd/man/user@.service.xml:35-60`). A shared user manager may
outlive one session. Final logout is not an unconditional manager exit:
lingering and stop-delay configuration affect its lifetime
(`.vendor/systemd/man/loginctl.xml:186-195`,
`.vendor/systemd/man/logind.conf.xml:192`). Do not rely on logout or scope
destruction to stop the worker; require an independently verified session-end
signal and ordering.

Review fix: Stopping the worker service must never stop an application unit,
session scope, user manager or shared slice, or signal application processes.
The worker service cgroup must contain only the worker and its own helpers,
never application processes; validate placement before enabling mutations.
`KillMode=control-group`, the default, kills remaining unit processes on stop,
and `mixed` can also kill the whole group
(`.vendor/systemd/man/systemd.kill.xml:63-76,100-102`). Changing KillMode to
`process` or `none` is not a safe substitute for isolation. Fencing may stop
only the isolated worker service; recovery changes properties only and never
kills apps. Session termination behavior outside FlameWM is not its guarantee.

Review fix: Named restorers and limits for each failure path:

* Compositor crash: the independent session supervisor detects disappearance,
  fences the isolated worker and asks the user manager to stop its service;
  its `ExecStopPost=` recovery mode restores the token's records.
* Worker crash: the user manager invokes that service's `ExecStopPost=`
  recovery mode; a startup/reconnect sweep retries unresolved records.
* Whole session crash or end: while the user manager and journal remain
  available, the independent session supervisor stops the worker and the
  post-stop recovery mode restores; otherwise the next available user-manager
  startup/reconnect sweep is the restorer only if the journal and target
  incarnation still exist. No session-scope teardown guarantee is assumed.
* User manager restart or failure: the user-manager startup/reconnect sweep
  is the restorer if the journal and target incarnation survive. Post-stop
  execution during manager failure is not guaranteed.
* Reboot or loss of the runtime directory: no journal-based restorer exists.
  The next user-manager startup sweep must not pretend to restore missing
  records. Enable mutations only after proving that no managed mutation can
  survive that loss, or providing a separately designed durable recovery
  mechanism with equivalent identity, arbitration and conditional-restore
  guarantees. Runtime-only setting alone is not proof for every failure.

These are proposed restorers, not existing services or verified guarantees.
If detection, fencing, ordering, survival or restoration cannot be established
for any applicable path, disable all affected mutations, including weights;
unresolved recovery blocks new leases.

## Lifecycle and arbitration

On lock request, suspend preparation, seat/VT deactivation, logout, output
removal affecting eligibility, user disable, manager or D-Bus loss, or loss of
trusted identity, immediately block new demotions and queue high-priority
release. On output removal recompute eligibility only from fresh output and
visibility state. On unlock, resume, seat return, reconnection, or new output,
first reconcile unresolved records and obtain a fresh complete snapshot and
generation; never replay an old plan. If the manager is unreachable, retain
the journal and retry on reconnection; do not claim that release succeeded.
Lock and suspend security must not wait indefinitely for resource recovery.

Only while at least one property is mutated or an operation is uncertain, the
supervisor monitors a bounded worker heartbeat and boot-scoped expiry. Missing
heartbeat, expired lease, worker exit or lost session ownership fences the
worker, stops its service and invokes recovery; expiry alone is not a restore.
No timer or heartbeat is required when the journal has no active or uncertain
leases. Establish a verified maximum detection and recovery time before quota
enablement; do not let a stale worker resume writes after fencing.

Issue a fresh unguessable token per real interactive session, bind it to
verified UID, logind session, active seat and worker incarnation, and revoke it
on exit. The user-wide lock and journal reserve each manager/unit/property to
at most one live token. Reject claims on shared or cross-session units, unknown
membership, conflicting tokens or stale incarnation; never transfer a lease
without resolving the old record first. An active session cannot throttle a
different session merely because both share a user manager or runtime dir.
Require positive evidence of a real, active, local interactive session and
non-nested compositor ownership; nested, remote/noninteractive or ambiguous
sessions are no-op. Environment variables alone are not proof of either
session or nesting; inability to establish these facts is no-op.

## Hard-quota enablement gate

All of the following must hold continuously, not merely at startup; otherwise
release existing quotas and disable further quotas:

1. Explicit user opt-in, supported backend/controllers and effective capacity;
   bounded group count, budget, floors and policy hysteresis from the handoff.
2. Trusted live session, active seat, unlocked and awake state, proven
   non-nested interactive ownership, fresh generation and actual fullscreen
   visibility; protected, shared, excluded, unknown or cross-session units
   cannot be capped.
3. Verified stable unit and process identity, authorized manager and scope,
   exact readable/restorable property semantics, and genuine conditional
   restore or proven exclusive writer; conflicts yield.
4. Private bounded durable journal, functioning user-wide arbitration,
   successful write-ahead and readback, no unresolved recovery, and a healthy
   independently supervised recovery path with fenced expiry and verified
   shutdown ordering.
5. Authorized disposable-session validation of partial apply, ambiguous
   replies, external writes/ABA, simultaneous sessions, worker and compositor
    crashes, whole-session loss, user-manager restart, reboot, manager/bus loss,
    lock, suspend, VT, logout, output removal and final logout. Source
    inspection alone does not satisfy this gate.

Weights are the default policy but are mutations too: they require the same
reversibility, identity and recovery guarantees. If those are unavailable,
the backend is a visible no-op rather than an unsafe weight-only fallback.
