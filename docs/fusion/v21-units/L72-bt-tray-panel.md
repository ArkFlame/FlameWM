V21-DONE
# L72-bt-tray-panel

## Ownership
You may edit crates/flamewm-shell/src/projection/panel.rs, taskbar/status/{mod.rs,bluetooth.rs}, taskbar/intent.rs, app/control.rs, runtime/dispatch.rs (the files L47 was not authorized to touch). Other workers edit quick_controls/** and app/popups.rs: re-read before each edit, minimal changes.

## Mission
Read docs/fusion/v21-units/L47-connections-entry-routing.md and L47-connections-entry-routing.hub.md. L47 already landed in the working tree: OPEN request carries wifi|bluetooth|last, shared Network popup lease, "network" dismissal group, `taskbar/status/bluetooth.rs` status from SystemSnapshot.bluetooth. APPLY the hub's remaining parent contract: tray Bluetooth node visibility + action (`bluetooth.open`) + retained anchor `tray-bluetooth` in projection/panel.rs, routed in intent.rs/dispatch.rs/control.rs so a Bluetooth tray click opens the shared Connections popup on the Bluetooth tab, hidden when the adapter is unknown/unavailable. Finish every caller; no hub-only output.

## Handoff sections
4, 11 (N05)

## Evidence

- Read first: workspace governance, V21 handoff sections 3–12, architecture,
  L47 unit and hub, and the current call chain in the working tree. No routed
  skill was invoked in this session; the work followed the source-first and
  semantic-owner rules directly.
- `.vendor/**`: no local reference checkout was consulted for this slice; the
  Bluetooth rune is hand-drawn geometry, not a copied icon.
- SCAN: `taskbar/status/bluetooth.rs` already referenced
  `StatusIntent::Bluetooth`, but `taskbar/intent.rs` had no such variant, so the
  tree did not type-check on that path. `event_router/dismiss.rs` already maps
  `bluetooth.open` to the shared `"network"` group, and `app/popups.rs` already
  maps the Bluetooth tab open to the retained `tray-bluetooth` anchor. The
  missing links were exactly the ones owned by this unit.
- LAND: `StatusIntent::Bluetooth` added; `bluetooth::tray_visible` is the one
  visibility rule (`SystemSnapshot.bluetooth.available`) shared by the view,
  the intent and the tray; `bluetooth.open` now dispatches to `OpenPopover` and
  `app/control.rs` forwards `bluetooth` to the shared Connections popup;
  `TrayState.bluetooth` drives `tray-bluetooth` visibility/button size and the
  tray-group "any visible" key, and `tray-bluetooth-icon` is sized with the
  other tray glyphs.
- New file `ui/shell/assets/web/breeze/bluetooth.svg`: hand-drawn symbolic
  rune (stroke `currentColor`, 22x22 viewBox, same structure as
  `universal-access.svg`).
- BLOCKER (parent): `ui/shell/panel.html` and `ui/shell/panel-vertical.html`
  are outside this unit's path set. The exact two template insertions and the
  reason they must land in the same change set are in
  `docs/fusion/v21-units/L72-bt-tray-panel.hub.md`. Until they land,
  `apply_tray_state` and the glyph sizing loop refuse the missing
  `tray-bluetooth`/`tray-bluetooth-icon` nodes, which aborts the panel tray
  pass. This is the only unlanded piece of the tray contract.
- Next worst problems found:
  1. `TASK_CHROME_RESERVED_PX` reserves six tray buttons while the template
     already renders more; adding a conditional Bluetooth button widens the
     gap. Revisit only when `#tray-group` width is measured from the document.
  2. The tray Bluetooth glyph has no powered-off variant, so the button shows
     the same icon while the radio is off; a second icon node would need a
     template contract.
  3. `app/popups.rs` returns on `PopupTransition::Keep`, so an explicit
     Bluetooth-tab request cannot switch an already-open Network popup. The
     outside-press dismissal normally closes it first, so this is an edge.
- Future acceptance (not tests): with an adapter present the Bluetooth tray
  button appears and a click opens Connections on the Bluetooth tab anchored to
  `tray-bluetooth`; without an adapter it stays hidden; both panel orientations
  render it; no tray pass is refused on the real artifact.
- No formatter, build, check or test was run in this source-only phase.
