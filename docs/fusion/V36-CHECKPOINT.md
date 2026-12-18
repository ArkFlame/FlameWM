# V36 checkpoint (campaign label, no application version bump)

SOURCE-REVIEWED / UNBUILT / UNTESTED. Source-only phase continues (no builds, tests, app runs, lint/format tools, packaging).

- Start: branch `main`, HEAD `3fbb16add` plus V35 notes, 1300 commits ahead of `origin/main`, nothing pushed. Dirty: only two untracked user files (left alone). Push blocked: `.githooks/pre-push` runs `cargo fmt --all -- --check` and `python3 -I tools/architecture_guard.py`, both forbidden in this phase.
- Handoff: `FLAMEWM_V0.0.36_HANDOFF.md` read once; the 120-item catalog is a discovery queue, not a claim of 120 missing features. Inventory format per item: `F-ID | backend | status | source paths + functions | user entry + consumer | decision | commit or skip reason | deferred runtime scenario`.

## Workers (base 3fbb16add)
| ID | Role | Brief | Paths claimed | Status |
|---|---|---|---|---|
| a6cd5335 | A scout | F001 Wayland idle lock trace | read-only | running |
| ad449f64 | B scout | F002 Settings blocking writes trace | read-only | running |
| aaf33a05 | C scout | F004 watcher overflow + F008 cross-device move | read-only | running |

## Inventory (updated as items are verified)
(empty: first results pending)

## Inventory (batch 1)
F004 | x11 | PARTIAL->landed | wm-x11 window_config.rs `watch_rules` | rules.conf edit -> `reload_rules` | overflow/IGNORED/DELETE_SELF/MOVE_SELF now reload and re-arm the watch (best effort) | this commit | overflow with dir replaced during session
F004 | desktop downloads.rs | MISSING (scout, unverified read) | `downloads.rs:25-29,207,619` no overflow/IGNORED | held: next slice | -
F004 | explorer refresh.rs, desktop main.rs, finder | PRESENT (explorer), PARTIAL (desktop re-add unverified) | - | none | -
F008 | explorer | PARTIAL | `jobs.rs:491 cross_device_move` stages copy, parks original, deletes only after `tree_fingerprint` equal; fingerprint lacks ino/ctime | held: add ctime/ino to fingerprint (small) | needs copy_and_verify read
F001 | wayland | MISSING (setting `lockTimeoutMinutes` exists, X11 `idle.rs` implements it) | wayland has idle-off timer `protocols/idle_notify.rs fire_idle_timer`, `control/mirror.rs:331` sets `idle_off_after`; lock spawn lives in `drm/init.rs:743 dispatch_logind_bus` (state in `LogindWatchShared`) | design: second deadline `idle_lock_after` + queue a `SessionLockEvent::Lock`-equivalent into that path | next, needs read of logind queue push API
F002 | settings | PARTIAL | `app_impl_1.rs:1912-1939` toggles call `apply_setting` sync; `control.rs` DragWriter has no request id/kind | design: separate discrete writer with ids, per-key latest-wins | held
F002 | settings | HELD (design only) | `DragWriter` (`control.rs:131`) can carry a Boolean write and `absorb_drag_reply` (`app_impl_1.rs:614`) resyncs on failure, but it has no fd/wake, so replies may sit unseen until another wake (needs a pipe wake like `WallpaperChooserWake`, `file_chooser.rs:29-37`, plus runtime proof); taskbar/dock guard reads stale cache while a write is pending; `start_voice_setup` must move to the Applied arm | needs a build window and a reactor-loop read | wake path unverified
F001 | wayland | HELD (design complete, not implemented) | no State handle can request a lock: spawn decision is inline in `drm/init.rs:764-797` using `LogindWatchShared` (`:566`) fields. Plan: (1) add `lock_timeout_minutes` accessor in `flamewm-api settings.rs` next to `idle_display_off_minutes` (:233); (2) move `init.rs:767-793` into a `State::request_lock(trigger, now)` with `relaunch_state`/`lock_spawn_pending` as `Rc` fields on State; (3) `State::arm_lock_timer` in `drm/outputs.rs` reset from `on_input_for_power` (:311-324) using `idle_last_input`; (4) `mirror.rs:330-343` twin for the live setting; (5) `LockTrigger::Idle` variant in `session_lock.rs`. Do not gate on idle inhibit (X11 `idle.rs` does not). Reason held: security-critical multi-file move across the DRM init closure with no compiler; needs build window and independent review | runtime: idle lock, activity reset, locker spawn failure, suspend/resume
F008 | explorer | PARTIAL->landed | `jobs.rs tree_fingerprint` now hashes inode and (below the root) ctime, closing the mtime-restored rewrite gap; root ctime excluded because the park rename bumps it | runtime: move across filesystems with concurrent nested rewrite
F004 | desktop downloads | HELD (patch designed) | `downloads.rs read_events:619-655` drops nameless Q_OVERFLOW/IGNORED/DELETE_SELF/MOVE_SELF; plan: sentinel in queue + `stop(); start();` rescan from `tick:414`; needs `is_candidate_name("")` and tick-site read first
F004 | desktop downloads | PARTIAL->landed | `downloads.rs read_events` pushes a nameless sentinel on Q_OVERFLOW/DELETE_SELF/MOVE_SELF; `Organizer::tick` does `stop(); start()` (fresh baseline, watch re-armed; files arriving in the gap are baseline and never moved, safe). IGNORED deliberately excluded: our own unwatch emits it and would loop | runtime: overflow burst, Downloads dir replaced
Workers: switched to OpenCode `open-design/deepseek-v4.1-flash` read-only scouts per user order (runs mxt297h5 downloads done, mxt298dg battery, mxt299za hyper); Claude native subagents stopped.
F084 | shell/integrations | PARTIAL (visual only) | `flamewm-shell taskbar/status/battery.rs` has a critical/`tray-battery-low` state; no notification on crossing anywhere (grep of crates). Battery data: `integrations-linux power_sysfs.rs:140 read_battery`, `power.rs`. | held: needs a threshold latch (15% warn, 20% reset are suggestions only) and a notify sender; pick the owner (integrations power service) and confirm a notify helper before writing | runtime: discharge crossing, charge near threshold, resume, multiple batteries
F009 | wayland | MISSING (confirmed) | `wm-wayland model/shortcuts.rs:parse_chord` has no `hyper` arm, so `Hyper+x` becomes a key named "hyper" and never fires; validator accepts hyper and X11 grabs it | held: honest fix is capability-by-backend in the validator/UI (product call), not a silent drop | runtime: Hyper binding on both backends
F064 | explorer | PRESENT | `app/navigation.rs typeahead` starts from the current selection, matches in place via `view::typeahead_match_entries` / `tab.typeahead_match` (no per-row Vec), resets on `TYPEAHEAD_RESET`; a miss is one allocation-free O(n) scan | none; V35 "scans all rows on a miss" lead closed as non-actionable | -
