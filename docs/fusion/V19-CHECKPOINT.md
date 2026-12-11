# V19 checkpoint (SOURCE-ONLY FUSION, UNBUILT/UNTESTED)

Status: all V19 work is UNBUILT and UNTESTED. No cargo, rustc, make, tests, captures, python or sleep loops have run for V19, including in this pass. Compile, test and capture verification waits for user authorization.

Baseline: 0.2.47 (9c2c37b81). HEAD at this pass: c5d403726. V18 ledger: docs/fusion/V18-CHECKPOINT.md. This ledger is a snapshot; re-read `git status` before acting on it.

Evidence basis (this pass, read-only): `git log --format -12`, `git status --porcelain`, `git diff --numstat`, `rg` over `crates/`, and reads of docs/fusion/V19-*.md. Nothing was compiled or run. Line numbers are from the working tree at this pass and drift.

## 1. Committed V19 slices (last 12 commits, newest first)

Each carries the "UNBUILT, UNTESTED" marker. Treat every commit as unverified.

| commit | slice summary |
|---|---|
| c5d403726 | DRM presentation feedback hold; render-budget target; cursor identity/path/coordinates; pacing snap restricted to resize with scene dirty; late-timer drift fix; desktop-core listing key |
| ea1a79801 | Obscured-window paint gate with uncover repaint; launch bounce settle wake; usage item gating and backoff reset; lock idle leaks; app catalog failed-read cache; sysfs full-battery interval; audio helper emit dedupe; window_fit memo; letterbox buffer reuse; callback primary-output throttle |
| ca69f9c99 | Explorer marquee overlay and flipped-row repaint; tray signal coalescing; single-parse credential state; notification image give-up; audio snapshot dedupe; desktop unchanged-listing skip |
| 17b352234 | MPRIS/bluetooth/power-profile revisions and cached snapshots with skip wiring; panel/window/workspace/clipboard publish gates; xwayland occlusion without per-call allocation; osd child reaping; settings hidden-window deferral; start row hover border |
| 950ba8074 | Toplevel facts borrowed Cow when unchanged; pointer stats only with profiler; single constraint read per pointer report; gamma ramp cache; workspace delta short-circuit; terminal dispatch time budget |
| 6d1b6736b | Cargo.lock duplicate dependency line; settings defers hidden-window control reads until uncover |
| fb322cb42 | Cargo.lock `flamewm-wm` dependency list |
| 4bca3974d | Explorer scanned-listing skip; finder pool reuse and row repaint key; screenshot damage-bounded annotate; usage probe gating; x11 expose/resize single paint; xdnd flush batching; slide orphan prune; start open-category fill suppression; network status dedupe; pidfd waits |
| 9ab452f7c | Explorer cached clock and alloc-free icon kinds; platform revision gate before snapshot clone; timeline deadline; dock layout key; usage equal-state; keysym name cache; unmapped decoration dedupe |
| 46a421147 | Failed-scanout refusals expire; pointer-lock drops queued motion; dock strut refresh skips non-dock; clipboard/desktop/lock/terminal/render-core worker slices |
| c1b225164 | Owed frame callbacks answered before a blocking fence wait (`FLAMEWM_CALLBACK_BEFORE_WAIT=0` disables); V19 hub handoff docs |
| 96f94f636 | XWayland desktop suspended while fully covered by fullscreen (W-OCC); settings font picker synced on Fonts page only; thumb queue lock order |

Older V19 commits outside this window, kept from the previous ledger: 7a97b7789, d5f7dbcb5, 85f4dba84.

## 2. Uncommitted work (UNCOMMITTED, UNBUILT, UNTESTED)

Snapshot: 69 modified tracked files, +3488 / -965 (`git diff --numstat`), plus 4 untracked entries (section 2b).

The previous ledger's list of 52 entries is stale. Files it named (for example `applications/launch_feedback.rs`, `desktop/src/main.rs`, `wm-wayland drm/cursor_plane.rs`, `drm/frame_clock.rs`) no longer show in the diff: they are committed or reverted. Do not reuse that list.

### 2a. Slices (numstat +added/-removed)

| # | Slice | Files (+/-) | Where to look | State |
|---|---|---|---|---|
| 1 | Settings change_generation gate | platform `services/settings.rs` +96/-4, `host.rs` +7; wm-wayland `control/mirror.rs` +41/-27, `control/mod.rs` +6, `control/service.rs` +2, `control/media.rs` +15 | `settings.rs:30,42,93-98` (counter moves only on real mutation); test `:492-548`; `host.rs:531` exposes it | UNCOMMITTED. The name is not referenced under `control/`; the link from the Wayland mirror to the generation is unverified. |
| 2 | Obscured/covered layer callback throttle, commit skip, `cover_flipped` hook, scene.rs cover predicates | wm-wayland `state/mod.rs` +41, `state/redraw.rs` +5, `scene.rs` +7/-1, `handlers.rs` +47/-11, `drm/events.rs` +22/-7, `state/outputs.rs` +9/-3 | `state/mod.rs:895,1254` (`cover_flipped`); `state/redraw.rs:644` (call) | UNCOMMITTED. Partly overlaps committed ea1a79801 (callback throttle); per-hunk split not yet checked. |
| 3 | Tray per-slot paint keys | shell `tray_host.rs` +98/-14, `async_projection/task_slots.rs` +79/-18, `app/tray.rs` +1/-1, `event_router/route.rs` +4/-4 | `tray_host.rs`, `task_slots.rs` | UNCOMMITTED |
| 4 | Panel geometry key | shell `async_projection/panel.rs` +60/-5, `projection/panel.rs` +26/-4, `projection.rs` +1/-1, `app/panels.rs` +3 | `projection/panel.rs` | UNCOMMITTED |
| 5 | Settings sync_nodes section keys | settings `app_impl_2.rs` +243/-191, `app_impl_3.rs` +141/-1, `app_impl_1.rs` +2, `nodes.rs` +14, `lib.rs` +5 | `docs/fusion/V19-settings-sync-keys.md` | UNCOMMITTED. Doc gaps still open: output card/pager/mode generation, `sync_hotkeys` revision, five percent texts in `sync_appearance`. |
| 6 | Theme-picker row cache | settings `theme_picker.rs` +106 | `theme_picker.rs` | UNCOMMITTED |
| 7 | Terminal tab bar and settings body caches; `pane_titles` | terminal `app.rs` +38/-11, `app/tabs.rs` +171/-38, `app/grid.rs` +114/-21, `app/overlay.rs` +9, `app/layout.rs` +2, `app/tests.rs` +4, `settings.rs` +6 | `app.rs:160,164,231-233,381-409` (`pane_titles`, `settings_body`); `tabs.rs:213` (`build_tab_bar`), `:277` (`tab_bar_cached`); `grid.rs:197,203` | UNCOMMITTED |
| 8 | Explorer progress and thumb failure cache | explorer `progress.rs` +67/-4, `thumbs.rs` +67/-15, `thumbs/tests/mod.rs` +25/-3, `thumbs/tests/queue.rs` +17, `workers.rs` +14/-1 | `thumbs.rs` | UNCOMMITTED. In-file tests exist, never run. |
| 9 | Task-manager graph per card | task-manager `app.rs` +98/-65, `graph.rs` +35/-6 | `graph.rs` | UNCOMMITTED |
| 10 | Imageviewer request/pan/fit cache; screenshot buffer release | imageviewer `lib.rs` +37/-12, `decode.rs` +8/-17; screenshot `capture.rs` +11, `main.rs` +5 | `imageviewer/src/lib.rs` | UNCOMMITTED |
| 11 | Finder placeholder timer; query no-op | finder `lib.rs` +55/-10, `state.rs` +5 | `finder/src/lib.rs` | UNCOMMITTED |
| 12 | Archiver/conversion progress and poll backoff | archiver `progress.rs` +11/-1, `sevenz.rs` +30/-8; archiver-app `window.rs` +7; conversion-core `conversion.rs` +10/-1 | `archiver/src/sevenz.rs` | UNCOMMITTED |
| 13 | Locked-pointer report single read | wm-wayland `input/pointer.rs` +18/-7 (locked hover answer kept, `:469-470`), `input/capture.rs` +11/-10 | `input/pointer.rs` | UNCOMMITTED |
| 14 | Region damage scaled path, default OFF | render-x11 `app/damage_plan.rs` +356/-36, `app/render/paint_region.rs` +10/-2 | `damage_plan.rs:368-392`: only exact `FLAMEWM_RENDER_REGION_SCALED=1` opts in, read once at startup; with it unset the planner stays `Full` at scale != 1.0 | UNCOMMITTED, default OFF. `docs/fusion/V19-region-fractional.md`: NOT ENABLED; items 4 (text), 5 (shadow), 6 (image), 9 (GPU) lack device-space proof. In-file tests not trusted yet. |
| 15 | Sysfs and backlight allocations | integrations-linux `power_sysfs.rs` +203/-59, `backlight.rs` +32/-8, `lib.rs` +8 | `power_sysfs.rs` | UNCOMMITTED |
| 16 | Screencast set_mode no-op | screenshot `screencast/stream.rs` +4/-1; wm-wayland `screencopy.rs` +46/-28 | `stream.rs` | UNCOMMITTED |

