# V20 Linux resource backend research

Status: **source-only design; actuation remains gated on version and recovery
validation**. Current upstream sources establish the wire encodings below,
not the behavior of every deployed version. No runtime behavior, permissions,
or kernel capabilities were tested.

## Sources fetched

Fetched 2026-12-11 UTC; moving `main`, `master`, and `latest` references are
snapshots, not pinned release guarantees:

* Linux: [cgroup v2](https://docs.kernel.org/admin-guide/cgroup-v2.html),
  [PSI](https://docs.kernel.org/accounting/psi.html), and
  [`kernel/sched/psi.c`](https://raw.githubusercontent.com/torvalds/linux/master/kernel/sched/psi.c).
* systemd: [delegation](https://systemd.io/CGROUP_DELEGATION/);
  [`dbus-cgroup.c`](https://raw.githubusercontent.com/systemd/systemd/main/src/core/dbus-cgroup.c),
  [`dbus-scope.c`](https://raw.githubusercontent.com/systemd/systemd/main/src/core/dbus-scope.c),
  [`dbus-manager.c`](https://raw.githubusercontent.com/systemd/systemd/main/src/core/dbus-manager.c),
  [`cgroup-util.h`](https://raw.githubusercontent.com/systemd/systemd/main/src/basic/cgroup-util.h),
  [`time-util.h`](https://raw.githubusercontent.com/systemd/systemd/main/src/basic/time-util.h).
* The requested [resource-control manual](https://www.freedesktop.org/software/systemd/man/latest/systemd.resource-control.html)
  and [D-Bus manual](https://www.freedesktop.org/software/systemd/man/latest/org.freedesktop.systemd1.html)
  returned 503 on 2026-12-11. Official upstream manual sources were fetched
  instead: [`systemd.resource-control.xml`](https://raw.githubusercontent.com/systemd/systemd/main/man/systemd.resource-control.xml)
  and [`org.freedesktop.systemd1.xml`](https://raw.githubusercontent.com/systemd/systemd/main/man/org.freedesktop.systemd1.xml).

## Ownership and constraints

The handoff `docs/fusion/V20-HANDOFF.md` assigns one Linux backend and one
off-thread worker, with generation-keyed snapshots, a bounded mailbox, an
urgent promotion lane, and no lost latest state. The compositor never waits
for D-Bus or cgroup I/O. Prefer the user systemd manager; use a separately
and explicitly delegated v2 subtree only when ownership and controller
permissions are proven; otherwise publish a visible no-op status. Never
write directly into systemd-owned cgroups. Weight is the default; quota is
opt-in and forbidden for shared or unknown game descendants. Honor the
handoff's identity checks, protected scopes, conflict/yield rules and
prohibited operations.

Create a uniquely named, application-owned scope only for a trusted launcher
child whose uid, session, start time and cgroup identity have been verified.
Keep the child gated before exec until the scope job succeeds; abort or launch
without resource control if setup fails. Do not migrate unrelated processes.
Scope lifetime follows all member processes, not just a leader
(`.vendor/systemd/man/systemd.scope.xml`). A pidfd is an exit/identity
handle, not permission to control a process or evidence of descendant
ownership. On pidfd unavailability, never silently replace identity validation
with a bare reusable PID.

## Existing dependencies and APIs

`Cargo.toml` and `Cargo.lock` pin `dbus` 0.9.12 and `rustix` 1.1.4;
`crates/flamewm-integrations-linux/Cargo.toml` already depends on both and
`flamewm-dbus-reactor`. No new dependency is needed.
`crates/flamewm-dbus-reactor/src/lib.rs` exposes
`BusPump::connect(BusKind)`, `watch`, `on_ready`, `wait_ready`, `send`,
`send_with_reply`, `call`, and `is_connected`, and reexports `Message`,
`Path`, `Signature`, `MessageItem`, and related argument types. Use its
existing session-bus pump and `Message::new_method_call`; `call` preserves
the remote error name. The worker owns the pump and handles its watch.
Alternatively the already available `dbus::blocking::Connection::new_session`,
`with_proxy`, `Proxy::method_call`, `add_match`, and `process` provide
blocking worker-only calls and signal dispatch; use one connection owner, not
two competing consumers. Heterogeneous `a(sv)` values can use
`dbus::arg::Variant<Box<dyn RefArg>>`; `dbus::Path` represents `o`.
`rustix::process::pidfd_open` returns an owned descriptor; integrate its
readiness with the existing reactor/event facilities, without signal sending.
Confirm target and feature gating before implementation.

## systemd protocol

Address `org.freedesktop.systemd1` at `/org/freedesktop/systemd1`, interface
`org.freedesktop.systemd1.Manager` on the **session** bus. The method and
signal signatures come from `.vendor/systemd/man/org.freedesktop.systemd1.xml`;
`src/login/logind-dbus.c::manager_start_scope` is an upstream example using
`fail` and a property array. The systemd reference is LGPL-2.1-or-later;
it is evidence only, not a production dependency.

* `StartTransientUnit(s name, s mode, a(sv) properties, a(sa(sv)) aux) -> o job`.
  Use mode `fail`, an empty auxiliary array, and a fresh `.scope` name.
  Properties include `Description` variant `s`, `PIDs` variant `au` with
  the validated gated child, and optional `Slice` variant `s` only when the
  chosen user slice is appropriate. `dbus-scope.c` reads `PIDs` as `au`;
  PID zero means the caller, so never use zero for the intended child.
  Treat the returned path as a job, not proof that the scope started.
* `SetUnitProperties(s name, b runtime, a(sv) properties) -> ()`.
  Always set `runtime=true`; use `CPUWeight` variant `t`, and, only on
  explicit quota opt-in, `CPUQuotaPerSecUSec` and `CPUQuotaPeriodUSec`
  variants `t`. These are systemd microseconds, not the literal two-field
  kernel `cpu.max` string. Preserve units and period; do not confuse quota
  percentage with an absolute CPU count.
  `runtime=true` applies immediately and stores runtime settings until reboot;
  `false` stores persistent settings for future boots. Runtime does not mean
  automatic cleanup when the client disconnects or scope policy ends.
* `GetUnit(s) -> o`, `GetUnitByPID(u) -> o` and standard
  `org.freedesktop.DBus.Properties.Get(ss) -> v` / `GetAll(s) -> a{sv}`
  resolve and read unit state, `ControlGroup`, `Delegate`, and properties.
  Read resource values from the actual unit-type interface exposed by that
  unit. Verify scope, cgroup and original PID identity again after the job.
* Install D-Bus signal matches before starting jobs, call `Subscribe() -> ()`,
  then correlate `JobRemoved(u id, o job, s unit, s result)` by job path and
  unit; only `done` is success. Track early signals that can arrive before
  the method reply. Subscribe to standard `PropertiesChanged(sa{sv}as)` on
  unit objects and `NameOwnerChanged(sss)` for manager replacement; re-read
  invalidated properties and reconcile after missed signals. Subscription and
  signal semantics are documented in the systemd manager manual.

`Delegate` is not permission to manipulate arbitrary systemd cgroups. Only
choose direct cgroup operations below a subtree explicitly delegated to this
backend, with controller availability, subtree control and writable ownership
verified. Systemd remains the sole writer for its own unit properties.

## Snapshot, restore and concurrency

Snapshot each property as an exact typed raw D-Bus value **and** its known
unset/inherited state before the first change, not just the effective kernel
value. `cpu.weight` default 100 is not proof that systemd's `CPUWeight` was
explicitly set; likewise unlimited `cpu.max` does not reveal whether a unit
property was inherited. Do not substitute 100 or a guessed unlimited number
to restore an unset property. Preserve quota and period together.

Current upstream `bus_cgroup_set_cpu_weight` accepts `t` values 1–10000,
`0` for idle, and `UINT64_MAX` (18446744073709551615) for unset; the
last writes the empty unit-file setting `CPUWeight=`. Do not send an empty
string or array as the variant. For `CPUQuotaPerSecUSec`, `t` zero is invalid;
`UINT64_MAX` is `USEC_INFINITY` and writes `CPUQuota=` (unlimited). For
`CPUQuotaPeriodUSec`, `UINT64_MAX` writes `CPUQuotaPeriodSec=` (default).
These empty settings are unit-file text generated by systemd, not D-Bus
variant payloads. The properties' getters expose their stored `t` values.

Quota is microseconds of CPU time per second: 100000 is 10% of one CPU;
the requested bandwidth per period is quota-per-second times period divided
by 1000000. Systemd clamps the period to 1–1000 ms and may increase it to
keep the quota interval at least 1 ms; default period is 100 ms. Do not
assume the effective kernel value equals the requested value.

An unset sentinel resets the setting in the runtime override; it does not
prove removal of that override or restoration of a pre-existing persistent
drop-in and its precedence. Raw effective properties alone cannot establish
configuration provenance. Do not mutate existing units unless supported
versions and configuration provenance permit lossless restore, including
runtime drop-ins; otherwise limit any future experiment to disposable owned
scopes. Do not guess or overwrite another writer.

Track manager unique owner, scope identity, generation, original values and
last values written. Before restore, re-read; restore only if identity still
matches and each current property equals our last write. If another writer
changed it, yield and report conflict rather than overwriting it. This
compare-then-set is not atomic: concurrent external writes can race; disable
actuation where exclusive ownership cannot be established. Restore on policy
exit while the scope exists; disappearance needs no write. Never kill or stop
a unit to simulate restoration.

Use finite per-call and per-job deadlines, bounded backoff and cancellable
worker operations. A timeout or disconnect is an **unknown outcome**, not a
failed write: do not blindly replay creation or restore. On reconnect obtain
the new bus owner, reinstall matches and `Subscribe`, re-resolve units, inspect
jobs and properties, revalidate process identity, then reconcile only current
generation. If ownership or outcome cannot be proven, yield. On shutdown
attempt bounded safe restore and report incomplete cleanup.

## cgroup v2 and PSI

The local systemd resource-control manual identifies `cpu.weight` (range
1–10000), `cpu.max` and its period field, and `cpu.pressure`; systemd's
`CPUWeight` uses the former. For a delegated subtree probe the cgroup2 mount,
namespace-visible path, `cgroup.controllers`, ancestor
`cgroup.subtree_control`, file access, and actual `cpu.weight`, `cpu.max`,
`cpu.stat`, `cpu.pressure` and cpuset files. Check ancestry limits and effective
cpuset; a local unlimited quota does not mean unlimited ancestor capacity.
Read `cpu.stat` for accounting/throttle evidence and PSI for pressure, not as
permission to change limits. Treat missing files, permission failures and
controller absence separately. Never turn on controllers outside delegation.

`cpu.max` is `$MAX $PERIOD` in microseconds, default `max 100000`;
`max` means no local limit. `cpu.stat` always reports hierarchical
`usage_usec`, `user_usec`, `system_usec`; the documented throttling and
burst fields require the controller and describe local fair-class bandwidth
throttling, not ancestor throttling. Probe actual fields on older kernels.

PSI triggers are optional. Open the relevant cgroup `cpu.pressure` separately
for each trigger and write `some <stall_us> <window_us>` or
`full <stall_us> <window_us>`, for example `some 150000 2000000`.
Keep that descriptor and poll `POLLPRI`; handle error/hangup, and close to
unregister. A second trigger write to the same descriptor fails with `EBUSY`;
notifications persist without rewriting and are limited to one per window.
The PSI manual specifies windows 500000–10000000 microseconds; unprivileged
windows must be multiples of 2000000. Current kernel `psi_trigger_create`
checks a nonzero window at most 10000000, threshold in 1..=window, and
`CAP_SYS_RESOURCE` in the opener's credentials for the privileged path.
Its current source does not enforce the manual's stated 500000 minimum;
choose the documented range for portability. CPU `full` at system level is
undefined and reported as zero; use cgroup CPU `some` for this design.
Missing PSI, denied opens and unsupported triggers require bounded sampling
fallback, not a claim of PSI support.

## Capability and failure matrix

| Probe or failure | Safe result |
| --- | --- |
| No session bus, no user systemd manager, unknown method or manager replacement | Report unavailable; attempt explicitly delegated v2 only if independently proven, otherwise no-op. Reconnect and re-probe. |
| cgroup v1 or hybrid without a usable unified CPU controller | No v2 resource actuation; report unsupported. Do not translate v2 weights into v1 shares speculatively. |
| CPU controller unavailable or disabled in the relevant delegated ancestry | No CPU weight/quota writes; report controller unavailable. Do not enable it outside owned delegation. |
| `EPERM`, `EACCES`, D-Bus access denied, read-only mount or missing delegation | Report permission/delegation failure; do not escalate or repeatedly retry writes. |
| `pidfd_open` unsupported, denied, PID exits or identity changes | Drop that target; never act on stale PID. |
| Scope job fails, times out, or unit disappears | No policy success claim; reconcile unknown outcomes and report failure or disappearance. |
| PSI unavailable/disabled or trigger unsupported | Disable PSI-dependent policy, report degraded monitoring; retain only independently safe functionality. |
| External scheduler changes property or membership becomes shared/unknown | Yield, mark conflict, do not apply quota or clobber the other writer. |
| Unset encoding or restoration unproven | Do not change an existing unit; report unsupported safe restoration. |

## Evidence gaps and required follow-up

Confirm behavior and provenance against each supported systemd/kernel version,
including runtime drop-in precedence and lossless removal; the moving upstream
sources do not prove older releases. Verify delegated controller enablement and
process placement under the no-internal-process rule without crossing the
delegation boundary. Verify D-Bus signal races and process gating with integration tests,
including manager restart, timeout, PID reuse, denied access, controller
absence and concurrent writers. This research phase executed no builds,
tests, or runtime probes; the design is not runtime proof.
