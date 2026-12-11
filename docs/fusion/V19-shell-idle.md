# V19: shell idle wakes (source-only audit)

Scope: read-only audit of idle wakes from the notification, badge, polkit, bluetooth, usage,
weather and notification-center sources, plus the shared wake publisher that consumes their
deadlines. No cargo, no tests, no git writes. Consumers read: `app/timers.rs`, `app/weather.rs`,
`app/usage.rs`, `app/settings.rs`, `app/bluetooth_session.rs`, `app/polkit_session.rs`,
`startup.rs`. Types were checked by reading the definitions, not by name.

Owned-file state at audit time: `app/polkit_session.rs` and `app/bluetooth_session.rs` have no
timing primitives of their own; `notification_center.rs` has only the 300 ms close latch
(`CLOSE_LATCH_TTL`, `latch_consumes_open`) and publishes no deadline. `app/notifications*`,
`app/badges*` do not exist in this tree.

## Wake publisher

`ShellLoop::publish_wake` (`app/timers.rs:405-464`) takes the earliest of all deadlines into one
reactor slot. `tick` runs on every reactor wake (`startup.rs:753`), and `publish_wake` runs at the
end of that tick (`timers.rs:334`) and from the dock and drag-hover event paths.

## Per-source audit

| Source | Deadline (file:line) | Consumed by | Zero-timeout risk | Idle wakes |
| --- | --- | --- | --- | --- |
| Weather periodic and retry | `weather_host.rs:298-315` `next_deadline` | `weather_host.rs:271-290` `fetch_due` and `:359-374` `tick`, called from `app/weather.rs:60` `tick_weather` | None. Every arm of `next_deadline` (`Some(now)` for `fetch_on_open`/`fetch_when_visible`, `retry_at`, `last_started + refresh`) has the same gates as `fetch_due`, and `tick` clears the flag it reports. Game mode filters it at `timers.rs:418-420`, and `tick_weather` is skipped under game mode (`timers.rs:310`). | 1 per 15 min (`WEATHER_REFRESH_INTERVAL`, `weather_host.rs:24`) while the tray item is shown and online. Zero when hidden, offline, disabled or no location. |
| Weather tray retry | `app/weather.rs:26-54` `WeatherTrayRetry::next_deadline` | `app/weather.rs:82,92,119-120` | None. `reset` and `record_failure` replace `due`, and exhaustion sets it to `None`. | Bounded: 3 retries (0.5 s, 2 s, 8 s). |
| Weather feed refusal | `app/weather.rs:149-151` (500 ms) | `app/weather.rs:85-86` `feed_due`, which runs the push path | None. The retry path always reaches `push_weather_feed_value`, which clears or re-arms it. | Bounded: one shot per refusal. |
| Auto location (IP lookup) | `weather_auto.rs:183-189` `next_deadline` | `weather_auto.rs:137-177` `tick`, called every turn from `app/settings.rs:113-146` via `timers.rs:173` | None. `tick` runs every turn, including game mode and hidden states, so a due start is consumed. `expire` is not involved. | 1 per 6 h (`AUTO_LOOKUP_INTERVAL`, `weather_auto.rs:21`) while enabled. |
| Usage fetch (popup open) | `usage_host.rs:106-115` `next_deadline` | `usage_host.rs:81-89` `due` and `:118-149` `tick`, called from `app/usage.rs:248` | None. `due` checks the same `needed`, enabled, inflight, `retry_at` and interval gates that `next_deadline` uses. Game mode filters it at `timers.rs:446-448`. | 1 per 5 min (`USAGE_REFRESH_INTERVAL`, `usage_host.rs:21`) only while `needed` (popup open and item on). Failure backoff is capped at 30 min. |
| Usage credentials probe | `app/usage.rs:276-286` `usage_probe_wake`, `:292-335` `probe_usage_widget` | Same probe function, every turn | None. The deadline is `probed_at + period`, and `probe_usage_wake` returns `None` while a probe is in flight (the worker wakes the loop on completion). `probe_usage_widget` starts the probe when `now - probed_at >= period`. | 1 per 30 s (`USAGE_PROBE_INTERVAL`, `app/usage.rs:15`) while the taskbar usage item is on. 1 per 600 s in game mode (`USAGE_PROBE_BACKSTOP`). Zero when the item is off. |
| Usage card reprojection | `timers.rs:450-452` `usage_projected_at + 60 s` | `app/usage.rs:259-271` | See finding F1 below. Not an issue on the success path. | 1 per minute while the popup is open. |
| Bluetooth prompt expiry | `flamewm-integrations-linux/src/bluetooth_agent.rs:210-214` `PromptQueue::next_deadline` (`since + timeout`), surfaced at `:523-525` | `timers.rs:332` `sync_bluetooth` when `bluetooth_prompt_due` (`timers.rs:338-342`), which calls `expire_due` (`bluetooth_agent.rs:589-592`) and `expire` (`:197-201`, `>=`) | None. Both sides use the same instant: `at <= now` gates the sync, and `expire` removes every entry with elapsed `>= timeout`. The comment at `timers.rs:328-331` documents this. | Exactly one wake per pending prompt, at its expiry. Zero with no prompt. |
| Notification toasts | `notification_host.rs:1086-1096` `publish_toast_deadline` | `notification_host.rs:1008` (`expire` when `at <= now`) | None. Not an owned file; reviewed only as the consumer of the same class. Game mode returns before the publish. | Owned by the notification owner. |
| Polkit prompt | none | none | none | Zero. `app/polkit_session.rs` has no timers and no deadline. |
| Notification center latch | none published | none | none | Zero. The latch is checked on events only. |

