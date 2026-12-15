V21-DONE
# L813 tray icon cache bound

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists, and guard every arithmetic (no usize underflow, no stale indices). No builds/tests/git. Smallest coherent change (under ~40 changed lines, 2 files max). Do NOT change signatures/return types of any fn, tested comparators, constants, existing key semantics; do NOT edit ui/*.html that the render-compiler pins by size; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits, rewording, or new cursor/state fields that other code paths must keep in sync. Write file:line evidence BEFORE editing and why it is correct. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-tray: verify the decoded tray icon cache is keyed and bounded or removed when an item is removed; fix a leak by removing the entry in the existing remove handler.

Evidence before edit: `crates/flamewm-tray/src/watcher.rs:465-489` removes registry items in `name_owner_changed` but only prunes pending/layout/iconless state; `watcher.rs:136-148` owns the cache; `item.rs:180-182,227-243` establishes that snapshots retain cache keys only; `registry.rs:105-120,142-148` exposes removal and remaining snapshots; `icon_cache.rs:187-193` provides accounting-safe keyed removal. Remove orphaned cached keys there, retaining keys still referenced by surviving items because identical icons share a content key.

Status: implemented; UNBUILT (builds/tests forbidden by the unit brief).
Changed paths: `crates/flamewm-tray/src/watcher.rs` removes cached icons no surviving item references; `docs/fusion/v21-units/L813-tray-icon-cache.md` records evidence and completion.
Next: run the workspace build and tray tests in the coordinator's verification pass.
