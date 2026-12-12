V21-DONE
# L211-finder-preview-pane

## Ownership
May edit crates/flamewm-finder/src/** and ui/finder/*.html. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Finder: show path and size/mtime of the selected result in a footer line; cheap, uses already-indexed Entry fields only; cite file:line.

## Evidence

- `crates/flamewm-finder/src/paint.rs:588-646` (`paint_status`, `selection_key_at`): the footer paints the selected result from the `Entry` fields the index already holds (`path`, `is_dir`, `size`, `modified`); no `stat`, no preview loader, no filesystem access. `SelectionKey` (`paint.rs:169-176`) holds the list/index revisions, the selected row and the `age_step` (`paint.rs:182`) of the modified time, so an unchanged footer performs no document mutation; the text is rebuilt only when that key changes. The index status text has its own `(walking, truncated, entries)` key, so it is formatted and written only when one of those changes. Both reuse `Finder` buffers (`crates/flamewm-finder/src/lib.rs:226-230`, `crates/flamewm-finder/src/state.rs:57-59`) instead of allocating per paint; the footer clears for command, application, action and calculator rows.
- `crates/flamewm-finder/src/lib.rs:253-272`: `meta_line_into` now delegates to `meta_into`, which appends `size · age` (or `Folder · age`) to a shared buffer, so the footer and the row/tile meta lines share one formatting rule.
- `crates/flamewm-finder/src/format.rs:85-117`: `home_prefix_len` centralizes the home-boundary check; the new `path_for_display_into` collapses `$HOME` to `~` for the footer path, and `parent_for_display_into` keeps its previous output.
- `ui/finder/finder.html:26` and `ui/finder/finder.css:25`: `#selection` sits in the status bar as a flex-growing middle cell with ellipsis, so the path and size/mtime never push out the index status or the key hints.

## Status

landed

## Files changed

- `crates/flamewm-finder/src/paint.rs` - `paint_status` paints the selected result's path and size/mtime footer line.
- `crates/flamewm-finder/src/lib.rs` - reused `selection_text` field and shared `meta_into` formatter.
- `crates/flamewm-finder/src/state.rs` - initializes `selection_text`.
- `crates/flamewm-finder/src/format.rs` - `path_for_display_into` plus a shared home-prefix helper.
- `ui/finder/finder.html` - footer `#selection` node.
- `ui/finder/finder.css` - compact ellipsized footer cell.

## Blockers

None.

## Next worst problems found

- `Finder::selected_entry` clones the whole `Entry` (including the lowercase match string) for the verbs sheet and open paths; callers could borrow under the read guard instead.
- `paint_query` still builds a fresh `count` string on every paint even when the query and result counts are unchanged.
- The relative age in the footer, like the row meta, refreshes only on the next paint: with a typed query there is no idle tick, so it can stay stale until the next event. A future acceptance observation, not a test.

## Future acceptance observations (not tests)

- Move the selection with Up/Down, Page keys, clicks and tile navigation: the footer tracks the highlighted row and shows the `~`-collapsed path, size (or `Folder`) and relative mtime.
- Type a query and let the watcher update results: the footer follows the selected entry, or clears when the selection is a command, application, action or calculator row.
- Narrow the window: the footer ellipsizes while the index status and the key hints stay visible.
