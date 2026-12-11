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
