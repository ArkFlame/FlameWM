V21-OPEN
# L865 settings search trim

You MAY and MUST edit the real production files named. Before editing: (1) read the whole function and its #[cfg(test)] module and confirm no existing test asserts the old behaviour (rg the fn name in tests; if one does, do NOT edit); (2) rg every helper you call and confirm it exists with that exact signature; (3) a handler for a key must return only for the keys it handles, never swallow others. No builds/tests/git. Max 30 changed lines, 2 files. No signature changes, rewording, ui/*.html edits, never touch flamewm-render-x11, ui/shell/flamewm.css, or quick_controls audio focus. Write file:line evidence BEFORE editing. If no safe gap record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-settings: nav search query trimmed/lowercased once on change, not per row per paint; find the matching loop and hoist the normalisation out if per-row.

## Evidence
- `crates/flamewm-settings/src/search_field.rs:283-295`: `SearchNeedle::new` trims and lowercases the query once and pre-splits words.
- `crates/flamewm-settings/src/search_field.rs:302-364`: page matching, first-match, empty-state, and group-count paths reuse the folded needle; field matching does not normalize terms during iteration.
- `crates/flamewm-settings/src/app_impl_2.rs:978-1051`: `project_nav_search` creates one `SearchNeedle` per projection and reuses it for every row, heading count, focus selection, and empty state.
- `crates/flamewm-settings/src/app_impl_2.rs:338-348`: Enter handling builds one needle for first-match selection.
- `crates/flamewm-settings/src/nav.rs:134-157`: static page titles and keywords are folded once via `LazyLock`; matching accepts the already-folded needle.
- Existing `#[cfg(test)]` coverage for nav matching is in `crates/flamewm-settings/src/nav.rs:190-261`; it covers case-insensitive title/keyword matches and query behavior. No relevant per-row query normalization defect was found.

Status: partial — the requested normalization-hoisting behavior already exists in the current source, so no production edit was warranted.
Files changed:
- `docs/fusion/v21-units/L865-settings-search-normalise.md` — record source evidence and disposition.
Blockers: none; nothing compiled or tested, as required.
Next worst problem found: `project_nav_search` still constructs a fresh `SearchNeedle` on each projection, but this is once per projection, not once per row or paint iteration; source evidence does not justify adding cached mutable state within this unit's narrow scope.
Future acceptance observations: verify on an authorized runtime that typing/filtering and repainting preserve current case-insensitive title/keyword and field-search behavior, with no query normalization in per-row iteration.
