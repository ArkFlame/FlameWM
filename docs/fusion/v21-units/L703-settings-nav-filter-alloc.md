V21-DONE
# L703 settings nav filter allocation audit

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders/fields or existing key semantics; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation/focus keys; no bare printable-key bindings; no whitespace-only edits; no rewording existing text; do not touch flamewm-render-x11 damage logic. Double-check every pattern compiles (Option vs tuple returns). Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-settings: per-keystroke nav search filter: find avoidable allocations (lowercasing each page/title per keystroke); precompute lowercase titles once if a static table exists, preserving match results exactly.

## Source evidence before edit
- `crates/flamewm-settings/src/nav.rs:11-157`: static `NAV_PAGES` and `NAV_FOLDED` already lower-case titles and keywords once in a `LazyLock`; `nav_page_matches_at` reads those cached strings.
- `crates/flamewm-settings/src/app_impl_2.rs:978-1051`: `project_nav_search` constructs one `SearchNeedle`, gets `group_counts` once per projection, and indexes the count per row.
- `crates/flamewm-settings/src/search_field.rs:328-342`: `group_counts` allocates a fresh `Vec<usize>` with `collect()` for each projection despite fixed page count 19.
- `crates/flamewm-settings/src/search_field.rs:304-363`: page matching and field-term callers; `group_counts` is the sole caller of its own result as confirmed by source search.
- Reference-first inspection: `.vendor` contains no relevant settings/search source among the listed paths; `cosmic-epoch` has only README and submodule metadata.

## Completion
- Status: landed.
- `crates/flamewm-settings/src/search_field.rs`: return fixed-size page group counts on the stack instead of allocating a vector per filter projection; preserve row order and count logic.
- `docs/fusion/v21-units/L703-settings-nav-filter-alloc.md`: record source evidence and completion.
- Blockers: none. No tests or builds were permitted.
- Next worst source-confirmed allocation candidates: `app_impl_2.rs:996` clones the focused action into a `String`; the row loop at `1002-1018` formats node IDs and allocates count text on each projection. Trace document API ownership before changing them.
- Future acceptance observations: compare grouped result counts and row visibility for empty, title, keyword, and field queries; confirm result ordering and no per-keystroke group-count heap allocation. Do not infer runtime performance without runtime measurements.
