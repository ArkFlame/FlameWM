V21-DONE
# L136-terminal-scrollback-cost

## Ownership
May edit crates/flamewm-terminal/src/grid*.rs. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Scrollback: ring buffer of rows with O(1) push and no per-line shift; cap memory by line count.

## Evidence

- Current source already uses `VecDeque<History>` (`crates/flamewm-terminal/src/screen.rs:51`) and
  enforces `scrollback_limit` by `push_back`/`pop_front` (`screen.rs:294-308`), giving O(1) endpoint
  insertion and line-count-bounded retained history.
- Captured lines use compact packed history and recycle evicted buffers (`screen/history.rs:18-32`,
  `51-83`; `screen.rs:471-515`). No source-confirmed improvement within the assigned `grid*.rs`
  ownership was available: that file pattern does not exist; the live screen owner is `screen.rs`,
  outside the unit's allowed paths. `.vendor/cosmic-epoch/cosmic-term` was located, but no precedent
  was relied on or copied.
- Route evidence: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and
  `no-adhoc-scripts` loaded. Read `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3-12,
  `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`,
  `.agents/README.md`, `.agents/CONTRACTS.md`, and `.agents/JOBS.md`.

## Delivery

- Status: partial (no edits landed).
- Files changed: none.
- Blocker: permitted ownership is `crates/flamewm-terminal/src/grid*.rs`, but no such files exist;
  the mechanism is owned by `crates/flamewm-terminal/src/screen.rs`, which is outside this unit's
  allowed paths. Parent must explicitly assign that path before any code change.
- Next worst source-confirmed problem: none established within the assigned files because the
  assigned file set is absent. The current source's history path already has O(1) bounded ring
  insertion and packed/recycled line storage.
- Future acceptance observations: inspect the assigned current grid owner after ownership is
  corrected; later observe sustained PTY output at the configured line cap, retained history size,
  and correct oldest/newest line ordering after eviction and resize. No tests were authored or run.