Also uncommitted, no slice entry yet: integrations-linux `pulse.rs` +724/-277 (largest diff in the tree, not in the slice list above; needs its own review before any commit), shell `app/weather.rs` +5, `weather_host.rs` +108/-24, `assistant` `lib.rs` +15, `osd_host.rs` +8/-4, clipboard `owner.rs` +12/-2, `keeper.rs` +22/-5, desktop `refresh.rs` +5, `widgets/lifecycle.rs` +9, frame-source `book.rs` +26/-24, imageviewer and wm-wayland `drm/input.rs` +2/-2, `handlers.rs`, wm-x11 `runtime/mod.rs` +3/-1.

### 2b. Untracked

- `docs/fusion/V19-hover-restyle.md` and `docs/fusion/V19-settings-sync-keys.md`: new analysis docs. Commit with their slices.
- `scripts/perf/.build/`: build output. Never commit.
- `scripts/scratch-noop`: stray. User decides keep or delete.
- `session-aaa89c87-528a-45d5-82bc-10d21a4d5ca2.md` and `2026-12-07-113358-local-command-caveatthe-command-below-was-run-d.txt` at repo root: session debris. Never commit.

The four V19 analysis docs listed as untracked in the previous ledger (30fps, cursor offset, hub vblank anchor, idle notify) are now committed.

## 3. Root-cause findings (updated)

### 3a. 30 fps (fullscreen XWayland game reports 60 fps, looks 30)

Source: docs/fusion/V19-30fps-analysis.md and V19-hub-gamemode.md.

- Pacing snap restricted to resize with scene dirty: landed per commit subject c5d403726. `state/redraw.rs:448-450` in the previous pass.
- Frame callback throttle: `drm/events.rs` still has +22/-7 uncommitted. Which hunks are committed (ea1a79801 "callback primary-output throttle") is not split out. The smithay path (`.vendor/smithay-master/.../utils.rs:262-266`) is not confirmed against the pinned smithay.
- Vblank anchor: `note_output_flip` is called at `drm/events.rs:256` on every VBlank. The remaining gap is the early return at `drm/events.rs:240-243` when `try_borrow_mut` fails during a paint; it skips the anchor for one vblank. Fix proposed in V19-hub-vblank-anchor.md.
- Pacing hold: `pacing_hold_enabled()` in `drm/sync.rs:374-377`, OFF unless `FLAMEWM_PACING=1`. Needs measurement before enabling.
- H1 counters: no Wait or trailing-drop counter in `ResizePaintGate::note` (`state/resize_pacing.rs:124-137`). Plausible, unmeasured.
- Tearing hints are inert: `protocols/tearing.rs:133-137` returns `FlipMode::Async`; no `PageFlipFlags::ASYNC` caller exists in wm-wayland. A TF2 gap, not a 30 fps cause.
- Scanout veto flapping (`scanout_overlay_veto.rs:190-207`, `drm/mod.rs:3331-3356`): suspected share of CPU, not measured.

Verdict: 30 fps root cause NOT confirmed. Fixes are committed or in the tree with no runtime effect measured.

### 3b. Cursor offset (about 20 px, on-screen cursor vs click/aim)

Source: docs/fusion/V19-cursor-offset-analysis.md, V19-hub-cursor.md. Commit c5d403726 touched cursor identity, path and coordinates, but no runtime check exists. Hypotheses, all unproven:

- H1 (medium): cursor presented one or more vblanks behind pointer. Cursor-only pass skips outputs with a flip in flight (`drm/mod.rs:2784-2793`); plane move fast path is opt-in (`drm/mod.rs:2798-2821`). Error scales with speed.
- H2 (high for multi-output, unproven for single output): cursor and scene use global coordinates and the primary output's scale on every output (`drm/mod.rs:2731-2736`, `render/mod.rs:2012-2017`, `state/outputs.rs:231-233`).
- H3 (medium, Fit/Integer only): pointer capture clamps to the model rect, not the letterboxed client rect (`input/capture.rs:388-396`, `90-100`).
- Snapshot identity uses protocol ID, not committed content (`drm/mod.rs:945-979`); the snapshot advances before the plan is applied (`drm/mod.rs:2794-2830`).

### 3c. Start menu ghost

Source: docs/fusion/V19-start-ghost.md. Cause: the open category rail fill (accent 0x66 fill / 0x99 border) stays lit while an app row holds the highlight. The `project_open_category_fill` landing commit is probably 4bca3974d (subject "start open-category fill suppression"); confirm read-only with `git log -S project_open_category_fill`. Open parts of the fix: remove Start `:hover` rules (`ui/shell/flamewm.css:105,119`); gate rail `selected` on a category-highlight boolean (`projection/start.rs:265-299`); real background clear (`async_projection/start_view.rs:624-684`; `UiDocumentAccess` lacks an opacity-clear op, `flamewm-ui-document/src/template.rs:258-266`). Runtime A/B not run.

### 3d. Idle-notify input coalescing

Source: docs/fusion/V19-idle-notify.md. Status: BLOCKED for a new edit. The existing 50 ms window (`input/activity.rs`, `RELATIVE_NOTE_WINDOW`) already coalesces motion; presses and wake are never delayed. The cap `N = min(250 ms, shortest_timeout / 4)` cannot be proven: smithay does not expose per-notification timeouts. `is_idle` is not `pub` at `third_party/smithay/src/wayland/idle_notify/mod.rs:95`. The build input (path dependency `third_party/smithay`, `Cargo.toml:156`, patch notes in `third_party/smithay/FLAMEWM-PATCH.md`) must be confirmed before any change. The idle doc read crates.io smithay 0.7.0, which may not be the build input.

## 4. Open items (new this pass)

- Command-vector diff on hover (render-x11): V19-hover-restyle.md says "Changes made: none"; the waste sits in render-x11 and render-core, outside that unit. Needs a scoped benchmark (one component, one second of usage) before any change.
- 7z/tar double read: `archiver/src/sevenz.rs` (slice 12). Reported; not re-confirmed in code this pass.
- Notify `listen_for_stop` 1 Hz wake: `rg` finds no `listen_for_stop` under `crates/`. Locate the symbol or drop the item before briefing.
- Shell `mark_signal` revisions: `mark_signal` exists in the shell runtime (tests at `flamewm-shell/src/runtime/tests.rs:174-229`). Whether publishers skip unchanged revisions is open.
- Idle-notify smithay accessor: see 3d.
- Ribbons 30 fps: user decision, not made.
- Settings change_generation to Wayland mirror link: see slice 1.
- `pulse.rs` review: see 2a.

## 5. Open blockers

1. Compile, test and capture verification: deferred until the user authorizes builds. No PASS for any V19 item.
2. Idle-notify cap is unprovable without a smithay accessor or a local patch decision (3d).
3. Capture harness: `scripts/shots/shot.mjs` and `scripts/serve-public.mjs` do not exist in this repo. Capture needs the integrate checkout harness or a port.
4. Composed-present (V19-hub-present.md) blocked on a live-path defect and on ownership of the smithay compositor (`third_party`).
5. Cursor offset: no runtime check; H1-H3 unproven.
6. 30 fps: fixes unmeasured; H1 counters and pacing-hold decision need one fullscreen session.

## 6. Verification plan (when builds are authorized; none run)

