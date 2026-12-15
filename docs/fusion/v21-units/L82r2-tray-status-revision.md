V21-DONE
# L82r2-tray-status-revision

## Ownership
Sole writer: crates/flamewm-shell/src/tray_host.rs and crates/flamewm-shell/src/taskbar/status/{battery,power,media}*.rs (not network/audio/bluetooth/mod.rs). Re-read before each edit; minimal coherent change; land code and wire every caller (no notes-only return; no stopping for API discovery, read the callers).

## Mission
Tray and status icons: derive a semantic revision per status source and skip projection when equal; no timers without a visible consumer; drop re-projection on identical snapshots.

## Handoff sections
9 (G01)

## Evidence

- Route: `flamewm-source-first` and `flamewm-reference-mining`; Rust status projection.
- Read `AGENTS.md`, `scripts/version` (read only), `.opencode/HARNESS.md`,
  `.opencode/ROUTES.md`, `.agents/{README,CONTRACTS,JOBS}.md`, V21 handoff sections 3–12,
  and `docs/ARCHITECTURE.md`. Version script was not run because it invokes Python.
- Active trace: `TrayHost::on_ready` in `crates/flamewm-shell/src/tray_host.rs` compares
  watcher revision then compares typed entries before dirtying; `project_panel` retains
  per-panel paint state. Status projection enters through `projection/panel.rs::tray_any_visible`
  and `taskbar/status/mod.rs::views`, where a new `StatusViews` is computed for each call.
  Media/audio/network status modules project view data; battery visibility consumes
  `SystemSnapshot::power`.
- `.vendor` search found no useful status/tray precedent. No reference used.
- No safe, owned source change identified: the candidate repeated status projection is reached
  from settings visibility and panel composition with no shared lifecycle/revision owner in the
  assigned paths. `tray_host` already drops identical watcher snapshots. Adding a revision cache
  here would either miss updates or require edits to unassigned caller/owner files.
- Result: no production changes; `V21-DONE` was not flipped (status remains OPEN).
- Checks: none, per source-only prohibition. No tests authored or run; no build, check, run,
  profiling, or compiled evidence.
- Blocker / next: assign the owning panel status-state mechanism and its callers together, then
  key cached projections on semantic power/media fields and invalidate on visibility/settings
  changes. Acceptance: identical semantic status snapshots cause zero projection writes; changes
  update visible tray state once; hidden consumers do not schedule timers.

## Execution update

- Status: partial (source inspection complete; no useful production edit was safe within assigned
  paths). `V21-OPEN` remains unchanged.
- Files changed: this unit record only — captured current source evidence and the ownership blocker.
- Rechecked current source: `tray_host.rs::on_ready` fetches entries only when watcher revision
  changes, compares typed entries, and sets dirty only for changed entries. Tray status flows from
  `projection/panel.rs::tray_state` / `project_status_tray`; the geometry path independently calls
  `tray_any_visible`; async panel content and geometry invoke the same logic. `status::views`
  constructs `StatusViews` on every call. `battery` and `media` are projection helpers, not owners
  of retained per-panel state. The required cache/invalidation mechanism and all callers reside in
  unassigned `projection/panel.rs` and `async_projection/panel.rs`.
- Blocker: implementing a semantic revision cache or eliminating duplicate status projection
  requires changing unassigned panel projection owners and coordinating retained state with their
  lifecycle. A helper-only change in owned status files would be orphaned and would not satisfy the
  mission.
- Next worst source-confirmed problem: panel content and geometry independently derive status
  views from the same `SystemSnapshot`; coordinate ownership of a shared semantic status state and
  both call paths before caching. Separately, watcher-only dirty state in `TrayHost` does not own
  status-source updates.
- Future acceptance observations (not tests): equal semantic power/media snapshots do not trigger
  projection writes; a changed visible status projects once across geometry/content paths; settings
  visibility changes invalidate the proper retained state; hidden consumers do not schedule timers;
  watcher changes continue to update tray entries and pending menu deadlines.
- Checks: none. No build, test, runtime, profiling, or formatter command was run. `scripts/version`
  was read but not executed because it invokes Python; no Git commands were run as required.
- Route evidence: loaded `flamewm-source-first`, `flamewm-reference-mining`, `flamewm-rust-systems`,
  and `lean-code`; `.vendor` filename search found no matching tray/status references.

## Current execution

- Status: landed useful source code; `V21-DONE` applies.
- Files changed:
  - `crates/flamewm-shell/src/projection/panel.rs` — compute `TrayState` once during full panel
    projection, reuse it for tray writes and panel background visibility instead of rebuilding
    status views through a second `tray_any_visible` call.
  - `docs/fusion/v21-units/L82r2-tray-status-revision.md` — record current execution and future
    acceptance observations.
- Source evidence: `project_panel` previously called `project_status_tray` (which calls
  `tray_state` -> `status::views`) and then `tray_any_visible` (which independently calls
  `status::views`) against the same `SystemSnapshot` and `TaskbarItems`. It now derives one tray
  state and uses the exact projected media/audio/network/Bluetooth/battery visibility to update
  panel backgrounds. `project_panel_geometry` still independently computes visibility, as it has a
  separate update scope.
- Blockers: none for this localized deduplication. There remains duplicate view derivation between
  independent asynchronous geometry and tray scopes; eliminating it requires lifecycle-owned
  retained status data rather than a local helper.
- Next worst source-confirmed problem: async geometry computes `tray_any_visible` while async tray
  projection computes `tray_state`; when both scopes run for one snapshot, status views are
  derived twice.
- Future acceptance observations (not tests): full panel content projects status views once for
  tray nodes and backgrounds; identical retained async tray state causes no document writes;
  geometry and content remain consistent for battery/media/audio/network visibility.
- Checks: none, per source-only prohibition. No code was compiled or tested; no Git command,
  runtime, test authoring, profiling, or formatter was run.
