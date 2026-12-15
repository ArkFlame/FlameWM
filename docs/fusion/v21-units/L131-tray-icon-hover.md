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
- Rechecked live source: `tray_host.rs:511-609` still has press/release-only routing, and `:678-792` projects fixed tray slots. `startup.rs:743-749` is the caller, but is outside this unit's ownership. The existing `docs/fusion/v21-units/L131-tray-icon-hover.hub.md` accurately requests the missing typed stable-target enter/leave event and independent tooltip presentation contract.
- Route evidence: loaded `no-adhoc-scripts`, `flamewm-source-first`, and `flamewm-rust-systems`. Read repository governance, V21 handoff sections 3-12, architecture, routes, contracts, jobs and this unit. `.vendor` contained no local `MouseHandler.qml` match; no upstream source was consulted.

## Status
V21-OPEN: partial; no production hover/tooltip change is safe without the shared event and presentation contracts. No source code changed.

## Changed paths
- `docs/fusion/v21-units/L131-tray-icon-hover.md` — records source evidence and acceptance observations.
- `docs/fusion/v21-units/L131-tray-icon-hover.hub.md` — requests typed tray hover events, stable target identity, and independently updated tooltip presentation.

## Blocker
No tray-specific hover/leave event or tooltip presentation primitive is available in the assigned source paths; implement the shared hub request before adding local delay state.

## Next source-confirmed problems
- Implement the hub contract; then schedule 400 ms from hover-enter, cancel on leave/target replacement, and update only tooltip state.
- Existing tray projection visits each fixed slot on every call (`tray_host.rs:646-651`), although unchanged node writes are skipped; avoid unrelated lookup work if future profiling shows it matters.

## Future acceptance observations (not tests)
- Moving between tray icons should only update tooltip state after 400 ms, with leave cancelling it and unchanged icon nodes untouched; paging/replacement must not retain stale target identity.
- Later validation should exercise rapid crossings and stationary pointer leave/enter on X11 and Wayland, confirming tooltip isolation from bar projection.
