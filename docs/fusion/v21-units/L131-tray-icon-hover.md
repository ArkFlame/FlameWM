V21-OPEN
# L131-tray-icon-hover

## Ownership
May edit crates/flamewm-shell/src/tray_host.rs, projection/panel.rs tray part. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Tray icon hover/leave: no rebuild of unrelated tray nodes; tooltip show delay 400 ms without repainting the bar.

## Evidence
