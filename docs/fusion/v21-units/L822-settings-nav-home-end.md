V21-DONE
# L822 settings page Home/End in nav list

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol, trait bound and import exists, and guard every arithmetic. No builds/tests/git. Smallest coherent change (under ~30 changed lines, 2 files max). Do NOT change signatures/return types of any fn, rewrite working code paths, tested comparators, constants, existing key semantics; do NOT edit ui/*.html pinned by the render-compiler; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing and why it is correct. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-settings: sidebar page list Up/Down exists? add Home/End to first/last page only in the same match, reusing the existing clamp.

## Evidence before edit
- `crates/flamewm-settings/src/app_impl_1.rs:734-921`: `handle_key_event` had no sidebar navigation branch before this change; its `Home`/`End` match at 825-848 is guarded by `scale_focused` and only changes display scale.
- `crates/flamewm-settings/src/app_impl_3.rs:7-23`: `nav_index` maps selected page/tab to an index in `NAV_PAGES`; `crates/flamewm-settings/src/app_impl_2.rs:1002-1007` projects those rows in that order.
- `crates/flamewm-settings/src/actions.rs:200-217` (`PAGE_NAMES`) and `crates/flamewm-settings/src/actions.rs:462-469` confirm page slugs/action parsing; `app_impl_1.rs:1540-1551` applies parsed page/tab actions.
- `crates/flamewm-settings/src/runtime.rs:106-109` forwards key events to `handle_key_event`; existing key branches require Release and no modifiers where appropriate.
- `crates/flamewm-settings/src/app_impl_2.rs:340-348` handles search typing/Enter only; `app_impl_1.rs:779-787` clears filtered navigation on Escape. Thus Home/End need to select the first/last nav item, not alter the scale key match.
- `crates/flamewm-settings/src/app_impl_3.rs:7-23` has 19 entries, indices 0 through 18; endpoints are valid without arithmetic or an additional clamp.

## Result
- Status: implemented; source-only, no build or tests run per unit constraints.
- Changed paths: `crates/flamewm-settings/src/app_impl_1.rs` (sidebar Home/End handling); this unit evidence.
- Purpose: Home and End select the first and last sidebar pages respectively and clear the active filter.
- Blockers: none.
- Next worst source-confirmed issue: none identified within this bounded change.
- Future acceptance: verify both keys navigate to Appearance/Theme and About, clear search, and leave focused-control behavior unchanged.
