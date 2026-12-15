V21-DONE
# L464 terminal ux

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, scratch buffers, throttles, identity checks or change existing feature semantics; never change constants/strings asserted by existing tests (rg tests first); when adding a variant/field rg EVERY exhaustive match/literal/import and update it, and every new field must have a real consumer. Edit only templates the code actually loads (rg the include_str!/loader first, never ui/index.html). Walk the feature list in order: for each item rg whether it already exists end to end; implement the FIRST missing one and stop. If all exist, name the evidence file:line for each. Docs-only is a failure when something is missing. Append Status, changed paths, next to this file; V21-DONE only if code landed or all items are evidenced present.

## Mission
crates/flamewm-terminal features in order: (1) Ctrl+Shift+C/V copy and paste with bracketed paste when the app enabled mode 2004; (2) double-click selects a word, triple-click a line; (3) Shift+PageUp/PageDown scrolls scrollback by a screen; (4) OSC 8 hyperlink detection ignored safely if unsupported; (5) font zoom Ctrl+Plus/Minus/0 clamped to a sane range.

## Status

- Status: partial (useful source change landed; stopped after implementing the first missing feature).
- `crates/flamewm-terminal/src/app/keyboard.rs`: Shift+PageUp/PageDown now move the focused primary-screen scrollback by one screen, clamp to available history, cancel an in-flight glide, and leave alternate-screen input untouched.
- First features already present: Ctrl+Shift+C/V routes to clipboard copy/paste (`src/keys.rs:78-80`, `src/app/keyboard.rs:179-182`, `src/app/selection.rs:200-265`); paste uses mode 2004 (`src/screen.rs:69`, `src/app/selection.rs:257-265`). Double/triple press selects word/line (`src/app/pointer.rs:287-309`).
- Next feature not inspected after the first missing feature: OSC 8 behavior; font reset/zoom remains subsequent.
- Blockers: none. No builds or tests run, as prohibited.
- Future acceptance observations: Shift+PageUp at scrollback tail advances by screen rows but clamps at available history; Shift+PageDown moves toward live output and clamps at zero; repeat both with non-screen-aligned history, resize, split panes, active glide, no history, and alternate-screen programs.
