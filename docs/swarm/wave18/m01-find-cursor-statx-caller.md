# m01-find-cursor-statx-caller
STATUS: OPEN

startup issues ~544 statx under /usr/share/icons/*/cursors/* (one per file, 108 per Oxygen theme). Build an unstripped binary in a separate target dir (CARGO_PROFILE_RELEASE_STRIP=none CARGO_PROFILE_RELEASE_DEBUG=line-tables-only, CARGO_TARGET_DIR=/home/linsaftw/.cache/cargo-target-sym is the orchestrators job; if absent, use rg to find every read_dir/is_file/is_dir/exists over theme roots in crates/ incl. flamewm-settings, flamewm-desktop, flamewm-ui-x11, flamewm-session-core). Report the exact file:line and fix it with a test. No visual change.

## Result
