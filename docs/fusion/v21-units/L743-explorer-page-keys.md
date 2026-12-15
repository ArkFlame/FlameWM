V21-OPEN
# L743 explorer page keys

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~40 changed lines). Do NOT remove or rebind any existing key (F6, Tab, etc.), change struct constructors of shared structs, rewrite tested comparators/ordering, delete/reorder routing/caches, change constants/fields/key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; terminal modified F-keys must still reach the child; no key-release handlers; no bare printable-key bindings; no whitespace-only edits; no rewording; never touch flamewm-render-x11 or damage logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer: verify PageUp/PageDown/Home/End in the file list; add only if missing using existing selection setter.

## Evidence
- `crates/flamewm-explorer/src/app/input.rs:539-545` already binds Up/Down, PageUp/PageDown (`0xff55`/`0xff56`), Home/End (`0xff50`/`0xff57`).
- `crates/flamewm-explorer/src/app/input.rs:560-576` uses the existing selection setter and reveals the selected row; however it indexes `Tab::filtered_count`/`visible_nth`.
- `crates/flamewm-explorer/src/app/navigation.rs:93-107` shows active `search_rows` replace the folder listing, and `:111-115` defines the shared visible row count.
- `crates/flamewm-explorer/src/app/navigation.rs:23-27,66-86` confirms search results are streamed independently of folder entries.
- `crates/flamewm-explorer/src/lib.rs:406-445,623-640` confirms Tab range selection and reveal operate on folder filtering, so substituting `visible_nth` would not preserve Shift-range semantics or clamp search scrolling.
- Route skills loaded: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, `no-adhoc-scripts`.

Status: partial (bindings verified; search-result navigation defect identified but not safely fixable within this unit's existing selection-setter constraint).
Files changed:
- `docs/fusion/v21-units/L743-explorer-page-keys.md`: recorded source evidence and remaining defect.
Blockers: Existing range-selection and reveal APIs operate only on the folder listing; correct search-result navigation needs search-aware selection/reveal ownership and Shift-range anchor semantics, exceeding this unit's ≤40-line scope without bypassing its required setter.
Next worst problems found: Search-result keyboard navigation uses folder indices. Future acceptance should cover PageUp/PageDown/Home/End with streamed results, empty results, Shift-range selection, and visible-row scrolling.