1. Compile, one crate at a time with `cargo check -p <crate>` through the agreed gate path: flamewm-platform, flamewm-settings, flamewm-terminal, flamewm-task-manager, flamewm-explorer, flamewm-finder, flamewm-imageviewer, flamewm-screenshot, flamewm-archiver, flamewm-archiver-app, flamewm-conversion-core, flamewm-frame-source, flamewm-shell, flamewm-desktop, flamewm-integrations-linux, flamewm-render-x11, flamewm-wm-wayland, flamewm-wm-x11, flamewm-clipboard, flamewm-assistant, flamewm-tray.
2. Tests: platform `change_generation_moves_only_on_real_mutations`; explorer `thumbs/tests/mod.rs` and `queue.rs`; render-x11 `reactor_presentation_regressions`; terminal `app/tests.rs`; `damage_plan` in-file tests with `FLAMEWM_RENDER_REGION_SCALED` unset and set to `1`.
3. Captures (each READ by eye, with numbers): CS fullscreen cadence from frame callbacks, not the counter; taskbar hover damage (region, not full repaint); cursor offset (log `state.pointer` vs drawn centre at rest and at two speeds, and log output origins); settings page after one setting change (no stale node; the five percent texts); terminal tab bar on tab add and close; Start menu ghost before and after the fix.
4. Perf: scoped tests only, one component, one second of usage, report composition share per the scoped-perf-tests skill.
5. Commit per slice only after the user authorizes commits; tag UNBUILT/UNTESTED until verified; never commit section 2b scratch items.

## 7. Ready briefs (not started)

Each is independent unless noted. A brief that needs a build says so and waits for authorization.

1. `drm/events.rs:240-243`: anchor `note_output_flip` before the early return. Owned: `drm/events.rs`.
2. Wait and trailing-drop counters in `ResizePaintGate::note` (`state/resize_pacing.rs:124-137`), logged via `drm/cadence_diag.rs`.
3. Pacing-hold default (`drm/sync.rs:374-377`) after counters exist.
4. Confirm the callback throttle against pinned smithay `utils.rs:262-266`; log any gap.
5. Wire `PageFlipFlags::ASYNC` from the tearing hint (`protocols/tearing.rs:133-137`) behind a default-off switch. `drm/mod.rs` commit call: hub owner.
6. Measure scanout veto flapping per second (`scanout_overlay_veto.rs:190-207`).
7. Cursor snapshot identity includes render-element and commit state (`drm/mod.rs:945-979`). Hub owner.
8. Advance cursor snapshot only after the plan is applied (`drm/mod.rs:2794-2830`). Hub owner.
9. Cursor position-only move avoids building the element vector (`drm/mod.rs:2798-2815`, `drm/cursor_plane.rs`).
10. Per-output cursor coordinate space (`drm/mod.rs:2731-2736`, `render/mod.rs:2012-2017`, `state/outputs.rs:213-233`). Separate unit.
11. Capture clamp to the fitted client rect for Fit/Integer (`input/capture.rs:388-396`, `90-100`).
12. Frame-only commit cheap path (`handlers.rs:827-835`, `drm/mod.rs:2499`).
13. Scanout hub: plane eligibility and refusal/retry (`drm/failed_scanout.rs`, `drm/outputs.rs:865-914`, `drm/scaling.rs`).
14. Render budget hub wiring (`drm/render_budget.rs`, `drm/frame_timing.rs`).
15. Composed-present clip failure (`third_party/smithay/src/backend/drm/compositor/mod.rs:2281-2308`). Source-only brief for the compositor owner.
16. Idle-notify: decide the smithay build input; add a local `is_idle` or timeout accessor only if approved, logged in `FLAMEWM-PATCH.md`. Owned: `third_party/smithay/src/wayland/idle_notify/mod.rs`, `input/activity.rs`.
17. Start ghost: remove Start `:hover` rules (`ui/shell/flamewm.css:105,119`); gate rail `selected` (`projection/start.rs:265-299`); real background clear (`async_projection/start_view.rs:624-684`); opacity-clear op (`flamewm-ui-document/src/template.rs:258-266`).
18. Start ghost: confirm the landing commit of `project_open_category_fill` (read-only, `git log -S`).
19. Tray-button hover damage uses a static position. Owned: `crates/flamewm-tray/src/watcher.rs` (locate the hover path first).
20. `render/mod.rs` per-frame clones at lines 2799, 2808, 2866. Owned: `wm-wayland/src/render/mod.rs`.
21. Cosmetic: misattached doc comment at `drm/events.rs:554-556`.
22. Capture harness: locate or port `scripts/shots/shot.mjs` and `scripts/serve-public.mjs`.
23. Hover command-vector diff in render-x11, with a scoped benchmark first (section 4).
24. 7z/tar double read in `archiver/src/sevenz.rs` (section 4).
25. Shell `mark_signal` revision skip for unchanged publishers (section 4).
26. Review `pulse.rs` (+724/-277) before any commit.
27. Repo hygiene: `scripts/scratch-noop`, root session files, `scripts/perf/.build/`. User decision; no agent edit.
28. Commit the two untracked V19 docs and the slices after the user authorizes commits.

## 8. Notes

- The previous uncommitted list is stale (section 2 intro). Re-derive from `git status --porcelain` before any commit.
- Carried corrections: the "no caller of `note_output_flip`" claim (30fps doc) is false; `pacing_hold_enabled` lives in `drm/sync.rs`; the cursor and idle docs may have read a smithay source that is not the build input.
- Tests in slices 7, 8 and 14 were written in earlier sessions and have never run. No new tests were written in this pass.
- Carried from the previous ledger, not re-verified: `drm/events.rs:554-556` doc comment (item 21).

## 9. Segment 3 slices (UNBUILT, UNTESTED)

Source: `git log` and `git status` at this pass, plus the user's slice list. Mechanisms are summaries, not line-verified. Every slice is UNBUILT and UNTESTED. "Review" means no independent review is recorded; the author's own read is the only check so far.

