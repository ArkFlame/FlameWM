# opt-explorer-a
Owned paths: `crates/flamewm-explorer/src` top-level entries starting `a-l`

1. crates/flamewm-explorer/src/access.rs:242 - `unlock_tree` walks subdirectories from an explicit worklist instead of recursing - risk (stack overflow on a deep tree)
2. crates/flamewm-explorer/src/access.rs:330 - `pkexec_failure` squeezes stderr into one 240-char buffer in a single pass instead of a lossy String, a Vec of words, a joined String and a second `chars().take()` copy - cpu/ram (four allocations per failed polkit call become one)
3. crates/flamewm-explorer/src/archive.rs:97 - `is_native_archive` matches the suffix case-insensitively on the name tail instead of lowercasing the whole file name - cpu/ram (one allocation fewer; runs for every menu offer)
4. crates/flamewm-explorer/src/archive.rs:116 - `extract_here_destination` picks the longest native suffix with the same tail match instead of lowercasing the whole name - cpu/ram
5. crates/flamewm-explorer/src/jobs.rs:611 - `count_meta` reuses one `child_path` buffer (`push`/`pop`) instead of `child.path()` per child - cpu/ram (one PathBuf per directory entry)
6. crates/flamewm-explorer/src/jobs.rs:131 - `describe` borrows the `to_string_lossy` Cow instead of `.into_owned()` for each status label - ram (one String fewer per label)
7. crates/flamewm-explorer/src/jobs.rs:370 - `copy_tree_with` carries a depth and refuses past `MAX_COUNT_DEPTH`, matching the count pass - risk (unbounded recursion)
8. crates/flamewm-explorer/src/jobs.rs:809 - `merge_directory` (through `merge_children`/`merge_entry`) carries the same depth bound - risk (merge recursion was unbounded)
9. crates/flamewm-explorer/src/app/input.rs:1762 - the HostKey dialog compares `RemoteUrl` values directly instead of calling `to_string()` on both sides - cpu/ram (two allocations per worker event; second site at 1790)
10. crates/flamewm-explorer/src/app/input.rs:267 - the chooser scrollbar clamps with `saturating_sub` instead of `total - 1` - bug (underflow panic when the chooser has no rows)
11. crates/flamewm-explorer/src/app/input.rs:1041 - the type-ahead jump keeps only the visible index vector and reads `apps[index]` instead of collecting a second `(index, &app)` vector per keystroke - ram
12. crates/flamewm-explorer/src/app/input.rs:37 - the wheel `"dx,dy"` parsing lives in one `wheel_dy` helper used by the chooser, the menu and the list - quality (one parser instead of three copies)
13. crates/flamewm-explorer/src/app/input.rs:667 - a row right-click clones only the path instead of the whole `Entry` - ram (three allocations fewer per click; same at 713)
14. crates/flamewm-explorer/src/app/input.rs:875 - `publish_task_progress` borrows `job_path` instead of cloning it per progress snapshot - ram
15. crates/flamewm-explorer/src/app/menus.rs:127 - chooser "all"/"next" clamp with `page_count().saturating_sub(1)` - bug (underflow when no app is listed; also at 137)
16. crates/flamewm-explorer/src/app/menus.rs:381 - copy-path builds one String instead of map to `Vec<Cow>` then `join` - ram
17. crates/flamewm-explorer/src/app/menus.rs:429 - rename reads the folder flag through the cached path index instead of scanning every entry - cpu
18. crates/flamewm-explorer/src/app/navigation.rs:13 - `selected_folder` uses `entry_for_path` instead of scanning the listing - cpu
19. crates/flamewm-explorer/src/app/navigation.rs:648 - `open` resolves the row once through `entry_for_path` instead of two separate listing scans - cpu
20. crates/flamewm-explorer/src/app/navigation.rs:714 - `tab_shows` compares `RemoteUrl`s directly instead of formatting both - cpu/ram
21. crates/flamewm-explorer/src/app/editing.rs:61 - `commit_rename` compares the existing name borrowed instead of cloning both the typed and the lossy name - ram
22. crates/flamewm-explorer/src/app/drop_targets.rs:75 - `arm_spring` writes the wake pipe it already owns instead of `try_clone()` (a dup syscall) inside the timer closure - cpu (one syscall per spring timer)
23. crates/flamewm-explorer/src/app/drop_targets.rs:13 - `refresh_drop_zones` walks sidebar rows with `sidebar_row_at` instead of materializing the whole row vector on every pointer event - cpu/ram
24. crates/flamewm-explorer/src/app/projection.rs:130 - `clip_dialog_line` returns before counting chars when the byte length already fits - cpu (char count per dialog line per projection)
25. crates/flamewm-explorer/src/app/projection.rs:1918 - `project_dialog` writes text only for slots that have a line instead of padding to 16 with `repeat(String::new())` - cpu
26. crates/flamewm-explorer/src/app/projection.rs:2107 - the chooser section summary is built in one String instead of a Vec of formatted parts joined into a second String - ram/cpu
27. crates/flamewm-explorer/src/app/convert.rs:52 - opening the convert picker reads the cached `picker_labels` (priming the projection cache) instead of walking `PATH` again with `offered_formats` - cpu (one filesystem scan fewer per open)
28. crates/flamewm-explorer/src/lib.rs:1133 - new `sidebar_row_at` computes one sidebar row in place; place clicks, the context menu and the drop-zone hit test use it instead of allocating the whole row list - cpu/ram
29. crates/flamewm-explorer/src/lib.rs:1450 - `parse_address` compares the scheme case-insensitively instead of allocating a lowercase copy - cpu/ram
30. crates/flamewm-explorer/src/lib.rs:1474 - `is_archive` matches suffixes on the name tail instead of lowercasing the whole name - cpu/ram
31. crates/flamewm-explorer/src/app/transfers.rs:267 - `finish_row_drag` hit-tests the drop target once (was up to three scans) and filters remote sources in place instead of collecting a second Vec - cpu/ram

Notes: remaining owned files reviewed with no further change (`clipboard.rs`, `columns.rs`, `dropzone.rs`, `appicon.rs`, `app/marquee.rs`, `app/address_bar.rs`, `app/scroll.rs`, `app/places.rs`, `app/access_ui.rs`, `app/lifecycle.rs`, `app/convert.rs` beyond the cache read, the rest of `dndext.rs`, and the test modules) were already written for their hot paths. Builds and tests are the orchestrator's step per the shared-checkout rules.
