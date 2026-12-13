V21-DONE
# L271-hunt-xdnd

## Ownership
May edit crates/flamewm-render-x11/src/xdnd.rs. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in crates/flamewm-render-x11/src/xdnd.rs. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index/arithmetic, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Source scan: `crates/flamewm-render-x11/src/xdnd.rs` lines 105-119,
  166-181, and 483-525.
- Defect 1 (line 116): percent-decoding `%00` created an OS path containing NUL,
  which can never name a filesystem entry and could flow into a drop handler. Reject it.
- Defect 2 (lines 169-181): validating a bus name allocated a `Vec` on every validation;
  Ark service payload validation now walks its split iterator without heap allocation.
- Defect 3 (lines 483-504): a repeated `XdndDrop` from the same source while conversion
  was pending restarted the conversion and its timeout. Ignore duplicate drops after Hover.
- Reference-first check: no local `.vendor/**/xdnd*` files found; no upstream precedent used.
- Route evidence: read `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3-12,
  `docs/ARCHITECTURE.md`, and this unit. Loaded `lean-code` and `no-adhoc-scripts`.

## Delivery

- Status: landed (source-only; not built or tested).
- Files changed:
  - `crates/flamewm-render-x11/src/xdnd.rs` — reject NUL URI paths, remove bus-name
    validation allocation, and ignore duplicate pending drops.
  - `docs/fusion/v21-units/L271-hunt-xdnd.md` — record findings and delivery.
- Blockers: none.
- Next worst problems found: none confirmed within this bounded scan.
- Future acceptance observations (not tests): malformed `%00` URI data yields failed
  drop; duplicate drop during an active conversion does not issue another conversion;
  repeated Ark service-name validation allocates no temporary vector.
