V21-DONE
# L463 settings search and sliders

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, scratch buffers, throttles, identity checks or change existing feature semantics; never change constants/strings asserted by existing tests (rg tests first); when adding a variant/field rg EVERY exhaustive match/literal/import and update it, and every new field must have a real consumer. Edit only templates the code actually loads (rg the include_str!/loader first, never ui/index.html). Walk the feature list in order: for each item rg whether it already exists end to end; implement the FIRST missing one and stop. If all exist, name the evidence file:line for each. Docs-only is a failure when something is missing. Append Status, changed paths, next to this file; V21-DONE only if code landed or all items are evidenced present.

## Mission
crates/flamewm-settings features in order: (1) search matches setting label, section name and keywords case-insensitively, ranked by prefix then substring; (2) Escape in the search clears it; (3) every slider row shows its percent value as text and supports Left/Right (1 step) and PageUp/PageDown (10 steps) keys; (4) a Reset-to-default affordance per section that confirms by second click.

## Evidence

- Route/version: required FlameWM source-first route plus Rust systems, semantic modularization, and reference-mining; lean-code and no-adhoc-scripts loaded. Workspace version 0.2.48, edition 2024, MSRV 1.89. Git inspection was excluded by this worker's parent-owned-git constraint.
- Reference checked: `.vendor/cosmic-epoch/cosmic-settings/page/src/section.rs:25-69` represents searchable settings sections with titles/descriptions and an explicit search-ignore flag. No code copied. Exact revision and license were unavailable (git and external license lookup not permitted); provenance remains unresolved.
- Existing flow: `search_field::SearchNeedle::first_match` feeds both Enter navigation (`app_impl_2.rs:340-346`) and focused result selection (`app_impl_2.rs:1030-1040`). Sidebar page titles/keywords are folded in `nav.rs`; field labels/keywords are indexed in `search_field.rs`.

## Status

Landed feature 1: prefix matches now outrank substring matches when choosing the best matching page; equal-ranked pages keep stable sidebar order. Case-insensitive title, keyword, and field-label matching remains backed by the existing lowercase indexes. Visible rows retain their existing sidebar order.

Files changed:
- `crates/flamewm-settings/src/nav.rs` — expose title/keyword prefix-vs-substring match rank using the existing folded cache.
- `crates/flamewm-settings/src/search_field.rs` — rank page results, keeping stable order for ties and using the same field match semantics.
- `docs/fusion/v21-units/L463-settings-search-sliders.md` — record route, reference, status, and deferred acceptance observations.

Blockers: no Git inspection or build/test/format verification per brief. Reference revision/license are unresolved.
Next worst problems found: feature 2 (Escape clearing), feature 3 (slider value text and keyboard handling), and feature 4 (confirmed per-section reset) were not evaluated after the mandated first missing feature was implemented.
Future acceptance observations (not tests): query matching should be case-insensitive across page labels, section labels, and setting keywords; prefix matches should be selected ahead of substring matches; ties should remain deterministic; Enter and focused result selection should target the same top-ranked page.
