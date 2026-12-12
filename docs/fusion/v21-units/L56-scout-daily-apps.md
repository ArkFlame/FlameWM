V21-DONE
# L56-scout-daily-apps

## Ownership
any crate; pick the actual costliest daily-use path from source (Explorer scroll, settings page switch, notifications, calendar), compare to .vendor KDE/COSMIC where present.

## Mission
SCAN->EDIT: choose one source-confirmed everyday cost per cycle, implement fully, record the reference path/revision/license, then seed the next brief file docs/fusion/v21-units/L6x-*.md.

## Handoff sections
9, 11 (G06)

## Evidence

- Route: `flamewm-source-first`, `flamewm-semantic-modularization`,
  `flamewm-rust-systems`, `flamewm-reference-mining`, `no-adhoc-scripts`, and
  `lean-code`; handoff §§3–12 and architecture read.
- Source scan: `app_impl_1.rs::handle_action` routes page-only changes to
  `sync_page`; `app_impl_2.rs::sync_nodes` uses `keyed_section` for the full
  `nav-rows` projection. Before this change, `sync_page` rewrote selected-row
  foreground styling for each page-only action.
- Fix: page-only styling now uses a separate `keyed_section` key derived from
  selected page, filter/query, and accent. The existing `keyed_section`
  implementation records a key only after the projection closure succeeds,
  so failed row writes are retried. Visibility and selection position remain
  synchronized on page changes.
- Vendor review: `.vendor/cosmic-epoch/cosmic-settings-daemon/` is a local
  COSMIC source tree; search found no comparable sidebar projection mechanism.
  Its repository revision could not be verified from the permitted source-only
  inspection; package LICENSE is GPL-3.0. No vendor code or behavioral
  precedent was used.
- Verification: no build, tests, test authoring, application launch, or runtime
  check permitted or performed. Static source review only.

## Completion

- Status: landed; useful production optimization, statically reviewed.
- Changed paths:
  - `crates/flamewm-settings/src/app_impl_1.rs` — skip unchanged keyed nav-row
    styling during page-only switches.
  - `docs/fusion/v21-units/L6x-settings-nav-cache.md` — next source-scout brief.
- Blockers: no compilation or tests allowed; cache behavior has not been
  exercised at runtime.
- Next worst source-confirmed problem: `sync_page_visibility` still loops over
  every page visibility node per switch; measure only in an authorized future
  phase before expanding optimization.
- Future acceptance observations: repeated switches among pages with unchanged
  filter/accent do not write unchanged nav rows; selecting a different page or
  changing accent/query still updates selected colors, visibility, and empty
  state correctly; a failed projection retries rather than trusting stale
  document state.
