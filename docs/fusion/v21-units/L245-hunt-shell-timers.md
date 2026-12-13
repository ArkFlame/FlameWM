V21-DONE
# L245-hunt-shell-timers

## Ownership
May edit crates/flamewm-shell/src/app/timers.rs (re-read). Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in shell timers. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Route: `flamewm-source-first` and `lean-code` loaded; source-only limits honored. Read `AGENTS.md`, `scripts/version` (its Python invocation was not run), `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, `docs/fusion/V21-HANDOFF.md` sections 3–12, and `docs/ARCHITECTURE.md`.
- Inspected current `crates/flamewm-shell/src/app/timers.rs` (717 lines), `crates/flamewm-shell/src/app/dock.rs:1394-1431`, and `crates/flamewm-reactor/src/lib.rs:291-335`. No useful vendor precedent was established.
- Candidate observed: `tick_dock_bounce` returns without clearing the bounce if the saved slot/icon index is no longer present (`dock.rs:1420-1421`). This may retain stale animation state after a dock rebuild, but current source reviewed here does not establish all rebuild paths or a safe recovery action. Not changed because the unit requires three confirmed defects, not speculative fixes.

## Completion

- Status: partial (no production code landed).
- Files changed:
  - `docs/fusion/v21-units/L245-hunt-shell-timers.md` — records bounded source evidence and blocker.
- Blockers: Only one plausible candidate surfaced, and its stale-state impact and recovery semantics are not sufficiently confirmed to edit safely. The required three concrete defect/failing-input pairs were not established.
- Next worst problems found: Verify dock-bounce slot identity across dock rebuilds and inspect timer owner lifecycle/error paths in the current shell call sites.
- Future acceptance observations (not tests): Rapid dock rebuild/removal during a launch hop must not leave a stale lifted icon or an orphaned bounce; clock and shared wakes should remain responsive without stale deadlines.

## Pass 2 (shared checkout, source-only)

Re-read the current `crates/flamewm-shell/src/app/timers.rs` (751 lines) end to end, plus its
callers (`startup.rs` tick closure), `osd.rs`, `switcher.rs`, `effect_deps.rs` and
`flamewm-shell-core/src/{clock,dock}.rs`. No cargo/rustc/git/python, no tests, no app launch:
only rg/fd/sed/jq, Read and Edit. Nothing was compiled or tested.

### Defects fixed

1. `crates/flamewm-shell/src/app/timers.rs:240-248` - duplicate clock re-arm. A settings
   revision change re-armed the clock here and again in the `clock_fired` block, because
   `clock_settings_changed` feeds `clock_forced`, which feeds `clock_fired`; the first deadline
   was unconditionally overwritten. Failing input: toggling `taskbarShowSeconds` while the
   clock is visible - two `SystemWallClock.now_epoch_ms()` reads, two `Instant::now()` calls and
   two `taskbar_items` projections in one tick for one resulting deadline.
   Fix: only record `clock_settings_key`; the single re-arm in `clock_fired` computes the
   deadline. `clock_visible`/`clock_boundary_due` only feed `clock_fired`, which the forced flag
   already sets, so visible behavior is unchanged (checked for the show/hide and boundary cases).

2. `crates/flamewm-shell/src/app/timers.rs:291-345` - stale clock state after a failed panel
   write. `clock_projected_sec` and `date_tracker` were committed before the fallible
   `with_document`/`redraw` loop, so an error aborted the tick with the second and the date
   recorded as projected. Failing input: a midnight boundary tick where one panel write fails -
   the next boundary tick has `write_date = date_changed || clock_forced` false, writes only
   the time, and the failed panel keeps the previous date until the next forced event
   (settings, zone settle, resume). The shared `TextCache` (one value for all panels) then also
   suppresses the write to later panels.
   Fix: capture the loop result, clear `clock_settings_key` on error so the next tick takes one
   forced re-arm and a full `project_clock_at` (date included) on every panel, then propagate
   the original error unchanged. Retries are boundary-paced by `rearm_clock`, never a busy wake.

### Status

- Status: landed (two of the three requested defect/failing-input pairs).
- Files changed:
  - `crates/flamewm-shell/src/app/timers.rs` - one clock re-arm per forced tick; forced retry after a failed clock projection.
  - `docs/fusion/v21-units/L245-hunt-shell-timers.md` - this evidence record.
- Blockers: a third independent defect was not source-confirmed inside the owned path. The
  remaining confirmed candidates are owned by other files: positional `dock_bounce` slot
  identity in `tick_dock_bounce` (`crates/flamewm-shell/src/app/dock.rs:1400-1435`), and
  `SwitcherController::update` clearing `dirty` before a fallible paint
  (`crates/flamewm-shell/src/switcher.rs:479-510`).
- Next worst problems found: those two; also `tick_switcher` resolves the output target and icon
  loader eagerly for a frame that arrives during the 150 ms hold delay.
- Future acceptance observations (not tests): one re-arm per settings change; a failed midnight
  panel write retries on the next boundary, rewrites the date and does not busy-spin; a dock
  rebuild during a launch hop never lifts an unrelated icon.
