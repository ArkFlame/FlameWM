# V20 recovery packaging design

Status: unit template added; packaging and command modes remain proposals,
unbuilt and untested. None of the existing-file hunks below has been applied.
Workspace version is 0.2.47. The handoff and
`V20-design-recovery.md` govern safety; this document does not enable resource
mutations or assert that the proposed command-line modes exist.

## Decision and ownership

Ship a per-session worker service template with an `ExecStopPost=` recovery
entry, not a post-stop action on the existing session target. The Linux resource
backend owns the journal and restoration; the independent recovery invocation
uses that same implementation, not the compositor, worker, locker, package
manager or the existing unrelated `scripts/flamewm-session-recovery` script.
The independent supervisor must detect session end and compositor loss, fence
and stop only the isolated worker service. The user manager runs post-stop
recovery when available. A separate startup/reconnect sweep must reconcile
abandoned records before new leases. The template alone supplies neither
supervision nor that sweep.

Evidence: `packaging/systemd/user/flamewm-session.target` is an unstarted
template, while `scripts/flamewm-session-systemd.sh` writes per-session target
and environment units and performs best-effort wrapper cleanup. Its target is
not an independently supervised worker. `scripts/package` stages files
explicitly rather than consuming `packaging/install-manifest.txt`; both paths
therefore need changes. `packaging/debian/prerm` and `postrm` deliberately do
not terminate sessions or manipulate user state. `install.sh` uninstalls only
recorded prefix files, without coordinating user sessions.

## Proposed files and hunks

These are implementation targets; the template exists but is not staged or
enabled. Implement the command modes and supervisor before shipping the unit.
The current session binary does not recognize either mode and can start the
normal session instead, so never start this template yet. The instance is a
fresh, validated, unguessable session token in a
restricted unit-instance-safe alphabet; the recovery implementation validates
it against the journal and authenticated session identity, never trusts the
instance alone. The worker's cgroup must contain only the worker and its own
helpers, not application processes. No `[Install]` section: do not globally
enable this template.

Added `packaging/systemd/user/flamewm-resource-worker@.service`:

```ini
[Unit]
Description=FlameWM resource worker for session %i

[Service]
Type=exec
ExecStart=/usr/bin/flamewm-session --resource-worker --session-token=%i
ExecStopPost=/usr/bin/flamewm-session --resource-recover --session-token=%i
TimeoutStopSec=30s
```

The modes are proposed interfaces, not current interfaces. Recovery must be
bounded within the stop timeout, report nonzero on unresolved work, retain the
private runtime journal, and never start a compositor or policy worker. The
supervisor starts this exact instance only after establishing the session
identity, recovery availability, safe process placement and fencing. It must
not restart/reapply before recovery and a fresh snapshot. No assumptions about
logout stopping a shared user manager are allowed. Actual executable paths,
mode parsing, timeout and systemd compatibility must be verified before
actuation; missing systemd or any missing guarantee means no-op.

The existing `crates/flamewm-wm/src/bin/flamewm-session.rs` needs early,
strict mode dispatch before normal session initialization. Exact mode-dispatch
hunks cannot yet be specified safely: the current public lease API plans
recovery but does not provide authenticated session identity, manager operations,
or conditional restoration, and the journal does not encode all required
write-ahead identity and operation state. No separate recovery binary is
specified by this design. Complete those interfaces and supervision first;
do not treat the template as a functioning recovery mechanism.

Add to `packaging/install-manifest.txt` next to the existing session target:

```diff
 packaging/systemd/user/flamewm-session.target    usr/lib/systemd/user/flamewm-session.target
+packaging/systemd/user/flamewm-resource-worker@.service    usr/lib/systemd/user/flamewm-resource-worker@.service
```

Add to the explicit source checks and staging in `scripts/package`:

```diff
     "$ROOT/packaging/install-manifest.txt" \
+    "$ROOT/packaging/systemd/user/flamewm-resource-worker@.service" \
     "$ROOT/packaging/debian/control.in" \
```

```diff
 install -m 0755 "$ROOT/scripts/flamewm-session-systemd.sh" "$STAGE$LIBEXECDIR/flamewm-session-systemd.sh"
+install -d -m 0755 "$STAGE/usr/lib/systemd/user"
+install -m 0644 "$ROOT/packaging/systemd/user/flamewm-resource-worker@.service" \
+    "$STAGE/usr/lib/systemd/user/flamewm-resource-worker@.service"
 install -m 0755 "$ROOT/tools/flamewm_desktop_services.py" "$STAGE$LIBEXECDIR/flamewm-desktop-services"
```

