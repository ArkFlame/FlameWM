V21-DONE
# L384 finder result cap

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages or fast paths, never change renderer damage semantics, never discard error text, never change strings asserted by existing tests (rg tests first), update every struct literal when adding a field. Docs-only is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-finder (or shell finder): query results must be capped (e.g. 50 rows) before row projection and the cap applied after ranking, not before. Find the cap or lack of it and fix.

## Evidence

- Active path: `crates/flamewm-finder/src/search.rs::rank_pool` scores matching entries, keeps the best-ranked candidates in a bounded heap, then emits at most `DISPLAY_LIMIT`; the empty-query recent-files branch also takes that limit. `state.rs` projects `hits.indices`, so this limit is before row projection.
- Reference-first check: no `.vendor/**` files were available in the checkout; no external precedent used.

## Status

Landed. Lowered the existing post-ranking result cap from 200 to 50; both filtered results and the recent-files view are already bounded before projection. No blockers.

Files changed:
- `crates/flamewm-finder/src/search.rs` — cap ranked and recent-file results at 50.
- `docs/fusion/v21-units/L384-finder-result-cap.md` — record source evidence and completion.

Next worst problems found: none investigated beyond this assigned Finder cap.

Future acceptance observations (not tests): with a result set above 50, verify the ranked top 50 are the projected rows and the reported total remains the uncapped match count; verify the empty-query recent-files list also never projects more than 50 entries.
