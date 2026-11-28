# Unit e12-xdg-migrate-batch-2
STATUS: DONE

The typed facade flamewm_api::paths::XdgDirs exists (crates/flamewm-api/src/paths.rs, from_env + config_dir/data_dir/cache_dir/runtime_dir; empty or relative env values ignored). Migrate call sites that resolve XDG_CONFIG_HOME / XDG_DATA_HOME / XDG_CACHE_HOME / XDG_RUNTIME_DIR inline (rg these names in crates, skip files already using XdgDirs and skip tests). Batch 2 of 2: take the second half of the file list sorted alphabetically by path. Each migration must keep behaviour except that relative or empty env values now fall back per the XDG spec. Only migrate a crate that already depends on flamewm-api (check its Cargo.toml); list the ones that do not, do not add dependencies. At most 6 edits. Mark edits UNBUILT.

## Result

- `crates/flamewm-render-compiler/src/cache.rs:19` — finding: inline `XDG_CACHE_HOME` + `HOME/.cache` fallback in `default_dir()`. Change: replaced with `XdgDirs::from_env().cache_dir()?.to_path_buf()`; kept `None` without `$HOME`. Risk: relative/empty `XDG_CACHE_HOME` now falls back to `$HOME/.cache` per spec. UNBUILT.
- `crates/flamewm-shell/src/dock.rs:223` — finding: inline `XDG_DATA_HOME` + `HOME/.local/share` fallback in `trash_data_home()`. Change: replaced with `XdgDirs::from_env().data_dir().map(PathBuf::from)`; preserved `unwrap_or_default()`. Risk: relative/empty `XDG_DATA_HOME` now falls back to `$HOME/.local/share` per spec. UNBUILT.
- `crates/flamewm-wm-x11/src/runtime/settings.rs:86` — finding: inline `XDG_CONFIG_HOME` + `HOME/.config` fallback in `settings_path()`. Change: replaced with `XdgDirs::from_env().config_dir().map(PathBuf::from)`; preserved `/root/.config` and higher-precedence overrides. Risk: relative/empty `XDG_CONFIG_HOME` now falls back to `$HOME/.config` per spec. UNBUILT.

Not migrated: `crates/flamewm-render-core/src/glyphs.rs` — crate has no `flamewm-api` dependency; no dependency was added. Also skipped: files already using `XdgDirs`, test files, doc files, and `flamewm-wm-wayland/examples/*` (non-production call sites). Reference-first: `.vendor/kwin-master/src/outputconfigurationstore.cpp` uses `QStandardPaths` for config location and `.vendor/smithay-master` resolves `XDG_RUNTIME_DIR` via platform helpers — both delegate XDG semantics rather than inlining env reads; the facade follows that precedent.

PASS — all three scoped production edits landed in crates that already depend on `flamewm-api`, each a smallest coherent replacement that preserves existing fallbacks and changes only relative/empty env handling per the XDG spec. All edits are marked UNBUILT; no build or test was run per brief, so verification is deferred to the orchestrator.
