V21-DONE
# L242-hunt-terminal-pty

## Ownership
May edit crates/flamewm-terminal/src/app/pty.rs or the PTY reader file there. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in terminal PTY read/dirty-row path. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- `.vendor/starling-main/termd/plat_posix.c:220-221` (Apache-2.0, `.vendor/starling-main/LICENSE`; revision unavailable because `git` commands are forbidden in this shared checkout) treats `EIO` from a PTY read as the far side closing. This matches the `read_chunk` fix: one close signal instead of `Ok(0)` plus an error.
- Ownership note: `crates/flamewm-terminal/src/app/pty.rs` does not exist. The PTY reader file is `crates/flamewm-terminal/src/pty.rs`, which this unit edited. The dirty-row consumer (`screen.rs` `dirty_rows`, `view.rs` stale rows) is outside the owned paths and was only read.

## Delivery

- Status: landed (source-only; nothing was compiled or tested).
- Files changed:
  - `crates/flamewm-terminal/src/pty.rs`:
    - spawn (`:205`, helper `start_writer` at `:131`): kill and reap the already-spawned child when fd or thread limits make the post-spawn setup fail, instead of returning an error that leaves it running unreaped.
    - retire (`:310`): move the master fd itself into the teardown thread instead of a `try_clone().ok()` that silently fails under fd pressure and lets the master close during the hangup grace.
    - wait_for_exit (`:360`): poll only the remaining grace after `EINTR` instead of re-arming the full timeout.
    - read_chunk (`:500`): retry `EINTR` and report the kernel's `EIO` close as `Ok(0)`.
  - `docs/fusion/v21-units/L242-hunt-terminal-pty.md` - delivery record.
- Defects fixed (file:line, failing input):
  1. `pty.rs:205` - failing input: `EMFILE` at `master.try_clone()` (or `EAGAIN` at the writer thread spawn) right after a child started. Before: `?` returned `Err` while the child kept running with no writer and was never reaped. After: `SIGKILL` plus `wait`.
  2. `pty.rs:310` - failing input: `EMFILE` at tab close. Before: `try_clone().ok()` dropped the keepalive, so the master closed with the struct while the teardown thread was still inside `HANGUP_GRACE`; the kernel's SIGHUP burst can abort bash 5.2+'s history flush. After: the teardown thread owns the real master until the child is reaped.
  3. `pty.rs:360` - failing input: repeated signals (`EINTR`) during the hangup grace. Before: every `EINTR` re-armed the full `HANGUP_GRACE`, so a signal storm extended the wait without bound. After: the loop polls only the time left before one deadline.
  4. `pty.rs:500` - failing input: `SIGWINCH`/`SIGCHLD` during a blocking PTY read (`EINTR`, which every caller treated as terminal close), and `EIO`, the kernel's real close signal, returned as an error despite the doc comment. After: `EINTR` is retried and `EIO` becomes `Ok(0)`.
- Blockers:
  - None for the owned file. The dirty-row consumer is outside the owned paths (see Ownership note), so no dirty-row edit was made.
- Next worst problems found:
  - `spawn_child`: when `setsid` exists but `launch.program` does not, the wrapped spawn succeeds and the child exits 127, so the direct-spawn fallback and a useful error never run for `-e missing-binary`.
  - `retire`: when the teardown thread itself cannot be spawned, the child is killed but stays a zombie until this process exits (documented non-blocking tradeoff).
  - `Launch::shell`: the `$SHELL` emptiness check trims, but the untrimmed value is spawned, so `SHELL=" /bin/zsh "` fails to start.
  - Dirty-row path (unowned): needs a unit that owns `screen.rs`/`view.rs` to audit per-chunk full-buffer work and alternate-screen/resize invalidation.
- Future acceptance observations (not tests):
  - PTY read closure delivers buffered output, then exactly one `Exited` event, with no second close signal.
  - Closing a tab under fd pressure still lets the shell write its history file before the master closes.
  - A signal storm during close keeps total latency near `HANGUP_GRACE`.
  - A failed writer setup leaves no running child and no zombie.

