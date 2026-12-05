# x02 idle wakeups in `crates/flamewm-shell`: design and step 1

Scope: idle wakeups owned by the shell process (clock tick, polling timers and
worker cadences). This is a design record plus the first compilable step. No
build, runtime measurement, dependency change or visual change is part of this
unit; all claims below are counted from current source, not measured.

## Current structure and timer inventory

Line numbers are from the current shared checkout at the time of this edit.
Concurrent workers may move them; the symbol names are the stable anchors.

| Timer | Period | Owner | Wake path | Idle contribution |
| --- | --- | --- | --- | --- |
| Panel clock | 60 s with seconds hidden, 1 s shown | `ShellLoop::clock_next_at`, `crates/flamewm-shell/src/app/timers.rs:217` | `publish_wake`, `app/timers.rs:247`; wall-clock minute source `crates/flamewm-shell/src/startup.rs:164` through `flamewm-reactor/src/lib.rs:458` | 1/60 Hz or 1 Hz, intentional |
| Volume/brightness OSD | hold 1200 ms + fade 180 ms | `HOLD`, `FADE`, `crates/flamewm-shell/src/osd.rs:25-26` | `self.osd.deadline()` in `publish_wake`, `app/timers.rs:250` | 0 while card hidden |
| Alt+Tab switcher | hold 150 ms | `HOLD_DELAY`, `crates/flamewm-shell/src/switcher.rs:29` | `self.switcher.deadline()`, `app/timers.rs:251` | 0 while overlay hidden |
| Time-zone settle | 1100 ms | `ZONE_SETTLE`, `crates/flamewm-shell/src/app/helpers.rs:185` | `zone_settle_at`, `app/timers.rs:252` | 0 after settle |
| Task progress | deadline-driven | `task_progress_deadline`, `app/timers.rs:253` | `publish_wake` | 0 while idle |
| Weather refresh | 30 min | `WEATHER_REFRESH_INTERVAL`, `crates/flamewm-shell/src/weather_host.rs:22`, `next_deadline` at `:222` | `app/timers.rs:255` | 0 while no fetch pending |
| Automatic location lookup | 6 h | `AUTO_LOOKUP_INTERVAL`, `crates/flamewm-shell/src/weather_auto.rs:21`, `next_deadline` at `:183` | `app/timers.rs:256` (added in step 1) | 0 while disabled or in flight; one wake per 6 h when settled |
| Dock auto-hide | deadline-driven | `dock_stage.autohide`, `app/timers.rs:257-258` | `publish_wake` | 0 while dock static |
| Dock bounce | deadline-driven | `dock_bounce_deadline`, `app/timers.rs:259-266` | `publish_wake` | 0 while no bounce |
| Bluetooth agent | deadline-driven | `bluetooth_agent.next_deadline()`, `app/timers.rs:267-269` | `publish_wake` | 0 while no prompt |
| Usage refresh | 300 s | `USAGE_REFRESH_INTERVAL`, `crates/flamewm-shell/src/usage_host.rs:20`, `next_deadline` at `:105` | `app/timers.rs:270` | 0 while no fetch pending |
| Usage reprojection | 60 s, only while the popup is open | `USAGE_REPROJECT_INTERVAL`, `crates/flamewm-shell/src/app/usage.rs:8` | `app/timers.rs:271-273` | 0 while popup closed |
| Launch feedback badge | 50 ms moving, 250 ms still, 1 s motion window | `launch_feedback.rs:22-25`, `tick` at `:206` | merged into `shared_wake`, `crates/flamewm-shell/src/startup.rs:485-496` | 0 after all launches expire |
| Notification and toast deadlines | owner-defined | notification host, `startup.rs:481` | `shared_wake` | 0 while no toast |
| Startup heap trim | 10 s, one-shot | `STARTUP_HEAP_TRIM_DELAY`, `crates/flamewm-shell/src/notification_host.rs:15` | `startup.rs:169` | one wake at startup |
| D-Bus retry | 30 s to 300 s backoff | `BUS_RETRY_INTERVAL`, `bus_retry_delay`, `notification_host.rs:19,30` | `startup.rs:699`, only when bus offline | 0 when bus online |
| Profiler first window | 5 s, one-shot | `startup.rs:373-377` | gated by `flamewm_profiler::enabled()` | 0 when profiler disabled |
| Profiler window report | `profile_interval_secs()` seconds, repeating | `startup.rs:426-429` | gated by `flamewm_profiler::enabled()` | 0 when profiler disabled |
| Quick-control helper | no period; nonblocking pipe and `try_wait` | `quick_controls/supervisor.rs:230,284` | driven by shell turns and child fd | 0 dedicated wakeups |

The reactor coalesces all published slots in one place: `WakeDeadline` at
`crates/flamewm-reactor/src/lib.rs:72`, dirty-slot recomputation at `:176`,
timeout bounding at `:102` and `:508`, and anchored repeat scheduling at `:146`.

## Counted problems

1. One periodic owner had no deadline at all: the 6 h automatic-lookup cadence
   in `weather_auto.rs:137-177` depended on unrelated clock, pointer or worker
   events to wake the loop. Count: 1 unrepresented cadence out of 19 owner rows
   above. With the shell otherwise idle, the lookup did not happen on time.
