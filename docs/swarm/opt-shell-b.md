# shell-b optimization report

Owned paths: `crates/flamewm-shell/src` top-level entries starting `e-p`
(`effect_deps`, `event_router/**`, `launcher`, `launch_feedback`,
`notification_center`, `notification_host`, `osd`, `polkit_answer`,
`polkit_dialog`, `popup_controller`, `popup_role`, `projection`, `projection/**`).

1. crates/flamewm-shell/src/notification_host.rs:227 - `record_notifications_unavailable` takes the owned `String` cause instead of `impl Display` + `to_string()` - ram/cpu: the callers already own a `String`, so the old form copied it once per failure notice.
2. crates/flamewm-shell/src/notification_host.rs:407 - `connect` computes `surface_backdrop_percents(&defaults)` once and reuses the pair for the backdrop write and the stored field - cpu: removed a duplicate pure computation on every host start.
3. crates/flamewm-shell/src/notification_host.rs:757 - `create_center` borrows `settings_projected` (deferred-init default) instead of cloning the whole `SettingsSnapshot` - ram/cpu: no full settings-map clone per centre open.
4. crates/flamewm-shell/src/notification_host.rs:811 - `ToggleGroupMute` borrows the `CenterGroup` instead of `.cloned()` - ram/cpu: no group (app name + items) clone per mute toggle.
5. crates/flamewm-shell/src/notification_host.rs:1093 - `write_center_nodes` reuses one id buffer and one number buffer for meter rows (`{id}-fill`, `aria-valuenow`) - cpu/ram: two allocations per meter row removed on every centre projection.
6. crates/flamewm-shell/src/notification_host.rs:612 - keyboard payload is borrowed with `as_deref()` instead of cloning the text `String` - ram/cpu: one allocation per centre key event.
7. crates/flamewm-shell/src/notification_host.rs:646 - the toast click path borrows `self.visible` instead of cloning the `NotificationView` (which carries the icon pixels) - ram/cpu: no large snapshot copy per toast click.
8. crates/flamewm-shell/src/osd.rs:695 - `paint_workspace` writes the label with `text_ref` instead of `text(label.to_owned())` - ram/cpu: no label allocation per workspace-card paint.
9. crates/flamewm-shell/src/osd.rs:533 - `workspace_renamed` writes the label with `text_ref` before storing it - ram/cpu: no label clone per rename.
10. crates/flamewm-shell/src/launch_feedback.rs:379 - `painted` is updated with `clone_from` (also at :393) - ram/cpu: reuses the two cached `String` allocations instead of allocating a new key per icon result.
11. crates/flamewm-shell/src/event_router/file_drag_hover.rs:100 - `activate_drag_hover_slot` borrows `drag_hover_output` instead of cloning the `OutputId` (a `String`) - ram/cpu: one allocation per hold activation.
12. crates/flamewm-shell/src/polkit_answer.rs:187 - the local cookie `String` is moved into `ActiveAuth` instead of cloned - ram/cpu: one allocation per helper conversation.
13. crates/flamewm-shell/src/polkit_dialog.rs:330 - `cancel` takes the cookie out of the model being dropped instead of cloning it - ram/cpu: one allocation per cancel.
14. crates/flamewm-shell/src/projection/usage.rs:52 - `project_usage` reuses one id buffer and one value buffer for the five per-provider node ids/percent texts and writes text through `text_ref` - cpu/ram: ~25 allocations per projection reduced to 2.
15. crates/flamewm-shell/src/projection/polkit.rs:12 - `project_polkit` builds the details block in one buffer (no per-row `String` + `Vec` + `join`), reuses an identity-id buffer and uses `text_ref` for message/labels/error - cpu/ram: fewer allocations per dialog projection.
16. crates/flamewm-shell/src/notification_center.rs:671 - `key_action` computes `item_count(view)` once instead of three times - cpu: one redundant O(groups) walk per key event removed.
17. crates/flamewm-shell/src/projection/bluetooth.rs:10 - `project_bluetooth` writes static/borrowed text with `text_ref` instead of `.to_owned()`/`String::new()` - ram/cpu: no throwaway Strings per card projection.
18. crates/flamewm-shell/src/projection/task_menu.rs:20 - the menu-entry id `String` is prefixed in place with `insert_str` instead of `format!` - cpu/ram: one allocation per task-menu row removed.
19. crates/flamewm-shell/src/projection/panel.rs:123 - `pack_argb`/`unpack_argb` become the single owner of the ARGB word conversion used by the four colour statics - bug/risk: removes four hand-copied shift/mask blocks that could drift apart.
20. crates/flamewm-shell/src/projection/panel.rs:427 - `pager_shown` is the one owner of the occupied-cell derivation shared by `project_pager_visibility` and `project_pager` - bug/risk: the duplicated loops can no longer diverge.
21. crates/flamewm-shell/src/projection/panel.rs:271 - `project_element_backgrounds` reuses the already-computed `fill` for the task-slots capsule instead of calling `taskbar_surface()` twice - cpu: one redundant atomic load + unpack per element pass.
22. crates/flamewm-shell/src/projection/panel.rs:884 - `task_icon_device_px(view.output)` is hoisted out of the eight-slot loop - cpu: loop-invariant scale computation done once instead of per slot.
23. crates/flamewm-shell/src/projection/context_menu.rs:45 - one id buffer serves the tray/overflow clear loops and the taskbar/status row loops instead of `format!` per row - cpu/ram: several allocations per menu projection removed.
24. crates/flamewm-shell/src/projection/context_menu.rs:105 - the disable-confirm text uses `text_ref` on the static sentence instead of `to_owned()` - ram/cpu: one allocation per projection removed.
25. crates/flamewm-shell/src/projection/context_menu.rs:128 - the overflow row builds its id once in the buffer and writes the label through `text_ref` (the label is already borrowed from the snapshot) - cpu/ram: two allocations per row removed.
26. crates/flamewm-shell/src/projection/context_menu.rs:142 - the tray row builds its id once in the buffer and writes `row.label` through `text_ref` instead of cloning it - cpu/ram: two allocations per row removed.
27. crates/flamewm-shell/src/projection/weather.rs:24 - `set_icons` sweeps all conditions with one reused id buffer - cpu/ram: one allocation per call instead of one per condition (called for the tray and every day row).
28. crates/flamewm-shell/src/projection/weather.rs:43 - `set_icon_tints` reuses one id buffer across conditions - cpu/ram: one allocation per condition removed.
29. crates/flamewm-shell/src/projection/weather.rs:126 - day and result rows format each id once into a reused buffer (text and visibility share it) and the result text uses `text_ref` - cpu/ram: duplicate id formatting and the empty-string allocation removed.
30. crates/flamewm-shell/src/projection/network.rs:99 - `ap_adapter_label` detects multiple adapters by borrowed comparison instead of building a `BTreeSet` of owned labels - cpu/ram: one `String` per access point removed on every call (it runs per visible row and in the details line).
31. crates/flamewm-shell/src/projection/network.rs:431 - the no-popover saved-row loop reuses the existing `slot_id` buffer instead of `format!` - cpu/ram: eight allocations per projection removed.
