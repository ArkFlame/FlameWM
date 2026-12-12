V21-OPEN
# L176-wm-wayland-input-focus

## Ownership
May edit crates/flamewm-wm-wayland/src/**. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new ProcessRequest/enum variant or fn you call MUST exist: grep for it and add it if missing. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Wayland focus: pointer enter/leave and keyboard focus changes send exactly one enter/leave per surface; no repeated focus on same surface; cite file:line.

## Evidence
