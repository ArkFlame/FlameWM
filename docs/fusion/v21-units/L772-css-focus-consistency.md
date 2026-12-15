V21-DONE
# L772 css focus ring consistency

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~50 changed lines). Do NOT change signatures/return types of shared fns, tested comparators, routing/caches, constants, existing key semantics, or move logic between functions; no new Cargo deps; never touch flamewm-render-x11 or damage logic; no whitespace-only edits or rewording. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html relevant part before UI edits. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
ui/*/*.css: find interactive classes (button, .row, .tab) lacking a :focus-visible or .focused style while siblings in the same file have it; add the same token-based rule. Confirm the app code can set that state (rg the class name in crates).

Evidence before edit: `ui/shell/flamewm.css:134-138` defines hover and active feedback for `.task-button`, `.task-slot`, `.tray-button`, `.clock`, `.media-control` without focus-visible styling; `ui/shell/panel.html:11-74` wires taskbar controls as buttons; `crates/flamewm-shell/src/projection/panel.rs` references taskbar element IDs. Reference pattern: `ui/shell/flamewm.css:118` and `FLAMEWM_V0.0.21_UI_REFERENCE.html:4` use `:focus-visible` with a 2px token-based outline. `.vendor` was not consulted because the existing local convention establishes the rule.

Status: landed.
Files changed:
- `ui/shell/flamewm.css`: add token-based keyboard focus outline consistently to taskbar action buttons, task slots, tray buttons, clock, and workspace buttons.
Blockers: build and runtime verification forbidden by this unit.
Next worst problems found: `.drop-button` in `ui/desktop/drop-confirm.css` has hover/active styling but no focus-visible rule; check app focusability and shared focus tokens before editing.
Future acceptance observations (not tests): keyboard focus is visibly outlined on taskbar action classes without replacing hover, active, or selected state; verify on X11 and Wayland in an authorized runtime phase.
