V21-DONE
# L764 task-manager numeric alignment

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~60 changed lines). Do NOT change signatures/return types of shared fns, tested comparators/ordering, routing/caches, constants, existing key semantics; no new Cargo deps; no startup-time connections; no optimistic success states; never touch flamewm-render-x11 or damage logic; no whitespace-only edits or rewording. Read docs/fusion/V21-HANDOFF.md sections 4-6 and ./FLAMEWM_V0.0.21_UI_REFERENCE.html relevant part first. Write file:line evidence BEFORE editing. If no safe gap after max 10 files, record the exact missing piece and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

Evidence before edit: `ui/task-manager/task-manager.css:43-49,57-73` shows `.num` right-justifies row cells and CPU/Memory headers, but PID does not; `ui/task-manager/task-manager.html:9-11` confirms PID uses `.head.pid` / `.cell.pid`, CPU and Memory use `.stat-head` / `.num`; `crates/flamewm-render-compiler/src/compile/tests.rs:422-446` explicitly records strict compiler rejection of `text-align`, so alignment must use supported flex properties. The task-manager HTML reference in `FLAMEWM_V0.0.21_UI_REFERENCE.html:21` contains sortable CPU/Memory/PID columns. Tabular-number CSS support is not present in the task-manager sheet; changing that would require unsupported CSS/compiler work outside this minimal fix.

## Mission
Task Manager table: numeric columns (CPU, Memory, PID) right-aligned with tabular figures; check the template/css for text-align right on those cells and add where missing in the template the crate compiles.

Status: landed (PID header and cells now align right through flex alignment; CPU and Memory alignment already existed). Tabular figures remain unsupported by the current stylesheet/compiler contract.
Files changed:
- `ui/task-manager/task-manager.css` — right-align the PID heading and cell.
Blockers: strict RWR compiler rejects `text-align`; no supported tabular-number CSS property was found.
Next worst problems found: numeric figures are not tabular; future acceptance requires an officially supported renderer font feature or equivalent.
Future acceptance observations (not tests): confirm PID, CPU, and Memory headings/values share right edges and numeric glyph widths are tabular when the renderer supports it.
