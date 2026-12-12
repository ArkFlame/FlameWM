V21-OPEN
# L198-idle-timers-r2

## Ownership
EXTENDED: may edit crates/flamewm-render-x11/src/**, crates/flamewm-reactor/src/**. Prior L191 returned no code. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Find every fixed-interval timer or poll timeout in the reactor loops (rg 'Duration::from_millis|timeout'); gate each on pending work so an idle session blocks indefinitely; edit and cite file:line.

## Evidence

- Route: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-performance-proof`, `lean-code`, and `no-adhoc-scripts` loaded. `scripts/version` was read but not run because it invokes prohibited Python.
- Current reactor dispatch callsites: `crates/flamewm-render-x11/src/app/events/window.rs:63-85` passes only live backdrop/XDND deadlines or zero for queued work/damage; absent those conditions, `None` lets dispatch park indefinitely. `crates/flamewm-render-x11/src/surface_controller.rs:368-379` uses `motion_frame_timeout`; `surface_controller/slide.rs:408-423` supplies a frame interval only for active slides and zero only when a live slide needs final landing.
- Timer/poll source scan: `crates/flamewm-reactor/src/lib.rs:285-329,368-384,452-500` exposes event timers (one-shot/repeating or wall-clock) but does not impose a recurring dispatch timeout. `crates/flamewm-reactor/src/pidfd.rs:43-71` waits only while reaping a specific child. `crates/flamewm-reactor/src/child_pipe.rs:521-548` polls at `REAPER_INTERVAL` only as fallback when pidfd waiting is unusable, while a specific child is pending and only until its grace deadline; this is not an idle reactor loop. Other `POLL_INTERVAL` usage is bounded child wait handling.
- X11 timer gates: `app/window_backdrop.rs:286-294,376-397,650-664` arms recapture deadlines only for stale/moving/live backdrop work; `app/events/window.rs:63-103` suspends visual deadlines while hidden/covered and consumes a due deadline. `app/xdnd.rs:563-568` returns a timeout only while a drop is awaiting a reply. `surface_controller/slide.rs:413-423` confirms idle surfaces produce no frame timeout.
- Reference-first check: `.vendor/**` lookup returned no files, so no upstream precedent/revision/license was used.
- Finding: the current source already gates loop wakeups on pending work; no source-confirmed unconditional fixed interval exists in the assigned reactor loops. Changing the bounded child-reaper fallback would not satisfy the idle-loop objective and could delay cleanup, so no production edit was justified.

## Status (partial)

- Files changed:
  - `docs/fusion/v21-units/L198-idle-timers-r2.md` — recorded source trace, route evidence, and why no production change was warranted.
- Blockers: none for source inspection; no idle-loop timer defect found to implement. Source-only brief prohibits runtime/build/test verification.
- Next worst problems found: detached child cleanup falls back to a 20 ms poll only when pidfd is unavailable; it is bounded to a live child's grace period, not general idle-loop work. Revisit only if runtime evidence identifies measurable cleanup overhead or a correctness issue.
- Future acceptance observations (not tests): with no active slides, backdrop recapture, queued X input/damage, XDND stall, or other registered timer, both X11 dispatch paths should remain blocked until readiness; pending visual and drop deadlines should still wake at their deadlines. Validate later with authorized runtime evidence.
