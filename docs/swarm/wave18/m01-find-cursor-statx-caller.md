# m01-find-cursor-statx-caller
STATUS: PARTIAL

startup issues ~544 statx under /usr/share/icons/*/cursors/* (one per file, 108 per Oxygen theme). Build an unstripped binary in a separate target dir (CARGO_PROFILE_RELEASE_STRIP=none CARGO_PROFILE_RELEASE_DEBUG=line-tables-only, CARGO_TARGET_DIR=/home/linsaftw/.cache/cargo-target-sym is the orchestrators job; if absent, use rg to find every read_dir/is_file/is_dir/exists over theme roots in crates/ incl. flamewm-settings, flamewm-desktop, flamewm-ui-x11, flamewm-session-core). Report the exact file:line and fix it with a test. No visual change.

## Result
STARTED

- `crates/flamewm-settings/src/theme_picker.rs:80-91` — `cursor_coverage` is called for each cursor catalog entry (`:300`) and probed each of 15 standard names via `cursor_covers`, causing repeated existence metadata checks; changed to enumerate `cursors/` once and match names/aliases, preserving regular files and valid symlinks; risk: runtime and build behavior UNBUILT.
- `crates/flamewm-settings/src/theme_picker.rs:870-876` — coverage test now checks a cursor-named directory does not count as a cursor file; test change UNBUILT.
- `crates/flamewm-session-core/src/lib.rs:64-73` — `cursor_covers` performs per-name/per-alias `is_file` checks; this was the repeated probe mechanism, unchanged for other callers.

PARTIAL: Identified the picker catalog caller and reduced coverage checks to one directory enumeration, with a regression assertion and no intended visual change. Build and tests were prohibited by the brief; edits are UNBUILT and runtime statx reduction is not measured. `.vendor/` contained no relevant KDE, Xfce, or Smithay precedent.
