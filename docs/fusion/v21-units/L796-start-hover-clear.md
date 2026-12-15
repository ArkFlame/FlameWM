V21-OPEN
# L796 start menu category hover single fill

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. A feature that is fully wired end to end, up to ~120 changed lines across at most 3 files. Do NOT change signatures/return types of shared fns, tested comparators, constants, existing key semantics; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Read docs/fusion/V21-HANDOFF.md and ./FLAMEWM_V0.0.21_UI_REFERENCE.html relevant sections first. Write file:line evidence of the missing piece BEFORE editing. If after max 10 files the piece exists already, record that and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
ui/start (rg start menu css and crates start projection): verify category and app rows use one hover fill with no ghost outline from the previous row: when hover moves, the previous row's hover class is removed in the same projection step. Fix only the missing clear in the Start projection code, not the shell css or render-x11.

## Evidence
- `crates/flamewm-shell/src/projection/start.rs:265-309` is the category-rail projection. It iterates every presentation category on each projection, computes one selected category, applies its accent fill/border, and explicitly calls `background_clear` and `border_clear` for every other category in that same pass. No stale category highlight is apparent in this owner.
- `crates/flamewm-shell/src/async_projection/start_view.rs:332-369` calls that projection for the rail. `crates/flamewm-shell/src/app/start_view.rs:52-138` wires rail and flyout projections; category view changes reach `self.project_start(runtime)` through `crates/flamewm-shell/src/event_router/route.rs:431, 541, 551, 558, 567`.
- `crates/flamewm-shell/src/async_projection/start_view.rs:1103-1150` already covers projection epoch retry and rapid category transitions. The requested hover-class clear is not represented as a Start-projection operation in the inspected current source; no safe source edit is justified without changing hover ownership.
- Local KDE reference inspected: `.vendor/plasma-desktop/applets/kickoff/AbstractKickoffItemDelegate.qml`, SPDX GPL-2.0-or-later, lines 1-24 and 42-69; no hover-clear mechanism found in the inspected excerpt. Exact repository revision was not established, so no implementation precedent is claimed.

## Status
- Status: partial (source investigation completed; no confirmed defect and no production code landed).
- Files changed:
  - `docs/fusion/v21-units/L796-start-hover-clear.md` — recorded source evidence, inspection result, and future observations.
- Blockers: the current rail projection already clears prior category accent fill/border in its per-category loop. A stale hover class, if observed, appears outside this projection operation; source inspection alone does not establish a safe fix.
- Next worst problems found: none confirmed within this narrow assignment.
- Future acceptance observations: on rapid category movement, confirm the prior category row loses its transient fill in the same projection step; distinguish that from persistent selected-category styling and keyboard focus. Confirm app-row hover follows its own renderer state path without leaving a stale category outline.
