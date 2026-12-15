V21-DONE
# L815 conversion-core cancel

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists, and guard every arithmetic (no usize underflow, no stale indices). No builds/tests/git. Smallest coherent change (under ~40 changed lines, 2 files max). Do NOT change signatures/return types of any fn, tested comparators, constants, existing key semantics; do NOT edit ui/*.html that the render-compiler pins by size; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits, rewording, or new cursor/state fields that other code paths must keep in sync. Write file:line evidence BEFORE editing and why it is correct. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-conversion-core: verify a cancel flag is polled between chunks so a cancelled conversion stops; wire the existing flag into the one loop that lacks it.

## Evidence

- `crates/flamewm-conversion-core/src/conversion.rs:97-104, 354-376, 411-435`: cancellation is represented by `CANCEL_EPOCH`, bumped by `cancel_conversions`; the `txt` to `md` branch previously used one uninterruptible `fs::copy`. Snapshot the epoch for this conversion and check it before every bounded 64 KiB read, returning the existing cancellation error so the existing error cleanup removes the partial temporary file.
- `.vendor/` search found no relevant conversion implementation to consult.

## Status

- Status: landed (source-only; uncompiled and untested).
- Files changed:
  - `crates/flamewm-conversion-core/src/conversion.rs` — copy text-to-Markdown in bounded chunks and stop when the cancellation epoch changes.
  - `docs/fusion/v21-units/L815-conversion-cancel.md` — record source evidence and completion.
- Blockers: none for the source change; builds and tests were prohibited.
- Next worst source-confirmed problem: `wait_for_converter_with_timeout` snapshots `CANCEL_EPOCH` after spawning its child, so a cancellation racing with `spawn` may not be observed by that wait loop.
- Future acceptance observations: cancel a large text-to-Markdown copy and observe that it returns `conversion cancelled` and leaves no temporary output; cancel around child startup and verify the process is stopped.
