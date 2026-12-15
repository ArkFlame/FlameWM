V21-DONE
# L504 finder escape clears query

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (rg tests first). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-finder keys/input: if Escape with a non-empty query clears the query first and only closes on an empty query, verify; if not, implement using existing set_query.

Status: landed (V21-DONE) — Escape now clears a non-empty query before closing; subsequent Escape closes.
Files changed:
- `crates/flamewm-finder/src/input.rs`: Escape clears via existing `set_query` and resets navigation.
- This unit file: records implementation and evidence.
Blockers: none.
Next worst problems found: none source-confirmed within this unit's finder Escape path.
Future acceptance observations: in runtime, with no overlay open, first Escape clears a non-empty query and resets selection/navigation; a later Escape closes; with an empty query, Escape closes immediately; Escape in modal overlays retains existing behavior.
Source review: the prior `Overlay::None => self.quit()` branch closed immediately regardless of query. The overlay gate remains before Escape handling, so modal Escape behavior is unchanged. `.vendor` scan found no relevant active finder precedent.
Checks: no cargo, git, builds, tests, or runtime commands, per source-only constraints.
