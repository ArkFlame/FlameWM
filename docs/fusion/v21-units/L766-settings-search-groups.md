V21-OPEN
# L766 settings search groups

## Evidence before implementation

- `crates/flamewm-settings/src/search_field.rs:286-342`: `SearchNeedle::group_counts` returns one value per `NAV_PAGES` row.
- `crates/flamewm-settings/src/app_impl_2.rs:978-1052`: `project_nav_search` writes row/group visibility, each `nav-group-count-{slug}`, `nav-empty`, and search text; called from `sync_nodes` at 1083.
- `ui/settings.html:15-34,55`: all 19 group headings contain matching count spans; `nav-empty` exists with status role.
- `ui/settings.css:16,24`: group headings and empty state have visible layout rules.
- `crates/flamewm-settings/src/nav.rs:11-132`: 19 slugs/ordered pages correspond to the template entries.
- `crates/flamewm-settings/src/controller/tests/nav_search.rs` and `view.rs:462-472`: existing source-level coverage references the empty state and sidebar markup.
- `.vendor/**`: no local reference files were found; no vendor precedent applicable.
- Design specimen: `FLAMEWM_V0.0.21_UI_REFERENCE.html:20` contains only a small settings navigation sample, not grouped search count behavior.

No production gap found: both grouped counts and the no-results state already have a complete projection and matching template nodes. No production changes made.

## Status

- Status: partial (inspection complete; no safe missing projection identified).
- Files changed: this unit record only — captured source evidence and outcome.
- Blockers: none; requested projection already exists.
- Next worst source-confirmed problems: none identified within this bounded task.
- Future acceptance observations (not tests): when later authorized, type a query matching controls on one page and observe its count badge; type a query matching no page and observe “No results”; clear the query and observe group headings/counts and empty state reset.
- Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, and `no-adhoc-scripts`; source-first/rust-systems selected from `.opencode/ROUTES.md` for FlameWM source and Rust inspection.

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~60 changed lines). Do NOT change signatures/return types of shared fns, tested comparators/ordering, routing/caches, constants, existing key semantics; no new Cargo deps; no startup-time connections; no optimistic success states; never touch flamewm-render-x11 or damage logic; no whitespace-only edits or rewording. Read docs/fusion/V21-HANDOFF.md sections 4-6 and ./FLAMEWM_V0.0.21_UI_REFERENCE.html relevant part first. Write file:line evidence BEFORE editing. If no safe gap after max 10 files, record the exact missing piece and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
Settings: grouped search results with per-page counts exist (SearchNeedle::group_counts); verify the nav shows count badges for pages and an empty-state; add missing projection only.
