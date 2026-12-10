# MPRIS reconnect (integrations-linux)

Owner: flamewm-integrations-linux. Status: implemented, not compiled (no cargo per task rules).

## Defect
`MprisProvider` connected once at construction. An absent session bus, or a bus lost later, stayed
offline for the whole session. `LinuxIntegrations::next_retry_in` documented a "lazy MPRIS
reconnect" wake, but `MprisProvider::next_retry_in` always returned `None`, so the WM never woke to
reconnect.

## Change (owned files only)
- `src/mpris.rs`: bounded exponential backoff (`retry_delay`: 2 s doubling, cap 300 s). Armed by
  `start()` when offline, by a failed connect, a failed subscribe, or a lost bus. Only while
  `start()` is in effect; `stop()` clears it. `retry_if_due(now)` reconnects when due and returns
  whether a connection exists. `next_retry_in` reports the deadline while offline.
- `src/lib.rs`: `LinuxIntegrations::retry_mpris_if_due(now) -> bool`.

## Required WM wiring (not owned here; hunk for the WM owner)
1. Each loop, after reactor wake handling, when `next_retry_in(now)` is `Some(d)`, arm a reactor
   timer for `d` (the existing contract).
2. On timer fire, call `retry_mpris_if_due(Instant::now())`. If it returns `true`, re-register the
   MPRIS `watch()` fd with the reactor, because the fd changes from the dormant socketpair to the
   new bus connection. Also re-register after any `on_ready` that drops the bus.

## Follow-ups (next units, same defect class)
- `power_profiles.rs`: `PowerProfilesProvider` also connects once with no retry. Mirror the
  MPRIS backoff.
- `bluetooth.rs`, `network_slot.rs`, `network_manager/mod.rs`: check for the same once-only
  connect, and add the same retry where the bus can appear later.
- Verify on a real session with `dbus-run-session` by starting the compositor before the bus and
  checking that players appear within one backoff step.
