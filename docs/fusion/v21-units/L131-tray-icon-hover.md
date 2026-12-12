V21-OPEN
# L131-tray-icon-hover
 
## Ownership
May edit crates/flamewm-shell/src/tray_host.rs, projection/panel.rs tray part. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Tray icon hover/leave: no rebuild of unrelated tray nodes; tooltip show delay 400 ms without repainting the bar.

## Evidence
- `crates/flamewm-ui-x11/src/input.rs:29-39` defines `SurfaceEvent` as only a surface plus `ActionEvent`; there is no explicit hover/leave variant or tooltip payload.
- `crates/flamewm-shell/src/tray_host.rs:490-559` handles tray release actions only; `project_into` already suppresses unchanged per-slot writes at `628-747`.
- `ui/index.html:195` shows the tray markup uses fixed action buttons; no StatusNotifier tooltip node exists in the template.

## Status
Partial: existing projection already avoids repainting unchanged icon nodes, but the current event/template contract does not carry tray hover/leave or tooltip presentation data.

## Changed paths
- `docs/fusion/v21-units/L131-tray-icon-hover.md` — records source evidence and the missing UI/input contracts.

## Blocker
Implementing a 400 ms item tooltip requires hover/leave delivery and a tooltip presentation node, both outside the assigned ownership paths; adding local timer state alone cannot display correct tooltips.

## Next source-confirmed problems
- Add explicit hover/leave semantics and an item tooltip presentation node through the owning UI/input work.

## Future acceptance observations (not tests)
- Moving between tray icons should only update tooltip state after 400 ms, with leave cancelling it and unchanged icon nodes untouched.
