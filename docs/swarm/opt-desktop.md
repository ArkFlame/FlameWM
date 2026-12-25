# Desktop unit optimization + risk sweep

1. crates/flamewm-desktop/src/output_layout.rs:335 - `PanelLayoutGate::observe` compares the stored layout key against the snapshot in place instead of building a fresh key `Vec` first - cpu (runs on every panel snapshot, including task-strip churn).
2. crates/flamewm-desktop/src/output_layout.rs:365 - `panel_geometries` moves `error.message` instead of cloning it - cpu.
3. crates/flamewm-desktop/src/files.rs:185 - `TrashJobs::submit` writes the wake byte through the shared `&UnixStream` instead of `try_clone`-ing the fd per job - cpu/risk (one fd dup and close per trash job removed).
4. crates/flamewm-desktop/src/drop_confirm.rs:73 - `summarize_names` builds the summary string directly instead of cloning into a `Vec`, joining, then formatting a second string; join separators are preserved exactly - cpu/ram.
5. crates/flamewm-desktop/src/rename.rs:119 - `handle_rename_input` borrows `action.text` instead of cloning it per keystroke - cpu.
6. crates/flamewm-desktop/src/sticky.rs:348 - `clamp_notes_to_work_area` clamps the rect alone instead of cloning every note (text included) - ram/cpu.
7. crates/flamewm-desktop/src/sticky.rs:782 - `slot_note` clones only the addressed note; it used to clone the whole visible list for one lookup; the now-unused `visible_sticky_notes` helper was removed - cpu/ram.
8. crates/flamewm-desktop/src/sticky.rs:535 - `create_note` takes the first free `sticky-{workspace}-{n}` suffix and only schedules a save when `create` succeeds; deriving `n` from the count silently dropped the new note after any delete (duplicate id) - bug.
9. crates/flamewm-desktop/src/sticky.rs:642 - `handle_text_input` mirrors the edit buffer into the store by reference; the per-keystroke id and buffer clones are gone - cpu/ram.
10. crates/flamewm-desktop/src/widgets/actions.rs:16 - `slot_widget` returns a Copy `SlotWidget` (id, locked, rect) instead of deep-cloning the whole `Widget` on every pointer event - cpu/ram.
11. crates/flamewm-desktop/src/widgets/actions.rs:344 - `media_action` borrows the media snapshot; `mpris` is a disjoint field, so the per-click copy of every media string is gone - cpu/ram.
12. crates/flamewm-desktop/src/widgets/actions.rs:325 - template editing counts the buffer once and increments; re-counting per inserted char was quadratic in a paste - cpu.
13. crates/flamewm-desktop/src/widgets/panels.rs:135 - `place_config` borrows the selected widget instead of cloning its template and value map on each placement - cpu/ram.
14. crates/flamewm-desktop/src/widgets/panels.rs:189 - `widget_menu_rows` writes the lock label with `text_ref` instead of allocating a `String` - cpu.
15. crates/flamewm-desktop/src/drop_dialog.rs:699 - `project` writes view fields and error lines with `text_ref` instead of cloning each into the document - cpu/ram.
16. crates/flamewm-desktop/src/drop_dialog.rs:788 - `DropJobs::submit` writes the wake byte through the shared `&UnixStream` instead of duplicating the fd per run - cpu/risk.
17. crates/flamewm-desktop/src/wallpaper_mean.rs:27 - `raster_mean` uses checked dimension multiplication before the buffer-length check - risk (a malformed huge raster can no longer wrap the product and index out of bounds).
18. crates/flamewm-desktop/src/settings_values.rs:9 - `setting_text` returns a borrowed `&str`; every caller only reads it, so each settings read stopped allocating a `String` - cpu.
19. crates/flamewm-desktop/src/settings_values.rs:82 - `desktop_consumed_keys` builds its list once in a `OnceLock` and returns a slice; the settings signal re-ran this on every slider motion - cpu.
20. crates/flamewm-desktop/src/settings_values.rs:166 - `accent_token_values` returns a fixed array instead of a heap `Vec` - ram.
21. crates/flamewm-desktop/src/widgets/sync.rs:607 - uppercase month names are built once; the calendar sync allocated one per tick - cpu.
22. crates/flamewm-desktop/src/widgets/sync.rs:480 - the sparkline node id is stack-formatted with `NodeId` instead of `format!` on every graph rebuild - cpu.
23. crates/flamewm-desktop/src/events.rs:460 - the drag ghost reuses `ProjectedCellsCache::cells_current` instead of re-projecting the whole model for one cell - cpu.
24. crates/flamewm-desktop/src/events.rs:522 - `open_item` consumes the error instead of cloning it before reporting - cpu (small).
25. crates/flamewm-desktop/src/downloads.rs:551 - the ignored-name prune copies only the resume cursor, not every checked name - cpu.
26. crates/flamewm-desktop/src/wallpaper_loader.rs:434 - `is_default_wallpaper` uses `to_str` instead of a lossy owned `String`; a non-UTF-8 path is never whitespace-only - cpu.
27. crates/flamewm-desktop/src/menus.rs:234 - blank-menu row visibility is a linear scan over at most six rows instead of a per-open `BTreeSet` - cpu.
28. crates/flamewm-desktop/src/menus.rs:289 - entry-menu row visibility uses the same six-row linear scan - cpu.
29. crates/flamewm-desktop/src/icon_names.rs:31 - the file extension is lowercased into an 8-byte stack buffer (the longest known extension is 8 bytes) instead of a heap `String` per icon lookup - cpu.
30. crates/flamewm-desktop/src/files.rs:54 - the shortcut source name stays a `Cow`; only non-UTF-8 names allocate - cpu.
31. crates/flamewm-desktop/src/widgets/samples.rs:203 - the `/proc/uptime` read reuses a thread-local buffer instead of allocating per uptime arm - cpu.
32. crates/flamewm-desktop/src/rubber.rs:108 - `freeze` builds the gesture index straight from the entries instead of collecting a second `Vec` of every rect - cpu/ram.
