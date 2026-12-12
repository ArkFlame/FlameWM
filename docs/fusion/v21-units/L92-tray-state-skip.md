V21-OPEN
# L92-tray-state-skip

## Ownership
Sole writer: crates/flamewm-shell/src/projection/panel.rs (read callers in app/ and runtime/ to wire; you may edit the one caller that stores state, minimal). Re-read before each edit. Never stop; if a file you need is unowned, edit it.

## Mission
panel.rs builds TrayState via tray_state(...) and writes it with apply_tray_state(...) on every taskbar projection, even when TrayState is identical. Derive PartialEq/Eq/Clone on TrayState (and BatteryTrayState if needed), store the last applied TrayState per panel document (the same place other retained panel state lives; rg for how apply_tray_state is called and what the caller keeps), and skip apply_tray_state when equal. Reset the stored state whenever the panel document is rebuilt or recreated. Land code, wire the caller, mark V21-DONE, list files, nothing compiled.

## Evidence
