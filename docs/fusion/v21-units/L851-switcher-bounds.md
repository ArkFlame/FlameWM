V21-OPEN
# L851 window switcher wrap and empty

You MAY and MUST edit the real production files named; re-read before each edit; verify every symbol, import, trait bound and caller; guard arithmetic; do not duplicate checks that already exist upstream in the same call chain (read the whole function first). No builds/tests/git. Smallest coherent change (under ~30 changed lines, 2 files max). No signature changes, no rewording, no ui/*.html edits, no new fields needing cross-path sync, never touch flamewm-render-x11 or ui/shell/flamewm.css. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell window switcher (Alt+Tab; rg switcher): verify next/prev wraps and a single-window or empty list does not index out of range; fix only a real out-of-range path.

## Evidence

- `crates/flamewm-wm-x11/src/wm/switcher.rs:173-187` (`open`): rejects an empty window list before using `len - 1`; one item selects index zero for either direction.
- `crates/flamewm-wm-x11/src/wm/switcher.rs:190-204` (`advance`): no-op without a session and for empty windows; next/previous apply modulo `len`.
- `crates/flamewm-wm-x11/src/wm/switcher.rs:226-243` (`commit`, `view`): commit uses checked `get`; view returns the stored slice/index.
- `crates/flamewm-wm-x11/src/wm/switcher.rs:249-283` (`prune`): closes when only the Desktop row remains; otherwise clamps selection against the nonempty vector.
- `crates/flamewm-shell/src/switcher.rs:96-105` (`visible_window`) and `:657-671` (`paint_highlight`): saturating arithmetic bounds the visible range; empty entries produce a zero highlight without indexing.

No defect found in the inspected hot path, so no production source change is justified. No vendor reference was needed.

## Status

Status: partial (inspection complete; no useful code change).
Files changed:
- `docs/fusion/v21-units/L851-switcher-bounds.md` — records source evidence, findings, and deferred acceptance observations.
Blockers: none; no out-of-range path found in the inspected functions.
Next worst problems found: none in this bounded switcher-bounds review.
Future acceptance observations (not tests): exercise next/previous wrapping at first/last entries, one-entry sessions, empty opens, and selection after pruning under explicit runtime authorization.