| slice | files | mechanism | risk | review |
|---|---|---|---|---|
| Pulse incremental enumeration (committed 1e6d244a2) | integrations-linux `pulse.rs` | Per-object incremental enumeration, 20 ms coalesce, epoch guard, emit dedupe. | Missed removal if the epoch guard is wrong; up to 20 ms added latency. | Open. Section 2a asks for a separate `pulse.rs` review (+724/-277). |
| Shortcuts diff-grab commit | x11-desktop `shortcuts.rs` | Commits the diff-grab shortcut path. | Shortcut routing regression if the grab is not released. | Not reviewed. |
| Clipboard keeper own-window adoption | clipboard `keeper.rs`, `owner.rs` | Keeper adopts selection ownership for its own window. | Ownership loop or lost selection on owner change. | Not reviewed. |
| Occlusion thread_local scratch | wm-wayland `model/occlusion.rs` | `occluded_into` / `with_occluded` reuse a thread_local buffer instead of allocating. | Reentrant borrow panic if a call nests. | Not reviewed. |
| X11 brightness 1 s gate, `brightness_due_in` wake | integrations-linux power/backlight files (exact file not confirmed in this pass) | Brightness reads at most once per second; a wake fires when the next read is due. | Stale brightness up to 1 s; a missed wake leaves the value stale. | Not reviewed. |
| Notify wake via bus method call, NotificationClosed dismissal | screenshot `notify.rs` (owner to confirm) | Wakes via a bus method call; handles NotificationClosed dismissal. | Dismissed notifications not cleared if the signal is missed. | Not reviewed. |
| Render-x11 scroll buffer recycle; region/tile strip `_into` scratch | render-x11 `app/scroll.rs`, `app/render.rs`, `app/render/paint_region.rs`, `app/damage_plan.rs` | Recycles the scroll buffer; region and tile strips fill caller scratch via `_into`. | Stale pixels if a recycled buffer is not cleared to the new size. | Not reviewed. |
| Tar writer scratch + Prefetch | archiver `writer.rs` | Reuses writer scratch; prefetches the next entry. | Prefetch read past a corrupt entry; scratch aliasing. | Not reviewed. |
| Downloads settle `noted` gating; vanished-name ignore fix | desktop `downloads.rs` | Gates on a `noted` flag after the settle period; ignores names that vanish. | A download shown too early or never shown. | Not reviewed. |
| Network/power revision gating (snapshot_cache, PublishedIntegrationRevisions, panels_revision work-area gate) | integrations-linux `network_manager/actions.rs`, `network_manager/mod.rs`, `network_slot.rs`, `power.rs`, `power_sysfs.rs`; `panels_revision` location not in this pass's status list | Publishes only when the revision changes; work-area recompute gated on `panels_revision`. | A skipped publish when the revision is not bumped on a real change. | Not reviewed. |
| dbus signature Cow / from_slice | control-dbus `lib.rs` | Borrows signatures as Cow; parses with `from_slice`. | Borrowed data outliving its source. | Not reviewed. |
| Snapshot signal content dedupe (PublishedState; NameOwnerChanged reset) | integrations-linux or shell `runtime/state.rs` (owner to confirm) | Suppresses a signal whose content equals the last published state; a NameOwnerChanged resets the state. | A suppressed change after a service restart if the reset is missed. | Not reviewed. |
| Scanout: software-cursor eligibility (`no_software_cursor`, hidden-pointer exempt) | wm-wayland `drm/mod.rs`, `drm/events.rs` | A hidden pointer is exempt from the software-cursor eligibility check. | Cursor drawn or missing on a plane that cannot take it. | Not reviewed. |
| Scanout: opaque_region ARGB opaque candidate | wm-wayland `drm/mod.rs`, `render/mod.rs` | An ARGB surface with an opaque region is a scanout candidate. | Alpha artifacts if the opaque region is wrong. | Not reviewed. |
| Scanout: REJECTION_REASONS 20 slots | wm-wayland `drm/mod.rs` | Expands the rejection reason table to 20 slots. | Index overflow if a reason is added past 20. | Not reviewed. |
| Scanout: scanout_hold reset on plane_not_assigned | wm-wayland `drm/mod.rs` | Clears `scanout_hold` when the plane is not assigned. | Hold cleared too early and scanout flaps. | Not reviewed. |
| Applications catalog `from_dirs_shared`, borrowing `desktop_entry_group`, env-keyed view cache | applications `app_catalog.rs`, `desktop_entry.rs` | Shares directory scans; borrows the entry group; caches the view keyed on the environment. | Stale view when the environment changes but the key does not. | Not reviewed. |
| icon_service `drop_unresolved` on theme install | integrations-linux `icon_service.rs`, `icon_service/cache.rs` | Drops unresolved cache entries when a theme is installed. | Extra lookups after install only. | Not reviewed. |
| Switcher `AppliedSwitcher::record`, highlight-only repaint; Arc rgba change (in flight) | shell `switcher.rs` | Records the applied switcher state; repaints only the highlight. Arc rgba change still in flight. | Highlight drawn without the rest of the list if the record is stale. | Not reviewed; in flight. |
| Terminal BATCH_BYTES 8 KiB | terminal `session.rs`, `wake.rs` | Caps batched output at 8 KiB per wake. | Latency under heavy output; throughput change unmeasured. | Not reviewed. |
| Desktop widgets: resume `media_dirty` clear; `sync_custom_card` | desktop `widgets/lifecycle.rs`, `widgets/render.rs` | Clears `media_dirty` on resume; syncs the custom card. | Media card stale after resume if the clear runs too early. | Not reviewed. |
| Desktop main.rs marquee widget-poll spin fix (in flight) | desktop `main.rs` (not in the visible status list) | Stops a marquee widget poll from spinning. | Still in flight; no effect verified. | Not reviewed; in flight. |
| Screencopy ShmSlot reuse keyed on frame Ready/Failed and announced format | wm-wayland `screencopy.rs` | Reuses a ShmSlot only after its frame is Ready or Failed and the format matches the announced one. | Reuse of a slot still in use if the state is wrong. | Not reviewed. |
| Screenshot recording zero-fill removal | screenshot `wayland.rs` | Removes the zero-fill of the recording buffer. | Stale or uninitialised frame content if the writer does not overwrite the full buffer. | Not reviewed. |

## 10. Open / next

- Runtime verification of 30 fps and the roughly 20 px cursor offset. Needs builds and an authorized capture; neither has run.
- Hover restyle scope audit (`docs/fusion/V19-hover-restyle.md`).
- Start menu ghost (section 3c).
- wm-x11 switcher: damage watches kept alive while the switcher is closed.
- `region_covers`: compare surface size, not only position.
- `settings_dict`: shared dict path landed (section 12, slice 10) but gives no production win; needs the WireValue::Dict Arc change below.
- WireValue::Dict Arc change across `wire.rs`, `decode.rs`, `call.rs` and control-dbus. Not started.
- Explorer motion coalescing depends on the ui-x11 motion batch hook (section 12). Not started.
- Quick-control drag trailing value has no timer: the last drag value can wait for the next event.
- WindowsSnapshot consumers: list and check each one.

## 11. Segment 4 slices (UNBUILT, UNTESTED)

Source: commit messages (`18142e348`, `568889b6c`, `3fbf28c53`), the uncommitted status list, and the user's slice list for this pass. File lists are the owner's stated files where given; they are not line-verified here. Every slice is UNBUILT and UNTESTED. "Review" means no independent review is recorded.

| slice | files | mechanism | risk | review |
|---|---|---|---|---|
| Icon service epoch refusal (committed 18142e348) | integrations-linux `icon_service.rs`, `icon_service/cache.rs` | Refuses unresolved results whose epoch is stale; drops unresolved results on theme install. | A valid unresolved result refused by a wrong epoch costs only extra lookups. | Not reviewed. |
| Hover relayout + `hover_moves_layout` get() guard (committed 568889b6c) | desktop/shell hover path (exact files per commit 568889b6c, not listed in this pass) | Relayouts on a layout-moving `:hover`; the get() guard limits when that runs. | Hover jitter or relayout thrash if the guard misses a case. | Not reviewed. |
| Pointer-busy 100 ms background floor (committed 568889b6c) | background service scheduling (files per 568889b6c, not listed in this pass) | Background work runs at most every 100 ms while the pointer is busy. | Up to 100 ms added latency for background updates while the pointer is busy. | Not reviewed. |
| Lock displays bootstrap, newest-generation ordering (committed 568889b6c) | lock display bootstrap (files per 568889b6c, not listed in this pass) | Bootstraps lock displays and orders them by newest generation. The generation floor was removed after review. | An older generation accepted if ordering is wrong; the floor removal is the reviewed change. | Reviewed; generation floor removed after review. |
| `.desktop` BOM strip + PATH index TTL (committed 568889b6c) | desktop entry parsing and PATH index (files per 568889b6c, not listed in this pass) | Strips a UTF-8 BOM from `.desktop` files; caches the PATH index with a TTL. | A newly installed binary missing from the PATH index until the TTL expires. | Not reviewed. |
| Shared `Arc<Vec<u8>>` thumbnails + `WireValue::Bytes` Arc (committed 3fbf28c53) | shell switcher thumbnails, wire value type (files per 3fbf28c53) | Thumbnail bytes are shared end to end via `Arc`, avoiding copies. | A stale thumbnail if the cache key does not change with the content. | Not reviewed. |
| Launch feedback: cached X session + mime failure cache (committed 3fbf28c53) | launch feedback path (files per 3fbf28c53) | Reuses the X session; caches mime lookup failures. | A cached mime failure suppresses retries after the fault is fixed until the cache resets. | Not reviewed. |
| Explorer status-count gate (committed 3fbf28c53) | explorer status bar (files per 3fbf28c53) | Gates the status-count update on a changed count. | Status count stale if a change does not alter the count gate input. | Not reviewed. |
| Start reopen scroll/selection reset before projection (committed 3fbf28c53) | Start menu (files per 3fbf28c53) | Resets scroll and selection on reopen, before the projection is built. | Projection built from stale selection if the order is wrong. | Not reviewed. |
| Widgets split-borrow `CardCaches` + `NodeId` (uncommitted) | desktop `widgets/render.rs`, `widgets/sync.rs` | Splits the borrow of card caches; keys cache entries by `NodeId`. | Stale card after a node is reused under the same id. | Not reviewed. |
| Platform settings `snapshot_cache` (uncommitted) | platform `services/settings.rs` | Caches the settings snapshot. | Stale settings if invalidation is missed. | Not reviewed. |
| Assistant `StreamLayout` height cache (uncommitted) | assistant `model.rs` | Caches the streamed layout height. | Wrong height after streamed content changes without an invalidation. | Not reviewed. |
| Terminal `FIND_LABEL` + generation-keyed `FIND_HIGHLIGHT` cache (uncommitted) | terminal `screen.rs`, `app/overlay.rs` | Caches the find label; keys highlight cache on a generation counter. | Stale highlight if the generation is not bumped on change. | Not reviewed. |
| Explorer debug env `OnceLock` (uncommitted) | explorer `app/input.rs` | Reads the debug env var once. | Debug setting ignored if changed after first read. Debug path only. | Not reviewed. |
| Surface controller reopen-mid-slide repaint (uncommitted) | render-x11 `surface_controller.rs`, `surface_controller/slide.rs` | Repaints when a surface is reopened mid-slide. | Missed or extra repaint during the slide. | Not reviewed. |
| Screencopy `live_copies` early skip (uncommitted) | wm-wayland `screencopy.rs` | Skips work early when there are no live copies. | A needed copy skipped if `live_copies` is wrong. | Not reviewed. |
| DRM hysteresis `held_frames` fix (uncommitted) | wm-wayland DRM hysteresis (`held_frames`; exact file not confirmed in this pass) | Corrects how held frames count toward scanout hysteresis. | Scanout flapping if the count is still wrong. | Not reviewed. |
| `events.rs` frame-callback throttle (uncommitted) | wm-wayland `drm/events.rs` | Throttles frame callbacks. | Callback starvation on an idle output; see open items. | Not reviewed. |

