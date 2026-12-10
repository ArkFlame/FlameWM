# Integrations reconnect, round 2 (integrations-linux)

Owner: flamewm-integrations-linux. Status: implemented, not compiled (no cargo per task rules).

## Defect
`PowerProfilesProvider` and `BluetoothDeviceControl` connected to the system bus once. A bus that
was absent at construction stayed absent for the whole session. `NetworkManagerSlot::Unavailable`
has the same shape: a failed `NetworkManagerProvider::connect` is terminal, so NetworkManager that
starts after the compositor never appears. Same class as `integrations-mpris-reconnect.md`.

## Change (owned files)
- `src/power_profiles.rs`: `failures` and `retry_at` fields. `connect()` counts a failed attempt.
  `start()` while offline arms the first retry at one floor (`retry_delay(1)`). Subscribe is
  factored into `subscribe() -> bool`, shared by `start()` and `try_connect()`. A connection that
  cannot subscribe is dropped and retried. `retry_if_due(now) -> bool` returns `true` only when that
  call established a connection. `next_retry_in(now)` reports the deadline. `stop()` clears both.
- `src/bluetooth.rs`: same fields and `retry_if_due` / `next_retry_in`. No `start()` exists, so the
  retry is armed in `connect()` and stays armed for the session.
- Backoff is shared, not copied: both modules call `crate::mpris::retry_delay` (2 s, doubling,
  capped at 300 s). The helper is already `pub` and the MPRIS hunk owns it.
- Tests (`power_profiles::tests`, `bluetooth::tests`): first retry within one floor after `start()`,
  doubling and settling at the cap, no connect before the deadline, `stop()` clears the schedule,
  and a due retry reports `true` only for a new connection.

## Required wiring (not owned here; hunks for the WM and lib.rs owner)
1. `src/lib.rs` `LinuxIntegrationRuntime::next_retry_in(now)`: return the earliest of
   `mpris.next_retry_in`, `power_profiles.next_retry_in` and `bluetooth.next_retry_in`.
2. `src/lib.rs`: add `retry_power_profiles_if_due(now)` and `retry_bluetooth_if_due(now)`, or fold
   them into one `retry_if_due(now) -> Vec<LinuxIntegrationSource>` so the WM knows which watches to
   re-register.
3. WM (`flamewm-wm-x11/src/runtime/mod.rs` near the `next_retry_in` call at line ~691): when a
   source returns `true`, re-register that source's `watch()` fd with the reactor. The fd changes
   from the dormant socketpair to the new bus connection.
4. `src/network_slot.rs` (not owned): `Unavailable` must keep the connector and its own
   `retry_at`/`failures`. Store `connect: fn() -> FlameResult<NetworkManagerProvider>` in
   `Unavailable`. Add `retry_if_due(now) -> bool`: on success, become `Connected`, call `start()` if
   the slot was started, and return `true`. Add `next_retry_in(now)`. Reuse
   `crate::mpris::retry_delay`. `network_manager/mod.rs` itself needs no change: its connect is
   cheap and retryable as-is.
5. Caution for item 4: the slot currently has no `started` flag. Add one, set by `start()` and
   cleared by `stop()`. Otherwise a retry would subscribe while the WM is stopped.

## Follow-ups
- Lost bus (not absent at start) for power profiles and bluetooth: `on_ready` takes `&self` in
  bluetooth and cannot drop the pump. Needs a `BusPump::is_connected()` check on the reactor
  error path. Same as the MPRIS lost-bus branch.
- Verify with `dbus-run-session`: start the compositor before the system bus is reachable, then
  check that the tile appears within one backoff step.
