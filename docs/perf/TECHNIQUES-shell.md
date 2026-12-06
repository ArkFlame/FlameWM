# Shell CPU techniques (2026-12-06)

Scope: taskbar, Start menu and shell hot paths on a slow Intel Bay Trail.
Every entry below was applied by reading source only. This shared checkout forbids
`cargo`/`rustc` until 19:00, so nothing here is executed or measured. Behaviour is intended to
stay identical; each entry names the risk and what was checked by reading.

## Vendor inventory (reference only)

`.vendor/` holds: `plasma-workspace` (this clone has only `ksmserver/`, `startkde/` and
`libkworkspace/`: no panel or taskmanager sources), `cosmic-epoch` (`cosmic-panel`,
`cosmic-applets`, `cosmic-comp`, `cosmic-osd`, ...), `kwin-master`, `icewm-master`, `labwc`,
`xfwm4-master`, `xfdesktop-master`, `mate-desktop-master`, `vela-main`, `mangowm`,
`smithay-master`, `wlroots` and others. `.vendor/**` is read-only reference, never a dependency
or runtime input.

## Techniques, ranked by expected CPU gain

### start-hover-row-lookup

- Files: `crates/flamewm-shell/src/projection/start.rs:278` (`start_program_row_at`), used by
  `crates/flamewm-shell/src/app/start_view.rs:260` (`hover_start_slot`).
- What it saves: every pointer motion over the Start application list used to build the whole
  Start row `Vec` (in All Programs that is a keyed `Vec` plus a sort of every application) just
  to read one row's selectability. The new helper walks the same sorted order and returns only
  the requested row. All Programs is allocation-free; other lists still build the borrowed
  results view but no second row vector.
- Competitor: `.vendor/cosmic-epoch/cosmic-applets/cosmic-app-list/src/app.rs` dispatches one
  `Message` per hover/click and the view reads the model instead of rebuilding the item list.
- Risk: low. The row order mirrors `all_programs_rows`: headings in ascending bucket order,
  each bucket in `sorted_order` (name, id) order, then the three session rows. The existing
  `ListSelection::hover` dedupe is kept, so no repaint is added.

### start-row-count

- Files: `crates/flamewm-shell/src/projection/start.rs:269` (`start_program_row_count`), used by
  `crates/flamewm-shell/src/app/start_view.rs:184` (wheel), `:227` (`start_scroll_rows`),
  `:249` (hover), `:292` (`start_visible_count`) and `:313` (selection projection).
- What it saves: these paths only need the row total for clamping, but each built the full row
  list first (and `start_scroll_rows` is called by slot lookups, so one hover could build it
  several times). The count helper skips the row `Vec`; All Programs counts applications,
  distinct headings and the session rows without allocating or sorting.
- Competitor: `.vendor/cosmic-epoch/cosmic-panel/cosmic-panel-bin/src/main.rs` keeps panel
  state in the app model and only re-renders the affected space; no competitor rebuilds a full
  list to read its length.
- Risk: low. The All Programs count is `applications + distinct bucket headings + 3`, which is
  exactly `all_programs_rows(...).len()` (a stable sort by bucket makes each bucket one heading
  run); other views use the same `start_visible_results` the row list uses.

### task-insert-marker-dedupe

- Files: `crates/flamewm-shell/src/event_router/taskdrag.rs:241` (guard) with the state field at
  `crates/flamewm-shell/src/app.rs:96`.
- What it saves: a task drag emits a motion for every pointer report, and `drag.target` usually
  stays on the same insertion index. The old code rewrote the marker node's position/size (and
  dirtied the taskbar surface) on every such motion. The last `(panel, target, vertical)` is now
  remembered and an unchanged marker is a no-op; a failed write is not remembered, so it retries.
- Competitor: `.vendor/cosmic-epoch/cosmic-applets/cosmic-app-list/src/app.rs` turns each drag
  step into a `Message` and only changed model fields reach the view; an unchanged index is a
  no-op there too.
- Risk: low. Only the `task-slot-insert` position/size are cached; panel projections touch that
  node's visibility only, and a new panel handle or target invalidates the entry.

### start-query-borrow

