V21-OPEN
# L554 finder index filter alloc

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; do not make error handling stricter; no bare printable-key bindings. Never trade visible cadence for CPU. Every change must be provably behavior-preserving or a clear user-visible fix, with the exact file:line evidence of the defect written in the unit file BEFORE editing. If you cannot find a real defect after bounded reading (max 6 files), record exactly what you read and leave the unit V21-OPEN. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-finder/src: find a per-keystroke allocation in the query/filter/score path (lowercase copy of every candidate per keystroke) and cache the lowercase form once at index time ONLY if the index struct already owns the strings; add the field with consumer. Record evidence first.

## Evidence

- `crates/flamewm-finder/src/index.rs:48-53,64-84`: `Entry` already owns the lowercase path in `lower`; `Entry::new` computes it once and derives the filename/extension offsets from that cached value.
- `crates/flamewm-finder/src/search.rs:78-99,180-187`: `term_score` and `score` consume `entry.lower` by borrow; the candidate path is not lowercased during ranking.
- `crates/flamewm-finder/src/search.rs:29-58`: only query tokens are lowercased while parsing user input; this is proportional to query length, not candidate count.

No production defect matching the assignment was found, so no production source change is warranted.

## Status

Status: partial (no new change; requested cache and consumer already exist).

Files changed:
- `docs/fusion/v21-units/L554-finder-lowercase-cache.md` — records source evidence and disposition.

Blockers: none; the assigned optimization is already present in current source.

Next worst problems found: none investigated; this bounded inspection was limited to `index.rs` and `search.rs`.

Future acceptance observations (not tests): confirm ranking still borrows the precomputed lowercase path and that index mutations replace entries through `Entry::new` or otherwise preserve the cached lowercase/path offsets.
