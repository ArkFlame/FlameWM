V21-OPEN
# L191-gpu-idle-redraw

## Ownership
May edit crates/flamewm-render-x11/src/events/**. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Idle: when no damage and no animation, the reactor loop must block without periodic redraw wakeups; find any fixed-interval timer and gate on pending work; cite file:line.

## Evidence

- Route: `flamewm-source-first`; required Rust ownership/event route loaded with `flamewm-rust-systems`. Scope is X11 renderer event dispatch only; source-only restrictions prohibit compiling, tests, runtime launches, Git, and tooling beyond read/edit.
- Current source has no fixed-interval redraw timer in the owned event path. `src/app/events/window.rs:60-85` derives the reactor timeout from queued input/deferred callback, un-gated pending damage/resize, and the nearest live-backdrop or XDND stall deadline. With no pending work/deadline, `reactor_wait_timeout(false, false, None)` returns `None` (`src/app/events.rs:22-35`), so the reactor may block. Damage and resize use zero timeout; obscured/hidden windows omit the visual backdrop deadline (`window.rs:63-82`). `src/app/events/event_loop.rs:295-297` confirms no unconditional redraw on entry; `window.rs:124-133` gates redraw on a drained reactor turn.
- Existing source fixture `src/app/events/tests/reactor_presentation_regressions.rs:97-116` codifies the no-work blocking and pending-damage immediate-wake contract. Not run per task restrictions.
- No production change is warranted: the requested idle blocking behavior is already present, and no source-confirmed defect within this unit's scope was found. Fixed redraw timer upstream of this reactor callback remains outside the owned files and unconfirmed.

## Status

Partial — mission inspected; no useful production code could be landed because the inspected path already blocks when idle and no owned fixed-interval redraw timer was found.

### Files changed

- `docs/fusion/v21-units/L191-gpu-idle-redraw.md` — records source evidence, scope limitation, and deferred acceptance observations.

### Blockers

- This unit owns only `crates/flamewm-render-x11/src/events/**`, but the live code resides in `crates/flamewm-render-x11/src/app/events/**`; mission-relevant logic is present there, and no timer requiring a change was identified.
- The callback's upstream scheduling source is outside the owned paths; verify it if an external periodic wake is observed.

### Next worst problems found

- None source-confirmed within the owned scope. The live backdrop refresh and XDND stall deadlines are intentional timed work, not unconditional redraw wakeups.

### Future acceptance observations (not tests)

- In an explicitly authorized runtime phase, observe a truly idle X11 renderer with no pending damage, animation, backdrop deadline, resize, or XDND timeout and confirm the reactor remains blocked without periodic wakeups.
- Trigger damage, expose, resize, backdrop deadline, and XDND stall expiry independently; confirm each wakes at its required deadline and paints/reconciles once.

## Source-only completion review

- Re-read the live call path: `crates/flamewm-render-x11/src/app/events/window.rs:60-85` combines queued X input/deferred reactor callbacks, visible pending damage/resize, and the earliest live-backdrop/XDND deadline; when none apply, it passes no timeout to `reactor.dispatch`. `src/app/events.rs:22-35` makes queued work immediate and returns `None` when there is no work or deadline. `window.rs:86-103` refreshes only a due, visible backdrop and latches full damage only when its generation changes. `window.rs:124-138` gates redraw after reactor callback/geometry and checks for queued X events first. No fixed-interval redraw timer or source-confirmed defect was found in the live path.
- Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, and `no-adhoc-scripts`; followed the source-only V21 contract. Read repository `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3-12, `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, this unit, and `docs/ARCHITECTURE_EXCEPTIONS.toml` (the latter exceeded the allowed Read limit, so its content was not inspected).
- Workspace version remains unverified: `scripts/version` invokes `python3`, which is expressly forbidden. No vendor reference was needed because source inspection did not warrant a production change.
- Status remains partial; the `V21-OPEN` marker remains unchanged because no useful production code could be landed within the unit's owned paths.
- Files changed: `docs/fusion/v21-units/L191-gpu-idle-redraw.md` — records the final source-only review and outstanding evidence limit.
- Blockers: the live implementation is under `crates/flamewm-render-x11/src/app/events/**`, outside the unit's named source ownership (`crates/flamewm-render-x11/src/events/**`); no source-confirmed defect requiring a change was identified. The configured version command cannot be run under the task's Python prohibition.
- Next worst problems found: none source-confirmed in the permitted scope. Verify the scheduling source upstream of this callback only if a periodic idle wake is directly observed.
- Future acceptance observations remain as recorded above; no checks or runtime observations were performed.
