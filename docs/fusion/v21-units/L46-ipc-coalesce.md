V21-DONE
# L46-ipc-coalesce

## Ownership
flamewm-control-*, shell IPC publishers (L32 owns x11 reactor files; you own control crates + shell publishers).

## Mission
Semantic snapshot dedup with trailing update, bounded queues and deadlines, remove duplicate subscriptions; never coalesce ordered actions.

## Handoff sections
9 (G04)

## Evidence
## Delivery

Status: landed (source-only; unverified).

Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, and
`no-adhoc-scripts`. Read the V21 handoff sections 3–12, architecture contract,
workspace agent contract, and current control/shell IPC source.

Source finding: `flamewm-control-dbus/src/lib.rs` already suppresses duplicate
revisioned and structural snapshots after successful sends. Settings snapshots
were an exception despite `SettingsSnapshot: PartialEq + Eq`; each apply encoded
and sent an identical snapshot. Added structural dedup for that snapshot family.
`SettingsChanged` delivery remains unchanged, and cache reset on
`NameOwnerChanged` still permits initial snapshots for new subscribers.

Reference search: `.vendor/**/*ipc*` and `.vendor/**/*dbus*` returned no matches;
no vendor precedent was used.

Files changed:
- `crates/flamewm-control-dbus/src/lib.rs` — cache and suppress structurally
  identical settings snapshots while preserving distinct settings-change events.
- `docs/fusion/v21-units/L46-ipc-coalesce.md` — record implementation evidence,
  blockers, and deferred acceptance observations.

Blockers: no build, test, formatter, or runtime verification permitted. Workspace
version was not executed because `scripts/version` invokes prohibited Python.

Next worst source-confirmed problem: `ControlServer::on_ready` clears every
published snapshot cache for every D-Bus `NameOwnerChanged`, including unrelated
bus names; selectively notifying new subscribers needs a subscriber-aware
protocol or equivalent targeted design.

Future acceptance observations (not tests): repeated identical settings
snapshots should not be encoded/sent again; changed values or derived keys must
still send; the adjacent `SettingsChanged` event and first snapshot after a new
subscriber/owner change must remain observable.
