V21-DONE
# L861 calendar keys safe

Evidence before edit: `crates/flamewm-shell/src/quick_controls/host/helper_events.rs:227-281` handles typed Press events for popup surfaces but has no Calendar key branch; `:438-445` applies calendar navigation actions on Release. `launcher::parse_typed_key` is the existing typed-key parser.

You MAY and MUST edit the real production files named. Before editing: (1) read the whole function and its #[cfg(test)] module and confirm no existing test asserts the old behaviour (rg the fn name in tests; if one does, do NOT edit); (2) rg every helper you call and confirm it exists with that exact signature; (3) a handler for a key must return only for the keys it handles, never swallow others. No builds/tests/git. Max 30 changed lines, 2 files. No signature changes, rewording, ui/*.html edits, never touch flamewm-render-x11, ui/shell/flamewm.css, or quick_controls audio focus. Write file:line evidence BEFORE editing. If no safe gap record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
Shell calendar popup: PageUp/PageDown prev/next month and Home today, implemented in the key path that already handles calendar keys (find via rg calendar.prev), falling through (not returning true) for every other key.

## Delivery

- Status: landed.
- `crates/flamewm-shell/src/quick_controls/host/helper_events.rs`: handle calendar PageUp/PageDown/Home on typed key Press and reproject.
- Blockers: none; nothing compiled or tested, per source-only contract.
- Next worst source-confirmed problem: no additional calendar defect established in this bounded key-path review.
- Future acceptance observations: PageUp/PageDown navigate months, Home selects today and returns to current-month Days view; unrelated keys continue through normal routing.