Open items carried into this segment:

- Covered-layer and toplevel callback starvation on an idle output needs a re-arm timer in `drm/mod.rs`. Smithay's `last` only moves on send, so the throttle alone cannot re-arm.
- Cursor offset candidate: hardware plane `output_local_origin` versus the software path scale. Needs the user's answer on single versus multi output, and hardware versus software cursor.
- Tray hover Full-plan reason needs a live run with `FLAMEWM_DEBUG_PLAN=1`. NodeBackdrop is suspected but not confirmed.
- x11 switcher damage keepalive design is in `docs/fusion/V19-x11-switcher-damage.md`.
- `encode.rs` `settings_dict` double clone remains.
- Explorer rubber-band per-frame coalescing needs a controller change.

## 12. Segment 5 slices (UNBUILT, UNTESTED)

Source: `git log abfa81f2c..HEAD` (only 3a660eb30 is newer), `git status` at this pass, and the user's slice list. Mechanisms are summaries from the slice names, not line-verified; file lists marked "not in status list" are unconfirmed. Every slice is UNBUILT and UNTESTED. No compile review has been reported by any slice owner, so every row reads "Not reviewed".

| slice | files | mechanism | risk | review |
|---|---|---|---|---|
| Shell tray key, weather_feed retry, game-mode deadline gating (uncommitted) | shell `async_projection/task_slots.rs`, `projection/weather.rs`, `app/timers.rs`, `app/usage.rs` (inferred from status list) | Keys tray slots; retries the weather feed on failure; gates deadline work while game mode is active. | Stale tray slot if the key misses a change; weather retry too frequent if backoff is wrong; deadline work skipped while game mode holds. | Not reviewed. |
| Quick-controls audio drag 30 ms gate (uncommitted) | shell `quick_controls/host/tick.rs`, `helper_events.rs`, `consts.rs`, `snapshot.rs` | Limits audio drag updates to one per 30 ms. | Final drag value can wait for the next event: no trailing timer (section 10). | Not reviewed. |
| Clipboard row buffers (uncommitted) | shell `clipboard_list.rs` | Reuses row buffers instead of rebuilding them per update. | Stale row text if a reused buffer is not fully rewritten. | Not reviewed. |
| Task-manager folded query (uncommitted) | task-manager `app.rs` | Folds the query into one pass per update. | Stale filter if the fold does not see the latest query. | Not reviewed. |
| Terminal `focus_lost` bool (uncommitted) | terminal `app/keyboard.rs`, `main.rs` | Stores focus loss as a bool instead of re-deriving it. | Keys sent or dropped around a focus change if the bool is not set on every focus event. | Not reviewed. |
| Explorer `band_update` early return (uncommitted) | explorer `lib.rs` | Returns early from band update when the band is unchanged. | Missed repaint if the unchanged check ignores a size change. | Not reviewed. |
| Widgets split borrows (committed 3a660eb30) | desktop `widgets/render.rs`, `widgets/sync.rs` | Splits the card cache borrow so card sync does not hold one borrow over all cards. | Stale card after a node is reused under the same id (see segment 4). | Not reviewed. |
| Terminal screen generation caches (committed 3a660eb30) | terminal `screen.rs`, `app/overlay.rs` | A generation counter keys the find and screen caches. | Stale cache if a mutation does not bump the generation. | Not reviewed. |
| Screencopy live-copy veto (committed 3a660eb30) | wm-wayland `screencopy.rs` | Skips live-copy work when `live_copies` is empty. | A needed copy skipped if `live_copies` is wrong. | Not reviewed. |
| `settings_dict_shared` (uncommitted) | control-wire `encode.rs` | Shares the settings dict through the encode path. | No production win: the clone remains until `WireValue::Dict` is an Arc (section 10). | Not reviewed. |
| Cursor offset audit (untracked doc) | `docs/fusion/V19-cursor-offset.md` | Audit only: reads the cursor path, finds no defect; plane move is opt-in. | No runtime check; the roughly 20 px offset is unproven (section 5, item 5). | Not reviewed (author audit doc). |
| Covered-callback re-arm (in progress) | wm-wayland `drm/events.rs`, `drm/mod.rs` | Adds a re-arm timer so throttled callbacks to covered layers still fire on an idle output. | Callback starvation if the timer is missing; extra wakes if it is too frequent. | Not reviewed; in progress. |
| Switcher damage keepalive (in progress) | wm-x11 `wm/switcher.rs`, `switcher_thumb_provider.rs`, `switcher_thumb_x11.rs` | Keeps damage watches alive while the switcher is closed (design: `docs/fusion/V19-x11-switcher-damage.md`). | Leaked watches, or stale thumbnails on reopen. | Not reviewed; in progress. |
| Notification host audit (in progress) | file not in status list | Audit of the notification host path. | Outcome unknown until the audit lands. | Not reviewed; in progress. |
| Terminal resize coalescing (in progress) | terminal, file not in status list | Coalesces resize events so only the last size is applied. | Final size lost or late if the last event is not applied. | Not reviewed; in progress. |
| ui-x11 motion batch hook (in progress) | ui-x11 crate, file not in status list | Batches pointer motion before dispatch. Explorer motion coalescing depends on it. | Lost or delayed hover if the batch is not flushed. | Not reviewed; in progress. |
| `image_rgba8_shared` Arc (in progress) | imageviewer decode path, file not in status list | Shares RGBA8 image buffers via Arc. | Stale image if the cache key ignores content. | Not reviewed; in progress. |

## 13. Format v11 golden re-baseline (HEAD 8a1945e62, UNBUILT, UNTESTED)

The pointer-events commit bumps `FORMAT_VERSION` 10 -> 11. Every encoded style record gains one tag byte, and the header version field changes, so both golden pins in `crates/flamewm-render-compiler/src/utilities.rs` are stale. They cannot be recomputed without running the compiler, and the test must keep pinning the bytes, so they stay hardcoded. Re-baseline both with a real run of the two tests:

| test (utilities.rs) | pin to replace | line |
|---|---|---|
| `dock_document_is_unchanged_by_utility_migration` | `(284_403, 0x4cf6_ac35_c345_378b)` | ~700 |
| `settings_hotkeys_document_is_unchanged_by_utility_migration` | `(905_530, 0x3441_4cba_5527_2490)` | ~740 |

Expected direction: length grows by one byte per encoded style (node, hover, active, focus), so both lengths rise. The FNV-1a value changes for certain because of the length and the version header. Record the new values in the test's comment block and confirm the page markup is otherwise unchanged (no markup change in this commit).

Codec tests fixed in the same review: `unknown_version_is_rejected_explicitly` now uses `FORMAT_VERSION + 1` (it used literal 11, which is now a valid version). Added `v11_roundtrip_preserves_pointer_events_none` and `v10_document_decodes_with_pointer_events_auto`.

## 13/14 Segment 6 slices (UNBUILT, UNTESTED)

Source-only summary of the 16 commits from `6ea49ec2f^..HEAD` (HEAD `c2e53eff6`), taken from `git log --stat`. The range includes the base commit `6ea49ec2f`, which the request named. No cargo, tests or captures were run for this segment. Every item is UNBUILT and UNTESTED. "Verify" lines describe the check to run once builds are authorized.

