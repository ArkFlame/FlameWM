V21-DONE
# L681 explorer drag autoscroll

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits; no rewording existing text; do not reorder selection/state logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer: while a row/marquee drag is active and the pointer is within ~24px of the list top/bottom edge, scroll the list by a small step per pointer-move; check existing autoscroll in marquee handler and extend to row drag only if missing, reusing the existing scroll setter and clamp.

## Status
- Implemented shared one-row edge autoscroll for active row and marquee pointer motion.
- `crates/flamewm-explorer/src/app/input.rs`: row Motion previously handled only XDND/drop targets; surface Motion updated the band but never scrolled. New helper uses `Tab::scroll_by` (which clamps) and recalculates marquee selection after a changed viewport.
- No `.vendor` precedent needed; behavior follows this unit’s explicit contract and active `Tab` API.
- Checks: source-only review. No build, test, formatter, runtime, or git commands run (prohibited by handoff).
- Next: parent should statically review and later verify drag at top/bottom, clamping at both list ends, row-drop target correctness after scrolling, marquee selection continuity, and release/cancel behavior.
- Remaining risk: motion-driven scrolling advances one row per pointer event; cadence depends on input event rate, as specified.
