V21-OPEN
# L385 clipboard history bounds

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages or fast paths, never change renderer damage semantics, never discard error text, never change strings asserted by existing tests (rg tests first), update every struct literal when adding a field. Docs-only is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-wm-wayland/src and clipboard owners: history entries must be bounded by count and total bytes, evicting oldest, skipping zero-length and oversized entries. Find the history push and bound it.

## Evidence

- Route: `flamewm-source-first` plus `no-adhoc-scripts`; read repository governance, V21 handoff sections 3-12, architecture, and current clipboard owner.
- Current owner: `crates/flamewm-wm-wayland/src/protocols/clipboard.rs`.
- `TextHistory::push` rejects empty and over-`MAX_TEXT_BYTES` input, validates UTF-8, adds newest-first, and evicts from the back while either `HISTORY_LEN` or `MAX_HISTORY_BYTES` is exceeded (lines 96-127).
- `State::finish_text_read` routes completed non-sensitive clipboard text into history only while unlocked (lines 413-445); history consumers enforce lock visibility (lines 447-489).
- Existing source-level cases cover count eviction, empty/oversized rejection, and byte-cap eviction (lines 1026-1079).
- No `.vendor` precedent was needed: the assigned bound and eviction mechanism already exist in live source; no vendor-derived behavior was used.

## Completion

- Status: partial (no source defect found; useful production change not justified).
- Files changed:
  - `docs/fusion/v21-units/L385-clipboard-history-bounds.md` — records source evidence and disposition.
- Blockers: none; count and total-byte bounds, oldest-first eviction, and empty/oversized entry rejection are already implemented.
- Next worst problems found: none investigated; this assignment's history path satisfies its stated bounds.
- Future acceptance observations (not tests): history stays within `HISTORY_LEN` and `MAX_HISTORY_BYTES`; oldest entries disappear first on either limit; empty and over-`MAX_TEXT_BYTES` candidates do not enter history.
- Functions read: `TextHistory::push`, `TextHistory::summaries`, `TextHistory::get`, `TextHistory::clear`, `State::finish_text_read`, `State::clipboard_history`, `State::clipboard_history_revision`, `State::select_clipboard_history`, and `State::clear_clipboard_history`.
