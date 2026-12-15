V21-OPEN
# L742 task-manager page keys

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~40 changed lines). Do NOT remove or rebind any existing key (F6, Tab, etc.), change struct constructors of shared structs, rewrite tested comparators/ordering, delete/reorder routing/caches, change constants/fields/key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; terminal modified F-keys must still reach the child; no key-release handlers; no bare printable-key bindings; no whitespace-only edits; no rewording; never touch flamewm-render-x11 or damage logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager: verify PageUp/PageDown/Home/End move selection by page/ends in the process table using existing selection setter and reveal; add only if missing.

## Evidence
- `crates/flamewm-task-manager/src/app.rs:1143-1149`: key handler accepts press events only.
- `crates/flamewm-task-manager/src/app.rs:1228-1267`: Up/Down/PageUp/PageDown/Home/End resolve the selected `(pid, start)` against filtered hits; Home/End select first/last, page keys move by viewport, and selection changes call `reveal_key`.
- `crates/flamewm-task-manager/src/app.rs:397-400`: `reveal_key` uses the visible list model's `ensure_key_visible`.
- `crates/flamewm-task-manager/src/app.rs:994-998`: `choose(row)` only sets selection from the currently rendered row buffer; it cannot select arbitrary filtered-hit positions. Existing keyboard path correctly resolves identity from `hits` directly.
- Route loaded: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`. Version read from `Cargo.toml`: `0.2.48` (2024 edition, MSRV 1.89). `scripts/version` not run because its implementation invokes Python, forbidden by this brief.
- Reference: no vendor precedent needed; no production behavior was changed.

## Status
- Status: partial — requested behavior is already present; no source defect found to repair.
- Files changed: this unit file — records source evidence and no-gap result.
- Blockers: none.
- Next worst problems found: none in the inspected key-selection/reveal path.
- Future acceptance observations (not tests): PageUp/PageDown move the selected process by one viewport and keep it visible; Home/End select the first/last filtered process and reveal it; with no selection, page keys scroll the viewport and Up/Down select the first row.
