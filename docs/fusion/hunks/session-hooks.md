# Session hooks handoff (V9-E111–E120)

Wayland and wrapper hunks for the owning workers. These edits are not applied.

## 1. Take activation from logind properties

`crates/flamewm-wm-wayland/src/logind/system.rs::subscribe` matches
`Session.Activate` as a signal, but it is a method. `Session.Active` emits
property changes; `logind.rs::take_events` also has no transition to inactive.
An input pause is not an authority change and must not be used as one.

- Replace the `Activate` match with `PropertiesChanged` on the exact login1
  session path. Require the changed interface to be `org.freedesktop.login1.Session`
  and decode `Active` as a boolean. For an invalidated `Active`, schedule a
  bounded property refresh off the compositor callback.
- Replace `Event::ActivateSession` with a boolean activation transition. Apply
  it at dispatch time, not across the whole drained batch before dispatching
  its first event. Subscribe before taking the initial `Active` snapshot and
  reconcile changes during startup. Only an actual activation, not a sleep
  notification or input resume, authorizes the kept-descriptor resume fallback.
- Exercise `false`, an unrelated property, `true`, and an interleaved primary
  pause/resume batch. Verify an inactive session never runs the kept-FD retry.

## 2. Do not spend the DRM rebuild on an input resume

`drm/events.rs::on_logind_event` calls `activation_unlocks_rebuild` before
`drm/resume.rs::resume_device` rejects a non-primary descriptor, then calls
`finish_activation` even if the descriptor was discarded or rebuilding failed.
An input-first VT return can therefore spend the primary recovery attempt.

At the `LogindEvent::Resume` arm, move the existing descriptor validation from
`resume_device` ahead of the recovery gate. Require the signal device and
`fstat` device to match the primary. Leave non-primary descriptors to the
existing libinput reopen path; dropping them must not touch the recovery gate,
notifier, or first-frame deadline. Make `resume_device` report success for the
kept-FD and replacement-FD paths, and call `finish_activation` only on success:

```rust
if primary_resume_fd(drm, major, minor, &fd)
    && activation_unlocks_rebuild(drm)
    && resume_device(state, drm, major, minor, fd)
{
    finish_activation(state, drm);
}
```

Preserve primary pause ordering: quiesce before acknowledging `pause`; never
acknowledge `force` or `gone`. In `logind.rs::take_events`, remove the device
from `paused_devices` on `gone`, rather than leaving an older `pause` entry.
Test non-primary then primary resume, `pause` then `gone`, and failed rebuild.

## 3. Bound inhibitor lifetime and keep sleep separate from VT state

`drm/init.rs` quiesces before closing the delay FD, but a held FD does not
guarantee the suspend deadline has not already elapsed. The wake callback
calls the synchronous `Inhibit` method before display recovery and synthesizes
an activation even if a different VT is active. `logind.rs::pump` records
disconnect without releasing the FD, and the DRM watch is then removed.

- On terminal bus failure, take and drop `inner.sleep_inhibitor` in the same
  branch that records `inner.bus_error`. Do not process newly drained sleep
  events after marking that connection dead.
- In the prepare arm, quiesce only if holding the inhibitor **and** driving
  active scanout; release any held inhibitor even when no quiesce is needed.
  On wake, consume the quiesce marker and recover only if the seat is still
  active and the primary device is not revoked. Do not synthesize an activation.
- Queue inhibitor reacquisition on a bounded, non-render-loop path. On
  completion, install the returned FD only for the live connection and current
  wake generation; otherwise drop it. Test duplicate prepare/wake, inactive
  wake, refused reacquisition, and disconnect while the inhibitor is held.

## 4. Prove session identity before taking control

`logind.rs::resolve_session` prefers `GetSessionByPID`, but on any error it
accepts a same-UID `XDG_SESSION_ID`; two live sessions can share that UID.
`is_own_session` repeats the same assumption when deciding whether it can
activate the session. The Bash launcher's stable-state probe also starts from
the environment hint (`scripts/flamewm-wayland-session`, `loginctl show-session`).

Remove the UID-only fallback from the control/activation path. Carry the
PID-proven session path through validation; where launch from a user service
without PID membership is supported, require an independently verified
per-session launch context instead of treating a shared UID as proof. Keep
probes read-only, and use the same PID-first lookup and typed session
properties so they cannot declare a sibling session usable. Test same-UID
active and inactive siblings, stale hints, and transient bus failure.

## 5. Keep shared activation state distinct from per-session units

The wrapper's token-named target and environment service in
`scripts/flamewm-session-systemd.sh` are scoped to the session. They do not
make the user manager's environment or the user bus's activation environment
per-session. `scripts/flamewm-wayland-session` uses shared
`dbus-update-activation-environment --systemd` and shell-parsed
`systemctl --user show-environment`, with a non-atomic compare/write on exit.
The Rust X11 supervisor also reads that shared manager state via a bounded
shell-out. Its registry guards some handoffs but an A→B capture followed by
an A→B exit can still restore exited A's value as B's baseline. The two
launchers do not share a transaction or baseline.

Keep the token-owned target and child environment as the default source for
session-specific coordinates. Migrate consumers that need those coordinates
before removing compatibility publication. Until that migration, use one
owner across both launchers for shared writes: read the manager's typed
`Environment` array, serialize participating capture/publish/restore
transactions, and preserve the original pre-session value separately from
live claims. Do not promise restoration of missing keys on the user bus,
which has no unset operation. Test both exit orders, crashes, a failed
snapshot/publish, and mixed Wayland/X11 launches under one UID.

Reference: systemd's `src/login/logind-session-dbus.c` (`Active` property)
and `docs/INHIBITOR_LOCKS.md` (delay deadline and reacquisition).
