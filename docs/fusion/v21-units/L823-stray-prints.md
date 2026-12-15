V21-DONE
# L823 debug crate stray prints

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol, trait bound and import exists, and guard every arithmetic. No builds/tests/git. Smallest coherent change (under ~30 changed lines, 2 files max). Do NOT change signatures/return types of any fn, rewrite working code paths, tested comparators, constants, existing key semantics; do NOT edit ui/*.html pinned by the render-compiler; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing and why it is correct. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Evidence before edit
- `crates/flamewm-shell/src/app/timers.rs:160-174`: priming reports failed projection at lines 160-164 and uses `projection_ok` for re-arming at lines 169-174. The unconditional success `eprintln!` formerly at lines 166-168 was redundant output, not error handling. Removing only it preserves result handling and failure logging.
- Vendor reference scan was unavailable because `fd` is not installed; no vendor precedent was used.

## Mission
crates/flamewm-debug and rg 'println!|eprintln!|dbg!' in non-test non-bin code of flamewm-shell/flamewm-desktop/flamewm-explorer: remove dbg! and noisy per-frame eprintln!/println! only; keep error logging that runs once.

## Completion
- Status: landed (source-only; unverified).
- Files changed:
  - `crates/flamewm-shell/src/app/timers.rs`: removed unconditional success output from task-icon priming.
  - `docs/fusion/v21-units/L823-stray-prints.md`: recorded evidence and completion.
- Blockers: none for this bounded change.
- Next worst problems found: broad scan identified many prints, but each needs contextual inspection to distinguish recurring noise from legitimate error logging.
- Future acceptance observations (not tests): successful task-icon priming emits no console output; failures remain observable and still govern re-arming.
