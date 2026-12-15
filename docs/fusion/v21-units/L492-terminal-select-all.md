V21-DONE
# L492 terminal select-all

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (rg tests first). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal/src/app/keyboard.rs + keys.rs: if Ctrl+Shift+A (select all visible screen) is missing, add Shortcut variant and handler using the existing selection structure; update every exhaustive match.

## Evidence and completion

- Evidence: `crates/flamewm-terminal/src/app/keyboard.rs` key dispatch and shortcut match; `crates/flamewm-terminal/src/app/selection.rs` existing `select_span` and screen-copy path; `crates/flamewm-terminal/src/app/pointer.rs` visible scrollback viewport calculation; `crates/flamewm-terminal/src/screen.rs` row and total-line accessors; `crates/flamewm-terminal/src/keys.rs` shortcut mapping. Source search found no prior Ctrl+Shift+A/select-all implementation. No useful terminal select-all precedent was found in the searched `.vendor` paths.
- Status: landed; Ctrl+Shift+A maps to `Shortcut::SelectAll` and selects the focused pane's visible viewport including its scrollback offset. Selection continues through the existing selection/PRIMARY publication path. The shortcut is deferred until after find/settings handling.
- Files changed:
  - `crates/flamewm-terminal/src/keys.rs` — add the shortcut variant and Ctrl+Shift+A mapping.
  - `crates/flamewm-terminal/src/app/keyboard.rs` — route select-all after modal find/settings handling and exhaustively handle the variant.
  - `crates/flamewm-terminal/src/app/selection.rs` — select the visible rows of the focused pane using the existing span mechanism.
- Blockers: none for source implementation. Nothing was compiled or tested, as required.
- Next worst source-confirmed problems found: none established by this scoped select-all inspection; continue terminal PTY drain and dirty-row/scroll rendering investigation from current source.
- Future acceptance observations (not tests): Ctrl+Shift+A selects exactly the currently visible rows both at live output and at a scrolled-back viewport; Ctrl+Shift+C copies that selection; zero-sized panes do not create an invalid span; find/settings input remains modal.
