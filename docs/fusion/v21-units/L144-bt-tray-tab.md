V21-DONE
# L144-bt-tray-tab

## Ownership
May edit crates/flamewm-shell/src/app/control.rs, quick_controls/**. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Verify bluetooth.open from the tray opens the Connections popup directly on the Bluetooth tab (not Wi-Fi), including when the popup is already open on Wi-Fi; fix any gap with file:line evidence.

## Evidence

- `crates/flamewm-shell/src/runtime/dispatch.rs:41-47` maps both `network.open` and
  `bluetooth.open` to `OpenPopover` with the distinct names preserved.
- `crates/flamewm-shell/src/app/popups.rs:41-52` maps `bluetooth` to
  `NetworkTab::Bluetooth`; `:87-99` shows a same-kind/same-target session can return
  `PopupTransition::Keep`; `:142-155` forwards the requested tab to the helper.
- `crates/flamewm-shell/src/quick_controls/host/tick.rs:72-78` applies the incoming
  initial tab before popup projection, so an accepted Bluetooth OPEN presents that tab.
- Route evidence read: repository `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3-12,
  `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`,
  `.agents/README.md`, `.agents/CONTRACTS.md`, and `.agents/JOBS.md`. Loaded
  `flamewm-source-first`, `flamewm-rust-systems`, and `no-adhoc-scripts`.
- No `.vendor` implementation was consulted; this fix follows the live FlameWM popup/session
  contract and does not introduce an upstream mechanism or dependency.

## Completion

- Status: landed (source-only; uncompiled and untested).
- Files changed:
  - `crates/flamewm-shell/src/app/control.rs` — close an active shared Network quick-control
    session before dispatching the Bluetooth opener, so the fresh OPEN supplies and applies
    `NetworkTab::Bluetooth` instead of being discarded as a same-session `Keep`.
  - `docs/fusion/v21-units/L144-bt-tray-tab.md` — record source evidence, completion, limits,
    and future acceptance observations.
- Blockers: runtime behavior cannot be confirmed under the source-only ban; `scripts/version`
  was read but not run because it invokes forbidden Python.
- Next worst problems found: none within this narrow tray-to-Bluetooth-tab ownership slice.
- Future acceptance observations (not tests): opening Bluetooth from a closed popup selects
  Bluetooth; opening it while Connections is on Wi-Fi selects Bluetooth; selecting Bluetooth
  when already selected remains functionally correct; verify on both supported shell sessions.
