# Shell performance ledger (taskbar / start menu / shell)

Static audit only: nothing was compiled or benchmarked in this checkout, so every
entry is an unverified code-reading result. One numbered line per fix:
`N. kebab-technique-name | file:line | what was wasted | fix | risk`.

1. select-panel-output-noop | crates/flamewm-shell/src/runtime/state.rs:166 | every routed event re-selected its origin output and cloned an `OutputId` into the slot | early return when the same output is already selected | low
2. task-slot-count-without-visual-states | crates/flamewm-shell-core/src/tasks.rs:129 | `task_slot_count` built the full `TaskVisualState` list (id/app-id/icon clones plus app lookup) to read its length | count-only listing helper, one owner of the listing rule | low
3. panel-geometry-slot-count | crates/flamewm-shell/src/async_projection/panel.rs:123 | the geometry pass built every visual state only to split slots by count | count-only helper | low
4. start-filter-count-no-collect | crates/flamewm-shell-core/src/start_menu.rs:402 | `start_program_row_count` collected a `Vec<&DesktopApplication>` per pointer motion | `filtered_count` counts matches without collecting (cf. .vendor/cosmic-epoch/cosmic-app-list) | low
5. start-row-nth-early-exit | crates/flamewm-shell-core/src/start_menu.rs:415 | slot lookups collected the whole result list, then took one row | `filtered_nth` stops at the requested match | low
6. all-programs-bucket-one-pass | crates/flamewm-shell/src/projection/start.rs:368 | the heading count ran one minimum scan over all apps per heading | one `[bool; 27]` pass over the sorted order | low
7. all-programs-row-at-one-pass | crates/flamewm-shell/src/projection/start.rs:380 | a row lookup rescanned the sorted order once per heading (quadratic in headings) | per-heading sizes counted once, then one walk | low
8. move-selection-reuse-window | crates/flamewm-shell/src/app/start_view.rs:88 | each keyboard step built the Start row list twice (count, then selectable window) | the window length is the visible count, one build | low
9. launch-row-single-lookup | crates/flamewm-shell/src/app/start_view.rs:332 | launching built the full row list three times (session check, app id, app name) | one `start_program_row_at`, then match it | low
10. task-drag-slot-count-cache | crates/flamewm-shell/src/event_router/taskdrag.rs:70 | every drag motion rebuilt the task states for the slot count | resolve once on the first dragging motion and reuse | low
11. task-drag-click-skips-count | crates/flamewm-shell/src/event_router/taskdrag.rs:90 | every task click release rebuilt the task states although a short press returns `Click` before reading the count | resolve the count only for a real drag (`TaskDrag::is_dragging`) | low
12. popover-per-kind-models | crates/flamewm-shell-core/src/lib.rs:278 | opening one status popup built all three: every AP path/label row plus the media join string | per-model `from_snapshot`; callers build only their own popup (audio/media/network call sites; cf. .vendor/cosmic-epoch/cosmic-applet-audio) | low
13. audio-visible-window-before-map | crates/flamewm-shell/src/taskbar/status/audio.rs:206 | the whole tab list built owned row ids and labels before the four-row window was taken | compute the window from the count, map only those rows | low
14. audio-wheel-direct-target | crates/flamewm-shell/src/taskbar/status/audio.rs:341 | a wheel tick formatted a row id and label, then parsed the id back into the same endpoint target | shared `volume_action` on the resolved endpoint | low
15. start-highlight-delta | crates/flamewm-shell/src/async_projection/start_view.rs:273 | every hover rewrote all eight Start slot backgrounds | clear the previous slot and paint the next only | medium
16. dock-entry-lookup-once | crates/flamewm-shell/src/app/dock.rs:338 | each dock entry scanned the application snapshot and catalog three times per rebuild (name, icon, label) | resolve each entry once and share it | low
17. dock-covered-scan-gated | crates/flamewm-shell/src/app/dock.rs:266 | every dock rebuild scanned all windows for the covered test even with auto-hide or covered mode off | scan only when both flags can use the result | low
18. icon-geometry-slot-windows | crates/flamewm-shell/src/app/icons.rs:191 | `_NET_WM_ICON_GEOMETRY` publishing built full visual states to read only slot windows | windows-only projection from the shared listing rule | low
19. taskbar-metrics-id-buffers | crates/flamewm-shell/src/projection/panel.rs:582 | the metrics pass formatted sixteen fresh slot/icon node ids | two reused string buffers | low
20. surfaces-select-output-noop | crates/flamewm-shell/src/runtime/panels.rs:157 | the surface owner cloned the origin `OutputId` on every routed event even when it was already selected | compare by reference, assign only on change (signature unchanged) | low
