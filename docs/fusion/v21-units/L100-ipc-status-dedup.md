V21-DONE
# L100-ipc-status-dedup

## Ownership
Sole writer: crates/flamewm-control-dbus/src/lib.rs publish_* helpers only. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If a needed file is unowned by another unit you may edit it and record it.

## Mission
publish_signal/publish_resource_status: confirm PublishedState dedups identical payloads per signal kind and add a cheap hash (not string clone) comparison where it clones payloads; no behavior change otherwise.

## Evidence
- `crates/flamewm-control-dbus/src/lib.rs` (pre-change): `PublishedState::record` stored `ControlSignal::clone()` for windows/workspaces/displays and `SettingsSnapshot::clone()` for settings; `is_repeat` then compared those stored payloads structurally. Each family already had its own slot, so dedup is per signal kind; `ResourceStatusChanged` uses `Option<Option<bool>>` and never cloned.
- `crates/flamewm-control-wire/src/signal.rs:16` `ControlSignal` derives only `Debug, Clone, PartialEq, Eq`; the `flamewm_api` snapshot types derive the same, so no `Hash` impl existed to reuse and the orphan rule forbids adding one here.
- In-repo FNV precedent reused (same offset/prime constants, independently written): `crates/flamewm-image-core/src/decode_cache.rs:280` `fnv1a`, `crates/flamewm-render-compiler/src/utilities.rs:285` `fnv_bytes`. No `.vendor` corpus was needed, so no reference code was copied.

## Status
landed (source only; nothing compiled or tested)

## Files changed
- `crates/flamewm-control-dbus/src/lib.rs` - `PublishedState` keeps per-family `u64` payload fingerprints instead of cloned `ControlSignal`/`SettingsSnapshot`; doc contract updated to the fingerprint comparison.
- `crates/flamewm-control-dbus/src/payload_fingerprint.rs` (new) - allocation-free FNV-1a fingerprint covering every field of the four snapshot payloads; structs are destructured exhaustively so a new field fails to compile instead of silently colliding.

## Blockers
None.

## Next worst problems found
- `publish_resource_status` calls `StatusPublisher::snapshot()`, which clones capabilities, boost app and cap groups just to read `fullscreen_active()`. A dedicated cheap accessor in `flamewm-api/src/resource_status.rs` would remove that per-call clone; left untouched because this unit owns only the control-dbus publish helpers.
- `is_repeat` computes the fingerprint and `record` recomputes it after a successful send (two passes per sent snapshot, one per dropped repeat). Threading the computed value through `publish_with` would remove the second pass at the cost of an `Option<u64>` parameter; the benefit is small next to encoding the message.

## Future acceptance observations
- With a subscriber attached, repeated identical windows/workspaces/displays/settings snapshots produce no further D-Bus traffic, while a same-revision payload with different content (e.g. workspace occupancy) is still delivered.
- After a subscriber name-owner change, the next identical snapshot is delivered again (cache cleared).
- A failed bus write leaves the cache unadvanced, so the identical signal is retried.
