V21-DONE
# L482 start typed search focus

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (rg tests first). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Docs-only is a failure when the gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell start menu: L474 found that typed search requires the key event's inside flag, so typing without first clicking may not reach the search field. Read the key routing for the open Start menu (rg start_view key routing, event_router/route.rs around the start prefix) and make printable keys reach the search while the menu is open and focused regardless of the pointer position, WITHOUT changing keyboard-highlight navigation keys (arrows, Enter, Escape, Tab). Cite file:line of the original gate you changed.

Status: V21-DONE — Start keyboard text routing now checks only for an open Start menu, not pointer `inside`.
Changed paths: `crates/flamewm-shell/src/event_router/route.rs` (removed the `inside` gate at the Start text-input branch, formerly line 524); this unit.
Blockers: none for the source-only change. Build, compilation and tests were prohibited and remain unverified.
Next worst source-confirmed issues: none established in this scoped pass.
Future acceptance observations: type search text with the Start menu open and pointer outside; confirm query updates, while arrows, Enter, Escape and Tab retain existing navigation behavior. Verify the separate launcher and modal routes remain unaffected.

Parent note: keyboard_focus.rs always sets inside:true for key events (lines 110,283,415), so the inside gate never blocked typing; edit was a no-op and reverted.
