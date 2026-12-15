V21-OPEN
# L854 start menu search clear

You MAY and MUST edit the real production files named; re-read before each edit; verify every symbol, import, trait bound and caller; guard arithmetic; do not duplicate checks that already exist upstream in the same call chain (read the whole function first). No builds/tests/git. Smallest coherent change (under ~30 changed lines, 2 files max). No signature changes, no rewording, no ui/*.html edits, no new fields needing cross-path sync, never touch flamewm-render-x11 or ui/shell/flamewm.css. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell launcher.rs: Escape with non-empty query clears the query first, a second Escape closes; verify and fix only if it closes immediately.

## Evidence

- Route: all FlameWM source-first; Rust systems; lean-code. Loaded `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts`.
- `crates/flamewm-shell/src/event_router/route.rs:182-224` routes Escape with a non-empty Start query past generic close via `escape_clears_start_query`.
- `crates/flamewm-shell/src/event_router/route.rs:522-571` handles that same Escape by clearing the query, resetting selection/scroll, and re-projecting; a later Escape closes.
- `crates/flamewm-shell/src/event_router/route.rs:877-881` defines the clear-before-close predicate.
- `crates/flamewm-shell/src/projection/start.rs:370-374` confirms All Programs backs to Categories only when the query is empty.
- Read `LauncherState::open`, `type_text`, `backspace`, and `requery` in `crates/flamewm-shell/src/launcher.rs:57-137,258-295`; the unit's `launcher.rs` reference does not own Start menu Escape routing.

## Completion

Status: partial — no production change; the requested behavior is already implemented in the live route.
Files changed: none (this unit record only).
Blockers: none.
Next worst problems found: none in the inspected Escape path; broader launcher behavior was not assessed.
Future acceptance observations: with a non-empty Start query, first Escape leaves Start open with an empty query; second Escape closes. In All Programs with an empty query, Escape returns to Categories before closing.
Checks: source inspection only; no build or test was run, as required.
