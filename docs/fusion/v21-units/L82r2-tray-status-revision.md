V21-OPEN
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
