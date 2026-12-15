V21-OPEN
# L615 terminal tab tooltips

- Source evidence before any production edit: `ui/terminal/terminal.html:2-3` contains only the terminal surface and `<!--RUNS-->` insertion point; `crates/flamewm-terminal/build.rs:45-65` stages that template and compiles generated terminal run spans. `crates/flamewm-terminal/src/app/tabs.rs:461-517` draws tab labels, close marks (`× `), and new-tab mark (`+`) as terminal text runs with hit regions, not HTML button elements; `:659-688` handles those hit regions. Thus the requested DOM `title` literals have no corresponding button elements, and adding titles to generic terminal run spans would mislabel arbitrary terminal content rather than provide the requested control tooltips.

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths; no cross-cutting counters across many mutators; do not change which item is shown first or hijack existing navigation keys; no bare printable-key bindings; no Alt+digit/WM-level shortcuts. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal + its ui template: tab close button and new-tab button should have titles ('Close tab', 'New tab (Ctrl+Shift+T)'); add missing literal titles in the compiled template.

## Status: partial

- Files changed:
  - `docs/fusion/v21-units/L615-terminal-tab-titles.md` — recorded source evidence and why the requested HTML titles have no matching controls.
- Blockers: The terminal tab bar is rendered as text runs inside the terminal surface; there are no separate HTML close/new-tab buttons in the compiled template to receive title attributes. Adding titles to runtime spans would attach misleading titles to general terminal text. A real tooltip needs a supported terminal-surface hover/tooltip mechanism, outside this literal-template task.
- Next worst problems found: None pursued; bounded inspection found no independent source-confirmed defect in this unit's narrowly scoped title request.
- Future acceptance observations (not tests): If semantic DOM controls or terminal-surface tooltips are introduced, close and new-tab affordances expose exactly “Close tab” and “New tab (Ctrl+Shift+T)” on hover without changing terminal text rendering or tab hit behavior.
