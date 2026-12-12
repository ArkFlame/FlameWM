V21-OPEN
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
