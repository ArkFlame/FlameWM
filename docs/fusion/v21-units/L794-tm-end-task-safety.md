V21-DONE
# L794 task-manager end-task confirm

## Evidence
- `crates/flamewm-task-manager/src/app.rs:501-510` blocks PID 1 and the task manager itself, but does not recognize the active `flamewm`, `flamewm-session`, or `flamewm-wayland` processes.
- `crates/flamewm-task-manager/src/app.rs:512-544` checks protections when opening and dispatching confirmation; `app.rs:959-962` also controls whether signal actions appear.
- `crates/flamewm-task-manager/src/model.rs:340-346` establishes `Process.name` from `/proc/<pid>/stat` comm. X11 binary names are declared in `crates/flamewm-wm/Cargo.toml:32-38`; Wayland binary name is declared in `crates/flamewm-wm-wayland/Cargo.toml:14-18`.
- `.vendor` search found no task-manager end-task protection precedent applicable to this gap.

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. A feature that is fully wired end to end, up to ~120 changed lines across at most 3 files. Do NOT change signatures/return types of shared fns, tested comparators, constants, existing key semantics; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Read docs/fusion/V21-HANDOFF.md and ./FLAMEWM_V0.0.21_UI_REFERENCE.html relevant sections first. Write file:line evidence of the missing piece BEFORE editing. If after max 10 files the piece exists already, record that and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
Handoff section 6: safe actions. Verify End task asks confirmation or is protected for PID 1/own PID/WM processes; add the protection check in the action handler only if absent.

## Completion
- Status: landed.
- Files changed:
  - `crates/flamewm-task-manager/src/app.rs` — prevents opening, dispatching, and presenting signal actions for FlameWM's `flamewm`, `flamewm-session`, and `flamewm-wayland` processes, alongside existing PID 1/self protections.
  - `docs/fusion/v21-units/L794-tm-end-task-safety.md` — records source evidence, completion, and deferred acceptance observations.
- Blockers: builds and tests were forbidden by the task brief; shared-checkout Git status was not inspected because `git` was forbidden.
- Next worst source-confirmed problem found: process protection identifies WM binaries by `/proc` comm (`Process.name`), which may be changed; durable executable identity would require an authoritative executable-path field and separate review.
- Future acceptance observations (not tests): in the authorized runtime phase, verify End task and Force kill remain unavailable for PID 1, the task-manager process, and each session's WM process; verify ordinary process termination still requests explicit confirmation; verify protection survives fresh samples and reordering. Nothing was compiled or tested.
