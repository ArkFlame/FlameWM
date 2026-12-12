V21-DONE
# L95-widget-clock-timers

## Ownership
Sole writer: crates/flamewm-desktop/src/widgets/mod.rs and widgets/timers*.rs. Re-read before each edit; land code, wire callers, never stop for permission or API discovery (read callers with rg). If a needed file is unowned by another unit you may edit it and record it.

## Mission
Desktop widgets: each widget arms its own periodic timer. Replace with one next-deadline timer across widgets (min over per-widget next-due), none while all widgets are hidden/occluded, clock widgets aligned to second/minute boundary.

## Evidence

- Current source already had the single-timer core: `WidgetState` holds one `WakeDeadline` set to the minimum of the clock `due`, sampler `sample_due` and uptime `uptime_due` deadlines (`crates/flamewm-desktop/src/widgets/sampling.rs::arm`), cleared while `obscured` (`crates/flamewm-desktop/src/widgets/lifecycle.rs::set_obscured`), and clock deadlines aligned to wall-clock boundaries through `flamewm_reactor::wall_clock_delay_ms` / `ms_until_next_local_midnight`.
- Source-confirmed gaps fixed here: the clock tick ignored what the card actually draws (`showTime`/`showDate`/compact width), so a date-only clock woke every minute (or every second with `showSeconds`) and a clock drawing nothing still ticked; the per-second wall-time sync rewrote every time-reading slot even when its own boundary had not crossed.
- No vendor precedent was consulted: `fd -i clock` found no clock applet in `.vendor/plasma-workspace`, `.vendor/plasma-desktop`, `.vendor/cosmic-epoch` or `.vendor/kwin-master`. The change mirrors the card's own draw code instead of an upstream mechanism.
- Route evidence: `flamewm-source-first`, `flamewm-rust-systems` and `no-adhoc-scripts` loaded. Read `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3-12, `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, `scripts/version` (read only; it invokes Python), and this unit file.
- Git state was not inspected because this unit forbids `git`; the shared checkout is owned by the parent.

## Completion

- Status: landed.
- Files changed:
  - `crates/flamewm-desktop/src/widgets/sampling.rs` - `clock_tick` derives each clock's finest drawn boundary (analog/second, digital time minute or second, date-only midnight, none when nothing is drawn) and `arm` aggregates it into the one wake deadline.
  - `crates/flamewm-desktop/src/widgets/render.rs` - `sync_wall_time_slots` skips clock and custom slots whose own boundary did not cross (`clock_content_changed`, `custom_clock_changed`; the date is compared too, so a whole-day resume is never mistaken for an unchanged minute).
- Blockers: none.
- Next worst problems found:
  - `arm` re-reads `/proc/uptime` on every call for an uptime-only card, i.e. every second beside a seconds clock. Keeping a still-future `uptime_due` would remove that, but `samples.rs::uptime_centiseconds` documents the per-arm read as deliberate so the deadline follows the kernel clock across suspend; a safe fix needs a cheap suspend/clock-jump signal (wall clock advanced faster than `Instant`) before changing it.
  - `sync_clock` still formats the date string on every second tick of a seconds clock; a per-slot date-text cache keyed by date and flags would remove that allocation.
  - An analog clock rebuilds and uploads the full face image every second for the second hand; a separate second-hand overlay would avoid the full-face rebuild if the document gains a vector overlay primitive.
  - `SAMPLE_INTERVAL` re-arms from completion time (`now + 4 s`), so the sample cadence drifts by callback latency; the anchored repeat helper (`next_repeat_deadline`) is private to `flamewm-reactor`.
- Future acceptance observations (not tests):
  - A date-only clock (`showTime` off, `showDate` on) repaints only at local midnight, and a compact clock with both hidden never wakes.
  - With a seconds clock plus a minute clock on one desktop, the minute clock's document nodes are not rewritten each second.
  - After a whole-day suspend/resume, a clock or custom card showing the date repaints even when hour and minute are unchanged.
  - A seconds clock still repaints each second and an analog second hand still moves each second: no visible cadence was reduced.
- Constraints honored: no build, check, test, clippy, run, bench, app or session launch, profiling, Python, sleep polling, install or Git command was run. Nothing was compiled or tested.
