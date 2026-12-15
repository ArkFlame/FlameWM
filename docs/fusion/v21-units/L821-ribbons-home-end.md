V21-OPEN
# L821 ribbons Home/End and arrow nav

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol, trait bound and import exists, and guard every arithmetic. No builds/tests/git. Smallest coherent change (under ~30 changed lines, 2 files max). Do NOT change signatures/return types of any fn, rewrite working code paths, tested comparators, constants, existing key semantics; do NOT edit ui/*.html pinned by the render-compiler; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing and why it is correct. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-ribbons: if tab/command strip has arrow-key focus movement, add Home/End to first/last via the same dispatch with clamped index; skip if no key nav exists.

## Evidence

- `crates/flamewm-ribbons/src/lib.rs:1-20` defines the crate as a pure screensaver simulation/rasterizer and exports only configuration, rendering, and simulation types.
- `crates/flamewm-ribbons/src/config.rs:7-24,26-61` contains viewport/configuration behavior, with no UI or keyboard dispatch.
- `crates/flamewm-ribbons/src/sim.rs:1-80` begins the simulation/history implementation; repository search for `KeyCode`, `KeyEvent`, `Keyboard`, `focus`, and `dispatch` in this crate returned no matches.
- Workspace search for arrow-key/Home/End dispatch found no relevant Ribbons tab or command strip. No navigation mechanism exists in this subsystem, so adding key handling would be orphan behavior rather than a repair.
- Reference-first was not applicable: no navigation behavior exists here to adapt from `.vendor`.

## Status

Status: partial (no production defect found; no code landed).
Files changed: none.
Blockers: none; mission prerequisite is absent in the assigned subsystem.
Next: assign Home/End navigation to the actual tab/command-strip owner if one is identified.
Future acceptance observations: locate an existing arrow-key focus dispatch for a tab/command strip, then verify Home and End select the first and last valid entries through that dispatch without changing existing arrow behavior.
