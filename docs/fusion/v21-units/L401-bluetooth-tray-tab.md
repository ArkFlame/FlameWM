V21-DONE
# L401 bluetooth tray opens bluetooth tab

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, throttles or coalescing; never change constants or strings asserted by existing tests (rg tests first); never discard error text; update every struct literal when adding a field. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before any ui/*.html edit and reuse existing tokens/classes only. If the feature already exists, say exactly where (file:line) and pick the nearest missing sub-feature instead. Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
Clicking the Bluetooth tray icon must open the connections popup on the Bluetooth tab/section (not Wi-Fi). Trace tray click action -> popup open -> initial tab state in crates/flamewm-shell (rg 'tray' 'bluetooth' 'network.tab'); add the missing initial-tab parameter wiring.

## Evidence

- Workspace version is 0.2.48 (`Cargo.toml`); edition 2024, MSRV 1.89.
- The requested initial-tab path already exists: `runtime/dispatch.rs` maps
  `bluetooth.open` to an OpenPopover name; `app/popups.rs::open_quick_control`
  selects `NetworkTab::Bluetooth`; `open_quick_control_tab` forwards it;
  `quick_controls/protocol.rs` encodes/decodes the tab; and
  `quick_controls/host/tick.rs::tick_host` applies it before projection.
- Landed the adjacent ownership gap: Bluetooth tray anchoring was a local
  literal in `app/popups.rs`, while the canonical popup source-node mapping in
  `popup_role.rs` only described the Wi-Fi/network anchor. The role now resolves
  the Bluetooth tab to `tray-bluetooth`, and the caller uses that mapping.
- Loaded routes/skills: all FlameWM work -> `flamewm-source-first`;
  architecture/feature boundary -> `flamewm-semantic-modularization`;
  Rust change -> `flamewm-rust-systems`. Also loaded `no-adhoc-scripts` and
  `lean-code`.
- No applicable `.vendor` Bluetooth implementation was found/used.

## Status

Landed useful source code. The original tab parameter wiring was already
present; the added source change centralizes its Bluetooth-specific tray anchor.

### Files changed

- `crates/flamewm-shell/src/popup_role.rs` — resolve the canonical panel anchor
  from the selected quick-control tab.
- `crates/flamewm-shell/src/app/popups.rs` — use the popup-role mapping when
  selecting the Connections anchor.
- `docs/fusion/v21-units/L401-bluetooth-tray-tab.md` — record source evidence,
  completion, and acceptance observations.

### Blockers

- Compilation and all tests were explicitly prohibited and not run.

### Next worst problems found

- No further source-confirmed defect in this scoped tray-to-popup initial-tab
  path during this pass.

### Future acceptance observations (not tests)

- A Bluetooth tray activation presents Connections with Bluetooth selected and
  anchors to the `tray-bluetooth` node.
- A network tray activation presents Connections with Wi-Fi selected and
  anchors to `tray-network`.
- Reopening Connections through a generic entry preserves the host's last tab;
  explicit tray routes override it.
