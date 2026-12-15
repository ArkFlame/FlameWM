V21-DONE
# L324 wayland idle wake

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; never reorder existing stages or rewrite existing tests. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed. Quotas stay default off.

## Mission
crates/flamewm-wm-wayland/src/**: find timers or polls that wake the event loop when the session is idle (no clients animating, no pending input). Replace the first fixed-interval wake with a deadline computed from the next real due item, wiring all callers; keep input/output latency unchanged.
## Evidence
- Route: flamewm-source-first and flamewm-rust-systems loaded; source-first route applies to this Rust subsystem. `.vendor/**` search found no local reference files; no external precedent used.
- Hot path: `main::run` registers `Display::poll_fd` as a readable calloop source and runs `event_loop.run(None, ...)`; with no due timer/fd readiness, the loop blocks in calloop poll rather than polling at a fixed interval.
- Idle wake inspected: `main.rs` lines 730-745 installs `ParkedMarker` when `watchdog::parked_probe_available()`; this has no fd and only marks the thread parked before sleep. The repeating `watchdog::CHECK_INTERVAL` timer (1 s) is installed only when the parked syscall probe is unavailable; it supplies heartbeat beats required to avoid mistaking an unreadable idle poll for a freeze. Removing it or delaying beyond watchdog tolerance would weaken freeze detection or abort healthy idle sessions. No safe replacement deadline was source-confirmed.
- Other `main::run` timers are explicit due work: dump/script timers are opt-in, content timeout is startup-bounded, and DRM timers concern output/pageflip failure handling, not idle polling.

## Status
- Status: partial (inspection complete; no source defect safe to fix identified). V21-OPEN retained.
- Files changed: none (this unit record only).
- Blockers: no reliable syscall probe on the fallback path; the current recurring wake is the watchdog heartbeat mechanism. A safe redesign needs an equivalent proof of idle poll state without relying on the unavailable probe.
- Next worst problems found: none source-confirmed within this idle-wake mission; examine other recurring timers only with a specific idle wake path.
- Future acceptance observations (not tests): idle healthy compositor with/without readable `/proc` syscall state remains parked without false watchdog abort; frozen non-poll event loop is still detected within documented watchdog bounds; input and output wake latency is unchanged.
