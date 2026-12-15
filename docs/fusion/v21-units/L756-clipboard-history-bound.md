V21-OPEN
# L756 clipboard session history bound

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~40 changed lines). Do NOT change signatures/return types of shared fns, tested comparators/ordering, routing/caches, constants, key semantics; no new Cargo deps; no startup-time connections; no cross-cutting counters; never touch flamewm-render-x11 or damage logic; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/app/clipboard_session.rs: verify clipboard history is bounded in count and per-entry bytes; add a const bound if unbounded (drop oldest, truncate or skip entries above a size cap).

## Evidence

- `crates/flamewm-shell/src/app/clipboard_session.rs:32-35,127-150`: the shell asynchronously requests and applies the compositor-published entry summaries; it does not own or retain clipboard payloads.
- `crates/flamewm-api/src/clipboard.rs:1-10`: the shell-facing entry carries only an id, preview (documented max 120 characters), and byte length, never full text.
- `crates/flamewm-wm-wayland/src/protocols/clipboard.rs:39-52,96-126`: the authoritative `TextHistory::push` rejects entries over `MAX_TEXT_BYTES` (1 MiB), limits count to `HISTORY_LEN` (20), and evicts oldest entries until total history payload is within `MAX_HISTORY_BYTES` (8 MiB).
- `crates/flamewm-wm-wayland/src/protocols/clipboard.rs:429-435,451-456`: completed clipboard data is added to history there and only summaries are listed to the shell.
- No applicable upstream implementation was used; the local `.vendor` search returned only unrelated clipboard references.

## Status

Partial — no production defect found in the requested count/per-entry-byte bounds, so no production edit is warranted and `V21-OPEN` remains. The bound is enforced by the Wayland compositor's `TextHistory`, not `clipboard_session.rs`.

Files changed:
- `docs/fusion/v21-units/L756-clipboard-history-bound.md` — recorded source evidence and completion findings.

Blockers: none for source inspection; the task's source-only restriction excludes compilation and tests.

Next worst problems found: none evaluated outside this assigned clipboard-history bound.

Future acceptance observations (not tests): confirm later in an authorized runtime phase that a sequence exceeding 20 entries evicts oldest-first, each accepted entry is no larger than 1 MiB, total retained history stays within 8 MiB, and the shell receives summaries only.
