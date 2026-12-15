V21-DONE
# L692 explorer type-to-select

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders/fields; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits; no rewording existing text; do not reorder selection/state logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer: typing letters in the list (no modifiers, not editing) should jump selection to the next entry whose name starts with the typed prefix (reset after ~1s). Check if already present (rg type_ahead, prefix, incremental). If absent implement with a prefix string + Instant stored on the app, comparing names case-insensitively without allocating per entry (use eq_ignore_ascii_case on prefix bytes); ensure it does NOT trigger when ctrl/alt held or when a text field is focused.

## Source evidence before edits
- `crates/flamewm-explorer/src/app/input.rs:442-488`: modifier/edit/modal guards call typeahead only for printable unmodified text.
- `crates/flamewm-explorer/src/app/navigation.rs:122-145`: app-level prefix, 800ms reset, and selection/reveal.
- `crates/flamewm-explorer/src/view.rs:190-236`: scans names without per-entry allocation but lowercases the prefix on every call and performs Unicode character folding per candidate.
- `crates/flamewm-explorer/src/lib.rs:642-647`: filtered rows use the same matcher.

## Status: landed
- `crates/flamewm-explorer/src/view.rs`: ASCII type-ahead now compares the name's prefix bytes with `eq_ignore_ascii_case`; non-ASCII prefixes preserve the existing Unicode-folding path. The ASCII fast path no longer allocates a lowercase prefix or folds each candidate.
- Blockers: source-only brief prohibits build, test, formatter, and git commands; no relevant `.vendor` source was present in the inspected reference directory.
- Next worst source issue: `app/navigation.rs:129-136` starts matching at the selected visible index, so selection can remain on the current matching entry instead of advancing to the next matching entry.
- Future acceptance observations (not tests): rapid successive ASCII keys match case-insensitively without per-entry allocation; non-ASCII matching retains prior Unicode-folding behavior; filtering, wrap order, modifiers, edit focus, and modal guards remain unchanged.
- Verification: source-only review of matcher and input/app call paths; nothing compiled or tested.