The release staging path above installs the binary in `/usr/bin`. Source
installs can use a different `--prefix`, and the current rewrite in `install.sh`
only scans `usr/share`. Extend it so the unit executes the matching binary:

```diff
         run find "$STAGE/usr/share" \( -name '*.desktop' -o -name '*.service' \) -exec sed -i "s|/usr/|$PREFIX/|g" {} +
+        run find "$STAGE/usr/lib/systemd/user" -name 'flamewm-resource-worker@.service' -exec sed -i "s|/usr/|$PREFIX/|g" {} +
```

For a nonstandard prefix, discovery by the user manager is not guaranteed:
the supervisor must verify the installed unit is discoverable and its loaded
commands resolve to the same installation before starting it. Otherwise disable
actuation. Do not silently copy units into a user's configuration directory.
The source archive manifest includes `packaging/`; verify the resulting source
archive contains the new file when packaging is authorized.

## Upgrade, removal and journal policy

The unit is package-owned under `/usr/lib/systemd/user`, not a Debian
conffile. Leave `DEBIAN/conffiles` unchanged; administrator overrides are
separate user/system configuration and are not package-owned. Do not enable,
disable, stop or restart arbitrary users' units from maintainer scripts. Do not
delete, edit or pretend to restore user journals on upgrade, remove, purge or
source uninstall. The current scripts do not coordinate leases; uninstall can
remove the executable before a running worker's post-stop action executes.
Upgrade can replace it with an incompatible executable or schema. Thus these
hunks alone are **not safe to enable actuation**.

Before enabling, design and verify an upgrade/removal protocol that fences
every affected live worker and completes recovery while a compatible executable
and journal remain available, or retains an independently executable compatible
recovery artifact until all outstanding leases are resolved. It must handle
multiple users and sessions, failures, interrupted upgrades, downgrade and
source uninstall, without killing applications or clearing unresolved records.
An unavailable manager, unknown journal version or failed restore remains
unresolved and blocks new leases; compatible startup/reconnect recovery retries.
Never migrate or discard an unreadable record speculatively. The runtime journal
can disappear on logout or reboot: no recovery is promised after its loss, and
mutations remain disabled unless the recovery design's survival gate is proven.
The package cannot retroactively guarantee recovery after its removal.

Even with packaging resolved, systemd property mutations including weights
remain disabled until conditional restore or enforceable all-writer exclusion,
exact unset semantics, readback and the other recovery gates are proven.

## Debian dependency impact

No new Debian runtime or build dependency and no changed version constraint are
proposed; leave `packaging/debian/control.in` and the package matrix unchanged.
The apt-intel dependency-change gate in `AGENTS.md` is not triggered by this
proposal. Systemd availability is a runtime capability gate, not a new package
dependency; lack of it must not break the desktop. If a later implementation
changes any dependency or constraint, that gate and native target-release APT
resolution apply before the change.

## Proposed changelog text

Add under the appropriate unreleased heading in `CHANGELOG.md` only after the
corresponding implementation lands:

```markdown
- Resource recovery: package a per-session worker unit with post-stop lease
  recovery. Recovery and upgrade/removal safety are not runtime-verified;
  resource mutations remain disabled until the recovery gates are proven.
```

## Handoff and verification limits

Route evidence: `flamewm-source-first` and
`flamewm-semantic-modularization`; owner boundaries follow
`docs/ARCHITECTURE.md` and the recovery design. Read the handoff, recovery
design, packaging manifests and Debian scripts, distro service configuration,
installer, package matrix script and session startup units as source only.
No package, build, test, runtime, installation, service or Git command was run.
The orchestrator must validate the eventual unit, both packaging routes,
custom prefixes, per-session isolation, interrupted upgrade/removal and crash
recovery in explicitly authorized environments; no such result is claimed here.

## Mode dispatch hunks

Status: proposed, NOT applied. Source read only (`rg`, `sed`); no build, test,
run, install or Git command was run. Every hunk below is a design target.

### Real entry points (verified by source)

- `crates/flamewm-wm/src/bin/flamewm-session.rs` `fn main()` is the only binary
  the unit can target. `packaging/install-manifest.txt` maps
  `.target/release/flamewm-session` to `usr/bin/flamewm-session`.
- Today `main()` installs the panic hook and last-gasp hook, then only checks
  `env::args().nth(1) == "--check"`. Any other argument falls through to
  `execute()`, which forwards `env::args().skip(1)` into `build_launch_plan`.
  So `--resource-worker` or `--resource-recover` today would start a full
  session. This is the defect the unit file exposes.
