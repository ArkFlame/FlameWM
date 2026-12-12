# L209 tray overflow keyboard hub request

## Evidence from current source

- `crates/flamewm-shell/src/tray_host.rs:490-518` handles only inside mouse releases on
  `tray.sni.*`; `tray.sni.overflow` cycles pages at lines 500-502. There is no keyboard event
  branch or selected-item state in this host.
- `crates/flamewm-shell/src/startup.rs:740-754` offers each surface event to the tray host first,
  then sends unconsumed events to `event_state.route_event`.
- `crates/flamewm-shell/src/event_router/route.rs:250-272` builds menu rows on key events and
  handles menu navigation; this is context-menu row navigation, not tray icon overflow navigation.
- `crates/flamewm-shell/src/event_router/route.rs:223` and `:265-266` route Escape through
  `close_transients`; it has no tray-host overflow focus restoration behavior.
- `crates/flamewm-shell/src/event_router/overflow_keys.rs:83-124` provides typed-key steps and row
  activation for context menus. Reusing its row-index state directly for tray items would conflate
  distinct UI mechanisms.
- No matching `TaskList.qml` was found under `.vendor`; no vendor precedent was used.
- Workspace package version read directly from `Cargo.toml:5-8`: `0.2.48`, edition 2024, MSRV 1.89.
  `scripts/version` itself invokes Python, which this task forbids, so it was not run.

## Exact parent-owned changes required

`startup.rs` is outside this unit's ownership, but it must pass the applicable keyboard events to
the existing `TrayHost` before ordinary shell routing, preserving the current consumed-event
ordering. Extend `TrayHost` in `tray_host.rs` with explicit tray-overflow keyboard state and a
keyboard-event handler:

1. While tray overflow is visible, Left/Up and Right/Down move selection among the currently
   projected tray items; clamp or wrap consistently and never select the overflow chevron.
2. Enter/Return invokes the selected item's existing `ItemAction::Activate` path using its current
   `ItemKey`, not its stale slot index. Ignore activation if there is no selected item.
3. Escape closes the tray overflow UI, clears selection, and restores focus to the previously
   focused surface using the existing runtime focus contract; do not invent a new focus mechanism.
4. Selection must be visibly projected through an existing supported document style/action API.
   If no supported focus projection exists, parent must identify the correct shared UI owner and
   request that exact hub change rather than adding an invisible/dead control.
5. Reconcile selection on page/item updates, teardown, and menu opening. Existing mouse click and
   paging semantics remain unchanged.

The parent owns the dispatch boundary in `startup.rs` and any additional shared focus/document
hub. Until that change is authorized/applied, implementing handler methods in this unit would leave
them unwired, so no production code was added.
