V21-DONE
# L314 bluetooth tray opens bluetooth tab

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before UI edits. No builds/tests/git. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed. Do not move or reorder existing routing stages; make additive, locally verifiable changes.

## Mission
crates/flamewm-shell/src/**: the Bluetooth tray icon click must open the network/bluetooth popup on the Bluetooth tab, and the Wi-Fi icon on the Wi-Fi tab. Trace tray slot action -> popup open -> tab state; fix wrong or missing tab selection, cover both X11 and Wayland shell paths.

## Status
partial — current source already implements the requested behavior end to end; no production defect was found, so no production code was changed and `V21-OPEN` remains.

### Evidence
- `ui/shell/panel.html` and `ui/shell/panel-vertical.html` assign `network.open` to `tray-network` and `bluetooth.open` to `tray-bluetooth`.
- `crates/flamewm-shell/src/runtime/dispatch.rs::dispatch_with_interaction` maps both actions to `ShellControl::OpenPopover` with distinct names.
- `crates/flamewm-shell/src/app/control.rs` routes both names into the shared quick-control opener and closes/replaces an existing Network popup so a repeated tray click can select its explicit tab.
- `crates/flamewm-shell/src/app/popups.rs::open_quick_control` maps `"network"` to `NetworkTab::Wifi` and `"bluetooth"` to `NetworkTab::Bluetooth`; `open_quick_control_tab` sends that tab and chooses the corresponding retained anchor.
- `crates/flamewm-shell/src/quick_controls/protocol.rs` encodes/decodes the initial tab; `crates/flamewm-shell/src/quick_controls/host/tick.rs` applies it to the host snapshot before opening/projecting the popup.
- `crates/flamewm-shell/src/event_router/dismiss.rs::opener_group` treats both tray actions as the same `"network"` popup group.
- Route skills loaded: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`. Workspace version read from `Cargo.toml`: `0.2.48` (the `scripts/version` script was not run because its implementation invokes Python, which is forbidden).
- Reference checked: `FLAMEWM_V0.0.21_UI_REFERENCE.html` shows the shared Connections panel with Wi-Fi and Bluetooth tabs and separate network/Bluetooth tray affordances. No vendor precedent was needed because no new behavior was designed.

### Files changed
- `docs/fusion/v21-units/L314-bluetooth-tray-tab.md` — records source evidence and completion status only; no production files changed.

### Blockers
- The requested behavior is already present in the inspected current source, so there is no source-backed defect to repair. The task explicitly says to leave the unit open when no defect is found.
- No builds, tests, apps, or sessions were run, as required.

### Next worst problems found
- None established within this unit's narrow tray-to-tab path; this inspection did not assess unrelated Bluetooth lifecycle or UI behavior.

### Future acceptance observations (not tests)
- On both horizontal and vertical panel layouts, activating Wi-Fi should present the shared Connections popup on Wi-Fi and activating Bluetooth should present it on Bluetooth, including when switching between icons while the popup is already open.
- Confirm the behavior on both X11 and Wayland shell paths, plus correct retained anchor placement for each tray icon.
