# Idle wakeup audit (round 39a, static)

Scope: product crates `crates/*/src` (non-test). Method: `rg` for `from_millis/from_secs`,
`recv_timeout`, `thread::sleep`, reactor deadlines; read the owning loop for gating.
No code changed: every periodic source found is already gated on visibility/state, or its
period is already long, or the cadence is required for visible behaviour.

| Timer | Owner file:line | Period | Idle when hidden/locked/unchanged? | Verdict | Fixed? |
|---|---|---|---|---|---|
| Panel clock, seconds on | shell `app/timers.rs:965-1000` (`clock_deadline`, `clock_boundary_delay`) | 1 s, boundary-aligned | Off when taskbar hidden, locked, or game mode; re-arms to `None` | Required (visible seconds) | no |
| Panel clock, minutes | same, `minute_chain_*` at `timers.rs:102-131` | 60 s, aligned | Same gating | OK | no |
| Dock bounce | shell-core `dock.rs:490-492`, `timers.rs:1008` | 16 ms frames | Test `dock_bounce_frames_stop_while_the_dock_is_hidden` pins stop | Animation only, gated | no |
| Autohide slide | shell-core `autohide.rs:13-19` | 16 ms during 200 ms slide | `deadline()` returns `None` once settled (test line 294) | OK | no |
| Launch badge poll | shell `launch_feedback.rs:22-25,214,471` | 50 ms moving / 250 ms still | Armed only while a launch expiry is pending; badge static | OK, bounded by expiry | no |
| Launch badge motion | same, `poll_interval` line 74-80 | 1 s window | Only inside launch | OK | no |
| Icon theme watch | shell `icon_loader.rs:137,374,420` | 5 s idle `recv_timeout` | Runs always (background thread), stat-only | Kept: lengthening changes external theme pickup latency (not identical) | no |
| Weather refresh | shell `weather_host.rs:24,328-332` | 15 min; retry 30 s..1 h | Fetch only when tray visible (`fetch_when_visible`) | OK | no |
| Usage refresh | shell `usage_host.rs:21,26,29,248-295` | 5 min; backoff cap 30 min | Gated by `widget_visible` probe | OK | no |
| Notification/dismiss latches | shell `notification_center.rs:31`, `event_router/dismiss.rs:44` | 300 ms / TTL | One-shot deadlines, not loops | OK | no |
| Startup badge retry | shell `startup.rs:10-15` | 250 ms..30 s backoff, stops after 30 s stable | Bounded | OK | no |
| Quick-controls reap | shell `quick_controls/supervisor.rs:21-22` | 250 ms grace, 5 ms poll | Only while reaping a child | OK, bounded | no |
| CLOCK heap trim | shell `app.rs:24` | 600 s | Negligible | OK | no |
| Lock safety net | lock `run.rs:70-75` | 10 s; housekeeping 1 s; preview 1 s | Keys/pointer/worker wake directly; frame pacer only while animating | Already minimal; comment forbids lengthening | no |
| Lock grab retry | lock `x11.rs:57-62` | 50 ms, 2 s timeout | Startup only, bounded | OK | no |
| Lock display retry | lock `run/idle.rs:201` | 250 ms | Only after refused display | OK | no |
| Lock frame test thread | lock `run.rs:515-523` | FRAME_INTERVAL | Test-only harness | n/a | no |
| Desktop downloads baseline | desktop `downloads.rs:34-45,341-405` | 5 ms..500 ms backoff | Ends when baseline scan completes | OK, bounded | no |
| Downloads prune | desktop `downloads.rs:47,557` | 10 s | Only while ignored names remain (`idle_tick_does_not_prune`) | OK | no |
| Explorer refresh | explorer `refresh.rs:24,30` | 200 ms quiet, 1 s max | Event-driven debounce | OK | no |
| Finder/quick, task-manager sampling | finder, task-manager `sample_gate.rs` | per-sample gate | Not audited line-by-line (time) | Open | no |
| Terminal | terminal `app.rs`, `main.rs` | no blink timer found | Event-driven | OK | no |
| Integrations PulseAudio/realtime | integrations-linux `pulse.rs`, `realtime.rs` | event-driven (`recv_timeout` not periodic) | Not audited line-by-line | Open | no |
| Usage/weather widgets in desktop | not found as separate loops | n/a | n/a | n/a | no |

Open items (not confident enough to change tonight):
- task-manager `sample_gate.rs` sampling cadence while the window is closed.
- integrations-linux `pulse.rs` and `realtime.rs` wait loops with no visible result check.
- wm-wayland `redraw.rs` resize timer (4 ms) only during interactive resize.

Verification: static only (no build, no test run, per round rules).
