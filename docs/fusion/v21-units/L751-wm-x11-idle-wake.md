V21-OPEN
# L751 wm-x11 idle wake audit

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~40 changed lines). Do NOT change signatures/return types of shared fns, tested comparators/ordering, routing/caches, constants, key semantics; no new Cargo deps; no startup-time connections; no cross-cutting counters; never touch flamewm-render-x11 or damage logic; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-wm-x11: find a periodic wake/timer that fires while idle (rg 'sleep|interval|timeout|poll' src); if one can be lengthened or made event-driven using an existing fd/event already polled, implement it for one case; keep latency of user-visible events unchanged.

## Completion record

- Status: partial; V21-OPEN. No production code landed.
- Files changed: this unit record only.
- Source evidence: `src/idle.rs` `IdleLock::turn`, `alarm_turn`, `poll_turn`, and `next_check_delay` keep the timeout-disabled path timer-free, use XSync alarms when available, and retain a polling fallback for systems without them. `src/wm/event_loop.rs` `run_with_hook` dispatches through the reactor using the wait deadline; `src/wm/paint.rs` `poll_outline_tune` is guarded by `outline_tune_gate` and only does work when the development tune changes.
- Blockers: No safe idle-wake change identified that preserves fallback lock timing and resume recovery. No useful production code landed; no tests or runtime claims.
- Next worst problems: Revisit fallback idle lock polling only with an event source that preserves lock and resume semantics; otherwise trace any other idle periodic wake and establish its user-visible latency contract before changing it.
- Future acceptance observations: Verify on fallback and XSync paths that input still rearms idle lock, timeout changes take effect, suspend/resume still locks appropriately, and idle sessions do not wake more often than required. Nothing was compiled or tested in this source-only pass.
