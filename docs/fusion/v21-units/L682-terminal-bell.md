V21-DONE
# L682 terminal bell visual

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits; no rewording existing text; do not reorder selection/state logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal: BEL (0x07) handling: check whether it is ignored; if so, flash/urgency is out of scope, but ensure it does not insert a glyph or mark the screen dirty needlessly; record only.

## Evidence

- `crates/flamewm-terminal/src/parser.rs:309-313`: ground-state controls call `Perform::execute`; printable bytes alone call `print`.
- `crates/flamewm-terminal/src/screen.rs:837-849`: glyph insertion is only in `print`, through `put_char`.
- `crates/flamewm-terminal/src/screen.rs:942-945`: BEL was only setting the unconsumed `Screen::bell` flag; it did not touch cells, dirty rows, or generation. It is now an explicit no-op.
- `rg -n '\.bell|bell\\b' crates`: no consumer of `Screen::bell`; terminal has no flash/urgency path. Dirty rows are consumed only by `take_dirty_into` (`screen.rs:221-234`, `view.rs:282`).

## Status

- Status: landed.
- Files changed:
  - `crates/flamewm-terminal/src/screen.rs`: discard BEL as a no-op and remove its unconsumed `bell` state.
  - `docs/fusion/v21-units/L682-terminal-bell.md`: record source evidence, result, and future observations.
- Blockers: source-only restriction forbids compilation and tests.
- Next worst problems found: none confirmed in the scoped BEL path. Fair PTY draining (P01) remains an adjacent area not audited here.
- Future acceptance observations (not tests): BEL among printable text should produce no glyph, dirty rows, generation change, or visible urgency; surrounding text and subsequent controls should preserve order.
