V21-DONE
# L253-hunt-clock-widget

## Ownership
May edit the clock/date widget source under crates/flamewm-shell/src/. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in clock widget tick and format. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence
No external reference corpus was needed: every defect is in FlameWM-owned shell code and was confirmed from the local source. Nothing was compiled or tested in this source-only phase.

## Result
Status: landed

Files changed:
- `crates/flamewm-shell/src/projection/clock.rs` - hidden date text is no longer formatted/written; `project_clock_at` reuses `project_clock_time_at` instead of duplicating the time format.
- `crates/flamewm-shell/src/app/timers.rs` - dropped the write to the duplicate `local_date` state.
- `crates/flamewm-shell/src/app.rs` - removed the write-only `local_date` field and its initializer.
- `crates/flamewm-shell/src/projection/calendar.rs` - month/year tiles reuse id/label buffers instead of 24 `format!`/`to_string` allocations per projection.

Defects fixed (file:line at scan time; failing input):
1. `projection/clock.rs:51` - `project_clock_at` formatted and wrote `clock-date` even when `taskbarShowDate` is off. Failing input: `ClockDisplay { show_date: false, .. }`; every forced tick (settings, date, zone or resume change) allocated the date string and mutated an invisible node. Now the text is written only while visible; visibility is always re-applied.
2. `projection/clock.rs:59` - `project_clock_time_at` had no caller in the workspace while `project_clock_at` duplicated its `%H:%M[:%S]` formatting. Failing input: none at runtime (dead API); the documented time-only path was unreachable. `project_clock_at` now delegates to it, so one function owns time formatting.
3. `app.rs:152`/`app.rs:345` + `app/timers.rs:280-282` - `ShellLoop::local_date` was written on every date change but never read; `ClockDateTracker` already owns the same value. Failing input: none, but it was a second divergent copy of the date (its startup double `Local::now()` could straddle midnight). Field, initializer and write removed.
4. `projection/calendar.rs:63-64,91,101-102` - every calendar projection formatted `calendar-year`, 12 month ids and 12 year ids into fresh Strings, while the Days view right below explicitly reuses buffers for the same reason. Failing input: any calendar action; 24 allocations per projection. Ids and labels now share two reused buffers, and the month name is written through `text_ref`.

Blockers: none.

Next worst problems found (not fixed):
- `app/timers.rs` date/forced branch writes `clock-time` twice for the first panel (`clock_text_cache.set` then `project_clock_at`). A date-only projection helper would remove the duplicate mutation and let both branches share one time-write path.
- The reactor minute chain is armed in seconds mode too, where the `clock_next_at` wake already fires every second; it costs one extra timer re-registration per minute. It may be a deliberate fallback (`WakeDeadline::set` replaces, so another owner can clobber the shared slot) - verify before removing.
- `CLOCK_DISPLAY_CACHE`, `MINUTE_CHAIN` and `CLOCK_WALL_SAMPLE` are thread-locals never reset when a new `ShellLoop` starts; a second loop on the same thread can inherit the first loop's chain id and display cache.

Future acceptance observations (not tests):
- With `taskbarShowDate=false`, a settings toggle and a midnight crossing keep the date hidden and no date text is formatted; re-enabling shows the current date on the next tick.
- Seconds display and minute-boundary display stay correct after suspend/resume, an NTP step and a zone change (existing forced rearm paths).
- A panel rebuild followed by a clock tick converges to the configured format within one tick with no stale `local_date` state left behind.
