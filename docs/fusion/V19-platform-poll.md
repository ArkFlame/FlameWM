# V19 platform and integration poll audit

Scope: `crates/flamewm-platform/src/services/**` (excluding `display/**` and `panels.rs`) and
`crates/flamewm-integrations-linux/src/**`. Source-only audit; no build, test or git writes.

## Result

No output-identical trim was proven safe in the owned files, so no code was changed. Most pollers
are already event-driven or have a deadline that is cleared when idle. The remaining wakes are listed
below with the change that would remove each one and why it is not a pure trim.

## Per-source findings (file:line)

| Source | Wake mechanism | Idle cost | Verdict |
| --- | --- | --- | --- |
| Battery sysfs (`integrations-linux/src/power_sysfs.rs`) | Kernel power-supply uevent via netlink (`device_watch.rs:31`); fallback timer only when netlink is unavailable | Event-driven: `set_event_driven` clears the deadline (`power_sysfs.rs:438-444`), `is_due` false with no deadline (`:513-518`). Fallback `POLL_INTERVAL` 60 s / `POLL_INTERVAL_AC_FULL` 300 s (`:27`, `:32`) | Already good. `revision` bumps only on a changed snapshot (`:491-495`). |
| Battery listing | Re-list every `LISTING_MAX_AGE` 300 s, or on stale dir (`:45`, `:410-418`) | One `is_dir` stat per battery per poll while polling | Kept: removing the stat changes whether a removed battery reads as present. |
| PulseAudio (`integrations-linux/src/pulse.rs`) | Subscription callbacks; coalesce timer 20 ms only after an event (`:29`, `:550`); reconnect timer | Connected: timer parked at `RETRY_TIMER_SEED` 86400 s (`:26`, `:486`) | Good while connected. |
| PulseAudio absent | Reconnect via `next_reconnect_delay_ms` then `next_slow_retry_delay_ms` (`pulse.rs:1082-1098`) | Retries every 60 s forever with no subscriber check (`integrations-core/src/backoff.rs:29-39`, no attempt limit) | Not trimmed: it lives in `flamewm-integrations-core`, outside owned paths. Candidate: suppress the retry when no audio subscriber exists, then re-arm on first subscribe. Needs a consumer-side change. |
| Audio helper (`audio_helper.rs`) | Writer thread `recv_timeout` until `retry_at` (`:170-181`); backoff 1 s to 30 s cap (`:28-35`) | Backoff wake forever while the helper binary is absent (`deliver` `:198-237`) | Not trimmed: skipping the wake stops respawn, which changes behaviour when the helper later appears. |
| Notification image decode (`notifications.rs:46`, `:523-535`; `notifications/image.rs:85-89`, `:120-124`) | 16 ms fast poll, armed only while the newest job is younger than `IMAGE_JOB_GIVE_UP` 2 s | Up to about 125 wakes per image job, then none | Candidate for event-driven: have the worker thread wake the reactor through an eventfd/pipe instead of 16 ms polling. Not output-identical in timing, so left for a reviewed change. |
| Notification history save (`notifications.rs:43`, `:330-360`) | Deadline 250 ms after change; retry every 5 s only on a failed write | Zero when history is unchanged (`persisted_revision` check `:333`) | Good. A permanently failing disk retries every 5 s; the failure is logged each time. |
| Notification expiry (`notifications.rs:498-513`) | Earliest-deadline check, scan only when a deadline has passed | Zero when nothing expires | Good. |
| MPRIS (`mpris.rs:36-37`, `:161-189`) | D-Bus `NameOwnerChanged`/`PropertiesChanged` match signals; retry only while `wanted` | Retry 2 s doubling to 300 s cap while the bus is absent; none after `stop()` (`:174-180`) | Good. |
| Removable mounts and block devices (`device_watch.rs:67-140`, `removable_mounts.rs`) | `poll()` on netlink uevent socket and `/proc/self/mountinfo` | Event-driven; timeout only while a debounce is pending | Good. |
| Network, Bluetooth (`network_manager/`, `bluetooth.rs`) | D-Bus signals; `bluetooth.rs` reuses `mpris::retry_delay` | No timer found in owned non-test code | Good. |
| Sender pin owner lookup (`sender_pin.rs:26`, `:46-58`) | On demand, at most once per 1 s, only when a notification arrives | Zero when idle | Good. |
| Settings persist (`flamewm-platform/src/services/settings_persist.rs:7`, `:22-24`) | Debounce 300 ms, max defer 2 s, armed only by a pending write | Zero when idle | Good. |

## Past-due deadlines

No deadline was found without a consumer in owned code. `power_sysfs.next_poll` is `None` while
event-driven. `notifications.next_deadline` (`notifications.rs:575-582`) and `history_deadline` are
consumed by the reactor. Pulse and MPRIS retry deadlines are consumed by their own timers.

## Subscriber and display-off checks

Not verified here: whether the reactor stops calling `SysfsPower::poll`, the image deadline and the
Pulse subscription when the display is off. Those consumers live outside the owned paths.

## Next units

1. Pulse absent-server retry: gate `next_slow_retry_delay_ms` on an audio subscriber (`flamewm-integrations-core`, needs its owner).
   Helper added in `integrations-core/src/backoff.rs`: `InterestGatedRetry` (`set_interest`, `on_connected`, `next_delay_ms`), host-tested, not yet wired; `next_delay_ms` returns `None` while parked, so no reactor wake is armed, and the first interest yields `Some(0)`.
   Consumer signal: the interest is the WM's audio request on the helper stdin (`flamewm-audio-helper/src/session.rs` `serve`, `recv_timeout`), and the helper already exits after `IDLE_EXIT` 60 s without requests (`main.rs:25`). Needed hook, outside owned paths: `PulseAdapter::set_interest(bool)` in `integrations-linux/src/pulse.rs` that calls `set_interest(true)` plus a timer restart to `now` (immediate attempt via `restart_timer`) on the first request, and `set_interest(false)` once the request queue has been idle. The call site in `session.rs` must invoke it per request. Until then the retry schedule is unchanged and no output differs.
2. Notification image worker: replace the 16 ms poll with an eventfd wake (`notifications/image.rs`, `notifications.rs:523-535`).
3. Audio helper absent-binary backoff: decide whether a helper with no subscriber should stop retrying.
