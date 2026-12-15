V21-OPEN
# L632 explorer empty folder text

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit/WM shortcuts; no whitespace-only edits; only edit templates the code actually loads. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer: an empty folder listing should show 'This folder is empty' text; add in the listing projection if absent.

Evidence: `crates/flamewm-explorer/src/app/projection.rs:888-901` projects an empty `window` when there are no visible entries, and `:680-689` projects the status message without an empty-folder label; `ui/explorer/explorer.html:222-226` contains only the list surface and row slots. The status field already displays empty on successful listing (`crates/flamewm-explorer/src/lib.rs:955-973`), so the projection supplies the label there without adding template nodes or disturbing errors/search/activity.

Status: V21-DONE (source-only; not compiled or tested)
Changed paths: `crates/flamewm-explorer/src/app/projection.rs`; `docs/fusion/v21-units/L632-explorer-empty-folder.md`.
Next: compile and exercise empty, non-empty, searching, loading, and listing-error folders when verification is authorized.
