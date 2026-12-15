V21-OPEN
# L551 explorer allocation in scroll path

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; do not make error handling stricter; no bare printable-key bindings. Never trade visible cadence for CPU. Every change must be provably behavior-preserving or a clear user-visible fix, with the exact file:line evidence of the defect written in the unit file BEFORE editing. If you cannot find a real defect after bounded reading (max 6 files), record exactly what you read and leave the unit V21-OPEN. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer/src/app/projection.rs and paint path: find a per-frame allocation (format!/String/Vec built per visible row on every scroll or hover frame) whose inputs did not change and that can reuse an existing per-row cache keyed by the data it depends on (add the key field, with a consumer). Fix the single worst one.
