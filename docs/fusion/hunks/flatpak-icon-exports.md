# flatpak-icon-exports: hunk for the icon crate (not applied)

Owner: `crates/flamewm-integrations-linux` (working tree has uncommitted edits from another agent:
`icon_service.rs`, `icon_service/cache.rs`, `icon_service/resolver.rs`, `lib.rs`). Not touched here.

Goal: icons of Flatpak apps resolve when the session's `XDG_DATA_DIRS` lacks the Flatpak export roots.

Applied to the application catalog only (`crates/flamewm-applications/src/app_catalog.rs`):
`flatpak_export_application_dirs(user_data_home)` returns
`/var/lib/flatpak/exports/share/applications` and `<data home>/flatpak/exports/share/applications`.

Requested change in `crates/flamewm-integrations-linux/src/icons/mod.rs`, `xdg_data_search_dirs`:

```rust
// after the XDG_DATA_DIRS chain, before unique_paths:
let flatpak = [
    PathBuf::from("/var/lib/flatpak/exports/share"),
    user_data_home(home, xdg_data_home)
        .map(|data| data.join("flatpak/exports/share"))
        .unwrap_or_default(),
];
```

Then append the entries whose path is non-empty (`!p.as_os_str().is_empty()`) to `dirs`, so the
existing `unique_paths` dedupes them. Icons live under `<root>/icons/<theme>/...`, so these roots
are the correct level (same as `share/icons` of any data dir).

Also `icon_theme/theme_roots.rs` (around line 126, `$XDG_DATA_DIRS/icons`) must receive the same two
roots, or the theme-root list stays blind to Flatpak exports.

Tests to add when the owner applies it: the default-data-dirs unit test should expect the two extra
roots after `/usr/share`. Not compiled here (no cargo by workers).