- `c2e53eff6` lock Ribbons shared-Arc handoff (9 files, +215/-7). Ribbons frames reach the lock document by shared `Arc` instead of a per-frame copy and content compare (`fresh_shared` in render-core `model/document.rs`). Risk: a stale frame if the shared `Arc` is not replaced on change; `settings/nodes.rs` also changed. Verify: `cargo test` for flamewm-render-core and flamewm-lock, then a lock preview capture showing Ribbons updating.
- `7cb0cfced` pacing regression appendix (docs only, +317 in `V19-pacing-regression-hunt.md`). Records the redraw gate trace at HEAD vs v0.2.47. Risk: the trace is read from logs, not re-run here. Verify: the E1/E2/E4 captures listed in that doc with `FLAMEWM_CADENCE_DIAG=1`.
- `3491cc17f` Wayland battery netlink fallback (`control/mod.rs`, +13/-5). Netlink registration failure no longer aborts install; the poll timer takes over. Risk: the fallback reintroduces periodic wakeups. Verify: force the netlink failure and confirm install succeeds and the poll timer fires.
- `b4c28dc0b` shell Bluetooth deadline expiry on tick (`app/timers.rs`, +13). Expired prompt deadlines are cleared on tick so a stale deadline cannot spin the reactor. Risk: a prompt expires early if the tick clock is off. Verify: a stale-prompt run with a scoped perf test for reactor CPU share.
- `802b5b51e` terminal read loop poll_budget wake race (`flamewm-terminal/src/session.rs`, +13/-3). The read loop no longer blocks without a deadline when a wake is owed after the frame boundary. Risk: a zero deadline could busy-loop. Verify: terminal output under load, with a scoped perf test for loop share.
- `cd65ba128` explorer drops thumbnail results that arrive after the covered-cache drop (`thumbs.rs` +12, `app/input.rs` +7). Prevents a late result from repopulating the cache. Risk: extra thumbnail regeneration after uncover. Verify: `thumbs/tests` plus a cover/uncover run that counts queued thumbnails.
- `a0f39c1d2` X11 lock parks Ribbons only when every lock window is obscured (per-window state; `run.rs`, `run/idle.rs` +38, `run/tick.rs`). Replaces the single-slot visibility from `39ff7b670`. Risk: a window on a second monitor that stays visible keeps Ribbons running. Verify: two-output X11 lock, obscure one window, read the Ribbons tick counter.
- `511eee27f` Wayland battery poll timer only when the uevent source is unavailable (`control/mod.rs`, +65/-29). The poll timer honours its cadence and is used only as a fallback. Risk: missed battery updates on a host where uevent exists but stays silent. Verify: trigger a udev change event and confirm the battery value updates.
- `88c632869` desktop game-mode stale wake slots and cached icon failures (`flamewm-desktop` `main.rs`, `projection.rs`, +21/-7). Stale wake slots stop spinning in game mode, and cached icon failures are not re-decoded. Risk: a failed icon is not retried until the cache is cleared. Verify: a game-mode run that counts wake slots and icon decode attempts.
- `b97daaf3a` screencast Backend stores output refresh and paces new streams from it (`screenshot/screencast.rs`, +24/-7; `stream.rs`). Risk: no refresh feed is wired yet, so the default applies. Verify: unit test of the pacing value; once a feed exists, compare stream frame interval with output refresh.
- `32cbfe21e` explorer relists deferred directory changes when the blocker clears (`app/lifecycle.rs` +14, `main.rs` +4). Risk: relist churn under frequent changes. Verify: change a directory while covered, uncover, and confirm the listing updates once.
- `7ab1f939f` lock Ribbons ping-pong frame pool (`ribbons.rs`, +79/-26). Two frame buffers alternate with a shared handoff. Risk: a buffer reused while a caller still holds its `Arc`. No per-frame copy until callers migrate. Verify: lock frame capture checked for ghosting or tearing.
- `39ff7b670` X11 lock stops Ribbons while obscured and clears the stale latch on output rebuild (`run.rs`, `run/idle.rs`, `run/tick.rs`, +47/-3). Superseded for per-window visibility by `a0f39c1d2`. Verify: X11 lock on two monitors.
- `b8876318d` screencast `apply_negotiated_format` wrapper and millihz converter (`Cargo.lock` +1, `screenshot/Cargo.toml` +1, `stream.rs` +28). Adds a new dependency edge for flamewm-screenshot. Risk: the `Cargo.lock` line needs confirming against the real build. Refresh feed not wired. Verify: `cargo test` for the millihz converter, and a `Cargo.lock` diff that shows only the new edge.
- `5f70b1856` control bus drops a repeated `ShortcutsChanged` with an unchanged revision (`flamewm-control-dbus/src/lib.rs`, +6/-2). Risk: a subscriber that missed the first signal does not get a repeat. Verify: change shortcuts without a revision change and count bus signals.
- `627012c6e` `FLAMEWM_DEBUG_CURSOR=1` rate-limited cursor, plane and hit-test logging (`cursor.rs` +74, `drm/cursor_plane.rs`, `input/pointer.rs` +23, `docs/fusion/V19-cursor-offset.md` +55). Default off. Risk: log volume if the rate limit is wrong. Verify: run with the flag and count rate-limited lines on stderr.
- `6ea49ec2f` explorer stops thumbnail queueing and reprojection while covered (`projection.rs`, `main.rs` +4, `thumbs.rs` +20/-6, `thumbs/tests/mod.rs` +3). Risk: thumbnails look stale on uncover until the next relist. Verify: `thumbs/tests`, plus a cover/uncover run that counts queue and reprojection events.

### Open items / next

- Uncommitted at the time of this entry (`git status --short`): 20 modified `.rs` files. They are `flamewm-lock` `run.rs` and `x11.rs`, `render-x11` `surface_controller/window_state.rs`, `shell` `async_projection/icon_binding.rs`, `event_router/route.rs`, `popup_controller.rs`, `quick_controls/popup.rs`, `runtime.rs`, `runtime/{card_surface,clipboard_surface,launcher_surface,lifecycle,start_status}.rs`, `tray_host.rs`, `ui-x11` `surface_runtime.rs`, `wm-wayland` `drm/failed_scanout.rs`, `drm/mod.rs`, `screencopy.rs`, `state/frame_pacing.rs`, and `x11-desktop` `shortcuts.rs`. None is reviewed or built in this segment.
- Untracked: `docs/fusion/V19-gaming-frame-audit.md` (this doc is not committed), `scripts/perf/.build/`, `scripts/scratch-noop`, and two root-level session files (`2026-12-07-113358-local-command-caveat...txt`, `session-aaa89c87-....md`). The session files should not be committed.
- Unapplied gaming diffs (from `V19-gaming-frame-audit.md`): D1 (ARGB scanout widening revert), D2a/D2b (resize snap and `take_due`), and D4 (retry reserve cap) were skipped. They are A/B experiments that need the E1/E2/E4 captures first. Gaming diff 2 (cadence counters) and diff 4 (presentation-feedback helper) are not applied. Gaming diff 3 (covered-streak walk skip) is outside the `drm/events.rs` owner's scope.
- Wait-for-damage in screencopy: `copy_with_damage` is only referenced in doc comments in `flamewm-wm-wayland/src/screencopy.rs` (lines 50 and 313). The damage hook that `serve` needs before `ready` is not wired.
- Stale golden digests: section 13 above. The two pins in `flamewm-render-compiler/src/utilities.rs` (`dock_document_is_unchanged_by_utility_migration`, `settings_hotkeys_document_is_unchanged_by_utility_migration`) are stale after the FORMAT_VERSION 10 to 11 bump. They are not recomputed.
- DPMS lock gap: `docs/fusion/gaps-x11-wms.md` (lines 16 and 26) records that the repo uses only the x11rb screensaver query (`idle.rs:80`). The planned fix is to enable the `dpms` feature and gate `idle.rs` on `DPMSInfo`. Not started.
- Screencast refresh feed: `b97daaf3a` and `b8876318d` both state the refresh feed is not wired. The default pacing value is in use.
- Popover `hide_now`: `hide_now` exists in `flamewm-render-x11/src/surface_controller/window_state.rs:92` and `flamewm-ui-x11/src/surface_runtime.rs:247`. The shell popover path is noted at `flamewm-shell/src/runtime/start_status.rs:30-32`. I did not confirm a defect in the popover path. Recorded as an open item only.
- Runtime verification plan (not run). Env flags confirmed present in source: `FLAMEWM_CADENCE_DIAG=1` (`drm/cadence_diag.rs`, `drm/mod.rs`), `FLAMEWM_FLIP_TRACE=1` (`drm/events.rs`, `drm/frame_timing.rs`), `FLAMEWM_DEBUG_CURSOR=1` (`cursor.rs`), `FLAMEWM_PARANOID_DAMAGE=1` (`flamewm-render-x11/src/app/paranoid_damage.rs`, `app/render.rs`). Run each once when builds are authorized, with the same clip and duration per run, and read the output before reporting any result.

