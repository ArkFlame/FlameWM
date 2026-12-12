V21-OPEN
# L56-scout-daily-apps

## Ownership
any crate; pick the actual costliest daily-use path from source (Explorer scroll, settings page switch, notifications, calendar), compare to .vendor KDE/COSMIC where present.

## Mission
SCAN->EDIT: choose one source-confirmed everyday cost per cycle, implement fully, record the reference path/revision/license, then seed the next brief file docs/fusion/v21-units/L6x-*.md.

## Handoff sections
9, 11 (G06)

## Evidence

- Route: `flamewm-source-first`, `flamewm-semantic-modularization`,
  `no-adhoc-scripts`, and `lean-code`; handoff §§3–12 and architecture read.
- Source scan: `crates/flamewm-settings/src/app_impl_1.rs` routes page-only
  changes to `sync_page`, which visits all 19 nav page rows and visibility
  nodes. The canonical full projection in `app_impl_2.rs` already caches
  `nav-rows` by its inputs, but `sync_page` unconditionally removes that key
  and rewrites all rows even for page changes where row inputs are identical.
- Fix: retain the full-projection key across page changes, and invalidate it
  only when the selected page, filter state, or accent changes. (Navigation
  search edits already use the full projection.) This allows keyed projection
  to skip stable rows while still recalculating selected/accent styling.
- Vendor review: `.vendor/cosmic-epoch/cosmic-settings-daemon/` is a local
  COSMIC source tree; search found no comparable sidebar projection mechanism.
  Its repository revision could not be verified from the permitted source-only
  inspection; package LICENSE is GPL-3.0. No vendor code or behavioral
  precedent was used.
- Verification: no build, tests, test authoring, application launch, or runtime
  check permitted or performed. Static source review only.

## Completion

- Status: partial; useful production optimization landed.
- Changed paths:
  - `crates/flamewm-settings/src/app_impl_1.rs` — avoid invalidating the
    settings sidebar projection cache on every page-only switch.
  - `docs/fusion/v21-units/L6x-settings-nav-cache.md` — next source-scout brief.
- Blockers: no compilation or tests allowed; parent must independently review
  cache-key correctness and integration.
- Next worst source-confirmed problem: `sync_page_visibility` still loops over
  every page visibility node per switch; measure only in an authorized future
  phase before expanding optimization.
- Future acceptance observations: repeated switches among pages with unchanged
  filter/accent do not write unchanged nav rows; selecting a different page or
  changing accent/query still updates selected colors, visibility, and empty
  state correctly; a failed projection retries rather than trusting stale
  document state.
