V21-DONE
# L210-explorer-breadcrumb-overflow

## Ownership
May edit crates/flamewm-explorer/src/app/projection.rs breadcrumb code (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Breadcrumbs: when the path is wider than the bar, collapse leading segments into a ... chevron whose menu lists them; last segment always visible; cite file:line.

## Evidence

Source review: `crates/flamewm-explorer/src/main.rs:47-65` bounds the breadcrumb vector to six deepest components, and `crates/flamewm-explorer/src/app/projection.rs:499-515` projects only those segments. Existing dispatch in `crates/flamewm-explorer/src/app/input.rs:248-250` navigates a visible crumb by its slot. Thus the current behavior already guarantees the final component, but provides no overflow menu.

Landed review: `projection.rs` (`ADDRESS_CONTENT_INSET`, `CRUMB_FOLD`, `crumb_fold`, `crumb_last_fits`, `project_crumbs`) now measures the address field and the last crumb through `UiDocumentAccess::layout_box`, folds the leading crumbs that overflow into the `…` slot and caches the decision by path plus window width. `main.rs:47` fixes the slot count; `ui/explorer/explorer.css:18,22` gives `.field` `overflow:hidden` and `.breadcrumb` `white-space:nowrap`, so the deepest segment could previously be clipped by the field.

References (read-only `.vendor` evidence, no code copied):
- `.vendor/cosmic-epoch/cosmic-files/src/tab.rs:5510-5591`, cosmic-files 1.11.0 (GPL-3.0-only): measures breadcrumb text width, replaces the overflowing segment with `...`, and gives each crumb its own menu; precedent for width-driven collapse and per-ancestor actions.
- `.vendor/iNiR-main/modules/common/widgets/AddressBreadcrumb.qml` (iNiR 3.2.0, GPL-3.0): a clipped horizontal breadcrumb list whose delegate navigates to the ancestor prefix of its index.

## Status

Status: partial (landed). The width-aware leading-crumb fold and the `…` chevron are production code in the owned file; the menu listing every folded ancestor is specified in `L210-explorer-breadcrumb-overflow.hub.md` because it needs template ids, `ExplorerApp` state and `input.rs` dispatch outside this unit's ownership.

Files changed:
- `crates/flamewm-explorer/src/app/projection.rs` — fold overflowing leading crumbs into `…`, keep the last segment visible, cache by path and window width; no new fields, no template change.
- `docs/fusion/v21-units/L210-explorer-breadcrumb-overflow.hub.md` — exact shared template/model/dispatch contract for the ancestor menu.
- `docs/fusion/v21-units/L210-explorer-breadcrumb-overflow.md` — evidence and status.

Blockers: the menu needs `ui/explorer/explorer.html`, `ExplorerApp` (`main.rs`), `app/lifecycle.rs` and `app/input.rs`, all outside the assigned path; the hub file records the exact change.

Next worst problems found: the `…` currently pages one ancestor per activation instead of listing them; hidden ancestors above the six-slot window are still not direct menu entries; an extremely long final segment can still be clipped because no fold can shrink the last crumb.

Future acceptance observations: a path wider than the address bar shows `…` and never clips the last segment; activating `…` reaches the folded ancestor; repeated activation reaches the root; a drop on `…` targets that ancestor; a path with more than six components always shows `…`; after the hub lands, the menu lists every folded ancestor and each row navigates to its exact path. Font changes reuse the cached fold until the next navigation or resize.
