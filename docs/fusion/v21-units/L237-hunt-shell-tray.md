V21-DONE
# L237-hunt-shell-tray

## Ownership
May edit crates/flamewm-shell/src/tray_host.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in tray_host.rs (item add/remove, icon refresh, menu requests, overflow). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence

- Route: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`, `no-adhoc-scripts`; Rust/source-only. Workspace version: `0.2.48` (`Cargo.toml`, `scripts/version` inspected; script not run because it invokes Python).
- Read the full current `crates/flamewm-shell/src/tray_host.rs`; traced menu lifecycle through `crates/flamewm-tray/src/watcher.rs` and pixmap validation through `crates/flamewm-tray/src/item.rs`.
- Reference-first search found `.vendor/flamewm-c-reference/src/flamewm/shell/tray_host.cc`; no relevant precedent used. Its exact revision and license were not established, so no behavior or code was derived from it.
- Findings/fixes:
  - `tray_host.rs:60-62`: `next_page(usize::MAX, 2)` previously overflowed at `page + 1`; normalize before incrementing.
  - `tray_host.rs:441-447`: after an item disappeared while its menu layout was pending, an expired/failed layout still invoked `ContextMenu` on the stale item key; discard and cancel the pending request when its item is no longer registered.
  - `tray_host.rs:533-534`: a valid near-limit surface origin plus positive local pointer coordinates could overflow signed addition before the menu/action request; use saturating addition for both axes.
- Files changed:
  - `crates/flamewm-shell/src/tray_host.rs` — repair overflow paging, stale menu-request lifecycle, and action-coordinate addition.
  - `docs/fusion/v21-units/L237-hunt-shell-tray.md` — record route, evidence, findings, blockers, and deferred acceptance.
- Blockers: none for source edits. No git, build, compile, test, runtime, or app commands were run (per brief).
- Next worst problems found: no additional source-confirmed defect inside the assigned scope during this pass.
- Future acceptance observations (not tests): exercise paging with `usize::MAX`; remove an item while `GetLayout` is pending and confirm no late `ContextMenu` call; verify right-click coordinates near signed coordinate limits remain representable without panic/wrap.
- Status: partial source-only landing; changes require later compilation and runtime verification.
