V21-OPEN
# L171-mixer-peak-meters

## Ownership
May edit crates/flamewm-shell/src/taskbar/status/audio.rs after re-reading (recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Mixer popup: level meter updates only while popup visible, throttled to display refresh, skip when level unchanged.

## Evidence

- Route: `flamewm-source-first` and `flamewm-rust-systems` loaded; source-only task, no runtime/performance proof permitted.
- `crates/flamewm-shell/src/taskbar/status/audio.rs:47-55` defines `AudioRowView` with volume and mute only; `:323-329` reads volume/mute only. Search of this owned file found no peak-level data, meter projection, popup visibility lifecycle, or refresh scheduling.
- The requested meter cannot be implemented fully in the sole owned source path: the task needs an authoritative level source plus visibility/demand wiring and UI projection. Adding a fabricated meter or polling from this file would violate the handoff's real-state and demand-gating requirements. No production source change made; `V21-OPEN` remains.
- Blocker: parent must assign the authoritative audio meter producer/API and popup visibility/UI integration paths (or grant ownership of them). Future acceptance observation: while mixer is open, a real level updates at display cadence and unchanged levels produce no update; while hidden, meter work stops. No test authored or run.

## Completion

- Status: partial (blocked; no useful production code could be landed within assigned ownership).
- Files changed:
  - `docs/fusion/v21-units/L171-mixer-peak-meters.md` — records refreshed source evidence, blocker, and acceptance observations.
- Blockers: `AudioRowView` and `RowSource` expose only volume/mute/selection (`crates/flamewm-shell/src/taskbar/status/audio.rs:103-112,512-520`); `AudioSnapshot` projection has no peak field there. The owned file contains no popup visibility/demand or display-refresh lifecycle. A real meter therefore requires authoritative producer/API and cross-path visibility/UI wiring outside the assigned file. Handoff section 5 requires real levels and no hidden high-frequency polling.
- Next worst source-confirmed problem in the owned path: none that can be safely asserted from source-only inspection as a defect. `visible_rows` has a snapshot-content cache and builds only the visible window (`audio.rs:293-341`); changing it without measured or stronger source evidence is not justified.
- Future acceptance observations (not tests): with the mixer open, a real input/output level updates at display cadence and unchanged values cause no update; when hidden, meter work stops; device/service loss and restart clear stale levels. Verify both supported audio backends and generation fencing in an authorized validation phase.
- Reference review: no applicable local `.vendor/**/plasma-pa` source was found; no upstream mechanism was relied upon or copied.
- Verification: source-only reads/searches; no tests authored or run and no build, runtime, or performance check performed.
