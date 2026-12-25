# opt platform

1. crates/flamewm-platform/src/settings/stable.rs:241 - `stable_setting` serves keys from a lazily built `BTreeMap` index of `STABLE_SETTINGS` instead of a linear scan - cpu (every parsed line and every setting change looked up the whole table).
2. crates/flamewm-platform/src/settings/product.rs:14 - added one shared immutable default `ProductSettings` via `OnceLock` - cpu/ram (the struct is large and was rebuilt at many read sites).
3. crates/flamewm-platform/src/settings.rs:30 - `effective()` reuses the shared defaults - cpu.
4. crates/flamewm-platform/src/settings.rs:102 - `switch_guards_custom_values` reuses the shared defaults (runs per serialized row) - cpu.
5. crates/flamewm-platform/src/settings.rs:211 - `legacy_lock_background_mode` reuses the shared defaults - cpu.
6. crates/flamewm-platform/src/settings/snapshot_parse.rs:157 - hoisted default construction out of the switch-group migration loop - cpu.
7. crates/flamewm-platform/src/settings/snapshot_parse.rs:189 - clamped parse no longer clones the whole snapshot to detect changes; `clamp_ranges` reports whether it changed anything - ram/cpu.
8. crates/flamewm-platform/src/settings/product_validate.rs:12 - `clamp_ranges` returns a change flag through a compare-and-assign macro instead of requiring a snapshot copy - cpu/ram.
9. crates/flamewm-platform/src/settings/snapshot_serialize.rs:8 - serializer reuses the shared defaults - cpu.
10. crates/flamewm-platform/src/settings/snapshot_serialize.rs:11 - serializer writes one preallocated `String` instead of `Vec<String>` plus `join` (one full copy removed) - cpu/ram.
11. crates/flamewm-platform/src/services/settings.rs:330 - `apply_change` reuses the shared defaults instead of rebuilding the full struct per changed key - cpu.
12. crates/flamewm-platform/src/services/settings.rs:390 - `reset_section` reuses the shared defaults - cpu.
13. crates/flamewm-platform/src/settings/persist.rs:43 - `is_own_temp` parses the exact `<file>.<pid>.<sequence>.tmp` shape without `format!`, so it cannot classify or delete an unrelated `.tmp` file - bug/risk/cpu.
14. crates/flamewm-platform/src/services/applications.rs:63 - ASCII search compares bytes in place instead of lowercasing every field of every application per keystroke - cpu/ram.
15. crates/flamewm-platform/src/task.rs:113 - reconcile builds one window-id index instead of scanning the live list for every entry (stale pass and app-refresh pass) - cpu.
16. crates/flamewm-platform/src/task.rs:189 - `add_window_borrowed` finds an existing window and an empty pinned slot in one pass - cpu.
17. crates/flamewm-platform/src/workspace.rs:67 - revision bumps use `saturating_add` in activate/insert/remove (also lines 108 and 149), so `u64::MAX` cannot overflow-panic - bug.
18. crates/flamewm-platform/src/workspace.rs:144 - remove reads the two mapped indices before moving `old_to_new` instead of cloning the vector - ram/cpu.
19. crates/flamewm-platform/src/services/panels.rs:60 - `sync_outputs` detects changes from the manager generation and primary output instead of cloning the whole panel map - cpu/ram.
20. crates/flamewm-platform/src/services/panels.rs:200 - `reconcile_panels` takes per-applier change reports instead of cloning the manager - cpu/ram.
21. crates/flamewm-platform/src/panel.rs:345 - added `panels_mut()` so reconciliation iterates panels without materializing the output-id list - cpu/ram.
22. crates/flamewm-platform/src/panel.rs:20 - `logical_to_physical` reuses `scale::scale_value` (one rounding owner, computed in i64) - bug/duplication.
23. crates/flamewm-platform/src/panel.rs:256 - `upsert_output` updates through `get_mut` (no key clone on the common update) and saturates its generation - cpu/bug.
24. crates/flamewm-platform/src/panel.rs:273 - `remove_output` saturates its generation - bug.
25. crates/flamewm-platform/src/resource_lease.rs:197 - `reconcile_stale` builds live/destroyed membership sets once instead of scanning both lists per lease - cpu.
26. crates/flamewm-platform/src/resource_lease.rs:251 - `push_component` appends into the caller's buffer with a lower-bound capacity and writes hex digits directly - cpu/ram.
27. crates/flamewm-platform/src/resource_lease.rs:265 - `decode_component` preallocates its byte buffer - ram.
28. crates/flamewm-platform/src/resource_lease.rs:343 - `encode_lease` builds one bounded buffer instead of six temporary strings plus `format!` - cpu/ram.
29. crates/flamewm-platform/src/resource_recovery.rs:59 - `plan_sweep` indexes observations by unit and live tokens in a set instead of rescanning both per lease - cpu.
30. crates/flamewm-platform/src/shortcuts.rs:595 - `normalize` builds the joined string directly instead of `Vec` plus `join` - cpu/ram.
31. crates/flamewm-platform/src/shortcuts.rs:613 - `normalized_eq` compares tokens in place; `conflict_for` and legacy focus migration no longer allocate a normalized copy per binding - cpu/ram.
32. crates/flamewm-platform/src/shortcuts.rs:699 - `is_bare_typing_key` uses `rsplit_once` instead of collecting tokens - cpu/ram.
33. crates/flamewm-platform/src/shortcuts.rs:690 - `token_is` compares names case-insensitively in place; `is_modifier_only` (line 726) and the bare-key check stop allocating per token - cpu/ram.
34. crates/flamewm-platform/src/services/shortcuts.rs:83 - added `ShortcutService::binding` so one binding can be read without a snapshot clone - cpu.
35. crates/flamewm-platform/src/host/shortcuts.rs:15 - `set_shortcut` reads one binding instead of cloning the whole shortcut snapshot - cpu/ram.
36. crates/flamewm-platform/src/host.rs:498 - per-output scale maps are cloned only for transactions that actually change scales - ram.
37. crates/flamewm-platform/src/host/displays.rs:130 - `persist_output_scale` keeps prior values of the affected keys instead of cloning the whole scale table; `persist_scale_keys` takes `FnMut` - ram.
38. crates/flamewm-platform/src/identity.rs:12 - `normalize_identity` reserves the input length before extending - ram/cpu.
39. crates/flamewm-platform/src/scale.rs:73 - `nearest_supported_scale` binary-searches the sorted bucket table - cpu.
