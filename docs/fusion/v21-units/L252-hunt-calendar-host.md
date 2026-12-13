V21-DONE
# L252-hunt-calendar-host

## Ownership
May edit crates/flamewm-shell/src/calendar_host.rs or the calendar host file there. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in calendar host/popup. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Route evidence: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, and `no-adhoc-scripts` loaded. Required route = source-first; Rust systems required for Rust ownership/state; reference-mining used because the V21 source-first rule requires checking `.vendor` before inventing behavior. Read `AGENTS.md`, `scripts/version` (not executed due the explicit Python prohibition), `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, `docs/ARCHITECTURE.md`, and V21-HANDOFF sections 3–12. Source traced from calendar actions in `quick_controls/host/helper_events.rs:374-378`, through `QuickControlSnapshot.calendar` initialized in `quick_controls/host/snapshot.rs:52-53,79`, to `quick_controls/host/projection.rs:116-120` and `projection/calendar.rs`.
- Reference search: `.vendor/plasma-workspace` contained no calendar behavior source (only `CMakeLists.txt:464` mentioning `plasmacalendarintegration`); no useful precedent was applied. Corpus revision and license were not established, so provenance remains unresolved.
- `crates/flamewm-shell/src/calendar.rs:44-49`: `calendar.today` changed date/selection without changing view. Failing input: from `CalendarView::Years`, invoke `calendar.today`; the displayed header remains on the year grid instead of returning to today's day grid. Now returns to Days.
- `crates/flamewm-shell/src/calendar.rs:78-99,103-121`: navigation at `i32` year limits could wrap the underlying `shift_month` conversion, and direct year additions could overflow. Failing input: Days view at `(i32::MAX, 12)` then `calendar.next` (or `(i32::MIN, 1)` then `calendar.prev`); navigation now stays at the boundary, and month/year stepping uses checked addition.
- `crates/flamewm-shell/src/calendar.rs:103-121`: selecting an adjacent-month cell changed selection but left the header on the old month. Failing input: October 2026, click day cell 1 (September 28); now updates displayed year/month to the selected cell.
- Route/handoff constraints honored: source-only; no test authoring or execution, builds, runs, profiling, or runtime claims. Runtime JSON route ledger was not created because ownership is limited to the source and this unit file.

## Result

- Status: landed (useful production code wired through the existing calendar action and projection flow).
- Files changed:
  - `crates/flamewm-shell/src/calendar.rs` — restore coherent Today and adjacent-month selection navigation and guard year-boundary arithmetic.
  - `docs/fusion/v21-units/L252-hunt-calendar-host.md` — retain source-flow, defect, route, reference, and verification evidence.
- Blockers: changes remain uncompiled and untested by instruction; parent owns verification.
- Next worst problems found: `flamewm-shell-core::CalendarGrid::build_for_date` still derives adjacent months through `shift_month` at `i32` year extremes; invalid date tuples passed to `for_today`/`apply` are not validated.
- Future acceptance observations (not tests): Today from each view returns to current day; adjacent-month selection keeps heading and selected date aligned; stepping at min/max year boundaries remains stable; exercise invalid date inputs and year-grid selection at both integer limits once verification is authorized.
- Result capsule: `PATCH_APPLIED_NEEDS_VERIFY`; source edits are static-only and make no runtime/build/test claim.
