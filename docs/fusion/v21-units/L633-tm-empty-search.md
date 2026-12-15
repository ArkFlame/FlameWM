V21-DONE
# L633 task-manager empty search

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit/WM shortcuts; no whitespace-only edits; only edit templates the code actually loads. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager: search with no matching processes should show 'No matching processes'; add if absent.

## Evidence before edit
- `crates/flamewm-task-manager/src/app.rs:799-808`: `paint_table` displays the filtered-empty state when `hits` is empty and `query` is nonempty, but its text is `"No processes match the search"` rather than the requested `"No matching processes"`. `ensure_hits` at `app.rs:282-325` computes the filtered hits; `paint` calls `paint_table` at `app.rs:544-559` while the window is visible.
- Reference precedent: `.vendor/LingmoOS-main/shell/bc/SystemMonitor/src/Processes.qml:575-579` uses a distinct “No matching processes found” message when the process list is empty and the search field has text. Snapshot revision is not available from permitted metadata; repository-level `.vendor/LingmoOS-main/LICENSE` identifies GPL-3.0. No reference code copied.
- Route: all FlameWM source-first; Rust systems for the Rust source change; lean-code and no-adhoc-scripts constraints loaded. Source-only; no tests/builds.

## Completion
- Status: landed.
- Files changed:
  - `crates/flamewm-task-manager/src/app.rs` — show the requested “No matching processes” status for a non-empty search with zero hits.
  - `docs/fusion/v21-units/L633-tm-empty-search.md` — record source evidence, reference precedent, outcome, and future acceptance observations.
- Blockers: none. Nothing was compiled or tested as required by the source-only restriction.
- Next worst problems found: none source-confirmed in the bounded review of `app.rs`, `sort.rs`, and `ui_state.rs`; the existing search hit cache, case-insensitive matching, and visible-row projection are already present. No speculative follow-up change made.
- Future acceptance observations (not tests): a non-empty query with no matching process visibly displays “No matching processes”; an empty query before the initial sample still displays the waiting state; matching queries continue to show process rows and normal status.
