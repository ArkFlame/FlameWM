# n01-icons-statx-remaining
STATUS: OPEN

After round 7 startup has 3361 statx; ~1470 under /usr/share/icons/*/ (subdir stats like breeze-dark/mimetypes/22@3x, one per theme subdir, ~12 themes). Symbolized binary: /home/linsaftw/.cache/cargo-target-sym/release/flamewm; method: strace -k -f -e trace=statx then addr2line -i -f -C -e BIN on the [0x..] frames (see docs/BUILD_LEDGER.md ROUND 7). Find the caller of those subdir stats (likely IconThemeIndex dir resolution in icon_theme/lookup.rs or index.rs using is_dir/exists per Directories entry) and replace per-subdir stats with the parent listing (dir_items). Report before/after statx via the same method is the orchestrators job.

Cite a .vendor/ precedent. Test per fix. No visual change.

## Result
