V21-DONE
# L476 window management items

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, scratch buffers, throttles, identity checks, fuzzy or word-boundary matching, or change existing feature semantics; never change constants/strings asserted by existing tests and never change a tested count or order (rg tests for the symbol first, including array lengths like ACTIONS.len()); when adding a variant/field rg EVERY exhaustive match/literal/import and update it, and every new field must have a real consumer. Place new key arms inside the existing match for the right mode (not before modal/confirm checks). Edit only templates the code actually loads. Walk the listed items in order starting at the stated one: for each rg whether it already exists end to end; implement the FIRST missing one and stop. If all remaining exist, name file:line evidence. Docs-only is a failure when something is missing. Append Status, changed paths, next to this file; V21-DONE only if code landed or all remaining items are evidenced present.

## Mission
crates/flamewm-wm-core (shared) then x11 and wayland: items: (1) Super+Left/Right half-tile and Super+Up maximize / Super+Down restore: rg ACTION_TILE_ and ACTION_WINDOW_MAXIMIZE; they may already exist, then (2) Alt+Tab MRU order: rg cycle and focus history; (3) double-click titlebar toggles maximize: rg titlebar double click. Alt+F4 MUST NOT add a new ACTIONS entry (a test pins ACTIONS.len()==82); if Alt+F4 is missing, map it inside an existing close path only.

## Evidence

- Route: `flamewm-source-first` (required); `lean-code` and `no-adhoc-scripts` loaded. Workspace version script was read but not run because it invokes Python, prohibited by the task.
- Sources: `crates/flamewm-platform/src/shortcuts.rs:252-273` binds Super+arrows; `crates/flamewm-wm-x11/src/wm/events.rs:300-304` dispatches them; `crates/flamewm-wm-x11/src/wm/keyboard_tile.rs:173-196` resolves Up to maximize and Down from maximize to restore. `crates/flamewm-wm-wayland/src/input/keyboard_tile.rs:42-77` implements the same transitions, routed by `crates/flamewm-wm-wayland/src/input/shortcuts.rs:58-61`.
- Alt+Tab: X11 `crates/flamewm-wm-x11/src/wm/switcher.rs:65-94` keeps focus history and builds switcher order from MRU before stacking order; Wayland `crates/flamewm-wm-wayland/src/input/shortcuts.rs:138-145` dispatches the Alt+Tab switcher path.
- Titlebar double-click: X11 `crates/flamewm-wm-x11/src/frame/controller/reducer.rs:286-315` toggles maximize; Wayland `crates/flamewm-wm-wayland/src/input/buttons.rs:159-173` detects and toggles it.
- No production edits were needed: all three ordered items were present end-to-end. No useful vendor precedent was consulted; `.vendor/**` search found no matching corpus.

## Status

- Status: landed (all listed behavior already present; no source change required).
- Files changed: this unit file — records the source evidence and completion state.
- Blockers: none.
- Next worst problems found: none pursued; the ordered unit scope is complete.
- Future acceptance observations (not tests): exercise Super+Left/Right half-tile, Up maximize, Down restore on X11 and Wayland; Alt+Tab should prioritize most-recent focus; titlebar double-click should toggle maximize and restore. Confirm live behavior only in an authorized runtime phase.
- Verification: source inspection only. No builds, tests, or runtime checks were run.
