V21-DONE
# L428 calendar week start

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, throttles, coalescing, or change existing feature semantics; never change constants or strings asserted by existing tests (rg tests first); never discard error text; when adding an enum variant or struct field rg EVERY exhaustive match/struct literal/import and update it. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before any ui/*.html edit; reuse existing tokens/classes. Do not refactor without behavior change. If the feature already exists say where (file:line) and pick the nearest missing sub-feature. Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/calendar.rs: the first-day-of-week should follow a setting (Sunday/Monday); find whether a setting exists; if not hardcode-detect from LC_TIME via locale env (Monday for most non-US locales) with a pure fn; keep the existing default otherwise.

## Evidence
- Route: all FlameWM work -> `flamewm-source-first`; Rust change -> `flamewm-rust-systems`; loaded `lean-code`.
- Workspace: Cargo.toml version `0.2.48`, Rust 2024, MSRV 1.89.
- Existing setting search: no calendar week-start preference found under `crates/` or settings-related source searches.
- Current path: `CalendarState::grid` -> `CalendarGrid::build_for_date`; `project_calendar` paints grid cells and weekday headings; `ui/index.html` owns the weekday heading elements.
- Existing default: `CalendarGrid::build_for_date` was Monday-first. The reusable core API retains that default.
- Reference scan: no matching calendar reference files were found under `.vendor/**`; no upstream precedent was used.

## Completion
- Status: landed (source-only, uncompiled and untested).
- Files changed:
  - `crates/flamewm-shell-core/src/calendar.rs`: additive week-start-aware grid builder; existing builder retains Monday-first semantics.
  - `crates/flamewm-shell/src/calendar.rs`: pure locale parser selects Sunday for `US` region; reads `LC_TIME`, then `LANG`, preserving Monday for missing/unknown locale.
  - `crates/flamewm-shell/src/projection/calendar.rs`: projects weekday labels in the same order as the selected grid.
  - `ui/index.html`: gives weekday heading nodes stable IDs and aligns initial labels to the unchanged Monday-first default.
- Blockers: no build/check/test/format verification was permitted; this change has no execution evidence.
- Next worst source-confirmed problems: none established within this calendar path during the bounded scan.
- Future acceptance observations: verify Monday-first for unknown/non-US locale, Sunday-first for US locale, header/grid alignment, and selecting dates from leading/trailing cells under both arrangements.
