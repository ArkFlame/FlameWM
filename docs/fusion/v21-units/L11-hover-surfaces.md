V21-DONE
# L11-hover-surfaces

## Ownership
Hover/focus/selection grammar for every non-taskbar surface: dock, notifications, quick-controls popovers, tray menus, tooltips, Explorer rows, terminal tabs, task manager rows, context menus (find under crates/flamewm-shell, flamewm-explorer row hit paths excluded if L09 is editing: re-read before edit). Read what L04 landed (docs/fusion/v21-units/L04-taskbar-hover.md) and REUSE its HoverKey/semantic-hover contract; do not fork it.

## Mission
Apply the same contract everywhere: one hover target per surface, same target zero work, enter atomically clears previous, leave/tab-switch/filter/close/relayout/recycle clear transient highlight, old+new padded rect repaint only, stationary re-hit after layout change, hover fill separate from keyboard focus-visible and persistent selection, tooltip dwell separate. Remove duplicate hover paths found.

## Handoff sections
3, 8, 11 (U08, H10)

## Evidence

- Route: `flamewm-source-first`, `flamewm-semantic-modularization`, `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`, and `no-adhoc-scripts` loaded. Version script inspected but not run because it invokes forbidden Python. Architecture and exceptions were read; no dependency or boundary changed.
- Source trace: `event_router/route.rs` dispatches `launcher.app.N` hover and leave to `app/launcher_session.rs`; both previously changed the same `LauncherState.selection` used by keyboard navigation and Enter. The launcher rendered one shared selection highlight in `launcher.rs` and `ui/shell/launcher.html`.
- Implemented independent transient hover-slot state and `launcher-hover` projection. Same-slot hover performs no document update; leave clears only hover and preserves keyboard selection. Filtering/open and scrolling the visible window clear the transient target, preventing recycled-slot ghosts.
- Reference-first search found no `.vendor/**/MouseHandler.qml`, `TaskList.qml`, or `AbstractKickoffItemDelegate.qml` at searched paths; no upstream behavioral precedent, revision, or license is claimed.
- No builds, tests, applications, sessions, or runtime checks were run or authored. This is source-only evidence; future fixture expectations and template compilation remain unverified.
- Status: partial (launcher hover/selection contract landed; other owned surfaces remain to inspect).
- Files changed:
  - `crates/flamewm-shell/src/launcher.rs` — separate transient hover state from keyboard selection and clear it on filtering/window movement.
  - `crates/flamewm-shell/src/app/launcher_session.rs` — project hover-only transitions and preserve keyboard selection on leave.
  - `ui/shell/launcher.html` — add the separate hover presentation node.
  - `ui/shell/flamewm.css` — style hover independently using the existing `--hover-fill` token.
  - `docs/fusion/v21-units/L11-hover-surfaces.md` — record route, source evidence, result, and deferred observations.
- Blockers: source-only restrictions prohibit compilation, tests, and runtime evidence; no shared `HoverKey` implementation was found in current shell source, so no cross-surface abstraction was introduced. Dock, notifications, quick controls, menus, Explorer, terminal, and task-manager hover paths still need source tracing.
- Next worst problems found: launcher hover and keyboard selection were the same state; remaining non-taskbar surfaces have not yet been traced end-to-end for transient-state cleanup or same-target no-op behavior.
- Future acceptance observations (not tests): launcher pointer movement changes only the transient hover fill; keyboard selection remains visible and stable after pointer leave; typing, scrolling, closing, and reopening cannot leave a stale slot highlight; rapid row crossing does not rewrite row labels/icons.
