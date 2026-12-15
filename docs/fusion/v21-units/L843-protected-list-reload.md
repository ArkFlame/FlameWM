V21-OPEN
# L843 protected list reload

You MAY and MUST edit the real production files named; re-read before each edit; verify every symbol, trait bound, import and caller; guard arithmetic. No builds/tests/git. Smallest coherent change (under ~60 changed lines, 3 files max). Quotas and adaptive priority stay default OFF; keep existing security and permission gates; do not change any fn signature used by tests; never touch flamewm-render-x11 damage logic. Read docs/fusion/V21-HANDOFF.md section 1 first. Write file:line evidence of the concrete race/gap BEFORE editing, and why the change closes it. If the gap is already closed, record exact lines proving it and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
same crates: protected app list and exclusions are read once at startup; verify the shape and, if a cheap mtime check on the existing config file path is already available at the tick, reload only on mtime change; otherwise record.

## Evidence

- `crates/flamewm-wm-x11/src/resource_emit.rs:68-71, 107-124` stores exclusions and applies strictly newer committed `SettingsSnapshot` values; `:155-168` consumes the current list during each emit.
- `crates/flamewm-wm-x11/src/runtime/mod.rs:283-293` wires every settings observer snapshot to `ResourceEmitter::update_settings`; `crates/flamewm-wm-x11/src/runtime/control.rs:175-180` publishes the host snapshot after successful control readiness.
- `crates/flamewm-wm-wayland/src/resource_emit.rs:46-50, 100-117` stores and updates exclusions from a newer committed snapshot; `:127-133` passes the current list into each window snapshot.
- `crates/flamewm-wm-wayland/src/main.rs:759-769` fetches settings updates and applies them before each resource emit; `crates/flamewm-wm-wayland/src/control/service.rs:426-438` returns only on settings-generation advance.
- No production edit: both backends already reload the exclusion list from committed settings, so a separate config-file mtime reload would duplicate settings authority. The Wayland scale-only mtime check at `crates/flamewm-wm-wayland/src/control/service.rs:253-298` applies output scale, not exclusions.
- Route: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, `no-adhoc-scripts`; handoff sections 3-12 read.

## Status

Partial: source inspection found no protected-list reload defect; leave `V21-OPEN` as required when no useful production change is warranted.

Files changed:
- `docs/fusion/v21-units/L843-protected-list-reload.md` — recorded evidence that both backends already refresh exclusions from committed settings snapshots.

Blockers: none; no defect within this unit's reload objective was found.

Next worst source-confirmed problem: X11 resource scheduler preferences are initialized from `persisted_settings()`'s process-wide `OnceLock` in `crates/flamewm-wm-x11/src/runtime/settings.rs:15-20`; check separately whether runtime changes to scheduler enablement/preferences are intended to take effect.

Future acceptance observations: change `gameModeExclusions` through committed settings updates in both sessions and confirm the next resource snapshot reflects the new list; verify unchanged generations do not cause redundant updates. No tests were authored or run.
