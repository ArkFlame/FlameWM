# V20 research: external scheduling daemons

Source-only research; no daemon was queried and no runtime behavior was verified.
The workspace is 0.2.47. The V20 handoff is the governing policy, not these
upstreams. The three projects are absent by name from the local `.vendor`
directory; official upstream sources were read instead. Revisions below are
the upstream branch heads returned by the respective repository APIs; linked
branch files were read separately and could move. No upstream code is copied.
Classes below describe FlameWM, not a claim that an upstream feature is absent.

## Feral GameMode

* **Repository and revision:** [FeralInteractive/gamemode](https://github.com/FeralInteractive/gamemode),
  `a74b8106a2236d1f2696aa44c93bc4c8ef13b42e`; BSD 3-Clause.
* **Mechanism:** [`daemon/gamemode-sched.c`](https://github.com/FeralInteractive/gamemode/blob/a74b8106a2236d1f2696aa44c93bc4c8ef13b42e/daemon/gamemode-sched.c),
  `game_mode_apply_scheduling`, optionally changes scheduling and nice;
  the I/O priority path enumerates `/proc/<pid>/task`. Failures are logged
  rather than guaranteeing application. [`example/gamemode.ini`](https://github.com/FeralInteractive/gamemode/blob/a74b8106a2236d1f2696aa44c93bc4c8ef13b42e/example/gamemode.ini)
  documents `renice=0`, best-effort `ioprio=0`, screensaver inhibition and
  governor settings. Its soft realtime and global tuning are not V20 policy.
* **Client and prerequisites:** [`lib/gamemode_client.h`](https://github.com/FeralInteractive/gamemode/blob/a74b8106a2236d1f2696aa44c93bc4c8ef13b42e/lib/gamemode_client.h)
  exposes request start/end and status, including `_for(pid)` variants; status
  distinguishes inactive, active, registered client and failure. The daemon
  refcounts requests and checks client lifetime
  ([daemon README](https://github.com/FeralInteractive/gamemode/blob/a74b8106a2236d1f2696aa44c93bc4c8ef13b42e/daemon/README.md)).
  The daemon, session bus and permissions for the configured operations are
  required; renicing may require the `gamemode` group. Service ownership alone
  does not mean a game request is active.
* **Applicability / gap / class:** FlameWM's
  `crates/flamewm-shell/src/game_mode.rs` already detects focused fullscreen,
  but is not Feral registration or resource scheduling: **ALREADY PRESENT**
  for the local visibility signal, **DEFERRED** for external status and
  conflict handling. Do not impersonate the service or copy governor, GPU or
  realtime changes: **UNSAFE** under the handoff.

## System76 Scheduler

* **Repository and revision:** [pop-os/system76-scheduler](https://github.com/pop-os/system76-scheduler),
  `778f408b4e1c244ffbe47798f9e2fe45765f3dde`; MPL-2.0.
* **Mechanism and prerequisites:** [`data/config.kdl`](https://github.com/pop-os/system76-scheduler/blob/778f408b4e1c244ffbe47798f9e2fe45765f3dde/data/config.kdl)
  defines foreground nice 0 / best-effort I/O 0 and background nice 6 / idle
  I/O, plus session and system service profiles. The
  [README](https://github.com/pop-os/system76-scheduler/blob/778f408b4e1c244ffbe47798f9e2fe45765f3dde/README.md)
  specifies `/etc/system76-scheduler/config.kdl` overriding the distribution
  file under `/usr/share/system76-scheduler/`, and separate
  `process-scheduler/` assignments and exceptions. Both foreground and
  background profiles must be defined to enable foreground management.
  Matching rules include process, parent and cgroup conditions; they are not
  proof of application without the active configuration and daemon.
* [`daemon/src/dbus.rs`](https://github.com/pop-os/system76-scheduler/blob/778f408b4e1c244ffbe47798f9e2fe45765f3dde/daemon/src/dbus.rs)
  accepts `SetForegroundProcess(u32)`. In
  [`daemon/src/service.rs`](https://github.com/pop-os/system76-scheduler/blob/778f408b4e1c244ffbe47798f9e2fe45765f3dde/daemon/src/service.rs),
  `process_descended_from` walks tracked ancestors; foreground updates classify
  the selected PID and tracked descendants, subject to assignment rules.
  [`daemon/src/process.rs`](https://github.com/pop-os/system76-scheduler/blob/778f408b4e1c244ffbe47798f9e2fe45765f3dde/daemon/src/process.rs)
  maintains parent links; incomplete, exited or reparented processes make this
  an attribution hint, not proof of a safe resource boundary.
  [`daemon/src/priority.rs`](https://github.com/pop-os/system76-scheduler/blob/778f408b4e1c244ffbe47798f9e2fe45765f3dde/daemon/src/priority.rs)
  applies profiles to task threads. Its service and sufficient permissions
  are required for those operations.
* **Applicability / gap / class:** The planned V20 worker can learn from the
  foreground and descendant distinction but must establish identity and
  ownership independently. Cross-WM resource attribution, external-policy
  observation and a broker are **DEFERRED**; a PID or parent name alone is
  **UNSAFE** as authority to cap or move an entire process tree. The handoff
  forbids copying global scheduler tuning or realtime policy.

## Ananicy-cpp

* **Repository and revision:** [ananicy-cpp/ananicy-cpp](https://gitlab.com/ananicy-cpp/ananicy-cpp),
  `3554447c1ca495478bd00e002078847dfd2205d6`; repository
  [LICENSE](https://gitlab.com/ananicy-cpp/ananicy-cpp/-/blob/3554447c1ca495478bd00e002078847dfd2205d6/LICENSE)
  contains GPL version 3. Independently implement concepts; do not transplant
  code or assume licence compatibility.
* **Mechanism and prerequisites:** The
  [README, Rules / Types / Cgroups](https://gitlab.com/ananicy-cpp/ananicy-cpp/-/blob/3554447c1ca495478bd00e002078847dfd2205d6/README.md)
  documents JSON `.rules` keyed by process name, reusable `.types`, and
  `.cgroups` definitions such as a CPU quota. Configuration defaults to
  `/etc/ananicy.d/ananicy-cpp.conf` and rules to `/etc/ananicy.d/`, with
  environment overrides. Configurable operations include nice, scheduling,
  I/O priority, OOM adjustment and affinity; the README describes periodic
  full process scanning and systemd integration. Cgroup v2 support is
  described as limited. Cgroup creation and priority changes require the
  daemon's appropriate privileges and available controllers; the README's
  root-oriented setup is not a requirement for a properly delegated V20
  subtree.
* **Applicability / gap / class:** Rules show why process names and external
  cgroup migration can conflict with V20 ownership. Name-only targeting,
  affinity and blanket priority changes are **UNSAFE** for this handoff;
  importing Ananicy rules or managing its cgroups is **UNSUPPORTED** by this
  design. Detecting its active service and yielding is **DEFERRED**.

## Concrete coexistence and conflict status design

This is a proposed design, not implemented or runtime-tested. The Linux
backend worker, not the UI or WM, owns observation and the single-writer
decision. It reports immutable status alongside each generation-keyed policy
result; the UI only presents it.

1. On the **session bus**, use the bus daemon's `NameHasOwner` and
   `NameOwnerChanged` for `com.feralinteractive.GameMode`
   ([service file](https://github.com/FeralInteractive/gamemode/blob/a74b8106a2236d1f2696aa44c93bc4c8ef13b42e/data/dbus/com.feralinteractive.GameMode.service.in)).
   If owned, query the documented client status for the verified target PID;
   distinguish active-and-registered, active elsewhere, inactive and query
   failure. Avoid auto-starting the service just to detect it. A successful
   query does not prove which individual knobs are enabled.
2. On the **system bus**, watch ownership of `com.system76.Scheduler`
   ([unit](https://github.com/pop-os/system76-scheduler/blob/778f408b4e1c244ffbe47798f9e2fe45765f3dde/data/com.system76.Scheduler.service)).
   An owner indicates a running scheduler, not that a specific process is
   managed. Read effective configuration only as supporting evidence; a
   config file alone is not an active daemon. Do not send foreground changes
   or attempt to override its policy.
3. For Ananicy-cpp, inspect the system manager's `ananicy-cpp.service`
   `ActiveState` and `MainPID`, using the upstream
   [unit](https://gitlab.com/ananicy-cpp/ananicy-cpp/-/blob/3554447c1ca495478bd00e002078847dfd2205d6/ananicy-cpp.service)
   as the canonical unit name. A live active unit is evidence of a daemon,
   not proof a rule matches. Installed unit files or `/etc/ananicy.d` alone
   only mean configured/installed. Non-systemd or renamed instances may be
   missed; inaccessible manager or incomplete discovery is unknown, not absent.
   Compare `/proc/<pid>/cgroup` and relevant ancestry before each mutation;
   cgroup membership alone cannot identify its writer.
4. Publish per provider `absent | present-inactive | active | unknown`,
   evidence source, target PID identity including start time, observation
   generation, and a reason. Feral registration is target-specific; the other
   active states are daemon-level unless independently proven. Also publish
   per resource `clear | conflict | unknown`, chosen backend, and
   `applied | yielded | no-op | error`. Never label a service as an active
   target rule merely because it runs.
5. On active or unknown overlapping policy, lost bus access, PID reuse, or an
   unexpected cgroup move, stop new writes to that target and yield the
   overlapping resource; uncertain scope means conservative no-op. Release
   only FlameWM-owned settings through its owning backend, and only when
   ownership and current values still match; never restore over another
   writer. Re-evaluate on owner changes and before mutation. Absence of a
   detected service is not proof that no other writer exists.

No implementation, build, service query, policy change, or runtime validation
was performed. The worker, status transport, detection permissions, races,
and cross-daemon integration remain to be implemented and verified.
