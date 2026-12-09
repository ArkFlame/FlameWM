# cmp-app-rescan: runtime installed-app refresh

## Current state
- `flamewm-applications`: `SharedApplicationCatalog` holds an `Arc` snapshot behind an `RwLock`.
- `rescan_from_dirs` re-reads the dirs, swaps the snapshot, and returns a `CatalogDelta` (added / removed / changed desktop ids). `refresh_if_dirs_changed` stats the recorded dirs first and skips the read when unchanged.
- No unconditional `rescan_installed_applications` entry point: it had no production caller and was removed. Installs and uninstalls are detected by the mtime-gated paths below.

## Refresh triggers in production
- Launcher open (`crates/flamewm-shell/src/app/launcher_session.rs`) calls `refresh_if_dirs_changed` and replaces the Start model on a non-empty delta.
- Opener lookup miss (`crates/flamewm-applications/src/opener.rs`) calls `refresh_installed_applications_if_changed` and retries the default handler.
- Launch paths call `resolve_with_refresh` / `with_application_entry`, refreshing once on an id miss.
- Dock, drag, finder and Wayland control call `ApplicationCatalog::discover`, which reuses a stat-gated snapshot (application dir and desktop-file mtimes). `discover_file_handlers` has its own cache so `NoDisplay` handlers stay visible to MIME choosers without entering Start.

## Tests and limits
- Unit tests cover dir-mtime gating, miss-then-refresh, delta classification, and discovery cache reuse/invalidation (including the separate handler cache).
- No filesystem watcher and no logout. Runtime: last recorded launcher proof `0228b273` on private Xvfb; not re-run in this lane.
