# V18 scout: terminal idle and paint cost (static, UNVERIFIED; saved by the integrator)

- Idle-clean: PTY reader polls with no deadline when nothing is owed (`crates/flamewm-terminal/src/session.rs:253-257`); no cursor blink timer exists (`screen.rs:1071`); scroll glide thread blocks in recv; suggest refresh only on key press; backpressure parks on recv_timeout(FRAME).
- T1 (main cost): leftover backlog re-wakes with no pacing (`wake.rs:117-121`) and each dispatch runs a full `project()`; a 4 MiB flood projects ~16x instead of once per 16 ms frame. Fix: skip commit when backlog non-empty and last commit < FRAME ago, keep the wake byte. Risk: input latency if starved.
- T2: output on any tab, including background tabs, sets `changed` (`wake.rs:121`, `main.rs:308-320`); fix: only the active tab/visible pane. A tab switch must still project.
- T3: scrolled-back window rebuilds every visible row per flood wake (`view.rs:342-348`); medium risk (trimmed trailing cells differ, comment at 336-338); needs a test before enabling.
- T4: every projection loops all pool rows (`ui.rs:158-192`); small.
- T5: `Resized` returns changed=true even if size unchanged (`main.rs:258-267`, `app.rs:263-279`); unverified whether the window layer dedupes.
- T10: bench "cursor blink" (`ui.rs:684-757`) measures a blink the product never does; rename or delete.
- T11: per-update redraws use region XCopyArea (`render-x11 paint_region.rs:170-184`); full `present_scene` only on lifecycle paths; terminal edits report Full damage bounded by the command diff (`frame.rs:74-78`): verify with profiler counters under `top`.
- Not covered: tab_bar()/banner_lines_for() per-frame cost.
