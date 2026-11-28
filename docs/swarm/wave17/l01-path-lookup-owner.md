# l01-path-lookup-owner
STATUS: OPEN

At least 8 sites walk PATH themselves: crates/flamewm-x11-desktop/src/lock.rs:232, flamewm-session-core/src/lib.rs:457, flamewm-wm-wayland/src/probe.rs:562, flamewm-wm/src/session_diagnostics.rs:112, flamewm-conversion-core/src/conversion.rs:70, flamewm-applications/src/directory_open.rs:122, desktop_entry.rs:362, terminal.rs:109. Add ONE typed helper find_in_path(name) in the crate every one of them already depends on (flamewm-api or flamewm-platform; check Cargo deps, do not add a dependency edge that makes a cycle) and migrate up to 5 callers; delete their private copies. Add a test with a temp PATH.

Cite a concrete .vendor/ precedent (path + choice). Each production fix gets a unit test. No visual change. Read docs/STARTUP_STATX.md first.

## Result