- `crates/flamewm-wm/src/bin/flamewm.rs` (WM) and
  `crates/flamewm-shell/src/main.rs` (shell, `--quick-control-host` only) are
  not the session entry and need no change.
- `scripts/flamewm-session-wrapper` runs `exec flamewm-session "$@"`, so
  arguments reach the binary unchanged.
- Recovery core: `crates/flamewm-platform/src/resource_recovery.rs`
  `run_sweep(guard: &LockGuard, io: &mut impl SweepIo, now: u64, session_token: u64) -> SweepReport`;
  `SweepIo` has `context`, `observe`, `restore`. Journal:
  `crates/flamewm-platform/src/resource_journal.rs` `Journal::open(&Path)`,
  `try_lock(&self) -> LockGuard`, `read`, `write`.
- No worker loop exists anywhere in the tree. `--resource-worker` has no
  implementation to dispatch to.

### Hunk 1: strict early dispatch (flamewm-session.rs)

Before:
```rust
fn main() {
    let fallback = fallback_log_path(getuid().as_raw());
```

After:
```rust
/// Exit codes for mode dispatch. Any code other than `None` from the dispatcher means no session started.
const EXIT_OK: i32 = 0;
const EXIT_UNRESOLVED: i32 = 1;
const EXIT_USAGE: i32 = 64;        // EX_USAGE: unknown or malformed argv
const EXIT_CONFIG: i32 = 78;       // EX_CONFIG: no XDG_RUNTIME_DIR, journal open or boot id failure
const EXIT_TEMPFAIL: i32 = 75;     // EX_TEMPFAIL: journal lock busy, retry later
const EXIT_NO_WORKER: i32 = 69;    // EX_UNAVAILABLE: worker role not implemented

/// Returns `Some(code)` for every non-session invocation. `None` means the normal
/// session path, reachable only with no arguments or exactly `--check`.
fn early_mode_dispatch(args: &[std::ffi::OsString]) -> Option<i32> {
    let text: Vec<&str> = match args.iter().map(|a| a.to_str()).collect::<Option<Vec<_>>>() {
        Some(v) => v,
        None => return Some(EXIT_USAGE),
    };
    match text.as_slice() {
        [] | ["--check"] => None,
        ["--resource-worker", token] => match parse_session_token(token) {
            Some(_) => Some(EXIT_NO_WORKER),
            None => Some(EXIT_USAGE),
        },
        ["--resource-recover", token] => match parse_session_token(token) {
            Some(t) => Some(run_resource_recover(t)),
            None => Some(EXIT_USAGE),
        },
        _ => Some(EXIT_USAGE),
    }
}

/// Accepts exactly `--session-token=<decimal u64, nonzero>`; no other form.
fn parse_session_token(arg: &str) -> Option<u64> {
    let digits = arg.strip_prefix("--session-token=")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok().filter(|t| *t != 0)
}

fn main() {
    // Strict dispatch runs before any side effect: no panic hook, no log, no session env.
    let argv: Vec<std::ffi::OsString> = env::args_os().skip(1).collect();
    if let Some(code) = early_mode_dispatch(&argv) {
        std::process::exit(code);
    }
    let fallback = fallback_log_path(getuid().as_raw());
```

The unit passes two argv elements, `--resource-worker` and
`--session-token=%i`, which is the shape the two-element arms match. Any other
shape, including a single `--session-token=` element or extra flags, is 64.

### Hunk 2: recover mode (flamewm-session.rs)

```rust
/// Observation-only recovery: runs the real sweep, never restores, never starts a session.
fn run_resource_recover(session_token: u64) -> i32 {
    use flamewm_platform::resource_journal::Journal;
    use flamewm_platform::resource_recovery::{run_sweep, ObservationOnlySweepIo};
    let Some(runtime) = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) else {
        return EXIT_CONFIG;
    };
    let Ok(journal) = Journal::open(&runtime) else { return EXIT_CONFIG };
    let guard = match journal.try_lock() {
        Ok(guard) => guard,
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return EXIT_TEMPFAIL,
        Err(_) => return EXIT_CONFIG,
    };
    let Ok(boot_id) = std::fs::read_to_string("/proc/sys/kernel/random/boot_id") else {
        return EXIT_CONFIG;
    };
    let mut io = ObservationOnlySweepIo::new(boot_id.trim().to_owned());
    let report = run_sweep(&guard, &mut io, monotonic_ms(), session_token);
    let clean = report.journal_error.is_none()
        && report.remaining == 0
        && report.conflicts == 0
        && report.restore_failures == 0;
    if clean { EXIT_OK } else { EXIT_UNRESOLVED }
}
```
`monotonic_ms()` is a helper over `rustix::time::clock_gettime(ClockId::Monotonic)`.

