V21-DONE
# L266-hunt-terminal-suggest

## Ownership
May edit crates/flamewm-terminal/src/suggest.rs. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in crates/flamewm-terminal/src/suggest.rs. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index/arithmetic, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Status: source changes landed; UNVERIFIED because this task forbids builds and tests.
- Files/purpose:
  - `crates/flamewm-terminal/src/suggest.rs`: preserve exact-line tracking on a no-op Delete at end; detect standalone MySQL `-p`; saturate use-count aggregation.
- Concrete defects and failing inputs:
  - `suggest.rs:238`: `mysql -p hunter2` was admitted because only attached `-psecret` was recognized. The keyboard caller records an exact submitted prompt line through `app/keyboard.rs:155-158`.
  - `suggest.rs:804-810`: pressing Delete at end-of-line marked the buffer unknown despite sending a no-op to the child; subsequent Enter was then not recorded.
  - `suggest.rs:115-118, 317-319`: adding `u64::MAX` uses and then one more use for the same command overflowed; for example `Trie::add("ls", u64::MAX, 1)` followed by `Trie::add("ls", 1, 2)`.
- Blockers/checks: no compilation, tests, formatter, runtime, or git commands were permitted; none were run.
- Next worst problems: investigate other credential flag/value forms beyond `-p`; define handling for adversarial sequence/count inputs at public `Trie::add`.
- Future acceptance observations: verify standalone `-p` is rejected, Delete at end preserves a known line and Enter submits it, and counts saturate consistently in trie updates and store compaction.
