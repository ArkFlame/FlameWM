V21-DONE
# L92-tray-state-skip

## Ownership
Sole writer: crates/flamewm-shell/src/projection/panel.rs (read callers in app/ and runtime/ to wire; you may edit the one caller that stores state, minimal). Re-read before each edit. Never stop; if a file you need is unowned, edit it.

## Mission
panel.rs builds TrayState via tray_state(...) and writes it with apply_tray_state(...) on every taskbar projection, even when TrayState is identical. Derive PartialEq/Eq/Clone on TrayState (and BatteryTrayState if needed), store the last applied TrayState per panel document (the same place other retained panel state lives; rg for how apply_tray_state is called and what the caller keeps), and skip apply_tray_state when equal. Reset the stored state whenever the panel document is rebuilt or recreated. Land code, wire the caller, mark V21-DONE, list files, nothing compiled.

## Evidence

- Source path: `crates/flamewm-shell/src/projection/panel.rs`; `TrayState` and `BatteryTrayState` are copyable value keys with exact equality.
- Source path: `crates/flamewm-shell/src/async_projection/task_slots.rs`; `TaskIconCache::tray` retains state per panel document.
- Source path: `crates/flamewm-shell/src/async_projection/panel.rs`; equal tray state skips writes, failed application clears retained state, full/geometry resync invalidates it.
- No external reference consulted.
- Status: source change landed; nothing compiled or tested (explicitly forbidden).
- Files changed: `crates/flamewm-shell/src/projection/panel.rs` (derive `Eq` to make tray-key equality available); this unit file (status and evidence).
- Blockers: source-only scope excludes compilation, tests, and runtime proof.
- Next worst problems: establish freshness of retained panel-document handles across recreation paths and verify at runtime after authorization.
- Future acceptance observations: unchanged tray state causes no setters; changed state writes once; failed writes retry; document rebuild/recreation forces a fresh write.
