# Shell performance ledger, pass 2 (taskbar / start / shell)

Static audit only: nothing was compiled or benchmarked in this checkout, so every
entry is an unverified code-reading result. One numbered line per fix:
`N. kebab-technique-name | file:line | what was wasted | fix | risk`.

1. switcher-frame-take | crates/flamewm-shell/src/switcher.rs:278 | each switcher repaint cloned the whole `SwitcherFrame` (entries plus preview handles) before painting | take the frame, paint by reference, put it back | low
2. launcher-recents-single-pass | crates/flamewm-shell/src/launcher.rs:303 | the empty-query order scanned the sorted list once per recent id, then scanned it again to drop those ids | one pass records each recent's first index and collects the rest | low
3. launcher-row-index-once | crates/flamewm-shell/src/launcher.rs:248 | every row recomputed `window.start + slot` three times and re-read the selection | compute the absolute index and the highlighted index once | low
4. tray-window-once | crates/flamewm-shell/src/tray_host.rs:445 | the tray projection recomputed the paging window for each of six slots and again for the chevron | compute the window once per projection | low
5. tray-slot-id-buffers | crates/flamewm-shell/src/tray_host.rs:449 | twelve fresh `String` node ids per tray projection | two reused buffers (same shape as the launcher/network/audio projections) | low
6. icon-cache-get-miss-first | crates/flamewm-shell/src/async_projection/icon_cache.rs:121 | a cache miss advanced the LRU clock and cloned the name key before checking the size entry | look the entry up first; stamp and clone only on a hit | low
7. auto-fix-settings-borrow | crates/flamewm-shell/src/app/settings.rs:131 | an IP fix cloned the whole settings snapshot just to read two flags and the weather settings | borrow the cache and end the borrow before the submit/zone calls | low
8. overflow-menu-settings-borrow | crates/flamewm-shell/src/app/control.rs:14 | an overflow repaint cloned the settings snapshot or built a full default | borrow the cache or one stack default | low
9. context-menu-settings-borrow | crates/flamewm-shell/src/app/control.rs:392 | opening a context menu cloned the settings snapshot | borrow it for the open block only | low
10. panel-outputs-move-not-clone | crates/flamewm-shell/src/app/panels.rs:207 | a partial panel projection cloned the whole (handle, output id) list so it could redraw afterwards | keep the copied handles and move the list into the projection | low
11. pager-cell-ids-once | crates/flamewm-shell/src/app/panels.rs:22 | every panel recomputed `pager_cell(index, count)` and formatted `workspace-N` for every workspace | resolve the cell ids once per publish | low
12. clock-tick-panel-handles | crates/flamewm-shell/src/app/timers.rs:157 | the clock tick cloned every panel output id just to iterate panel handles | iterate `panel_handles()` | low
13. task-prime-panel-handles | crates/flamewm-shell/src/app/timers.rs:58 | the one-shot task icon prime cloned every panel output id for handles | iterate `panel_handles()` | low
14. pager-cell-membership-set | crates/flamewm-shell/src/projection/panel.rs:403 | each of eighteen pager cells scanned the whole cell list to decide visibility | one boolean set pass | low
15. pager-visibility-no-workspace-views | crates/flamewm-shell/src/projection/panel.rs:430 | the panels geometry pass built every `WorkspaceView` (numeric labels, cloned names) only to know which cells are shown | derive the shown cells from workspace indices | low
16. supervisor-send-single-alloc | crates/flamewm-shell/src/quick_controls/supervisor.rs:177 | every command was encoded into a `String` and copied again by `format!("{line}\n")` | append the newline to the encoded line | low
17. supervisor-response-in-place | crates/flamewm-shell/src/quick_controls/supervisor.rs:258 | every helper reply line was drained into a fresh `Vec` just to parse it as UTF-8 | parse the buffered slice, then drain | low
18. protocol-open-single-buffer | crates/flamewm-shell/src/quick_controls/protocol.rs:213 | one OPEN formatted three rect strings, a geometry string and the final line (five allocations) | write all fields into one buffer | low
19. notification-display-text-byte-cut | crates/flamewm-shell/src/notification_host.rs:882 | every clipped text collected char by char into a `String` even when it fit | cut on the byte index of the first dropped char | low
