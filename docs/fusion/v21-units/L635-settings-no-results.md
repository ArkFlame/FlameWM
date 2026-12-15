V21-DONE
# L635 settings search no results

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit/WM shortcuts; no whitespace-only edits; only edit templates the code actually loads. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-settings: nav search with no hits shows 'No matching settings'; verify and add if absent.

Evidence before edit:
- `crates/flamewm-settings/src/app_impl_2.rs:1041-1045` toggles `nav-empty` when the active search has no matches.
- `ui/settings.html:55` currently displays the generic text `No results`; `crates/flamewm-settings/src/view.rs:460-475` has a source-contract assertion for that wording.
- `crates/flamewm-settings/src/controller/tests/nav_search.rs:4-25` confirms unmatched query state already sets the empty node visible and retains the query.

Status: landed.
Files changed:
- `ui/settings.html` — changed the no-match status label to “No matching settings.”
- `docs/fusion/v21-units/L635-settings-no-results.md` — recorded evidence, completion, and deferred acceptance.
Blockers: none for the source change. Existing `crates/flamewm-settings/src/view.rs` contract assertion still expects “No results”; this test file was not edited under the no-test-authoring restriction.
Next worst source-confirmed problem: none pursued; this unit is limited to the no-results message.
Future acceptance observations (not tests): search with no matches visibly announces “No matching settings”; matching and idle searches hide the status; query remains available for correction.