## Findings

F1 (latent busy-spin, not owned: `app/usage.rs`). `project_usage_card` (`app/usage.rs:364-380`)
returns early through `?` on a `with_document` or `redraw` error, so it never reaches line 378
(`usage_projected_at = Some(Instant::now())`). The caller at `app/usage.rs:266-268` logs the error
and continues. `usage_projected_at` then stays at its old `Some(t)`, so `publish_wake` arms
`t + 60 s` (`timers.rs:450-452`), which is already in the past. The reactor fires at once, the next
tick sees `minute_due` again and retries the projection, and the failure repeats with an unlimited
`eprintln!` on each turn. This only happens while the popup is open and the projection keeps
failing. Suggested fix for the owner of `app/usage.rs`: set `usage_projected_at` on the error path
too, or route the error through `log_limit::emit` and a bounded retry like
`WeatherTrayRetry`. Not applied here because the file is not owned by this audit.

F2 (not a bug, cost). The usage credentials probe wakes every 30 s while the taskbar usage item
is on, even with the popup closed (`app/usage.rs:15`, `:276-286`). Each wake spawns one worker
thread that reads local credential files. The interval is already at least 1 s. Making it
event-driven would need a file-watch on the credential paths, which changes when a change is seen,
so it is not output-identical. A longer period changes the visible tray latency, so it is not an
output-identical trim either. Left as is.

F3 (checked, no change). The weather `Some(now)` deadlines (`fetch_on_open`, `fetch_when_visible`)
look like zero-timeout risks. They are consumed on the same turn: `tick` clears both flags when it
starts the fetch (`weather_host.rs:367-368`), and `fetch_due` uses the same gates as
`next_deadline`. Game mode is also filtered at `timers.rs:418-420`.

F4 (checked, no change). The bluetooth prompt deadline is never consumed by the wake itself; it is
consumed by `sync_bluetooth`, which `timers.rs:331-333` calls whenever the deadline is due.
`expire` uses `>=` and the due check uses `<=`, so both agree on the same instant.

## Trims

No output-identical trim was found in the owned files. Every deadline publisher's consumer has
the same gates, so no wake is armed that cannot be consumed, and no polling loop exists in
the owned files. The only candidate reduction (F2) changes observable timing and is left for a
product decision.

## Risks

- F1 is only reachable with a persistent projection error. Not exercised by a test in this audit.
- `notification_host.rs` is not an owned file. Its deadline path (`:1008`, `:1091`) was
  reviewed only as a consumer of the same class; the notification owner should confirm it.
- The analysis assumes `tick` runs on every reactor wake (`startup.rs:753`). If a future caller
  reads the deadline without ticking, the zero-timeout class returns for every source above.
