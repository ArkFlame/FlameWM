V21-OPEN
# L804 lock screen input

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change (under ~50 changed lines, 2 files max). Do NOT change signatures/return types of shared fns (private ones too), tested comparators, constants, existing key semantics, error-arm lists in match statements you do not fully understand; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing and explain why the change is correct. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-lock: verify Escape clears the typed password, Backspace edits, and Enter submits; wrong password shows a message and clears the field. Wire any missing step.

## Evidence

- `crates/flamewm-lock/src/state.rs:75-99`: Escape clears the password and reports `Edited` only if it changed; Backspace removes a character; Enter submits only a non-empty buffer. Existing reducer coverage at `:148-174` checks these semantics.
- `crates/flamewm-lock/src/run/input.rs:35-56,75-93`: key dispatch sends Enter to `submit`; submission moves the password out before starting PAM and wakes the loop on completion or worker failure.
- `crates/flamewm-lock/src/run/tick.rs:119-127`: the outcome is applied through `finish`; failed authentication does not unlock.
- `crates/flamewm-lock/src/state.rs:108-124`: `Outcome::Denied` sets `Status::Failed`; the buffer is already empty because submission took it.
- `crates/flamewm-lock/src/run/paint.rs:43-63`: status and password length participate in the paint key and the projected view receives current status and password.
- `crates/flamewm-lock/src/keys.rs:69-85`: Wayland keysyms map Escape, Backspace, Return and keypad Enter to the reducer keys.

These source paths already implement the requested behavior, so no production defect was found and no source edit is warranted. Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts`. `scripts/version` was not run because it invokes prohibited Python.

## Status

- Status: partial (no production change; task behavior appears fully wired by source inspection).
- Files changed: this unit file — records source evidence and conclusion.
- Blockers: no defect found within the mission; runtime/build/test verification is prohibited.
- Next worst problems found: none investigated beyond the lock-input mission.
- Future acceptance observations: interactively verify Escape clearing, Backspace editing, Enter submission, and denied-PAM feedback/empty field; verify on supported lock backends.
