V21-OPEN
# L242-hunt-terminal-pty

## Ownership
May edit crates/flamewm-terminal/src/app/pty.rs or the PTY reader file there. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in terminal PTY read/dirty-row path. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

## Delivery

- Status: partial (blocked; no production code landed).
- Files changed:
  - `docs/fusion/v21-units/L242-hunt-terminal-pty.md` — records the source-confirmed blocker and next action.
- Blockers:
  - The assigned PTY reader file `crates/flamewm-terminal/src/app/pty.rs` does not exist. The only matching production source is `crates/flamewm-terminal/src/pty.rs`; it contains `read_chunk` (lines 461–464), which is only a thin `Read::read` wrapper. The dirty-row/read-drain consumer is outside the assigned paths, so tracing and fixing three defects there would violate ownership.
  - Static inspection of `pty.rs` did not establish three independently actionable defects in the permitted PTY read/dirty-row scope. No speculative or unrelated changes were made.
  - Reference mining was not applicable without a confirmed defect/mechanism to compare.
- Next worst problems found:
  - None confirmed within the owned read/dirty-row scope. Locate and assign the actual PTY consumer/reader path before continuing.
- Future acceptance observations (not tests):
  - Confirm bounded fair PTY draining retains a wake when output remains pending.
  - Confirm read-side closure/errors transition terminal state exactly once without losing buffered output.
  - Confirm dirty-row updates preserve alternate-screen, resize, cursor, and selection correctness while avoiding full-buffer work per PTY chunk.
