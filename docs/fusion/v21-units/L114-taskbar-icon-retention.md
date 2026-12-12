V21-DONE
# L114-taskbar-icon-retention

## Ownership
Sole writer: crates/flamewm-shell/src/taskbar/icons*.rs. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If nothing needs changing, cite file:line and take the next worst item in scope.

## Mission
Taskbar hover must not reload or re-upload icons: retain decoded icon textures keyed by (app id, size); evict only on theme change.

## Evidence

- Current source scan: `crates/flamewm-shell/src/taskbar/` contains no `icons*.rs`; the assigned sole-writer path does not exist. `taskbar/tasks/mod.rs` only registers `icon_geometry`; no icon retention/cache implementation is present in the owned paths.
- Reference-first check: `.vendor/**/Task.qml` and `.vendor/**/MouseHandler.qml` searches returned no files; no precedent or revision/license was available to record.
- Route skills loaded: `flamewm-source-first`, `flamewm-rust-systems`, and `no-adhoc-scripts`.
- `scripts/version` was read but not run because it invokes forbidden `python3`; workspace version remains unverified.

## Completion

- Status: partial (no production code landed).
- Files changed:
  - `docs/fusion/v21-units/L114-taskbar-icon-retention.md` — records source-scan evidence and the blocker.
- Blockers: assigned ownership is limited to `crates/flamewm-shell/src/taskbar/icons*.rs`, and no such files exist. Creating/registering cache code would require editing shared `mod.rs`/caller paths outside ownership; no `.hub.md` was authorized by this task to request that shared change.
- Next worst problems found: none source-confirmed within the absent owned module; parent should reassign ownership to the current icon-loading/cache owner before implementation.
- Future acceptance observations (not tests): hover over and leave taskbar items repeatedly; confirm decoded icon resources are reused per app ID and size, and invalidation occurs only on theme change without stale icons after theme updates.
