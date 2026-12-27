# GOAL: overnight performance and resource optimization

Run with: `/goal follow docs/goals/GOAL-OVERNIGHT-PERF.md`

## Objective
Lower CPU, RAM, GPU and wakeup cost of everything FlameWM does: compositing, effects, animations,
input, shell, apps, services, startup. Compare each FlameWM path side by side with KWin/Plasma,
picom and LXQt source, then land the better approach. Work until the user stops you.

## Hard rules

- User order: NO builds and NO installs of any kind for the rest of this run. Land source changes only; refill a worker every time one finishes.
- Work only in this checkout: `<repo checkout>`.
  Leave changes uncommitted. No commit, push, tag, PR, release, .deb or install.
- Before the first edit, confirm no release build is running (`pgrep -f build-deb`); wait if it is.
- No `cargo build/check/clippy/test`, no benchmarks, no running the desktop. `rustfmt --check --edition 2024 <file>` is allowed as a parse check.
- Never `git checkout/restore/reset/stash/clean` in this tree: it destroys other agents' work.
- No python, no sleep polling, no pkill/killall, never suspend the PC.
- No behaviour or visual change to buy speed, unless it is invisible to the user. Never weaken gates or delete tests to hide a change.
- Keep user data and KDE Plasma interoperability intact. Security findings stay out of public text.

## Focus: read, analyse, implement, land, repeat
This applies to the orchestrator and every subagent.
- Spend the time scanning source, researching the reference code and landing code changes. No matter what gets in the way, keep landing: if one unit is stuck or unclear, record why and take the next.
- Avoid compiles and long-running commands. Never build, test, benchmark or launch anything. Use `rg`, reads and edits; any command likely to take more than a few seconds is not worth it.
- Keep looping over the whole codebase. After a pass, start another on the improved source: earlier changes open new simplifications, and earlier work may be wrong.
- Every agent self-reviews before reporting: re-read the full diff, check callers, imports, types, borrows, edge cases, errors and races, ask whether there is a cheaper or simpler version, rewrite, and review again until a pass finds nothing.
- Every agent self-improves: note in its report what it got wrong or learned. The orchestrator adds reusable lessons to a "Lessons" section of the ledger and copies them into every later brief.

## You are the orchestrator
You analyse, plan and scope. Subagents implement. Do not hand them vague areas.

References (read the real code, cite file and function):
- `<reference checkout>/.vendor/`: kwin, kwin-full, picom, lxqt-panel, lxqt-session, plasma-workspace, plasma-desktop, smithay-master
- `<tools dir>/`: kwin-6.7.5
- Prior findings, so nothing is redone: `docs/perf-loop/LEDGER-*.md`, `docs/perf-loop/TECHNIQUES-*.md`, `docs/perf/`, `docs/competitors/kde-plasma/`

## Workers (keep 20 running)
Use only Claude native subagents (Agent tool). No OpenCode, Codex or other external models. This overrides any global rule about subagent choice.

- Launch 20 in the background, each with its own unit and disjoint files. If the harness refuses that many, run the most it allows.
- Each time one finishes: read its diff, accept or send it back, record it, and launch a new one immediately. Never wait for a whole wave. The pool stays at 20 until the user says stop.
- Scouts (read-only, reporting findings) and reviewers count toward the 20. When few files are free to edit, fill the slots with scouts.
- Before each launch, re-check the list of files owned by running workers.
- On a usage limit or repeated launch errors, record the state in the ledger, wait for the limit to reset with a scheduled wakeup, then refill to 20.

## Never stop launching
- This goal has no finish line. Only the user ends it. "Backlog done", "good enough" and a written summary are not stopping points.
- On every wake-up, in this order: count running subagents, launch until 20 are running, then review what finished. Launch before reviewing at length.
- Never end a turn with fewer than 20 running unless the harness refused the launch.
- No cron heartbeat (user order): worker completion notifications drive the refill.
- A worker silent for over 60 minutes is stopped with TaskStop, its diff reviewed, and its unit relaunched narrower.
- Keep at least 20 scoped units queued in the ledger. When the queue runs low, launch scouts to find more.
- When the backlog runs out, start the next pass: another crate, a deeper comparison with the reference, a re-review of landed work, duplicate code, allocations, RAM, startup.
- After context compaction, re-read this file and the ledger, then refill.

## Unit brief (every worker gets all of it)
1. One outcome, the exact files it owns (no file has two owners at once), and the relevant functions.
2. The cost today (how often it runs, what it allocates, copies, wakes or redraws), found by reading code.
3. The reference approach (file and function) and why it is cheaper.
4. The hard rules above, copied in.
5. Report: files changed, before and after cost, behaviour risks, anything left unsure.

## Review without a compiler
- Read every diff. Check signatures against all callers (`rg`), imports, borrows, `cfg(test)` users, feature flags, then run the `rustfmt --check`.
- Every third finished implementation unit, launch a reviewer on the accumulated diff looking only for compile errors and behaviour changes.
- A change you cannot justify from the code is reverted by hand-editing that hunk.
- Every 10 accepted units, snapshot: `git update-ref refs/overnight/$(date +%H%M) "$(git stash create)"` (does not touch the tree; new files are not captured).

## Backlog order (re-rank from what you read; biggest frequency times cost first)
1. Idle: timers, polling, wakeups, redraws with nothing changing.
2. Per frame: `flamewm-wm-wayland` `render/`, `drm/`, `state/redraw.rs`: damage, direct scanout, occlusion, element rebuilding, allocations.
3. Effects and animations: backdrop blur, dock backdrop, shadows, rounded corners: cache, downscale, stop when hidden.
4. Per input event: `input/pointer.rs`, hit testing, `flamewm-desktop/src/rubber.rs`.
5. Software renderer: `flamewm-render-x11` damage planning, glyph and image caches.
6. Shell: panel, dock and start menu projection; full rebuilds that could be incremental.
7. RAM: duplicate buffers, unbounded caches, per-process font and icon copies, idle helper processes.
8. Services and apps: audio helper, D-Bus, tray, network, bluetooth, explorer, terminal; startup and window open time.
9. Binary size and dependency weight.

## Ledger
Append to `docs/goals/OVERNIGHT-PERF-LEDGER.md` per unit: id, worker, files, reference, change, expected saving (labelled as estimate), risk, state (landed, rejected, needs build).
Read it first after any context loss.

## Handover (when the user returns)
State that nothing was built or tested. Give the ledger path, the units most likely to break the build, the biggest expected savings, and the first commands to run: `cargo clippy --workspace --all-targets --all-features -- -D warnings`, then the tests of touched crates.
