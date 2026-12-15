V21-DONE
# L321 resource exclusions live reload

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; never reorder existing stages or rewrite existing tests. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed. Quotas stay default off.

## Mission
crates/flamewm-integrations-linux/src/resource_*.rs: resource-quota exclusions are read only at startup. Make the runner re-read the exclusion source when its settings revision changes (find the settings snapshot/revision the runner already receives) so an edited exclusion list applies without restart. Wire the caller.

## Status: landed

- `crates/flamewm-wm-x11/src/resource_emit.rs`: consume monotonically newer committed settings revisions and refresh per-app exclusions.
- `crates/flamewm-wm-x11/src/runtime/mod.rs`: route every published settings snapshot through the emitter while preserving the existing observer.
- The exclusion decision belongs to the emitter, not `resource_runner`: the runner's `WindowResourceSnapshot` has session/generation but no settings values or revision. The X11 settings-sync path supplies `SettingsSnapshot.revision`, and the emitter applies updated exclusions on its next emitted snapshot.
- `crates/flamewm-wm-wayland/src/control/mod.rs`: add a separate resource-settings generation cursor.
- `crates/flamewm-wm-wayland/src/control/service.rs`: expose a committed settings snapshot only when the host generation advances.
- `crates/flamewm-wm-wayland/src/main.rs`: deliver changed committed snapshots to the emitter after dispatch, avoiding settings-map copies on unchanged turns.
- `crates/flamewm-wm-wayland/src/resource_emit.rs`: refresh Wayland exclusions only from strictly newer revisions; the runner remains independent of settings.
- Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts`; traced `Service::after_dispatch`/`PlatformHost` generation through `ResourceEmitter::emit` to per-window exclusion filtering.
- Reference evidence: searched `.vendor` for `gameModeExclusions`; no precedent found, so no vendor source/revision/license informed this change.
- Blockers: none for source implementation; build/runtime integration remains unverified under the source-only ban.
- Next source-confirmed problems: none identified within this unit after wiring both session emitters.
- Future acceptance observations (not tests): after a committed exclusions change, subsequent emitted app facts reflect the new list; stale/equal revisions do not overwrite newer exclusions; the pre-existing external X11 settings observer still receives each published snapshot.
- Verification: source-only inspection; no build or tests run, as required.

## Completion

- Status: landed (X11 and Wayland exclusion reloads are wired).
- Files changed: `crates/flamewm-wm-wayland/src/{control/mod.rs,control/service.rs,main.rs,resource_emit.rs}`; this unit ledger records evidence and residual risk.
- Blockers: none for source implementation.
- Future acceptance observations (not tests): in both sessions, committed exclusions affect subsequent emitted app facts without restart; stale/equal revisions do not replace newer exclusions; unchanged Wayland settings generations do not clone snapshots; the existing X11 settings observer continues receiving snapshots.
- Checks: none permitted; nothing compiled or tested.
