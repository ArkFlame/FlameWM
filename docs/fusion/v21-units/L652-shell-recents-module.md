V21-DONE
# L652 shell recents store module

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot paths; no whitespace-only edits. Write file:line evidence BEFORE editing. If no safe change exists after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell: create a small new module recents.rs (declare in lib/main mod list) with: struct Recents{items:Vec<String>} max 8, push(id) dedupes to front, load(path)->Recents using std::fs read of a plain newline-separated file (missing file => empty), save(&self,path) writing via temp file + rename. Path from the existing shell state dir helper (rg 'state_dir|data_dir|XDG_STATE' crates/flamewm-shell crates/flamewm-platform); if none, use dirs-free std::env XDG_STATE_HOME/HOME fallback. Do NOT wire into the Start menu in this unit; only the module with doc comments and callers none. Keep pure std.

## Evidence before edit
- `crates/flamewm-shell/src/lib.rs:3-37` is the shell library module registry; there is no recents module.
- `crates/flamewm-shell/src/launcher.rs:39,197-200` keeps bounded launch recents only in memory.
- `crates/flamewm-shell/src/dock.rs:220-227` uses `flamewm_api::paths::XdgDirs` for data paths, but that API has no state directory.
- `crates/flamewm-shell/src/bin/flamewm-shell.rs:14-20` resolves `XDG_STATE_HOME`/`HOME` only for session logs; no reusable shell state-dir helper exists.
- `.vendor` search for Kickoff source returned no files; no reference behavior was used.
- Route: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-semantic-modularization`, `lean-code`, `no-adhoc-scripts`; source-only, no verification allowed.

## Completion
- Status: landed.
- `crates/flamewm-shell/src/recents.rs`: added an eight-entry deduplicating recents store, newline file load/save with sibling temporary-file rename, and XDG state/HOME path resolution.
- `crates/flamewm-shell/src/lib.rs`: registered the public `recents` module.
- Blockers: none for the isolated module; it is intentionally not connected to Start/launcher UI in this unit.
- Next worst problems found: launcher recents remain in-memory only (`crates/flamewm-shell/src/launcher.rs:39,197-200`); integrating persistence is explicitly out of scope here.
- Future acceptance observations: push moves duplicate identifiers to the front and never exceeds eight; loading a saved file retains newest-first order and treats missing files as empty; saving replaces the target through a sibling temporary path.
- No compilation or tests were run, as required.
