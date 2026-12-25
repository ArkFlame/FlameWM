# Optimization sweep: integrations-linux-a

Owned scope: `crates/flamewm-integrations-linux/src` top-level entries starting with `a-n`.

1. crates/flamewm-integrations-linux/src/notification_history.rs:277 - `groups()` indexes groups through a `HashMap<&str, usize>` instead of rescanning every earlier group per entry - cpu (O(n*g) to O(n))
2. crates/flamewm-integrations-linux/src/notification_history.rs:373 - `decode()` matches a fixed `[&str; 8]` stack buffer instead of collecting a `Vec` per file line - ram, cpu
3. crates/flamewm-integrations-linux/src/notification_history.rs:709 - `push_entry_line()` writes numbers with `write!` into the output instead of two temporary `String`s - ram
4. crates/flamewm-integrations-linux/src/notification_history.rs:749 - `push_escaped()` escapes into an existing `String` instead of returning a fresh one per field - ram
5. crates/flamewm-integrations-linux/src/icons/decode.rs:81 - `read_raster_bytes()` reserves the on-disk size (capped) before `read_to_end` - cpu, ram
6. crates/flamewm-integrations-linux/src/icon_theme/lru.rs:78 - `insert()` moves the key into the recency queue when replacing an entry instead of cloning it - cpu
7. crates/flamewm-integrations-linux/src/icon_theme/file_index.rs:159 - `push()` derives `raw_name` from the `Cow` already produced by `to_string_lossy` instead of re-validating UTF-8 - cpu
8. crates/flamewm-integrations-linux/src/icon_theme/theme_roots.rs:113 - `theme_dir()` builds each candidate path once instead of twice per directory entry - cpu
9. crates/flamewm-integrations-linux/src/icon_theme/walk.rs:88 - `walk_theme_dir()` strips the theme prefix once per directory, not once per file entry - cpu
10. crates/flamewm-integrations-linux/src/icon_theme/walk.rs:100 - the `cursors` prefix is tested on raw bytes (also in `watch.rs:140`) instead of a lossy string per entry - cpu, ram
11. crates/flamewm-integrations-linux/src/icon_theme/index.rs:34 - `parse()` finds the current section with `get_mut` instead of cloning its name for every key line - ram
12. crates/flamewm-integrations-linux/src/icon_theme/index.rs:40 - `parse()` borrows the `[Icon Theme]` section instead of cloning its whole key map - ram
13. crates/flamewm-integrations-linux/src/icon_theme/index.rs:45 - `parse()` parses each directory section once and feeds both the name and rank views - cpu
14. crates/flamewm-integrations-linux/src/icon_theme/index.rs:173 - `split_icon_filename()` borrows both halves, so a rejected name allocates nothing - cpu, ram
15. crates/flamewm-integrations-linux/src/icon_theme/lookup.rs:331 - the pixmap scan no longer forces an owned copy of every directory entry name; the base name is owned only on a match - ram
16. crates/flamewm-integrations-linux/src/icon_service/cache.rs:99 - `touch()` takes the key by value, saving one `Arc` clone on every cache hit and insert - cpu
17. crates/flamewm-integrations-linux/src/bluetooth.rs:412 - `named_values()` returns an iterator instead of allocating a `Vec` for every property dictionary - ram
18. crates/flamewm-integrations-linux/src/bluetooth.rs:300 - `device_name()` searches the dictionary directly instead of materializing all name/value pairs - ram
19. crates/flamewm-integrations-linux/src/bluetooth.rs:334 - `DeviceEntry::apply()` reports whether a field changed, so the per-signal whole-entry clone is gone - ram, cpu
20. crates/flamewm-integrations-linux/src/bluetooth.rs:703 - invalidated-property handling clears fields with `take()` instead of cloning the entry for comparison - ram
21. crates/flamewm-integrations-linux/src/bluetooth.rs:643 - `apply_signal()` checks the message type before `get_items()` copies the argument list - cpu
22. crates/flamewm-integrations-linux/src/bluetooth.rs:831 - `absorb()` moves the `discovering` map out of the fresh state instead of cloning it - ram
23. crates/flamewm-integrations-linux/src/bluetooth.rs:882 - `snapshot()` allocates the display name once instead of cloning an alias or name first - ram
24. crates/flamewm-integrations-linux/src/media_store.rs:447 - `sha256_hex()` writes into one pre-sized buffer instead of eight `format!` temporaries - ram
25. crates/flamewm-integrations-linux/src/job_view.rs:167 - `add_owner_match()` appends the rule as `&str` instead of an owned `String` - ram
26. crates/flamewm-integrations-linux/src/job_view.rs:205 - `request_view()` appends the validated desktop entry as `&str` - ram
27. crates/flamewm-integrations-linux/src/sender_pin.rs:71 - `name_owner()` appends the service name as `&str` - ram
28. crates/flamewm-integrations-linux/src/notifications.rs:379 - `start()` appends the static service name to `RequestName` instead of a `String` - ram
29. crates/flamewm-integrations-linux/src/notifications.rs:416 - `add_match()` appends the rule as `&str` - ram
30. crates/flamewm-integrations-linux/src/notifications.rs:427 - `stop()` appends the static service name to `ReleaseName` instead of a `String` - ram