Status: docs only. Nothing above is tested.

### Screencast refresh feed (UNBUILT, UNTESTED, source only)
- Mechanism: the portal (`n --portal`) reads the output refresh on each ScreenCast `Start`. Wayland: `wl_output.mode` with the `current` flag (`refresh` in mHz) through `wayland::output_refresh_millihz`. X11 (no `WAYLAND_DISPLAY`/`WAYLAND_SOCKET`): RandR dot clock over total pixels through `capture::output_refresh_millihz`. Converted by `refresh_hz_from_millihz` and stored with `Backend::set_output_refresh_hz`. `start_session` paces at `min(60, refresh)`; unknown (0) paces at 60.
- Removed: `Backend::apply_negotiated_format` (no caller, and no Format pod source exists in this crate; `StreamBackend` has no negotiated-format hook). `set_consumer_framerate` stays as the consumer entry point.
- Producer gap: the consumer's requested fps is still never supplied. Production uses `StreamTable` with `NoConnection`, so no real stream opens and `consumer_fps(requested, _)` only ever sees 0. A real PipeWire `StreamBackend` needs a `param_changed` hook that feeds the Format pod to `negotiated_fps`, then `set_consumer_framerate`.
- Dependency edge: `flamewm-screenshot` no longer uses `flamewm-pipewire` (only `stream.rs` did, and that use is removed). Dropping the `Cargo.toml` line from `b8876318d` is outside the screenshot `src` paths and is left for the owner of `crates/flamewm-screenshot/Cargo.toml`.
- Risk: no compile or test run was done (source-only). Wayland mode dispatch and RandR field names need a `cargo test -p flamewm-screenshot` once builds are authorized.

## 15 Segment 7 ledger (UNBUILT, UNTESTED)

Source-only ledger of the 35 commits in `f092f3ca9..HEAD` (the range after the `docs(v19): checkpoint segment 6 ledger` commit), from `git log --format='%h %s'`. Hashes and subjects are copied from git. No cargo, tests, captures or git writes were run for this segment. Every item is UNBUILT and UNTESTED.