- Files: `crates/flamewm-shell/src/app/start_view.rs:57` (`project_start`).
- What it saves: the query `String` was cloned for every Start projection (open, category, view
  toggle, favorites, icon refresh). The projection borrows `&self.start_query` instead, next to
  the disjoint `icon_loader` and `start_model` borrows (the same pattern already used by
  `project_start_window`).
- Competitor: none needed; this is plain Rust borrow reuse.
- Risk: low. `ensure_loader` and the scroll clamp run before the borrow, so no `&mut self` call
  overlaps it.

### routed-output-borrow

- Files: `crates/flamewm-shell/src/event_router/route.rs:68` and
  `crates/flamewm-shell/src/runtime/state.rs:165`.
- What it saves: every routed surface event cloned its `OutputId` (a heap `String` wrapper) to
  call `select_panel_output`, even when the output owned no panel. The selector now takes
  `impl Borrow<OutputId>`, compares by reference, and clones only when it actually stores the
  selection.
- Competitor: none needed; this is avoiding an owned copy at an API boundary.
- Risk: low. Owned callers keep working through the blanket `Borrow<OutputId> for OutputId`;
  `&OutputId` callers use `Borrow<OutputId> for &OutputId`.

## Audited, no change needed

- Taskbar status cadence: status updates are signal-driven, not polled. `ControlSignal`
  payloads are applied in `mark_signal` (`runtime/state.rs:39`), domains are reconciled once per
  turn (`runtime/state.rs:122`), and `PanelScope::for_changed` reprojects the tray only for
  `changed.system` (`async_projection/panel.rs:45`, `:74`). The clock is the only periodic wake
  and is one wall-clock boundary (`startup.rs:160`). Competitor precedent for signal-driven
  status: `.vendor/cosmic-epoch/cosmic-applets/cosmic-applet-audio/src/mpris_subscription.rs:85`
  uses a zbus property stream instead of a poll.
- Quick controls: the host is spawned lazily on first open (`quick_controls/supervisor.rs:141`),
  parent and host both subscribe to control signals, and the host loop owns no timer except the
  profiler's when enabled (`quick_controls/host/run.rs:163`). The parent poll is a nonblocking
  `try_wait` (`quick_controls/supervisor.rs:284`).
- D-Bus retry: an offline session bus retries on one-shot backoff, not a fixed poll
  (`startup.rs:185`, `:678`), and the profiler timers are gated on `flamewm_profiler::enabled()`
  (`startup.rs:371`, `:426`).
- Icon cache: a hit returns the shared `Arc` raster (`icon_cache.rs:118`), and the document
  dedupes an identical image override with `Arc::ptr_eq` before marking dirt
  (`crates/flamewm-render-core/src/model/document.rs:545`), so a repeated hit does not dirty the
  surface.
- Widget `/proc` sampling: sampling is armed only when a CPU/memory/ring/history/network/custom
  widget exists (`widgets/sampling.rs:58`), and `refresh` reads `/proc/stat`, `/proc/meminfo`,
  `/proc/net/dev` and `/proc/uptime` only for the metrics those widgets use
  (`widgets/samples.rs:87`). An obscured or widget-free desktop arms no sample deadline.

## Skipped

- Task slot count per drag motion: `event_router/taskdrag.rs` Motion arm is in this session's
  shared-checkout exclusion list (already edited by another worker). Caching the count across a
  drag would also need a task-list revision to stay exact when windows change mid-drag.
- Custom-template sampling: a `Custom` widget still arms cpu/memory/uptime sampling and a 1 Hz
  tick even when its template uses none of `%cpu%`, `%ram%`, `%uptime%` or `%time%`. Gating on
  the template needs a placeholder scanner that handles aliases and case; not done here.
- Skipping a cached icon repaint in `schedule_visible`: a miss records a binding for the
  requested key before its raster exists, so "binding matches" does not prove the node already
  shows that raster.
- Plasma taskmanager comparison: the vendored `plasma-workspace` subset has no panel or
  taskmanager sources; the KDE side was not comparable from `.vendor/`.

## Verification

No `cargo`, `rustc`, test or build was run (brief forbids it). Each edit was re-read after
writing; types and borrows were checked against the surrounding definitions.
