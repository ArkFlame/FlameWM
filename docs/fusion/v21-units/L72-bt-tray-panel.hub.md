# L72 parent integration contract: tray Bluetooth node

The L72 unit owns `projection/panel.rs`, `taskbar/status/*`, `taskbar/intent.rs`,
`app/control.rs` and `runtime/dispatch.rs`. The panel templates are outside that
path set, so the parent must apply the two template edits below in the same
change set: `apply_tray_state` and the glyph sizing loop write `tray-bluetooth`
and `tray-bluetooth-icon` strictly, and a missing node refuses the whole panel
tray pass.

The icon asset `ui/shell/assets/web/breeze/bluetooth.svg` is a hand-drawn
Bluetooth rune (new file created by L72; not a Breeze copy).

## `ui/shell/panel.html`

After the `tray-network` button (line with `id="tray-network"`), insert:

```html
<button id="tray-bluetooth" class="tray-button" data-action="bluetooth.open" aria-label="Bluetooth" title="Bluetooth"><img class="symbolic-icon" id="tray-bluetooth-icon" src="assets/breeze/bluetooth.svg"></button>
```

## `ui/shell/panel-vertical.html`

After the `tray-network` button (line with `id="tray-network"`), insert the same
line:

```html
<button id="tray-bluetooth" class="tray-button" data-action="bluetooth.open" aria-label="Bluetooth" title="Bluetooth"><img class="symbolic-icon" id="tray-bluetooth-icon" src="assets/breeze/bluetooth.svg"></button>
```

## Why

- `bluetooth.open` routes through `runtime/dispatch.rs` to
  `ShellControl::OpenPopover` and `app/control.rs` to
  `ShellLoop::open_quick_control`, which already maps it to
  `QuickControlKind::Network` with the Bluetooth tab and the retained
  `tray-bluetooth` anchor (`app/popups.rs`).
- `projection/panel.rs` derives `TrayState.bluetooth` only from
  `SystemSnapshot.bluetooth.available`; unknown/unavailable hides the entry.
- The `"network"` dismissal group already recognizes `bluetooth.open`
  (`event_router/dismiss.rs`).
