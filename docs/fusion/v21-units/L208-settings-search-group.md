V21-DONE
# L208-settings-search-group

## Ownership
May edit crates/flamewm-settings/src/** search code. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Settings search: results grouped by section heading, Enter opens first result, Esc clears; per-keystroke work bounded by prefolded labels; cite file:line.

## Evidence

- Current flow supports the requested behavior without a shared-hub change: `crates/flamewm-settings/src/search_field.rs:7-274` is the static field-label/keyword index; `crates/flamewm-settings/src/nav.rs:134-151` prefolds sidebar labels once; `crates/flamewm-settings/src/search_field.rs:283-329` matches field labels and builds page-group counts; `crates/flamewm-settings/src/app_impl_2.rs:1005-1084` projects group heading visibility, filtered page rows, empty state, and search text. The group heading/count nodes are already present in `ui/settings.html:15-35`, and `ui/settings.css:16` styles them.
- Enter routing is wired at `crates/flamewm-settings/src/app_impl_2.rs:338-348`; first match is the first navigation match, then first field match. Escape clears the query and leaves the field in `crates/flamewm-settings/src/search_field.rs:335-353`.
- Structural comparisons in `field_page_matches` require every query word to match some indexed term and were left unchanged. Per-keypress label folding is already avoided: field terms are static lowercase literals and navigation titles/keywords use `NAV_FOLDED`; the changing query alone is folded during matching.
- Changes: none. Existing path already implements group headings/counts, Enter-to-first-page, Escape clearing, and prefolded labels. This pass made no production change because there was no concrete missing behavior supported by the inspected callers/API.
- Blockers: none identified. Future source acceptance: verify interaction and rendered grouping in an explicitly authorized verification phase; this source-only assignment prohibits builds/tests/runs.
- Route evidence: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-semantic-modularization`, `lean-code`, `no-adhoc-scripts`; read AGENTS.md, V21-HANDOFF.md §§3–12, docs/ARCHITECTURE.md, .opencode/HARNESS.md, .opencode/ROUTES.md, .agents/README.md, .agents/CONTRACTS.md, and .agents/JOBS.md.

## Pass 2 (landed)

Status: landed. Route evidence: `flamewm-source-first`, `flamewm-rust-systems` (loaded this pass); no crate edge, wire type or ownership boundary changed, and no upstream reference was needed because this consolidates existing local matchers instead of inventing a mechanism.

Files changed:
- `crates/flamewm-settings/src/search_field.rs`: `SearchNeedle` now owns the sidebar query, trimmed/folded/word-split once, with page-or-control matching, row-order first match, match presence and per-row group counts; the four standalone field matchers that each refolded the query are gone.
- `crates/flamewm-settings/src/nav.rs`: `nav_has_matches`/`nav_first_match` are test-only helpers; production matching goes through `SearchNeedle`.
- `crates/flamewm-settings/src/app_impl_2.rs`: `nav_search_text` opens `SearchNeedle::first_match`; new `project_nav_search` is the single owner of the sidebar search projection (rows, group headings/counts, empty state, search text, focus retarget), called by `sync_nodes`.
- `crates/flamewm-settings/src/app_impl_1.rs`: `sync_page` delegates to `project_nav_search` instead of duplicating the row projection.

Behavior:
- Enter opens the first row in sidebar order across page-title/keyword and control matches. Previously a title match on a lower row beat an earlier control match (for example "clock" opened Taskbar while Lock Screen was above it).
- A whitespace-only query is idle instead of matching every control.
- Per keystroke the query is folded and split once per projection instead of roughly six times, and group counts are computed only when the keyed section actually projects.

Blockers: none.
Next worst problems: `ui/settings.html` stacks every group heading above every row, so filtering paints headings then rows rather than each heading with its rows (template ownership, not this unit); `FIELD_SEARCH` is hand-maintained and can drift from the labels in `settings.html`.
Future acceptance observations (not tests): type a query whose control match is on an earlier page than a title match and press Enter, confirm the first visible row opens; confirm heading counts and "No results"; confirm Escape clears and Enter on idle does nothing.
UNVERIFIED: no build, test, clippy or runtime check was run (source-only assignment); the change was reviewed by re-reading the edited call sites, match arms and borrows.
