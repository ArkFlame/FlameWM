V21-OPEN
# L784 explorer thumbnail cache bound

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~40 changed lines). Do NOT change signatures/return types of shared fns, tested comparators, caches, constants, existing key semantics; no per-item scans in hot paths; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

Evidence before any production edit: `crates/flamewm-explorer/src/thumbs.rs:33-45` defines pixel-cache entry and byte caps, queue capacity, and an independently bounded failure cache. `thumbs.rs:708-829` implements the two maps and evicts the least-recently-used entry when either positive-cache bound is exceeded; failures are separately capped and evicted oldest-use-first. `thumbs.rs:723-849` covers cache lookup, pending tracking, completion, and clear. `crates/flamewm-explorer/src/main.rs:319-322,466-470,501` wires one cache/queue to one thumbnail worker; the row icon falls back to the embedded type glyph at `main.rs:732-749`. `appicon.rs:76-98,101-138,147-180` resolves icon paths without defining another cache.

Status: partial — no production defect found in the assigned cache-bound behavior; left `V21-OPEN` as required when useful production code cannot be landed.

Files changed:
- `docs/fusion/v21-units/L784-explorer-thumb-bound.md`: recorded source evidence, disposition, and future acceptance observations.
- No production source changed.

Blockers: none; the requested bound is already implemented. No relevant upstream precedent was used.

Next worst problems found: none source-confirmed within this narrow cache-bound mission.

Future acceptance observations (not tests): exercise high-cardinality successful and failed thumbnail lookups and verify retained entry counts/bytes stay within `CACHE_CAPACITY`, `CACHE_BYTES`, and `FAILURE_CAPACITY`; verify visible rows still resolve to a thumbnail or the type glyph after eviction and hidden-cache clearing.

## Mission
crates/flamewm-explorer: verify thumbnail/icon cache has a bound on entries; if unbounded add a const cap with drop-oldest using the existing map type.