Added to `crates/flamewm-platform/src/resource_recovery.rs` (append):
```rust
/// Never restores and never claims identity: every unit is Ambiguous, so the
/// sweep retains leases. Used until the backend gates are proven.
pub struct ObservationOnlySweepIo {
    boot_id: String,
}

impl ObservationOnlySweepIo {
    pub fn new(boot_id: String) -> Self {
        Self { boot_id }
    }
}

impl SweepIo for ObservationOnlySweepIo {
    fn context(&mut self) -> (String, Vec<u64>) {
        (self.boot_id.clone(), Vec::new())
    }
    fn observe(&mut self, _unit: &UnitId, _boot_id: &str) -> Observation {
        Observation::Ambiguous
    }
    fn restore(&mut self, _step: &RestoreStep) -> std::io::Result<bool> {
        Ok(false)
    }
}
```

### Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Recover ran; no leases, conflicts, restore failures or journal error remain |
| 1 | Recover ran; unresolved work retained (expected while gates are closed) |
| 64 | Unknown flag, extra argument, malformed or zero token, non-UTF-8 argv |
| 69 | `--resource-worker`: role not implemented; no session started |
| 75 | Journal lock busy; retry |
| 78 | Missing `XDG_RUNTIME_DIR`, journal open failure, or unreadable boot id |
| `--check` | Unchanged: 0 OK, 1 cannot start, 2 starts with fallbacks |

A normal session start with no arguments is unchanged.

### Existing packaging hunks, consolidated

These are the hunks from the sections above, gathered here. They are not applied.
Actuation stays off until the gaps below are closed.

1. `packaging/install-manifest.txt`, after the session target line:
```diff
 packaging/systemd/user/flamewm-session.target    usr/lib/systemd/user/flamewm-session.target
+packaging/systemd/user/flamewm-resource-worker@.service    usr/lib/systemd/user/flamewm-resource-worker@.service
```
2. `scripts/package`, explicit source check list:
```diff
     "$ROOT/packaging/install-manifest.txt" \
+    "$ROOT/packaging/systemd/user/flamewm-resource-worker@.service" \
```
3. `scripts/package`, staging after `flamewm-session-systemd.sh` install:
```diff
+install -d -m 0755 "$STAGE/usr/lib/systemd/user"
+install -m 0644 "$ROOT/packaging/systemd/user/flamewm-resource-worker@.service" \
+    "$STAGE/usr/lib/systemd/user/flamewm-resource-worker@.service"
```
4. `install.sh` prefix rewrite, for custom prefixes:
```diff
         run find "$STAGE/usr/share" \( -name '*.desktop' -o -name '*.service' \) -exec sed -i "s|/usr/|$PREFIX/|g" {} +
+        run find "$STAGE/usr/lib/systemd/user" -name 'flamewm-resource-worker@.service' -exec sed -i "s|/usr/|$PREFIX/|g" {} +
```
5. Unit file `packaging/systemd/user/flamewm-resource-worker@.service`: no text change.
   Its `ExecStart` and `ExecStopPost` argv match Hunk 1. Hunk 1 makes
   `--resource-worker` exit 69 without starting a session, so the unit is no
   longer unsafe in the way it was. It still does nothing useful until the
   worker exists. Do not enable the template; there is no `[Install]`.

### Gaps (must close before actuation)

- `--resource-worker` has no implementation. Exit 69 is a stub, and
  `scripts/flamewm-session-recovery` (manifest line 61) is an unrelated name; do not confuse them.
- The unit passes `%i` as an arbitrary instance token. `run_sweep` needs a `u64`
  and the design promises a restricted alphabet. Pick one: decimal `u64` in the
  unit, or a hashed token. Hunk 1 accepts only decimal.
- Strict dispatch drops arguments that `build_launch_plan` used to receive. Confirm
  no display manager or launcher passes extra arguments through the wrapper.
- `Journal::try_lock` contention error kind (`WouldBlock` assumed), the
  monotonic clock helper, and the `/proc` boot-id trust path are not yet read
  or verified. Read `resource_journal.rs` and check them before the edit.
- The `flamewm-wm` crate must depend on `flamewm-platform` for these imports.
  Not verified in `crates/flamewm-wm/Cargo.toml`. Add the edge only if it is
  missing, and record the edge in `VERIFY-REAL-REGRESSIONS.md` or the handoff.
