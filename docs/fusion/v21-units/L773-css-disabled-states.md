V21-DONE
# L773 css disabled states

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~50 changed lines). Do NOT change signatures/return types of shared fns, tested comparators, routing/caches, constants, existing key semantics, or move logic between functions; no new Cargo deps; never touch flamewm-render-x11 or damage logic; no whitespace-only edits or rewording. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html relevant part before UI edits. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
ui/*/*.css: buttons that code marks disabled (rg 'disabled' crates ui) but have no matching style; add token-based opacity/cursor style only where a state exists.

## Evidence

- `ui/shell/flamewm.css:136-139`: taskbar hover/active selectors include the `disabled` task-button, task-slot, tray-button, clock, and workspace-button state; only hover/active background is suppressed, with no disabled opacity or cursor rule.
- `crates/flamewm-shell/src/taskbar/status/network.rs:139-147`: current network availability model exposes a real enabled/disabled state.
- `ui/shell/media.html:14-18` and `ui/shell/flamewm.css:181-182`: media disabled twins already have explicit styling; the V21 HTML reference uses `button:disabled` opacity plus default cursor (`FLAMEWM_V0.0.21_UI_REFERENCE.html:4`).

## Completion

- Status: landed.
- Files changed:
  - `ui/shell/flamewm.css`: add a reusable disabled-opacity token and explicit opacity/default cursor for existing taskbar disabled selectors; retain hover/active suppression.
  - `docs/fusion/v21-units/L773-css-disabled-states.md`: record source evidence and completion.
- Blockers: no build or runtime validation permitted; source inspection did not locate the runtime class-toggle caller for each taskbar selector.
- Next worst problem found: none confirmed within this CSS scope; `ui/settings.css:125` covers the inert pager twin with subdued color/opacity and is not a button.
- Future acceptance observations: taskbar disabled controls look visibly inactive, retain no hover/pressed fill, and remain non-actionable; verify at runtime when authorized.
