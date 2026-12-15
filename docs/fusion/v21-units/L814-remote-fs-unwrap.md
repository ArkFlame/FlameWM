V21-OPEN
# L814 remote-fs listing error path

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists, and guard every arithmetic (no usize underflow, no stale indices). No builds/tests/git. Smallest coherent change (under ~40 changed lines, 2 files max). Do NOT change signatures/return types of any fn, tested comparators, constants, existing key semantics; do NOT edit ui/*.html that the render-compiler pins by size; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits, rewording, or new cursor/state fields that other code paths must keep in sync. Write file:line evidence BEFORE editing and why it is correct. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-remote-fs: verify directory listing errors return an error value instead of unwrap/expect/panic (rg unwrap expect); replace unwraps in non-test code with ? or a mapped error where the fn already returns Result.

Status: partial (no production defect found; V21-OPEN remains).
Evidence: `crates/flamewm-remote-fs/src/client.rs:405-429` sends list errors as `ListEvent::Failed`; `:432-520` returns errors from `ensure`, `spawn`, timeout, and remote exit status via `Result`; `:523-564` parses rows without unwrap/expect/panic. `rg "unwrap|expect|panic!" crates/flamewm-remote-fs/src` found only a `unwrap()` in a test in `lib.rs`.
Changed paths: this unit file only; records source review outcome.
Blockers: no source-confirmed production defect matching this unit's mission, so no safe production edit is justified. No builds/tests/git were run, as required.
Next worst problems found: none established within the listing error path.
Future acceptance observations (not tests): force directory listing transport, timeout, and nonzero remote-command failures and confirm the receiver gets `ListEvent::Failed`; confirm malformed listing rows remain skipped without panicking.
