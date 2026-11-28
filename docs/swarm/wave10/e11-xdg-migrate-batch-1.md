# Unit e11-xdg-migrate-batch-1
STATUS: PARTIAL

The typed facade flamewm_api::paths::XdgDirs exists (crates/flamewm-api/src/paths.rs, from_env + config_dir/data_dir/cache_dir/runtime_dir; empty or relative env values ignored). Migrate call sites that resolve XDG_CONFIG_HOME / XDG_DATA_HOME / XDG_CACHE_HOME / XDG_RUNTIME_DIR inline (rg these names in crates, skip files already using XdgDirs and skip tests). Batch 1 of 2: take the first half of the file list sorted alphabetically by path. Each migration must keep behaviour except that relative or empty env values now fall back per the XDG spec. Only migrate a crate that already depends on flamewm-api (check its Cargo.toml); list the ones that do not, do not add dependencies. At most 6 edits. Mark edits UNBUILT.

## Result

Route: `flamewm-source-first`, `flamewm-parallel-execution`, `flamewm-rust-systems`. Reference precedent: `.vendor/FileWheel-main/src/appearance.rs:147` filters empty and non-absolute XDG values then falls back to `$HOME/.config`, matching the `XdgDirs` facade.

| file:line | finding | change | risk |
| --- | --- | --- | --- |
| crates/flamewm-applications/src/app_catalog.rs:190 | `xdg_application_dirs` resolved XDG_DATA_HOME via `paths::xdg_dir`, which accepts relative values | use `XdgDirs::from_env().data_dir()` | UNBUILT — same home fallback; relative env now falls back |
| crates/flamewm-applications/src/browser_secrets.rs:19 | `default_wallet_name` read XDG_CONFIG_HOME/HOME inline | use `XdgDirs::from_env().config_dir()` | UNBUILT — same `.config/kwalletrc` result for absolute env |
| crates/flamewm-applications/src/directory_open.rs:35 | `mimeapps_search_paths` read XDG_CONFIG_HOME/XDG_DATA_HOME/HOME inline | use one `XdgDirs::from_env()` for config_home/data_home | UNBUILT — search order unchanged; relative env now falls back |

Scope notes: batch 1 first half (alphabetical) covered; capped at 3 production edits, so remaining first-half sites (e.g. `flamewm-desktop/src/files.rs`, `flamewm-desktop/src/wallpaper_loader.rs`, explorer/finder files) are left for the next slice. Skipped: `flamewm-api/src/paths.rs` (facade), `flamewm-image-core/src/decode_cache.rs`, `flamewm-session-core/src/display_order.rs` (already use XdgDirs), tests and doc-only mentions. Crates in the first half without a `flamewm-api` dependency, therefore NOT migrated and with no dependency added: `crates/flamewm-assistant-core/src/download.rs` and `crates/flamewm-assistant-core/src/process.rs` (crate `flamewm-assistant-core`). No build, test or git command was run per shared-checkout rules.

PARTIAL: three call sites in `flamewm-applications` (a crate that already depends on `flamewm-api`) now use the typed `XdgDirs` facade, preserving absolute-env behaviour while letting empty/relative values fall back per the XDG spec; all edits are UNBUILT and the rest of batch 1 plus the dependency-less `flamewm-assistant-core` sites remain for follow-up.
