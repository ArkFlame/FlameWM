V21-OPEN
# L133-wm-x11-idle-wake

## Ownership
May edit crates/flamewm-wm-x11/src/runtime/**. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Idle: list every periodic timer in the X11 WM runtime loop; gate each so a quiet desktop with no animation blocks in poll with no timeout.

## Evidence

Route evidence: `flamewm-source-first`, `flamewm-rust-systems`, and `flamewm-x11-window-manager` loaded; runtime-loop ownership is `runtime/mod.rs`, with deadline helpers in `runtime/providers.rs`. No vendor precedent was needed. Read the workspace governance, V21 handoff sections 3–12, architecture, this unit, and the runtime source.

## Outcome

**Status: partial.** No production code change. Fresh source review confirms `runtime/mod.rs:196-230` selects kernel power-supply uevents when registration succeeds, disables event-driven mode on readiness failure, and retains polling otherwise; `runtime/mod.rs:577-580` performs the fallback poll and `runtime/mod.rs:798-804` arms its next deadline. `flamewm-integrations-linux/src/lib.rs:254-284` owns the fallback interval/deadline and exposes the event-driven switch; changing or replacing that source is outside the owned runtime subtree. Removing the timer here without a replacement event source would leave battery/AC state stale.

### Required closeout

- Changed files and purpose: `docs/fusion/v21-units/L133-wm-x11-idle-wake.md` — documented source-based timer inventory and the fallback limitation; no production files changed.
- Blockers: no replacement event source exists within the owned runtime subtree when kernel uevents are unavailable. An implementation would need a cross-owner change to the integrations provider, so no safe production fix can be completed within this assignment's paths.
- Next worst issue: conditional recurring battery sysfs fallback (`runtime/mod.rs:798-804`), necessary when the uevent source is unavailable. The exact poll cadence belongs to `flamewm-integrations-linux` (`next_power_poll_in`); do not assume an interval from the WM comments.
- Future acceptance observations: with uevents registered, no fallback power-poll deadline is armed; without uevents, bounded fallback polling still reconciles battery changes. With profiling disabled and no pending WM work, observe the loop return no deadline and block without timeout. These observations require a later authorized runtime-validation phase.

### Timer inventory

- Profiler report: `runtime/mod.rs` registers `profile_report_interval()` periodically only when `flamewm_profiler::enabled()`; disabled profiling installs no timer. This is an explicit diagnostics consumer, but it still wakes an otherwise quiet desktop when profiling is enabled.
- Startup heap trim: `STARTUP_HEAP_TRIM_DELAY` is a one-shot 10-second timer (`runtime/providers.rs`); it cannot repeat.
- Battery-menu CPU sample: `tick_power_cpu` arms its one-second deadline only while the battery menu is open; closing it clears the deadline (`runtime/providers.rs`, `runtime/mod.rs`).
- Battery sysfs fallback: `poll_power_sysfs` is paired with `next_power_poll_in`; it runs only when integration runtime exists and event-driven power updates are unavailable. This fallback retains a recurring deadline by design.
- Backlight freshness: the one-second deadline is only returned when a loop turn finds an existing deadline not yet due. When the read is due, it is cleared for that turn; therefore it does not independently re-arm the idle reactor.
- Other loop deadlines are event/state driven: control-bus retry backoff, display transaction revert, blue-light schedule boundary, WM ping after a close request, and switcher thumbnail work only while pending. Each is combined into `wait`; absent an active deadline, the hook returns `None`.

### Remaining issue and future acceptance

No builds, tests, runtime checks, or formatting were run, as prohibited by the handoff.
