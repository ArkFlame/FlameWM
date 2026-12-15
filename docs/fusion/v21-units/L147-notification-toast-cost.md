V21-OPEN
# L147-notification-toast-cost

## Ownership
May edit crates/flamewm-shell/src/notifications/**. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Notification toasts: animation only while visible, expiry via a single deadline, no polling.

## Evidence

- Route: `flamewm-source-first` and `flamewm-rust-systems`; performance tuning was not attempted
  because the source-only task forbids profiling. Workspace is 0.2.48, Rust 2024 / MSRV 1.89.
- `crates/flamewm-shell/src/notification_host.rs:1049-1161` already gates toast expiry on the
  provider's earliest deadline and publishes no expiry wake when the list has none. It skips
  unchanged active projections via `active_dirty` (`:1080-1100`), and game mode skips work until
  exit (`:1054-1058`). No source change justified in the assigned scope.
- `notification_host.rs:976-1030` retains a bounded icon-loader polling fallback only when the
  loader is spawned late and has no registered wake fd; the normal loader path is event-woken.
  `notification_host.rs:455-465` documents/registers that wake. This fallback is not toast
  animation or expiry polling.
- The owned directory `crates/flamewm-shell/src/notifications/**` does not exist. Current
  implementation lives in `notification_host.rs` and is outside the permitted edit paths.
  Therefore no production edit or reference mining was undertaken; parent authorization to widen
  ownership is required before changing that path or its templates.

## Status: partial

- Files changed:
  - `docs/fusion/v21-units/L147-notification-toast-cost.md` — recorded source findings, scope
    blocker, and deferred acceptance.
- Blockers: assigned production path is absent; relevant current host file is outside ownership.
- Next worst source-confirmed problems: none established within the owned paths. The bounded
  unregistered icon-loader fallback is a candidate for review if ownership is widened.
- Future acceptance observations (not tests): verify toast entrance/exit animation runs only while
  visible, expiry is scheduled from one earliest deadline with no idle wake, and the fallback-icon
  path does not poll when a worker wake source is available; observe both supported backends.

## Assignment recheck

- Status: partial; no production code landed, so `V21-OPEN` remains.
- Files changed: this unit file only — recorded the source-only ownership blocker and observed
  scheduling behavior.
- Blockers: the unit permits edits only under `crates/flamewm-shell/src/notifications/**`, which
  does not exist. Current toast scheduling is in `crates/flamewm-shell/src/notification_host.rs`
  (`tick` / `tick_toasts`, lines 1103-1153), outside this unit's ownership. Do not edit it absent
  an ownership change.
- Next worst problems found: none source-confirmed within the owned path; the icon-loader fallback
  without a registered wake fd remains an out-of-scope follow-up.
- Future acceptance observations: visible toast animation only; expiry uses the earliest deadline
  without idle polling; icon completion is reactor-woken when registered; confirm behavior on both
  supported backends with future runtime observation.
