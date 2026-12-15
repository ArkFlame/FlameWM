V21-OPEN
# L866 task-manager search case fold hoist

## Evidence
- `crates/flamewm-task-manager/src/app.rs:285-327`: `ensure_hits` folds query once when query changes into `folded_query`, then uses it for each process row.
- `crates/flamewm-task-manager/src/sort.rs:19-24`: `process_matches` expects an already-lowercased query and does not fold it per process.
- `crates/flamewm-task-manager/src/app/tests.rs`: no test invokes/asserts old `process_matches` behavior.
- Route evidence: `flamewm-source-first` applies; `flamewm-rust-systems` applies to Rust source edits. Skill files were not discoverable in `.agents/skills/**/SKILL.md` in this checkout.

## Status
Partial: no production edit; requested optimization is already present in current source.
The unit remains `V21-OPEN` because no useful code was landed.

Files changed:
- None.

Blockers:
- None; targeted gap is already fixed.

Next worst problems found:
- None examined; scope limited to `ensure_hits` query-fold path.

Future acceptance observations:
- In a later authorized validation phase, confirm filtering remains case-insensitive and query folding happens only when query text changes.

You MAY and MUST edit the real production files named. Before editing: (1) read the whole function and its #[cfg(test)] module and confirm no existing test asserts the old behaviour (rg the fn name in tests; if one does, do NOT edit); (2) rg every helper you call and confirm it exists with that exact signature; (3) a handler for a key must return only for the keys it handles, never swallow others. No builds/tests/git. Max 30 changed lines, 2 files. No signature changes, rewording, ui/*.html edits, never touch flamewm-render-x11, ui/shell/flamewm.css, or quick_controls audio focus. Write file:line evidence BEFORE editing. If no safe gap record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager: search filter lowercases the query per process row; hoist the query lowercase out of the row loop if it is per-row.