- `8fa4178f6` docs(v19): cursor offset arithmetic audit against v0.2.47 (cause needs a live capture) - UNBUILT, UNTESTED
- `b0d01254c` docs(v19): shell idle wake audit (usage projection error spin noted) - UNBUILT, UNTESTED
- `c8f281342` perf(v19): desktop icon apply reads the model kind per ready slot instead of building a Vec per batch; docs: desktop idle audit (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `66be9866e` perf(v19): render-x11 resize swap reads root geometry once, wheel payload reuses the action buffer (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `39b20e92c` perf(v19): relative-pointer constraint gate takes one window lookup per report; docs: pointer-motion audit (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `6e189996b` fix(v19): lock enables DPMS before forcing the display on and confirms it, so a refused force-on no longer kills the lock via Xlib's error handler; DPMSInfo BOOL is one byte (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `6386206ca` docs(v19): terminal flood fairness and expose redraw audit - UNBUILT, UNTESTED
- `2dc6eac38` docs(v19): wayland direct-scanout blockers (override-redirect and client_side translucent wrapper) - UNBUILT, UNTESTED
- `d4f989337` perf(v19): close_surface clears grab_pending, dead close_helper param removed, stretched fullscreen render skips two Vec rebuilds (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `bdb79b4a1` perf(v19): shell minute clock is a self-rescheduling one-shot chain that stops while the clock is hidden; docs: lock DPMS and taskbar-hover traces (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `033098c22` perf(v19): screencast refresh probe is bounded (250 ms worker), prefers the primary output CRTC and applies interlace/doublescan (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `8ca69775b` perf(v19): wm-x11 raw record no longer arms a hot-corner sample when fullscreen gates corners and shake is off (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `a14f32e78` perf(v19): uptime card retries unknown uptime at 1 s instead of 1 ms (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `a43e83c34` perf(v19): start selection cursor resets when the app set changes or falls past the visible rows (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `f94cb7f97` perf(v19): wm-x11 deselects raw motion for hot corners while a fullscreen window is active (shake keeps it; UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `83e033829` perf(v19): explorer marquee scans painted slots only when the band's row range changes (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `7fcbc28fc` perf(v19): settings nav rows are a keyed section; sync_page forgets the key so page-only writes cannot leave it stale (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `f1ade75f0` perf(v19): start rail projection after an app-set change re-runs the selection pass so the category fill and a row highlight never show together (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `10b6f97a6` perf(v19): settings probe children poll with 5-50 ms backoff instead of fixed 10-20 ms spin (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `d01aa1231` perf(v19): uptime-only desktop cards wake on the minute/hour the text changes instead of every 4 s (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `7e955f2ae` perf(v19): screencast paces to output refresh, icon index refresh invalidates named icon caches (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `6245f3cfa` perf(v19): display service revision gates the per-turn display snapshot clones in the wm-x11 loop hook (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `e15a5a61b` perf(v19): wm-x11 opt-in FLAMEWM_UNREDIRECT_FULLSCREEN=1 unredirects opaque fullscreen frames, off by default (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `35b6b97a0` docs(v19): wm-x11 deferred chrome trace for fullscreen games - UNBUILT, UNTESTED
- `17182a9f0` perf(v19): explorer pauses folder-size and search walkers while covered past the hidden-cache grace (ScanGate/ScanOwner; UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `6681b851c` perf(v19): terminal skips input-side repaint for mouse reports and no-op clicks; calendar and date-only cards wake at local midnight (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `6cf98b053` diag(v19): late_queue counter in FLAMEWM_CADENCE_DIAG summary (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `1dc103799` fix(v19): PanelService::set_size no-op no longer bumps revision; revision contract tests (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `4e7f44898` docs(v19): frame clock trace, late-queue hypothesis and experiment - UNBUILT, UNTESTED
- `6f87d59da` cleanup(v19): popup close drops dead slide param, hide_now clears grab_pending, close_surface docs, test naming (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `ee9f39e58` perf(v19): tray icon projection skips unchanged named slots and ignores plain hover routing; per-slot record reset on completion (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `e54f9674e` test(v19): fix fresh-shared image tests fixture and Arc import (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `dc44e064f` perf(v19): drm keeps failed-scanout refusals across device reset, records render budget before feedback, skips empty covered-streak walk, screencopy word-wise conversion (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `363b6ff42` perf(v19): desktop downloads stale-generation branch re-arms instead of leaving a past deadline (UNBUILT, UNTESTED) - UNBUILT, UNTESTED
- `4d3a9725f` fix(v19): popovers close through hide/hide_now so backdrop and backbuffer cleanup runs (no ghost; UNBUILT, UNTESTED) - UNBUILT, UNTESTED

### Open items (Segment 7)

- Runtime 30 vs 60 fps experiment (not run). Capture with `FLAMEWM_CADENCE_DIAG=1 FLAMEWM_FLIP_TRACE=1`, then A/B with `FLAMEWM_LEGACY_WAIT_CAP=1`. Use the same clip and duration per run. The `late_queue` counter from `6cf98b053` appears in the cadence summary. Read the output before reporting.
- Cursor offset capture recipe (not run). `docs/fusion/V19-cursor-offset.md` (read only) finds no proven defect for a 20 px single-output offset. Capture once with `FLAMEWM_CURSOR=software FLAMEWM_DEBUG_CURSOR=1` and once with the default, at the same scale, and compare the logged `G` with the observed pixel. Also print `Named.hotspot` and `CursorImageSurfaceData.hotspot`. Candidate causes are a run-time scale other than 1, a hotspot difference, or a click-point mismatch.
- Taskbar hover capture (not run). Capture with `FLAMEWM_DEBUG_PLAN=1` and `FLAMEWM_PARANOID_DAMAGE=1`. The hover trace is in `bdb79b4a1` (docs).
- Wayland scanout wrapper: `docs/fusion/V19-wayland-scanout-blockers.md` exists (from `2dc6eac38`). The override-redirect and client_side translucent wrapper blockers are recorded there. No wrapper is implemented.
- Cursor plane default decision: `docs/fusion/V19-cursor-plane-default.md` is absent. No decision document exists. `FLAMEWM_CURSOR_PLANE_MOVE` stays opt-in (default off) per the cursor offset audit.
- Unredirect opt-in: `e15a5a61b` adds `FLAMEWM_UNREDIRECT_FULLSCREEN=1`, default off. Needs an A/B capture of opaque fullscreen frames before any default change.
- Stale golden digests: the two pins in `flamewm-render-compiler/src/utilities.rs` noted in section 13 are still stale after the FORMAT_VERSION 10 to 11 bump. Not recomputed.
- Gate list to run once builds are authorized (not run): `.agents/runtime/pk-build-scheduler.sh <workdir> fmt --check`, `test --offline`, and `build --offline`, once per crate touched. Crates touched in this segment include flamewm-render-x11, flamewm-wm-wayland, flamewm-x11-desktop, flamewm-desktop, flamewm-shell, flamewm-explorer, flamewm-terminal, flamewm-lock, flamewm-wm-x11, flamewm-screenshot, flamewm-control-dbus, flamewm-render-core and flamewm-ui-x11. Use the crate list from `git show --stat` for each hash to confirm.

Status: docs only. Nothing above is tested.

## 16 Segment 8 ledger (UNBUILT, UNTESTED)

Source-only ledger of the 14 commits in `5c131527e..HEAD`, from `git log --format='%h|%s' 5c131527e..HEAD` (read only). Hashes and subjects are copied from git. No cargo, tests, captures or git writes were run for this segment. Docs-only commits have no code to build, so they are UNBUILT, UNTESTED too.

- `4bd3962d8` perf(v19): node backdrop miss blurs the captured pixels by borrow instead of deep-cloning them - UNBUILT, UNTESTED
- `172e683a0` perf(v19): wayland fullscreen root skips the translucent wrapper only for provably opaque wl_shm Xrgb8888/Xbgr8888 buffers, so the primary plane can scan out - UNBUILT, UNTESTED
- `34929e426` perf(v19): xft face_runs reuses a thread-local run buffer - UNBUILT, UNTESTED
- `5d280d48d` perf(v19): render-x11 batch-end event reuses its action name slot - UNBUILT, UNTESTED
- `4e77bafa4` perf(v19): toast expiry deadline is published even when a tick step errors; docs: notification image wake fd design - UNBUILT, UNTESTED
- `fac07d1e9` perf(v19): notification image decode poll backs off 16->50->100 ms with the 2 s give-up unchanged - UNBUILT, UNTESTED
- `92af25a75` docs(v19): text damage bound contract check (top gap above 1.0 em, pre-existing) - UNBUILT, UNTESTED
- `471378cde` perf(v19): interest-gated retry helper for absent audio server (unwired) - UNBUILT, UNTESTED
- `fc9a16bc3` perf(v19): region repaint plan pre-sized; docs: render-core allocation audit - UNBUILT, UNTESTED
- `b7bf58d77` docs(v19): shell toast/OSD/launch-feedback deadline audit - UNBUILT, UNTESTED
- `0b9191314` refactor(v19): remove write-only HelperSurfaces.slide field - UNBUILT, UNTESTED
- `452edd150` perf(v19): terminal glide keeps one tick chain; scroll_ticking clears only when a tick is consumed - UNBUILT, UNTESTED
- `14f6c7a63` docs(v19): explorer idle wake audit - UNBUILT, UNTESTED
- `8fd11a11f` perf(v19): lock display-on retry capped at one attempt per 250 ms with its own wake deadline; input still retries immediately; deadlines cleared on unlock and DisplayOff - UNBUILT, UNTESTED

### Open items (Segment 8)

- 30 vs 60 fps experiment (not run). Recipe and numbers are in `docs/fusion/V19-30fps-analysis.md`. Capture with `FLAMEWM_CADENCE_DIAG=1 FLAMEWM_FLIP_TRACE=1`, then A/B with `FLAMEWM_LEGACY_WAIT_CAP=1`. Same clip and duration per run. Read the `late_queue` counter from `6cf98b053` in the cadence summary before reporting.
- Cursor offset recipe (not run). `docs/fusion/V19-cursor-offset.md` and `V19-cursor-offset-analysis.md` find no proven defect for a 20 px single-output offset. Capture once with `FLAMEWM_CURSOR=software FLAMEWM_DEBUG_CURSOR=1` and once with the default, at the same scale. Compare the logged `G` with the observed pixel. Print `Named.hotspot` and `CursorImageSurfaceData.hotspot`. Candidate causes: run-time scale other than 1, a hotspot difference, or a click-point mismatch.
- Taskbar hover capture (not run). Capture with `FLAMEWM_DEBUG_PLAN=1` and `FLAMEWM_PARANOID_DAMAGE=1`. Hover trace is in `bdb79b4a1` docs, design in `docs/fusion/V19-taskbar-hover-damage.md`.
- Wayland scanout wrapper: `172e683a0` now skips the translucent wrapper only for Xrgb8888/Xbgr8888 wl_shm buffers. ARGB Vulkan swapchains keep the wrapper. Blockers are recorded in `docs/fusion/V19-wayland-scanout-blockers.md`. dmabuf-backed games still keep the wrapper: next unit (not started).
- Cursor plane default decision: `docs/fusion/V19-cursor-plane-default.md` now exists (Segment 7 said it was absent). It asks the user to choose default-on with guards P1 to P7, or keep opt-in. No decision recorded. `FLAMEWM_CURSOR_PLANE_MOVE` stays opt-in (default off). No default flip before capture evidence.
- Unredirect opt-in: `FLAMEWM_UNREDIRECT_FULLSCREEN=1` (`e15a5a61b`), default off. Needs an A/B capture of opaque fullscreen frames before any default change.
- Text damage top gap: `92af25a75` is a contract check only (`docs/fusion/V19-text-bounds.md`). The top gap above 1.0 em is pre-existing and not fixed. Next unit.
- Notification wake fd: design only in `docs/fusion/V19-notification-wake-fd.md` (`4e77bafa4`). The fd wake is not implemented.
- Pulse interest gate: `471378cde` adds the interest-gated retry helper for an absent audio server, unwired. Next: wire it to the audio path and capture.
- Stale goldens: `docs/fusion/V19-golden-inventory.md` is absent. The two pins in `flamewm-render-compiler/src/utilities.rs` (section 13) are still stale after the FORMAT_VERSION 10 to 11 bump. Not recomputed.
- First-gate checklist (not run; needs user authorization for builds). Per touched crate, from `git diff --stat v0.2.47..HEAD | rg crates/ | cut -d/ -f2 | sort -u` (39 crates: flamewm-api, flamewm-applications, flamewm-archiver, flamewm-archiver-app, flamewm-assistant, flamewm-audio-helper, flamewm-clipboard, flamewm-control-dbus, flamewm-control-wire, flamewm-conversion-core, flamewm-desktop, flamewm-desktop-core, flamewm-explorer, flamewm-finder, flamewm-frame-source, flamewm-image-core, flamewm-imageviewer, flamewm-integrations-core, flamewm-integrations-linux, flamewm-lock, flamewm-pipewire, flamewm-platform, flamewm-reactor, flamewm-render-compiler, flamewm-render-core, flamewm-render-x11, flamewm-screenshot, flamewm-settings, flamewm-shell, flamewm-shell-core, flamewm-task-manager, flamewm-terminal, flamewm-tray, flamewm-ui-document, flamewm-usage, flamewm-wm, flamewm-wm-wayland, flamewm-wm-x11, flamewm-x11-desktop):
  - `cargo fmt -p <crate> -- --check`
  - `cargo clippy -p <crate> -- -W clippy::pedantic -D warnings`
  - `cargo test -p <crate>`
  - Note: that range is wider than this segment. `flamewm-ui-x11` from Segment 7 is not in its output. Segment 7 also names `.agents/runtime/pk-build-scheduler.sh`, which the ArkFlame contract documents for PK plugins. Confirm it is the FlameWM gate path before using it.

Status: docs only. Nothing above is tested.
