V21-DONE
# L108-terminal-wake-idle

## Ownership
Sole writer: crates/flamewm-terminal/src/wake.rs and pty.rs read loop. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If nothing needs changing, say exactly why with file:line and pick the next worst item in scope.

## Mission
Terminal idle: no timer or poll wake when the PTY is quiet and the window unfocused/occluded; cursor blink stops when unfocused. Audit and gate; list each wake source.

## Evidence

- `crates/flamewm-terminal/src/session.rs:208-211,233-271`: the PTY reader uses an
  indefinite `poll` when no output wake is pending (`poll_budget` returns `None`).
  With pending output it schedules a wake at `FRAME` cadence; while backpressured it
  waits on the recycled-buffer channel with a one-frame timeout. These are output/
  backpressure paths, not quiet-PTY idle polling. `ExitNotice::drop` also wakes the UI
  when a reader exits (`session.rs:157-169`).
- `crates/flamewm-terminal/src/wake.rs:119-177`: UI dispatch commits only after
  relevant events mark the frame dirty; queued output re-arms the wake. No independent
  idle timer is present in this wake owner.
- `crates/flamewm-terminal/src/pty.rs:249-355`: teardown uses pidfd polling where
  available and a 5 ms sampling fallback for the bounded hangup grace. This is child
  teardown, not idle-window wake work; changing it would not satisfy this mission.
- No owned file exposes focus/occlusion state or cursor-blink lifecycle. The PTY
  `read_loop` is in `session.rs`, not `pty.rs`; that file is outside this unit's
  declared ownership. Therefore focus/occlusion-gated wakes and unfocused cursor
  blink cannot be fully implemented or wired within the authorized paths. No
  source change is justified by current evidence: the quiet PTY already blocks
  indefinitely.
- Reference check: no implementation precedent was needed because current source
  directly establishes the idle behavior. `.vendor` was not inspected; no upstream
  behavior or performance claim is made.

## Delivery

- Status: partial (no production code landed; source shows quiet PTY already blocks).
- Files changed:
  - `docs/fusion/v21-units/L108-terminal-wake-idle.md` — records source findings,
    ownership blocker, and future acceptance observations.
- Blockers: `session.rs` owns the actual PTY read loop and no focus/occlusion or
  cursor-blink contract is visible in the authorized files. Parent must assign
  `session.rs` ownership (and relevant focus/blink owner paths) for that work.
- Next worst problems found: none source-confirmed within the owned files beyond the
  non-idle backpressure timeout and teardown fallback, neither of which is an
  idle-window wake defect. Do not alter them without evidence they cause idle wakeups.
- Future acceptance observations (not tests): verify quiet PTY reader remains blocked
  without periodic wakes; with the correctly assigned focus/occlusion owner, verify
  cursor blink stops while unfocused/occluded and resumes correctly, while output,
  child exit, and input remain promptly delivered.
- Constraints respected: no build, test, runtime, app/session launch, profiling,
  install, or Git operation was performed. No code was compiled or tested.
