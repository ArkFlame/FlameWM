V21-DONE
# L206-bt-tab-routing

## Ownership
May edit crates/flamewm-shell/src/app/control.rs and tray bluetooth click routing (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Bluetooth tray icon click opens the unified popup directly on the Bluetooth tab, Wi-Fi icon on the Wi-Fi tab; verify both routes set the tab before show; cite file:line.

## Evidence
Current route trace:
- `crates/flamewm-shell/src/runtime/dispatch.rs:41-47` maps `network.open` and `bluetooth.open` to `OpenPopover` with distinct names.
- `crates/flamewm-shell/src/app/control.rs:326-345` routes both names to the unified quick-control opener; either explicit route now replaces an open Network control so the requested tab is not lost to a Keep transition.
- `crates/flamewm-shell/src/app/popups.rs:41-52` selects Wi-Fi for `network` and Bluetooth for `bluetooth`; lines 142-155 sends that initial tab.
- `crates/flamewm-shell/src/quick_controls/host/tick.rs:72-78` applies the requested tab before closing/opening the popup surface.
- `crates/flamewm-shell/src/taskbar/status/network.rs:323-327` and `taskbar/status/bluetooth.rs:41-44` establish the respective tray intents; the runtime action names above are the explicit entry points.
- Existing evidence in source was sufficient; no vendor reference needed because this change completes the current native routing contract.

## Status
Landed useful code (source-only; not compiled or tested).

## Files changed
- `crates/flamewm-shell/src/app/control.rs` — replace the active shared Network popup for either explicit network/Bluetooth route, preserving the requested initial tab.
- `docs/fusion/v21-units/L206-bt-tab-routing.md` — record source trace, completion status, and future observations.

## Blockers
None for the assigned source change. Compilation and runtime confirmation are prohibited by the task brief.

## Next worst problems found
No additional source-confirmed issue was pursued within this narrow routing unit.

## Future acceptance observations
Open from each tray icon with the shared popup closed and already open on either tab; confirm Wi-Fi and Bluetooth entry points select their requested tab before presentation, including repeated clicks on the currently open popup. Confirm no regression in popup replacement/close behavior and no stale tab state on reopen.
