V21-DONE
# L735 finder preview pane scroll

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller (avoid signature/return-type changes; verify every referenced symbol exists). No builds/tests/git. Smallest coherent change only. Do NOT rewrite tested comparators/ordering, delete/reorder routing/caches, change tested constants/fields/key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; do not change modified F-key passthrough in the terminal; no key-release handlers (use the same phase as sibling handlers); no bare printable-key bindings; no whitespace-only edits; no rewording; never touch flamewm-render-x11 or damage logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-finder: preview overlay scroll keys PageUp/PageDown/Home/End; implement via existing preview scroll offset only if present.

## Evidence before source edits
- `src/input.rs:24-34` excludes PageUp/PageDown/Home/End while `Overlay::Preview` is open; `src/input.rs:102-117` routes these commands to result selection.
- `src/paint.rs:676-688` always paints preview lines from index zero; no preview offset exists.
- `src/lib.rs:184-187` stores preview content without a scroll position; `src/state.rs:321-357` refreshes and accepts preview content, and `src/state.rs:359-379` changes selection.

## Status: landed
- `crates/flamewm-finder/src/lib.rs` — added preview line offset state.
- `crates/flamewm-finder/src/state.rs` — resets offset for replaced content and clamps scroll to available preview lines.
- `crates/flamewm-finder/src/input.rs` — routes PageUp/PageDown/Home/End to preview scrolling only while preview is open; result navigation remains unchanged.
- `crates/flamewm-finder/src/paint.rs` — paints the 24 visible lines starting at the current offset.
- Blockers: none for source implementation; source-only policy prohibits compilation and tests.
- Next worst source-confirmed problems: none evaluated beyond this unit's preview-scroll path.
- Future acceptance observations (not tests): with content longer than 24 lines, PageDown/PageUp move one viewport, Home/End reach the first/last available page, and changing preview selection starts at line zero without altering result selection.
