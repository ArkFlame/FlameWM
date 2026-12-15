V21-DONE
# L723 terminal context menu keyboard

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller (avoid return-type/signature changes). No builds/tests/git. Smallest coherent change only. Do NOT rewrite tested comparators/ordering, delete or reorder routing/caches, change tested constants/fields/key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; no bare printable-key bindings; no whitespace-only edits; no rewording text; never touch flamewm-render-x11 or damage logic; no larger cache restructures. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal: check whether a context menu exists; if so Shift+F10 opens it; else record.

## Evidence
- `crates/flamewm-terminal/src/app.rs:157-159`: `App::menu` stores the context menu's window row and column.
- `crates/flamewm-terminal/src/app/pointer.rs:185-214`: pointer presses close and dispatch the menu; right-button release opens it only in terminal view.
- `crates/flamewm-terminal/src/app/keyboard.rs:17-75`: `App::key` handles Escape for an open menu, then processes shortcuts and views; Shift+F10 is not handled.
- `crates/flamewm-terminal/src/keys.rs:32-103`: `keys::shortcut` has no Shift+F10 mapping, and modified F-keys intentionally remain available to the child.
- Existing context menu can therefore be reached only with pointer, despite already having keyboard-dismissal behavior.

## Completion
- Status: landed.
- `crates/flamewm-terminal/src/app/keyboard.rs`: Shift+F10 in terminal view opens the existing context menu centered in the available terminal area; other modifier combinations and views are unaffected.
- `docs/fusion/v21-units/L723-terminal-menu-key.md`: recorded source evidence and completion.
- Blockers: source-only brief prohibits builds, tests and runtime checks.
- Next worst problems found: none investigated beyond the assigned menu-key behavior.
- Future acceptance observations (not tests): confirm Shift+F10 opens a visible in-bounds menu in normal terminal view; confirm modifiers, settings view, and subsequent Escape retain their existing behavior.
- Reference scan: local `.vendor/cosmic-epoch/cosmic-term/src` search for F10/context/menu found no directly applicable terminal-menu behavior; no upstream precedent was used.
