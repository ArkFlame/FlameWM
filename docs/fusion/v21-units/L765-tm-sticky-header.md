V21-OPEN
# L765 task-manager sticky header

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~60 changed lines). Do NOT change signatures/return types of shared fns, tested comparators/ordering, routing/caches, constants, existing key semantics; no new Cargo deps; no startup-time connections; no optimistic success states; never touch flamewm-render-x11 or damage logic; no whitespace-only edits or rewording. Read docs/fusion/V21-HANDOFF.md sections 4-6 and ./FLAMEWM_V0.0.21_UI_REFERENCE.html relevant part first. Write file:line evidence BEFORE editing. If no safe gap after max 10 files, record the exact missing piece and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
Task Manager: confirm the header row stays fixed while rows scroll (header outside the scrolled region); record result; fix only if the header is inside the scroll container and a simple restructure exists.

## Evidence (source inspection; no runtime claim)

- `ui/task-manager/task-manager.html:9-11`: `.table-head` is a sibling before `.hairline` and `#process-list`; the list contains process rows and the scrollbar, not the header. The header is outside the scrolled container.
- `crates/flamewm-task-manager/src/app.rs:782-830`: `paint_table` emits sortable header text independently of row projection.
- `crates/flamewm-task-manager/src/app.rs:1023-1049`: wheel and scrollbar actions update the list row offset and repaint; they do not move the header document node.
- `crates/flamewm-task-manager/src/app.rs:54-61, 831-858`: viewport row window is calculated separately and visible row slots are projected.
- `crates/flamewm-task-manager/build.rs:8-21`: active task-manager UI source is `ui/task-manager/task-manager.html`.
- `.opencode/ROUTES.md:7-12`; loaded `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `no-adhoc-scripts`, and `lean-code`. No vendor precedent was needed for this source-confirmed layout check.
- Consulted `FLAMEWM_V0.0.21_UI_REFERENCE.html` as design reference only; live source above is authoritative.
- Workspace version unavailable: `scripts/version` invokes Python, forbidden by this task. No git, build, test, runtime, or app commands were run.

## Status: partial

- Files changed: `docs/fusion/v21-units/L765-tm-sticky-header.md` — records source evidence and the confirmed fixed-header layout.
- Blockers: no source defect was found; `V21-OPEN` remains because no production code was landed. Runtime behavior is not verified.
- Next worst problems found: none pursued; this narrow assignment confirmed the header is structurally outside the process list.
- Future acceptance observations (not tests): while scrolling rows with the wheel and scrollbar, the table header remains visually stationary and aligned with columns after resize/uncover; confirm on X11 and Wayland.
