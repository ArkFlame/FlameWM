# l01-path-lookup-owner
STATUS: PARTIAL

At least 8 sites walk PATH themselves: crates/flamewm-x11-desktop/src/lock.rs:232, flamewm-session-core/src/lib.rs:457, flamewm-wm-wayland/src/probe.rs:562, flamewm-wm/src/session_diagnostics.rs:112, flamewm-conversion-core/src/conversion.rs:70, flamewm-applications/src/directory_open.rs:122, desktop_entry.rs:362, terminal.rs:109. Add ONE typed helper find_in_path(name) in the crate every one of them already depends on (flamewm-api or flamewm-platform; check Cargo deps, do not add a dependency edge that makes a cycle) and migrate up to 5 callers; delete their private copies. Add a test with a temp PATH.

Cite a concrete .vendor/ precedent (path + choice). Each production fix gets a unit test. No visual change. Read docs/STARTUP_STATX.md first.

## Result
STARTED

| File:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `crates/flamewm-api/src/paths.rs:15` | Existing API crate is a dependency of applications, with no PATH lookup owner. | Added typed `find_in_path(name)` using `PATH`, and a temp-directory PATH fixture test. UNBUILT. | Helper's `is_file` behavior intentionally does not require executable permissions. |
| `crates/flamewm-applications/src/directory_open.rs:115` | Explorer resolution duplicated PATH walking after sibling lookup. | Replaced local PATH traversal with `flamewm_api::paths::find_in_path`; retained fallback behavior. UNBUILT. | Only one caller migrated; no behavioral test/build run. |
| `.vendor/coconut-main/apps/settings/src/polkit.rs:65` | Existing precedent scans split PATH directories and returns the first file. | Followed the same first-file semantics; did not copy vendor code. | Reference source only; no revision metadata inspected. |

Loaded route skills: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`; `lean-code` and `no-adhoc-scripts`. Read `docs/STARTUP_STATX.md` first as assigned. No Git, Cargo, build, or test commands run per brief.  
PARTIAL: Shared helper and one caller migration are implemented, but this brief's broader caller migration and the orchestrator's verification remain outstanding; edits are UNBUILT.
