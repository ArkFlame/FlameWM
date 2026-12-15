V21-OPEN
# L642 task-manager sort indicator

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit/WM shortcuts; no whitespace-only edits or message rewording of existing text; only edit templates the code actually loads. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 8 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager: column header should show a sort arrow (up/down) for the active sort column; check header projection and add the glyph into the existing header label text only when sort changes (no per-frame formatting; reuse cached strings if present).

## Source evidence
- `crates/flamewm-task-manager/src/app.rs:809-823` projects all four existing header IDs with the active sort's `↑`/`↓` glyph, and calls `doc.text_ref` with a reused `value` buffer.
- `crates/flamewm-task-manager/src/app.rs:992-1001` changes sort/direction, invalidates ordering and resets the viewport; header projection then emits the changed label through the existing text-ref interface.
- `crates/flamewm-task-manager/src/app.rs:282-355` rebuilds the ordered hits only when dirty. Header presentation itself is not cached as a separate string, but it uses one preallocated buffer and `text_ref` avoids unchanged document updates.
- Inspected `app.rs` projection, ordering and `choose_sort`, `sort.rs`, `ui_state.rs`, and searched loaded-template/header identifiers. No source-confirmed missing sort-arrow behavior remains. No relevant `.vendor` QML file was found by the bounded search.

## Status
- Status: partial (no production change: requested behavior is already implemented in active source).
- Files changed: `docs/fusion/v21-units/L642-tm-sort-arrow.md` — records source evidence and deferred acceptance.
- Blockers: none for the requested behavior; source-only policy prohibits build/test verification.
- Next worst problems found: none confirmed within this bounded sort-indicator inspection.
- Future acceptance observations (not tests): change each header sort and verify only its active label presents the correct arrow; confirm arrows remain correct after sample updates and do not cause recurring document text changes on unchanged repaints.
