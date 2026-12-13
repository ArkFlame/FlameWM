V21-OPEN
# L249-hunt-launcher-index

## Ownership
May edit crates/flamewm-shell/src/launcher.rs (re-read). Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in launcher app index, search, categories. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Source inspected: `crates/flamewm-shell/src/launcher.rs` (full file), `crates/flamewm-shell/src/app/launcher_session.rs`, `crates/flamewm-shell-core/src/selection.rs`, and `crates/flamewm-shell-core/src/start_menu.rs`.
- Route evidence: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `no-adhoc-scripts`. `.vendor/**` lookup found no reference files.
- Launcher fixes (current source before edits: lines 109-113, 152-159, 176-187):
  - `window` and `follow_selection` used unchecked additions; a near-`usize::MAX` internal index could overflow range/scroll arithmetic. Now additions saturate.
  - `app_at` accepted result indices outside the visible window, so a stale or malformed `launcher.app.N` action could launch an unrendered result. It now refuses non-visible result indices.
  - `app_at` directly indexed `applications` with cached model indices; an invalid index could panic. It now uses checked slice lookup.
- Status: partial. `launcher.app.N` event parsing and click index addition live in `crates/flamewm-shell/src/event_router/route.rs` and `crates/flamewm-shell/src/app/launcher_session.rs`, outside this unit's ownership. The visible-window guard makes activation fail closed even if the caller supplies an invalid/overflowed index.
- Files changed: `crates/flamewm-shell/src/launcher.rs` — saturating window arithmetic and fail-closed result lookup; this unit file — evidence, status, and deferred acceptance.
- Blockers: three source-confirmed edge cases were addressed; no category/search defect was established from current source, so the requested three concrete defects are not all demonstrated.
- Next worst problems found: trace the action-slot parser and click arithmetic in the unowned event-routing files; confirm launcher model-generation refresh behavior if the Start model can change while open.
- Future acceptance observations (not tests): out-of-range and malformed row actions do not launch an invisible result; empty and last-page windows remain bounded; stale indices are rejected; normal launcher row activation still selects the rendered application.
- Verification: no tests, builds, formatting, or runtime actions were performed, as required by the source-only brief.
