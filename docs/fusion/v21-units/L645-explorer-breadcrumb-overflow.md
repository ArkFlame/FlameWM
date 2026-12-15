V21-OPEN
# L645 explorer breadcrumb overflow

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit/WM shortcuts; no whitespace-only edits or message rewording of existing text; only edit templates the code actually loads. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 8 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer: long paths in the breadcrumb bar should collapse leading segments into an ellipsis segment rather than clip; check projection of breadcrumb segments and implement bounded collapse when total width exceeds the bar width only if a width estimate is already available.

## Evidence

- `crates/flamewm-explorer/src/main.rs:47-65` bounds displayed breadcrumb components to six.
- `crates/flamewm-explorer/src/app/projection.rs:754-795` uses `UiDocumentAccess::layout_box` to check whether the last breadcrumb fits, folds leading slots into `…`, and caches the fold by path and window width.
- `crates/flamewm-explorer/src/app/projection.rs:526-534` invokes the width-aware projection for non-editing paths.
- `crates/flamewm-explorer/src/app/input.rs:252-261` preserves breadcrumb slot navigation, and `ui/explorer/explorer.html:9` contains the six matching controls.
- `ui/explorer/explorer.css:18-23` clips the address field and keeps breadcrumb labels on one line. The existing fold handles path overflow; an individually oversized final component can still be clipped, but folding more leading components cannot make that final component fit. No text-width/truncation primitive was identified in the inspected projection contract, so no safe additional production change is established within this task.

## Status

Status: partial (requested leading-segment overflow collapse is already landed in production; no new source change).

Files changed:
- `docs/fusion/v21-units/L645-explorer-breadcrumb-overflow.md` — records source evidence and the remaining final-component limitation.

Blockers: no safe way to truncate an individually oversized final component was established from the bounded source review.

Next worst problems found: the breadcrumb fold cache does not account for font-setting changes until navigation or resize (`crates/flamewm-explorer/src/app/projection.rs:757-760`).

Future acceptance observations: narrow address widths and paths with many components show a leading `…` while retaining the deepest crumb; font changes and unusually long final components should be observed after a future truncation/cache-key solution.
