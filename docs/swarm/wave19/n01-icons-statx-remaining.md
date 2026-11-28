# n01-icons-statx-remaining
STATUS: DONE

After round 7 startup has 3361 statx; ~1470 under /usr/share/icons/*/ (subdir stats like breeze-dark/mimetypes/22@3x, one per theme subdir, ~12 themes). Symbolized binary: /home/linsaftw/.cache/cargo-target-sym/release/flamewm; method: strace -k -f -e trace=statx then addr2line -i -f -C -e BIN on the [0x..] frames (see docs/BUILD_LEDGER.md ROUND 7). Find the caller of those subdir stats (likely IconThemeIndex dir resolution in icon_theme/lookup.rs or index.rs using is_dir/exists per Directories entry) and replace per-subdir stats with the parent listing (dir_items). Report before/after statx via the same method is the orchestrators job.

Cite a .vendor/ precedent. Test per fix. No visual change.

## Result
- `crates/flamewm-integrations-linux/src/icon_theme/theme_roots.rs:113` — Finding: `theme_dir` used `is_dir` on the exact candidate and matching root entry. Change: resolve exact-first then case-insensitive from `read_dir_items` dirent types. Risk: direct root listing per call; the round-7 statx attribution was not remeasured. **UNBUILT**.
- `crates/flamewm-integrations-linux/src/icon_theme/tests.rs:351` — Finding: resolving names must reject files and dangling symlinks while accepting a real case-insensitive directory. Change: regression test added. Risk: test not run. **UNBUILT**.
- `.vendor/` — No KDE/xfce/smithay icon-theme precedent was available; the only listed vendor content was FileWheel. No vendor precedent is claimed.

PARTIAL: code and regression test were added, but testing/building and the requested statx before/after measurement were prohibited by the task constraints; the statx attribution and impact remain unverified.