2. The shared slot already coalesces 12 shell owners into one reactor deadline,
   but four more owners (launch badge, notifications, profiler, D-Bus retry)
   still arm separate calloop sources. Count: 4 separate source registrations.
3. Two profiler sources exist (one-shot and repeating) even though both share
   one gate and one flag; they are already disabled in the normal idle case, so
   this is a structural duplication, not an idle cost. Count: 2 registrations.

No absolute CPU or wake-per-second number is claimed: builds, timers and
runtime tracing are out of scope for this unit.

## Target design

Every shell timer exposes an absolute `Option<Instant>` deadline from its
semantic owner. `ShellLoop::publish_wake` takes the earliest of those deadlines
and writes a single reactor `WakeDeadline`. A timer contributes `None` while it
has no outstanding work, so an idle shell publishes no deadline and parks in
epoll until an fd event arrives. Repeating cadences are anchored to their start
instant, never to `Instant::now()` of the callback, so a suspend produces one
realigned wake instead of a catch-up burst. Worker completions keep their fd
wake and deliberately publish no deadline while in flight.

Visuals stay pixel-identical: no projection, template, style or redraw path is
changed. The only new state is a deadline value consumed by the reactor timeout.

## Steps (each compiles alone)

1. **Implemented here.** Add `AutoLookup::next_deadline()` and include it in
   `publish_wake`. Tests cover disabled, in-flight, settled and re-armed states.
2. Move the launch-badge and notification deadlines into one typed contribution
   list consumed by `publish_wake`, leaving the existing fd wakes intact.
3. Replace the two gated profiler calloop timers with one gated deadline in the
   shared slot, preserving the first-window and repeating report flags.
4. Route the reactor wall-clock timer through the anchored
   `next_repeat_deadline` helper used by other repeating sources, keeping the
   minute alignment rule and the visual boundary unchanged.
5. Replace the inline deadline array in `publish_wake` with a typed
   `WakeContribution` list so each owner's period and idle behavior can be
   audited in one place. A concurrent slice in this shared checkout already
   introduced the pure `earliest_wake` minimum helper and its two tests; that
   helper is retained as the selection rule and this step only types its inputs.

Each step is independently revertible and does not depend on a later step.

## Reference precedent and choice

- `.vendor/vela-main/common/audio/levelmeter.cpp:274-282` stops the tick timer
  when there are no monitors and starts it only while work is active. Choice
  ported: publish no deadline while automatic location is disabled or its
  worker is in flight, and publish one absolute deadline only when idle and
  settled.
- `.vendor/cosmic-epoch/cosmic-comp/src/lib.rs:345-355` coalesces refreshes
  with a single scheduled token instead of multiple timer sources. Choice
  ported: one shared `earliest_wake` slot rather than a per-owner timer.
- `.vendor/cosmic-epoch/cosmic-applets/cosmic-applet-time/src/window.rs:387-426`
  aligns the minute period to `Timestamp::now() % period`, skips missed ticks
  and re-arms when `show_seconds` changes. Choice ported: retain the same
  semantics already implemented by `clock_boundary_delay` and `rearm_clock`.
- `.vendor/cosmic-epoch/cosmic-panel/cosmic-panel-bin/src/xdg_shell_wrapper/mod.rs:99-125`
  drives dispatch from registered sources rather than a poll. Choice ported:
  keep the single-slot discipline realized by `WakeDeadline`.
- `.vendor/vela-main/shell/src/requested.h:26-50` starts a single-shot timer only
  while a request is pending. Choice ported: keep the arm-while-in-flight rule
  already used by the OSD, switcher, weather and usage deadlines.

The port is semantic only. No Qt or cosmic code, layout or dependency was
copied; the implementation uses the crate's existing `Instant`, `Duration` and
`WakeDeadline` types. `.vendor/**` remained read-only evidence.

## Step 1 changes and risk

- `crates/flamewm-shell/src/weather_auto.rs:183` adds `next_deadline`, returning
  `None` while disabled or in flight and `last_started + AUTO_LOOKUP_INTERVAL`
  otherwise. Risk: an in-flight worker publishes no deadline, so a worker that
  never answers still relies on its existing result fd; this avoids a past-due
  deadline busy-poll.
- `crates/flamewm-shell/src/weather_auto.rs:416` adds the unit test.
- `crates/flamewm-shell/src/app/timers.rs:256` adds the deadline to the shared
  slot. Risk: an enabled automatic location now refreshes while idle every six
  hours where it previously waited for another event; that is the configured
  behavior of the feature, not a rendering change.

## Rollback

Remove the `self.auto_lookup.next_deadline()` entry from `publish_wake`, delete
`AutoLookup::next_deadline` and its test, and restore the `AutoLookup` impl to
its prior form. No settings key, protocol, artifact or visual asset changes, so
rollback is a source-only reversal.

## Verification status

All edits are UNBUILT. Builds, tests and commits are deliberately excluded from
this worker brief and are delegated to the orchestrator after the batch lands.
