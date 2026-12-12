V21-DONE
# L04-taskbar-hover

## Ownership
Taskbar/tray/status hover and shell projection (crates/flamewm-shell taskbar/**, event_router, app/panels.rs, runtime/panels.rs, drag_hover.rs excluded: keep 1000ms DnD dwell).

## Mission
P0: trace enter/motion/leave -> HoverKey -> projection -> layout/paint. Same-target hover zero work; old/new padded rect repaint only; no layout/backdrop rebuild/IPC/scan on hover; stationary re-hit; trailing final state; tooltip timer separate. Start menu ghost: single hover fill, separate keyboard focus-visible, persistent selection. Hand renderer-side needs to L05 via docs/fusion/v21-units/L04-to-L05.md.

## Handoff sections
8, 11 (H01-H03, H08-H10)

## Evidence

- Route: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, and `lean-code`; source-first routing plus Rust event/state ownership and read-only reference mining apply. `scripts/version` was read but not executed because its implementation invokes Python, which this brief forbids.
- Current path: `event_router/route.rs` routes each in-bounds `start.app.*` Hover to `hover_start_slot`; that handler counted the complete row model before checking whether the highlighted slot already matched. It now exits on same-slot hover before that O(model-size) scan. Changed path: `crates/flamewm-shell/src/app/start_view.rs`.
- Existing painting uses `project_start_selection` and `project_start_highlight_delta`, which change only previous/next row styles; this edit does not change input cadence, hover timing, layout or renderer ownership.
- Reference-first search: `.vendor/plasma-desktop/applets/taskmanager/qml/{MouseHandler.qml,Task.qml,TaskList.qml}` were not present at those paths; no KDE implementation detail or revision/license finding is claimed.
- Status: partial.
- Files changed: `crates/flamewm-shell/src/app/start_view.rs` — short-circuit repeated same-row Start hover before full-list counting; `docs/fusion/v21-units/L04-taskbar-hover.md` — this evidence and handoff record.
- Blockers: source-only contract forbids builds, tests, and runtime tracing; KDE taskmanager QML references were unavailable at expected paths.
- Next worst problems found: full hover call-chain damage/upload/scene behavior remains untraced; start-category hover and non-Start taskbar/tray status hover require source/runtime analysis.
- Future acceptance observations (not tests): repeated hover on the current row causes no row-model scan or document/style mutation; moving to a different valid row updates only old/new highlight; leaving clears transient highlight without losing keyboard focus-visible or persistent selection; stationary pointer is re-hit after geometry changes.
